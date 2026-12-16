import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import WebSocket from "ws";
import { connectDaemon, daemonRequest } from "./daemon.js";
import { EventEmitter } from "node:events";
import { deviceGrants, parseSessionLine, serveDevice } from "./device.js";
import { daemonEndpoint } from "./pipe-name.js";

const SESSION = "0123456789abcdef0123456789abcdef";
const AGENT = "ag-one";
const HOME = "/home/someone";
const VIEW = ["attach", "health", "inventory"];
const CONTROL = [...VIEW, "input", "resize", "claim_size"];
const sessionLine = (overrides = {}) =>
  JSON.stringify({
    type: "device_session",
    session: SESSION,
    member_id: "d-phone",
    mesh_id: "x-mesh",
    computer: "m-this",
    cert_serial: "01",
    policy_version: 7,
    address: "10.0.0.2:4433",
    ...overrides,
  }) + "\n";

/** A short private directory: Unix socket paths must stay short. */
function tempDir() {
  return fs.mkdtempSync(
    path.join(process.platform === "win32" ? os.tmpdir() : "/tmp", "pu-dev-"),
  );
}

/** A signed policy as the daemon answers it (the device checks it, C19). */
const ENVELOPE = Object.freeze({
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
 */
async function fakeDaemon(
  dir,
  { grants = CONTROL, policy = true, busy = { value: false } } = {},
) {
  const socket = path.join(dir, "daemon.sock");
  const connections = [];
  const server = net.createServer((conn) => {
    const lines = [];
    connections.push(lines);
    let bound = false;
    let pending = "";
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
          bound = request.session === SESSION;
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
            request.any_project === true && grants.includes(request.op)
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
        else if (request.type === "open_machine_home")
          reply = {
            type: "machine_home",
            scope: HOME,
            cwd: HOME,
            available: true,
          };
        else reply = null;
        if (reply) conn.write(JSON.stringify(reply) + "\n");
      }
    });
    conn.on("error", () => {});
  });
  await new Promise((resolve) =>
    server.listen(daemonEndpoint(socket), resolve),
  );
  return {
    socket,
    connections,
    close: () => new Promise((r) => server.close(r)),
  };
}

/**
 * The daemon's side of the hand-off socket: it takes the bridge's parked
 * connections and writes a session down one when a device arrives.
 */
async function fakeHandoff(dir) {
  const socketPath = path.join(dir, "device.sock");
  const parked = [];
  const arrived = [];
  const server = net.createServer((conn) => {
    conn.on("error", () => {});
    parked.push(conn);
    arrived.shift()?.();
  });
  await new Promise((resolve) =>
    server.listen(daemonEndpoint(socketPath), resolve),
  );
  const next = async () => {
    while (!parked.length) await new Promise((r) => arrived.push(r));
    return /** @type {net.Socket} */ (parked.shift());
  };
  return {
    socketPath,
    parked,
    next,
    close: () => {
      for (const conn of parked) conn.destroy();
      return new Promise((r) => server.close(r));
    },
  };
}

