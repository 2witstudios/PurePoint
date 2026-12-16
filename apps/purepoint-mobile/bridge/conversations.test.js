import test from "node:test";
import assert from "node:assert/strict";
import net from "node:net";
import { EventEmitter, once } from "node:events";
import { mkdir, readFile, writeFile, rm } from "node:fs/promises";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import WebSocket from "ws";
import { createDaemons } from "./daemon.js";
import { terminalConnection } from "./terminals.js";
import { serve } from "./network.js";
import { openTrustStore } from "./trust.js";
import { daemonEndpoint } from "./pipe-name.js";
import { privateTemp } from "./private-temp.test-helper.js";
import {
  conversationAccess,
  conversationActOperations,
  conversationOperations,
  conversationPolling,
  conversationReadOperations,
  conversationFileLimit,
  conversationProtocolVersion,
  conversationReplyBytes,
  fitConversation,
} from "./conversations.js";

async function until(fn) {
  for (let i = 0; i < 400; i++) {
    if (fn()) return;
    await delay(5);
  }
  throw new Error("Timed out waiting for requirement");
}

const v17 = [
  "conversation_set_model",
  "conversation_set_mode",
  "conversation_set_effort",
  "conversation_set_setting",
  "conversation_action",
  "conversation_steer",
  "conversation_unqueue",
  "conversation_compact",
  "conversation_retry",
];

/** A daemon speaking the conversation IPC on one socket. */
async function daemon(t, socketPath, label) {
  const sockets = new Set();
  const requests = [];
  const state = {
    legacy: false,
    hold: false,
    held: [],
    items: null,
    events: null,
  };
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
        requests.push(r);
        if (state.hold && r.type.startsWith("conversation_")) {
          state.held.push({ r, socket });
          continue;
        }
        if (r.type === "health")
          send({
            type: "health_report",
            protocol_version: state.version ?? conversationProtocolVersion,
          });
        else if (r.type === "inventory")
          send({
            type: "inventory",
            complete: true,
            agents: [
              {
                id: "ag-chat",
                name: "Chat",
                agent_type: "claude",
                state: "running",
                started_at: "2026-12-01T13:00:00Z",
                mode: "chat",
                cwd: state.cwd ?? "/work/app",
                project_root: "/work/project",
              },
              {
                id: "ag-term",
                name: "Term",
                agent_type: "claude",
                state: "running",
                started_at: "2026-12-01T13:00:00Z",
              },
            ],
          });
        else if (r.type === "fs_list")
          send({
            type: "fs_list_result",
            path: state.listedRoot ?? r.path,
            truncated: state.filesTruncated === true,
            entries: (
              state.files ?? [
                ["src", true, false],
                ["src/main.rs", false, false],
                ["src/lib.rs", false, false],
                ["node_modules/x/index.js", false, false],
                ["target/debug/app", false, false],
                ["dist/out.js", false, true],
                ["README.md", false, false],
              ]
            ).map(([rel, dir, ignored]) => ({
              name: rel.split("/").at(-1),
              path: `${state.listedRoot ?? r.path}${state.listedSeparator ?? "/"}${rel}`,
              is_dir: dir,
              is_symlink: false,
              size: 1,
              modified_ms: 0,
              ignored,
            })),
          });
        else if (r.type === "agent_health")
          send({
            type: "agent_health_report",
            agents: [{ agent: "claude", signed_in: false }],
          });
        else if (r.type === "spawn")
          send({ type: "spawn_result", agent_id: "ag-login" });
        else if (r.type === "list_templates")
          send({
            type: "template_list",
            templates: [{ name: "review", description: "Review changes" }],
          });
        else if (r.type === "get_template")
          send({
            type: "template_detail",
            name: r.name,
            body: "Review this diff",
          });
        else if (r.type === "conversation_attachment_read")
          send(
            r.item_id === "image" && r.attachment_index === 0
              ? {
                  type: "conversation_attachment_data",
                  data_base64: "iVBORw0KGgo=",
                  done: true,
                }
              : {
                  type: "error",
                  code: "NOT_FOUND",
                  message: "Conversation attachment unavailable",
                },
          );
        else if (r.type === "attach_file")
          send({
            type: "attach_file_result",
            received: r.offset + Buffer.from(r.data_base64, "base64").length,
            ...(r.done
              ? { path: `/home/u/.pu/attachments/${r.upload_id}/${r.name}` }
              : {}),
          });
        else if (r.type === "conversation_get")
          send({
            type: "conversation",
            snapshot: {
              agent_id: r.agent_id,
              revision: 3,
              machine: label,
              ...(state.queued ? { queued: state.queued } : {}),
              ...(state.items
                ? {
                    items: state.items
                      .slice(
                        0,
                        r.before_item_id
                          ? state.items.findIndex(
                              (item) => item.id === r.before_item_id,
                            )
                          : state.items.length,
                      )
                      .slice(-r.limit),
                    omitted_items: Math.max(0, state.items.length - r.limit),
                  }
                : {}),
            },
          });
        else if (r.type === "conversation_poll" && state.events)
          send({
            type: "conversation_updates",
            agent_id: r.agent_id,
            revision: r.after_revision + state.events.length,
            events: state.events,
          });
        else if (r.type === "conversation_poll")
          send({
            type: "conversation_updates",
            agent_id: r.agent_id,
            revision: r.after_revision + 1,
            events: [{ type: "text_delta", item_id: "i1", delta: "hi" }],
          });
        else if (r.type === "conversation_send")
          send({
            type: "conversation_sent",
            agent_id: r.agent_id,
            turn_id: "t1",
          });
        else if (
          [
            "conversation_submit",
            "conversation_submit_steered",
            "conversation_steer_tracked",
          ].includes(r.type)
        )
          send({
            type: "conversation_receipt",
            agent_id: r.agent_id,
            requests: [],
            delivery: {
              request_id: r.request_id ?? "tracked-queued",
              message_id: r.queued_id ?? "same-submission",
              turn_id: "reserved",
              state: "queued",
              acknowledged: false,
              steer_outcome: "queued_for_next_turn",
            },
          });
        else if (r.agent_id !== "ag-chat")
          send({
            type: "error",
            code: "AGENT_NOT_FOUND",
            message: `agent ${r.agent_id} is not a chat`,
          });
        else if (state.legacy && v17.includes(r.type))
          send({
            type: "error",
            code: "PARSE_ERROR",
            message: `unknown variant \`${r.type}\``,
          });
        else send({ type: "ok" });
      }
    });
  });
  await new Promise((resolve) =>
    server.listen(daemonEndpoint(socketPath), resolve),
  );
  t.after(async () => {
    for (const socket of sockets) socket.destroy();
    await new Promise((resolve) => server.close(resolve));
  });
  return { requests, state };
}

