import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { randomUUID, X509Certificate } from "node:crypto";
import { rm } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import WebSocket from "ws";
import { serve } from "./network.js";
import { serveAdmin } from "./admin.js";
import { openTrustStore } from "./trust.js";
import { privateTemp } from "./private-temp.test-helper.js";
import { relayConversation } from "./conversations.js";
import { pointGuardAcp, pointGuardOperations } from "./point-guard-acp.js";

function localState() {
  return {
    value: {},
    assertHeld() {},
    async save(patch) {
      this.value = { ...this.value, ...patch };
    },
  };
}

async function connect(server, identity, remote = false, certificate) {
  const ws = new WebSocket(
    `${remote ? "wss" : "ws"}://127.0.0.1:${server.address().port}/v1`,
    {
      rejectUnauthorized: !remote,
      headers: {
        Authorization: `Bearer ${identity.credential}`,
        "X-PointGuard-Client-ID": identity.clientId,
      },
    },
  );
  await once(ws, "open");
  if (remote) {
    assert.equal(
      ws._socket.getPeerCertificate().fingerprint256,
      new X509Certificate(certificate).fingerprint256,
    );
  }
  return ws;
}

function call(ws, identity, op, fields = {}, id = randomUUID()) {
  return new Promise((resolve, reject) => {
    const timeout = setTimeout(() => {
      ws.off("message", onMessage);
      reject(new Error(`No receipt for ${op}`));
    }, 3000);
    const onMessage = (bytes) => {
      const receipt = JSON.parse(bytes);
      if (receipt.type !== "receipt" || receipt.id !== id) return;
      clearTimeout(timeout);
      ws.off("message", onMessage);
      resolve(receipt);
    };
    ws.on("message", onMessage);
    ws.send(
      JSON.stringify({
        version: 1,
        clientId: identity.clientId,
        id,
        op,
        ...fields,
      }),
    );
  });
}

