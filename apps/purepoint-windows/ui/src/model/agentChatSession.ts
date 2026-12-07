// What the agent chat shows about the session around the transcript (docs/product/chat-ui.md,
// CHAT-4.1/4.2): the header's title, subtitle and status pill, the context ring and cost, the
// usage popover's rows, the banners (usage limit, lost connection, sign-in) and how an approval,
// question or plan card is labelled. Each value is shown only when the agent sent the data and
// supports the control (CHATUI-004). Pure, mirroring the shared Swift views (apps/shared/AgentChat).
import type {
  AgentHealth,
  FileChange,
  Item,
  RequestOption,
  RuntimeRequest,
  Snapshot,
} from '../protocol';
import {
  contextPercent,
  elapsedSeconds,
  formatClock,
  formatCost,
  formatTokens,
} from './agentChatFormat.ts';

// MARK: - Names

/** The agent's display name in labels: Claude, Codex, OpenCode, or its configured name. */
export function agentDisplayName(agentType: string, configuredName: string): string {
  switch (agentType) {
    case 'claude':
      return 'Claude';
    case 'codex':
      return 'Codex';
    case 'opencode':
      return 'OpenCode';
    default:
      if (configuredName !== '') return configuredName;
      return agentType === '' ? 'Agent' : agentType.charAt(0).toUpperCase() + agentType.slice(1);
  }
}

/** The agent's own login command, run in a terminal by "Sign in"; null when not known. */
export function agentLoginCommand(agentType: string): string | null {
  switch (agentType) {
    case 'claude':
      return 'claude /login';
    case 'codex':
      return 'codex login';
    case 'opencode':
      return 'opencode auth login';
    default:
      return null;
  }
}

// MARK: - Header

export interface HeaderText {
  readonly title: string;
  readonly subtitle: string;
}

/**
 * The header's two lines. A new chat: "New chat · Claude" over "project · branch". Otherwise the
 * session title (or the agent's name) over "Claude · project · branch"; the branch is left out
 * outside a worktree.
 */
export function headerText(options: {
  agent: string;
  title: string | undefined;
  project: string | null;
  branch: string | null;
  welcome: boolean;
}): HeaderText {
  const place = [options.project, options.branch].filter(
    (part): part is string => part !== null && part !== '',
  );
  if (options.welcome) {
    return { title: `New chat · ${options.agent}`, subtitle: place.join(' · ') };
  }
  const title = (options.title ?? '').trim();
  return {
    title: title === '' ? options.agent : title,
    subtitle: [options.agent, ...place].join(' · '),
  };
}

/** The pill's colour: green dot, accent, amber (a retry or limit), blue (waiting) or red. */
export type ChatStatusKind = 'ready' | 'working' | 'compacting' | 'warning' | 'waiting' | 'failed';

export interface ChatStatus {
  readonly kind: ChatStatusKind;
  /** What the pill reads: "Ready", "Working · 0:48", "Retrying 2/5 · 0:08". */
  readonly label: string;
  /** What a screen reader says: "Status: Retrying, attempt 2 of 5". */
  readonly accessibleLabel: string;
  /** A spinner instead of the dot: the agent is waiting to try again or compacting. */
  readonly spinner: boolean;
}

function countdown(at: number | undefined, now: number): number | null {
  if (at === undefined || at <= now) return null;
  return Math.ceil((at - now) / 1000);
}

/**
 * "Ready", or "Working · 0:48" from the turn's start while it runs; "Waiting for you" while it
 * waits on an approval or question; "Failed" after a failed turn. A transient pause the agent
 * reports (`session.activity`) takes the pill while it lasts (CP02): "Retrying 2/5 · 0:08",
 * "Overloaded · retry in 8s", "Compacting · 0:21", "Rate limited", "Error" (Swift
 * `AgentChatStatus.derive`).
 */
