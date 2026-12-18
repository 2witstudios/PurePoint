// Device mode (C45, MESH-PHONE; R19–R21): the bridge behind the daemon's
// `pu-device/1`.
//
// The daemon terminates the device's mutual TLS and owns the hand-off
// socket (`~/.pu/mesh/device.sock`; on Windows its pipe, owner-only and
// refusing remote clients, as the daemon's own): this bridge connects to it
// and parks connections there, and the daemon writes each session down one,
// first its `device_session` line, then the device's own bytes, the
// bridge's v1 WebSocket wire (`GET /v1` upgrade). The device is
// authenticated by its mesh certificate, never by a bridge token: a request
// carrying `Authorization` is refused, and its client ID is its member ID.
//
// A device session serves what the phone does: terminals, workspaces,
// browsers, conversations, push and (where this bridge runs Point Guard)
// chat, the same handler as this computer's own app uses. Every daemon
// connection made for the device is bound to its session
// (`bind_device_session`), so the daemon checks each request against the
// device's own grants (R20), and ends them all when the session ends. What
// the bridge itself decides (View, Control, management, chat, Home) comes
// from those grants too (`check_grant`), never assumed. `policy_get` answers the
// signed policy in force, which the device checks itself.
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { WebSocketServer, WebSocket } from "ws";
import { daemonRequest, daemonRequests, deviceDaemons } from "./daemon.js";
import { chatAllowed, chatLevel, clientRequests } from "./client.js";
import { probeHome } from "./machine-home.js";
import { terminalConnection } from "./terminals.js";
import { watchAppLifetime } from "./app-lifetime.js";
import { daemonEndpoint } from "./pipe-name.js";

/** Wire versions this bridge speaks to devices. */
export const DEVICE_VERSIONS = [1];
/**
 * What a device session can do through this bridge: everything the phone
 * does (C45, C46 "After joining"), each request authorized by the daemon on
 * a connection bound to the session, and `chat` when this bridge runs Point
 * Guard (the managed runtime; a daemon's own headless bridge doesn't).
 */
export const DEVICE_FEATURES = Object.freeze([
  "terminals",
  "workspaces",
  "browser",
  "conversations",
  "push",
  "policy",
  "presence",
]);
const SESSION_LINE_LIMIT = 4096;
/** Connections this bridge keeps parked at the daemon for sessions. */
const PARKED = 2;
/** The daemon's answers to a grant check that mean "not granted". */
const REFUSED = new Set([
  "not_granted",
  "REVOKED",
  "CERT_EXPIRED",
  "NOT_IN_MESH",
]);
/** This computer's machine ID on a device session (`deviceDaemons`). */
const LOCAL = "local";
/** How often the other computers' Home grants are asked again (ms). */
const HOME_REFRESH = 30000;

/**
 * Each other computer's Home scope the device may use there (MESH-AGG):
 * its grant asked of that computer, then its Home probed, all at once. A
 * computer that can't answer gives none.
 */
export async function remoteHomes(daemons) {
  const machines = (await daemons.machines()).filter((m) => m.id !== LOCAL);
  const scopes = await Promise.all(
    machines.map(async (machine) => {
      try {
        const reply = await daemonRequest(machine.socket, {
          type: "check_grant",
          op: "machine_home",
        });
        if (reply.type !== "ok") return null;
        return [machine.id, (await probeHome(machine)).scope];
      } catch {
        return null;
      }
    }),
  );
  return Object.fromEntries(scopes.filter((entry) => entry !== null));
}

/** The daemon's `device_session` line, checked; `null` when it isn't one. */
export function parseSessionLine(line) {
  let session;
  try {
    session = JSON.parse(line);
  } catch {
    return null;
  }
  const text = (value) =>
    typeof value === "string" && value.length > 0 && value.length <= 256;
  if (
    !session ||
    session.type !== "device_session" ||
    typeof session.session !== "string" ||
    !/^[0-9a-f]{32}$/.test(session.session) ||
    !text(session.member_id) ||
    !text(session.mesh_id) ||
    !text(session.computer) ||
    !Number.isSafeInteger(session.admin_epoch) ||
    session.admin_epoch < 1 ||
    !Number.isSafeInteger(session.policy_version)
  )
    return null;
  return session;
}

