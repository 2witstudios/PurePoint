// The chat agent conversation model (crates/pu-core/src/conversation). The wire types are
// generated; this is the pure logic the views share with the macOS app
// (Models/Conversation.swift): the event fold, diff counts, and a question card's answers and pages.
import type {
  AgentHealth,
  Decision,
  Delivery,
  Event,
  Item,
  Question,
  RateLimit,
  RateLimitStatus,
  RateLimitWindow,
  RuntimeRequest,
  SessionInfo,
  SessionInfoUpdate,
  Sender,
  Snapshot,
  Turn,
} from '../protocol';

/** Mesh member ID to computer name, from the daemon's mesh roster (policy members). */
export type MeshMemberNames = ReadonlyMap<string, string>;

/**
 * A user message's caption: who sent it, or undefined for the user's own. A message from another
 * mesh computer (P3 ruling 11) reads "from <computer>": its roster name when known, else the member
 * ID its daemon verified; the caller's claimed id and name are not shown
 * (docs/reference/fixtures/sender-labels).
 */
export function senderLabel(
  sender: Sender | null | undefined,
  meshMemberNames?: MeshMemberNames,
): string | undefined {
  switch (sender?.source) {
    case 'mesh_peer': {
      const machine = sender.machine;
      if (machine === undefined || machine === '') return 'from another machine';
      const name = meshMemberNames?.get(machine);
      return `from ${name === undefined || name === '' ? machine : name}`;
    }
    case 'managed_agent':
      return sender.name ?? sender.id;
    case 'unresolved_agent':
      return 'Unresolved agent';
    case 'cli':
      return 'CLI';
    case 'trigger':
      return sender.name === undefined ? 'Trigger' : `Sent by trigger: ${sender.name}`;
    default:
      return undefined;
  }
}

/** A queued message's sender: "You" for the app's own, "Unattributed" when nobody is named. */
export function queuedSenderLabel(
  sender: Sender | null | undefined,
  meshMemberNames?: MeshMemberNames,
): string {
  if (sender?.source === 'ui') return 'You';
  return senderLabel(sender, meshMemberNames) ?? 'Unattributed';
}

/** The mesh computers that sent these messages, sorted, for loading their names. */
export function meshPeerMachines(senders: Iterable<Sender | null | undefined>): readonly string[] {
  const machines = new Set<string>();
  for (const sender of senders) {
    if (sender?.source === 'mesh_peer' && sender.machine) machines.add(sender.machine);
  }
  return [...machines].sort();
}

export function deliveryLabel(delivery: Delivery | undefined): string | undefined {
  if (delivery?.stop_reason === 'max_tokens') return 'Token limit reached';
  if (delivery?.stop_reason === 'max_turn_requests') return 'Request limit reached';
  switch (delivery?.state) {
    case 'starting':
      return 'Awaiting agent acceptance';
    case 'uncertain':
      return 'Delivery or outcome uncertain';
    case 'failed':
      return 'Turn failed';
    case 'interrupted':
      return 'Turn stopped';
    case 'withdrawn':
      return 'Withdrawn';
    default:
      return steeringLabel(delivery);
  }
}

export function steeringLabel(delivery: Delivery | undefined): string | undefined {
  if (delivery?.native_inbox_accepted) return 'Accepted by native inbox';
  switch (delivery?.steer_outcome) {
    case 'pending':
      return 'Awaiting steering acknowledgement';
    case 'interrupted_and_sent_next':
      return 'Interrupted and sent next';
    case 'queued_for_next_turn':
      return 'Queued for next turn';
    case 'uncertain':
      return 'Steering outcome uncertain';
    default:
      return undefined;
  }
}

export function steeringActionLabel(snapshot: Snapshot | null): string | undefined {
  if (snapshot?.capabilities.steer !== true) return undefined;
  if (snapshot.thread.driver === 'claude') return 'Interrupt and send next';
  if (snapshot.thread.driver === 'codex') return 'Steer current turn';
  return undefined;
}

const CHAT_PREFERENCE_KEY = 'PP_openAgentsAsChat';

/** Whether new agents open as chats. On unless the person turned it off. */
export function opensAgentsAsChat(storage: Pick<Storage, 'getItem'> = localStorage): boolean {
  return storage.getItem(CHAT_PREFERENCE_KEY) !== 'false';
}