export function chatStatus(
  snapshot: Snapshot | null,
  now: number,
  /** A review this client started is running (decision 16: "Reviewing"). */
  reviewing = false,
): ChatStatus {
  if (snapshot?.turn?.status === 'running' && snapshot.requests.length > 0) {
    return {
      kind: 'waiting',
      label: 'Waiting for you',
      accessibleLabel: 'Status: Waiting for you',
      spinner: false,
    };
  }
  const activity = snapshot?.session?.activity;
  const since = activity === undefined ? 0 : formatClock(elapsedSeconds(activity.since_ms, now));
  switch (activity?.kind) {
    case 'retrying': {
      const { attempt, max_attempts: max } = activity;
      const count =
        attempt === undefined
          ? ''
          : max === undefined
            ? ` ${String(attempt)}`
            : ` ${String(attempt)}/${String(max)}`;
      return {
        kind: 'warning',
        label: `Retrying${count} · ${String(since)}`,
        accessibleLabel:
          attempt === undefined
            ? 'Status: Retrying'
            : max === undefined
              ? `Status: Retrying, attempt ${String(attempt)}`
              : `Status: Retrying, attempt ${String(attempt)} of ${String(max)}`,
        spinner: true,
      };
    }
    case 'overloaded': {
      const left = countdown(activity.next_retry_at_ms, now);
      return {
        kind: 'warning',
        label: left === null ? 'Overloaded' : `Overloaded · retry in ${String(left)}s`,
        accessibleLabel: 'Status: Overloaded, retrying',
        spinner: true,
      };
    }
    case 'rate_limited': {
      const left = countdown(activity.next_retry_at_ms, now);
      return {
        kind: 'warning',
        label: left === null ? 'Rate limited' : `Rate limited · retry in ${String(left)}s`,
        accessibleLabel: 'Status: Rate limited',
        spinner: left !== null,
      };
    }
    case 'compacting':
      return {
        kind: 'compacting',
        label: `Compacting · ${String(since)}`,
        accessibleLabel: 'Status: Compacting',
        spinner: true,
      };
    case 'error':
      return {
        kind: 'failed',
        label: 'Error',
        accessibleLabel: 'Status: Error',
        spinner: false,
      };
    default:
      break;
  }
  const turn = snapshot?.turn;
  if (turn?.status === 'failed') {
    return { kind: 'failed', label: 'Failed', accessibleLabel: 'Status: Failed', spinner: false };
  }
  if (turn?.status !== 'running') {
    return { kind: 'ready', label: 'Ready', accessibleLabel: 'Status: Ready', spinner: false };
  }
  const word = reviewing ? 'Reviewing' : 'Working';
  return {
    kind: 'working',
    label: `${word} · ${formatClock(elapsedSeconds(turn.started_at_ms, now))}`,
    accessibleLabel: `Status: ${word}`,
    spinner: false,
  };
}

// MARK: - Usage

export interface UsageRow {
  readonly label: string;
  readonly value: string;
}

export interface McpSummary {
  readonly text: string;
  /** all: every server connected; some: some are; none: none are. */
  readonly health: 'all' | 'some' | 'none';
}

export interface UsageSummary {
  readonly used: number;
  readonly window: number | null;
  readonly percent: number | null;
  /** The ring's text: "38%", or the token count without a window. */
  readonly badge: string;
  /** The accessibility label of the ring button. */
  readonly label: string;
  /** "76k of 200k", or "76k" without a window. */
  readonly headline: string;
  readonly rows: readonly UsageRow[];
}

/** Cost to show, only with the `cost` capability and a reported cost. */
export function chatCost(snapshot: Snapshot | null): string | null {
  const cost = snapshot?.session?.usage?.cost;
  if (snapshot?.capabilities.cost !== true || cost === undefined) return null;
  return formatCost(cost.amount, cost.currency);
}

/** The context ring and popover numbers; null with no usage. */
export function usageSummary(snapshot: Snapshot | null): UsageSummary | null {
  const usage = snapshot?.session?.usage;
  if (usage === undefined) return null;
  const used = usage.context_used;
  const window =
    usage.context_window !== undefined && usage.context_window > 0 ? usage.context_window : null;
  const percent = window === null ? null : contextPercent(used, window);
  const rows: UsageRow[] = [];
  const total = usage.total ?? usage.last;
  if (total !== undefined) {
    rows.push({ label: 'Input', value: formatTokens(total.input_tokens) });
    rows.push({ label: 'Cached', value: formatTokens(total.cache_read_tokens) });
    rows.push({ label: 'Output', value: formatTokens(total.output_tokens) });
    // Codex and OpenCode count reasoning apart (OC-E).
    if (total.reasoning_tokens > 0) {
      rows.push({ label: 'Reasoning', value: formatTokens(total.reasoning_tokens) });
    }
  }
  const cost = chatCost(snapshot);
  if (cost !== null) rows.push({ label: 'Cost this chat', value: cost });
  return {
    used,
    window,
    percent,
    badge: percent === null ? formatTokens(used) : `${String(percent)}%`,
    label:
      percent === null || window === null
        ? `Context used: ${formatTokens(used)} tokens`
        : `Context used: ${String(percent)} percent of ${formatTokens(window)} tokens`,
    headline:
      window === null ? formatTokens(used) : `${formatTokens(used)} of ${formatTokens(window)}`,
    rows,
  };
}

/** The current model's label, as the agent names it. */
export function currentModelLabel(snapshot: Snapshot | null): string | null {
  const session = snapshot?.session;
  const id = session?.current_model ?? snapshot?.thread.model;
  if (id === undefined || id === '') return null;
  return session?.models?.find((model) => model.id === id)?.label ?? id;
}

