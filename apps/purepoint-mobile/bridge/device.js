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
// Only the terminal operations in DEVICE_OPS are served; every other one
// gets the "isn't available" receipt and reaches no daemon. Every daemon
// connection made for the device is bound to its session
// (`bind_device_session`), so the daemon checks each request against the
// device's own grants (R20), and ends them all when the session ends. What
// the bridge itself shows (View, Control, management) comes from those
// grants too (`check_grant`), never assumed. `policy_get` answers the
// signed policy in force, which the device checks itself. LANP pairing and its flags
// don't apply here.
import http from "node:http";
import net from "node:net";
import os from "node:os";
import { WebSocketServer, WebSocket } from "ws";
import { daemonRequest, deviceDaemons } from "./daemon.js";
import { terminalConnection } from "./terminals.js";
import { watchAppLifetime } from "./app-lifetime.js";
import { daemonEndpoint } from "./pipe-name.js";

/** Wire versions this bridge speaks to devices. */
export const DEVICE_VERSIONS = [1];
/** What a device session can do through this bridge. */
export const DEVICE_FEATURES = ["terminals", "policy"];
/**
 * The operations a device session serves (C45: terminals; C46 "After
 * joining": the signed policy). Anything else waits for its own ruling and
 * gets the "isn't available" receipt.
 */
export const DEVICE_OPS = Object.freeze([
  "policy_get",
  "permissions",
  "agents",
  "terminal.open",
  "terminal.close",
  "terminal.keys",
  "terminal.raw",
  "terminal.size",
]);
const deviceOperation = (op) => DEVICE_OPS.includes(op);
const SESSION_LINE_LIMIT = 4096;
/** Connections this bridge keeps parked at the daemon for sessions. */
const PARKED = 2;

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
    !Number.isSafeInteger(session.policy_version)
  )
    return null;
  return session;
}

/** The first event a device reads on its WebSocket. */
export function deviceHello(session) {
  return {
    type: "device_hello",
    versions: DEVICE_VERSIONS,
    features: DEVICE_FEATURES,
    member_id: session.member_id,
    mesh_id: session.mesh_id,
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
 * bound to its session (`check_grant`, any project): Control when it may
 * type (`input`) and watch (`attach`), View when it may only watch, Off
 * otherwise; management when it may create worktrees. A refusal or an
 * unreachable daemon is no grant.
 */
export async function deviceGrants(target) {
  const granted = async (op) => {
    try {
      const reply = await daemonRequest(target, {
        type: "check_grant",
        op,
        any_project: true,
      });
      return reply.type === "ok";
    } catch {
      return false;
    }
  };
  const [input, attach, manage] = await Promise.all([
    granted("input"),
    granted("attach"),
    granted("create_worktree"),
  ]);
  return {
    permission: attach ? (input ? "control" : "view") : "off",
    management: manage,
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
}) {
  // Windows: the pipe the daemon's transport names from this path
  // (WINAPP-003), which the daemon creates owner-only.
  const endpoint = daemonEndpoint(socketPath);
  const sessions = new WeakMap();
  const devices = new WeakMap();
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
    send(deviceHello(session));
    const bound = { path: daemonSocket, bind: session.session };
    // The device's grants, as last asked; nothing until the first answer.
    let allowed = { permission: "off", management: false };
    const terminal = connection({
      ws,
      identity: { clientId: session.member_id, deviceId: session.member_id },
      permission: () => allowed.permission,
      management: () => allowed.management,
      homeGrants: () => ({}),
      chat: () => "off",
      send,
      // Its machine's socket is bound to the session (`connectDaemon`).
      daemons: /** @type {any} */ (
        deviceDaemons({
          socket: daemonSocket,
          session: session.session,
          name: hostName,
        })
      ),
    });
    // Asked again before each request, so a grant changed since applies.
    const refresh = async () => {
      const now = await grants(bound);
      const changed =
        now.permission !== allowed.permission ||
        now.management !== allowed.management;
      allowed = now;
      if (changed) terminal.changed();
    };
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
        if (!deviceOperation(r.op))
          throw new Error(
            "This operation isn't available on a device session yet.",
          );
        if (r.version !== 1 || !id || id.length > 128)
          throw new Error("Terminal request version and ID required");
        let data;
        if (r.op === "policy_get") data = await devicePolicy(bound);
        else {
          await refresh();
          data = await terminal.request(r);
        }
        send({ type: "receipt", id, ok: true, data });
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
    ws.on("close", () => terminal.dispose());
  });
  let stopped = false;
  const waiting = new Set();
  const park = (delay = retry) => {
    if (stopped) return;
    // Unix: the socket itself. Windows: the daemon's pipe named from it.
    const socket = new net.Socket();
    waiting.add(socket);
    let taken = false;
    socket.on("error", () => {});
    socket.once("close", () => {
      waiting.delete(socket);
      if (taken || stopped) return;
      // The daemon isn't there (yet): try again, more slowly each time.
      setTimeout(() => park(Math.min(delay * 2, 5000)), delay).unref();
    });
    socket.connect(endpoint);
    readSessionLine(socket, (session) => {
      taken = true;
      waiting.delete(socket);
      park();
      sessions.set(socket, session);
      server.emit("connection", socket);
      socket.resume();
    });
  };
  for (let i = 0; i < parked; i++) park();
  return {
    /** Connections parked at the daemon now (tests). */
    parked: () => waiting.size,
    shutdown: async () => {
      stopped = true;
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
