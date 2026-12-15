import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import WebSocket from "ws";
import { connectDaemon, daemonRequest } from "./daemon.js";
import { parseSessionLine, serveDevice } from "./device.js";
import { daemonEndpoint } from "./pipe-name.js";

const SESSION = "0123456789abcdef0123456789abcdef";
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

/**
 * A stand-in daemon: binds `SESSION` (anything else is REVOKED) and answers
 * `health`; records every connection's lines.
 */
async function fakeDaemon(dir) {
  const socket = path.join(dir, "daemon.sock");
  const connections = [];
  const server = net.createServer((conn) => {
    const lines = [];
    connections.push(lines);
    let pending = "";
    conn.on("data", (data) => {
      pending += data.toString();
      let end;
      while ((end = pending.indexOf("\n")) !== -1) {
        const request = JSON.parse(pending.slice(0, end));
        pending = pending.slice(end + 1);
        lines.push(request);
        let reply;
        if (request.type === "bind_device_session")
          reply =
            request.session === SESSION
              ? { type: "ok" }
              : {
                  type: "error",
                  code: "REVOKED",
                  message: "this device session is not open",
                };
        else if (request.type === "health")
          reply = { type: "health_report", protocol_version: 24 };
        else if (request.type === "inventory")
          reply = { type: "inventory", agents: [] };
        else
          reply = {
            type: "error",
            code: "not_granted",
            message: "not granted",
          };
        conn.write(JSON.stringify(reply) + "\n");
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

/** A device's WebSocket through the hand-off socket, as the daemon relays it. */
function deviceSocket(socketPath, { line = sessionLine(), headers = {} } = {}) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket("ws://device/v1", {
      headers: { "X-PointGuard-Client-ID": "d-phone", ...headers },
      createConnection: () => {
        const socket = net.createConnection(daemonEndpoint(socketPath));
        socket.write(line);
        return socket;
      },
    });
    const first = new Promise((r) =>
      ws.once("message", (bytes) => r(JSON.parse(bytes.toString()))),
    );
    ws.once("open", () => resolve({ ws, first }));
    ws.once("unexpected-response", (_, res) =>
      reject(Object.assign(new Error("refused"), { status: res.statusCode })),
    );
    ws.once("error", reject);
  });
}

test("a device session line is checked before anything else is read", () => {
  assert.equal(parseSessionLine(sessionLine()).member_id, "d-phone");
  assert.equal(parseSessionLine(sessionLine({ session: "short" })), null);
  assert.equal(parseSessionLine(sessionLine({ type: "other" })), null);
  assert.equal(parseSessionLine(sessionLine({ member_id: "" })), null);
  assert.equal(parseSessionLine(sessionLine({ policy_version: "7" })), null);
  assert.equal(parseSessionLine("not json"), null);
});

test("a device gets device_hello first, and its requests reach the daemon bound to its session", async () => {
  const dir = tempDir();
  const daemon = await fakeDaemon(dir);
  const socketPath = path.join(dir, "device.sock");
  const served = await serveDevice({
    socketPath,
    daemonSocket: daemon.socket,
    hostName: "host",
  });
  try {
    if (process.platform !== "win32")
      assert.equal(fs.statSync(socketPath).mode & 0o777, 0o600);
    const { ws, first } = await deviceSocket(socketPath);
    assert.deepEqual(await first, {
      type: "device_hello",
      versions: [1],
      features: ["terminals"],
      member_id: "d-phone",
      mesh_id: "x-mesh",
      policy_version: 7,
      computer: "m-this",
    });
    const receipt = new Promise((r) =>
      ws.once("message", (bytes) => r(JSON.parse(bytes.toString()))),
    );
    ws.send(
      JSON.stringify({
        version: 1,
        clientId: "d-phone",
        id: "a",
        op: "agents",
      }),
    );
    const reply = await receipt;
    assert.equal(reply.ok, true, JSON.stringify(reply));
    assert.deepEqual(
      reply.data.machines.map((m) => m.id),
      ["local"],
    );
    assert.ok(daemon.connections.length > 0);
    for (const lines of daemon.connections)
      assert.deepEqual(lines[0], {
        type: "bind_device_session",
        session: SESSION,
      });
    const other = new Promise((r) =>
      ws.once("message", (bytes) => r(JSON.parse(bytes.toString()))),
    );
    ws.send(
      JSON.stringify({
        version: 1,
        clientId: "d-other",
        id: "b",
        op: "agents",
      }),
    );
    assert.match((await other).error, /Client identity/);
    ws.close();
  } finally {
    await served.shutdown();
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a device with a bridge token, another client ID or a bad session line is refused", async () => {
  const dir = tempDir();
  const daemon = await fakeDaemon(dir);
  const socketPath = path.join(dir, "device.sock");
  const served = await serveDevice({ socketPath, daemonSocket: daemon.socket });
  try {
    await assert.rejects(
      deviceSocket(socketPath, { headers: { Authorization: "Bearer x" } }),
      { status: 403 },
    );
    await assert.rejects(
      deviceSocket(socketPath, {
        headers: { "X-PointGuard-Client-ID": "d-other" },
      }),
      { status: 403 },
    );
    await assert.rejects(
      deviceSocket(socketPath, { line: sessionLine({ session: "nope" }) }),
    );
    assert.equal(daemon.connections.length, 0, "nothing reached the daemon");
  } finally {
    await served.shutdown();
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a second bridge doesn't take over a socket another one listens on", async () => {
  const dir = tempDir();
  const socketPath = path.join(dir, "device.sock");
  const served = await serveDevice({
    socketPath,
    daemonSocket: path.join(dir, "none.sock"),
  });
  try {
    await assert.rejects(
      serveDevice({ socketPath, daemonSocket: path.join(dir, "none.sock") }),
      /Another bridge/,
    );
  } finally {
    await served.shutdown();
    fs.rmSync(dir, { recursive: true, force: true });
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
    // An unbound connection sends no bind.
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
  } finally {
    await daemon.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