/** The current mode's label; null when the agent has not said. */
export function currentModeLabel(snapshot: Snapshot | null): string | null {
  const session = snapshot?.session;
  const id = session?.current_mode;
  if (id === undefined || id === '') return null;
  return session?.modes?.find((mode) => mode.id === id)?.label ?? id;
}

/** "3 connected" or "2 of 3 connected"; null with no MCP data. */
export function mcpSummary(snapshot: Snapshot | null): McpSummary | null {
  const servers = snapshot?.session?.mcp_servers;
  if (servers === undefined || servers.length === 0) return null;
  const connected = servers.filter((server) => server.status === 'connected').length;
  const total = servers.length;
  return {
    text:
      connected === total
        ? `${String(total)} connected`
        : `${String(connected)} of ${String(total)} connected`,
    health: connected === total ? 'all' : connected === 0 ? 'none' : 'some',
  };
}

/** The account's plan, never its email; null with no account or plan. */
export function accountPlan(snapshot: Snapshot | null): string | null {
  const plan = snapshot?.session?.account?.plan;
  return plan === undefined || plan.trim() === '' ? null : plan;
}

// MARK: - Banners

export type ChatBanner =
  | { readonly kind: 'usageLimit'; readonly resetsAtMs: number | null }
  | { readonly kind: 'lostConnection' }
  /** The agent's own reason the turn failed (OpenCode provider errors arrive only this way). */
  | { readonly kind: 'turnError'; readonly message: string }
  | { readonly kind: 'retryAfterSignIn' }
  | { readonly kind: 'signIn' };

/**
 * The banners to show. Usage limit: the turn failed as `usage_limit` or the rate limit is
 * reached (the reset time only while still ahead). Sign-in: an auth failure awaiting
 * signed-in health, or signed-out health before a successful turn. Once health confirms sign-in,
 * offer Retry for the failed message. Lost connection covers other turn failures.
 */
export function chatBanners(
  snapshot: Snapshot | null,
  health: AgentHealth | null,
  now: number,
): ChatBanner[] {
  const banners: ChatBanner[] = [];
  const turn = snapshot?.turn;
  const failed = turn?.status === 'failed';
  const authFailure = failed && turn.failure === 'auth';
  const future = (at: number | undefined) => (at !== undefined && at > now ? at : null);
  const limit = snapshot?.session?.rate_limit;
  if (failed && turn.failure === 'usage_limit') {
    banners.push({
      kind: 'usageLimit',
      resetsAtMs: future(turn.retry_at_ms) ?? future(limit?.resets_at_ms),
    });
  } else if (limit?.status === 'limited') {
    banners.push({ kind: 'usageLimit', resetsAtMs: future(limit.resets_at_ms) });
  }
  if (
    (authFailure && health?.signed_in !== true) ||
    (health?.signed_in === false && turn?.status !== 'completed')
  ) {
    banners.push({ kind: 'signIn' });
  } else if (authFailure) {
    banners.push({ kind: 'retryAfterSignIn' });
  } else if (failed && turn.failure !== 'usage_limit') {
    const message = turn.error?.trim() ?? '';
    const noticed = (snapshot?.items ?? []).some(
      (item) => item.type === 'notice' && item.level === 'error' && item.turn_id === turn.id,
    );
    banners.push(
      message !== '' && !noticed ? { kind: 'turnError', message } : { kind: 'lostConnection' },
    );
  }
  return banners;
}

// MARK: - Approvals

export type ApprovalKind = 'command' | 'edit' | 'tool' | 'question' | 'plan';

export interface ApprovalButton {
  readonly option: RequestOption;
  readonly label: string;
  /** primary: the one filled accent button; secondary: outlined; deny: plain, at the right. */
  readonly role: 'primary' | 'secondary' | 'deny';
}

export interface ApprovalCard {
  readonly kind: ApprovalKind;
  readonly title: string;
  /**
   * Why the agent asks: a safety check's decision reason, shown under the heading in the warning
   * colour. From the request's `reason`; until the kit pin carries that field, from the text after
   * " — " in its title. Null when it has none.
   */
  readonly reason: string | null;
  readonly buttons: readonly ApprovalButton[];
}

const REASON_SEPARATOR = ' — ';

/**
 * A request as the kit is adding it: cli-claude's structured `reason`. Drop this once the
 * generated RuntimeRequest has the field.
 */
export type ReasonedRequest = RuntimeRequest & { readonly reason?: string };

/**
 * The request's subject and reason: its `reason` field when it has one (the title is then plain),
 * else the title split at the first " — ".
 */
