import test from "node:test";
import assert from "node:assert/strict";
import WebSocket from "ws";
import { Rpc } from "./rpc.js";
import { Controller } from "./controller.js";
import { serve } from "./network.js";
import { fileURLToPath } from "node:url";
import { randomBytes } from "node:crypto";
import {
  CONTROL,
  MEMBER,
  VIEW,
  bridge,
  deviceSocket,
  tempDir,
} from "./device-fixture.test-helper.js";

/**
 * The phone is a mesh device session whose grants match the access asked
 * for (`point_guard` always: chat follows its terminals and management); the
 * desktop is this computer's own app over loopback. `grants` is the live
 * list: change it to change the phone's access.
 */
async function trustedTransport(
  controller,
  { terminals = "control", workspaceManagement = true } = {},
) {
  const grants = [
    ...(terminals === "control" ? CONTROL : terminals === "view" ? VIEW : []),
    ...(workspaceManagement ? ["create_worktree"] : []),
    "point_guard",
  ];
  const device = await bridge(tempDir(), { grants, controller });
  const desktop = {
    credential: randomBytes(32).toString("base64url"),
    clientId: "desktop",
  };
  const local = await serve(controller, {
    host: "127.0.0.1",
    port: 0,
    localAdmin: { token: desktop.credential, clientId: desktop.clientId },
  });
  const nativeURL = `ws://127.0.0.1:${local.address().port}/v1`;
  return {
    phoneId: MEMBER,
    grants,
    /** A policy the daemon applies: open sockets hear it at once. */
    apply: device.apply,
    connect: async (kind = "phone") =>
      kind === "desktop"
        ? client(
            new WebSocket(nativeURL, {
              headers: {
                Authorization: `Bearer ${desktop.credential}`,
                "X-PointGuard-Client-ID": desktop.clientId,
              },
            }),
            desktop.clientId,
          )
        : client((await deviceSocket(device.handoff)).ws, MEMBER),
    shutdown: async () => {
      await device.close();
      await local.shutdown();
    },
  };
}
const fixtureImage = {
  type: "image",
  mimeType: "image/png",
  data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aTz0AAAAASUVORK5CYII=",
};
function client(ws, clientId) {
  return new Promise((resolve, reject) => {
    const pending = new Map();
    let id = 0;
    let epoch;
    let snapshot;
    ws.on("message", (x) => {
      const r = JSON.parse(x.toString());
      if (r.type === "snapshot") {
        epoch = r.epoch;
        snapshot = r;
      }
      if (r.data?.epoch) epoch = r.data.epoch;
      if (r.type === "receipt") {
        const p = pending.get(r.id);
        if (p) {
          pending.delete(r.id);
          r.ok ? p.resolve(r.data) : p.reject(new Error(r.error));
        }
      }
    });
    const opened = () =>
      resolve({
        ws,
        get snapshot() {
          return snapshot;
        },
        call: (op, fields = {}) =>
          new Promise((resolve, reject) => {
            const key = String(++id) + crypto.randomUUID();
            pending.set(key, { resolve, reject });
            ws.send(
              JSON.stringify({
                version: 1,
                clientId,
                epoch,
                id: key,
                op,
                ...fields,
              }),
            );
          }),
        close: () =>
          new Promise((resolve) => {
            ws.once("close", resolve);
            ws.close();
          }),
      });
    if (ws.readyState === WebSocket.OPEN) opened();
    else {
      ws.once("error", reject);
      ws.once("open", opened);
    }
  });
}
test("full fixture flow reconnects without replay, recovers queue on Stop and answers dialogs", async () => {
  const rpc = new Rpc(
    process.execPath,
    [fileURLToPath(new URL("./fixture.js", import.meta.url))],
    process.cwd(),
    process.env,
  );
  const c = new Controller(rpc, { list: async () => [] });
  await c.refresh();
  const server = await trustedTransport(c);
  let p;
  try {
    p = await server.connect();
    const initial = await p.call("sync");
    assert.equal(
      (
        await p.call("send", {
          text: "/fixture-slow",
          mode: "send",
          epoch: initial.epoch,
        })
      ).disposition,
      "started",
    );
    let state = await p.call("sync");
    assert.equal(state.busy, true);
    assert.equal(
      (
        await p.call("send", {
          text: "Recover this follow-up",
          mode: "after",
          epoch: state.epoch,
        })
      ).disposition,
      "queued",
    );
    await p.close();
    p = await server.connect();
    state = await p.call("sync");
    assert.equal(state.messages.filter((m) => m.role === "user").length, 1);
    assert.equal(state.queue[0].text, "Recover this follow-up");
    const stopped = await p.call("stop", {
      epoch: state.epoch,
      runId: state.runId,
    });
    assert.deepEqual(stopped.followUp, ["Recover this follow-up"]);
    state = await p.call("sync");
    assert.equal(state.busy, false);
    assert.equal(state.queue.length, 0);
    assert.equal((await rpc.call("get_state")).isStreaming, false);
    await p.call("send", {
      text: "/fixture-confirm",
      mode: "send",
      epoch: state.epoch,
    });
    state = await p.call("sync");
    assert.equal(state.dialogs[0].method, "confirm");
    await p.close();
    p = await server.connect();
    state = await p.call("sync");
    await p.call("answer", { dialogId: state.dialogs[0].id, confirmed: true });
    state = await p.call("sync");
    assert.equal(state.dialogs.length, 0);
    assert.equal(state.busy, false);
    assert.ok(
      state.messages.some((m) => m.text === "Extension received: true"),
    );
  } finally {
    if (p?.ws.readyState === WebSocket.OPEN) await p.close();
    await server.shutdown();
    c.dispose();
    await rpc.close();
  }
});
test("given an image upload should reach the RPC child and survive reconnect without replay", async () => {
  const rpc = new Rpc(
    process.execPath,
    [fileURLToPath(new URL("./fixture.js", import.meta.url))],
    process.cwd(),
    process.env,
  );
  const c = new Controller(rpc, { list: async () => [] });
  await c.refresh();
  const server = await trustedTransport(c);
  let p;
  try {
    p = await server.connect();
    const first = await p.call("sync");
    await p.call("send", {
      epoch: first.epoch,
      text: "/fixture-slow",
      mode: "send",
      images: [fixtureImage],
    });
    const native = await rpc.call("get_entries");
    assert.deepEqual(
      native.entries.find((e) => e.message?.role === "user").message.content[1],
      fixtureImage,
    );
    await p.close();
    p = await server.connect();
    const state = await p.call("sync");
    assert.equal(state.messages.filter((m) => m.role === "user").length, 1);
    assert.match(
      state.messages.find((m) => m.role === "user").text,
      /\[Image\]/,
    );
    await p.call("stop", { epoch: state.epoch, runId: state.runId });
  } finally {
    if (p?.ws.readyState === WebSocket.OPEN) await p.close();
    await server.shutdown();
    c.dispose();
    await rpc.close();
  }
});

