// The CLI-parity controls around the agent chat (docs/design/cli-parity-brief.md, round 1; the
// CP01–CP03 canvases): the effort chip, the ⚙ Options rows, Shift+Tab's next mode, the ⋯ menu,
// Sessions, the limit chip and the Limits, context and MCP sections of Usage, background shells
// and rewind. Each is derived from what the agent reported and its capabilities, so a control
// the agent does not offer is hidden, not disabled. Pure; the views are in views/chat.
import type {
  ActionResult,
  BackgroundTask,
  Capabilities,
  ContextCategory,
  Item,
  McpServer,
  NativeSession,
  RateLimitWindow,
  RewindOption,
  SessionInfo,
  SessionSetting,
  SettingChoice,
  Snapshot,
} from '../protocol';
import { isConversationRunning, mostConstrained } from './conversation.ts';
import { ageText, formatTokens } from './agentChatFormat.ts';
import type { TriggerCounts } from './agentChatTriggers.ts';
import { type HeaderTier, showsSecondaryChips } from './agentChatSession.ts';

// MARK: - Effort (REQ-CHATUI-061)

export interface EffortChipModel {
  /** The current effort's label, or "Effort" when none is selected. */
  readonly label: string;
  readonly accessibleLabel: string;
  /** The menu's title: "Effort · Opus 5.5". */
  readonly title: string;
  readonly choices: readonly { id: string; label: string; detail?: string; selected: boolean }[];
}

/** The effort chip, or null when the capability is absent or the model lists no efforts. */
export function effortChip(snapshot: Snapshot | null): EffortChipModel | null {
  const session = snapshot?.session;
  const efforts = session?.efforts ?? [];
  if (snapshot?.capabilities.set_effort !== true || efforts.length === 0) return null;
  const current = efforts.find((effort) => effort.id === session?.current_effort);
  const label = current?.label ?? 'Effort';
  const model =
    session?.models?.find((candidate) => candidate.id === session.current_model)?.label ??
    session?.current_model;
  return {
    label,
    accessibleLabel: `Effort: ${label}`,
    title: model === undefined || model === '' ? 'Effort' : `Effort · ${model}`,
    choices: efforts.map((effort) => ({
      id: effort.id,
      label: effort.label,
      ...(effort.description === undefined ? {} : { detail: effort.description }),
      selected: effort.id === current?.id,
    })),
  };
}

/**
 * What to announce when the model changes: "Model: Opus 4.6. Effort: High" when the effort moved,
 * "Model: Haiku 4.5. Effort unavailable" when it went away, else "Model: Opus 4.6".
 */
export function modelChangeAnnouncement(
  model: string,
  before: string | null,
  after: string | null,
): string {
  if (before !== null && after === null) return `Model: ${model}. Effort unavailable`;
  if (after !== null && before !== after) return `Model: ${model}. Effort: ${after}`;
  return `Model: ${model}`;
}

// MARK: - Options

/** How a setting is drawn: a row of segments, a menu, or a switch. */
export type SettingControl =
  | { readonly kind: 'segmented'; readonly choices: readonly SettingChoice[] }
  | { readonly kind: 'menu'; readonly choices: readonly SettingChoice[] }
  | { readonly kind: 'switch'; readonly on: boolean };

/** Segments fit up to this many choices; more become a menu (CP01 D). */
export const SEGMENTED_CHOICE_LIMIT = 4;

export function settingControl(setting: SessionSetting): SettingControl {
  if (setting.kind === 'toggle') return { kind: 'switch', on: setting.current === 'true' };
  const choices = setting.choices ?? [];
  return choices.length <= SEGMENTED_CHOICE_LIMIT
    ? { kind: 'segmented', choices }
    : { kind: 'menu', choices };
}

/** The settings shown under ⚙: those with something to choose. */
export function optionSettings(snapshot: Snapshot | null): readonly SessionSetting[] {
  return (snapshot?.session?.settings ?? []).filter(
    (setting) => setting.kind === 'toggle' || (setting.choices ?? []).length > 0,
  );
}

/** "Fast mode: On", "Sandbox: Read only". */
export function settingAnnouncement(setting: SessionSetting, value: string): string {
  if (setting.kind === 'toggle') return `${setting.label}: ${value === 'true' ? 'On' : 'Off'}`;
  const choice = setting.choices?.find((candidate) => candidate.id === value);
  return `${setting.label}: ${choice?.label ?? value}`;
}

// MARK: - Mode (Shift+Tab, KEY-A)

