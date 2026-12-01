// The agent chat transcript as the design draws it (docs/product/chat-ui.md, CHAT-4.1): the
// conversation's items folded into user bubbles and agent sections, and within a section the
// "Thought" line, activity groups ("Read 3 files, searched 2, ran 1"), the live running line,
// diff cards, subagent cards and dividers. The daemon keeps one item per thing the agent did; the
// client groups them (CHATUI-005). Pure, mirroring the shared Swift views' grouping functions
// (apps/shared/AgentChat) so both clients show the same thing.
import type { FileChange, Item, PlanEntry, Turn } from '../protocol';
import { formatClock, formatDuration, plural, spanSeconds } from './agentChatFormat.ts';

// MARK: - Activity

/** What an activity row counts as in a group's summary. */
export type ActivityKind = 'read' | 'search' | 'command' | 'web' | 'tool';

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
        case 'fetch':
          return 'web';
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
  return item.type === 'command' && (item.exit_code ?? 0) !== 0 && item.status !== 'running';
}

const SUMMARY_PART: Record<ActivityKind, (n: number) => string> = {
  read: (n) => `read ${plural(n, 'file', 'files')}`,
  search: (n) => `searched ${String(n)}`,
  command: (n) => `ran ${String(n)}`,
  web: (n) => `searched the web ${String(n)}`,
  tool: (n) => `used ${plural(n, 'tool', 'tools')}`,
};

/**
 * A group's summary: counts in order of first appearance, joined by commas, first word
 * capitalised, then ", N failed" when any failed. "Read 3 files, searched 2, ran 1".
 */
export function activitySummary(items: readonly Item[]): string {
  const counts = new Map<ActivityKind, number>();
  let failed = 0;
  for (const item of items) {
    const kind = activityKind(item);
    if (kind === null) continue;
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
    if (isFailedItem(item)) failed += 1;
  }
  const parts = [...counts].map(([kind, n]) => SUMMARY_PART[kind](n));
  if (failed > 0) parts.push(`${String(failed)} failed`);
  const text = parts.join(', ');
  return text.charAt(0).toUpperCase() + text.slice(1);
}

const ROW_VERB: Record<ActivityKind, string> = {
  read: 'Read',
  search: 'Searched',
  command: 'Ran',
  web: 'Searched web',
  tool: 'Used',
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
  let target = '';
  let meta: string | null = null;
  switch (item.type) {
    case 'command':
      target = item.command;
      if ((item.exit_code ?? 0) !== 0) meta = `exit ${String(item.exit_code)}`;
      break;
    case 'web_search':
      target = item.query;
      break;
    case 'tool': {
      const title = item.title === '' ? item.name : item.title;
      if (kind === 'read') {
        target = relativeToRoot(title, root);
        if (item.output !== '' && !failed) {
          const lines = item.output.replace(/\n$/, '').split('\n').length;
          meta = plural(lines, 'line', 'lines');
        }
      } else if (kind === 'search') {
        target = title;
        if (item.status === 'completed') {
          meta = plural(nonEmptyLines(item.output), 'match', 'matches');
        }
      } else if (kind === 'command' || kind === 'web') {
        target = title;
      } else {
        target = item.name === '' ? item.title : item.name;
      }
      break;
    }
    default:
      break;
  }
  if (failed && meta === null) meta = 'failed';
  return { id: item.id, kind, verb: ROW_VERB[kind], target, meta, failed };
}

/** The live line under a group: "Running" and the command or tool. */
export function runningTarget(item: Item): string {
  switch (item.type) {
    case 'command':
      return item.command;
    case 'tool':
      return item.title === '' ? item.name : item.title;
    case 'web_search':
      return item.query;
    default:
      return '';
  }
}

// MARK: - Reasoning

/** "Thinking" while it runs, "Thought · 12s" once it ended, "Thought" without times. */
export function thoughtLabel(item: Item): string {
  if (item.status === 'running') return 'Thinking';
  const seconds = spanSeconds(item.started_at_ms, item.ended_at_ms, item.started_at_ms ?? 0);
  if (seconds === null || item.ended_at_ms === undefined) return 'Thought';
  return `Thought · ${formatDuration(seconds)}`;
}

/** The "· 0:14" clock of a running item, or null without a start time. */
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

/** "Explore agent · Map the chat UI"; the title alone when the agent type is not known. */
export function subagentTitle(item: Extract<Item, { type: 'subagent' }>): string {
  const agent = (item.agent ?? '').trim();
  if (agent === '') return item.title;
  const type = agent.charAt(0).toUpperCase() + agent.slice(1);
  return item.title === '' ? `${type} agent` : `${type} agent · ${item.title}`;
}

/**
 * A subagent's duration ("2m 14s"): to its end, to `now` while it and the turn run, or frozen at
 * the turn's end when the turn ended without the subagent reporting completion.
 */