const waitFor = async (predicate) => {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.fail("Both clients did not receive the authoritative update");
};

test("phone and desktop share streaming, queue ownership, dialogs, session races and independent reconnect", async () => {
  const rpc = new Rpc(
    process.execPath,
    [fileURLToPath(new URL("./fixture.js", import.meta.url))],
    process.cwd(),
    process.env,
  );
  const c = new Controller(rpc, { list: async () => [] });
  await c.refresh();
  const server = await trustedTransport(c);
  let p, d;
  try {
    p = await server.connect();
    d = await server.connect("desktop");
    const initial = await p.call("sync");
    await d.call("sync");
    await p.call("send", {
      text: "/fixture-slow",
      mode: "send",
      epoch: initial.epoch,
    });
    const running = await p.call("sync");
    await waitFor(
      () =>
        p.snapshot?.revision >= running.revision &&
        d.snapshot?.revision >= running.revision,
    );
    assert.deepEqual(p.snapshot, d.snapshot);
    assert.ok(d.snapshot.tools.some((tool) => tool.state === "running"));
    await assert.rejects(
      d.call("send", {
        text: "Racing idle send",
        mode: "send",
        epoch: initial.epoch,
      }),
      /running/,
    );
    await Promise.all([
      p.call("send", {
        text: "Identical queued text",
        mode: "after",
        epoch: running.epoch,
      }),
      d.call("send", {
        text: "Identical queued text",
        mode: "after",
        epoch: running.epoch,
      }),
    ]);
    const queued = await d.call("sync");
    // Each owns its own entry; which lands first is the race (the phone's
    // grants are asked of the daemon before its send reaches the controller).
    assert.deepEqual(
      queued.queue.map((item) => item.clientId).sort(),
      [server.phoneId, "desktop"].sort(),
    );
    assert.notEqual(queued.queue[0].id, queued.queue[1].id);
    await d.call("stop", { epoch: running.epoch, runId: running.runId });
    const stopped = await p.call("sync");
    assert.deepEqual(
      stopped.canceled.map((item) => item.clientId),
      queued.queue.map((item) => item.clientId),
    );
    assert.deepEqual(
      stopped.canceled.map((item) => item.id),
      queued.queue.map((item) => item.id),
    );
    await waitFor(
      () =>
        p.snapshot?.revision >= stopped.revision &&
        d.snapshot?.revision >= stopped.revision,
    );
    assert.deepEqual(p.snapshot, d.snapshot);
    await p.call("send", {
      text: "/fixture-confirm",
      mode: "send",
      epoch: stopped.epoch,
    });
    const dialog = await d.call("sync");
    const answers = await Promise.allSettled([
      p.call("answer", {
        epoch: dialog.epoch,
        dialogId: dialog.dialogs[0].id,
        confirmed: true,
      }),
      d.call("answer", {
        epoch: dialog.epoch,
        dialogId: dialog.dialogs[0].id,
        confirmed: false,
      }),
    ]);
    assert.equal(
      answers.filter((answer) => answer.status === "fulfilled").length,
      1,
    );
    assert.match(
      answers.find((answer) => answer.status === "rejected").reason.message,
      /already answered/,
    );
    const settled = await d.call("sync");
    const switches = await Promise.allSettled([
      p.call("new", { epoch: settled.epoch }),
      d.call("new", { epoch: settled.epoch }),
    ]);
    assert.equal(
      switches.filter((result) => result.status === "fulfilled").length,
      1,
    );
    assert.match(
      switches.find((result) => result.status === "rejected").reason.message,
      /Conversation changed/,
    );
    const switched = await d.call("sync");
    await waitFor(
      () =>
        p.snapshot?.epoch === switched.epoch &&
        d.snapshot?.epoch === switched.epoch,
    );
    assert.deepEqual(p.snapshot, d.snapshot);
    await p.close();
    await d.call("send", {
      epoch: switched.epoch,
      text: "/fixture-slow",
      mode: "send",
    });
    p = await server.connect();
    const reconnected = await p.call("sync");
    assert.equal(reconnected.busy, true);
    assert.equal(
      reconnected.messages.filter((message) => message.role === "user").length,
      1,
    );
    assert.equal(d.ws.readyState, WebSocket.OPEN);
    await p.call("stop", {
      epoch: reconnected.epoch,
      runId: reconnected.runId,
    });
    await assert.rejects(
      d.call("stop", { epoch: reconnected.epoch, runId: reconnected.runId }),
      /changed/,
    );
  } finally {
    for (const client of [p, d])
      if (client?.ws.readyState === WebSocket.OPEN) await client.close();
    await server.shutdown();
    c.dispose();
    await rpc.close();
  }
});

