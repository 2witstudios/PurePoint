// The agent chat transcript as the design draws it (docs/product/chat-ui.md, CHAT-4.1): the
// conversation's items folded into user bubbles and agent sections, and within a section the
// quiet activity, running and subagent lines, and the compaction divider. The daemon keeps one item per thing the agent did; the
// client groups them (CHATUI-005). Pure, mirroring the shared Swift views' grouping functions
// (apps/shared/AgentChat) so both clients show the same thing.
import type { FileChange, Item, PlanEntry, Turn } from '../protocol';
import { formatClock, formatDuration, plural, spanSeconds } from './agentChatFormat.ts';

// MARK: - Activity

/** What an activity row counts as in a group's summary. */
export type ActivityKind = 'read' | 'search' | 'command' | 'web' | 'tool' | 'edit';

/** Items that fold into an activity group. */
export function activityKind(item: Item): ActivityKind | null {
  switch (item.type) {
    case 'command':
      return 'command';
    case 'web_search':
      return 'web';
    case 'tool':
      switch (item.category) {
        case 'read':
          return 'read';
        case 'search':
          return 'search';
        case 'execute':
          return 'command';
        case 'edit':
          return 'edit';
        case 'fetch':
          return item.name.toLowerCase().includes('search') ? 'web' : 'tool';
        default:
          return 'tool';
      }
    default:
      return null;
  }
}

/** Whether an item ended badly: failed, or a command that exited non-zero. */
export function isFailedItem(item: Item): boolean {
  if (item.status === 'failed') return true;
  return item.type === 'command' && (item.exit_code ?? 0) !== 0;
}

const SUMMARY_PART: Record<ActivityKind, (n: number) => string> = {
  read: (n) => `read ${plural(n, 'file', 'files')}`,
  search: (n) => `searched ${String(n)}`,
  command: (n) => `ran ${String(n)}`,
  web: (n) => `searched the web ${String(n)}`,
  tool: (n) => `used ${plural(n, 'tool', 'tools')}`,
  edit: (n) => `edited ${plural(n, 'file', 'files')}`,
};

export type ActivityLabel = {
  readonly text: string;
  readonly tone?: 'add' | 'remove' | 'error' | 'warning';
  readonly accessibleText?: string;
  readonly monospace?: boolean;
};

export function lineCountLabels(added: number, removed: number): ActivityLabel[] {
  const parts: ActivityLabel[] = [];
  if (added > 0) {
    parts.push(
      { text: ' ' },
      { text: `+${String(added)}`, tone: 'add', accessibleText: `${String(added)} added` },
    );
  }
  if (removed > 0) {
    parts.push(
      { text: ' ' },
      { text: `−${String(removed)}`, tone: 'remove', accessibleText: `${String(removed)} removed` },
    );
  }
  return parts;
}

function fileSummaryKind(change: FileChange): 'create' | 'delete' | 'edit' {
  if (change.kind === 'add') return 'create';
  if (change.kind === 'delete') return 'delete';
  return 'edit';
}

/** A group heading in order of first appearance, with colored line counts and failures. */
export function activitySummaryParts(items: readonly Item[]): ActivityLabel[] {
  type Kind = ActivityKind | 'thought' | 'create' | 'delete';
  const counts = new Map<Kind, number>();
  const edits = new Map<Kind, { paths: Set<string>; added: number; removed: number }>();
  let thoughtMs: number | null = null;
  let failures = 0;
  let hooks = 0;

  const record = (kind: Kind) => {
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  };
  const recordEdit = (kind: Kind, path: string, added = 0, removed = 0) => {
    record(kind);
    const entry = edits.get(kind) ?? { paths: new Set<string>(), added: 0, removed: 0 };
    entry.paths.add(path);
    entry.added += added;
    entry.removed += removed;
    edits.set(kind, entry);
  };
  for (const item of items) {
    if (isFailedItem(item)) failures += 1;
    if (item.type === 'hook') {
      hooks += 1;
    } else if (item.type === 'reasoning') {
      record('thought');
      if (item.started_at_ms !== undefined && item.ended_at_ms !== undefined) {
        thoughtMs = (thoughtMs ?? 0) + Math.max(0, item.ended_at_ms - item.started_at_ms);
      }
    } else if (item.type === 'file_change') {
      for (const change of item.changes) {
        const { added, removed } = diffRowCounts(diffRows(change));
        recordEdit(fileSummaryKind(change), change.path, added, removed);
      }
    } else {
      const kind = activityKind(item);
      if (kind === 'edit' && item.type === 'tool') {
        if (firstLine(item.title) === '') record('tool');
        else recordEdit(kind, activityTarget(item));
      } else if (kind !== null) record(kind);
    }
  }

  const phrases = {
    ...SUMMARY_PART,
    thought: (n: number) => (n === 1 ? 'thought' : `thought ${String(n)} times`),
    create: (n: number) => `created ${plural(n, 'file', 'files')}`,
    delete: (n: number) => `deleted ${plural(n, 'file', 'files')}`,
  };
  const parts: ActivityLabel[] = [];
  for (const [kind, count] of counts) {
    const edit = edits.get(kind);
    const phrase = phrases[kind](edit?.paths.size ?? count);
    parts.push({
      text: parts.length === 0 ? phrase.charAt(0).toUpperCase() + phrase.slice(1) : `, ${phrase}`,
    });
    if (kind === 'thought' && thoughtMs !== null) {
      parts.push({ text: ` ${shortDuration(thoughtMs)}` });
    }
    if (edit !== undefined) parts.push(...lineCountLabels(edit.added, edit.removed));
  }
  // Passing hooks fold into the group silently; a group of nothing else names them.
  if (parts.length === 0 && hooks > 0)
    parts.push({ text: `Ran ${plural(hooks, 'hook', 'hooks')}` });
  if (failures > 0) {
    if (parts.length > 0) parts.push({ text: ', ' });
    parts.push({ text: `${String(failures)} failed`, tone: 'error' });
  }
  return parts;
}

