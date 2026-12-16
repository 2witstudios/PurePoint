import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { connectDaemon, daemonRequest } from "./daemon.js";
import { EventEmitter } from "node:events";
import { deviceGrants, parseSessionLine, serveDevice } from "./device.js";
import {
  AGENT,
  CONTROL,
  ENVELOPE,
  HOME,
  SESSION,
  VIEW,
  bridge,
  deviceSocket,
  fakeDaemon,
  fakeHandoff,
  sessionLine,
  tempDir,
  until,
} from "./device-fixture.test-helper.js";

test("a device session line is checked before anything else is read", () => {
  assert.equal(parseSessionLine(sessionLine()).member_id, "d-phone");
  assert.equal(parseSessionLine(sessionLine({ session: "short" })), null);
  assert.equal(parseSessionLine(sessionLine({ type: "other" })), null);
  assert.equal(parseSessionLine(sessionLine({ member_id: "" })), null);
  assert.equal(parseSessionLine(sessionLine({ policy_version: "7" })), null);
  // The admin epoch ranks a policy before its version (MESH-ISSUE.23).
  assert.equal(parseSessionLine(sessionLine({ admin_epoch: undefined })), null);
  assert.equal(parseSessionLine(sessionLine({ admin_epoch: 0 })), null);
  assert.equal(parseSessionLine(sessionLine({ admin_epoch: "2" })), null);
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
    // Nothing listens yet: the bridge keeps trying, and a connection still
    // trying isn't parked (its first tries are in flight now).
    assert.equal(served.parked(), 0);
    await new Promise((r) => setTimeout(r, 60));
    assert.equal(served.parked(), 0);
    handoff = await fakeHandoff(dir);
    await until(() => handoff.parked.length === 2);
    await until(() => served.parked() === 2);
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
        "workspaces",
        "browser",
        "conversations",
        "push",
        "policy",
        "presence",
      ],
      member_id: "d-phone",
      mesh_id: "x-mesh",
      admin_epoch: 2,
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
      {
        permission: "control",
        management: false,
        chat: "off",
        homes: {},
        push: false,
      },
    );
    assert.equal(daemon.connections.length, 1, "one connection for them all");
    assert.equal(daemon.connections[0][0].type, "bind_device_session");
    assert.deepEqual(
      daemon.connections[0].slice(1).map((l) => [l.type, l.op, l.any_project]),
      [
        ["input", true],
        ["attach", true],
        ["create_worktree", true],
        ["machine_home", undefined],
        ["push_register", undefined],
        // Point Guard chat: each on no project, never for any project.
        ["point_guard", undefined],
        ["input", undefined],
        ["attach", undefined],
        ["create_worktree", undefined],
      ].map(([op, any]) => ["check_grant", op, any]),
    );
    assert.deepEqual(
      await deviceGrants({ path: daemon.socket, bind: "f".repeat(32) }),
      {
        permission: "off",
        management: false,
        chat: "off",
        homes: {},
        push: false,
      },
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

test("Point Guard chat follows grants for the whole computer: Manage on one project is no chat, View on the computer reads it", async () => {
  const dir = tempDir();
  const project = "p-aaaaaaaaaaaaaaaa";
  const grants = [];
  const daemon = await fakeDaemon(dir, { grants });
  const ask = () => deviceGrants({ path: daemon.socket, bind: SESSION });
  try {
    // Manage limited to one project: its terminals and management there,
    // but `point_guard` (a group op, so granted unscoped beside it) opens
    // no chat, since the chat acts across every project.
    grants.push(
      "point_guard",
      ...["attach", "input", "create_worktree"].map((op) => `${op}@${project}`),
    );
    const scoped = await ask();
    assert.equal(scoped.permission, "control");
    assert.equal(scoped.management, true);
    assert.equal(scoped.chat, "off");

    // Each part granted in a different project is no chat either.
    grants.splice(
      0,
      grants.length,
      "point_guard",
      "attach@p-aaaaaaaaaaaaaaaa",
      "input@p-bbbbbbbbbbbbbbbb",
      "create_worktree@p-cccccccccccccccc",
    );
    assert.equal((await ask()).chat, "off");

    // View for the whole computer reads it; Manage for it sends.
    grants.splice(0, grants.length, ...VIEW, "point_guard");
    assert.equal((await ask()).chat, "read");
    grants.push("input", "create_worktree");
    assert.equal((await ask()).chat, "send");
    // Sending's parts must be the computer's too.
    grants.splice(
      0,
      grants.length,
      ...VIEW,
      "point_guard",
      `input@${project}`,
      `create_worktree@${project}`,
    );
    const mixed = await ask();
    assert.equal(mixed.permission, "control");
    assert.equal(mixed.chat, "read");
  } finally {
    await daemon.close();
  }
});

test("a device reads Point Guard chat with point_guard and View, sends only with Control and management, and hears the controller's snapshots only while it may read", async () => {
  const grants = [...VIEW, "point_guard"];
  const controller = fakeController();
  const b = await bridge(tempDir(), { grants, controller });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    const hello = await next();
    assert.ok(hello.features.includes("point_guard"), JSON.stringify(hello));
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

test("a slow grant answer from before a policy change never restores what the change took", async () => {
  const grants = [...VIEW, "point_guard"];
  const hold = { value: null };
  const controller = fakeController();
  const dir = tempDir();
  const b = await bridge(dir, { grants, hold, controller });
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    assert.equal((await request("permissions")).data.chat, "read");

    // A request's refresh is answered (still read) but held back.
    let release = () => {};
    hold.value = new Promise((r) => (release = r));
    const slow = request("permissions");
    // Its nine checks are in (one bind, nine `check_grant`s per refresh).
    await until(
      () => b.daemon.connections.filter((l) => l.length === 10).length === 2,
    );
    // The policy changes: the watcher's refresh, answered at once, takes
    // chat away.
    hold.value = null;
    b.apply([...VIEW]);
    await next((f) => f.type === "permissions" && f.chat === "off");

    // The slow answer lands afterwards and is dropped.
    release();
    assert.equal((await slow).data.chat, "off");
    const heard = [];
    ws.on("message", (bytes) => heard.push(JSON.parse(bytes.toString())));
    controller.emit("snapshot", { type: "snapshot", n: 1 });
    await new Promise((r) => setTimeout(r, 50));
    assert.ok(
      !heard.some((f) => f.type === "snapshot"),
      "no chat after the change",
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
    assert.ok(!(await next()).features.includes("point_guard"));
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

test("a device registers for push only with the push_register grant, and is refused before the daemon without it", async () => {
  const b = await bridge(tempDir(), { grants: [...VIEW] });
  const pushed = () =>
    b.daemon.connections.flat().filter((l) => l.type === "push_register");
  const registration = {
    device: {
      label: "iPhone",
      relay: "https://relay.example",
      ticket: "t",
      preview_key: "k",
      previews: true,
      kinds: {
        question: true,
        permission: true,
        finished: false,
        error: false,
      },
    },
  };
  try {
    const { ws, next, request } = await deviceSocket(b.handoff);
    await next();
    const refused = await request("push.register", registration);
    assert.equal(refused.ok, false, JSON.stringify(refused));
    assert.match(refused.error, /Push permission required/);
    assert.deepEqual(pushed(), [], "never reached the daemon");

    b.apply([...VIEW, "push_register"]);
    const registered = await request("push.register", registration);
    assert.equal(registered.ok, true, JSON.stringify(registered));
    assert.equal(pushed().length, 1);
    assert.equal(pushed()[0].device.device_id, "phone-d-phone");
    ws.close();
  } finally {
    await b.close();
  }
});