test("View phones read chat and Off phones get none, end to end against the real controller", async () => {
  const rpc = new Rpc(
    process.execPath,
    [fileURLToPath(new URL("./fixture.js", import.meta.url))],
    process.cwd(),
    process.env,
  );
  const c = new Controller(rpc, { list: async () => [] });
  await c.refresh();
  const server = await trustedTransport(c, {
    terminals: "view",
    workspaceManagement: false,
  });
  let p;
  let desktop;
  try {
    p = await server.connect();
    desktop = await server.connect("desktop");
    const state = await p.call("sync");
    await assert.rejects(
      p.call("send", { text: "hello", mode: "send", epoch: state.epoch }),
      /read-only/,
    );
    await assert.rejects(p.call("new", { epoch: state.epoch }), /read-only/);
    const before = (await desktop.call("sync")).messages.length;
    assert.equal(before, state.messages.length, "rejected send never ran");
    await desktop.call("send", {
      text: "from the Mac",
      mode: "send",
      epoch: state.epoch,
    });
    for (
      let i = 0;
      i < 100 && !p.snapshot?.messages?.some((m) => m.text === "from the Mac");
      i++
    )
      await new Promise((resolve) => setTimeout(resolve, 20));
    assert.ok(
      p.snapshot.messages.some((m) => m.text === "from the Mac"),
      "read-only phone still receives broadcasts",
    );
    // Off: the phone keeps point_guard but may no longer watch terminals.
    server.grants.splice(0, server.grants.length, "point_guard");
    // A device's grants are asked again at its next request.
    await assert.rejects(p.call("sync"), /View or Control/);
    const seen = p.snapshot.revision;
    const latest = await desktop.call("sync");
    await desktop.call("send", {
      text: "after downgrade",
      mode: latest.busy ? "after" : "send",
      epoch: latest.epoch,
    });
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(p.snapshot.revision, seen, "off phone receives no snapshots");
    await assert.rejects(
      p.call("history", { sessionId: "x" }),
      /View or Control/,
    );
  } finally {
    if (p?.ws.readyState === WebSocket.OPEN) await p.close();
    if (desktop?.ws.readyState === WebSocket.OPEN) await desktop.close();
    await server.shutdown();
    c.dispose();
    await rpc.close();
  }
});