/** A local daemon plus a registered remote machine ("studio"). */
async function fixture(t) {
  const home = await privateTemp("pc-");
  t.after(() => rm(home, { recursive: true, force: true }));
  await mkdir(path.join(home, "machines", "studio"), { recursive: true });
  await writeFile(
    path.join(home, "machines.json"),
    JSON.stringify({ machines: [{ id: "studio", name: "Studio" }] }),
  );
  const local = await daemon(t, path.join(home, "daemon.sock"), "local");
  const studio = await daemon(
    t,
    path.join(home, "machines", "studio", "daemon.sock"),
    "studio",
  );
  return { home, local, studio, daemons: createDaemons({ puHome: home }) };
}

function client(f, initial = "control") {
  let permission = initial;
  const records = [];
  const connection = terminalConnection({
    ws: { readyState: 1, bufferedAmount: 0, send() {} },
    identity: { deviceId: "phone" },
    permission: () => permission,
    send: (r) => records.push(r),
    daemons: f.daemons,
  });
  return {
    connection,
    records,
    request: connection.request,
    change(value) {
      permission = value;
      connection.changed();
    },
  };
}

const conversation = (r) =>
  r.type.startsWith("conversation_") ||
  r.type === "attach_file" ||
  r.type === "fs_list" ||
  r.type === "list_templates" ||
  r.type === "spawn";

const actOnly = new Set([
  "conversation_attach",
  "conversation_files",
  "conversation_templates",
  "conversation_sign_in",
]);
const allowedRead = new Set([
  "conversation_get",
  "conversation_poll",
  "conversation_attachment_read",
]);

/** A valid phone request for every op. */
function sample(op) {
  const base = { op, machine: "local", agent_id: "ag-chat" };
  switch (op) {
    case "conversation_attachment_read":
      return { ...base, item_id: "image", attachment_index: 0, offset: 0 };
    case "conversation_get":
      return { ...base, limit: 50 };
    case "conversation_poll":
      return { ...base, after_revision: 3, limit: 50 };
    case "conversation_attachment_read":
      return { ...base, item_id: "user-item", attachment_index: 0, offset: 0 };
    case "conversation_send":
      return {
        ...base,
        text: "Look at @src/main.rs",
        attachments: [
          {
            path: "/home/u/.pu/attachments/up-1/shot.png",
            name: "shot.png",
            mime: "image/png",
          },
        ],
        mentions: [{ path: "src/main.rs" }],
      };
    case "conversation_respond":
      return { ...base, request_id: "r1", decision: { option_id: "allow" } };
    case "conversation_set_model":
      return { ...base, model: "opus" };
    case "conversation_set_mode":
      return { ...base, mode: "plan" };
    case "conversation_set_effort":
      return { ...base, effort: "high" };
    case "conversation_set_setting":
      return { ...base, setting_id: "fast_mode", value: "true" };
    case "conversation_action":
      return { ...base, action: { type: "fork", at_item_id: "user-1" } };
    case "conversation_submit":
      return {
        ...base,
        text: "Follow up",
        request_id: "follow-1",
        follow_up_turn_id: "active",
        ui: true,
      };
    case "conversation_submit_steered":
      return {
        ...base,
        text: "Change direction",
        request_id: "steer-1",
        expected_turn_id: "active",
        ui: true,
      };
    case "conversation_steer_tracked":
      return { ...base, queued_id: "q1", expected_turn_id: "active" };
    case "conversation_steer":
    case "conversation_unqueue":
      return { ...base, queued_id: "q1" };
    case "conversation_attach":
      return {
        op,
        machine: "local",
        agentId: "ag-chat",
        uploadId: "up-1",
        name: "shot.png",
        offset: 0,
        data: Buffer.from("png").toString("base64"),
        done: true,
      };
    default:
      return base;
  }
}