export function setOpensAgentsAsChat(
  enabled: boolean,
  storage: Pick<Storage, 'setItem'> = localStorage,
): void {
  storage.setItem(CHAT_PREFERENCE_KEY, enabled ? 'true' : 'false');
}

/** Leave the mode to the daemon unless the person chose terminals. */
export function spawnMode(enabled: boolean = opensAgentsAsChat()): 'terminal' | null {
  return enabled ? null : 'terminal';
}

function appendText(item: Item, text: string): Item {
  switch (item.type) {
    case 'user_message':
    case 'assistant_message':
    case 'reasoning':
    case 'notice':
    case 'plan_proposal':
      return { ...item, text: item.text + text };
    case 'command':
    case 'tool':
    case 'hook':
      return { ...item, output: item.output + text };
    case 'permission_denied':
    case 'turn_diff':
    case 'generated_image':
    case 'file_change':
    case 'plan':
    case 'web_search':
    case 'compaction':
    case 'subagent':
      return item;
    default:
      // An item type added after this client was built (CONV-006).
      return item;
  }
}

/**
 * The item with the times it started and ended: its own, else the copy already held, else `now`.
 * The daemon publishes items already stamped (`Conversation::stamp`), so this only fills what an
 * older daemon left out.
 */
function stampItem(item: Item, held: Item | undefined, now: number): Item {
  const started = item.started_at_ms ?? held?.started_at_ms ?? now;
  const ended =
    item.status === 'running' ? item.ended_at_ms : (item.ended_at_ms ?? held?.ended_at_ms ?? now);
  return {
    ...item,
    started_at_ms: started,
    ...(ended === undefined ? {} : { ended_at_ms: ended }),
  };
}

/** Utilization at or above which a window warns when the agent gives no status. */
export const RATE_LIMIT_WARNING_AT = 0.8;

/**
 * The status to show for a usage-limit window: the agent's own, else derived from utilization
 * (`RateLimitStatus::derive` in the daemon).
 */
export function rateLimitStatus(
  reported: RateLimitStatus | undefined,
  utilization: number | undefined,
): RateLimitStatus {
  const derived: RateLimitStatus =
    utilization === undefined
      ? 'ok'
      : utilization >= 1
        ? 'limited'
        : utilization >= RATE_LIMIT_WARNING_AT
          ? 'warning'
          : 'ok';
  return reported === undefined || reported === 'ok' ? derived : reported;
}

const SEVERITY: Record<RateLimitStatus, number> = { ok: 0, warning: 1, limited: 2 };

/** The single limit older views show: the most constrained window (`most_constrained`). */
export function mostConstrained(windows: readonly RateLimitWindow[]): RateLimit | undefined {
  let worst: RateLimitWindow | undefined;
  for (const window of windows) {
    if (worst === undefined) {
      worst = window;
      continue;
    }
    const bySeverity = SEVERITY[window.status] - SEVERITY[worst.status];
    const byUse = (window.utilization ?? 0) - (worst.utilization ?? 0);
    const byReset =
      (worst.resets_at_ms ?? Number.MAX_SAFE_INTEGER) -
      (window.resets_at_ms ?? Number.MAX_SAFE_INTEGER);
    if (bySeverity > 0 || (bySeverity === 0 && (byUse > 0 || (byUse === 0 && byReset > 0)))) {
      worst = window;
    }
  }
  if (worst === undefined) return undefined;
  return {
    status: worst.status,
    ...(worst.utilization === undefined ? {} : { utilization: worst.utilization }),
    ...(worst.resets_at_ms === undefined ? {} : { resets_at_ms: worst.resets_at_ms }),
  };
}

