/**
 * Chat agent conversations for the phone (CHAT-5.1). Chat agents have no
 * terminal, so the phone reads and drives them through the daemon's
 * conversation IPC, relayed here under the device's grants.
 *
 * Ops are the daemon request types themselves. The phone sends
 * `{op: "conversation_send", machine, agent_id, text, ...}`; the bridge drops
 * the envelope (`op`, `id`, `version`, `clientId`, `machine`), sends the rest
 * to that machine's daemon as `{type: op, ...}` and returns the daemon's reply
 * frame, with a bounded queue preview for reads. The bridge checks the
 * daemon protocol before dispatching conversation requests.
 */
import { daemonRequest } from "./daemon.js";
import { relayAttachmentChunk } from "./attachments.js";

/** Ops that only read a conversation: View only, Terminals only and Full. */
export const conversationReadOperations = Object.freeze([
  "conversation_get",
  "conversation_poll",
  "conversation_attachment_read",
]);
/** Ops that act on a conversation: Terminals only and Full. */
export const conversationActOperations = Object.freeze([
  "conversation_send",
  "conversation_respond",
  "conversation_interrupt",
  "conversation_set_model",
  "conversation_set_mode",
  "conversation_set_effort",
  "conversation_set_setting",
  // Fork, rewind, share and the rest: they change the session or start agents,
  // so even the read-only queries among them need act access.
  "conversation_action",
  // What a review can target (Review…), read from the agent's git: the phone has none.
  "conversation_review_sources",
  "conversation_steer",
  "conversation_submit",
  "conversation_submit_steered",
  "conversation_steer_tracked",
  "conversation_unqueue",
  "conversation_compact",
  "conversation_retry",
  "conversation_files",
  "conversation_templates",
  "conversation_sign_in",
  // One chunk of a file for `conversation_send.attachments` (daemon `attach_file`).
  "conversation_attach",
]);
export const conversationOperations = Object.freeze([
  ...conversationReadOperations,
  ...conversationActOperations,
]);
export const conversationOperation = (op) =>
  conversationOperations.includes(op);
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
  ".git",
  ".DS_Store",
  ".build",
  ".swiftpm",
  "xcuserdata",
  "DerivedData",
  "__pycache__",
  ".tsbuildinfo",
  "node_modules",
  "target",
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
const queuePreviewBytes = 256 * 1024;
const queuePreviewRows = 64;
const queueTextBytes = 512;
export const conversationProtocolVersion = 24;
const conversationCompatibleVersions = new Set([
  17,
  18,
  19,
  20,
  21,
  22,
  23,
  conversationProtocolVersion,
]);
/** Requests a daemon before protocol 20 cannot parse. */
const chatControlOperations = new Set([
  "conversation_set_effort",
  "conversation_set_setting",
  "conversation_action",
  "conversation_review_sources",
]);
const chatControlsProtocolVersion = 20;
const loginCommands = new Map([
  ["claude", "claude auth login"],
  ["codex", "codex login"],
  ["opencode", "opencode auth login"],
]);
const envelope = new Set([
  "op",
  "id",
  "version",
  "clientId",
  "machine",
  "include_health",
  "queue_preview",
  // The ordinary relay never carries Point Guard launch or authorization fields.
  "authorization",
  "backend_scope",
  "session",
  "command",
  "args",
  "cwd",
  "request",
]);
const agentPattern = /^[A-Za-z0-9_-]{1,128}$/;
const bytes = (value) => Buffer.byteLength(JSON.stringify(value));

/** Queue deltas from older daemons cannot refill a projected queue or update its total. */
export function conversationPollNeedsSnapshot(reply) {
  return (
    reply.type === "conversation_updates" &&
    (reply.events?.some(
      ({ type }) => type === "queued" || type === "unqueued",
    ) ||
      bytes(reply) > conversationReplyBytes)
  );
}

/** Cut every long string in an item, so one huge tool output still shows. */
function shortened(value) {
  if (typeof value === "string")
    return Buffer.byteLength(value) > itemStringBytes
      ? `${Buffer.from(value)
          .subarray(0, itemStringBytes)
          .toString("utf8")
          .replace(/\uFFFD$/, "")}…`
      : value;
  if (Array.isArray(value)) return value.map(shortened);
  if (value && typeof value === "object")
    return Object.fromEntries(
      Object.entries(value).map(([key, inner]) => [key, shortened(inner)]),
    );
  return value;
}

function previewText(text, projected) {
  if (
    typeof text !== "string" ||
    Buffer.byteLength(text) <= queueTextBytes + (projected ? 3 : 0)
  )
    return text;
  const data = Buffer.from(text);
  let end = queueTextBytes;
  while ((data[end] & 0xc0) === 0x80) end--;
  return `${data.subarray(0, end).toString("utf8")}…`;
}