/** A mode's label, or its ID when the agent did not list it. */
export function modeLabel(session: SessionInfo | undefined, id: string): string {
  return session?.modes?.find((mode) => mode.id === id)?.label ?? id;
}

/**
 * The mode Shift+Tab moves to: the one after the current mode in `mode_cycle`, wrapping; the
 * first when the current mode is not in the cycle. Null when there is no cycle to step through.
 */
export function nextCycleMode(session: SessionInfo | undefined): string | null {
  const cycle = session?.mode_cycle ?? [];
  if (cycle.length === 0) return null;
  const at = session?.current_mode === undefined ? -1 : cycle.indexOf(session.current_mode);
  const next = cycle[(at + 1) % cycle.length] ?? null;
  return next === session?.current_mode ? null : next;
}

// MARK: - Limits and usage

export interface LimitChipModel {
  /** "Limit 86%". */
  readonly label: string;
  readonly accessibleLabel: string;
  /** The most-used warning window's share, 0–100; null when the agent gives none. */
  readonly percent: number | null;
}

function percentOf(utilization: number | undefined): number | null {
  return utilization === undefined
    ? null
    : Math.min(100, Math.max(0, Math.round(utilization * 100)));
}

/** The share of a window at which the chip warns, whatever the agent's own status (decision 5). */
export const LIMIT_WARNING = 0.8;

/** A window at its warning: the agent says so, or 80% or more of it is used. */
export function limitWarns(window: RateLimitWindow): boolean {
  return window.status !== 'ok' || (window.utilization ?? 0) >= LIMIT_WARNING;
}

/** The amber chip beside Usage once any window warns, or null. */
export function limitChip(session: SessionInfo | undefined): LimitChipModel | null {
  const windows = (session?.rate_limits ?? []).filter(limitWarns);
  const worst = mostConstrained(windows);
  if (worst === undefined) return null;
  const percent = percentOf(worst.utilization);
  return percent === null
    ? { label: 'Limit', accessibleLabel: 'Usage limit reached. Show limits', percent: null }
    : {
        label: `Limit ${String(percent)}%`,
        accessibleLabel: `Usage limit ${String(percent)} percent used. Show limits`,
        percent,
      };
}

/** The Limit chip's words at a width: "Limit 87%", then "87%", then the icon alone (null). */
export function limitChipText(chip: LimitChipModel, tier: HeaderTier): string | null {
  switch (tier) {
    case 'full':
      return chip.label;
    case 'compact':
    case 'tight':
      return chip.percent === null ? 'Limit' : `${String(chip.percent)}%`;
    case 'minimal':
      return null;
  }
}

/** "4:00 PM" today, "Thu 9:00 AM" within a week, else "Dec 10, 10:46 PM". */
export function resetTime(at: number, now: number): string {
  const date = new Date(at);
  const today = new Date(now);
  const time = date.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  if (date.toDateString() === today.toDateString()) return time;
  if (at - now < 6 * 24 * 60 * 60 * 1000) {
    return `${date.toLocaleDateString(undefined, { weekday: 'short' })} ${time}`;
  }
  return `${date.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })}, ${time}`;
}

export interface LimitRow {
  readonly id: string;
  readonly label: string;
  readonly percent: number | null;
  readonly warning: boolean;
  /** "Resets 4:00 PM", or null when the agent gave no time or it has passed. */
  readonly reset: string | null;
}

export function limitRows(windows: readonly RateLimitWindow[], now: number): LimitRow[] {
  return windows.map((window) => ({
    id: window.id,
    label: window.label,
    percent: percentOf(window.utilization),
    warning: limitWarns(window),
    reset:
      window.resets_at_ms === undefined || window.resets_at_ms <= now
        ? null
        : `Resets ${resetTime(window.resets_at_ms, now)}`,
  }));
}

export interface ContextSegment {
  readonly name: string;
  readonly tokens: number;
  /** Share of the window (or of the total without one), 0 to 100. */
  readonly share: number;
  readonly style: 'filled' | 'buffer' | 'free';
  /** Which of the bar's colours it takes, in order. */
  readonly tone: number;
}

export interface ContextBreakdownModel {
  readonly segments: readonly ContextSegment[];
  /** "Context: System prompt 3.1k, Messages 47.6k, free 91k". */
  readonly accessibleLabel: string;
}

const isFree = (category: ContextCategory) => /free/i.test(category.name);
const isBuffer = (category: ContextCategory) => /buffer/i.test(category.name);

