// The chat agent conversation model (crates/pu-core/src/conversation). The wire types are
// generated; this is the pure logic the views share with the macOS app
// (Models/Conversation.swift): the event fold, diff counts and the answers a request collects.
import type {
  AgentHealth,
  Decision,
  Event,
  Item,
  RuntimeRequest,
  Snapshot,
  Turn,
} from '../protocol';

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

/**
 * The `prefer_chat` to send with a spawn. The daemon decides whether this agent can be driven as
 * a chat on this machine (and falls back to a terminal when its program is too old), so no client
 * keeps a list of agents.
 */
export function prefersChat(
  command: string | null | undefined,
  enabled: boolean = opensAgentsAsChat(),
): boolean {
  return enabled && (command ?? '') === '';
}

function appendText(item: Item, text: string): Item {
  switch (item.type) {
    case 'user_message':
    case 'assistant_message':
    case 'reasoning':
    case 'notice':
      return { ...item, text: item.text + text };
    case 'command':
    case 'tool':
      return { ...item, output: item.output + text };
    case 'file_change':
    case 'plan':
      return item;
    default:
      // An item type added after this client was built (CONV-006).
      return item;
  }
}

/**
 * One event applied to a snapshot: the same fold as the daemon's reducer
 * (crates/pu-core/src/conversation/reduce.rs). Returns a new snapshot.
 */
export function applyConversationEvent(snapshot: Snapshot, event: Event): Snapshot {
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
          started_at_ms: Date.now(),
        },
      };
    case 'turn_acknowledged': {
      const turn = snapshot.turn;
      if (turn?.id !== event.turn_id || turn.status !== 'running' || turn.acknowledged) {
        return snapshot;
      }
      return { ...snapshot, turn: { ...turn, acknowledged: true } };
    }
    case 'capabilities':
      return { ...snapshot, capabilities: event.capabilities };
    case 'turn_ended': {
      const turn = snapshot.turn;
      if (turn?.id !== event.turn_id || turn.status !== 'running') return snapshot;
      const closed = event.status === 'completed' ? 'completed' : 'cancelled';
      return {
        ...snapshot,
        turn: {
          ...turn,
          status: event.status,
          ended_at_ms: Date.now(),
          ...(event.error === undefined ? {} : { error: event.error }),
          ...(event.failure === undefined ? {} : { failure: event.failure }),
          ...(event.retry_at_ms === undefined ? {} : { retry_at_ms: event.retry_at_ms }),
        },
        items: snapshot.items.map((item) =>
          item.status === 'running' ? { ...item, status: closed } : item,
        ),
        requests: [],
      };
    }
    case 'item': {
      const index = snapshot.items.findIndex((item) => item.id === event.item.id);
      const items =
        index === -1
          ? [...snapshot.items, event.item]
          : snapshot.items.map((item, i) => (i === index ? event.item : item));
      return { ...snapshot, items };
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
 * The answers to send for a question request: per question, the chosen labels in the order the
 * agent listed them, then any typed text. A question with neither is left out.
 */
export function collectAnswers(
  request: RuntimeRequest,
  picked: Readonly<Record<string, readonly string[]>>,
  typed: Readonly<Record<string, string>>,
): NonNullable<Decision['answers']> {
  const answers: Record<string, string[]> = {};
  for (const question of request.questions ?? []) {
    const chosen = new Set(picked[question.id] ?? []);
    const values = question.options.map((o) => o.label).filter((label) => chosen.has(label));
    const custom = (typed[question.id] ?? '').trim();
    if (custom !== '') values.push(custom);
    if (values.length > 0) answers[question.id] = values;
  }
  return answers;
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