test("grant access: View only reads, Terminals only and Full act, No access has nothing, unknown fails closed", () => {
  assert.equal(conversationAccess("control"), "act");
  assert.equal(conversationAccess("view"), "read");
  assert.equal(conversationAccess("off"), "off");
  assert.equal(conversationAccess("bogus"), "off");
  assert.equal(conversationAccess(undefined), "off");
  assert.deepEqual([...conversationOperations].sort(), [
    "conversation_action",
    "conversation_attach",
    "conversation_attachment_read",
    "conversation_compact",
    "conversation_files",
    "conversation_get",
    "conversation_interrupt",
    "conversation_poll",
    "conversation_respond",
    "conversation_retry",
    "conversation_review_sources",
    "conversation_send",
    "conversation_set_effort",
    "conversation_set_mode",
    "conversation_set_model",
    "conversation_set_setting",
    "conversation_sign_in",
    "conversation_steer",
    "conversation_steer_tracked",
    "conversation_submit",
    "conversation_submit_steered",
    "conversation_templates",
    "conversation_unqueue",
  ]);
  assert.deepEqual(conversationReadOperations, [
    "conversation_get",
    "conversation_poll",
    "conversation_attachment_read",
  ]);
  assert.ok(conversationPolling.activeMs < conversationPolling.idleMs);
});

test("ordinary follow-up relays the observed turn and strips managed sender attribution", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  const reply = await c.request({
    ...sample("conversation_submit"),
    sender_agent_id: "ag-spoof",
    ui: false,
  });
  assert.equal(reply.delivery.request_id, "follow-1");
  const forwarded = f.local.requests.find(
    ({ type }) => type === "conversation_submit",
  );
  assert.equal(forwarded.follow_up_turn_id, "active");
  assert.equal(forwarded.ui, true);
  assert.equal(forwarded.sender_agent_id, undefined);
});

test("chat bindings preserve an explicit empty ID and legacy omission", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  for (const op of [
    "conversation_send",
    "conversation_submit",
    "conversation_submit_steered",
  ]) {
    const shape = sample(op);
    await c.request({ ...shape, expected_session_id: "" });
    await c.request(shape);
    const forwarded = f.local.requests.filter(({ type }) => type === op);
    assert.equal(forwarded.length, 2);
    assert.equal(forwarded[0].expected_session_id, "");
    assert.equal(Object.hasOwn(forwarded[1], "expected_session_id"), false);
  }
});

test("steering relays the durable outcome and cannot supply a managed sender", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  const submission = await c.request({
    ...sample("conversation_submit_steered"),
    sender_agent_id: "ag-spoof",
  });
  assert.equal(submission.type, "conversation_receipt");
  assert.equal(submission.delivery.request_id, "steer-1");
  assert.equal(submission.delivery.steer_outcome, "queued_for_next_turn");
  const forwarded = f.local.requests.find(
    ({ type }) => type === "conversation_submit_steered",
  );
  assert.equal(forwarded.expected_turn_id, "active");
  assert.equal(forwarded.ui, true);
  assert.equal(forwarded.sender_agent_id, undefined);

  const queued = await c.request(sample("conversation_steer_tracked"));
  assert.equal(queued.delivery.message_id, "q1");
  assert.equal(queued.delivery.turn_id, "reserved");
});