/** The stacked bar for a `context_breakdown` result (Claude's `get_context_usage`). */
export function contextBreakdown(
  result: Extract<ActionResult, { type: 'context_breakdown' }>,
): ContextBreakdownModel {
  const reported = result.categories.filter((category) => category.tokens > 0);
  const listed = reported.reduce((sum, category) => sum + category.tokens, 0);
  const window = result.window !== undefined && result.window > 0 ? result.window : null;
  const free =
    window !== null && !reported.some(isFree)
      ? Math.max(0, window - Math.max(listed, result.total))
      : 0;
  const scale = window ?? Math.max(1, listed);
  let tone = 0;
  const segments: ContextSegment[] = reported.map((category) => {
    const style = isFree(category) ? 'free' : isBuffer(category) ? 'buffer' : 'filled';
    return {
      name: category.name,
      tokens: category.tokens,
      share: (category.tokens / scale) * 100,
      style,
      tone: style === 'filled' ? tone++ : 0,
    };
  });
  if (free > 0) {
    segments.push({
      name: 'Free space',
      tokens: free,
      share: (free / scale) * 100,
      style: 'free',
      tone: 0,
    });
  }
  const parts = segments.map((segment) =>
    segment.style === 'free'
      ? `free ${formatTokens(segment.tokens)}`
      : `${segment.name} ${formatTokens(segment.tokens)}`,
  );
  return { segments, accessibleLabel: `Context: ${parts.join(', ')}` };
}

export interface McpRow {
  readonly name: string;
  readonly status: string;
  readonly tone: 'ok' | 'warning' | 'error' | 'muted';
  readonly action: {
    readonly kind: 'reconnect' | 'sign_in';
    readonly label: string;
    readonly accessibleLabel: string;
  } | null;
}

/** One row per MCP server, with Reconnect or Sign in where the agent supports `mcp_actions`. */
export function mcpRows(servers: readonly McpServer[], actions: boolean): McpRow[] {
  return servers.map((server) => {
    const reconnect = {
      kind: 'reconnect' as const,
      label: 'Reconnect',
      accessibleLabel: `Reconnect ${server.name}`,
    };
    const signIn = {
      kind: 'sign_in' as const,
      label: 'Sign in',
      accessibleLabel: `Sign in to ${server.name}`,
    };
    switch (server.status) {
      case 'connected':
        return { name: server.name, status: 'Connected', tone: 'ok', action: null };
      case 'failed':
        return {
          name: server.name,
          status: 'Failed',
          tone: 'error',
          action: actions ? reconnect : null,
        };
      case 'needs_auth':
        return {
          name: server.name,
          status: 'Needs sign-in',
          tone: 'warning',
          action: actions ? signIn : null,
        };
      case 'pending':
        return { name: server.name, status: 'Connecting…', tone: 'warning', action: null };
      case 'disabled':
        return { name: server.name, status: 'Disabled', tone: 'muted', action: null };
      default:
        return {
          name: server.name,
          status: server.status.charAt(0).toUpperCase() + server.status.slice(1),
          tone: 'muted',
          action: null,
        };
    }
  });
}

// MARK: - Header overflow

export type HeaderOverflowKind = 'usage' | 'triggers' | 'plan' | 'shells';

export interface HeaderOverflowItem {
  readonly kind: HeaderOverflowKind;
  readonly title: string;
  /** The value on the right: "35% · $47.96", "3 of 5", "2". */
  readonly detail: string | null;
  /** "Usage…, 35% · $47.96". */
  readonly accessibleLabel: string;
}

/**
 * What the ⋯ menu adds below the compact width, for the items the row no longer has room for
 * (Swift `AgentChatHeaderOverflow`): Usage… (context percent and cost), Triggers…, Plan and
 * Background shells. Empty while the row still shows them.
 */
export function headerOverflow(options: {
  readonly tier: HeaderTier;
  /** The context's share in use, 0–100; null without a window. */
  readonly contextPercent: number | null;
  readonly cost: string | null;
  readonly plan: { readonly done: number; readonly total: number } | null;
  readonly shellCount: number;
  /** Null for a chat with no triggers to show. */
  readonly triggers: TriggerCounts | null;
}): HeaderOverflowItem[] {
  if (showsSecondaryChips(options.tier)) return [];
  const item = (kind: HeaderOverflowKind, title: string, detail: string | null) => ({
    kind,
    title,
    detail,
    accessibleLabel: detail === null ? title : `${title}, ${detail}`,
  });
  const usage = [
    options.contextPercent === null ? null : `${String(options.contextPercent)}%`,
    options.cost,
  ]
    .filter((part): part is string => part !== null)
    .join(' · ');
  const items = [item('usage', 'Usage…', usage === '' ? null : usage)];
  const { plan, triggers } = options;
  if (triggers !== null) {
    const { on, paused } = triggers;
    const detail = [
      on > 0 ? `${String(on)} on` : null,
      paused > 0 ? `${String(paused)} paused` : null,
    ]
      .filter((part) => part !== null)
      .join(', ');
    items.push(item('triggers', 'Triggers…', detail === '' ? null : detail));
  }
  if (plan !== null) {
    items.push(item('plan', 'Plan', `${String(plan.done)} of ${String(plan.total)}`));
  }
  const shells = shellsShortChipText(options.shellCount);
  if (shells !== null) items.push(item('shells', 'Background shells', shells));
  return items;
}