/** The session info with every field the update names replaced; the rest kept. */
export function mergeSessionInfo(
  session: SessionInfo | undefined,
  update: SessionInfoUpdate,
): SessionInfo {
  const merged: SessionInfo = { ...session };
  if (update.title !== undefined) merged.title = update.title;
  if (update.current_model !== undefined) merged.current_model = update.current_model;
  if (update.current_mode !== undefined) merged.current_mode = update.current_mode;
  if (update.usage !== undefined) merged.usage = update.usage;
  if (update.rate_limit !== undefined) merged.rate_limit = update.rate_limit;
  if (update.account !== undefined) merged.account = update.account;
  if (update.goal !== undefined) merged.goal = update.goal;
  // An emptied list is left out, as the daemon writes it.
  if (update.commands !== undefined) {
    if (update.commands.length > 0) merged.commands = update.commands;
    else delete merged.commands;
  }
  if (update.models !== undefined) {
    if (update.models.length > 0) merged.models = update.models;
    else delete merged.models;
  }
  if (update.modes !== undefined) {
    if (update.modes.length > 0) merged.modes = update.modes;
    else delete merged.modes;
  }
  if (update.efforts !== undefined) {
    if (update.efforts.length > 0) merged.efforts = update.efforts;
    else delete merged.efforts;
  }
  if (update.current_effort !== undefined) merged.current_effort = update.current_effort;
  if (update.mcp_servers !== undefined) {
    if (update.mcp_servers.length > 0) merged.mcp_servers = update.mcp_servers;
    else delete merged.mcp_servers;
  }
  if (update.rate_limits !== undefined) {
    if (update.rate_limits.length > 0) merged.rate_limits = update.rate_limits;
    else delete merged.rate_limits;
    if (update.rate_limit === undefined) {
      const mirrored = mostConstrained(update.rate_limits);
      if (mirrored !== undefined) merged.rate_limit = mirrored;
    }
  }
  if (update.settings !== undefined) {
    if (update.settings.length > 0) merged.settings = update.settings;
    else delete merged.settings;
  }
  if (update.mode_cycle !== undefined) {
    if (update.mode_cycle.length > 0) merged.mode_cycle = update.mode_cycle;
    else delete merged.mode_cycle;
  }
  if (update.rewind_options !== undefined) {
    if (update.rewind_options.length > 0) merged.rewind_options = update.rewind_options;
    else delete merged.rewind_options;
  }
  if (update.background_tasks !== undefined) {
    if (update.background_tasks.length > 0) merged.background_tasks = update.background_tasks;
    else delete merged.background_tasks;
  }
  // EFF-D: an effort the current model does not offer is no selection.
  if (
    update.efforts !== undefined &&
    merged.current_effort !== undefined &&
    !(merged.efforts ?? []).some((effort) => effort.id === merged.current_effort)
  ) {
    delete merged.current_effort;
  }
  return merged;
}

function withoutActivity(session: SessionInfo): SessionInfo {
  const rest = { ...session };
  delete rest.activity;
  return rest;
}

/**
 * One event applied to a snapshot: the same fold as the daemon's reducer
 * (crates/pu-core/src/conversation/reduce.rs). The daemon stamps turn times and item upserts.
 * `now` is a fallback for older events that lack times.
 */