export function activitySummary(items: readonly Item[]): string {
  return activitySummaryParts(items)
    .map((part) => part.text)
    .join('');
}

const ROW_VERB: Record<ActivityKind, string> = {
  read: 'Read',
  search: 'Searched',
  command: 'Ran',
  web: 'Searched web',
  tool: 'Used',
  edit: 'Edited',
};

/** `path` relative to `root` when it is inside it; otherwise as given. */
export function relativeToRoot(path: string, root: string | null | undefined): string {
  if (root === null || root === undefined || root === '') return path;
  const normal = (value: string) => value.replace(/\\/g, '/').replace(/\/+$/, '');
  const base = normal(root);
  const candidate = path.replace(/\\/g, '/');
  const compare = /^[a-z]:/i.test(base) ? (s: string) => s.toLowerCase() : (s: string) => s;
  if (compare(candidate).startsWith(`${compare(base)}/`)) return candidate.slice(base.length + 1);
  return path;
}

function nonEmptyLines(text: string): number {
  return text.split('\n').filter((line) => line.trim() !== '').length;
}

export interface ActivityRow {
  readonly id: string;
  readonly kind: ActivityKind;
  /** Read, Searched, Ran, Searched web, Used. */
  readonly verb: string;
  /** The path, pattern, command, query or tool name. */
  readonly target: string;
  /** "264 lines", "6 matches", "exit 1", "failed"; null when nothing is known. */
  readonly meta: string | null;
  readonly failed: boolean;
}

/** One row of an expanded activity group. */
export function activityRow(item: Item, root?: string | null): ActivityRow | null {
  const kind = activityKind(item);
  if (kind === null) return null;
  const failed = isFailedItem(item);
  const target = activityTarget(item, root);
  let meta: string | null = null;
  switch (item.type) {
    case 'command':
      if ((item.exit_code ?? 0) !== 0) meta = `exit ${String(item.exit_code)}`;
      break;
    case 'web_search':
      if (!failed && item.results.length > 0)
        meta = plural(item.results.length, 'result', 'results');
      break;
    case 'tool': {
      if (!failed && kind === 'read') {
        const lines = item.output.trimEnd().split('\n').length;
        if (item.output.trimEnd() !== '') meta = plural(lines, 'line', 'lines');
      } else if (!failed && kind === 'search') {
        const first = item.output
          .split('\n')
          .find((line) => line.trim() !== '')
          ?.trim();
        if (first !== undefined) {
          const found = /^Found (\d+)(?: |$)/.exec(first)?.[1];
          const lines = nonEmptyLines(item.output);
          const count =
            found !== undefined
              ? Number(found)
              : lines === 1 && first.startsWith('No ')
                ? 0
                : lines;
          meta = plural(count, 'match', 'matches');
        }
      }
      break;
    }
    default:
      break;
  }
  if (failed && meta === null) meta = 'failed';
  return { id: item.id, kind, verb: ROW_VERB[kind], target, meta, failed };
}

function firstLine(text: string): string {
  return text.trim().split(/\r?\n/, 1)[0] ?? '';
}

