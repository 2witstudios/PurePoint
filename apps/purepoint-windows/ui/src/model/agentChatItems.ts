// The round-2 transcript items (docs/design/cli-parity-brief.md "Round 2 decisions"; CP03, CP04):
// hook and permission-denied lines, diagnostics on an edit, "Changes in this turn", subagent
// progress, web results, generated images, MCP questions and their folded lines, and the plan
// card. Pure: the views in views/chat render what these return.
import type { Diagnostic, FileChange, Item, RuntimeRequest } from '../protocol';
import { formatTokens, plural } from './agentChatFormat.ts';
import { diffRowCounts, diffRows, fileName, isLoudHook } from './agentChatTranscript.ts';

type Of<T extends Item['type']> = Extract<Item, { type: T }>;

// MARK: - Hooks

/** A hook that blocked or failed: amber, opened to what it said. */
export function hookFailed(item: Of<'hook'>): boolean {
  return isLoudHook(item);
}

export interface HookLine {
  /** "Hook PreToolUse:Bash". */
  readonly title: string;
  /** "exit 0", "exit 2 · blocked", "failed", "cancelled"; null when unknown. */
  readonly meta: string | null;
  readonly accessibleLabel: string;
  readonly failed: boolean;
}

export function hookLine(item: Of<'hook'>): HookLine {
  const name = item.name.trim();
  const title = `Hook ${item.event}${name === '' ? '' : `:${name}`}`;
  const failed = hookFailed(item);
  let meta: string | null = null;
  let spoken: string | null = null;
  if (item.exit_code !== undefined) {
    spoken = `exit ${String(item.exit_code)}`;
    meta = item.exit_code === 2 ? `${spoken} · blocked` : spoken;
  } else if (item.outcome === 'error') {
    meta = spoken = 'failed';
  } else if (item.outcome === 'cancelled') {
    meta = spoken = 'cancelled';
  }
  return {
    title,
    meta,
    accessibleLabel: spoken === null ? title : `${title} · ${spoken}`,
    failed,
  };
}

// MARK: - Denials

export interface DeniedLine {
  readonly tool: string;
  /** The command or path it would have touched. */
  readonly target: string | null;
  readonly accessibleLabel: string;
  /** The rule that denied it, or that the person did; shown when the line opens. */
  readonly reason: string | null;
}

export function deniedLine(item: Of<'permission_denied'>): DeniedLine {
  const target = (item.input_summary ?? '').trim() || null;
  const reason = (item.reason ?? '').trim() || null;
  return {
    tool: item.tool,
    target,
    accessibleLabel: target === null ? `Denied ${item.tool}` : `Denied ${item.tool} · ${target}`,
    reason,
  };
}

// MARK: - Diagnostics

const SEVERITY_ORDER: Record<Diagnostic['severity'], number> = {
  error: 0,
  warning: 1,
  info: 2,
  hint: 3,
};

function countSeverity(change: FileChange, severity: Diagnostic['severity']): number {
  return (change.diagnostics ?? []).filter((d) => d.severity === severity).length;
}

/** The red badge on an edit line: errors only (decision 13); warnings show when it opens. */
export function diagnosticsBadge(
  change: FileChange,
): { readonly text: string; readonly accessibleLabel: string } | null {
  const errors = countSeverity(change, 'error');
  if (errors === 0) return null;
  const text = plural(errors, 'error', 'errors');
  return { text, accessibleLabel: `${text} after this edit. Show` };
}

export interface DiagnosticRow {
  readonly severity: Diagnostic['severity'];
  /** "48:34", "9", or null without a line. */
  readonly location: string | null;
  readonly message: string;
  readonly source: string | null;
}

/** Everything reported for the file, errors first, each by line. */
export function diagnosticRows(change: FileChange): DiagnosticRow[] {
  return [...(change.diagnostics ?? [])]
    .sort(
      (a, b) =>
        SEVERITY_ORDER[a.severity] - SEVERITY_ORDER[b.severity] ||
        (a.line ?? Number.MAX_SAFE_INTEGER) - (b.line ?? Number.MAX_SAFE_INTEGER) ||
        (a.column ?? 0) - (b.column ?? 0),
    )
    .map((d) => ({
      severity: d.severity,
      location:
        d.line === undefined
          ? null
          : d.column === undefined
            ? String(d.line)
            : `${String(d.line)}:${String(d.column)}`,
      message: d.message,
      source: d.source ?? null,
    }));
}

/** "2 errors and 1 warning in daemon_launch.rs". */
export function diagnosticsListLabel(change: FileChange): string {
  const errors = countSeverity(change, 'error');
  const warnings = countSeverity(change, 'warning');
  const notes = (change.diagnostics ?? []).length - errors - warnings;
  const parts = [
    errors > 0 ? plural(errors, 'error', 'errors') : null,
    warnings > 0 ? plural(warnings, 'warning', 'warnings') : null,
    notes > 0 ? plural(notes, 'note', 'notes') : null,
  ].filter((part): part is string => part !== null);
  const last = parts.pop();
  const list = parts.length === 0 ? (last ?? '') : `${parts.join(', ')} and ${last ?? ''}`;
  return `${list} in ${fileName(change.path)}`;
}

// MARK: - Changes in this turn

export interface TurnDiffSummary {
  readonly files: number;
  readonly added: number;
  readonly removed: number;
  /** "Changes in this turn · 3 files"; the line counts follow in color. */
  readonly title: string;
  readonly accessibleLabel: string;
}