// MARK: - ⋯ menu and sessions

export type MoreAction = 'sessions' | 'fork' | 'rename' | 'review' | 'stats' | 'saved_permissions';

export interface MoreMenuItem {
  readonly id: MoreAction;
  readonly label: string;
}

/**
 * The ⋯ menu, gated by capabilities: Sessions…, Fork this chat (when the host can open the new
 * chat), Rename…, then Review… (when the client can show the review picker), Stats and Saved
 * permissions.
 */
export function moreMenu(
  capabilities: Capabilities | undefined,
  options: { readonly review?: boolean; readonly openChat?: boolean } = {},
): MoreMenuItem[] {
  const items: MoreMenuItem[] = [];
  if (capabilities?.list_sessions === true) items.push({ id: 'sessions', label: 'Sessions…' });
  if (capabilities?.fork === true && options.openChat === true) {
    items.push({ id: 'fork', label: 'Fork this chat' });
  }
  if (capabilities?.rename === true) items.push({ id: 'rename', label: 'Rename…' });
  if (options.review === true && capabilities?.review_targets === true) {
    items.push({ id: 'review', label: 'Review…' });
  }
  if (capabilities?.stats === true) items.push({ id: 'stats', label: 'Stats' });
  if (capabilities?.saved_permissions === true) {
    items.push({ id: 'saved_permissions', label: 'Saved permissions' });
  }
  return items;
}

export interface SessionRow {
  readonly id: string;
  readonly title: string;
  readonly current: boolean;
  /** "40 min ago" from when it last changed (or started); null when the agent gives no time. */
  readonly age: string | null;
}

/**
 * The agent's sessions, newest first by when they last changed (or started), with this chat's
 * marked Current and "Untitled" without a name. Sessions without a time keep the agent's order,
 * after the dated ones.
 */
export function sessionRows(
  sessions: readonly NativeSession[],
  currentSessionId: string | undefined,
  now: number = Date.now(),
): SessionRow[] {
  const time = (session: NativeSession) => session.updated_at_ms ?? session.created_at_ms ?? null;
  const dated = sessions.filter((session) => time(session) !== null);
  const undated = sessions.filter((session) => time(session) === null);
  dated.sort((a, b) => (time(b) ?? 0) - (time(a) ?? 0));
  return [...dated, ...undated].map((session) => {
    const at = time(session);
    return {
      id: session.id,
      title: session.label.trim() === '' ? 'Untitled' : session.label,
      current: session.id === currentSessionId,
      age: at === null ? null : ageText(at, now),
    };
  });
}

/**
 * "Fork from here" on a user message (SES-B): Claude, Codex and pi cut a fork at a message; ACP
 * agents copy whole sessions only (they refuse `at_item_id`), so they keep just Fork this chat.
 */
export function canForkFromMessage(snapshot: Snapshot | null): boolean {
  if (snapshot?.capabilities.fork !== true) return false;
  return snapshot.thread.driver !== 'acp';
}

/**
 * Whether "Fork from here" shows on this user message. The fork holds the conversation before
 * the message, so there is nothing to fork before the first one; when earlier history was
 * omitted, the first message shown is not the first.
 */
export function forksFromMessage(snapshot: Snapshot | null, itemId: string): boolean {
  if (snapshot === null || !canForkFromMessage(snapshot)) return false;
  if ((snapshot.omitted_items ?? 0) > 0) return true;
  const first = snapshot.items.find(
    (item) => item.type === 'user_message' && item.parent_item_id === undefined,
  );
  return first !== undefined && first.id !== itemId;
}

// MARK: - Background shells

/** The shells the agent still runs in the background; Stop needs `capabilities.background_tasks`. */
export function runningShells(snapshot: Snapshot | null): BackgroundTask[] {
  return (snapshot?.session?.background_tasks ?? []).filter(
    (task) => task.kind === 'shell' && task.status === 'running',
  );
}

