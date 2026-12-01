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
const envelope = new Set(["op", "id", "version", "clientId", "machine"]);
const agentPattern = /^[A-Za-z0-9_-]{1,128}$/;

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
  if (conversationReadOperations.includes(r.op) && payload.limit === undefined)
    payload.limit = conversationPolling.itemLimit;
  const request = { ...payload, type: r.op };
  if (Buffer.byteLength(JSON.stringify(request)) > conversationRequestBytes)
    throw new Error(
      `Conversation requests are at most ${conversationRequestBytes} bytes; attach files instead`,
    );
  const machine = await daemons.resolve(r.machine);
  check();
  const reply = await daemonRequest(machine.socket, request, {
    signal,
    timeout: 30000,
  });
  check();
  return reply;
}
