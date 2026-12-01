/**
 * Chat agent conversations for the phone (CHAT-5.1). Chat agents have no
 * terminal, so the phone reads and drives them through the daemon's
 * conversation IPC, relayed here under the device's grants.
 *
 * Ops are the daemon request types themselves. The phone sends
 * `{op: "conversation_send", machine, agent_id, text, ...}`; the bridge drops
 * the envelope (`op`, `id`, `version`, `clientId`, `machine`), sends the rest
 * to that machine's daemon as `{type: op, ...}` and returns the daemon's reply
 * frame unchanged. Daemon errors come back unchanged too (message and code),
 * so an op an older daemon does not know yet fails with its own refusal.
 */
import { daemonRequest } from "./daemon.js";
import { relayAttachmentChunk } from "./attachments.js";

/** Ops that only read a conversation: View only, Terminals only and Full. */
export const conversationReadOperations = Object.freeze([
  "conversation_get",
  "conversation_poll",
]);
/** Ops that act on a conversation: Terminals only and Full. */
export const conversationActOperations = Object.freeze([
  "conversation_send",
  "conversation_respond",
  "conversation_interrupt",
  "conversation_set_model",
  "conversation_set_mode",
  "conversation_steer",
  "conversation_unqueue",
  "conversation_compact",
  "conversation_retry",
  // One chunk of a file for `conversation_send.attachments` (daemon `attach_file`).
  "conversation_attach",
]);
export const conversationOperations = Object.freeze([
  ...conversationReadOperations,
  ...conversationActOperations,
]);
export const conversationOperation = (op) => conversationOperations.includes(op);
export const conversationActs = (op) => conversationActOperations.includes(op);

/**
 * What a device may do with chat agents, from its Agents and terminals grant.
 * Unknown values fail closed.
 */
export function conversationAccess(terminals) {
  if (terminals === "control") return "act";
  if (terminals === "view") return "read";
  return "off";
}

/** Polling cadence the phone uses (CONV-016: conversations are polled). */
export const conversationPolling = Object.freeze({
  /** While a turn is starting or working, or a request awaits an answer. */
  activeMs: 1000,
  /** Otherwise, while the conversation is on screen. */
  idleMs: 3000,
  /** Newest items asked for when a get or poll names no limit. */
  itemLimit: 200,
});

/** The daemon's write backlog is 256 KiB; leave room for the newline frame. */
export const conversationRequestBytes = 192 * 1024;
/**
 * Largest reply the bridge hands the phone. The iPhone accepts 4 MiB
 * WebSocket messages; leave room for the receipt around the reply.
 */
export const conversationReplyBytes = 3 * 1024 * 1024;
/** Largest daemon frame read for a conversation, before trimming it to fit. */
export const conversationFrameBytes = 16 * 1024 * 1024;
/** A string kept in a single item too large to send whole. */
const itemStringBytes = 64 * 1024;
const envelope = new Set(["op", "id", "version", "clientId", "machine"]);
const agentPattern = /^[A-Za-z0-9_-]{1,128}$/;
const bytes = (value) => Buffer.byteLength(JSON.stringify(value));

/** Cut every long string in an item, so one huge tool output still shows. */
function shortened(value) {
  if (typeof value === "string")
    return Buffer.byteLength(value) > itemStringBytes
      ? `${Buffer.from(value).subarray(0, itemStringBytes).toString("utf8").replace(/\uFFFD$/, "")}…`
      : value;
  if (Array.isArray(value)) return value.map(shortened);
  if (value && typeof value === "object")
    return Object.fromEntries(
      Object.entries(value).map(([key, inner]) => [key, shortened(inner)]),
    );
  return value;
}

/**
 * A snapshot reply within `limit` bytes: the oldest items go first and are
 * counted in `omitted_items`, the way the daemon's own `limit` reports them;
 * a last item still too large has its long strings cut.
 */
export function fitConversation(reply, limit = conversationReplyBytes) {
  if (bytes(reply) <= limit) return reply;
  const snapshot = reply.snapshot;
  if (!snapshot || !Array.isArray(snapshot.items))
    throw new Error("Conversation reply exceeds the phone's message size");
  const items = [...snapshot.items];
  const omitted = Number.isSafeInteger(snapshot.omitted_items)
    ? snapshot.omitted_items
    : 0;
  const fitted = () => ({
    ...reply,
    snapshot: {
      ...snapshot,
      items,
      omitted_items: omitted + snapshot.items.length - items.length,
    },
  });
  // Drop about as many oldest items as the excess needs, then one at a time.
  let candidate = fitted();
  while (items.length > 1 && bytes(candidate) > limit) {
    const excess = bytes(candidate) - limit;
    const each = Math.max(1, Math.floor(bytes(items) / items.length));
    items.splice(0, Math.min(items.length - 1, Math.max(1, Math.floor(excess / each))));
    candidate = fitted();
  }
  if (bytes(candidate) > limit && items.length)
    items[0] = shortened(items[0]);
  candidate = fitted();
  if (bytes(candidate) > limit)
    throw new Error("Conversation reply exceeds the phone's message size");
  return candidate;
}

/** Relay one conversation op. `check` re-reads the grant after every await. */
export async function relayConversation(r, { daemons, signal, check }) {
  if (r.op === "conversation_attach")
    return relayAttachmentChunk(r, { daemons, daemonRequest, signal, check });
  if (typeof r.machine !== "string")
    throw new Error("Conversation requires machine and agent_id");
  const payload = {};
  for (const [key, value] of Object.entries(r))
    if (!envelope.has(key)) payload[key] = value;
  if (typeof payload.agent_id !== "string" || !agentPattern.test(payload.agent_id))
    throw new Error("Conversation requires machine and agent_id");
  const reads = conversationReadOperations.includes(r.op);
  if (reads && payload.limit === undefined)
    payload.limit = conversationPolling.itemLimit;
  const request = { ...payload, type: r.op };
  if (bytes(request) > conversationRequestBytes)
    throw new Error(
      `Conversation requests are at most ${conversationRequestBytes} bytes; attach files instead`,
    );
  const machine = await daemons.resolve(r.machine);
  check();
  const ask = async (frame) => {
    const reply = await daemonRequest(machine.socket, frame, {
      signal,
      timeout: 30000,
      maxFrameBytes: conversationFrameBytes,
    });
    check();
    return reply;
  };
  if (!reads) return ask(request);
  let reply;
  try {
    reply = await ask(request);
  } catch (error) {
    if (!error.frameTooLarge) throw error;
  }
  // Changes too large to send whole: start over from a snapshot, which a poll
  // may answer with anyway and the phone already replaces its copy with.
  if (!reply || (reply.type === "conversation_updates" && bytes(reply) > conversationReplyBytes)) {
    /** @type {number} */
    let limit = Number.isSafeInteger(payload.limit) && payload.limit > 0
      ? payload.limit
      : conversationPolling.itemLimit;
    // A get that overflowed asks again for fewer items straight away.
    if (!reply && r.op === "conversation_get") {
      if (limit === 1) throw new Error("Daemon frame too large");
      limit = Math.max(1, Math.floor(limit / 4));
    }
    for (;;) {
      try {
        reply = await ask({ type: "conversation_get", agent_id: payload.agent_id, limit });
        break;
      } catch (error) {
        if (!error.frameTooLarge || limit === 1) throw error;
        limit = Math.max(1, Math.floor(limit / 4));
      }
    }
  }
  return reply.type === "conversation" ? fitConversation(reply) : reply;
}