/** A command, path, query or tool name as shown in a disclosure line. */
export function activityTarget(item: Item, root?: string | null): string {
  switch (item.type) {
    case 'command':
      return firstLine(item.command);
    case 'tool': {
      const title = firstLine(item.title === '' ? item.name : item.title);
      return item.category === 'read' || item.category === 'edit'
        ? relativeToRoot(title, root)
        : title;
    }
    case 'web_search':
      return item.query;
    case 'file_change':
      return item.changes.map((change) => fileName(change.path)).join(', ');
    default:
      return '';
  }
}

export function activityVerb(item: Item): string {
  const kind = activityKind(item);
  return kind === null ? 'Used' : ROW_VERB[kind];
}

export function runningVerb(item: Item): string {
  if (item.type === 'file_change') return 'Editing';
  switch (activityKind(item)) {
    case 'read':
      return 'Reading';
    case 'search':
      return 'Searching';
    case 'command':
      return 'Running';
    case 'web':
      return 'Searching web';
    case 'edit':
      return 'Editing';
    default:
      return 'Using';
  }
}

function shortDuration(ms: number): string {
  const seconds = Math.max(1, Math.round(ms / 1000));
  return formatDuration(seconds).replace(/ (0s|0m)$/, '');
}

/** "Thinking 4s" while it runs, "Thought 12s" when it ends. */
export function thoughtLabel(item: Item, now?: number): string {
  const running = item.status === 'running';
  const word = running ? 'Thinking' : 'Thought';
  const end = item.ended_at_ms ?? (running ? now : undefined);
  if (item.started_at_ms === undefined || end === undefined) return word;
  return `${word} ${shortDuration(end - item.started_at_ms)}`;
}

/** The clock of a running item, or null without a start time. */
export function runningClock(item: Item, now: number): string | null {
  const seconds = spanSeconds(item.started_at_ms, item.ended_at_ms, now);
  return seconds === null ? null : formatClock(seconds);
}

// MARK: - Subagents

/** Children of every subagent item, in transcript order. */
export function subagentChildren(items: readonly Item[]): Map<string, Item[]> {
  const children = new Map<string, Item[]>();
  for (const item of items) {
    if (item.parent_item_id === undefined) continue;
    const list = children.get(item.parent_item_id);
    if (list === undefined) children.set(item.parent_item_id, [item]);
    else list.push(item);
  }
  return children;
}

/** "Explore agent, map the chat UI"; the title alone when the agent type is not known. */
export function subagentTitle(
  item: Extract<Item, { type: 'subagent' }>,
  agentNames?: ReadonlyMap<string, string>,
): string {
  const agent = (item.agent ?? '').trim();
  const namedTitle = agentNames?.get(item.title);
  if (agent === '') return namedTitle || item.title;
  const type = agent.charAt(0).toUpperCase() + agent.slice(1);
  const label = agent.startsWith('ag-')
    ? agentNames?.get(agent) || agent
    : type.toLowerCase().endsWith('agent')
      ? type
      : `${type} agent`;
  const title = /^\p{Lu}{2}/u.test(item.title)
    ? item.title
    : item.title.charAt(0).toLowerCase() + item.title.slice(1);
  return title === '' ? label : `${label}, ${namedTitle || title}`;
}

/**
 * A subagent's duration ("2m 14s"): to its end, to `now` while it and the turn run, or frozen at
 * the turn's end when the turn ended without the subagent reporting completion.
 */
export function subagentDuration(item: Item, turn: Turn | undefined, now: number): string | null {
  const turnEnd = turn !== undefined && turn.id === item.turn_id ? turn.ended_at_ms : undefined;
  const end = item.ended_at_ms ?? turnEnd ?? (item.status === 'running' ? now : undefined);
  return item.started_at_ms === undefined || end === undefined
    ? null
    : shortDuration(end - item.started_at_ms);
}

/** The subagent's final reply: its last assistant message. */
export function subagentReply(children: readonly Item[]): string | null {
  for (let index = children.length - 1; index >= 0; index -= 1) {
    const child = children[index];
    if (child?.type === 'assistant_message' && child.text.trim() !== '') return child.text;
  }
  return null;
}

// MARK: - Sections