/** A device's WebSocket, written down a parked connection as the daemon does. */
function deviceSocket(handoff, { line = sessionLine(), headers = {} } = {}) {
  return handoff.next().then(
    (conn) =>
      new Promise((resolve, reject) => {
        const ws = new WebSocket("ws://device/v1", {
          headers: { "X-PointGuard-Client-ID": "d-phone", ...headers },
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
        const next = (match = () => true) => {
          const index = frames.findIndex(match);
          if (index !== -1) return Promise.resolve(frames.splice(index, 1)[0]);
          return new Promise((r) => waiters.push({ match, resolve: r }));
        };
        let id = 0;
        /** One request's receipt. */
        const request = (op, fields = {}) => {
          const rid = `r${++id}`;
          ws.send(
            JSON.stringify({
              version: 1,
              clientId: "d-phone",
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
async function until(check) {
  for (let i = 0; i < 500 && !check(); i++)
    await new Promise((r) => setTimeout(r, 10));
  assert.ok(check(), "in time");
}

async function bridge(dir, { controller = null, ...options } = {}) {
  const daemon = await fakeDaemon(dir, options);
  const handoff = await fakeHandoff(dir);
  const served = await serveDevice({
    socketPath: handoff.socketPath,
    daemonSocket: daemon.socket,
    hostName: "host",
    controller,
  });
  return {
    daemon,
    handoff,
    served,
    close: async () => {
      await served.shutdown();
      await handoff.close();
      await daemon.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

test("a device session line is checked before anything else is read", () => {
  assert.equal(parseSessionLine(sessionLine()).member_id, "d-phone");
  assert.equal(parseSessionLine(sessionLine({ session: "short" })), null);
  assert.equal(parseSessionLine(sessionLine({ type: "other" })), null);
  assert.equal(parseSessionLine(sessionLine({ member_id: "" })), null);
  assert.equal(parseSessionLine(sessionLine({ policy_version: "7" })), null);
  assert.equal(parseSessionLine("not json"), null);
});

test("the bridge parks connections at the daemon's hand-off socket, replaces one a session takes, and waits for a daemon that isn't there yet", async () => {
  const dir = tempDir();
  const daemon = await fakeDaemon(dir);
  const socketPath = path.join(dir, "device.sock");
  const served = await serveDevice({
    socketPath,
    daemonSocket: daemon.socket,
    retry: 20,
  });
  let handoff;
  try {
    // Nothing listens yet: the bridge keeps trying.
    await new Promise((r) => setTimeout(r, 60));
    assert.equal(served.parked(), 0);
    handoff = await fakeHandoff(dir);
    await until(() => handoff.parked.length === 2);
    const { ws, next } = await deviceSocket(handoff);
    assert.equal((await next()).type, "device_hello");
    await until(() => handoff.parked.length === 2);
    ws.close();
  } finally {
    await served.shutdown();
    await handoff?.close();
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a device gets device_hello first, and its requests reach the daemon bound to its session", async () => {
  const b = await bridge(tempDir());
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    assert.deepEqual(await next(), {
      type: "device_hello",
      versions: [1],
      features: [
        "terminals",
        "workspace",
        "browsers",
        "conversations",
        "push",
        "policy",
        "presence",
      ],
      member_id: "d-phone",
      mesh_id: "x-mesh",
      policy_version: 7,
      computer: "m-this",
    });
    const reply = await request("agents");
    assert.equal(reply.ok, true, JSON.stringify(reply));
    assert.deepEqual(
      reply.data.machines.map((m) => m.id),
      ["local"],
    );
    ws.send(
      JSON.stringify({
        version: 1,
        clientId: "d-other",
        id: "b",
        op: "agents",
      }),
    );
    assert.match((await next((f) => f.id === "b")).error, /Client identity/);
    ws.close();
  } finally {
    await b.close();
  }
});

test("every operation a device may use reaches the daemon only bound to its session, and every other one is refused before it", async () => {
  const b = await bridge(tempDir());
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    const send = (op, fields = {}) => request(op, fields);
    assert.equal((await send("policy_get")).ok, true);
    assert.equal((await send("permissions")).ok, true);
    assert.equal((await send("agents")).ok, true);
    const opened = await send("terminal.open", {
      machine: "local",
      agentId: AGENT,
    });
    assert.equal(opened.ok, true, JSON.stringify(opened));
    const streamId = opened.data.streamId;
    await until(() =>
      b.daemon.connections.some((lines) =>
        lines.some((l) => l.type === "attach"),
      ),
    );
    // The attachment is ready once the daemon said so.
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(
      (await send("terminal.keys", { streamId, key: "Enter" })).ok,
      true,
    );
    assert.equal(
      (await send("terminal.raw", { streamId, data: "x" })).ok,
      true,
    );
    assert.equal(
      (await send("terminal.size", { streamId, cols: 80, rows: 24 })).ok,
      true,
    );
    assert.equal((await send("terminal.close", { streamId })).ok, true);
    const sent = b.daemon.connections.flat().map((l) => l.type);
    for (const type of [
      "mesh_policy_get",
      "attach",
      "input",
      "claim_size",
      "check_grant",
    ])
      assert.ok(sent.includes(type), `${type} reached the daemon`);
    for (const lines of b.daemon.connections)
      assert.deepEqual(lines[0], {
        type: "bind_device_session",
        session: SESSION,
      });

    // What the phone does beyond terminals reaches the daemon bound too,
    // which refuses what the grants don't allow.
    const read = await request("conversation_get", {
      machine: "local",
      agent_id: AGENT,
    });
    assert.equal(read.ok, false, JSON.stringify(read));
    assert.equal(read.code, "not_granted", JSON.stringify(read));
    assert.ok(
      b.daemon.connections.some(
        (lines) =>
          lines[0].session === SESSION &&
          lines.some((l) => l.type === "conversation_get"),
      ),
      "asked bound",
    );
    const before = b.daemon.connections.length;
    // An op nobody serves, and chat with no point_guard grant, reach no daemon
    // beyond the grant check.
    const unknown = await request("nope");
    assert.equal(unknown.ok, false);
    assert.match(unknown.error, /Unsupported bridge operation/);
    const chat = await request("sync");
    assert.equal(chat.ok, false);
    assert.match(chat.error, /point_guard grant/);
    const asked = b.daemon.connections
      .slice(before)
      .flat()
      .map((l) => l.type)
      .filter((t) => !["bind_device_session", "check_grant"].includes(t));
    assert.deepEqual(asked, [], "a refused op reaches no daemon");

    ws.close();
  } finally {
    await b.close();
  }
});

test("what a device may do comes from its grants: View watches but never claims the size, and a grant changed applies to the next request", async () => {
  const dir = tempDir();
  const grants = [...VIEW];
  const b = await bridge(dir, { grants });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    const permissions = await request("permissions");
    assert.equal(permissions.data.terminals, "view");
    assert.equal(permissions.data.workspaceManagement, false);
    const opened = await request("terminal.open", {
      machine: "local",
      agentId: AGENT,
    });
    assert.equal(opened.ok, true, JSON.stringify(opened));
    const streamId = opened.data.streamId;
    await new Promise((r) => setTimeout(r, 50));
    const sized = await request("terminal.size", {
      streamId,
      cols: 80,
      rows: 24,
    });
    assert.equal(sized.ok, false);
    const sent = b.daemon.connections.flat().map((l) => l.type);
    assert.ok(!sent.includes("claim_size"), "View never claims the size");
    assert.ok(!sent.includes("input"));

    grants.push("input", "claim_size", "create_worktree");
    const now = await request("permissions");
    assert.equal(now.data.terminals, "control");
    assert.equal(now.data.workspaceManagement, true);
    grants.length = 0;
    assert.equal((await request("permissions")).data.terminals, "off");
    ws.close();
  } finally {
    await b.close();
  }
});

test("a device's grants are asked on one bound connection, for any project; an ended session grants nothing and an unreachable daemon fails the ask", async () => {
  const dir = tempDir();
  const daemon = await fakeDaemon(dir, { grants: CONTROL });
  try {
    assert.deepEqual(
      await deviceGrants({ path: daemon.socket, bind: SESSION }),
      { permission: "control", management: false, chat: "off", homes: {} },
    );
    assert.equal(daemon.connections.length, 1, "one connection for them all");
    assert.equal(daemon.connections[0][0].type, "bind_device_session");
    assert.deepEqual(
      daemon.connections[0].slice(1).map((l) => [l.type, l.op, l.any_project]),
      ["input", "attach", "create_worktree", "point_guard", "machine_home"].map(
        (op) => ["check_grant", op, true],
      ),
    );
    assert.deepEqual(
      await deviceGrants({ path: daemon.socket, bind: "f".repeat(32) }),
      { permission: "off", management: false, chat: "off", homes: {} },
    );
    await assert.rejects(
      deviceGrants({ path: path.join(dir, "none.sock"), bind: SESSION }),
    );
  } finally {
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a device with a bridge token, another client ID or a bad session line is refused", async () => {
  const b = await bridge(tempDir());
  try {
    await assert.rejects(
      deviceSocket(b.handoff, { headers: { Authorization: "Bearer x" } }),
      { status: 403 },
    );
    await assert.rejects(
      deviceSocket(b.handoff, {
        headers: { "X-PointGuard-Client-ID": "d-other" },
      }),
      { status: 403 },
    );
    await assert.rejects(
      deviceSocket(b.handoff, { line: sessionLine({ session: "nope" }) }),
    );
    assert.equal(b.daemon.connections.length, 0, "nothing reached the daemon");
  } finally {
    await b.close();
  }
});

test("a bound daemon connection binds first and ends with the daemon's refusal", async () => {
  const dir = tempDir();
  const daemon = await fakeDaemon(dir);
  try {
    const health = await daemonRequest(
      { path: daemon.socket, bind: SESSION },
      { type: "health" },
    );
    assert.equal(health.type, "health_report");
    assert.deepEqual(daemon.connections[0], [
      { type: "bind_device_session", session: SESSION },
      { type: "health" },
    ]);
    await assert.rejects(
      daemonRequest(
        { path: daemon.socket, bind: "f".repeat(32) },
        { type: "health" },
      ),
      (error) => error.daemonCode === "REVOKED",
    );
    // An unbound connection sends no bind (and this daemon refuses it).
    const frames = [];
    await new Promise((resolve) => {
      const connection = connectDaemon(daemon.socket, {
        onFrame: (frame) => {
          frames.push(frame);
          connection.close();
          resolve(null);
        },
      });
      connection.send({ type: "health" });
    });
    assert.deepEqual(daemon.connections.at(-1), [{ type: "health" }]);
    assert.equal(frames[0].code, "not_granted");
  } finally {
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a device refreshes the signed policy over its session, whatever its grants, and a daemon refusal reaches it", async () => {
  const b = await bridge(tempDir(), { grants: [] });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    const reply = await request("policy_get");
    assert.deepEqual(reply.data, { envelope: ENVELOPE, version: 9 });
    const asked = b.daemon.connections.find((lines) =>
      lines.some((l) => l.type === "mesh_policy_get"),
    );
    assert.deepEqual(asked, [
      { type: "bind_device_session", session: SESSION },
      { type: "mesh_policy_get" },
    ]);
    ws.close();
  } finally {
    await b.close();
  }
  const refusing = await bridge(tempDir(), { policy: false });
  try {
    const { ws, next, request } = await deviceSocket(refusing.handoff);
    await next();
    const reply = await request("policy_get");
    assert.equal(reply.ok, false);
    assert.equal(reply.code, "MESH");
    ws.close();
  } finally {
    await refusing.close();
  }
});

/** A stand-in Point Guard controller: answers chat ops and records them. */
function fakeController() {
  const controller = new EventEmitter();
  controller.asked = [];
  controller.request = async (r) => {
    controller.asked.push(r.op);
    return { op: r.op };
  };
  return controller;
}

test("a device reads Point Guard chat with point_guard and View, sends only with Control and management, and hears the controller's snapshots only while it may read", async () => {
  const grants = [...VIEW, "point_guard"];
  const controller = fakeController();
  const b = await bridge(tempDir(), { grants, controller });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    const hello = await next();
    assert.ok(hello.features.includes("chat"), JSON.stringify(hello));
    assert.equal((await request("permissions")).data.chat, "read");
    const synced = await request("sync");
    assert.equal(synced.ok, true, JSON.stringify(synced));
    const refused = await request("send", { text: "hi" });
    assert.equal(refused.ok, false);
    assert.match(refused.error, /read-only/);
    assert.deepEqual(
      controller.asked,
      ["sync"],
      "a refused send never reaches it",
    );

    controller.emit("snapshot", { type: "snapshot", n: 1 });
    assert.deepEqual(await next((f) => f.type === "snapshot"), {
      type: "snapshot",
      n: 1,
    });

    grants.push("input", "create_worktree");
    const sent = await request("send", { text: "hi" });
    assert.equal(sent.ok, true, JSON.stringify(sent));
    assert.deepEqual(controller.asked, ["sync", "send"]);

    grants.length = 0;
    grants.push(...VIEW);
    assert.equal((await request("permissions")).data.chat, "off");
    const heard = [];
    ws.on("message", (bytes) => heard.push(JSON.parse(bytes.toString())));
    controller.emit("snapshot", { type: "snapshot", n: 2 });
    const later = await request("permissions");
    assert.equal(later.ok, true);
    await new Promise((r) => setTimeout(r, 50));
    assert.ok(
      !heard.some((f) => f.type === "snapshot" && f.n === 2),
      "no read, no snapshot",
    );
    ws.close();
  } finally {
    await b.close();
  }
});

test("a headless bridge (no Point Guard) says so to a device granted chat, and offers no chat feature", async () => {
  const b = await bridge(tempDir(), { grants: [...VIEW, "point_guard"] });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    assert.ok(!(await next()).features.includes("chat"));
    const reply = await request("sync");
    assert.equal(reply.ok, false);
    assert.match(reply.error, /isn't running on this computer/);
    ws.close();
  } finally {
    await b.close();
  }
});

test("a device's machine_home grant opens this computer's Home at the scope the daemon reports", async () => {
  const dir = tempDir();
  const daemon = await fakeDaemon(dir, {
    grants: [...VIEW, "machine_home", "open_machine_home"],
  });
  try {
    const target = { path: daemon.socket, bind: SESSION };
    assert.deepEqual((await deviceGrants(target)).homes, { local: HOME });
    const without = await fakeDaemon(tempDir(), { grants: [...VIEW] });
    try {
      assert.deepEqual(
        (await deviceGrants({ path: without.socket, bind: SESSION })).homes,
        {},
      );
    } finally {
      await without.close();
    }
  } finally {
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a device reads the hub's presence over its session, whatever its grants, for its routes to every computer", async () => {
  const b = await bridge(tempDir(), { grants: [] });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    const reply = await request("mesh.presence");
    assert.deepEqual(reply.data, {
      hub: "m-hub",
      members: [{ member_id: "m-this", addresses: ["10.0.0.5:47950"] }],
    });
    assert.ok(
      b.daemon.connections.some(
        (lines) =>
          lines[0].session === SESSION &&
          lines.some((l) => l.type === "mesh_presence"),
      ),
      "asked bound",
    );
    ws.close();
  } finally {
    await b.close();
  }
});

test("a busy daemon fails that request with its code and leaves the device's grants as they were", async () => {
  const busy = { value: false };
  const b = await bridge(tempDir(), { busy });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    assert.equal((await request("permissions")).data.terminals, "control");
    busy.value = true;
    const failed = await request("permissions");
    assert.equal(failed.ok, false);
    assert.equal(failed.code, "PEER_BUSY");
    const heard = [];
    ws.on("message", (bytes) => heard.push(JSON.parse(bytes.toString())));
    busy.value = false;
    assert.equal((await request("permissions")).data.terminals, "control");
    assert.ok(
      !heard.some((f) => f.type === "permissions"),
      "no permission change was announced",
    );
    ws.close();
  } finally {
    await b.close();
  }
});