test("paired and owner connections resolve the same local Point Guard while live grants fence queued actions", async (t) => {
  const directory = await privateTemp("pp-acp-trust-");
  const trust = await openTrustStore({ directory });
  const controller = new EventEmitter();
  controller.request = async () => {
    throw new Error("Legacy Pi operation dispatched");
  };
  const state = localState();
  const frames = [];
  let authority;
  let block;
  let started;
  let queue;
  let queueEvents;
  let oversizedGet = false;
  const waiting = () =>
    new Promise((resolve) => {
      started = resolve;
    });
  const route = pointGuardAcp({
    state,
    cwd: directory,
    socket: "local-test-socket",
    publishAuthority: async (selection) => {
      authority = selection;
    },
    ask: async (socket, frame) => {
      assert.equal(socket, "local-test-socket");
      frames.push(frame);
      if (block) {
        const pending = block;
        block = undefined;
        started();
        await pending;
      }
      if (frame.request.type === "conversation_poll" && queueEvents)
        return {
          type: "conversation_updates",
          revision: 2,
          events: queueEvents,
        };
      if (frame.request.type === "conversation_get") {
        if (oversizedGet) {
          oversizedGet = false;
          throw Object.assign(new Error("Daemon frame too large"), {
            frameTooLarge: true,
          });
        }
        return {
          type: "conversation",
          snapshot: {
            agent_id: frame.session,
            revision: queueEvents ? 2 : 1,
            ...(queue ? { queued: queue } : {}),
            items: [],
            requests: [],
            turn: null,
          },
        };
      }
      return { type: "ok" };
    },
  });
  const configured = await route.configure({
    kind: "custom",
    command: process.execPath,
  });
  const owner = {
    clientId: "owner",
    credential: "owner-secret-1234567890-abcdefghijk",
  };
  const local = await serve(controller, {
    host: "127.0.0.1",
    port: 0,
    pointGuard: route,
    localAdmin: { clientId: owner.clientId, token: owner.credential },
  });
  const adminToken = "local-private-admin-token-1234567890";
  const admin = await serveAdmin({
    token: adminToken,
    dispatch: async ({ operation, ...configuration }) => {
      assert.equal(operation, "backend.configure");
      return route.configure(configuration);
    },
  });
  const remote = await serve(controller, {
    host: "127.0.0.1",
    port: 0,
    pointGuard: route,
    trust,
    tls: trust.tls,
  });
  t.after(async () => {
    await Promise.all([
      remote.shutdown(),
      local.shutdown(),
      route.close(),
      admin.shutdown(),
    ]);
    await trust.close();
    await rm(directory, { force: true, recursive: true });
  });

  const endpoint = `wss://127.0.0.1:${remote.address().port}/v1`;
  const enrollmentToken = JSON.parse(
    trust.createEnrollment({ endpoint }).payload,
  ).enrollmentToken;
  const phone = await trust.enroll({ enrollmentToken, name: "Phone" });
  await assert.rejects(
    connect(remote, { ...phone, clientId: "other" }, true, trust.tls.cert),
  );
  await assert.rejects(
    connect(
      remote,
      { ...phone, credential: owner.credential },
      true,
      trust.tls.cert,
    ),
  );
  const paired = await connect(remote, phone, true, trust.tls.cert);
  const desktop = await connect(local, owner);
  const onPhone = (op, fields, id) => call(paired, phone, op, fields, id);
  const onDesktop = (op, fields) => call(desktop, owner, op, fields);

  const forged = {
    kind: "claude",
    command: path.join(directory, "unauthorized"),
    cwd: directory,
    session: randomUUID(),
    machine: "other-host",
    authorization: "1".repeat(64),
    request: {
      type: "conversation_send",
      agent_id: "other-agent",
      text: "unauthorized",
    },
  };
  for (const op of [
    "point_guard_conversation",
    "backend.configure",
    "runtime.configure",
  ]) {
    assert.equal((await onPhone(op, forged)).ok, false);
    assert.equal((await onDesktop(op, forged)).ok, false);
  }
  assert.equal(frames.length, 0);

  const adminURL = admin.url;
  for (const credential of [phone.credential, owner.credential]) {
    const result = await fetch(adminURL, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${credential}`,
      },
      body: JSON.stringify({ operation: "backend.configure", ...forged }),
    });
    assert.equal(result.status, 401);
  }
  const approved = await fetch(adminURL, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${adminToken}`,
    },
    body: JSON.stringify({
      operation: "backend.configure",
      kind: "custom",
      command: process.execPath,
    }),
  });
  assert.equal(approved.status, 200);
  assert.equal(
    (await approved.json()).result.backend.command,
    process.execPath,
  );
  assert.equal(authority.command, process.execPath);

  const selection = (await onPhone("point_guard_state")).data;
  assert.deepEqual(selection, (await onDesktop("point_guard_state")).data);
  assert.equal(selection.session, configured.session);
  assert.equal(selection.command, undefined);
  const scoped = { session: selection.session };
  assert.equal(
    (
      await onPhone("point_guard_get", {
        ...forged,
        ...scoped,
        machine: "foreign",
        cwd: "/outside",
        agent_id: "ag-worker",
      })
    ).data.snapshot.agent_id,
    selection.session,
  );
  assert.equal(authority.cwd, directory);
  assert.equal(authority.command, process.execPath);
  assert.equal(frames.at(-1).cwd, undefined);
  assert.equal(frames.at(-1).command, undefined);
  assert.equal(selection.authorization, undefined);
  assert.equal(selection.read_authorization_hash, undefined);
  assert.equal(selection.write_authorization_hash, undefined);
  const readAuthorization = frames.at(-1).authorization;
  assert.notEqual(readAuthorization, forged.authorization);
  const polled = await onPhone("point_guard_poll", {
    ...forged,
    ...scoped,
    after_revision: 1,
  });
  assert.equal(polled.ok, true);
  assert.equal(polled.data.authorization, undefined);
  assert.equal(frames.at(-1).authorization, readAuthorization);
  assert.equal(frames.at(-1).request.type, "conversation_poll");
  assert.equal(frames.at(-1).request.agent_id, selection.session);
  assert.equal(
    (await onPhone("point_guard_get", { session: randomUUID() })).ok,
    false,
  );

  assert.equal(
    (await onPhone("point_guard_send", { ...scoped, text: "pair test" })).ok,
    true,
  );
  assert.equal(
    Object.hasOwn(frames.at(-1).request, "expected_session_id"),
    false,
  );
  assert.equal(
    (
      await onDesktop("point_guard_send", {
        ...scoped,
        text: "empty binding",
        expected_session_id: "",
      })
    ).ok,
    true,
  );
  assert.equal(frames.at(-1).request.expected_session_id, "");
  assert.notEqual(frames.at(-1).authorization, readAuthorization);
  const duplicate = randomUUID();
  assert.equal(
    (await onPhone("point_guard_interrupt", scoped, duplicate)).ok,
    true,
  );
  const reconnected = await connect(remote, phone, true, trust.tls.cert);
  assert.equal(
    (await call(reconnected, phone, "point_guard_interrupt", scoped, duplicate))
      .ok,
    false,
  );
  reconnected.close();

  const begin = waiting();
  let finish;
  block = new Promise((resolve) => {
    finish = resolve;
  });
  const inflight = onPhone("point_guard_send", {
    ...scoped,
    text: "one dispatch",
  });
  await begin;
  const queued = onPhone("point_guard_respond", {
    ...scoped,
    request_id: "exact",
    decision: { option_id: "one" },
  });
  await trust.setWorkspaceManagement(phone.deviceId, false);
  finish();
  assert.equal((await inflight).ok, false);
  assert.equal((await queued).ok, false);
  assert.equal(
    frames.some((frame) => frame.request.type === "conversation_respond"),
    false,
  );

  for (const terminals of ["control", "view", "off"]) {
    await trust.setTerminals(phone.deviceId, terminals);
    assert.equal(
      (await onPhone("point_guard_get", scoped)).ok,
      terminals !== "off",
    );
    const before = frames.length;
    for (const [op, level] of pointGuardOperations) {
      if (level === "send") assert.equal((await onPhone(op, scoped)).ok, false);
    }
    assert.equal(frames.length, before);
  }
  await trust.setTerminals(phone.deviceId, "view");
  queue = Array.from({ length: 65 }, (_, i) => ({
    id: `q${i}`,
    text: "x".repeat(1024),
    state: "held",
  }));
  const queueReads = frames.length;
  const initial = await onPhone("point_guard_get", scoped);
  assert.equal(initial.ok, true);
  assert.equal(initial.data.snapshot.queued_total, 65);
  assert.equal(initial.data.snapshot.queued.length, 64);
  assert.equal(initial.data.snapshot.queued.at(-1).id, "q63");
  assert.ok(initial.data.snapshot.queued[0].text.endsWith("…"));

  // An older daemon ignores the projection flag and sends a queue delta.
  queue = queue.slice(1);
  queueEvents = [{ type: "unqueued", id: "q0" }];
  oversizedGet = true;
  const afterRemoval = await onPhone("point_guard_poll", {
    ...scoped,
    after_revision: initial.data.snapshot.revision,
    limit: 8,
  });
  assert.equal(afterRemoval.ok, true);
  assert.equal(afterRemoval.data.type, "conversation");
  assert.equal(afterRemoval.data.snapshot.queued_total, 64);
  assert.deepEqual(
    afterRemoval.data.snapshot.queued.map(({ id }) => id),
    queue.map(({ id }) => id),
  );
  const reads = frames.slice(queueReads);
  assert.deepEqual(
    reads.map(({ request }) => [
      request.type,
      request.limit,
      request.queue_preview,
    ]),
    [
      ["conversation_get", 200, true],
      ["conversation_poll", 8, true],
      ["conversation_get", 8, true],
      ["conversation_get", 2, true],
    ],
  );
  assert.ok(
    reads.every(({ authorization }) => authorization === readAuthorization),
  );
  const beforeDenied = frames.length;
  assert.equal(
    (await onPhone("point_guard_send", { ...scoped, text: "read-only" })).ok,
    false,
  );
  assert.equal(frames.length, beforeDenied);

  const closed = once(paired, "close");
  await trust.revokeDevice(phone.deviceId);
  assert.equal((await closed)[0], 4001);
});

