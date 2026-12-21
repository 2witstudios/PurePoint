// The agent chat composer's rules (docs/product/chat-ui.md, CHAT-4.3) as pure functions: the key
// handling and `/` `@` triggers of apps/shared/AgentChat/ChatComposerInput.swift
// (`ChatComposerKeyHandling.action`, `ChatComposerTrigger.find` / `applying`, same cases in the
// tests), the `/` menu's groups (Commands, Skills, Saved prompts) and the `@` file menu, and the
// mentions a message carries. AgentChatComposer.tsx is the textarea that drives them.
import type { SessionCommand, TemplateInfo } from '../protocol';
import type { PaletteFileEntry } from './commandPalette.ts';
import { isSubsequence } from '../views/palette/paletteFilter.ts';

/** A half-open UTF-16 range `[start, end)` of the composer text. */
export interface TextRange {
  readonly start: number;
  readonly end: number;
}

/** Replace `range` with `word`; the caret lands after it. */
export function insertCompletion(
  text: string,
  range: TextRange,
  word: string,
): { text: string; caret: number } {
  return {
    text: text.slice(0, range.start) + word + text.slice(range.end),
    caret: range.start + word.length,
  };
}

// MARK: - Keys

/** What a key press does in the composer (Swift `ChatComposerKeyAction`). */
export type ChatComposerKeyAction =
  | { readonly kind: 'send' }
  | { readonly kind: 'insertNewline' }
  | { readonly kind: 'moveCompletion'; readonly by: -1 | 1 }
  | { readonly kind: 'acceptCompletion' }
  | { readonly kind: 'dismissCompletion' }
  /** Windows: Esc with an empty composer while the agent works stops it (REQ-CHATUI-057). */
  | { readonly kind: 'stop' }
  /** Shift+Tab with no menu open: the next mode in the agent's order (KEY-A). */
  | { readonly kind: 'cycleMode' }
  /** Esc then Shift+Tab (Windows): focus moves back out of the composer as usual. */
  | { readonly kind: 'leave' }
  /** A key that does nothing here, such as Shift+Tab while a menu is open. */
  | { readonly kind: 'ignore' }
  | { readonly kind: 'passThrough' };

export interface ChatComposerKeyEvent {
  readonly key: string;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  /** `KeyboardEvent.isComposing` (Swift `hasMarkedText`): the input method owns every key. */
  readonly composing: boolean;
  readonly completionOpen: boolean;
  /** The draft is empty and Stop is offered, so Esc stops the agent. */
  readonly canStop?: boolean;
  readonly ctrlKey?: boolean;
  /** The agent has a mode cycle and allows mode changes, so Shift+Tab steps through it. */
  readonly canCycleMode?: boolean;
  /** The previous key was Esc, so Shift+Tab leaves the composer instead (Windows). */
  readonly escapeArmed?: boolean;
}

/**
 * Swift `ChatComposerKeyHandling.action`: Enter sends; Shift+Enter or Alt+Enter inserts a line
 * break; with a `/` or `@` menu open, Enter and Tab insert the selected row, the arrows move, Esc
 * closes it and Shift+Tab does nothing; while an input method is composing, every key is its own.
 * With no menu open, Shift+Tab steps to the next mode even with text typed, unless Esc came just
 * before it: then focus leaves the composer (the Windows escape; Ctrl+Shift+Tab on Apple).
 */
export function chatComposerKeyAction(event: ChatComposerKeyEvent): ChatComposerKeyAction {
  if (event.composing) return { kind: 'passThrough' };
  const newline = event.shiftKey || event.altKey;
  const backTab = event.key === 'Tab' && event.shiftKey && !event.altKey && event.ctrlKey !== true;
  if (event.completionOpen) {
    if (backTab) return { kind: 'ignore' };
    switch (event.key) {
      case 'Enter':
        return newline ? { kind: 'insertNewline' } : { kind: 'acceptCompletion' };
      case 'Tab':
        return { kind: 'acceptCompletion' };
      case 'ArrowUp':
        return { kind: 'moveCompletion', by: -1 };
      case 'ArrowDown':
        return { kind: 'moveCompletion', by: 1 };
      case 'Escape':
        return { kind: 'dismissCompletion' };
      default:
        return { kind: 'passThrough' };
    }
  }
  if (backTab) {
    if (event.escapeArmed === true) return { kind: 'leave' };
    return event.canCycleMode === true ? { kind: 'cycleMode' } : { kind: 'passThrough' };
  }
  if (event.key === 'Escape' && event.canStop === true) return { kind: 'stop' };
  if (event.key !== 'Enter') return { kind: 'passThrough' };
  return newline ? { kind: 'insertNewline' } : { kind: 'send' };
}

