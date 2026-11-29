// The chat agent conversation model (crates/pu-core/src/conversation). The wire types are
// generated; this is the pure logic the views share with the macOS app
// (Models/Conversation.swift): the event fold, diff counts and the answers a request collects.
import type { Decision, Event, Item, RuntimeRequest, Snapshot } from '../protocol';

/** Agent types the daemon has a built-in chat driver for. */
export const CHAT_AGENT_TYPES: ReadonlySet<string> = new Set([
  'claude',
  'codex',
  'opencode',
  'gemini',
  'cursor',
]);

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

/** The `mode` to send with a spawn, or null to leave it to the daemon. */
export function spawnModeFor(
  agentType: string,
  command: string | null | undefined,
  enabled: boolean = opensAgentsAsChat(),
): 'chat' | null {
  if (!enabled || (command ?? '') !== '' || !CHAT_AGENT_TYPES.has(agentType)) return null;
  return 'chat';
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
      return {
        ...snapshot,
        turn: { id: event.turn_id, status: 'running', started_at_ms: Date.now() },
      };
    case 'turn_ended': {
      const turn = snapshot.turn;
      if (turn?.id !== event.turn_id || turn.status !== 'running') return snapshot;
      const closed = event.status === 'completed' ? 'completed' : 'cancelled';
      return {
        ...snapshot,
        turn: {
          ...turn,
          status: event.status,
          ...(event.error === undefined ? {} : { error: event.error }),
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
      const others = snapshot.requests.filter((request) => request.id !== event.request.id);
      return {
        ...snapshot,
        requests: event.request.status === 'pending' ? [...others, event.request] : others,
      };
    }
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