export function applyConversationEvent(
  snapshot: Snapshot,
  event: Event,
  now: number = Date.now(),
): Snapshot {
  switch (event.type) {
    case 'thread':
      return { ...snapshot, thread: event.thread };
    case 'turn_started':
      if (snapshot.turn?.id === event.turn_id && snapshot.turn.status === 'running')
        return snapshot;
      return {
        ...snapshot,
        turn: {
          id: event.turn_id,
          status: 'running',
          acknowledged: false,
          started_at_ms: event.started_at_ms ?? now,
        },
      };
    case 'turn_acknowledged': {
      const turn = snapshot.turn;
      if (turn?.id !== event.turn_id || turn.status !== 'running' || turn.acknowledged) {
        return snapshot;
      }
      return { ...snapshot, turn: { ...turn, acknowledged: true } };
    }
    case 'delivery':
      return {
        ...snapshot,
        deliveries: { ...snapshot.deliveries, [event.delivery.request_id]: event.delivery },
      };
    case 'capabilities':
      return { ...snapshot, capabilities: event.capabilities };
    case 'turn_ended': {
      const turn = snapshot.turn;
      if (turn?.id !== event.turn_id || turn.status !== 'running') return snapshot;
      const closed = event.status === 'completed' ? 'completed' : 'cancelled';
      const ended = event.ended_at_ms ?? now;
      return {
        ...snapshot,
        turn: {
          ...turn,
          status: event.status,
          ended_at_ms: ended,
          ...(event.stop_reason === undefined ? {} : { stop_reason: event.stop_reason }),
          ...(event.error === undefined ? {} : { error: event.error }),
          ...(event.failure === undefined ? {} : { failure: event.failure }),
          ...(event.retry_at_ms === undefined ? {} : { retry_at_ms: event.retry_at_ms }),
          ...(event.usage === undefined ? {} : { usage: event.usage }),
        },
        items: snapshot.items.map((item) =>
          item.status === 'running'
            ? { ...item, status: closed, ended_at_ms: item.ended_at_ms ?? ended }
            : item,
        ),
        requests: [],
        // A pause belongs to the turn it paused.
        ...(snapshot.session?.activity === undefined
          ? {}
          : { session: withoutActivity(snapshot.session) }),
      };
    }
    case 'items_removed': {
      // A rewind or undo: the items, everything nested under them and the requests they raised.
      const known = new Set(snapshot.items.map((item) => item.id));
      const gone = new Set(event.item_ids.filter((id) => known.has(id)));
      if (gone.size === 0) return snapshot;
      for (const item of snapshot.items) {
        if (item.parent_item_id !== undefined && gone.has(item.parent_item_id)) gone.add(item.id);
      }
      return {
        ...snapshot,
        items: snapshot.items.filter((item) => !gone.has(item.id)),
        requests: snapshot.requests.filter(
          (request) => request.item_id === undefined || !gone.has(request.item_id),
        ),
      };
    }
    case 'activity': {
      if (event.activity === undefined) {
        if (snapshot.session?.activity === undefined) return snapshot;
        const next: Snapshot = { ...snapshot, session: withoutActivity(snapshot.session) };
        if (Object.keys(next.session ?? {}).length === 0) delete next.session;
        return next;
      }
      return { ...snapshot, session: { ...snapshot.session, activity: event.activity } };
    }
    case 'item': {
      const index = snapshot.items.findIndex((item) => item.id === event.item.id);
      const stamped = stampItem(event.item, snapshot.items[index], now);
      const items =
        index === -1
          ? [...snapshot.items, stamped]
          : snapshot.items.map((item, i) => (i === index ? stamped : item));
      return { ...snapshot, items };
    }
    case 'session_info': {
      const next: Snapshot = {
        ...snapshot,
        session: mergeSessionInfo(snapshot.session, event.session),
      };
      // Empty session info is left out, as the daemon writes it.
      if (Object.keys(next.session ?? {}).length === 0) delete next.session;
      return next;
    }
    case 'queued': {
      const queued = snapshot.queued ?? [];
      const index = queued.findIndex((message) => message.id === event.message.id);
      return {
        ...snapshot,
        queued:
          index === -1
            ? [...queued, event.message]
            : queued.map((message, i) => (i === index ? event.message : message)),
      };
    }
    case 'unqueued': {
      const queued = (snapshot.queued ?? []).filter((message) => message.id !== event.id);
      if (queued.length === (snapshot.queued ?? []).length) return snapshot;
      const next: Snapshot = { ...snapshot, queued };
      // An empty queue is left out, as the daemon writes it.
      if (queued.length === 0) delete next.queued;
      return next;
    }
    case 'text_delta':
      return {
        ...snapshot,
        items: snapshot.items.map((item) =>
          item.id === event.item_id ? appendText(item, event.text) : item,
        ),
      };
    case 'request': {
      const index = snapshot.requests.findIndex((request) => request.id === event.request.id);
      const pending = event.request.status === 'pending';
      if (index === -1) {
        return pending
          ? { ...snapshot, requests: [...snapshot.requests, event.request] }
          : snapshot;
      }
      return {
        ...snapshot,
        requests: pending
          ? snapshot.requests.map((request, i) => (i === index ? event.request : request))
          : snapshot.requests.filter((_, i) => i !== index),
      };
    }
    default:
      // An event type added after this client was built (CONV-006).
      return snapshot;
  }
}

/** A turn whose message the agent has not shown it took yet: starting, not working. */
export function isConversationStarting(snapshot: Snapshot | null): boolean {
  return snapshot?.turn?.status === 'running' && !snapshot.turn.acknowledged;
}

/**
 * What to tell the person about a turn that failed, in words that say what to do next. Null when
 * the turn did not fail.
 */