test("relays each op by name and forces queue previews for conversation reads", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  for (const op of conversationOperations) {
    if (actOnly.has(op)) continue;
    const { op: _, machine, ...payload } = sample(op);
    f.local.requests.length = 0;
    const reply = await c.request({
      version: 1,
      id: op,
      clientId: "c",
      ...sample(op),
    });
    const queue_preview =
      op === "conversation_get" || op === "conversation_poll"
        ? { queue_preview: true }
        : {};
    assert.deepEqual(
      f.local.requests.filter(conversation),
      [{ ...payload, ...queue_preview, type: op }],
      op,
    );
    assert.ok(reply && typeof reply.type === "string", op);
  }
  assert.deepEqual(await c.request(sample("conversation_poll")), {
    type: "conversation_updates",
    agent_id: "ag-chat",
    revision: 4,
    events: [{ type: "text_delta", item_id: "i1", delta: "hi" }],
  });
  assert.deepEqual(await c.request(sample("conversation_send")), {
    type: "conversation_sent",
    agent_id: "ag-chat",
    turn_id: "t1",
  });
  assert.equal(f.studio.requests.length, 0);
});

test("a get or poll without a limit asks for the phone's bounded item count", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  await c.request({
    op: "conversation_get",
    machine: "local",
    agent_id: "ag-chat",
  });
  await c.request({
    op: "conversation_poll",
    machine: "local",
    agent_id: "ag-chat",
    after_revision: 0,
  });
  assert.deepEqual(
    f.local.requests.filter(conversation).map((r) => r.limit),
    [conversationPolling.itemLimit, conversationPolling.itemLimit],
  );
});

test("routes to the agent's machine like terminal relays and refuses unknown machines", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  const reply = await c.request({
    ...sample("conversation_get"),
    machine: "studio",
  });
  assert.equal(reply.snapshot.machine, "studio");
  await c.request({ ...sample("conversation_send"), machine: "studio" });
  assert.deepEqual(
    f.studio.requests.filter(conversation).map((r) => r.type),
    ["conversation_get", "conversation_send"],
  );
  assert.equal(f.local.requests.length, 0);
  await assert.rejects(
    c.request({ ...sample("conversation_get"), machine: "nowhere" }),
    /Unknown machine/,
  );
});

test("passes daemon refusals through unchanged, including ops a daemon before v17 does not know", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  f.local.state.legacy = true;
  for (const op of v17)
    await assert.rejects(c.request(sample(op)), (error) => {
      assert.equal(error.message, `unknown variant \`${op}\``);
      assert.equal(error.daemonCode, "PARSE_ERROR");
      return true;
    });
  await assert.rejects(
    c.request({ ...sample("conversation_interrupt"), agent_id: "ag-term" }),
    (error) => error.daemonCode === "AGENT_NOT_FOUND",
  );
  f.local.state.legacy = false;
  assert.deepEqual(await c.request(sample("conversation_steer")), {
    type: "ok",
  });
});

test("rejects malformed and oversized requests before they reach a daemon", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  await assert.rejects(
    c.request({ op: "conversation_get", machine: "local" }),
    /machine and agent_id/,
  );
  await assert.rejects(
    c.request({ op: "conversation_get", agent_id: "ag-chat" }),
    /machine and agent_id/,
  );
  await assert.rejects(
    c.request({ ...sample("conversation_get"), agent_id: "../x" }),
    /machine and agent_id/,
  );
  await assert.rejects(
    c.request({ ...sample("conversation_send"), text: "x".repeat(200 * 1024) }),
    /at most/,
  );
  // The phone cannot rename the op through the payload.
  await c.request({ ...sample("conversation_get"), type: "kill" });
  assert.deepEqual(
    f.local.requests.filter(conversation).map((r) => r.type),
    ["conversation_get"],
  );
});

test("uploads attachments to the agent's machine and sends their paths with the message", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  const chunk = (fields) => ({
    op: "conversation_attach",
    machine: "studio",
    agentId: "ag-chat",
    uploadId: "up-9",
    name: "shot.png",
    ...fields,
  });
  assert.deepEqual(
    await c.request(
      chunk({
        offset: 0,
        data: Buffer.from("abc").toString("base64"),
        done: false,
      }),
    ),
    { received: 3, path: null },
  );
  const last = await c.request(
    chunk({
      offset: 3,
      data: Buffer.from("def").toString("base64"),
      done: true,
    }),
  );
  assert.equal(last.path, "/home/u/.pu/attachments/up-9/shot.png");
  await c.request({
    op: "conversation_send",
    machine: "studio",
    agent_id: "ag-chat",
    text: "What is this?",
    attachments: [{ path: last.path, name: "shot.png", mime: "image/png" }],
  });
  assert.deepEqual(f.studio.requests.at(-1), {
    type: "conversation_send",
    agent_id: "ag-chat",
    text: "What is this?",
    attachments: [{ path: last.path, name: "shot.png", mime: "image/png" }],
  });
  await assert.rejects(
    c.request(
      chunk({ agentId: "missing", offset: 0, data: "eA==", done: true }),
    ),
    /Agent not found/,
  );
  await assert.rejects(
    c.request(chunk({ offset: 0, data: "eA", done: true })),
    /canonical base64/,
  );
  c.change("view");
  await assert.rejects(
    c.request(chunk({ offset: 0, data: "eA==", done: true })),
    /read-only/,
  );
});