/** The first event a device reads on its WebSocket. */
export function deviceHello(session, { chat = false } = {}) {
  return {
    type: "device_hello",
    versions: DEVICE_VERSIONS,
    features: chat ? [...DEVICE_FEATURES, "point_guard"] : [...DEVICE_FEATURES],
    member_id: session.member_id,
    mesh_id: session.mesh_id,
    // The device compares (admin_epoch, policy_version) with its own, epoch
    // first, to decide whether to fetch the policy (MESH-ISSUE.23).
    admin_epoch: session.admin_epoch,
    policy_version: session.policy_version,
    computer: session.computer,
  };
}

/**
 * Wait for the daemon's session line on a parked connection (it comes when
 * a device arrives), then hand the rest of the stream on.
 */
function readSessionLine(socket, onSession) {
  let buffered = Buffer.alloc(0);
  const onData = (chunk) => {
    buffered = Buffer.concat([buffered, chunk]);
    const end = buffered.indexOf(0x0a);
    if (end === -1) {
      if (buffered.length > SESSION_LINE_LIMIT) socket.destroy();
      return;
    }
    socket.removeListener("data", onData);
    socket.pause();
    const session = parseSessionLine(
      buffered.subarray(0, end).toString("utf8"),
    );
    if (!session) {
      socket.destroy();
      return;
    }
    const rest = buffered.subarray(end + 1);
    if (rest.length > 0) socket.unshift(rest);
    onSession(session);
  };
  socket.on("data", onData);
}

/**
 * What the device's grants allow here, asked of the daemon on a connection
 * bound to its session (`check_grant`): Control when it may type (`input`)
 * and watch (`attach`) in some project, View when it may only watch, Off
 * otherwise; management when it may create worktrees in some project; and
 * this computer's Home by `machine_home`, fenced to the Home's scope as the
 * daemon reports it. Point Guard chat is asked on no project, never for any
 * project: Point Guard acts as this computer's owner across every project,
 * so `point_guard` with `attach` reads it and with `input` and
 * `create_worktree` too sends, each granted for the whole computer; a grant
 * limited to projects never opens it. A refusal is no grant; a daemon that
 * can't answer (busy, gone, timed out) fails the request instead, so a
 * passing hiccup never reads as a grant taken away (and never as one given).
 */
export async function deviceGrants(target) {
  // [op, any project]
  const checks = [
    ["input", true],
    ["attach", true],
    ["create_worktree", true],
    ["machine_home", false],
    ["push_register", false],
    ["point_guard", false],
    ["input", false],
    ["attach", false],
    ["create_worktree", false],
  ];
  let frames;
  try {
    frames = await daemonRequests(
      target,
      checks.map(([op, any]) => ({
        type: "check_grant",
        op,
        ...(any ? { any_project: true } : {}),
      })),
    );
  } catch (error) {
    // The session ended (its bind refused): nothing is granted.
    if (REFUSED.has(error?.daemonCode)) frames = checks.map(() => ({}));
    else throw error;
  }
  const [
    input,
    attach,
    manage,
    home,
    push,
    pointGuard,
    computerInput,
    computerAttach,
    computerManage,
  ] = frames.map((frame) => {
    if (frame.type === "ok") return true;
    if (frame.type === "error" && !REFUSED.has(frame.code))
      // Busy or failing, not refused: this request fails, and the grants
      // the device holds stay as they were.
      throw Object.assign(new Error(frame.message ?? "Daemon error"), {
        daemonCode: frame.code,
      });
    return false;
  });
  const permission = attach ? (input ? "control" : "view") : "off";
  const computer = computerAttach
    ? computerInput
      ? "control"
      : "view"
    : "off";
  let homes = {};
  if (home)
    try {
      homes = { [LOCAL]: (await probeHome({ socket: target })).scope };
    } catch {
      homes = {};
    }
  return {
    permission,
    management: manage,
    chat: pointGuard
      ? chatLevel({ terminals: computer, workspaceManagement: computerManage })
      : "off",
    homes,
    push,
  };
}

