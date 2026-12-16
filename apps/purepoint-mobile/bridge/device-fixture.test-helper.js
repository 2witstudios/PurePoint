// Test helper: a mesh device session end to end (C45). A stand-in daemon
// answers the device's grants, a stand-in hand-off socket writes its session
// down a connection the bridge parked, and `deviceSocket` is the phone or
// iPad on the other end of it.
import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import WebSocket from "ws";
import { serveDevice } from "./device.js";
import { daemonEndpoint } from "./pipe-name.js";

export const SESSION = "0123456789abcdef0123456789abcdef";
/** The device's member ID, which is its client ID on the wire. */
export const MEMBER = "d-phone";
export const AGENT = "ag-one";
export const HOME = "/home/someone";
/** Grants that watch terminals: View. */
export const VIEW = Object.freeze(["attach", "health", "inventory"]);
/** Grants that also type: Control. */
export const CONTROL = Object.freeze([
  ...VIEW,
  "input",
  "resize",
  "claim_size",
]);
/** Control with workspace management and Point Guard: the old "Full". */
export const FULL = Object.freeze([
  ...CONTROL,
  "create_worktree",
  "point_guard",
]);

export const sessionLine = (overrides = {}) =>
  JSON.stringify({
    type: "device_session",
    session: SESSION,
    member_id: MEMBER,
    mesh_id: "x-mesh",
    computer: "m-this",
    cert_serial: "01",
    admin_epoch: 2,
    policy_version: 7,
    address: "10.0.0.2:4433",
    ...overrides,
  }) + "\n";

/** A short private directory: Unix socket paths must stay short. */
export function tempDir() {
  return fs.mkdtempSync(
    path.join(process.platform === "win32" ? os.tmpdir() : "/tmp", "pu-dev-"),
  );
}

/** A signed policy as the daemon answers it (the device checks it, C19). */
export const ENVELOPE = Object.freeze({
  format: 1,
  alg: "ES256",
  policy: { mesh_id: "x-mesh", version: 9 },
  sig: "c2ln",
});

/**
 * A stand-in daemon. A connection is the device's only once bound to
 * `SESSION` (anything else is REVOKED); an unbound one is refused
 * `not_granted` whatever it asks, as a peer's would be. Bound, it answers by
 * `grants`: `check_grant`, `health`, `inventory` (one agent), `attach`
 * (`attach_ready`) and `input`/`claim_size` (recorded), and
 * `mesh_policy_get` whatever the grants (an error when `policy` is false).
 * Records every connection's lines.
 *
 * `hold.value`, while set to a promise, holds back each `check_grant`
 * answer (decided on arrival) until it settles: a slow answer.
 *
 * A grant is an op, for the whole computer, or `op@p-…`, limited to that
 * project: `check_grant` finds it only when asked for any project, and it
 * serves no request.
 *
 * `grants` is read on every request: a test changes a device's grants by
 * mutating the array it passed. `revoke()` is the daemon revoking the
 * device: its session closes, so every bound connection ends and a new bind
 * is refused REVOKED.
 */
export async function fakeDaemon(
  dir,
  {
    grants = [...CONTROL],
    policy = true,
    busy = { value: false },
    hold = { value: null },
  } = {},
) {
  const socket = path.join(dir, "daemon.sock");
  const connections = [];
  const bounds = new Set();
  let revoked = false;
  const server = net.createServer((conn) => {
    const lines = [];
    connections.push(lines);
    let bound = false;
    let pending = "";
    // Replies go out in order; a `check_grant` answer, decided on arrival,
    // waits for `hold.value` (a promise) when one is set.
    let queue = Promise.resolve();
    conn.on("close", () => bounds.delete(conn));
    conn.on("data", (data) => {
      pending += data.toString();
      let end;
      while ((end = pending.indexOf("\n")) !== -1) {
        const request = JSON.parse(pending.slice(0, end));
        pending = pending.slice(end + 1);
        lines.push(request);
        const refused = {
          type: "error",
          code: "not_granted",
          message: "not granted",
        };
        let reply;
        if (request.type === "bind_device_session" && lines.length === 1) {
          bound = request.session === SESSION && !revoked;
          if (bound) bounds.add(conn);
          reply = bound
            ? { type: "ok" }
            : {
                type: "error",
                code: "REVOKED",
                message: "this device session is not open",
              };
        } else if (!bound) reply = refused;
        else if (request.type === "mesh_presence")
          reply = {
            type: "mesh_presence_result",
            hub: "m-hub",
            members: [{ member_id: "m-this", addresses: ["10.0.0.5:47950"] }],
          };
        else if (request.type === "mesh_policy_get")
          reply = policy
            ? {
                type: "mesh_policy_result",
                envelope: ENVELOPE,
                version: 9,
                revoked: [],
              }
            : {
                type: "error",
                code: "MESH",
                message: "this computer has no mesh policy",
              };
        else if (request.type === "check_grant" && busy.value)
          reply = { type: "error", code: "PEER_BUSY", message: "busy" };
        else if (request.type === "check_grant")
          reply =
            grants.includes(request.op) ||
            (request.any_project === true &&
              grants.some((g) => g.startsWith(`${request.op}@`)))
              ? { type: "ok" }
              : refused;
        else if (!grants.includes(request.type)) reply = refused;
        else if (request.type === "health")
          reply = { type: "health_report", protocol_version: 24 };
        else if (request.type === "inventory")
          reply = {
            type: "inventory",
            agents: [
              { id: AGENT, name: "one", agent_type: "claude", state: "idle" },
            ],
          };
        else if (request.type === "attach") reply = { type: "attach_ready" };
        else if (
          request.type === "push_register" ||
          request.type === "push_unregister"
        )
          reply = { type: "ok" };
        else if (request.type === "open_machine_home")
          reply = {
            type: "machine_home",
            scope: HOME,
            cwd: HOME,
            available: true,
          };
        else reply = null;
        const gate = request.type === "check_grant" ? hold.value : null;
        if (reply) {
          const line = JSON.stringify(reply) + "\n";
          queue = queue
            .then(() => gate)
            .then(() => {
              if (!conn.destroyed) conn.write(line);
            });
        }
      }
    });
    conn.on("error", () => {});
  });
  await new Promise((resolve) =>
    server.listen(daemonEndpoint(socket), () => resolve(null)),
  );
  return {
    socket,
    connections,
    grants,
    /** The device is revoked: its session's connections end. */
    revoke: () => {
      revoked = true;
      for (const conn of bounds) conn.destroy();
      bounds.clear();
    },
    close: () => new Promise((r) => server.close(r)),
  };
}

