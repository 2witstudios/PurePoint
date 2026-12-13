import test from "node:test";
import assert from "node:assert/strict";
import net from "node:net";
import path from "node:path";
import { rm } from "node:fs/promises";
import { setTimeout as delay } from "node:timers/promises";
import { createDaemons } from "./daemon.js";
import { terminalConnection } from "./terminals.js";
import { browserInputEvent } from "./browsers.js";
import { daemonEndpoint } from "./pipe-name.js";
import { privateTemp } from "./private-temp.test-helper.js";

async function until(fn) {
  for (let i = 0; i < 400; i++) {
    if (fn()) return;
    await delay(5);
  }
  throw new Error("Timed out waiting for requirement");
}

const tab = (driver = "agent", extra = {}) => ({
  tab_id: "T-1",
  url: "http://localhost:3000/",
  title: "Dev server",
  loading: false,
  driver,
  can_go_back: true,
  can_go_forward: false,
  width: 1280,
  height: 800,
  opener: "ag-1",
  ...extra,
});

/** A daemon that serves one project, answers browser_attach, and records every op. */
async function fixture(t) {
  const home = await privateTemp("pb-");
  const sockets = new Set();
  const viewers = [];
  const ops = [];
  let closeOnAttach = false;
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    socket.on("error", () => {});
    let pending = "";
    const send = (x) => socket.write(JSON.stringify(x) + "\n");
    socket.on("data", (data) => {
      pending += data.toString();
      let index;
      while ((index = pending.indexOf("\n")) >= 0) {
        const r = JSON.parse(pending.slice(0, index));
        pending = pending.slice(index + 1);
        if (r.type === "inventory" && r.kind === "projects")
          send({
            type: "inventory",
            project_root: null,
            // A report listing an unavailable project is incomplete.
            complete: false,
            projects: [
              {
                project_root: "/registered",
                name: "registered",
                available: true,
                counts: {},
              },
              {
                project_root: "/offline",
                name: "offline",
                available: false,
                counts: {},
              },
            ],
          });
        else if (r.type === "browser_attach") {
          if (closeOnAttach)
            send({ type: "browser_tab_closed", tab_id: r.tab_id });
          else {
            viewers.push({ socket, send, request: r });
            send({ type: "browser_attached", tab: tab() });
          }
        } else if (r.type === "browser") ops.push(r);
      }
    });
  });
  await new Promise((resolve) =>
    server.listen(daemonEndpoint(path.join(home, "daemon.sock")), resolve),
  );
  t.after(async () => {
    for (const socket of sockets) socket.destroy();
    await new Promise((resolve) => server.close(resolve));
    await rm(home, { recursive: true, force: true });
  });
  const frame = (viewer, seq) =>
    viewer.send({
      type: "browser_frame",
      tab_id: "T-1",
      seq,
      data: Buffer.from(`jpeg-${seq}`).toString("base64"),
      width: 1280,
      height: 800,
    });
  return {
    daemons: createDaemons({ puHome: home }),
    viewers,
    ops,
    frame,
    closeOnAttach(v) {
      closeOnAttach = v;
    },
  };
}

/** One phone socket. `slow` holds each WebSocket send until `flush`. */
function phone(f, { permission = "control", slow = false } = {}) {
  const records = [],
    callbacks = [];
  let grant = permission;
  const ws = {
    readyState: 1,
    bufferedAmount: 0,
    send(record, callback) {
      records.push(JSON.parse(record));
      if (slow) callbacks.push(callback);
      else queueMicrotask(() => callback());
    },
  };
  const connection = terminalConnection({
    ws,
    identity: { deviceId: "phone" },
    permission: () => grant,
    send: (r) => records.push(r),
    daemons: f.daemons,
  });
  let n = 0;
  const request = (r) =>
    connection.request({ version: 1, id: `r-${++n}`, ...r });
  return {
    connection,
    records,
    request,
    open: () =>
      request({
        op: "browser.open",
        machine: "local",
        projectId: "/registered",
        tabId: "T-1",
      }),
    flush() {
      const pending = callbacks.splice(0);
      for (const callback of pending) callback();
      return pending.length;
    },
    grant(value) {
      grant = value;
      connection.changed();
    },
    frames: () => records.filter((r) => r.type === "browser.frame"),
  };
}