/** Also accept older daemons that ignore the opt-in and return their full queue. */
function projectQueue(reply, limit) {
  const snapshot = reply.snapshot;
  if (!Array.isArray(snapshot?.queued) || !snapshot.queued.length) return reply;
  const queued_total = Number.isSafeInteger(snapshot.queued_total)
    ? Math.max(snapshot.queued_total, snapshot.queued.length)
    : snapshot.queued.length;
  const queued = [];
  let used = 2; // JSON array brackets
  for (const message of snapshot.queued.slice(0, queuePreviewRows)) {
    const entry = {
      ...message,
      text: previewText(message.text, snapshot.queued_total !== undefined),
    };
    const entryBytes = bytes(entry) + Number(queued.length > 0);
    if (used + entryBytes > Math.min(queuePreviewBytes, limit)) break;
    used += entryBytes;
    queued.push(entry);
  }
  return { ...reply, snapshot: { ...snapshot, queued, queued_total } };
}

/**
 * A snapshot reply within `limit` bytes: the oldest items go first and are
 * counted in `omitted_items`, the way the daemon's own `limit` reports them;
 * a last item still too large has its long strings cut.
 */
export function fitConversation(reply, limit = conversationReplyBytes) {
  reply = projectQueue(reply, limit);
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
    items.splice(
      0,
      Math.min(items.length - 1, Math.max(1, Math.floor(excess / each))),
    );
    candidate = fitted();
  }
  if (bytes(candidate) > limit && items.length) items[0] = shortened(items[0]);
  candidate = fitted();
  if (bytes(candidate) > limit)
    throw new Error("Conversation reply exceeds the phone's message size");
  return candidate;
}

/**
 * The chat agent's files, relative to its working folder, for the `@` menu.
 * Read-only: the daemon's `fs_list`, which serves registered projects only.
 */
async function readChatAgent(agentId, ask) {
  const inventory = await ask({ type: "inventory", kind: "agents" });
  const agent = inventory.agents?.find((a) => a.id === agentId);
  if (!agent) throw new Error("Agent not found");
  if (agent.mode !== "chat") throw new Error("Agent is not a chat agent");
  return agent;
}

async function relayFiles(agent, ask) {
  if (typeof agent.cwd !== "string" || !agent.cwd)
    throw new Error("The agent's folder is unknown");
  const listing = await ask({
    type: "fs_list",
    path: agent.cwd,
    recursive: true,
    include_hidden: true,
    // Folders count too; ask for headroom so the file limit is still reached.
    max_entries: conversationFileLimit * 4,
  });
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
    if (
      !entry ||
      entry.is_dir ||
      entry.ignored === true ||
      typeof entry.path !== "string"
    )
      continue;
    const path = normalize(entry.path);
    const relative = path.startsWith(prefix) ? path.slice(prefix.length) : null;
    if (
      !relative ||
      relative.split("/").some((part) => skippedFolders.has(part))
    )
      continue;
    if (files.length === conversationFileLimit) {
      truncated = true;
      break;
    }
    files.push(relative);
  }
  return { type: "conversation_files", root, files, truncated };
}

async function chatHealth(agent, ask) {
  if (!agent.project_root) return {};
  const can_sign_in = loginCommands.has(agent.agent_type);
  try {
    const health = await ask({
      type: "agent_health",
      project_root: agent.project_root,
    });
    const status = health.agents?.find(
      (entry) => entry.agent === agent.agent_type,
    );
    return {
      signed_in:
        typeof status?.signed_in === "boolean" ? status.signed_in : null,
      can_sign_in,
    };
  } catch {
    return { can_sign_in };
  }
}

async function launchLogin(agent, ask) {
  const command = loginCommands.get(agent.agent_type);
  if (!command || !agent.project_root)
    throw new Error("Sign in is unavailable for this agent");
  const reply = await ask({
    type: "spawn",
    project_root: agent.project_root,
    agent: "terminal",
    mode: "terminal",
    command,
    root: true,
    prompt: "",
    no_auto: true,
    no_trigger: true,
  });
  if (reply.type !== "spawn_result" || typeof reply.agent_id !== "string")
    throw new Error("Agent daemon did not open a sign-in terminal");
  return { agent_id: reply.agent_id };
}

async function relayTemplates(agent, ask, check) {
  if (!agent.project_root)
    return { type: "conversation_templates", prompts: [] };
  const project_root = agent.project_root;
  const listing = await ask({ type: "list_templates", project_root });
  if (listing.type !== "template_list" || !Array.isArray(listing.templates))
    throw new Error("Invalid daemon template list");
  const reply = { type: "conversation_templates", prompts: [] };
  for (const entry of listing.templates) {
    if (typeof entry.name !== "string") continue;
    let detail;
    try {
      detail = await ask({
        type: "get_template",
        project_root,
        name: entry.name,
      });
    } catch {
      check();
      continue;
    }
    if (detail.type !== "template_detail" || typeof detail.body !== "string")
      continue;
    const prompt = {
      name: entry.name,
      description: entry.description ?? "",
      body: detail.body,
      file: `${entry.name}.md`,
    };
    if (bytes(prompt) > conversationRequestBytes) continue;
    if (bytes(reply) + bytes(prompt) + 1 > conversationReplyBytes) break;
    reply.prompts.push(prompt);
  }
  return reply;
}