export function shellsChipText(count: number): { label: string; accessibleLabel: string } {
  const plural = count === 1 ? '' : 's';
  return {
    label: `${String(count)} shell${plural}`,
    accessibleLabel: `${String(count)} background shell${plural} running`,
  };
}

/** The compact shells chip: "2"; null at zero. */
export function shellsShortChipText(count: number): string | null {
  return count === 0 ? null : String(count);
}

/** What a shell row names: its command, else its description. */
export function shellName(task: BackgroundTask): string {
  return task.command !== undefined && task.command !== '' ? task.command : task.description;
}

/** "Running · 12 min", "Running · 1 h 5 min"; "Running" without a start time. */
export function shellRunningText(task: BackgroundTask, now: number): string {
  if (task.started_at_ms === undefined) return 'Running';
  const minutes = Math.max(1, Math.floor((now - task.started_at_ms) / 60_000));
  if (minutes < 60) return `Running · ${String(minutes)} min`;
  const rest = minutes % 60;
  return `Running · ${String(Math.floor(minutes / 60))} h${rest === 0 ? '' : ` ${String(rest)} min`}`;
}

// MARK: - Rewind

export interface RewindChoice {
  readonly option: RewindOption;
  readonly disabled: boolean;
  /** The option's own description, or why it waits. */
  readonly description: string;
}

type UserMessage = Extract<Item, { type: 'user_message' }>;

/**
 * The ways to rewind to before this user message: the session's `rewind_options` the item names,
 * in the session's order. Empty without the `rewind` capability. An agent that can redo
 * (OpenCode's undo) refuses while a turn runs, so its options wait for the turn; `agent` names
 * who they wait for.
 */
export function rewindChoices(
  snapshot: Snapshot | null,
  item: UserMessage,
  agent: string,
): RewindChoice[] {
  if (snapshot?.capabilities.rewind !== true) return [];
  const ids = new Set(item.rewind ?? []);
  if (ids.size === 0) return [];
  // Every harness's rewind waits for the turn to end (decision 9).
  const waits = isConversationRunning(snapshot);
  return (snapshot.session?.rewind_options ?? [])
    .filter((option) => ids.has(option.id))
    .map((option) => ({
      option,
      disabled: waits,
      description: waits ? `Available when ${agent} finishes the turn.` : option.description,
    }));
}

/**
 * A rewind that forgets the message puts its text back in the composer, unless the agent can
 * redo it (OpenCode's undo, which stages the prompt itself).
 */
export function rewindRestoresDraft(option: RewindOption, canRedo = false): boolean {
  return option.rewinds_conversation && (!option.restores_files || !canRedo);
}

/** "Undid N messages · Redo": an undo the agent can redo, current until a new turn starts. */
export interface UndoState {
  /** The user and agent messages the undo took out. */
  readonly count: number;
  /** The turn current at the undo; another one means a new prompt ended redo. */
  readonly turnId: string | undefined;
}

/** The undo row after rewinding to `itemId` with `option`; null when the agent cannot redo. */
export function undoAfter(
  snapshot: Snapshot | null,
  itemId: string,
  option: RewindOption,
): UndoState | null {
  if (snapshot?.capabilities.redo !== true || !option.rewinds_conversation) return null;
  const at = snapshot.items.findIndex((item) => item.id === itemId);
  if (at === -1) return null;
  const count = snapshot.items
    .slice(at)
    .filter(
      (item) =>
        item.parent_item_id === undefined &&
        (item.type === 'user_message' || item.type === 'assistant_message'),
    ).length;
  return { count, turnId: snapshot.turn?.id };
}

/** Still redoable: the agent can redo and no new turn has started. */
export function undoIsCurrent(undo: UndoState | null, snapshot: Snapshot | null): boolean {
  return undo !== null && snapshot?.capabilities.redo === true && snapshot.turn?.id === undo.turnId;
}

/** What a finished rewind announces. */
export function rewindAnnouncement(
  option: RewindOption,
  undo: UndoState | null,
  canRedo = false,
): string {
  if (undo !== null) return undidText(undo.count);
  if (rewindRestoresDraft(option, canRedo)) {
    return option.restores_files
      ? 'Restored files and rewound the conversation. Message is back in the composer'
      : 'Conversation rewound. Message is back in the composer';
  }
  if (option.restores_files && !option.rewinds_conversation) {
    return 'Restored files to before this message';
  }
  return 'Rewound to before this message';
}

/** "Undid 3 messages", "Undid 1 message". */
export function undidText(count: number): string {
  return `Undid ${String(count)} message${count === 1 ? '' : 's'}`;
}