export type TranscriptBlock =
  | { readonly kind: 'text'; readonly item: Extract<Item, { type: 'assistant_message' }> }
  | { readonly kind: 'activity'; readonly id: string; readonly items: readonly Item[] }
  | { readonly kind: 'running'; readonly item: Item }
  | {
      readonly kind: 'subagent';
      readonly item: Extract<Item, { type: 'subagent' }>;
      readonly childrenByParent: ReadonlyMap<string, readonly Item[]>;
    }
  /** A hook that is running, blocked or failed: its own line (a passing one joins a group). */
  | { readonly kind: 'hook'; readonly item: Extract<Item, { type: 'hook' }> }
  | { readonly kind: 'denied'; readonly item: Extract<Item, { type: 'permission_denied' }> }
  | { readonly kind: 'turn_diff'; readonly item: Extract<Item, { type: 'turn_diff' }> }
  | { readonly kind: 'image'; readonly item: Extract<Item, { type: 'generated_image' }> }
  | { readonly kind: 'plan_proposal'; readonly item: Extract<Item, { type: 'plan_proposal' }> }
  /** A question that stopped pending: a quiet line where it happened (decision 11). */
  | { readonly kind: 'question'; readonly item: Extract<Item, { type: 'question' }> };

export type TranscriptSection =
  | { readonly kind: 'user'; readonly item: Extract<Item, { type: 'user_message' }> }
  | { readonly kind: 'agent'; readonly id: string; readonly blocks: readonly TranscriptBlock[] }
  | { readonly kind: 'compaction'; readonly item: Item }
  | { readonly kind: 'notice'; readonly item: Extract<Item, { type: 'notice' }> };

/**
 * The transcript: user bubbles, and one section per agent turn holding its blocks. Items done
 * under a subagent appear only under its line. Plans go to the plan panel. Consecutive completed
 * thought and tool items form a group. Running items sit where they occurred until they finish.
 */
export function transcriptSections(items: readonly Item[]): TranscriptSection[] {
  const children = subagentChildren(items);
  const sections: TranscriptSection[] = [];
  let blocks: TranscriptBlock[] = [];
  let sectionId: string | null = null;
  let sectionTurn: string | undefined;
  let run: Item[] = [];

  const flushRun = () => {
    const first = run[0];
    if (first !== undefined) blocks.push({ kind: 'activity', id: first.id, items: run });
    run = [];
  };
  const flushSection = () => {
    flushRun();
    if (sectionId !== null && blocks.length > 0) {
      sections.push({ kind: 'agent', id: sectionId, blocks });
    }
    blocks = [];
    sectionId = null;
    sectionTurn = undefined;
  };
  const push = (block: TranscriptBlock) => {
    flushRun();
    blocks.push(block);
  };

  for (const item of items) {
    if (item.parent_item_id !== undefined || isHiddenThought(item)) continue;
    switch (item.type) {
      case 'user_message':
        flushSection();
        sections.push({ kind: 'user', item });
        continue;
      case 'compaction':
        flushSection();
        sections.push({ kind: 'compaction', item });
        continue;
      case 'notice':
        flushSection();
        sections.push({ kind: 'notice', item });
        continue;
      case 'plan':
        continue;
      default:
        break;
    }
    // An agent item: a new section when the turn changed (the agent spoke unprompted).
    if (
      sectionId !== null &&
      item.turn_id !== undefined &&
      sectionTurn !== undefined &&
      item.turn_id !== sectionTurn
    ) {
      flushSection();
    }
    if (sectionId === null) sectionId = item.id;
    sectionTurn ??= item.turn_id;

    if (item.type === 'hook' && (item.status === 'running' || isLoudHook(item))) {
      push({ kind: 'hook', item });
    } else if (isInlineActivity(item)) {
      if (item.status === 'running') push({ kind: 'running', item });
      else run.push(item);
    } else if (item.type === 'assistant_message' && item.text !== '') {
      push({ kind: 'text', item });
    } else if (item.type === 'subagent') {
      push({ kind: 'subagent', item, childrenByParent: children });
    } else if (item.type === 'permission_denied') {
      push({ kind: 'denied', item });
    } else if (item.type === 'turn_diff' && item.changes.length > 0) {
      push({ kind: 'turn_diff', item });
    } else if (item.type === 'generated_image') {
      push({ kind: 'image', item });
    } else if (item.type === 'plan_proposal') {
      push({ kind: 'plan_proposal', item });
    } else if (item.type === 'question') {
      push({ kind: 'question', item });
    }
  }
  flushSection();
  return sections;
}

export function isInlineActivity(item: Item): boolean {
  if (item.type === 'reasoning') {
    return (
      !isHiddenThought(item) &&
      (item.text !== '' || item.status === 'running' || item.started_at_ms !== undefined)
    );
  }
  if (item.type === 'file_change') return item.changes.length > 0;
  if (item.type === 'hook') return true;
  return activityKind(item) !== null;
}

