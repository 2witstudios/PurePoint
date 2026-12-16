import { terminalConnection } from "./terminals.js";
import http from "node:http";
import { timingSafeEqual } from "node:crypto";
import { WebSocketServer, WebSocket } from "ws";
import { chatAllowed, chatLevel, clientRequests } from "./client.js";
export { chatLevel } from "./client.js";
function authenticated(header, token) {
  if (typeof header !== "string") return false;
  const actual = Buffer.from(header);
  const expected = Buffer.from(`Bearer ${token}`);
  return actual.length === expected.length && timingSafeEqual(actual, expected);
}
/**
 * This computer's own desktop app reaches Point Guard chat over loopback
 * (C47 Rev 2.8.7). Phones and other devices come through the mesh as
 * `pu-device/1` sessions (device.js); this listener is not a device path.
 */
const LOOPBACK = ["127.0.0.1", "::1"];
const loopbackPeer = (address) =>
  ["127.0.0.1", "::1", "::ffff:127.0.0.1"].includes(address);
export async function serve(
  controller,
  {
    host,
    port,
    localAdmin,
    daemons = undefined,
    terminalQueueLimit = undefined,
    pointGuard = undefined,
  },
) {
  if (
    !LOOPBACK.includes(host) ||
    typeof localAdmin?.token !== "string" ||
    localAdmin.token.length < 32 ||
    !/^[A-Za-z0-9_-]{1,100}$/.test(localAdmin.clientId)
  )
    throw new Error(
      "Local desktop chat requires loopback and a fixed private principal.",
    );
  const principal = (header) =>
    authenticated(header, localAdmin.token)
      ? { clientId: localAdmin.clientId, owner: true }
      : null;
  const server = http.createServer((req, res) => {
    res.writeHead(req.headers.origin ? 403 : 404, {
      "Content-Type": "application/json",
      "Cache-Control": "no-store",
    });
    res.end("");
  });
  // Pre-authentication limits: bounded sockets and absolute header/request
  // deadlines, so unauthenticated peers cannot hold the listener.
  server.maxConnections = 64;
  server.headersTimeout = 10000;
  server.requestTimeout = 10000;
  server.keepAliveTimeout = 5000;
  // Raw TCP accept: only this computer.
  server.on("connection", (/** @type {import("node:net").Socket} */ socket) => {
    if (!loopbackPeer(socket.remoteAddress ?? "")) socket.destroy();
  });
  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: 1024 * 1024,
    perMessageDeflate: false,
  });

  const identities = new WeakMap();
  const terminals = new WeakMap();
  server.on("upgrade", (req, socket, head) => {
    let code = 401;
    if (req.url !== "/v1" || req.headers.origin) code = 403;
    else {
      const identity = principal(req.headers.authorization);
      if (identity) {
        const clientId = req.headers["x-pointguard-client-id"];
        if (clientId !== identity.clientId) code = 403;
        else if (wss.clients.size >= 32) code = 503;
        else code = 101;
      }
    }
    if (code !== 101) {
      socket.end(
        `HTTP/1.1 ${code} Rejected\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`,
      );
      return;
    }
    wss.handleUpgrade(req, socket, head, (ws) => {
      identities.set(ws, {
        ...principal(req.headers.authorization),
        credential: req.headers.authorization,
      });
      wss.emit("connection", ws);
    });
  });
  function send(ws, data) {
    sendSerialized(ws, JSON.stringify(data));
  }
  function sendSerialized(ws, serialized) {
    if (
      Buffer.byteLength(serialized) > 4 * 1024 * 1024 ||
      ws.bufferedAmount > 4 * 1024 * 1024
    ) {
      ws.close(1009, "Output backlog; reconnect to refresh");
      return;
    }
    if (ws.readyState === WebSocket.OPEN) ws.send(serialized);
  }
  // One listener per authoritative event, independent of the number of views.
  const broadcast = (record) => {
    if (pointGuard?.enabled()) return;
    const serialized = JSON.stringify(record);
    for (const ws of wss.clients)
      if (
        chatAllowed(
          chatLevel(principal(identities.get(ws)?.credential)),
          "read",
        )
      )
        sendSerialized(ws, serialized);
  };
  const snapshot = broadcast;
  const editor = broadcast;
  controller.on("snapshot", snapshot);
  controller.on("editor", editor);
  const workspaceLedger = new Map();
  wss.on("connection", (ws) => {
    const identity = identities.get(ws);
    const terminal = terminalConnection({
      ws,
      identity,
      permission: () => principal(identity.credential)?.terminals ?? "off",
      management: () =>
        principal(identity.credential)?.workspaceManagement === true,
      homeGrants: () => principal(identity.credential)?.machineHomes ?? {},
      chat: () => chatLevel(principal(identity.credential)),
      ledger: workspaceLedger,
      send: (data) => send(ws, data),
      daemons,
      queueLimit: terminalQueueLimit,
    });
    terminals.set(ws, terminal);
    const handle = clientRequests({
      controller,
      pointGuard,
      terminal,
      chat: () => chatLevel(principal(identities.get(ws)?.credential)),
      clientId: identity.clientId,
      open: () => ws.readyState === WebSocket.OPEN,
    });
    let outstanding = 0;
    let alive = true;
    ws.on("pong", () => {
      alive = true;
    });
    const heartbeat = setInterval(() => {
      if (!alive) {
        ws.terminate();
        return;
      }
      alive = false;
      ws.ping();
    }, 20000);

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
        const current = principal(identities.get(ws)?.credential);
        if (!current) {
          ws.close(4001, "This desktop's chat token changed; reconnect");
          return;
        }
        if (r.clientId !== identities.get(ws).clientId)
          throw new Error("Client identity does not match this connection");
        const data = await handle(r, id);
        send(ws, { type: "receipt", id, ok: true, data });
        if (r.op === "sync") send(ws, data);
      } catch (e) {
        // Daemon refusals keep their code (e.g. PARSE_ERROR from a daemon
        // that does not know a conversation op yet).
        send(ws, {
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
      terminal.dispose();
      clearInterval(heartbeat);
    });
  });
  try {
    await new Promise((resolve, reject) => {
      server.once("error", reject);
      server.listen(port, host, () => resolve(null));
    });
  } catch (error) {
    controller.off("snapshot", snapshot);
    controller.off("editor", editor);
    throw error;
  }
  return {
    address: () => server.address(),
    shutdown: async () => {
      controller.off("snapshot", snapshot);
      controller.off("editor", editor);
      for (const ws of wss.clients) {
        terminals.get(ws)?.dispose();
        ws.terminate();
      }
      await new Promise((resolve) =>
        wss.close(() => server.close(() => resolve(null))),
      );
    },
  };
}