export function turnFailureText(
  turn: Turn | null | undefined,
  agentType: string,
  now: number = Date.now(),
): string | null {
  if (turn?.status !== 'failed') return null;
  const detail = turn.error ?? 'The turn failed.';
  const name = agentProductName(agentType);
  switch (turn.failure) {
    case 'usage_limit': {
      const at = turn.retry_at_ms;
      if (at === undefined || at <= now) return `${name} has reached its usage limit. ${detail}`;
      const when = new Date(at).toLocaleString(undefined, {
        weekday: 'short',
        hour: 'numeric',
        minute: '2-digit',
      });
      return `${name} has reached its usage limit. It resets ${when}. ${detail}`;
    }
    case 'auth':
      return `${name} is not signed in. Sign in from a terminal, then send the message again. ${detail}`;
    default:
      return detail;
  }
}

export function isConversationRunning(snapshot: Snapshot | null): boolean {
  return snapshot?.turn?.status === 'running';
}

/** Added and removed line counts of a diff whose lines start with `+`, `-` or a space. */
export function diffCounts(diff: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const line of diff.split('\n')) {
    if (line.startsWith('+')) added += 1;
    else if (line.startsWith('-')) removed += 1;
  }
  return { added, removed };
}

/**
 * One question's answer: the chosen labels in the order the agent listed them. Typed text
 * replaces a single choice and joins multiple ones, and counts only where the agent takes a
 * custom answer (or offers no options). Empty until the question is answered.
 */
export function questionAnswer(
  question: Question,
  picked: readonly string[],
  typed: string,
): string[] {
  const chosen = new Set(picked);
  const values = question.options.map((o) => o.label).filter((label) => chosen.has(label));
  const custom = typed.trim();
  if (custom === '' || !(question.allow_custom || question.options.length === 0)) return values;
  return question.multi_select ? [...values, custom] : [custom];
}

/** The answers to send for a question request; a question without an answer is left out. */
export function collectAnswers(
  request: RuntimeRequest,
  picked: Readonly<Record<string, readonly string[]>>,
  typed: Readonly<Record<string, string>>,
): NonNullable<Decision['answers']> {
  const answers: Record<string, string[]> = {};
  for (const question of request.questions ?? []) {
    const values = questionAnswer(question, picked[question.id] ?? [], typed[question.id] ?? '');
    if (values.length > 0) answers[question.id] = values;
  }
  return answers;
}

/** Picking a row: a single-choice row replaces the pick, a multi-select row toggles. */
export function pickChoice(
  question: Question,
  current: readonly string[],
  label: string,
): string[] {
  if (!question.multi_select) return [label];
  return current.includes(label) ? current.filter((value) => value !== label) : [...current, label];
}

/** A question card's progress bar per question. */
export type QuestionStep = 'current' | 'answered' | 'open';

export function questionSteps(
  questions: readonly Question[],
  page: number,
  picked: Readonly<Record<string, readonly string[]>>,
  typed: Readonly<Record<string, string>>,
): QuestionStep[] {
  return questions.map((question, index) => {
    if (index === page) return 'current';
    const answer = questionAnswer(question, picked[question.id] ?? [], typed[question.id] ?? '');
    return answer.length > 0 ? 'answered' : 'open';
  });
}

/** "2 of 3" on a card with several questions; a single question shows no counter. */
export function questionCounter(page: number, count: number): string | null {
  return count > 1 ? `${String(page + 1)} of ${String(count)}` : null;
}

/** A single-choice pick moves on to the next page, except on the last page. */
export function advancesOnPick(question: Question, page: number, count: number): boolean {
  return !question.multi_select && page < count - 1;
}

/** The option a number key (1–9) picks, or null for any other key or one past the list. */
export function questionShortcut(key: string, optionCount: number): number | null {
  if (!/^[1-9]$/.test(key)) return null;
  const index = Number(key) - 1;
  return index < optionCount ? index : null;
}

/** A row's number key ("1"–"9"); rows past the ninth have none. */
export function questionKeyLabel(index: number): string | null {
  return index < 9 ? String(index + 1) : null;
}

/** What a key does on a question card. */
export type QuestionKey = { kind: 'pick'; index: number } | { kind: 'go-on' } | { kind: 'back' };

/**
 * A key on a question card: 1–9 picks, Enter goes on, Escape goes back. Keys with Ctrl, Meta or
 * Alt belong to the app; while the text field has focus only Enter counts, and not during an
 * input method's composition; a card that is sending takes none.
 */