/** A hook that blocked or failed (non-zero exit, or an error outcome). */
export function isLoudHook(item: Extract<Item, { type: 'hook' }>): boolean {
  return item.exit_code === undefined ? item.outcome === 'error' : item.exit_code !== 0;
}

/** Keep textless completed thoughts only when the item measured at least one second. */
function isHiddenThought(item: Item): boolean {
  if (item.type !== 'reasoning' || item.status !== 'completed' || item.text.trim() !== '') {
    return false;
  }
  const { started_at_ms: start, ended_at_ms: end } = item;
  if (start == null || end == null) return true;
  const duration = end - start;
  return !Number.isFinite(duration) || duration < 1_000;
}

/** Whether there is nothing to show yet: the welcome screen. */
export function isWelcome(items: readonly Item[], requestCount: number): boolean {
  return requestCount === 0 && items.every((item) => item.type === 'plan' || isHiddenThought(item));
}

// MARK: - Diffs

export type DiffRow =
  | { readonly kind: 'hunk'; readonly text: string }
  | {
      readonly kind: 'add' | 'remove' | 'context';
      /** New line number for added and context lines, old for removed; null without hunks. */
      readonly number: number | null;
      readonly text: string;
    };

export function fileDisclosureId(itemId: string, path: string): string {
  return `file:${JSON.stringify([itemId, path])}`;
}

export function fileName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
}

/** "Edited", "Created" or "Deleted". */
export function fileChangeVerb(change: FileChange): string {
  switch (change.kind) {
    case 'add':
      return 'Created';
    case 'delete':
      return 'Deleted';
    default:
      return 'Edited';
  }
}

/**
 * A change's rows: with hunks, each hunk's header and its lines numbered; without, the removed
 * and added lines with no numbers.
 */
export function diffRows(change: FileChange): DiffRow[] {
  const rows: DiffRow[] = [];
  const hunks = change.hunks ?? [];
  if (hunks.length > 0) {
    for (const hunk of hunks) {
      rows.push({
        kind: 'hunk',
        text: `@@ -${String(hunk.old_start)},${String(hunk.old_lines)} +${String(hunk.new_start)},${String(hunk.new_lines)} @@`,
      });
      let oldLine = hunk.old_start;
      let newLine = hunk.new_start;
      for (const line of hunk.lines) {
        if (line.startsWith('\\')) continue;
        const text = line.slice(1);
        if (line.startsWith('+')) {
          rows.push({ kind: 'add', number: newLine, text });
          newLine += 1;
        } else if (line.startsWith('-')) {
          rows.push({ kind: 'remove', number: oldLine, text });
          oldLine += 1;
        } else {
          rows.push({ kind: 'context', number: newLine, text });
          oldLine += 1;
          newLine += 1;
        }
      }
    }
    return rows;
  }
  for (const line of change.diff.replace(/\n$/, '').split('\n')) {
    if (line.startsWith('+++') || line.startsWith('---')) continue;
    if (line.startsWith('+')) rows.push({ kind: 'add', number: null, text: line.slice(1) });
    else if (line.startsWith('-')) rows.push({ kind: 'remove', number: null, text: line.slice(1) });
  }
  return rows;
}

/** Added and removed line counts of a change. */
export function diffRowCounts(rows: readonly DiffRow[]): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const row of rows) {
    if (row.kind === 'add') added += 1;
    else if (row.kind === 'remove') removed += 1;
  }
  return { added, removed };
}

/** Keep an inline preview bounded even when the reported diff is large. */
export function diffPreview(rows: readonly DiffRow[], showMore: boolean): readonly DiffRow[] {
  return rows.slice(0, showMore ? 400 : 24);
}

// MARK: - Plan

export type PlanStepState = 'done' | 'active' | 'todo';

export interface PlanProgress {
  readonly done: number;
  readonly total: number;
  readonly steps: readonly { readonly text: string; readonly state: PlanStepState }[];
}

/** The newest todo or plan item with steps, outside subagents. */
export function latestPlan(items: readonly Item[]): PlanProgress | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item?.type !== 'plan' || item.parent_item_id !== undefined) continue;
    if (item.entries.length === 0) continue;
    return planProgress(item.entries);
  }
  return null;
}

export function planProgress(entries: readonly PlanEntry[]): PlanProgress {
  const steps = entries.map((entry): { text: string; state: PlanStepState } => ({
    text: entry.text,
    state:
      entry.status === 'completed' ? 'done' : entry.status === 'in_progress' ? 'active' : 'todo',
  }));
  return { done: steps.filter((s) => s.state === 'done').length, total: steps.length, steps };
}