export function turnDiffSummary(changes: readonly FileChange[]): TurnDiffSummary {
  let added = 0;
  let removed = 0;
  for (const change of changes) {
    const counts = diffRowCounts(diffRows(change));
    added += counts.added;
    removed += counts.removed;
  }
  const title = `Changes in this turn · ${plural(changes.length, 'file', 'files')}`;
  return {
    files: changes.length,
    added,
    removed,
    title,
    accessibleLabel: `${title} +${String(added)} −${String(removed)}`,
  };
}

// MARK: - Subagents

/** "18.4k tokens · 9 tool uses · Grep" while it runs; the last tool drops when it ends. */
export function subagentProgressLine(item: Of<'subagent'>, running: boolean): string | null {
  const progress = item.progress;
  if (progress === undefined) return null;
  const parts: string[] = [];
  if (progress.tokens !== undefined) parts.push(`${formatTokens(progress.tokens)} tokens`);
  if (progress.tool_uses !== undefined) {
    parts.push(plural(progress.tool_uses, 'tool use', 'tool uses'));
  }
  if (running && (progress.last_tool ?? '') !== '') parts.push(progress.last_tool ?? '');
  if (parts.length === 0 && (progress.summary ?? '').trim() !== '') {
    return (progress.summary ?? '').trim();
  }
  return parts.length === 0 ? null : parts.join(' · ');
}

function spokenDuration(ms: number): string {
  const total = Math.max(1, Math.round(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  return [
    hours > 0 ? plural(hours, 'hour', 'hours') : null,
    minutes > 0 ? plural(minutes, 'minute', 'minutes') : null,
    seconds > 0 ? plural(seconds, 'second', 'seconds') : null,
  ]
    .filter((part): part is string => part !== null)
    .join(' ');
}

/** "Explore agent, map it, running"; "…, finished, 2 minutes 14 seconds". */
export function subagentAccessibleLabel(
  title: string,
  running: boolean,
  durationMs: number | null,
): string {
  if (running) return `${title}, running`;
  return durationMs === null
    ? `${title}, finished`
    : `${title}, finished, ${spokenDuration(durationMs)}`;
}

// MARK: - Web results and images

/** "developer.apple.com" for a result link; the text itself when it is not a URL. */
export function webResultDomain(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, '');
  } catch {
    return url;
  }
}

export function generatedImageLabel(item: Of<'generated_image'>): string {
  const prompt = (item.revised_prompt ?? item.prompt ?? '').trim();
  return prompt === '' ? 'Generated image. Enlarge' : `Generated image: ${prompt}. Enlarge`;
}

/** The daemon serves only PNG and GIF images an agent generated. */
export function generatedImageMime(item: Of<'generated_image'>): string {
  return /\.gif$/i.test(item.path ?? '') ? 'image/gif' : 'image/png';
}

// MARK: - Questions

export interface McpQuestion {
  /** A form from the server's schema, or a page to open (URL mode). */
  readonly kind: 'form' | 'url';
  readonly server: string;
  readonly title: string;
  /** The server's message under the title, when it gave a title too. */
  readonly message: string | null;
}

/**
 * An MCP server's question (elicitation), or null for any other request. A page to open comes as
 * a question from Claude and as a tool request from Codex; a form is always a question.
 */
export function mcpQuestion(request: RuntimeRequest): McpQuestion | null {
  if ((request.server ?? '') === '') return null;
  const url = (request.url ?? '') !== '';
  if (!url && request.kind !== 'question') return null;
  return {
    kind: url ? 'url' : 'form',
    server: request.server ?? '',
    title: request.title,
    message: (request.detail ?? '').trim() || null,
  };
}

/**
 * The quiet line a question leaves in the transcript once it stops pending (decision 11):
 * "Sent to linear · Engine, High", "Declined linear’s request", "Signed in to github",
 * "Sign-in cancelled · github", "Answered · …", or "Declined the question" without a server.
 */
export function questionLine(item: Of<'question'>): string {
  const { server, summary } = item;
  const answers = summary === undefined || summary.trim() === '' ? '' : ` · ${summary.trim()}`;
  switch (item.outcome) {
    case 'answered':
      if (server === undefined) return `Answered${answers}`;
      return item.page === true ? `Signed in to ${server}` : `Sent to ${server}${answers}`;
    case 'declined':
      return server === undefined ? 'Declined the question' : `Declined ${server}’s request`;
    case 'cancelled':
      if (server === undefined) return 'Cancelled the question';
      return item.page === true ? `Sign-in cancelled · ${server}` : `Cancelled ${server}’s request`;
  }
}

// MARK: - Plan card

/**
 * The Codex plan card: `open` with Implement plan / Keep planning while it is the newest plan
 * and nothing was sent after it; `plain` without the buttons while a turn runs or the agent
 * cannot implement it; `collapsed` to a "Plan" line once superseded (decision 14).
 */
export function planCardState(
  items: readonly Item[],
  plan: Of<'plan_proposal'>,
  options: { readonly canImplement: boolean; readonly running: boolean },
): 'open' | 'plain' | 'collapsed' {
  const at = items.findIndex((item) => item.id === plan.id);
  const later = at === -1 ? [] : items.slice(at + 1);
  if (later.some((item) => item.type === 'user_message' || item.type === 'plan_proposal')) {
    return 'collapsed';
  }
  return options.canImplement && !options.running ? 'open' : 'plain';
}