test("View opens a registered project's tab and gets frames, state and closure on its own socket only", async (t) => {
  const f = await fixture(t);
  const a = phone(f, { permission: "view" });
  const b = phone(f);
  t.after(() => {
    a.connection.dispose();
    b.connection.dispose();
  });
  const opened = await a.open();
  assert.equal(opened.tab.tab_id, "T-1");
  assert.equal(opened.tab.driver, "agent");
  assert.equal(opened.tab.opener, undefined, "only what a viewer draws");
  assert.equal(opened.tab.passkey_refused, undefined);
  assert.deepEqual(f.viewers[0].request, {
    type: "browser_attach",
    project_root: "/registered",
    tab_id: "T-1",
  });
  f.frame(f.viewers[0], 1);
  f.viewers[0].send({
    type: "browser_tab_state",
    tab: tab("agent", { passkey_refused: "example.com" }),
  });
  await until(
    () =>
      a.frames().length === 1 &&
      a.records.some((r) => r.type === "browser.state"),
  );
  assert.equal(
    a.records.find((r) => r.type === "browser.state").tab.passkey_refused,
    "example.com",
    "the phone can explain a refused passkey",
  );
  assert.equal(a.frames()[0].streamId, opened.streamId);
  assert.equal(Buffer.from(a.frames()[0].data, "base64").toString(), "jpeg-1");
  assert.equal(b.records.length, 0);
  await assert.rejects(
    b.request({ op: "browser.ack", streamId: opened.streamId, seq: 1 }),
    /Unknown browser stream/,
  );
  f.viewers[0].send({ type: "browser_tab_closed", tab_id: "T-1" });
  await until(() => a.records.some((r) => r.type === "browser.closed"));
  assert.equal(
    a.records.find((r) => r.type === "browser.closed").reason,
    "Browser tab closed",
  );
  assert.deepEqual(
    await a.request({ op: "browser.close", streamId: opened.streamId }),
    {},
    "closing an ended stream is idempotent",
  );
});

test("an unregistered or unavailable project, a closed tab, and Off are refused before any attach", async (t) => {
  const f = await fixture(t);
  const p = phone(f);
  t.after(() => p.connection.dispose());
  for (const projectId of ["/elsewhere", "/offline"])
    await assert.rejects(
      p.request({
        op: "browser.open",
        machine: "local",
        projectId,
        tabId: "T-1",
      }),
      /Registered available project required/,
    );
  await assert.rejects(
    p.request({
      op: "browser.open",
      machine: "local",
      projectId: "/registered",
      tabId: "../x",
    }),
    /browser tab required/,
  );
  assert.equal(f.viewers.length, 0);
  f.closeOnAttach(true);
  await assert.rejects(p.open(), /Browser tab closed/);
  const off = phone(f, { permission: "off" });
  await assert.rejects(off.open(), /View or Control/);
});

test("frames are paced by completed sends: acks wait for the send, and a waiting frame is replaced", async (t) => {
  const f = await fixture(t);
  const p = phone(f, { permission: "view", slow: true });
  t.after(() => p.connection.dispose());
  const { streamId } = await p.open();
  const viewer = f.viewers[0];
  f.frame(viewer, 1);
  f.frame(viewer, 2);
  await until(() => p.frames().length === 1);
  await delay(20);
  assert.equal(p.frames().length, 1, "one frame in flight on the WebSocket");
  // The phone acks before the bridge has seen the send complete: held, not relayed.
  await p.request({ op: "browser.ack", streamId, seq: 1 });
  await delay(20);
  assert.equal(f.ops.length, 0);
  // A third frame replaces the waiting second one, which is acked so the window moves.
  f.frame(viewer, 3);
  await until(() => f.ops.length === 1);
  assert.deepEqual(f.ops[0].op, { action: "frame_ack", seq: 2 });
  assert.equal(p.flush(), 1);
  await until(() => f.ops.length === 2);
  assert.deepEqual(f.ops[1].op, { action: "frame_ack", seq: 1 });
  await until(() => p.frames().length === 2);
  assert.deepEqual(
    p.frames().map((r) => r.seq),
    [1, 3],
  );
  // An ack for a frame never sent is refused.
  await assert.rejects(
    p.request({ op: "browser.ack", streamId, seq: 9 }),
    /Unknown browser frame/,
  );
  p.flush();
  await p.request({ op: "browser.ack", streamId, seq: 3 });
  await until(() => f.ops.length === 3);
  assert.deepEqual(f.ops[2].op, { action: "frame_ack", seq: 3 });
});

