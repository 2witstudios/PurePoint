// Device mode (C45, MESH-PHONE; R19–R21): the bridge behind the daemon's
// `pu-device/1`.
//
// The daemon terminates the device's mutual TLS and hands each session to
// this listener on its private socket (`~/.pu/mesh/device.sock`): first the
// daemon's `device_session` line, then the device's own bytes, the bridge's
// v1 WebSocket wire (`GET /v1` upgrade). The device is authenticated by its
// mesh certificate, never by a bridge token: a request carrying
// `Authorization` is refused, and its client ID is its member ID.
//
// Every daemon connection made for the device is bound to its session
// (`bind_device_session`), so the daemon checks each request against the
// device's own grants (R20), and ends them all when the session ends. LANP
// pairing and its flags don't apply here.
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import { WebSocketServer, WebSocket } from "ws";
import { deviceDaemons } from "./daemon.js";
import { terminalConnection, terminalOperation } from "./terminals.js";
import { watchAppLifetime } from "./app-lifetime.js";
import { daemonEndpoint } from "./pipe-name.js";

/** Wire versions this bridge speaks to devices. */
export const DEVICE_VERSIONS = [1];
/** What a device session can do through this bridge. */
export const DEVICE_FEATURES = ["terminals"];
const SESSION_LINE_LIMIT = 4096;
const SESSION_LINE_TIMEOUT = 5000;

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

/** Read the session line, then hand the rest of the stream on. */
function readSessionLine(socket, onSession) {
  let buffered = Buffer.alloc(0);
  const timer = setTimeout(() => socket.destroy(), SESSION_LINE_TIMEOUT);
  const onData = (chunk) => {
    buffered = Buffer.concat([buffered, chunk]);
    const end = buffered.indexOf(0x0a);
    if (end === -1) {
      if (buffered.length > SESSION_LINE_LIMIT) socket.destroy();
      return;
    }
    clearTimeout(timer);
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
  socket.on("error", () => clearTimeout(timer));
  socket.on("close", () => clearTimeout(timer));
}

function reject(socket, code) {
  socket.end(
    `HTTP/1.1 ${code} Rejected\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`,
  );
}

/** Whether something already takes sessions on `socketPath`. */
function listening(socketPath) {
  return new Promise((resolve) => {
    const probe = net.createConnection(socketPath);
    probe.once("connect", () => {
      probe.destroy();
      resolve(true);
    });
    probe.once("error", () => resolve(false));
  });
}

/**
 * Take device sessions on `socketPath`, reaching the daemon on
 * `daemonSocket` for each. Refuses to start when another bridge listens.
 */
export async function serveDevice({
  socketPath,
  daemonSocket,
  hostName = os.hostname(),
  connection = terminalConnection,
}) {
  // Windows: the pipe the daemon's transport names from this path
  // (WINAPP-003); the daemon checks its owner on connect.
  const endpoint = daemonEndpoint(socketPath);
  if (await listening(endpoint))
    throw new Error("Another bridge already takes device sessions here.");
  if (process.platform !== "win32") fs.rmSync(socketPath, { force: true });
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
    const terminal = connection({
      ws,
      identity: { clientId: session.member_id, deviceId: session.member_id },
      // The daemon decides each request by the device's grants (R20).
      permission: () => "control",
      management: () => true,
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
        if (!terminalOperation(r.op))
          throw new Error(
            "This operation isn't available on a device session yet.",
          );
        if (r.version !== 1 || !id || id.length > 128)
          throw new Error("Terminal request version and ID required");
        const data = await terminal.request(r);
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
  const listener = net.createServer((socket) => {
    socket.on("error", () => {});
    readSessionLine(socket, (session) => {
      sessions.set(socket, session);
      server.emit("connection", socket);
      socket.resume();
    });
  });
  await new Promise((resolve, reject) => {
    listener.once("error", reject);
    listener.listen(endpoint, () => resolve(null));
  });
  if (process.platform !== "win32") fs.chmodSync(socketPath, 0o600);
  return {
    shutdown: async () => {
      for (const ws of wss.clients) ws.terminate();
      await new Promise((resolve) => wss.close(() => resolve(null)));
      await new Promise((resolve) => listener.close(() => resolve(null)));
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