test("every op under every grant in the unit relay: View reads only, Control acts, Off and unknown get nothing", async (t) => {
  const f = await fixture(t);
  for (const grant of ["control", "view", "off", "bogus"]) {
    const c = client(f, grant);
    for (const op of conversationOperations) {
      const before = f.local.requests.filter(conversation).length;
      const allowed =
        grant === "control" || (grant === "view" && allowedRead.has(op));
      if (allowed) await c.request(sample(op));
      else
        await assert.rejects(
          c.request(sample(op)),
          grant === "view" ? /read-only/ : /View or Control/,
          `${grant} ${op}`,
        );
      assert.equal(
        f.local.requests.filter(conversation).length,
        before + (allowed ? 1 : 0),
        `${grant} ${op}`,
      );
    }
    assert.equal(
      (await c.request({ op: "permissions" })).conversations,
      conversationAccess(grant),
    );
    c.connection.dispose();
  }
});

test("a downgrade cancels an in-flight act and withholds its result; later acts are refused", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  f.local.state.hold = true;
  const pending = c.request(sample("conversation_send"));
  await until(() => f.local.state.held.length === 1);
  c.change("view");
  await assert.rejects(pending, /permission/);
  await until(() => f.local.state.held[0].socket.destroyed);
  assert.equal(c.records.at(-1).conversations, "read");
  f.local.state.hold = false;
  await assert.rejects(
    c.request(sample("conversation_interrupt")),
    /read-only/,
  );
  assert.equal(
    (await c.request(sample("conversation_get"))).type,
    "conversation",
  );
  c.change("off");
  await assert.rejects(
    c.request(sample("conversation_get")),
    /View or Control/,
  );
});

test("the agent list marks chat agents so the phone opens them as conversations", async (t) => {
  const f = await fixture(t),
    c = client(f, "view");
  t.after(c.connection.dispose);
  const { machines } = await c.request({ op: "agents" });
  for (const machine of machines)
    assert.deepEqual(
      machine.agents.map((a) => [a.id, a.mode]),
      [
        ["ag-chat", "chat"],
        ["ag-term", "terminal"],
      ],
    );
});

test("end to end over the paired WebSocket: every op under Full, Terminals only, View only and No access", async (t) => {
  const f = await fixture(t);
  const trust = await openTrustStore({ directory: path.join(f.home, "trust") });
  t.after(() => trust.close());
  const controller = new EventEmitter();
  controller.request = async () => ({});
  const server = await serve(controller, {
    host: "127.0.0.1",
    port: 0,
    trust,
    tls: trust.tls,
    daemons: f.daemons,
  });
  t.after(server.shutdown);
  const url = `wss://127.0.0.1:${server.address().port}/v1`;
  const device = await trust.enroll({
    name: "Phone",
    enrollmentToken: JSON.parse(
      trust.createEnrollment({ endpoint: url }).payload,
    ).enrollmentToken,
  });
  const ws = new WebSocket(url, {
    rejectUnauthorized: false,
    headers: {
      Authorization: `Bearer ${device.credential}`,
      "X-PointGuard-Client-ID": device.clientId,
    },
  });
  t.after(() => ws.terminate());
  const messages = [];
  ws.on("message", (b) => messages.push(JSON.parse(b.toString())));
  await once(ws, "open");
  let next = 0;
  const request = async (fields) => {
    const id = String(++next);
    ws.send(
      JSON.stringify({ version: 1, id, clientId: device.clientId, ...fields }),
    );
    await until(() =>
      messages.some((r) => r.type === "receipt" && r.id === id),
    );
    return messages.find((r) => r.type === "receipt" && r.id === id);
  };
  const grants = [
    ["Full", "control", true, "act"],
    ["Terminals only", "control", false, "act"],
    ["View only", "view", false, "read"],
    ["No access", "off", false, "off"],
  ];
  for (const [name, terminals, management, access] of grants) {
    await trust.setTerminals(device.deviceId, terminals);
    await trust.setWorkspaceManagement(device.deviceId, management);
    assert.equal(
      (await request({ op: "permissions" })).data.conversations,
      access,
      name,
    );
    for (const op of conversationOperations) {
      const before = f.local.requests.filter(conversation).length;
      const receipt = await request(sample(op));
      const allowed =
        access === "act" || (access === "read" && allowedRead.has(op));
      assert.equal(receipt.ok, allowed, `${name} ${op}: ${receipt.error}`);
      assert.equal(
        f.local.requests.filter(conversation).length,
        before + (allowed ? 1 : 0),
        `${name} ${op} reached the daemon`,
      );
    }
  }
  // Daemon refusals reach the phone unchanged, code included.
  await trust.setTerminals(device.deviceId, "control");
  f.local.state.legacy = true;
  const refused = await request(sample("conversation_compact"));
  assert.equal(refused.ok, false);
  assert.equal(refused.error, "unknown variant `conversation_compact`");
  assert.equal(refused.code, "PARSE_ERROR");
  const read = await request(sample("conversation_get"));
  assert.deepEqual(read.data, {
    type: "conversation",
    snapshot: { agent_id: "ag-chat", revision: 3, machine: "local" },
  });
  assert.equal(
    conversationActOperations.length + conversationReadOperations.length,
    conversationOperations.length,
  );
  await trust.close();
});

