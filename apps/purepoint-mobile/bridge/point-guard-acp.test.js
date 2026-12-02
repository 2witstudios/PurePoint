import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { randomUUID, X509Certificate } from "node:crypto";
import { rm } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import WebSocket from "ws";
import { serve } from "./network.js";
import { openTrustStore } from "./trust.js";
import { privateTemp } from "./private-temp.test-helper.js";
import { pointGuardAcp } from "./point-guard-acp.js";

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
  let block;
  let started;
  const waiting = () =>
    new Promise((resolve) => {
      started = resolve;
    });
  const route = pointGuardAcp({
    state,
    cwd: directory,
    socket: "local-test-socket",
    ask: async (socket, frame) => {
      assert.equal(socket, "local-test-socket");
      frames.push(frame);
      if (block) {
        const pending = block;
        block = undefined;
        started();
        await pending;
      }
      if (frame.request.type === "conversation_get")
        return {
          type: "conversation",
          snapshot: {
            agent_id: frame.session,
            revision: 1,
            items: [],
            requests: [],
            turn: null,
          },
        };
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
  const remote = await serve(controller, {
    host: "127.0.0.1",
    port: 0,
    pointGuard: route,
    trust,
    tls: trust.tls,
  });
  t.after(async () => {
    await Promise.all([remote.shutdown(), local.shutdown(), route.close()]);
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

  const selection = (await onPhone("point_guard_state")).data;
  assert.deepEqual(selection, (await onDesktop("point_guard_state")).data);
  assert.equal(selection.session, configured.session);
  assert.equal(selection.command, undefined);
  const scoped = { session: selection.session };
  assert.equal(
    (
      await onPhone("point_guard_get", {
        ...scoped,
        machine: "foreign",
        cwd: "/outside",
        agent_id: "ag-worker",
      })
    ).data.snapshot.agent_id,
    selection.session,
  );
  assert.equal(frames.at(-1).cwd, directory);
  assert.equal(frames.at(-1).request.agent_id, selection.session);
  assert.equal(
    (await onPhone("point_guard_get", { session: randomUUID() })).ok,
    false,
  );

  assert.equal(
    (await onPhone("point_guard_send", { ...scoped, text: "pair test" })).ok,
    true,
  );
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
    for (const op of [
      "point_guard_send",
      "point_guard_respond",
      "point_guard_attach",
      "point_guard_new",
      "point_guard_select",
    ])
      assert.equal((await onPhone(op, scoped)).ok, false);
  }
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
  assert.notEqual((await bridge.configure(claude)).session, second.session);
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