/**
 * The signed policy in force on this computer, asked of the daemon on a
 * connection bound to the device's session (C46 "After joining"): the
 * device refreshes to it when it is newer and checks it itself (C19:
 * signature, mesh, version, no dropped revocation). Any grant may ask.
 */
export async function devicePolicy(target) {
  const reply = await daemonRequest(target, { type: "mesh_policy_get" });
  if (reply.type !== "mesh_policy_result" || !reply.envelope)
    throw new Error("Invalid daemon reply");
  return { envelope: reply.envelope, version: reply.version };
}

/**
 * Who the hub reports online and where (C36), asked of the daemon on a
 * connection bound to the device's session: the device's direct candidates
 * for every computer (C47), filtered on the device by the LANP rule. Any
 * grant may ask; with no hub link the daemon's `HUB_UNREACHABLE` comes back.
 */
export async function devicePresence(target) {
  const reply = await daemonRequest(target, { type: "mesh_presence" });
  if (reply.type !== "mesh_presence_result" || !Array.isArray(reply.members))
    throw new Error("Invalid daemon reply");
  return { hub: reply.hub, members: reply.members };
}

function reject(socket, code) {
  socket.end(
    `HTTP/1.1 ${code} Rejected\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`,
  );
}

/**
 * Take device sessions from the daemon's hand-off socket `socketPath`,
 * reaching the daemon on `daemonSocket` for each: `parked` connections wait
 * there at all times, and one taken by a session is replaced at once. A
 * connection that fails is retried after `retry` ms, doubling to 5 s.
 */