// MARK: - Triggers

/** An open `/` or `@` completion (Swift `ChatComposerTrigger`). Ranges are UTF-16 offsets. */
export interface ChatComposerTrigger {
  readonly kind: 'command' | 'skill' | 'mention';
  readonly query: string;
  readonly range: TextRange;
}

/**
 * Both triggers open at the start of a word. A second slash or backslash makes it a path.
 */
export function findComposerTrigger(text: string, cursor: number): ChatComposerTrigger | null {
  if (cursor <= 0 || cursor > text.length) return null;
  let start = cursor;
  while (start > 0 && !/\s/u.test(text.charAt(start - 1))) start -= 1;
  if (start >= cursor) return null;
  const range = { start, end: cursor };
  const query = text.slice(start + 1, cursor);
  const first = text.charAt(start);
  if (first === '/') {
    let end = cursor;
    while (end < text.length && !/\s/u.test(text.charAt(end))) end += 1;
    if (/[/\\]/u.test(text.slice(start + 1, end))) return null;
    if (start === 0) return { kind: 'command', query, range };
    if (/[^\p{L}\p{M}\p{N}_:-]/u.test(query)) return null;
    // A colon can be typed as part of a namespaced skill. After the caret it can belong to prose.
    const boundary = text.slice(cursor, end).search(/[^\p{L}\p{M}\p{N}_-]/u);
    if (boundary >= 0) end = cursor + boundary;
    return { kind: 'skill', query, range: { start, end } };
  }
  if (first === '@') return { kind: 'mention', query, range };
  return null;
}

/**
 * Swift `ChatComposerTrigger.applying`: the text after choosing `replacement` for the trigger,
 * with a trailing space so typing continues, and the cursor after that space.
 */
export function applyComposerTrigger(
  trigger: ChatComposerTrigger,
  replacement: string,
  text: string,
): { text: string; cursor: number } {
  if (trigger.range.end > text.length) return { text, cursor: text.length };
  let range = trigger.range;
  let insertion = `${replacement} `;
  if (trigger.kind === 'skill') {
    const next = text.charAt(range.end);
    if (next === ' ') range = { ...range, end: range.end + 1 };
    else if (next !== '') insertion = replacement;
  }
  const result = insertCompletion(text, range, insertion);
  return { text: result.text, cursor: result.caret };
}

// MARK: - The / menu

/** Rows a group shows for the typed text; the menu scrolls. */
export const MENU_GROUP_LIMIT = 8;

export type SlashRow =
  | {
      readonly kind: 'command' | 'skill';
      readonly id: string;
      /** Without the leading `/`. */
      readonly name: string;
      readonly detail: string;
      /** The agent refuses it while a turn runs: dimmed "after this turn". */
      readonly waits?: boolean;
    }
  | {
      readonly kind: 'prompt';
      readonly id: string;
      readonly name: string;
      readonly detail: string;
      readonly template: TemplateInfo;
    };

export interface MenuGroup<Row> {
  readonly label: string;
  readonly rows: readonly Row[];
}

function score(name: string, detail: string, query: string): number {
  const q = query.toLowerCase();
  if (q === '') return 1;
  const n = name.toLowerCase();
  if (n.startsWith(q)) return 4;
  if (n.includes(q)) return 3;
  if (detail.toLowerCase().includes(q)) return 2;
  return isSubsequence(q, n) ? 1 : 0;
}

function best<T extends { name: string; detail: string }>(rows: readonly T[], query: string): T[] {
  return rows
    .map((row, index) => ({ row, index, score: score(row.name, row.detail, query) }))
    .filter((entry) => entry.score > 0)
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .slice(0, MENU_GROUP_LIMIT)
    .map((entry) => entry.row);
}

/** "PurePoint · refactor.md": where a saved prompt comes from. */
export function savedPromptDetail(template: TemplateInfo): string {
  return `PurePoint · ${template.name}.md`;
}

/** Codex's commands that it refuses while a turn runs (CP01, the Codex `/` menu). */
export const CODEX_AFTER_TURN: ReadonlySet<string> = new Set([
  'review',
  'compact',
  'plan',
  'fork',
  'init',
  'resume',
  'new',
]);