/** Relay one conversation op. `check` re-reads the grant after every await. */
export async function relayConversation(r, { daemons, signal, check }) {
  if (!conversationOperation(r.op))
    throw new Error("Unsupported conversation operation");
  const agentId = r.op === "conversation_attach" ? r.agentId : r.agent_id;
  if (
    typeof r.machine !== "string" ||
    typeof agentId !== "string" ||
    !agentPattern.test(agentId)
  )
    throw new Error("Conversation requires machine and agent_id");
  const payload = Object.fromEntries(
    Object.entries(r).filter(([key]) => !envelope.has(key)),
  );
  const reads = r.op === "conversation_get" || r.op === "conversation_poll";
  if (reads) {
    payload.queue_preview = true;
    if (payload.limit === undefined)
      payload.limit = conversationPolling.itemLimit;
  }
  if (
    r.op === "conversation_submit" ||
    r.op === "conversation_submit_steered"
  ) {
    delete payload.sender_agent_id;
    payload.ui = true;
  }
  const request = { ...payload, type: r.op };
  if (bytes(request) > conversationRequestBytes)
    throw new Error(
      `Conversation requests are at most ${conversationRequestBytes} bytes; attach files instead`,
    );

  const machine = await daemons.resolve(r.machine);
  check();
  const ask = async (frame, options = {}) => {
    const reply = await daemonRequest(machine.socket, frame, {
      signal,
      timeout: 30000,
      maxFrameBytes: conversationFrameBytes,
      ...options,
    });
    check();
    return reply;
  };
  const health = await ask({ type: "health" }, { timeout: 5000 });
  if (
    health.type !== "health_report" ||
    !conversationCompatibleVersions.has(health.protocol_version) ||
    (chatControlOperations.has(r.op) &&
      health.protocol_version < chatControlsProtocolVersion)
  ) {
    throw Object.assign(
      new Error(
        `Conversation protocol incompatible. Update the phone or computer (expected ${conversationProtocolVersion}, received ${health.protocol_version ?? "unknown"}).`,
      ),
      { daemonCode: "PROTOCOL_MISMATCH" },
    );
  }
  if (r.op === "conversation_attach")
    return relayAttachmentChunk(r, {
      daemons,
      daemonRequest,
      signal,
      check,
      machine,
    });
  if (r.op === "conversation_attachment_read") {
    const { item_id, attachment_index, offset } = r;
    if (
      typeof item_id !== "string" ||
      item_id.length === 0 ||
      item_id.length > 512 ||
      !Number.isSafeInteger(attachment_index) ||
      attachment_index < 0 ||
      !Number.isSafeInteger(offset) ||
      offset < 0 ||
      offset > 64 * 1024 * 1024
    )
      throw new Error("Invalid conversation attachment");
    const reply = await ask({
      type: r.op,
      agent_id: agentId,
      item_id,
      attachment_index,
      offset,
    });
    if (
      reply.type !== "conversation_attachment_data" ||
      typeof reply.done !== "boolean" ||
      typeof reply.data_base64 !== "string" ||
      bytes(reply) > conversationReplyBytes
    )
      throw new Error("Invalid conversation attachment reply");
    return reply;
  }
  if (
    r.op === "conversation_files" ||
    r.op === "conversation_templates" ||
    r.op === "conversation_sign_in"
  ) {
    const agent = await readChatAgent(agentId, ask);
    if (r.op === "conversation_files") return relayFiles(agent, ask);
    if (r.op === "conversation_templates")
      return relayTemplates(agent, ask, check);
    return launchLogin(agent, ask);
  }
  if (!reads) return ask(request);
  let reply;
  try {
    reply = await ask(request);
  } catch (error) {
    if (!error.frameTooLarge) throw error;
  }
  if (
    !reply ||
    conversationPollNeedsSnapshot(
      r.include_health === true
        ? { ...reply, signed_in: false, can_sign_in: false }
        : reply,
    )
  ) {
    /** @type {number} */
    let limit =
      Number.isSafeInteger(payload.limit) && payload.limit > 0
        ? payload.limit
        : conversationPolling.itemLimit;
    // A get that overflowed asks again for fewer items straight away.
    if (!reply && r.op === "conversation_get") {
      if (limit === 1) throw new Error("Daemon frame too large");
      limit = Math.max(1, Math.floor(limit / 4));
    }
    for (;;) {
      try {
        reply = await ask({
          type: "conversation_get",
          agent_id: agentId,
          limit,
          queue_preview: true,
          ...(payload.before_item_id === undefined
            ? {}
            : { before_item_id: payload.before_item_id }),
        });
        break;
      } catch (error) {
        if (!error.frameTooLarge || limit === 1) throw error;
        limit = Math.max(1, Math.floor(limit / 4));
      }
    }
  }
  if (r.include_health === true) {
    try {
      reply = {
        ...reply,
        ...(await chatHealth(await readChatAgent(agentId, ask), ask)),
      };
      check();
    } catch {
      check();
    }
  }
  return reply.type === "conversation" ? fitConversation(reply) : reply;
}