export async function serveDevice({
  socketPath,
  daemonSocket,
  hostName = os.hostname(),
  connection = terminalConnection,
  grants = deviceGrants,
  parked = PARKED,
  retry = 500,
  controller = null,
  pointGuard = null,
  // Where the daemon writes the signed policy and local restrictions, which
  // are all a device's grants come from (`~/.pu/mesh/`).
  policyDir = path.dirname(socketPath),
}) {
  // Windows: the pipe the daemon's transport names from this path
  // (WINAPP-003), which the daemon creates owner-only.
  const endpoint = daemonEndpoint(socketPath);
  const sessions = new WeakMap();
  const devices = new WeakMap();
  // Each device socket's chat level now, for the controller's broadcasts.
  const chats = new Map();
  // Each device's workspace ledger, across its sockets and reconnects, so a
  // launch it asks again reconciles to the one it started.
  const ledgers = new Map();
  // Every open device socket's grant refresh. A policy the daemon applies
  // reaches open sockets at once (a downgrade fences in-flight work), not
  // only at their next request.
  const refreshers = new Set();
  let policyChanged = null;
  /** @type {import("node:fs").FSWatcher | null} */
  let watcher = null;
  try {
    watcher = fs.watch(policyDir, (_event, name) => {
      if (name !== "policy.json" && name !== "local.json") return;
      clearTimeout(policyChanged ?? undefined);
      policyChanged = setTimeout(() => {
        for (const refresh of refreshers) refresh().catch(() => {});
      }, 50);
    });
    watcher.on("error", () => {});
  } catch {
    // No mesh directory yet: each request still asks its grants.
  }
  // One listener per authoritative event, whatever the number of devices.
  const broadcast = (record) => {
    if (pointGuard?.enabled()) return;
    const serialized = JSON.stringify(record);
    for (const [ws, chat] of chats)
      if (ws.readyState === WebSocket.OPEN && chatAllowed(chat(), "read"))
        ws.send(serialized);
  };
  controller?.on("snapshot", broadcast);
  controller?.on("editor", broadcast);
  const server = http.createServer((req, res) => {
    res.writeHead(404, {
      "Content-Type": "application/json",
      "Cache-Control": "no-store",
    });
    res.end();
  });
  server.headersTimeout = 10000;
  server.requestTimeout = 10000;
  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: 1024 * 1024,
    perMessageDeflate: false,
  });
  server.on("upgrade", (req, socket, head) => {
    const session = sessions.get(socket);
    if (!session || req.url !== "/v1" || req.headers.origin)
      return reject(socket, 403);
    // The device is its certificate; a bridge token means a confused client.
    if (req.headers.authorization !== undefined) return reject(socket, 403);
    if (req.headers["x-pointguard-client-id"] !== session.member_id)
      return reject(socket, 403);
    wss.handleUpgrade(req, socket, head, (ws) => {
      devices.set(ws, session);
      wss.emit("connection", ws, req);
    });
  });
  wss.on("connection", (ws) => {
    const session = devices.get(ws);
    const send = (data) => {
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(data));
    };
    send(deviceHello(session, { chat: Boolean(controller) }));
    const bound = { path: daemonSocket, bind: session.session };
    // This computer, then every other one in the mesh through it (MESH-AGG),
    // each socket bound to the session (`connectDaemon`).
    const daemons = deviceDaemons({
      socket: daemonSocket,
      session: session.session,
      name: hostName,
      meshDir: policyDir,
      computer: session.computer,
      roster: async () => (await devicePolicy(bound)).envelope?.policy ?? null,
    });
    // The other computers' Homes the device may use, asked of each (its
    // own grants there), at most every `HOME_REFRESH` ms: a request waits
    // for none of them.
    let others = {};
    let othersAt = 0;
    let othersAsking = false;
    const askOthers = () => {
      if (othersAsking || Date.now() - othersAt < HOME_REFRESH) return;
      othersAsking = true;
      remoteHomes(daemons)
        .then((homes) => {
          othersAt = Date.now();
          if (JSON.stringify(homes) === JSON.stringify(others)) return;
          others = homes;
          allowed = { ...allowed, homes: { ...allowed.homes, ...others } };
          terminal.changed();
        })
        .catch(() => {})
        .finally(() => {
          othersAsking = false;
        });
    };
    // The device's grants, as last asked; nothing until the first answer.
    let allowed = {
      permission: "off",
      management: false,
      chat: "off",
      homes: {},
      push: false,
    };
    chats.set(ws, () => allowed.chat);
    if (!ledgers.has(session.member_id))
      ledgers.set(session.member_id, new Map());
    const terminal = connection({
      ws,
      ledger: ledgers.get(session.member_id),
      identity: { clientId: session.member_id, deviceId: session.member_id },
      permission: () => allowed.permission,
      management: () => allowed.management,
      homeGrants: () => allowed.homes,
      chat: () => allowed.chat,
      push: () => allowed.push,
      send,
      daemons: /** @type {any} */ (daemons),
    });
    // Asked again before each request, so a grant changed since applies.
    // Refreshes overlap (each request's, and the policy watcher's), so each
    // is numbered and an answer older than one already applied is dropped:
    // a slow answer from before a downgrade never restores what it took.
    let asked = 0;
    let applied = 0;
    const refresh = async () => {
      const n = ++asked;
      const local = await grants(bound);
      if (n < applied) return;
      applied = n;
      const now = { ...local, homes: { ...others, ...local.homes } };
      askOthers();
      const changed =
        now.permission !== allowed.permission ||
        now.management !== allowed.management ||
        now.chat !== allowed.chat ||
        JSON.stringify(now.homes) !== JSON.stringify(allowed.homes);
      allowed = now;
      if (changed) terminal.changed();
    };
    const handle = clientRequests({
      controller,
      pointGuard,
      terminal,
      chat: () => allowed.chat,
      clientId: session.member_id,
      open: () => ws.readyState === WebSocket.OPEN,
    });
    refreshers.add(refresh);
    let outstanding = 0;
    ws.on("message", async (bytes) => {
      if (outstanding >= 16) {
        ws.close(1008, "Too many requests");
        return;
      }
      outstanding++;
      let id = "";
      try {
        const r = JSON.parse(bytes.toString());
        id = typeof r.id === "string" ? r.id : "";
        if (r.clientId !== session.member_id)
          throw new Error("Client identity does not match this connection");
        if (r.version !== 1 || !id || id.length > 128)
          throw new Error("Request version and ID required");
        let data;
        if (r.op === "policy_get") data = await devicePolicy(bound);
        else if (r.op === "mesh.presence") data = await devicePresence(bound);
        else {
          await refresh();
          data = await handle(r, id);
        }
        send({ type: "receipt", id, ok: true, data });
        if (r.op === "sync") send(data);
      } catch (e) {
        send({
          type: "receipt",
          id,
          ok: false,
          error: e.message,
          ...(typeof e.daemonCode === "string" ? { code: e.daemonCode } : {}),
        });
      } finally {
        outstanding--;
      }
    });
    ws.on("error", () => {});
    ws.on("close", () => {
      chats.delete(ws);
      refreshers.delete(refresh);
      terminal.dispose();
    });
  });
  let stopped = false;
  // Every connection not yet taken by a session (closed at shutdown), and
  // of them those connected: parked at the daemon. One still connecting
  // to a daemon that isn't there isn't parked.
  const waiting = new Set();
  const connected = new Set();
  const park = (delay = retry) => {
    if (stopped) return;
    // Unix: the socket itself. Windows: the daemon's pipe named from it.
    const socket = new net.Socket();
    waiting.add(socket);
    let taken = false;
    socket.on("error", () => {});
    socket.once("connect", () => {
      if (waiting.has(socket)) connected.add(socket);
    });
    socket.once("close", () => {
      waiting.delete(socket);
      connected.delete(socket);
      if (taken || stopped) return;
      // The daemon isn't there (yet): try again, more slowly each time.
      setTimeout(() => park(Math.min(delay * 2, 5000)), delay).unref();
    });
    socket.connect(endpoint);
    readSessionLine(socket, (session) => {
      taken = true;
      waiting.delete(socket);
      connected.delete(socket);
      park();
      sessions.set(socket, session);
      server.emit("connection", socket);
      socket.resume();
    });
  };
  for (let i = 0; i < parked; i++) park();
  return {
    /** Connections parked at the daemon now (tests). */
    parked: () => connected.size,
    shutdown: async () => {
      stopped = true;
      watcher?.close();
      clearTimeout(policyChanged ?? undefined);
      controller?.off("snapshot", broadcast);
      controller?.off("editor", broadcast);
      for (const socket of waiting) socket.destroy();
      for (const ws of wss.clients) ws.terminate();
      await new Promise((resolve) => wss.close(() => resolve(null)));
      server.close();
    },
  };
}

/** `main.js --device`: the bridge a daemon runs for its device sessions. */
export async function runDevice(env = process.env) {
  const socketPath = env.PU_DEVICE_SOCKET;
  const daemonSocket = env.PU_DAEMON_SOCKET;
  if (!socketPath || !daemonSocket)
    throw new Error("Device mode needs PU_DEVICE_SOCKET and PU_DAEMON_SOCKET.");
  const served = await serveDevice({ socketPath, daemonSocket });
  const stop = () =>
    served
      .shutdown()
      .catch(() => {})
      .finally(() => process.exit(0));
  watchAppLifetime(env, stop);
  process.once("SIGTERM", stop);
  process.once("SIGINT", stop);
}