/**
 * The `/` menu: Commands (kind `command`), Skills (kind `skill`) and Saved prompts, each the best
 * eight rows for the typed text, empty groups left out. Commands in `waiting` are marked to wait
 * for the turn.
 */
export function slashMenu(
  commands: readonly SessionCommand[],
  templates: readonly TemplateInfo[],
  query: string,
  skillsOnly = false,
  waiting: ReadonlySet<string> = new Set(),
): MenuGroup<SlashRow>[] {
  const of = (kind: 'command' | 'skill') =>
    commands
      .filter((command) => command.kind === kind)
      .map((command): SlashRow => ({
        kind,
        id: `${kind}:${command.name}`,
        name: command.name,
        detail: command.description ?? '',
        ...(kind === 'command' && waiting.has(command.name) ? { waits: true } : {}),
      }));
  const skills = { label: 'Skills', rows: best(of('skill'), query) };
  if (skillsOnly) return skills.rows.length === 0 ? [] : [skills];
  const prompts = templates.map((template): SlashRow => ({
    kind: 'prompt',
    id: `prompt:${template.name}`,
    name: template.name,
    detail: savedPromptDetail(template),
    template,
  }));
  const match = (rows: SlashRow[]) => best(rows, query);
  return [
    { label: 'Commands', rows: match(of('command')) },
    skills,
    { label: 'Saved prompts', rows: match(prompts) },
  ].filter((group) => group.rows.length > 0);
}

// MARK: - The @ menu

export interface FileRow {
  readonly id: string;
  /** The file name. */
  readonly name: string;
  /** Its folder, relative to the project, shown dimmed. */
  readonly folder: string;
  /** What the mention inserts and sends. */
  readonly path: string;
}

/**
 * Project files matching the text after `@`: names starting with it, then containing it, then
 * paths containing it, then paths holding it in order; at most eight.
 */
export function fileMenu(files: readonly PaletteFileEntry[], query: string): FileRow[] {
  const q = query.toLowerCase();
  const scored: { row: FileRow; score: number; index: number }[] = [];
  files.forEach((file, index) => {
    const path = file.relativePath.replace(/\\/g, '/');
    const slash = path.lastIndexOf('/');
    const name = slash < 0 ? path : path.slice(slash + 1);
    const folder = slash < 0 ? '' : path.slice(0, slash);
    const lowerName = name.toLowerCase();
    const lowerPath = path.toLowerCase();
    let value: number;
    if (q === '') value = 1;
    else if (lowerName.startsWith(q)) value = 4;
    else if (lowerName.includes(q)) value = 3;
    else if (lowerPath.includes(q)) value = 2;
    else if (isSubsequence(q, lowerPath)) value = 1;
    else return;
    scored.push({ row: { id: path, name, folder, path }, score: value, index });
  });
  return scored
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .slice(0, MENU_GROUP_LIMIT)
    .map((entry) => entry.row);
}

// MARK: - Mentions

/** The mentioned paths still written in the message as `@path`, each once, in order. */
export function mentionsInText(text: string, paths: readonly string[]): string[] {
  const seen = new Set<string>();
  return paths.filter((path) => {
    if (seen.has(path) || !text.includes(`@${path}`)) return false;
    seen.add(path);
    return true;
  });
}

/** Where each `@path` mention sits in the text, for the accent highlight behind the textarea. */
export function mentionRanges(text: string, paths: readonly string[]): TextRange[] {
  const ranges: TextRange[] = [];
  for (const path of new Set(paths)) {
    const word = `@${path}`;
    let from = 0;
    for (;;) {
      const at = text.indexOf(word, from);
      if (at < 0) break;
      const before = at === 0 ? '' : text.charAt(at - 1);
      if (at === 0 || /\s/u.test(before)) ranges.push({ start: at, end: at + word.length });
      from = at + word.length;
    }
  }
  return ranges.sort((a, b) => a.start - b.start);
}

/** The draft cut into plain runs and mention runs, for the highlight layer. */
export function mentionRuns(
  text: string,
  paths: readonly string[],
): { text: string; mention: boolean }[] {
  const runs: { text: string; mention: boolean }[] = [];
  let at = 0;
  for (const range of mentionRanges(text, paths)) {
    if (range.start < at) continue;
    if (range.start > at) runs.push({ text: text.slice(at, range.start), mention: false });
    runs.push({ text: text.slice(range.start, range.end), mention: true });
    at = range.end;
  }
  if (at < text.length) runs.push({ text: text.slice(at), mention: false });
  return runs;
}
