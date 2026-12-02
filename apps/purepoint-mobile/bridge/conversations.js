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
  "conversation_attachment_read",
  // The chat agent's files for the composer's `@` menu (bridge-side, daemon `fs_list`).
  "conversation_files",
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

/** Most files the `@` menu index holds, as the Mac's own index. */
export const conversationFileLimit = 5000;
/** Folders the index skips, the same noise the Mac's file index skips. */
const skippedFolders = new Set([
  ".git", ".DS_Store", ".build", ".swiftpm", "xcuserdata",
  "DerivedData", "__pycache__", ".tsbuildinfo", "node_modules", "target",
]);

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

/**
 * The chat agent's files, relative to its working folder, for the `@` menu.
 * Read-only: the daemon's `fs_list`, which serves registered projects only.
 */
async function relayFiles(r, { daemons, signal, check }) {
  if (typeof r.machine !== "string" || typeof r.agent_id !== "string" || !agentPattern.test(r.agent_id))
    throw new Error("Conversation requires machine and agent_id");
  const machine = await daemons.resolve(r.machine);
  check();
  const { inventory } = await daemons.inspect(machine, { signal });
  check();
  const agent = inventory.agents.find((a) => a.id === r.agent_id);
  if (!agent) throw new Error("Agent not found");
  if (agent.mode !== "chat") throw new Error("Agent is not a chat agent");
  if (typeof agent.cwd !== "string" || !agent.cwd)
    throw new Error("The agent's folder is unknown");
  const listing = await daemonRequest(
    machine.socket,
    {
      type: "fs_list",
      path: agent.cwd,
      recursive: true,
      include_hidden: true,
      // Folders count too; ask for headroom so the file limit is still reached.
      max_entries: conversationFileLimit * 4,
    },
    { signal, timeout: 30000, maxFrameBytes: conversationFrameBytes },
  );
  check();
  if (
    listing.type !== "fs_list_result" ||
    typeof listing.path !== "string" ||
    !Array.isArray(listing.entries)
  )
    throw new Error("Invalid daemon file listing");
  const root = listing.path;
  const windowsPath = /^(?:[a-z]:[\\/]|\\\\)/i.test(root);
  const normalize = (path) => (windowsPath ? path.replace(/\\/g, "/") : path);
  const prefix = normalize(root).replace(/\/+$/, "") + "/";
  const files = [];
  let truncated = listing.truncated === true;
  for (const entry of listing.entries) {
    if (!entry || entry.is_dir || entry.ignored === true || typeof entry.path !== "string") continue;
    const path = normalize(entry.path);
    const relative = path.startsWith(prefix) ? path.slice(prefix.length) : null;
    if (!relative || relative.split("/").some((part) => skippedFolders.has(part))) continue;
    if (files.length === conversationFileLimit) {
      truncated = true;
      break;
    }
    files.push(relative);
  }
  return { type: "conversation_files", root, files, truncated };
}

/** Relay one conversation op. `check` re-reads the grant after every await. */
export async function relayConversation(r, { daemons, signal, check }) {
  if (r.op === "conversation_attach")
    return relayAttachmentChunk(r, { daemons, daemonRequest, signal, check });
  if (r.op === "conversation_files") return relayFiles(r, { daemons, signal, check });
  if (typeof r.machine !== "string")
    throw new Error("Conversation requires machine and agent_id");
  const payload = {};
  for (const [key, value] of Object.entries(r))
    if (!envelope.has(key)) payload[key] = value;
  if (typeof payload.agent_id !== "string" || !agentPattern.test(payload.agent_id))
    throw new Error("Conversation requires machine and agent_id");
  const reads = conversationReadOperations.includes(r.op);
  const readsAttachment = r.op === "conversation_attachment_read";
  if (reads && !readsAttachment && payload.limit === undefined)
    payload.limit = conversationPolling.itemLimit;
  let request;
  if (readsAttachment) {
    const { agent_id, item_id, attachment_index, offset } = payload;
    if (typeof item_id !== "string" || item_id.length === 0 || item_id.length > 512)
      throw new Error("Conversation attachment requires an item id");
    if (!Number.isSafeInteger(attachment_index) || attachment_index < 0)
      throw new Error("Invalid conversation attachment index");
    if (!Number.isSafeInteger(offset) || offset < 0 || offset > 64 * 1024 * 1024)
      throw new Error("Invalid conversation attachment offset");
    request = { type: r.op, agent_id, item_id, attachment_index, offset };
  } else {
    request = { ...payload, type: r.op };
  }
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
  if (readsAttachment) {
    const reply = await ask(request);
    if (reply.type === "error") return reply;
    if (reply.type !== "conversation_attachment_data" || typeof reply.done !== "boolean" ||
        typeof reply.data_base64 !== "string" || bytes(reply) > conversationReplyBytes)
      throw new Error("Invalid conversation attachment reply");
    return reply;
  }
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
        const get = { type: "conversation_get", agent_id: payload.agent_id, limit };
        if (typeof payload.before_item_id === "string") get.before_item_id = payload.before_item_id;
        reply = await ask(get);
        break;
      } catch (error) {
        if (!error.frameTooLarge || limit === 1) throw error;
        limit = Math.max(1, Math.floor(limit / 4));
      }
    }
  }
  return reply.type === "conversation" ? fitConversation(reply) : reply;
}