const MiB = 1024 * 1024;
const item = (id, size) => ({
  id,
  status: "completed",
  body: { type: "assistant_message", text: "x".repeat(size) },
});
const size = (value) => Buffer.byteLength(JSON.stringify(value));

test("a snapshot too large for the phone drops its oldest items, counted as omitted, and cuts a lone huge item", () => {
  const reply = {
    type: "conversation",
    snapshot: {
      agent_id: "ag-chat",
      revision: 9,
      omitted_items: 5,
      items: [item("a", 100), item("b", 100), item("c", 100), item("d", 100)],
    },
  };
  assert.equal(fitConversation(reply), reply, "a reply that fits is unchanged");
  const fitted = fitConversation(reply, size(reply) - 150);
  assert.ok(fitted.snapshot.items.length < 4, "oldest items dropped");
  assert.ok(fitted.snapshot.items.at(-1).id === "d", "newest item kept");
  assert.equal(
    fitted.snapshot.omitted_items,
    5 + 4 - fitted.snapshot.items.length,
  );
  assert.ok(size(fitted) <= size(reply) - 150);
  const lone = fitConversation(
    {
      type: "conversation",
      snapshot: { agent_id: "a", items: [item("z", 200000)] },
    },
    100000,
  );
  assert.ok(size(lone) <= 100000);
  assert.equal(lone.snapshot.items[0].id, "z");
  assert.ok(lone.snapshot.items[0].body.text.endsWith("…"));
  assert.throws(
    () =>
      fitConversation(
        { type: "conversation", snapshot: { blob: "x".repeat(500) } },
        100,
      ),
    /message size/,
  );
});

test("an empty transcript with 64 large queued messages fits and keeps its action IDs", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  f.local.state.items = [];
  f.local.state.queued = Array.from({ length: 64 }, (_, i) => ({
    id: `q${i}`,
    text: "🙂".repeat(16 * 1024),
    state: i === 0 ? "handed_over" : "held",
    sender: { source: "managed_agent", name: "Builder" },
  }));
  f.local.state.events = f.local.state.queued.map((message) => ({
    type: "queued",
    message,
  }));
  for (const op of ["conversation_get", "conversation_poll"]) {
    const reply = await c.request(sample(op));
    assert.equal(reply.type, "conversation");
    assert.ok(size(reply) < 256 * 1024);
    assert.deepEqual(reply.snapshot.items, []);
    assert.equal(reply.snapshot.queued_total, 64);
    assert.deepEqual(
      reply.snapshot.queued.map(({ id }) => id),
      f.local.state.queued.map(({ id }) => id),
    );
    const first = reply.snapshot.queued[0];
    assert.match(first.text, /^🙂+…$/u);
    assert.equal(first.state, "handed_over");
    assert.equal(first.sender.name, "Builder");
  }
  assert.equal(Buffer.byteLength(f.local.state.queued[0].text), 64 * 1024);
  assert.ok(
    f.local.requests
      .filter(conversation)
      .every((r) => r.queue_preview === true),
  );
});

test("a bounded queue retains the exact total when rows are outside the preview", () => {
  const queued = Array.from({ length: 65 }, (_, i) => ({
    id: `q${i}`,
    text: "later",
    state: "held",
  }));
  const reply = {
    type: "conversation",
    snapshot: { items: [], queued, queued_total: 100 },
  };
  const preview = fitConversation(reply);
  assert.equal(preview.snapshot.queued_total, 100);
  assert.deepEqual(preview.snapshot.queued, queued.slice(0, 64));
});

test("relays conversations larger than the old 2 MiB daemon frame, trimmed to the phone's message size", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  f.local.state.items = ["a", "b", "c", "d"].map((id) => item(id, 1.5 * MiB));
  const reply = await c.request(sample("conversation_get"));
  assert.ok(size(reply) <= conversationReplyBytes);
  assert.deepEqual(
    reply.snapshot.items.map((i) => i.id),
    ["d"],
  );
  assert.equal(reply.snapshot.omitted_items, 3);
});