/**
 * The daemon's side of the hand-off socket: it takes the bridge's parked
 * connections and writes a session down one when a device arrives.
 * `endSessions()` is the daemon ending every device session it handed on.
 */
export async function fakeHandoff(dir) {
  const socketPath = path.join(dir, "device.sock");
  const parked = [];
  const sessions = [];
  const arrived = [];
  const server = net.createServer((conn) => {
    conn.on("error", () => {});
    parked.push(conn);
    arrived.shift()?.();
  });
  await new Promise((resolve) =>
    server.listen(daemonEndpoint(socketPath), () => resolve(null)),
  );
  const next = async () => {
    while (!parked.length) await new Promise((r) => arrived.push(r));
    const conn = /** @type {net.Socket} */ (parked.shift());
    sessions.push(conn);
    return conn;
  };
  return {
    socketPath,
    parked,
    next,
    endSessions: () => {
      for (const conn of sessions.splice(0)) conn.destroy();
    },
    close: () => {
      for (const conn of [...parked, ...sessions]) conn.destroy();
      return new Promise((r) => server.close(r));
    },
  };
}

/**
 * A device's WebSocket, written down a parked connection as the daemon does.
 * `next(match)` is the next frame `match` accepts (the first is
 * `device_hello`); `request(op, fields)` one request's receipt.
 */
export function deviceSocket(
  handoff,
  { line = sessionLine(), headers = {} } = {},
) {
  return handoff.next().then(
    (conn) =>
      new Promise((resolve, reject) => {
        const ws = new WebSocket("ws://device/v1", {
          headers: { "X-PointGuard-Client-ID": MEMBER, ...headers },
          createConnection: () => {
            conn.write(line);
            return conn;
          },
        });
        const frames = [];
        const waiters = [];
        ws.on("message", (bytes) => {
          const frame = JSON.parse(bytes.toString());
          const waiter = waiters.findIndex((w) => w.match(frame));
          if (waiter === -1) frames.push(frame);
          else waiters.splice(waiter, 1)[0].resolve(frame);
        });
        /** The next frame `match` accepts. */
        const next = (match = (_frame) => true) => {
          const index = frames.findIndex(match);
          if (index !== -1) return Promise.resolve(frames.splice(index, 1)[0]);
          return new Promise((r) => waiters.push({ match, resolve: r }));
        };
        let id = 0;
        /** One request's receipt. */
        const request = (op, fields = {}, rid = `r${++id}`) => {
          ws.send(
            JSON.stringify({
              version: 1,
              clientId: MEMBER,
              id: rid,
              op,
              ...fields,
            }),
          );
          return next((f) => f.type === "receipt" && f.id === rid);
        };
        ws.once("open", () => resolve({ ws, next, request }));
        ws.once("unexpected-response", (_, res) =>
          reject(
            Object.assign(new Error("refused"), { status: res.statusCode }),
          ),
        );
        ws.once("error", reject);
      }),
  );
}

/** Wait until `check` holds (up to 5 s). */
export async function until(check) {
  for (let i = 0; i < 500 && !check(); i++)
    await new Promise((r) => setTimeout(r, 10));
  assert.ok(check(), "in time");
}

/**
 * A device-mode bridge over a stand-in daemon and hand-off socket in `dir`
 * (removed on close). `controller` and `pointGuard` serve chat as the
 * managed runtime's do; `connection` replaces `terminalConnection`, so a test
 * can point terminals at its own daemons. The rest go to `fakeDaemon`.
 * `revoke()` revokes the device: the daemon refuses its session and ends it.
 * `apply(grants)` is the daemon applying a policy that gives the device
 * `grants`: it writes `policy.json` beside the hand-off socket, as the
 * daemon writes `~/.pu/mesh/policy.json`.
 */
export async function bridge(
  dir,
  {
    controller = null,
    pointGuard = null,
    connection = undefined,
    ...options
  } = {},
) {
  const daemon = await fakeDaemon(dir, options);
  const handoff = await fakeHandoff(dir);
  const served = await serveDevice({
    socketPath: handoff.socketPath,
    daemonSocket: daemon.socket,
    hostName: "host",
    controller,
    pointGuard,
    ...(connection ? { connection } : {}),
  });
  return {
    daemon,
    handoff,
    served,
    revoke: () => {
      daemon.revoke();
      handoff.endSessions();
    },
    apply: (/** @type {string[]} */ grants) => {
      daemon.grants.splice(0, daemon.grants.length, ...grants);
      fs.writeFileSync(
        path.join(dir, "policy.json"),
        JSON.stringify({ grants }),
      );
    },
    close: async () => {
      await served.shutdown();
      await handoff.close();
      await daemon.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}