function requestParts(request: ReasonedRequest): { subject: string; reason: string | null } {
  if (request.reason !== undefined) {
    const reason = request.reason.trim();
    return { subject: request.title, reason: reason === '' ? null : reason };
  }
  return titleParts(request.title);
}

/** A request title split into its subject and the reason after the first " — ", if any. */
function titleParts(title: string): { subject: string; reason: string | null } {
  const at = title.indexOf(REASON_SEPARATOR);
  if (at < 0) return { subject: title, reason: null };
  const reason = title.slice(at + REASON_SEPARATOR.length).trim();
  return reason === ''
    ? { subject: title.slice(0, at), reason: null }
    : { subject: title.slice(0, at), reason };
}

const isDeny = (option: RequestOption) => option.kind === 'deny' || option.kind === 'cancel';
const isAllow = (option: RequestOption) => !isDeny(option);

function approvalKind(request: RuntimeRequest): ApprovalKind {
  switch (request.kind) {
    case 'command':
      return 'command';
    case 'file_change':
      return 'edit';
    case 'question':
      return 'question';
    case 'plan':
      return 'plan';
    default:
      return (request.questions ?? []).length > 0 ? 'question' : 'tool';
  }
}

function buttonLabel(kind: ApprovalKind, option: RequestOption): string {
  if (isDeny(option)) return kind === 'plan' ? 'Keep planning' : 'Deny';
  switch (kind) {
    case 'plan':
      return option.kind === 'allow_once' || option.kind === 'allow_session'
        ? 'Start building'
        : option.label;
    case 'edit':
      if (option.kind === 'allow_once') return 'Apply';
      if (option.kind === 'allow_session') return 'Apply all edits this session';
      return option.label;
    default:
      return option.kind === 'allow_once' ? 'Allow' : option.label;
  }
}

/**
 * A request's card: its title and the agent's own options as buttons — exactly one primary (the
 * allow-once option, else the first allowing one), the rest outlined, Deny plain at the right.
 */
export function approvalCard(request: ReasonedRequest): ApprovalCard {
  const kind = approvalKind(request);
  const options = request.options ?? [];
  const primary =
    options.find((option) => option.kind === 'allow_once') ?? options.find(isAllow) ?? null;
  const allows = options.filter(isAllow);
  const ordered = [
    ...(primary === null ? [] : [primary]),
    ...allows.filter((option) => option !== primary),
    ...options.filter(isDeny),
  ];
  const buttons = ordered.map((option): ApprovalButton => ({
    option,
    label: buttonLabel(kind, option),
    role: option === primary ? 'primary' : isDeny(option) ? 'deny' : 'secondary',
  }));
  const parts =
    kind === 'question' ? { subject: request.title, reason: null } : requestParts(request);
  let title: string;
  switch (kind) {
    case 'command':
      title = 'Run this command?';
      break;
    case 'edit':
      title = 'Edit';
      break;
    case 'plan':
      title = 'Plan';
      break;
    case 'question':
      // One question names the card; several go by the request's title (as on macOS).
      title =
        request.questions?.length === 1 ? (request.questions[0]?.question ?? '') : request.title;
      break;
    case 'tool': {
      const base = parts.subject.trim().replace(/\?+$/, '');
      title = `${base === '' ? 'Allow' : base}?`;
      break;
    }
  }
  return { kind, title, reason: parts.reason, buttons };
}

/** The file change an edit approval is about, from the item it names. */
export function approvalFileChange(
  request: RuntimeRequest,
  items: readonly Item[],
): FileChange | null {
  if (request.item_id !== undefined) {
    const item = items.find((candidate) => candidate.id === request.item_id);
    if (item?.type === 'file_change') return item.changes[0] ?? null;
  }
  return null;
}

/** A plan's numbered steps, from list lines in its text; null when it has none. */
export function planSteps(text: string): string[] | null {
  const steps: string[] = [];
  let marked = false;
  for (const raw of text.split('\n')) {
    const line = raw.trim();
    if (line === '') continue;
    const match = /^(?:\d+[.)]|[-*+])\s+(.*)$/.exec(line);
    if (match !== null) {
      marked = true;
      steps.push(match[1] ?? '');
    } else if (marked && steps.length > 0) {
      steps[steps.length - 1] = `${steps[steps.length - 1] ?? ''} ${line}`;
    }
  }
  return marked ? steps : null;
}

// MARK: - Queue

/** A queued message on one line, in quotes: “Also update the Linux guide”. */
export function queuedChipText(text: string): string {
  const prefix = text.match(/^[\s\S]{0,160}/u)?.[0] ?? '';
  const suffix = prefix.length < text.length ? '…' : '';
  return `“${prefix.replace(/\s+/g, ' ').trim()}${suffix}”`;
}