test("changes too large to send whole come back as a fresh snapshot the phone replaces its copy with", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  f.local.state.items = [item("a", 10), item("b", 10)];
  f.local.state.events = Array.from({ length: 4 }, (_, i) => ({
    type: "text_delta",
    item_id: "b",
    delta: String(i).repeat(MiB),
  }));
  const reply = await c.request(sample("conversation_poll"));
  assert.equal(reply.type, "conversation");
  assert.deepEqual(
    reply.snapshot.items.map((i) => i.id),
    ["a", "b"],
  );
  assert.deepEqual(
    f.local.requests.filter(conversation).map((r) => r.type),
    ["conversation_poll", "conversation_get"],
  );
  // Changes that fit pass through as they are.
  f.local.state.events = [{ type: "text_delta", item_id: "b", delta: "ok" }];
  assert.equal(
    (await c.request(sample("conversation_poll"))).type,
    "conversation_updates",
  );
});

test("a daemon frame beyond the bridge's read bound asks again for fewer items", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  f.local.state.items = Array.from({ length: 9 }, (_, i) =>
    item(`i${i}`, 2 * MiB),
  );
  const reply = await c.request({ ...sample("conversation_get"), limit: 9 });
  assert.ok(size(reply) <= conversationReplyBytes);
  assert.equal(reply.snapshot.items.at(-1).id, "i8");
  assert.equal(reply.snapshot.omitted_items, 8);
  assert.deepEqual(
    f.local.requests.filter(conversation).map((r) => r.limit),
    [9, 2],
  );
});

test("lists the chat agent's files for the @ menu under Control, from its working folder on its machine", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  const reply = await c.request({
    op: "conversation_files",
    machine: "studio",
    agent_id: "ag-chat",
  });
  assert.deepEqual(reply, {
    type: "conversation_files",
    root: "/work/app",
    files: ["src/main.rs", "src/lib.rs", "README.md"],
    truncated: false,
  });
  const listed = f.studio.requests.find((r) => r.type === "fs_list");
  assert.equal(listed.path, "/work/app");
  assert.equal(listed.recursive, true);
  assert.equal(listed.directories_only, undefined);
  assert.equal(f.local.requests.filter((r) => r.type === "fs_list").length, 0);
});

test("the file index is bounded, reports truncation and refuses agents it cannot place", async (t) => {
  const f = await fixture(t),
    c = client(f, "control");
  t.after(c.connection.dispose);
  f.local.state.files = Array.from(
    { length: conversationFileLimit + 50 },
    (_, i) => [`f${i}.txt`, false, false],
  );
  const reply = await c.request({
    op: "conversation_files",
    machine: "local",
    agent_id: "ag-chat",
  });
  assert.equal(reply.files.length, conversationFileLimit);
  assert.equal(reply.truncated, true);
  await assert.rejects(
    c.request({
      op: "conversation_files",
      machine: "local",
      agent_id: "ag-term",
    }),
    /not a chat agent/,
  );
  await assert.rejects(
    c.request({
      op: "conversation_files",
      machine: "local",
      agent_id: "ag-missing",
    }),
    /Agent not found/,
  );
  c.change("off");
  await assert.rejects(
    c.request({
      op: "conversation_files",
      machine: "local",
      agent_id: "ag-chat",
    }),
    /View or Control/,
  );
});

test("the file index makes mentions relative to the daemon's canonical Windows folder", async (t) => {
  const f = await fixture(t);
  const c = client(f);
  t.after(c.connection.dispose);
  f.studio.state.cwd = "C:/work/app-link";
  f.studio.state.listedRoot = "C:\\work\\app";
  f.studio.state.listedSeparator = "\\";
  f.studio.state.files = [["src\\main.rs", false, false]];

  const reply = await c.request({
    ...sample("conversation_files"),
    machine: "studio",
  });
  assert.deepEqual(reply.files, ["src/main.rs"]);
});

test("the bridge expects the daemon protocol version shipped in this source tree", async () => {
  const source = await readFile(
    new URL("../../../crates/pu-core/src/protocol/mod.rs", import.meta.url),
    "utf8",
  );
  assert.equal(
    conversationProtocolVersion,
    Number(source.match(/PROTOCOL_VERSION: u32 = (\d+);/)?.[1]),
  );
});

for (const version of [17, 21]) {
  test(`continues to read chat from a protocol ${version} daemon`, async (t) => {
    const f = await fixture(t),
      c = client(f);
    t.after(c.connection.dispose);
    f.studio.state.version = version;
    await c.request({ ...sample("conversation_get"), machine: "studio" });
    assert.ok(
      f.studio.requests.some((request) => request.type === "conversation_get"),
    );
  });
}