test("backend and working folder retain independent selections and read-only history", async () => {
  const state = localState();
  const mkRoute = (cwd) =>
    pointGuardAcp({
      state,
      cwd,
      socket: "local",
      publishAuthority: async () => {},
      ask: async (_, frame) => ({
        type: "conversation",
        snapshot: { agent_id: frame.session, requests: [], items: [] },
      }),
    });
  const directory = process.cwd();
  let bridge = mkRoute(directory);
  const pi = { kind: "pi", command: process.execPath };
  const claude = { kind: "claude", command: process.execPath };
  const first = await bridge.configure(pi);
  const request = (op, fields) =>
    bridge.askChat(
      { op, id: randomUUID(), ...fields },
      { allowed: () => true, clientId: "owner" },
    );
  const second = await request("point_guard_new", { session: first.session });
  assert.notEqual(first.session, second.session);
  assert.equal(
    (
      await request("point_guard_get", {
        session: second.session,
        history: first.session,
      })
    ).snapshot.agent_id,
    first.session,
  );
  await assert.rejects(
    request("point_guard_send", {
      session: second.session,
      history: first.session,
    }),
    /unavailable/,
  );
  const third = await bridge.configure(claude);
  assert.notEqual(third.session, second.session);
  for (const fields of [
    { session: first.session },
    { session: third.session, history: first.session },
  ]) {
    await assert.rejects(
      request("point_guard_get", fields),
      /changed conversations|unavailable/,
    );
  }
  assert.equal((await bridge.configure(pi)).session, second.session);
  await bridge.close();
  bridge = mkRoute(directory);
  await bridge.prepare();
  assert.equal((await request("point_guard_state")).session, second.session);
  const anotherFolder = mkRoute(path.dirname(directory));
  await anotherFolder.prepare();
  assert.notEqual(anotherFolder.configuration().session, second.session);
  await Promise.all([bridge.close(), anotherFolder.close()]);
});

test("ordinary conversation relay refuses Point Guard before looking up a machine", async () => {
  await assert.rejects(
    relayConversation(
      { op: "point_guard_conversation", agent_id: "agent", machine: "remote" },
      {
        daemons: {
          resolve: async () =>
            assert.fail("ordinary relay looked up a machine"),
        },
        check: () => {},
      },
    ),
    /Unsupported conversation operation/,
  );
});