export function subagentDuration(item: Item, turn: Turn | undefined, now: number): string | null {
  let end = item.ended_at_ms;
  if (end === undefined && item.status === 'running') {
    end = turn !== undefined && turn.status !== 'running' ? turn.ended_at_ms : undefined;
  }
  const seconds = spanSeconds(item.started_at_ms, end, now);
  return seconds === null ? null : formatDuration(seconds);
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
  | { readonly kind: 'reasoning'; readonly item: Item }
  | { readonly kind: 'text'; readonly item: Extract<Item, { type: 'assistant_message' }> }
  | { readonly kind: 'activity'; readonly id: string; readonly items: readonly Item[] }
  | { readonly kind: 'running'; readonly item: Item }
  | { readonly kind: 'fileChange'; readonly item: Extract<Item, { type: 'file_change' }> }
  | {
      readonly kind: 'subagent';
      readonly item: Extract<Item, { type: 'subagent' }>;
      readonly children: readonly Item[];
    };

export type TranscriptSection =
  | { readonly kind: 'user'; readonly item: Extract<Item, { type: 'user_message' }> }
  | { readonly kind: 'agent'; readonly id: string; readonly blocks: readonly TranscriptBlock[] }
  | { readonly kind: 'compaction'; readonly item: Item }
  | { readonly kind: 'notice'; readonly item: Extract<Item, { type: 'notice' }> };

/**
 * The transcript: user bubbles, and one section per agent turn holding its blocks. Items done
 * under a subagent appear only in its card; plans go to the plan panel. Consecutive activity items
 * in a section form one group (reasoning between them stays with the group, shown above it); any
 * other block ends the group. A command or tool still running at the end of the transcript is
 * split off as the live line.
 */
export function transcriptSections(items: readonly Item[]): TranscriptSection[] {
  const children = subagentChildren(items);
  const sections: TranscriptSection[] = [];
  let blocks: TranscriptBlock[] = [];
  let sectionId: string | null = null;
  let sectionTurn: string | undefined;
  let run: Item[] = [];
  let runReasoning: Item[] = [];
  let trailingReasoning: Item[] = [];

  const flushRun = () => {
    if (run.length === 0) {
      for (const item of trailingReasoning) blocks.push({ kind: 'reasoning', item });
      trailingReasoning = [];
      return;
    }
    for (const item of runReasoning) blocks.push({ kind: 'reasoning', item });
    blocks.push({ kind: 'activity', id: run[0]?.id ?? '', items: run });
    for (const item of trailingReasoning) blocks.push({ kind: 'reasoning', item });
    run = [];
    runReasoning = [];
    trailingReasoning = [];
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
    if (item.parent_item_id !== undefined) continue;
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

    if (activityKind(item) !== null) {
      // Reasoning seen since the last activity item belongs with this group.
      runReasoning.push(...trailingReasoning);
      trailingReasoning = [];
      run.push(item);
      continue;
    }
    switch (item.type) {
      case 'reasoning':
        if (run.length > 0) trailingReasoning.push(item);
        else blocks.push({ kind: 'reasoning', item });
        break;
      case 'assistant_message':
        if (item.text !== '') push({ kind: 'text', item });
        break;
      case 'file_change':
        push({ kind: 'fileChange', item });
        break;
      case 'subagent':
        push({ kind: 'subagent', item, children: children.get(item.id) ?? [] });
        break;
      default:
        // An item type added after this client was built (CONV-006): nothing to draw.
        break;
    }
  }
  // The live line: a command or tool still running at the very end.
  if (run.length > 0 && trailingReasoning.length === 0) {
    const last = run[run.length - 1];
    if (last !== undefined && last.status === 'running' && last.type !== 'web_search') {
      run = run.slice(0, -1);
      flushRun();
      blocks.push({ kind: 'running', item: last });
    }
  }
  flushSection();
  return sections;
}

/** Whether there is nothing to show yet: the welcome screen. */
export function isWelcome(items: readonly Item[], requestCount: number): boolean {
  return requestCount === 0 && items.every((item) => item.type === 'plan');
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

/** Lines a collapsed diff card shows, and the most an expanded one shows. */
export const DIFF_PREVIEW_CHANGED_LINES = 3;
export const DIFF_EXPANDED_LINES = 400;

/**
 * The rows a diff card shows. Collapsed: up to the third changed line (context before the first
 * change left out, hunk headers kept). Expanded: up to 400 lines. `hidden` counts the lines not
 * shown, for "N more lines".
 */
export function visibleDiffRows(
  rows: readonly DiffRow[],
  expanded: boolean,
): { rows: DiffRow[]; hidden: number } {
  const lineCount = rows.filter((row) => row.kind !== 'hunk').length;
  const shown: DiffRow[] = [];
  let lines = 0;
  if (expanded) {
    for (const row of rows) {
      if (row.kind !== 'hunk') {
        if (lines >= DIFF_EXPANDED_LINES) break;
        lines += 1;
      }
      shown.push(row);
    }
    return { rows: shown, hidden: lineCount - lines };
  }
  let changed = 0;
  let seenChange = false;
  for (const row of rows) {
    if (changed >= DIFF_PREVIEW_CHANGED_LINES) break;
    if (row.kind === 'hunk') {
      shown.push(row);
      continue;
    }
    if (row.kind === 'context' && !seenChange) continue;
    if (row.kind !== 'context') {
      seenChange = true;
      changed += 1;
    }
    shown.push(row);
    lines += 1;
  }
  // Drop a trailing header with no lines under it.
  while (shown.length > 0 && shown[shown.length - 1]?.kind === 'hunk' && lines < lineCount) {
    shown.pop();
  }
  // Leading context that was skipped is still "more lines".
  return { rows: shown, hidden: lineCount - lines };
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
  const steps = entries.map((entry) => ({
    text: entry.text,
    state: (entry.status === 'completed'
      ? 'done'
      : entry.status === 'in_progress'
        ? 'active'
        : 'todo') as PlanStepState,
  }));
  return { done: steps.filter((s) => s.state === 'done').length, total: steps.length, steps };
}