test("refuses chat controls on a daemon from before them but still relays the rest", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  // Chat controls arrived in protocol 20.
  f.studio.state.version = 19;
  const controls = [
    "conversation_set_effort",
    "conversation_set_setting",
    "conversation_action",
    "conversation_review_sources",
  ];
  for (const op of controls) {
    await assert.rejects(
      c.request({ ...sample(op), machine: "studio" }),
      (error) =>
        /protocol incompatible/i.test(error.message) &&
        error.message.includes(`expected ${conversationProtocolVersion}`),
    );
  }
  await c.request({ ...sample("conversation_get"), machine: "studio" });
  assert.deepEqual(
    f.studio.requests.map((r) => r.type),
    [...controls.map(() => "health"), "health", "conversation_get"],
  );
});

test("refuses incompatible daemons before dispatching a conversation read or action", async (t) => {
  const f = await fixture(t),
    c = client(f);
  t.after(c.connection.dispose);
  for (const version of [16, conversationProtocolVersion + 1]) {
    f.studio.state.version = version;
    for (const op of ["conversation_get", "conversation_send"]) {
      await assert.rejects(
        c.request({ ...sample(op), machine: "studio" }),
        /protocol.*(update|incompatible)/i,
      );
    }
  }
  assert.deepEqual(
    f.studio.requests.map((r) => r.type),
    ["health", "health", "health", "health"],
  );
});

test("View only cannot browse composer files even if it can read the transcript", async (t) => {
  const f = await fixture(t),
    c = client(f, "view");
  t.after(c.connection.dispose);
  await c.request(sample("conversation_get"));
  await assert.rejects(c.request(sample("conversation_files")), /Control/);
  assert.ok(!f.local.requests.some((r) => r.type === "fs_list"));
});

test("gets passive sign-in health and opens only the selected built-in login in a terminal", async (t) => {
  const f = await fixture(t),
    c = client(f, "view");
  t.after(c.connection.dispose);
  const frame = await c.request({
    ...sample("conversation_get"),
    include_health: true,
  });
  assert.equal(frame.signed_in, false);
  await assert.rejects(c.request(sample("conversation_sign_in")), /Control/);
  c.change("control");
  const result = await c.request({
    ...sample("conversation_sign_in"),
    command: "ignored",
    project_root: "/ignored",
  });
  assert.equal(result.agent_id, "ag-login");
  const spawn = f.local.requests.find((r) => r.type === "spawn");
  assert.equal(spawn.command, "claude auth login");
  assert.equal(spawn.mode, "terminal");
  assert.equal(spawn.project_root, "/work/project");
});

test("looks up only the chat project's saved prompts under a Control grant", async (t) => {
  const f = await fixture(t),
    c = client(f, "view");
  t.after(c.connection.dispose);
  await assert.rejects(c.request(sample("conversation_templates")), /Control/);
  c.change("control");
  const result = await c.request({
    ...sample("conversation_templates"),
    project_root: "/ignored",
  });
  assert.deepEqual(result.prompts, [
    {
      name: "review",
      description: "Review changes",
      body: "Review this diff",
      file: "review.md",
    },
  ]);
  assert.ok(
    f.local.requests
      .filter((r) => ["list_templates", "get_template"].includes(r.type))
      .every((r) => r.project_root === "/work/project"),
  );
});

test("retries an oversized history page with the same before-item cursor", async (t) => {
  const f = await fixture(t),
    c = client(f, "view");
  t.after(c.connection.dispose);
  f.local.state.items = Array.from({ length: 10 }, (_, i) =>
    item(`i${i}`, 2 * MiB),
  );
  const reply = await c.request({
    ...sample("conversation_get"),
    limit: 9,
    before_item_id: "i9",
  });
  assert.equal(reply.snapshot.items.at(-1).id, "i8");
  assert.deepEqual(
    f.local.requests
      .filter((r) => r.type === "conversation_get")
      .map((r) => r.before_item_id),
    ["i9", "i9"],
  );
});

test("View only reads an authorized transcript attachment through the daemon", async (t) => {
  const f = await fixture(t),
    c = client(f, "view");
  t.after(c.connection.dispose);
  const read = sample("conversation_attachment_read");
  const reply = await c.request({ ...read, path: "/ignored" });
  assert.equal(reply.data_base64, "iVBORw0KGgo=");
  assert.equal(reply.done, true);
  assert.deepEqual(
    f.local.requests.filter((r) => r.type === read.op),
    [
      {
        type: read.op,
        agent_id: "ag-chat",
        item_id: "image",
        attachment_index: 0,
        offset: 0,
      },
    ],
  );
  await assert.rejects(c.request({ ...read, item_id: "other" }), /attachment/i);
  await assert.rejects(
    c.request({ ...read, attachment_index: -1 }),
    /attachment/i,
  );
  c.change("off");
  await assert.rejects(c.request(read), /View or Control/);
});