export function questionKeyAction(input: {
  key: string;
  modified: boolean;
  composing: boolean;
  inField: boolean;
  enabled: boolean;
  canGoOn: boolean;
  page: number;
  optionCount: number;
}): QuestionKey | null {
  if (!input.enabled || input.modified || input.composing) return null;
  if (input.key === 'Enter') return input.canGoOn ? { kind: 'go-on' } : null;
  if (input.inField) return null;
  if (input.key === 'Escape') return input.page > 0 ? { kind: 'back' } : null;
  const index = questionShortcut(input.key, input.optionCount);
  return index === null ? null : { kind: 'pick', index };
}

/** How long a single-choice pick shows before the next page slides in. */
export const QUESTION_ADVANCE_DELAY_MS = 200;
/** Clicks this soon after a page change are the rest of a double-click, not a pick. */
export const QUESTION_SETTLE_MS = 220;

/** Which page a question card shows, and a pending move on after a single-choice pick. */
export interface QuestionPager {
  readonly page: number;
  readonly forward: boolean;
  /** Whether the page has changed (the first page shows without sliding in). */
  readonly moved: boolean;
  /** The page a single-choice pick will move on to once the delay passes. */
  readonly pending: number | null;
  /** When a pick last moved the card on (ms), for ignoring the second click of a double-click. */
  readonly advancedAt: number;
}

export function startPager(): QuestionPager {
  return {
    page: 0,
    forward: true,
    moved: false,
    pending: null,
    advancedAt: Number.NEGATIVE_INFINITY,
  };
}

/** To another page; any pending move on is dropped. */
export function pagerGo(pager: QuestionPager, target: number, count: number): QuestionPager {
  if (target < 0 || target >= count || target === pager.page) return pagerCancelAdvance(pager);
  return {
    page: target,
    forward: target > pager.page,
    moved: true,
    pending: null,
    advancedAt: Number.NEGATIVE_INFINITY,
  };
}

/** A pick: a single-choice question before the last page moves on after the delay. */
export function pagerPicked(
  pager: QuestionPager,
  question: Question,
  count: number,
): QuestionPager {
  return {
    ...pager,
    pending: advancesOnPick(question, pager.page, count) ? pager.page + 1 : null,
  };
}

/** The person carried on (typed, or went elsewhere): stay on this page. */
export function pagerCancelAdvance(pager: QuestionPager): QuestionPager {
  return pager.pending === null ? pager : { ...pager, pending: null };
}

/** The delay passed: move on, if the move is still pending. */
export function pagerAdvance(pager: QuestionPager, count: number, now: number): QuestionPager {
  if (pager.pending !== pager.page + 1) return pager;
  return { ...pagerGo(pager, pager.pending, count), advancedAt: now };
}

/** False for a click that lands just after a pick moved the card on: a double-click's second. */
export function pagerAcceptsTap(pager: QuestionPager, now: number): boolean {
  return now - pager.advancedAt >= QUESTION_SETTLE_MS;
}

/** The agent's product name, for labels. */
export function agentProductName(agentType: string): string {
  switch (agentType) {
    case 'claude':
      return 'Claude Code';
    case 'codex':
      return 'Codex';
    case 'opencode':
      return 'OpenCode';
    default:
      return agentType === '' ? 'Agent' : agentType.charAt(0).toUpperCase() + agentType.slice(1);
  }
}

/**
 * One line on whether an agent can be used as a chat on this machine, from the daemon's passive
 * look at its program (`agent_health`).
 */
export function agentHealthSummary(health: AgentHealth): string {
  if (!health.installed) return 'Not installed';
  const parts: string[] = [
    health.version === undefined ? 'Installed' : `Version ${health.version}`,
  ];
  if (health.signed_in === true) parts.push('signed in');
  if (health.signed_in === false) parts.push('not signed in');
  if (health.chat_fallback_reason !== undefined) {
    parts.push(`opens in a terminal (${health.chat_fallback_reason})`);
    return parts.join(' · ');
  }
  switch (health.chat) {
    case 'supported':
      parts.push('opens as a chat');
      break;
    case 'unsupported':
      parts.push('too old to open as a chat, so it opens in a terminal');
      break;
    case 'unknown':
      parts.push('chat support not checked');
      break;
    case 'none':
      parts.push('opens in a terminal');
      break;
  }
  if (health.chat === 'supported' && health.tested_version !== undefined) {
    parts.push(`older than ${health.tested_version}, the version chats were tested with`);
  }
  return parts.join(' · ');
}