test("a phone whose grants drop to Off stops hearing chat snapshots before it asks anything again", async () => {
  const rpc = new Rpc(
    process.execPath,
    [fileURLToPath(new URL("./fixture.js", import.meta.url))],
    process.cwd(),
    process.env,
  );
  const c = new Controller(rpc, { list: async () => [] });
  await c.refresh();
  const server = await trustedTransport(c, {
    terminals: "view",
    workspaceManagement: false,
  });
  let p;
  let desktop;
  try {
    p = await server.connect();
    desktop = await server.connect("desktop");
    await p.call("sync");
    // The daemon applies it: the bridge re-asks without a request and tells
    // the phone its permissions are now Off.
    const off = new Promise((resolve) =>
      p.ws.on("message", (bytes) => {
        const frame = JSON.parse(bytes.toString());
        if (frame.type === "permissions" && frame.terminals === "off")
          resolve(frame);
      }),
    );
    server.apply(["point_guard"]);
    await off;
    const seen = p.snapshot?.revision;
    const latest = await desktop.call("sync");
    await desktop.call("send", {
      text: "after downgrade",
      mode: latest.busy ? "after" : "send",
      epoch: latest.epoch,
    });
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(p.snapshot?.revision, seen, "off phone receives no snapshots");
  } finally {
    if (p?.ws.readyState === WebSocket.OPEN) await p.close();
    if (desktop?.ws.readyState === WebSocket.OPEN) await desktop.close();
    await server.shutdown();
    c.dispose();
    await rpc.close();
  }
});