test("Control drives the tab with bounded ops; View is refused before the daemon sees them", async (t) => {
  const f = await fixture(t);
  const p = phone(f);
  t.after(() => p.connection.dispose());
  const { streamId } = await p.open();
  const drive = (op, fields) => p.request({ op, streamId, ...fields });
  await drive("browser.control", { driver: "human" });
  await drive("browser.resize", { width: 390, height: 640, scale: 3 });
  await drive("browser.input", {
    event: {
      kind: "mouse",
      action: "down",
      x: 10,
      y: 20,
      button: "left",
      click_count: 1,
      modifiers: 0,
      extra: "dropped",
    },
  });
  await drive("browser.input", { event: { kind: "text", text: "héllo" } });
  await drive("browser.navigate", { url: "https://example.com/" });
  await drive("browser.history", { direction: "back" });
  await until(() => f.ops.length === 6);
  assert.deepEqual(
    f.ops.map((r) => r.op),
    [
      { action: "control", driver: "human" },
      { action: "resize", width: 390, height: 640, scale: 3 },
      {
        action: "input",
        event: {
          kind: "mouse",
          action: "down",
          x: 10,
          y: 20,
          button: "left",
          click_count: 1,
          modifiers: 0,
        },
      },
      { action: "input", event: { kind: "text", text: "héllo" } },
      { action: "navigate", url: "https://example.com/" },
      { action: "history", direction: "back" },
    ],
  );
  assert.ok(f.ops.every((r) => r.project_root === "/registered"));
  for (const [op, fields, message] of [
    ["browser.resize", { width: 100, height: 640, scale: 2 }, /200–4000/],
    ["browser.resize", { width: 390, height: 640, scale: 4 }, /scale 1–3/],
    ["browser.navigate", { url: "file:///etc/passwd" }, /http or https/],
    ["browser.navigate", { url: "javascript:alert(1)" }, /http or https/],
    ["browser.history", { direction: "sideways" }, /back, forward or reload/],
    ["browser.control", { driver: "robot" }, /human or agent/],
    [
      "browser.input",
      { event: { kind: "text", text: "x".repeat(65537) } },
      /65536/,
    ],
    [
      "browser.input",
      { event: { kind: "mouse", action: "down", x: Infinity, y: 0 } },
      /Invalid browser input/,
    ],
    [
      "browser.input",
      { event: { kind: "eval", expression: "1" } },
      /Invalid browser input/,
    ],
  ])
    await assert.rejects(drive(op, fields), message);
  await delay(20);
  assert.equal(f.ops.length, 6, "nothing invalid reached the daemon");

  const viewer = phone(f, { permission: "view" });
  t.after(() => viewer.connection.dispose());
  const watched = await viewer.open();
  for (const op of [
    "browser.input",
    "browser.resize",
    "browser.control",
    "browser.navigate",
    "browser.history",
  ])
    await assert.rejects(
      viewer.request({
        op,
        streamId: watched.streamId,
        driver: "human",
        url: "https://example.com/",
        direction: "back",
        width: 390,
        height: 640,
        scale: 2,
        event: { kind: "text", text: "x" },
      }),
      /view-only on this device/,
    );
  await delay(20);
  assert.equal(f.ops.length, 6);
});

test("a downgrade hands back the tab this socket drives, then fences on View and closes on Off", async (t) => {
  const f = await fixture(t);
  const p = phone(f);
  t.after(() => p.connection.dispose());
  const { streamId } = await p.open();
  await p.request({ op: "browser.control", streamId, driver: "human" });
  await until(() => f.ops.length === 1);
  p.grant("view");
  await until(() => f.ops.length === 2);
  assert.deepEqual(f.ops[1].op, { action: "control", driver: "agent" });
  assert.ok(
    !p.records.some((r) => r.type === "browser.closed"),
    "View keeps watching",
  );
  await assert.rejects(
    p.request({ op: "browser.control", streamId, driver: "human" }),
    /view-only/,
  );
  // Watching continues on the same stream.
  f.frame(f.viewers[0], 4);
  await until(() => p.frames().length === 1);

  p.grant("control");
  await p.request({ op: "browser.control", streamId, driver: "human" });
  await until(() => f.ops.length === 3);
  p.grant("off");
  await until(() => f.ops.length === 4);
  assert.deepEqual(f.ops[3].op, { action: "control", driver: "agent" });
  await until(() => p.records.some((r) => r.type === "browser.closed"));
  assert.equal(
    p.records.find((r) => r.type === "browser.closed").reason,
    "Terminal permission removed",
  );
});

test("a tab someone else handed back is not handed back again, and a disconnect never hands back", async (t) => {
  const f = await fixture(t);
  const p = phone(f);
  const { streamId } = await p.open();
  await p.request({ op: "browser.control", streamId, driver: "human" });
  f.viewers[0].send({ type: "browser_tab_state", tab: tab("agent") });
  await until(() => p.records.some((r) => r.type === "browser.state"));
  p.grant("view");
  await delay(30);
  assert.equal(f.ops.length, 1);
  p.grant("control");
  await p.request({ op: "browser.control", streamId, driver: "human" });
  await until(() => f.ops.length === 2);
  p.connection.dispose();
  await delay(30);
  assert.equal(
    f.ops.length,
    2,
    "D3: the daemon decides once the last viewer leaves",
  );
});

test("input events keep only known fields and bounds", () => {
  assert.deepEqual(
    browserInputEvent({ kind: "wheel", x: 1, y: 2, dx: 0, dy: -40 }),
    {
      kind: "wheel",
      x: 1,
      y: 2,
      dx: 0,
      dy: -40,
      modifiers: 0,
    },
  );
  assert.deepEqual(
    browserInputEvent({
      kind: "key",
      action: "down",
      key: "Enter",
      text: "\r",
      modifiers: 8,
    }),
    {
      kind: "key",
      action: "down",
      key: "Enter",
      text: "\r",
      modifiers: 8,
    },
  );
  assert.throws(() =>
    browserInputEvent({ kind: "key", action: "down", key: "a", modifiers: 16 }),
  );
  assert.throws(() =>
    browserInputEvent({
      kind: "mouse",
      action: "down",
      x: 1,
      y: 1,
      click_count: 9,
    }),
  );
});
