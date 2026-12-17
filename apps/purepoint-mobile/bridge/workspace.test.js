import test from "node:test";
import assert from "node:assert/strict";
import net from "node:net";
import { StringDecoder } from "node:string_decoder";
import { EventEmitter, once } from "node:events";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createDaemons } from "./daemon.js";
import { workspaceConnection, projectMetadata } from "./workspace.js";
import { terminalConnection } from "./terminals.js";
import {
  CONTROL,
  MEMBER,
  VIEW,
  bridge,
  deviceSocket,
  tempDir,
} from "./device-fixture.test-helper.js";
import { daemonEndpoint } from "./pipe-name.js";
import { privateTemp } from "./private-temp.test-helper.js";

async function fixture(t, { branchDeleted = true, worktreeRemovalError } = {}) {
  const home = await privateTemp("mw-");
  const events = new EventEmitter();
  const sockets = new Set(),
    requests = [],
    agents = [];
  let held = null,
    hold = false,
    partial = false,
    inventoryOverride = (request, reply) => reply,
    legacy = false,
    drop = false,
    holdMetadata = false,
    protocolVersion = 10,
    catalogKeys = ["custom"],
    presetType = "custom";
  let createWorktreeReply = null;
  let migrationReply = null;
  let homeGrant = null;
  let reportedHome = "/private/state/home";
  const homeAgents = [];
  let layoutDocument = null,
    layoutRevision = 5;
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    socket.on("error", () => {});
    let pending = "";
    const decoder = new StringDecoder("utf8");
    const send = (value) => {
      const write = () => socket.write(JSON.stringify(value) + "\n");
      if (
        hold &&
        ["rename_result", "kill_result", "create_worktree_result"].includes(
          value.type,
        )
      )
        held = write;
      else write();
    };
    socket.on("data", (bytes) => {
      pending += decoder.write(bytes);
      let index;
      while ((index = pending.indexOf("\n")) >= 0) {
        const r = JSON.parse(pending.slice(0, index));
        pending = pending.slice(index + 1);
        requests.push(r);
        events.emit(r.type, r);
        if (r.type === "health")
          send({ type: "health_report", protocol_version: protocolVersion });
        else if (r.type === "open_machine_home")
          send({
            type: "machine_home",
            scope: reportedHome,
            cwd: "/home/account",
            available: true,
          });
        else if (r.type === "spawn_machine_home") {
          homeAgents.push({
            id: "ag-home-first",
            name: "Home Terminal",
            project_root: r.scope,
            agent_type: "terminal",
            state: "running",
            worktree_id: null,
          });
          send({
            type: "spawn_result",
            agent_id: "ag-home-first",
            worktree_id: null,
          });
        } else if (r.type === "inventory") {
          if (r.project_root === reportedHome) {
            send({
              type: "inventory",
              project_root: r.project_root,
              complete: true,
              agents: homeAgents,
            });
            continue;
          }
          if (holdMetadata) continue;
          if (partial && r.kind === "worktrees")
            send({ type: "error", message: "old daemon" });
          else
            send(
              inventoryOverride(r, {
                type: "inventory",
                project_root: r.project_root ?? null,
                complete: true,
                projects: [
                  {
                    project_root: "/registered",
                    name: "Empty supported project",
                    available: true,
                    counts: { agents: agents.length },
                  },
                ],
                worktrees: [
                  {
                    project_root: "/registered",
                    id: "wt-one",
                    name: "One",
                    path: "/registered/.pu/worktrees/wt-one",
                    branch: "pu/one",
                    status: "active",
                    agent_ids: agents
                      .filter((a) => a.worktree_id)
                      .map((a) => a.id),
                  },
                ],
                agents,
              }),
            );
        } else if (r.type === "get_config")
          send({
            type: "config_report",
            agents: catalogKeys.map((id) => ({
              name: "My Agent",
              ...(legacy ? {} : { id, available: true }),
              command: "secret-command",
              launch_args: ["secret-arg"],
            })),
            ...(legacy ? {} : { terminal_available: true }),
          });
        else if (r.type === "list_agent_defs")
          send({
            type: "agent_def_list",
            agent_defs: [
              {
                name: "review",
                agent_type: presetType,
                inline_prompt: "Review carefully\n\tRésumé",
              },
              {
                name: "unsafe",
                agent_type: presetType,
                command: "do-not-expose",
              },
            ],
          });
        else if (r.type === "fs_stat") {
          assert.equal(r.path, "/registered/.pu/workspaces.json");
          send({
            type: "fs_stat_result",
            exists: layoutDocument !== null,
            ...(legacy ? {} : { supports_exclusive_create: true }),
          });
        } else if (r.type === "fs_read") {
          assert.equal(r.path, "/registered/.pu/workspaces.json");
          send(
            layoutDocument
              ? {
                  type: "fs_read_result",
                  modified_ms: layoutRevision,
                  truncated: false,
                  data_base64: Buffer.from(
                    JSON.stringify(layoutDocument),
                  ).toString("base64"),
                }
              : { type: "error", code: "not_found" },
          );
        } else if (r.type === "fs_write") {
          assert.equal(r.path, "/registered/.pu/workspaces.json");
          if (r.expected_modified_ms !== (layoutDocument ? layoutRevision : -1))
            send({ type: "error", code: "conflict" });
          else {
            layoutDocument = JSON.parse(
              Buffer.from(r.data_base64, "base64").toString("utf8"),
            );
            layoutRevision += 1;
            send({ type: "fs_write_result", modified_ms: layoutRevision });
          }
        } else if (r.type === "spawn") {
          const run = () => {
            const a = {
              id: `ag-${agents.length + 1}`,
              name: r.name ?? "Terminal",
              agent_type: r.agent,
              project_root: r.project_root,
              worktree_id: r.worktree ?? null,
              state: "running",
              started_at: "2026-10-16T00:00:00Z",
            };
            agents.push(a);
            if (drop) socket.destroy();
            else
              send({
                type: "spawn_result",
                agent_id: a.id,
                worktree_id: a.worktree_id,
              });
            events.emit("spawned", a);
          };
          if (hold) held = run;
          else run();
        } else if (r.type === "rename") {
          agents.find((a) => a.id === r.agent_id).name = r.name;
          send({ type: "rename_result", agent_id: r.agent_id });
        } else if (r.type === "kill")
          send({ type: "kill_result", killed: [r.target.agent] });
        else if (r.type === "nested_worktree")
          send(
            legacy
              ? {
                  type: "error",
                  code: "PARSE_ERROR",
                  message: "unknown variant nested_worktree",
                }
              : { type: "create_worktree_result", worktree_id: "wt-child" },
          );
        else if (r.type === "create_worktree")
          send(
            createWorktreeReply?.(r) ?? {
              type: "create_worktree_result",
              worktree_id: "wt-created",
            },
          );
        else if (r.type === "delete_worktree_local")
          send(
            legacy
              ? {
                  type: "error",
                  code: "PARSE_ERROR",
                  message: "unknown variant delete_worktree_local",
                }
              : {
                  type: "delete_worktree_result",
                  worktree_id: r.worktree_id,
                  directory_removed: true,
                  branch_deleted: branchDeleted,
                  error: worktreeRemovalError,
                  remote_deleted: false,
                },
          );
        else if (r.type === "remove_project")
          send({
            type: "project_removed",
            project_root: r.project_root,
            removed: true,
            suspended: [],
            killed: ["/fixture-agent"],
          });
        else if (r.type === "reorder_projects")
          send({ type: "project_order", project_roots: r.project_roots });
        else if (r.type === "migrate_worktrees")
          send(
            migrationReply?.(r) ?? {
              type: "worktree_migration",
              project_root: r.project_root,
              report: {
                applied: r.apply,
                alreadyMigrated: false,
                backup: `${r.project_root}/.pu/manifest.v1.json`,
                worktrees: [
                  {
                    worktreeId: "wt-old",
                    branch: "pu/old",
                    previousBase: "main",
                    parentWorktreeId: null,
                    disposition: "kept",
                  },
                ],
              },
              recovery_needed: r.apply,
            },
          );
      }
    });
  });
  await new Promise((resolve) =>
    // Windows: the pipe the bridge derives from the socket path.
    server.listen(daemonEndpoint(path.join(home, "daemon.sock")), resolve),
  );
  t.after(async () => {
    for (const s of sockets) s.destroy();
    await new Promise((resolve) => server.close(resolve));
    await rm(home, { recursive: true, force: true });
  });
  const daemons = createDaemons({ puHome: home });
  let terminals = "control",
    management = true;
  const ledger = new Map();
  const connect = (deviceId = "phone") =>
    workspaceConnection({
      identity: { deviceId },
      permission: () => terminals,
      management: () => management,
      homeGrant: (id) => (id === "local" ? homeGrant : null),
      ledger,
      daemons,
    });
  return {
    home,
    events,
    daemons,
    requests,
    agents,
    ledger,
    connect,
    grantHome(scope) {
      homeGrant = scope;
    },
    reportHome(scope) {
      reportedHome = scope;
    },
    updateLayout(document) {
      layoutDocument = document;
      layoutRevision++;
    },
    catalog(keys, type = "custom") {
      catalogKeys = keys;
      presetType = type;
    },
    holdMetadata(v) {
      holdMetadata = v;
    },
    protocolVersion(v) {
      protocolVersion = v;
    },
    inventory(override) {
      inventoryOverride = override;
    },
    partial(v) {
      partial = v;
    },
    legacy(v) {
      legacy = v;
    },
    createWorktreeReply(reply) {
      createWorktreeReply = reply;
    },
    migrationReply(reply) {
      migrationReply = reply;
    },
    hold(v) {
      hold = v;
    },
    drop(v) {
      drop = v;
    },
    release() {
      held?.();
    },
    grant(t, m) {
      terminals = t;
      management = m;
    },
  };
}
const form = (extra = {}) => ({
  op: "workspace.terminal",
  operationId: "request-0001",
  machine: "local",
  projectId: "/registered",
  target: "root",
  ...extra,
});

test("a phone scopes child creation and receives the saved worktree parent", async (t) => {
  const fixtureState = await fixture(t);
  const client = fixtureState.connect();
  t.after(client.dispose);
  fixtureState.inventory((request, reply) =>
    request.kind === "worktrees"
      ? {
          ...reply,
          worktrees: [
            ...reply.worktrees,
            {
              ...reply.worktrees[0],
              id: "wt-child",
              parent_worktree_id: "wt-one",
              base_branch: "pu/one",
              branch: "pu/child",
            },
          ],
        }
      : reply,
  );
  const request = {
    op: "workspace.createWorktree",
    operationId: "nested-0001",
    machine: "local",
    projectId: "/registered",
    name: "child",
    parentWorktreeId: "wt-one",
  };
  const result = await client.request(request);
  assert.equal(result.state, "succeeded");
  assert.deepEqual(fixtureState.requests.at(-1), {
    type: "nested_worktree",
    project_root: "/registered",
    parent_worktree_id: "wt-one",
    request: {
      type: "create_worktree",
      project_root: "/registered",
      name: "child",
    },
  });
  const machine = (await fixtureState.daemons.machines())[0];
  const child = (await projectMetadata(machine)).worktrees.find(
    (worktree) => worktree.id === "wt-child",
  );
  assert.equal(child.parentWorktreeId, "wt-one");
  assert.equal(child.baseBranch, "pu/one");

  const rejected = await client.request({
    ...request,
    operationId: "nested-0002",
    parentWorktreeId: "wt-foreign",
  });
  assert.equal(rejected.state, "failed");
  assert.equal(
    fixtureState.requests.filter((r) => r.type === "nested_worktree").length,
    1,
  );

  fixtureState.legacy(true);
  const unsupported = await client.request({
    ...request,
    operationId: "nested-0003",
  });
  assert.equal(unsupported.state, "failed");
  assert.match(
    unsupported.message,
    /Update the machine's daemon to create child worktrees/,
  );
  assert.equal(
    fixtureState.requests.some((r) => r.type === "create_worktree"),
    false,
  );
});

test("a new worktree fetches its base first (C6) and a failed fetch offers the local tip without retrying", async (t) => {
  const f = await fixture(t);
  const client = f.connect();
  t.after(client.dispose);
  const request = {
    op: "workspace.createWorktree",
    operationId: "fetch-0001",
    machine: "local",
    projectId: "/registered",
    name: "feature",
    fetchBase: true,
  };
  const creates = () => f.requests.filter((r) => r.type === "create_worktree");

  // A daemon below 24 cannot fetch: refused, never sent without the fetch.
  const old = await client.request(request);
  assert.equal(old.state, "failed");
  assert.match(old.message, /Update the machine's daemon to fetch the base/);
  assert.equal(creates().length, 0);

  f.protocolVersion(24);
  const fetched = await client.request({
    ...request,
    operationId: "fetch-0002",
  });
  assert.equal(fetched.state, "succeeded");
  assert.deepEqual(creates().at(-1), {
    type: "create_worktree",
    project_root: "/registered",
    name: "feature",
    fetch_base: true,
  });

  const tip = "0123456789abcdef0123456789abcdef01234567";
  f.createWorktreeReply((r) =>
    r.allow_local_base
      ? null
      : {
          type: "worktree_fetch_failed",
          project_root: "/registered",
          base: "main",
          reason: "Could not resolve host\ngithub.com",
          local_tip: tip,
        },
  );
  const failed = await client.request({
    ...request,
    operationId: "fetch-0003",
  });
  assert.equal(failed.state, "failed");
  assert.match(failed.message, /^workspace_fetch_failed: Could not fetch main/);
  assert.deepEqual(failed.detail.fetchFailed, {
    base: "main",
    reason: "Could not resolve host github.com",
    localTip: tip,
  });
  assert.equal(
    creates().length,
    2,
    "the bridge never retries with the local tip by itself",
  );

  // The explicit "Use local main at 0123456" choice: the local tip, and no fetch (C6 Rev 2.1).
  const local = await client.request({
    ...request,
    operationId: "fetch-0004",
    fetchBase: false,
    allowLocalBase: true,
  });
  assert.equal(local.state, "succeeded");
  assert.equal(creates().at(-1).allow_local_base, true);
  assert.equal(creates().at(-1).fetch_base, false);
  const both = await client.request({
    ...request,
    operationId: "fetch-0008",
    allowLocalBase: true,
  });
  assert.equal(both.state, "failed");

  // Without a fetch the request is today's, and the flags are refused where they mean nothing.
  f.createWorktreeReply(null);
  const plain = await client.request({
    ...request,
    operationId: "fetch-0005",
    fetchBase: undefined,
  });
  assert.equal(plain.state, "succeeded");
  assert.equal("fetch_base" in creates().at(-1), false);
  const wrongType = await client.request({
    ...request,
    operationId: "fetch-0007",
    fetchBase: "yes",
  });
  assert.equal(wrongType.state, "failed");
  assert.equal(creates().length, 4);

  // Nested worktrees never fetch: the flags are refused, and nothing is sent.
  const nested = await client.request({
    ...request,
    operationId: "fetch-0009",
    parentWorktreeId: "wt-one",
  });
  assert.equal(nested.state, "failed");
  assert.match(nested.message, /never fetches/);
  assert.equal(
    f.requests.some((r) => r.type === "nested_worktree"),
    false,
  );
});

test("a fetch failure answering a request that did not fetch is an unexpected receipt", async (t) => {
  const f = await fixture(t);
  const client = f.connect();
  t.after(client.dispose);
  f.protocolVersion(24);
  f.createWorktreeReply(() => ({
    type: "worktree_fetch_failed",
    project_root: "/registered",
    base: "main",
    reason: "x",
    local_tip: null,
  }));
  const result = await client.request({
    op: "workspace.createWorktree",
    operationId: "fetch-0201",
    machine: "local",
    projectId: "/registered",
    name: "feature",
    fetchBase: false,
    allowLocalBase: true,
  });
  assert.equal(result.state, "uncertain");
});

test("a malformed fetch failure is an unexpected receipt, not a retryable failure", async (t) => {
  const f = await fixture(t);
  const client = f.connect();
  t.after(client.dispose);
  f.protocolVersion(24);
  f.createWorktreeReply(() => ({
    type: "worktree_fetch_failed",
    project_root: "/elsewhere",
    base: "main",
    reason: "x",
    local_tip: null,
  }));
  const result = await client.request({
    op: "workspace.createWorktree",
    operationId: "fetch-0101",
    machine: "local",
    projectId: "/registered",
    name: "feature",
    fetchBase: true,
  });
  assert.equal(result.state, "uncertain");
});

const layoutForm = form({
  workspaceId: "ws-ag-1",
  anchorAgentId: "ag-1",
  leafId: 0,
  placementAction: "tab",
});
const readLayout = (connection, agentId) =>
  connection.request({
    op: "workspace.layout",
    machine: "local",
    projectId: "/registered",
    agentId,
  });
const layoutAgent = (id, agentId) => ({ id, kind: "agent", agentId });
const layoutPane = (leafId, ...tabs) => ({
  type: "leaf",
  leafId,
  activeTabId: tabs.at(-1).id,
  tabs,
});
const layoutWorkspace = (tree) => ({
  id: "ws-ag-1",
  focusedLeafId: 0,
  nextLeafId: 2,
  nextSurfaceId: 2,
  tree,
});
const layoutDocument = (tree) => ({
  version: 4,
  workspaces: [layoutWorkspace(tree)],
});

test("View opens a browser-only workspace by its saved ID", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0002" }));
  const page = {
    id: 3,
    kind: "browser",
    browserTab: "T-9",
    url: "http://localhost:5173/",
  };
  f.updateLayout({
    version: 4,
    workspaces: [{ ...layoutWorkspace(layoutPane(0, page)), id: "ws-browser" }],
  });
  f.grant("view", false);
  const value = await phone.request({
    op: "workspace.layout",
    machine: "local",
    projectId: "/registered",
    workspaceId: "ws-browser",
  });
  assert.equal(value.id, "ws-browser");
  assert.deepEqual(value.panes[0].tabs, [page]);
  await assert.rejects(
    phone.request({
      op: "workspace.layout",
      machine: "local",
      projectId: "/registered",
      workspaceId: "ws-gone",
    }),
    /workspace_target/,
  );
  await assert.rejects(
    phone.request({
      op: "workspace.layout",
      machine: "local",
      projectId: "/elsewhere",
      workspaceId: "ws-browser",
    }),
    /workspace_target|workspace_invalid/,
  );
});

test("View projects saved tabs through scoped read-only inventory", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0001" }));
  const file = { id: 8, kind: "file", path: "docs/notes.md" };
  f.updateLayout(layoutDocument(layoutPane(0, layoutAgent(0, "ag-1"), file)));
  f.grant("view", false);
  const from = f.requests.length;
  const value = await readLayout(phone, "ag-1");
  assert.equal(value.id, "ws-ag-1");
  assert.equal(value.panes[0].activeTabId, file.id);
  assert.deepEqual(value.panes[0].tabs[1], file);
  const reads = f.requests.slice(from);
  assert.deepEqual(reads.map(({ type }) => type).sort(), [
    "fs_read",
    "inventory",
    "inventory",
    "inventory",
    "inventory",
  ]);
  assert.ok(
    reads.some(
      ({ kind, project_root }) =>
        kind === "agents" && project_root === "/registered",
    ),
  );
});

test("selection requires workspace management and reopens the real pane and surface", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0001" }));
  const tree = {
    type: "split",
    axis: "horizontal",
    ratio: 0.38,
    first: layoutPane(0, layoutAgent(0, "ag-1")),
    second: layoutPane(1, { id: 1, kind: "file", path: "docs/notes.md" }),
  };
  const saved = layoutDocument(tree);
  const workspaceId = "ws-point-guard:/registered";
  saved.workspaces[0].id = workspaceId;
  f.updateLayout(saved);
  const selection = {
    op: "workspace.selectTab",
    machine: "local",
    projectId: "/registered",
    workspaceId,
    anchorAgentId: "ag-1",
    leafId: 1,
    surfaceId: 1,
  };
  f.grant("view", false);
  const count = f.requests.length;
  await assert.rejects(phone.request(selection), /permission/);
  assert.equal(f.requests.length, count);
  f.grant("control", false);
  await assert.rejects(phone.request(selection), /permission/);
  assert.equal(f.requests.length, count);
  f.grant("control", true);
  assert.deepEqual(await phone.request(selection), { selected: true });
  await assert.rejects(
    phone.request({ ...selection, surfaceId: 0 }),
    /tab changed/,
  );
  const restored = await readLayout(f.connect(), "ag-1");
  assert.equal(restored.focusedLeafId, 1);
  assert.equal(restored.panes[1].activeTabId, 1);
  assert.deepEqual(restored.panes[1].tabs, [
    { id: 1, kind: "file", path: "docs/notes.md" },
  ]);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 1);
});

test("retries only placement after a desktop saves over its first layout observation", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  const anchor = layoutAgent(0, "ag-1");
  await phone.request(form({ operationId: "seed-0001" }));
  await phone.request(form({ operationId: "seed-0002" }));
  f.updateLayout(layoutDocument(layoutPane(0, anchor)));
  f.events.once("fs_write", () => {
    f.updateLayout(
      layoutDocument(
        layoutPane(0, anchor, { id: 1, kind: "file", path: "notes.md" }),
      ),
    );
  });
  const receipt = await phone.request(layoutForm);
  assert.equal(
    receipt.state,
    "succeeded",
    JSON.stringify({ receipt, requests: f.requests.map(({ type }) => type) }),
  );
  assert.equal(receipt.message, undefined);
  assert.equal(receipt.detail.agentId, "ag-3");
  assert.equal(f.requests.filter(({ type }) => type === "spawn").length, 3);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 2);
  const reopened = f.connect();
  assert.deepEqual((await readLayout(reopened, "ag-3")).panes[0].tabs, [
    anchor,
    { id: 1, kind: "file", path: "notes.md" },
    layoutAgent(2, "ag-3"),
  ]);
  assert.deepEqual((await readLayout(reopened, "ag-2")).panes[0].tabs, [
    layoutAgent(0, "ag-2"),
  ]);
});

test("rejects an oversized placement before dispatching a spawn", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0001" }));
  const saved = layoutDocument(layoutPane(0, layoutAgent(0, "ag-1")));
  saved.padding = "x".repeat(
    180 * 1024 -
      Buffer.byteLength(
        JSON.stringify({
          ...saved,
          padding: "",
        }),
      ),
  );
  f.updateLayout(saved);
  const receipt = await phone.request(layoutForm);
  assert.equal(receipt.state, "failed");
  assert.match(receipt.message, /too large/);
  assert.equal(f.requests.filter(({ type }) => type === "spawn").length, 1);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 0);

  f.updateLayout(layoutDocument(layoutPane(0, layoutAgent(0, "ag-1"))));
  f.events.once("spawned", () => f.updateLayout(saved));
  const confirmed = await phone.request({
    ...layoutForm,
    operationId: "grow-0001",
  });
  assert.equal(confirmed.state, "succeeded");
  assert.equal(confirmed.detail.agentId, "ag-2");
  assert.match(confirmed.message, /too large/);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 0);
});

test("keeps the confirmed agent and does not recreate a pane closed during the spawn", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  const anchor = layoutAgent(0, "ag-1");
  await phone.request(form({ operationId: "seed-0001" }));
  f.updateLayout(
    layoutDocument({
      type: "split",
      axis: "vertical",
      ratio: 0.5,
      first: layoutPane(0, anchor),
      second: layoutPane(1, { id: 1, kind: "empty" }),
    }),
  );
  f.events.once("spawned", () =>
    f.updateLayout(layoutDocument(layoutPane(0, anchor))),
  );
  const receipt = await phone.request({
    ...layoutForm,
    leafId: 1,
    placementAction: "splitBelow",
  });
  assert.equal(
    receipt.state,
    "succeeded",
    JSON.stringify({ receipt, requests: f.requests.map(({ type }) => type) }),
  );
  assert.equal(receipt.detail.agentId, "ag-2");
  assert.match(receipt.message, /target pane changed/);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 0);
  assert.deepEqual((await readLayout(phone, "ag-1")).panes[0].tabs, [anchor]);
});

test("does not recreate the saved workspace that was closed during spawn", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0001" }));
  f.updateLayout(layoutDocument(layoutPane(0, layoutAgent(0, "ag-1"))));
  f.events.once("spawned", () =>
    f.updateLayout({ version: 4, workspaces: [] }),
  );
  const receipt = await phone.request(layoutForm);
  assert.equal(receipt.state, "succeeded");
  assert.equal(receipt.detail.agentId, "ag-2");
  assert.match(receipt.message, /target workspace changed/);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 0);
});

test("grant loss at the confirmed spawn boundary preserves the result for its device", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0001" }));
  f.events.once("spawned", () => f.grant("view", false));
  const withdrawn = await phone.request(layoutForm);
  assert.equal(withdrawn.state, "succeeded");
  assert.equal(withdrawn.detail, undefined);
  assert.equal(f.requests.filter(({ type }) => type === "fs_write").length, 0);
  f.grant("control", true);
  const recovered = await f.connect().request({
    op: "workspace.operation",
    operationId: layoutForm.operationId,
  });
  assert.equal(recovered.state, "succeeded");
  assert.equal(recovered.detail.agentId, "ag-2");
  assert.match(recovered.message, /Could not confirm/);
});

test("reconnecting after post-receipt disconnect recovers the ID without relaunching", async (t) => {
  const f = await fixture(t);
  const phone = f.connect();
  await phone.request(form({ operationId: "seed-0001" }));
  f.events.once("spawned", () =>
    f.events.once("fs_read", () => phone.dispose()),
  );
  await assert.rejects(phone.request(layoutForm), /workspace_permission/);
  const reconnected = f.connect();
  const receipt = await reconnected.request(layoutForm);
  assert.equal(
    receipt.state,
    "succeeded",
    JSON.stringify({ receipt, requests: f.requests.map(({ type }) => type) }),
  );
  assert.equal(receipt.detail.agentId, "ag-2");
  assert.equal(f.requests.filter(({ type }) => type === "spawn").length, 2);
});

async function until(fn) {
  for (let i = 0; i < 300; i++) {
    if (fn()) return;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw Error("Requirement timed out");
}

test("fleet metadata carries each project's saved workspaces in the same stage", async (t) => {
  const f = await fixture(t);
  const machine = (await f.daemons.machines())[0];
  const agentsInventory = {
    projects: [{ project_root: "/registered", available: true }],
  };
  f.updateLayout(
    layoutDocument(
      layoutPane(0, layoutAgent(0, "ag-1"), {
        id: 8,
        kind: "file",
        path: "docs/notes.md",
      }),
    ),
  );
  const metadata = await projectMetadata(machine, { agentsInventory });
  assert.deepEqual(metadata.projects[0].workspaces, [
    { id: "ws-ag-1", worktreeId: null, panes: [["ag-1", ""]], browserTabs: [] },
  ]);
  assert.doesNotMatch(JSON.stringify(metadata), /notes\.md/);
  // Without the agents inventory's project list nothing is read, and nothing is guessed.
  assert.equal(
    (await projectMetadata(machine)).projects[0].workspaces,
    undefined,
  );
});

test("fleet metadata relays each project's and worktree's git identity (protocol 23, C1)", async (t) => {
  const f = await fixture(t);
  const machine = (await f.daemons.machines())[0];
  const identity = {
    project_id: "p-abcdefghijklmnop",
    remote_key: "github.com/2witstudios/purepoint",
    repo_name: "PurePoint",
    remote_url: "https://github.com/2witstudios/purepoint.git",
    default_branch: "main",
    current_branch: "main",
    head: "0123456789abcdef0123456789abcdef01234567",
    upstream: {
      upstream_ref: "origin/main",
      ahead: 1,
      behind: 3,
      fetched_at_ms: 1765300000000,
    },
  };
  f.inventory((request, reply) => ({
    ...reply,
    projects: reply.projects.map((p) => ({ ...p, ...identity })),
    worktrees: reply.worktrees.map((w) => ({
      ...w,
      project_id: identity.project_id,
    })),
  }));
  const metadata = await projectMetadata(machine);
  assert.equal(metadata.metadataStatus, "complete");
  assert.deepEqual(metadata.projects[0].identity, {
    projectId: "p-abcdefghijklmnop",
    remoteKey: "github.com/2witstudios/purepoint",
    repoName: "PurePoint",
    remoteUrl: "https://github.com/2witstudios/purepoint.git",
    defaultBranch: "main",
    currentBranch: "main",
    head: "0123456789abcdef0123456789abcdef01234567",
    upstream: {
      upstreamRef: "origin/main",
      ahead: 1,
      behind: 3,
      fetchedAtMs: 1765300000000,
      gone: false,
    },
  });
  assert.equal(metadata.projects[0].id, "/registered");
  assert.equal(metadata.worktrees[0].projectId, "/registered");
  assert.equal(metadata.worktrees[0].gitProjectId, "p-abcdefghijklmnop");
  assert.doesNotMatch(
    JSON.stringify(metadata),
    /project_id|remote_key|repo_name|upstream_ref|fetched_at_ms/,
  );

  // An older daemon reports none: no identity key at all, so the phone groups as before.
  f.inventory((request, reply) => reply);
  const legacy = JSON.parse(JSON.stringify(await projectMetadata(machine)));
  assert.equal("identity" in legacy.projects[0], false);
  assert.equal("gitProjectId" in legacy.worktrees[0], false);
});

test("registered empty projects, partial metadata, offline machines and malformed names stay distinct", async (t) => {
  const f = await fixture(t);
  assert.equal(
    (await projectMetadata((await f.daemons.machines())[0])).projects.length,
    1,
  );
  f.partial(true);
  assert.equal(
    (await projectMetadata((await f.daemons.machines())[0])).metadataStatus,
    "partial",
  );
  await writeFile(
    path.join(f.home, "machines.json"),
    JSON.stringify({
      machines: [
        null,
        { id: "no-name" },
        { id: "no-name", name: "Duplicate must not replace first" },
        { id: "local", name: "Cannot replace built-in local" },
        { id: "wrong-name", name: 42 },
        { id: "empty-name", name: " " },
        { id: "bad/id", name: "Bad" },
      ],
    }),
  );
  assert.deepEqual(
    (await f.daemons.machines()).slice(1).map((m) => m.name),
    ["no-name", "wrong-name", "empty-name"],
  );
  const c = terminalConnection({
    ws: { readyState: 1 },
    identity: { deviceId: "phone" },
    permission: () => "view",
    send() {},
    daemons: f.daemons,
  });
  t.after(c.dispose);
  const inventory = await c.request({ op: "agents" });
  assert.equal(inventory.machines[0].metadataStatus, "partial");
  assert.equal(inventory.machines[1].metadataStatus, "offline");
  assert.equal(
    new Set(inventory.machines.map((m) => m.id)).size,
    inventory.machines.length,
  );
  assert.equal(inventory.machines.length, 4);
  assert.equal((await f.daemons.resolve("no-name")).name, "no-name");
});

test("global reports must agree on registration before metadata counts as complete", async (t) => {
  const f = await fixture(t);
  const machine = await f.daemons.resolve("local");
  for (const projects of [[], [null]]) {
    f.inventory((request, reply) =>
      request.kind === "worktrees" ? { ...reply, projects } : reply,
    );
    const metadata = await projectMetadata(machine);
    assert.equal(metadata.metadataStatus, "partial");
    assert.deepEqual(
      metadata.projects.map((p) => p.id),
      ["/registered"],
    );
  }
});

test("a complete fleet review cannot combine inventories for different registrations", async (t) => {
  const f = await fixture(t);
  const connection = terminalConnection({
    ws: { readyState: 1 },
    identity: { deviceId: "phone" },
    permission: () => "view",
    send() {},
    daemons: f.daemons,
  });
  t.after(connection.dispose);
  f.inventory((request, reply) =>
    request.kind === "agents" ? { ...reply, projects: [] } : reply,
  );
  const {
    machines: [machine],
  } = await connection.request({ op: "agents" });
  assert.equal(machine.metadataStatus, "partial");
  assert.equal(machine.projectListAuthoritative, false);
  assert.equal(machine.projects[0].id, "/registered");

  // A complete projects snapshot can predate an unrelated project in
  // both other reports. It cannot be used to evict the cached project.
  f.inventory((request, reply) =>
    request.kind === "projects"
      ? { ...reply, complete: true, projects: [] }
      : reply,
  );
  const {
    machines: [missingProject],
  } = await connection.request({ op: "agents" });
  assert.equal(missingProject.metadataStatus, "partial");
  assert.equal(missingProject.projectListAuthoritative, false);
  assert.deepEqual(missingProject.projects, []);

  f.inventory((request, reply) =>
    request.kind === "worktrees"
      ? {
          ...reply,
          worktrees: [{ ...reply.worktrees[0], project_root: "/other" }],
        }
      : reply,
  );
  const {
    machines: [wrongWorktree],
  } = await connection.request({ op: "agents" });
  assert.equal(wrongWorktree.metadataStatus, "partial");
});

const unavailableProject = {
  project_root: "/missing",
  name: "Missing project",
  available: false,
  error: "Project folder unavailable",
  counts: { agents: 0 },
};

const partialFleet = (request, reply) =>
  request.project_root
    ? reply
    : {
        ...reply,
        complete: false,
        projects: [...reply.projects, unavailableProject],
      };

test("a registered healthy project supports launches, management and review on a partial machine", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.inventory(partialFleet);
  const request = {
    machine: "local",
    projectId: "/registered",
  };
  const metadata = await projectMetadata(await f.daemons.resolve("local"));
  assert.equal(metadata.metadataStatus, "partial");
  assert.match(metadata.metadataError, /Missing project/);
  assert.doesNotMatch(metadata.metadataError, /refresh/i);

  const spawn = form({
    op: "workspace.spawn",
    target: "worktree",
    worktreeId: "wt-one",
    agentType: "custom",
    prompt: "",
  });
  const result = await c.request(spawn);
  assert.equal(result.state, "succeeded", result.message);
  const agentId = result.detail.agentId;
  assert.deepEqual((await c.request(spawn)).detail, result.detail);
  for (const [op, fields] of [
    ["createWorktree", { name: "New worktree" }],
    ["rename", { agentId, name: "Renamed" }],
    ["stop", { agentId, confirm: true }],
    ["removeWorktreeLocal", { worktreeId: "wt-one", confirm: true }],
  ]) {
    const receipt = await c.request({
      ...request,
      ...fields,
      op: `workspace.${op}`,
      operationId: `partial-${op}`,
    });
    assert.equal(receipt.state, "succeeded", receipt.message);
  }
  f.grant("view", false);
  const review = await c.request({ ...request, op: "workspace.inventory" });
  assert.equal(review.machine, "local");
  assert.equal(review.project.id, "/registered");
  assert.deepEqual(
    review.agents.map((a) => a.id),
    [agentId],
  );
  assert.deepEqual(
    review.worktrees.map((w) => w.id),
    ["wt-one"],
  );
  f.grant("off", false);
  const requestCount = f.requests.length;
  await assert.rejects(
    c.request({ ...request, op: "workspace.inventory" }),
    /workspace_permission/,
  );
  assert.equal(f.requests.length, requestCount);
  assert.equal(f.requests.filter((r) => r.type === "spawn").length, 1);
  for (const kind of ["agents", "worktrees"])
    assert.ok(
      f.requests.some(
        (r) =>
          r.type === "inventory" &&
          r.kind === kind &&
          r.project_root === "/registered",
      ),
    );
});

test("unrelated daemon paths can contain characters disallowed in mobile targets", async (t) => {
  const f = await fixture(t);
  const c = f.connect();
  t.after(c.dispose);
  const other = { ...unavailableProject, project_root: "/line\nbreak" };
  f.inventory((request, reply) =>
    request.project_root
      ? reply
      : { ...reply, complete: false, projects: [...reply.projects, other] },
  );
  const catalog = await c.request({
    op: "workspace.catalog",
    machine: "local",
    projectId: "/registered",
  });
  assert.equal(catalog.terminalAvailable, true);
  await assert.rejects(
    c.request({
      op: "workspace.catalog",
      machine: "local",
      projectId: other.project_root,
    }),
    /workspace_invalid/,
  );
});

test("partial fleet never substitutes for exact registered and complete scoped metadata", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  const cases = [
    { projectId: "/missing", message: /workspace_target/ },
    { projectId: "/unregistered", message: /workspace_target/ },
    { worktreeId: "wt-missing", message: /workspace_target/ },
    { scoped: { complete: false }, message: /workspace_unsupported/ },
    {
      scoped: { project_root: "/elsewhere" },
      message: /workspace_unsupported/,
    },
    { scoped: { worktrees: [null] }, message: /workspace_unsupported/ },
    { scoped: { type: "unsupported" }, message: /workspace_unsupported/ },
    { global: { projects: [null] }, message: /workspace_unsupported/ },
  ];
  for (const [i, { scoped, global, message, ...target }] of cases.entries()) {
    f.inventory((r, reply) =>
      r.project_root
        ? { ...reply, ...scoped }
        : { ...partialFleet(r, reply), ...global },
    );
    const spawn = form({
      op: "workspace.spawn",
      operationId: `partial-denied-${i}`,
      target: "worktree",
      worktreeId: "wt-one",
      agentType: "custom",
      prompt: "",
      ...target,
    });
    const result = await c.request(spawn);
    assert.equal(result.state, "failed");
    assert.match(result.message, message);
    if (!target.worktreeId) {
      await assert.rejects(
        c.request({
          op: "workspace.inventory",
          machine: spawn.machine,
          projectId: spawn.projectId,
        }),
        message,
      );
    }
  }
  assert.equal(
    f.requests.some(
      (r) =>
        r.project_root === "/unregistered" || r.project_root === "/missing",
    ),
    false,
  );
  assert.equal(
    f.requests.some((r) => r.type === "spawn"),
    false,
  );

  // A scoped inventory can still read a directory after it leaves the registry.
  let registered = true;
  f.inventory((r, reply) => {
    if (r.project_root) {
      registered = false;
      return reply;
    }
    return registered
      ? partialFleet(r, reply)
      : {
          ...reply,
          complete: false,
          projects: [unavailableProject],
          worktrees: [],
        };
  });
  const result = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "partial-stale",
      agentType: "custom",
      prompt: "",
    }),
  );
  assert.equal(result.state, "failed");
  assert.match(result.message, /workspace_target/);
  registered = true;
  await assert.rejects(
    c.request({
      op: "workspace.inventory",
      machine: "local",
      projectId: "/registered",
    }),
    /workspace_target/,
  );
  assert.equal(
    f.requests.some((r) => r.type === "spawn"),
    false,
  );
});

test(
  "a malformed daemon frame fails scoped recovery without hanging",
  { timeout: 1500 },
  async (t) => {
    const f = await fixture(t),
      c = f.connect();
    t.after(c.dispose);
    f.inventory((request, reply) =>
      request.project_root && request.kind === "worktrees"
        ? null
        : partialFleet(request, reply),
    );
    await assert.rejects(
      c.request({
        op: "workspace.inventory",
        machine: "local",
        projectId: "/registered",
      }),
      /workspace_unsupported/,
    );
  },
);

test("agent management and recovery reject partial, mismatched or malformed scoped agent reads", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.agents.push({
    id: "ag-one",
    name: "Found",
    agent_type: "custom",
    state: "running",
    project_root: "/registered",
  });
  const scope = { machine: "local", projectId: "/registered" };
  for (const [index, override] of [
    { complete: false },
    { agents: [{ ...f.agents[0], project_root: "/other" }] },
    { agents: [{ id: "ag-one", project_root: "/registered" }] },
    { agents: [{ ...f.agents[0], phase: 42 }] },
    { agents: [{ ...f.agents[0], idle_seconds: "42" }] },
    { agents: [{ ...f.agents[0], started_at: 42 }] },
  ].entries()) {
    f.inventory((request, reply) =>
      request.project_root && request.kind === "agents"
        ? { ...reply, ...override }
        : partialFleet(request, reply),
    );
    for (const [op, fields] of [
      ["rename", { name: "Renamed" }],
      ["stop", { confirm: true }],
    ]) {
      const receipt = await c.request({
        ...scope,
        ...fields,
        op: `workspace.${op}`,
        operationId: `scoped-agent-${op}-${index}`,
        agentId: "ag-one",
      });
      assert.equal(receipt.state, "failed");
      assert.match(receipt.message, /workspace_unsupported/);
    }
    await assert.rejects(
      c.request({ ...scope, op: "workspace.inventory" }),
      /workspace_unsupported/,
    );
  }
  assert.equal(
    f.requests.some((r) => ["rename", "kill"].includes(r.type)),
    false,
  );
});

test("canonical catalog strips config secrets and command presets; old daemon capability explicit", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  const result = await c.request({
    op: "workspace.catalog",
    machine: "local",
    projectId: "/registered",
  });
  assert.deepEqual(result.agents, [
    { id: "custom", name: "My Agent", available: true },
  ]);
  assert.equal(result.presets.length, 1);
  assert.equal(JSON.stringify(result).includes("secret"), false);
  f.legacy(true);
  await assert.rejects(
    c.request({
      op: "workspace.catalog",
      machine: "local",
      projectId: "/registered",
    }),
    /workspace_unsupported/,
  );
});

test("scoped root and worktree terminals use safe Spawn and appear in matching inventory", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  for (const target of ["root", "worktree"]) {
    const result = await c.request(
      form({
        operationId: `request-${target}`,
        target,
        ...(target === "worktree" ? { worktreeId: "wt-one" } : {}),
      }),
    );
    assert.equal(result.state, "succeeded");
  }
  assert.deepEqual(
    f.agents.map((a) => [a.project_root, a.worktree_id]),
    [
      ["/registered", null],
      ["/registered", "wt-one"],
    ],
  );
  const mutations = f.requests.filter((r) => r.type === "spawn");
  assert.equal(mutations.length, 2);
  assert.equal(
    mutations.every(
      (r) => r.agent === "terminal" && !r.command && !r.extra_args && !r.env,
    ),
    true,
  );
  assert.equal(
    (await projectMetadata((await f.daemons.machines())[0])).worktrees[0]
      .agentIds[0],
    f.agents[1].id,
  );
});

test("all management fields are bounded and project/machine/agent membership is authoritative", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  for (const [i, extra] of [
    { machine: "another" },
    { projectId: "/other" },
    { target: "worktree", worktreeId: "wt-other" },
    { command: "arbitrary" },
    {
      op: "workspace.stop",
      target: undefined,
      agentId: "ag-other",
      confirm: true,
    },
    { op: "workspace.spawn", agentType: "My Agent", prompt: "Do work" },
  ].entries()) {
    const r = { ...form({ operationId: `invalid-${i}`, ...extra }) };
    if (r.target === undefined) delete r.target;
    try {
      const result = await c.request(r);
      assert.equal(result.state, "failed");
    } catch (error) {
      assert.match(error.message, /workspace_invalid/);
    }
  }
  assert.equal(
    f.requests.some((r) => ["spawn", "kill"].includes(r.type)),
    false,
  );
});

test("ledger deduplicates across reconnect, isolates devices, rejects payload mismatch and never replays uncertain commit", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  f.hold(true);
  const pending = c.request(form());
  await until(() => f.requests.some((r) => r.type === "spawn"));
  await assert.rejects(
    c.request(form({ id: "different-envelope" })),
    /workspace_duplicate/,
  );
  await assert.rejects(
    c.request(form({ target: "worktree", worktreeId: "wt-one" })),
    /workspace_duplicate/,
  );
  assert.equal(
    (
      await c.request({
        op: "workspace.operation",
        operationId: "request-0001",
      })
    ).state,
    "pending",
  );
  c.dispose();
  assert.equal(
    await pending.then((r) => r.state).catch(() => "fenced"),
    "fenced",
  );
  f.drop(true);
  f.release();
  await until(() => f.agents.length === 1);
  const reconnected = f.connect();
  t.after(reconnected.dispose);
  assert.equal((await reconnected.request(form())).state, "uncertain");
  assert.equal(f.requests.filter((r) => r.type === "spawn").length, 1);
  assert.equal(
    (
      await f
        .connect("other")
        .request({ op: "workspace.operation", operationId: "request-0001" })
    ).state,
    "unknown",
  );
  const restarted = workspaceConnection({
    identity: { deviceId: "phone" },
    permission: () => "control",
    management: () => true,
    ledger: new Map(),
    daemons: f.daemons,
  });
  t.after(restarted.dispose);
  assert.equal(
    (
      await restarted.request({
        op: "workspace.operation",
        operationId: "request-0001",
      })
    ).state,
    "unknown",
  );
});

test("downgrade fences held pre-dispatch metadata and post-dispatch results without claiming rollback", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.hold(true);
  const pending = c.request(form());
  await until(() => f.requests.some((r) => r.type === "spawn"));
  f.grant("view", false);
  c.changed();
  const result = await pending;
  assert.equal(result.state, "uncertain");
  assert.equal(result.detail, undefined);
  await assert.rejects(
    c.request(form({ operationId: "another-01" })),
    /workspace_permission/,
  );
  f.release();
  assert.equal(
    (
      await c.request({
        op: "workspace.operation",
        operationId: "request-0001",
      })
    ).detail,
    undefined,
  );
  f.grant("off", false);
  await assert.rejects(
    c.request({ op: "workspace.operation", operationId: "request-0001" }),
    /workspace_permission/,
  );
});

test("permission loss before metadata resolves prevents all mutation dispatch", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.holdMetadata(true);
  const pending = c.request(form());
  await until(() => f.requests.some((r) => r.type === "inventory"));
  f.grant("view", false);
  c.changed();
  assert.equal((await pending).state, "failed");
  assert.equal(
    f.requests.some((r) => r.type === "spawn"),
    false,
  );
});

test("committed daemon mutation with lost receipt remains uncertain without automatic replay", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.drop(true);
  const result = await c.request(form());
  assert.equal(result.state, "uncertain");
  assert.equal(f.agents.length, 1);
  const reconnect = f.connect();
  t.after(reconnect.dispose);
  assert.equal((await reconnect.request(form())).state, "uncertain");
  assert.equal(f.requests.filter((r) => r.type === "spawn").length, 1);
});

test("expanded presets bounded, validated rename and exact single-agent stop", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  let r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0001",
      agentType: "custom",
      prompt: "x".repeat(65536),
      presetId: "review",
    }),
  );
  assert.equal(r.state, "failed");
  r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0002",
      agentType: "custom",
      prompt: "Do work\n\t日本語",
      presetId: "review",
    }),
  );
  assert.equal(r.state, "succeeded");
  r = await c.request({
    op: "workspace.rename",
    operationId: "rename-001",
    machine: "local",
    projectId: "/registered",
    agentId: r.detail.agentId,
    name: "Renamed",
  });
  assert.equal(r.state, "succeeded");
  assert.equal(f.agents[0].name, "Renamed");
  r = await c.request({
    op: "workspace.stop",
    operationId: "stop-00001",
    machine: "local",
    projectId: "/registered",
    agentId: f.agents[0].id,
    confirm: true,
  });
  assert.equal(r.state, "succeeded");
  assert.deepEqual(f.requests.find((x) => x.type === "kill").target, {
    agent: f.agents[0].id,
  });
});

test("project reorder forwards registered roots, rejects unknown or repeated ones and older daemons", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  const reorder = (operationId, projectIds) =>
    c.request({
      op: "workspace.reorderProjects",
      operationId,
      machine: "local",
      projectIds,
    });
  let r = await reorder("order-0001", ["/registered", "/registered"]);
  assert.equal(r.state, "failed");
  r = await reorder("order-0002", ["/registered", "/elsewhere"]);
  assert.equal(r.state, "failed");
  r = await reorder("order-0003", []);
  assert.equal(r.state, "failed");
  assert.equal(
    f.requests.filter((q) => q.type === "reorder_projects").length,
    0,
  );
  // A daemon older than protocol 14 can't parse the request: fail before dispatch.
  r = await reorder("order-0005", ["/registered"]);
  assert.equal(r.state, "failed");
  assert.match(r.message, /Update the machine's daemon/);
  f.protocolVersion(14);
  r = await reorder("order-0004", ["/registered"]);
  assert.equal(r.state, "succeeded");
  assert.deepEqual(r.detail.projectIds, ["/registered"]);
  assert.deepEqual(f.requests.at(-1), {
    type: "reorder_projects",
    project_roots: ["/registered"],
  });
  // A replay with the same operation never dispatches twice.
  r = await reorder("order-0004", ["/registered"]);
  assert.equal(r.state, "succeeded");
  assert.equal(
    f.requests.filter((q) => q.type === "reorder_projects").length,
    1,
  );
});

test("spawn instructions are optional; blank launches bare and plan mode needs instructions or a preset", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  let r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0101",
      agentType: "custom",
      prompt: "",
    }),
  );
  assert.equal(r.state, "succeeded");
  assert.equal(f.requests.at(-1).prompt, "");
  r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0102",
      agentType: "custom",
      prompt: " \n\t",
    }),
  );
  assert.equal(r.state, "succeeded");
  assert.equal(f.requests.at(-1).prompt, "");
  const spawns = f.requests.filter((q) => q.type === "spawn").length;
  r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0105",
      agentType: "custom",
      prompt: " ".repeat(65537),
    }),
  );
  assert.equal(r.state, "failed");
  assert.equal(f.requests.filter((q) => q.type === "spawn").length, spawns);
  r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0103",
      agentType: "custom",
      prompt: "",
      planMode: true,
    }),
  );
  assert.equal(r.state, "failed");
  assert.equal(f.requests.filter((q) => q.type === "spawn").length, spawns);
  r = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "spawn-0104",
      agentType: "custom",
      prompt: "",
      planMode: true,
      presetId: "review",
    }),
  );
  assert.equal(r.state, "succeeded");
  assert.match(f.requests.at(-1).prompt, /\S/);
});

test("a mesh device session without create_worktree is denied management, off leaks no fleet and downgrades fence", async (t) => {
  const f = await fixture(t);
  const controller = new EventEmitter();
  /** @type {any} */ (controller).request = async () => ({ chatReady: true });
  // Off, no management: only Point Guard, which follows them.
  const grants = ["point_guard"];
  const set = (...granted) =>
    grants.splice(0, grants.length, "point_guard", ...granted);
  const device = await bridge(tempDir(), {
    grants,
    controller,
    // Workspaces reach this test's daemon; grants come from the device's.
    connection: (options) =>
      terminalConnection({ ...options, daemons: f.daemons }),
  });
  t.after(device.close);
  let sequence = 0;
  const connect = async () => {
    const { ws } = await deviceSocket(device.handoff);
    const messages = [];
    ws.on("message", (b) => messages.push(JSON.parse(b.toString())));
    t.after(() => ws.terminate());
    const request = async (fields) => {
      const id = `transport-${++sequence}`;
      ws.send(JSON.stringify({ version: 1, clientId: MEMBER, id, ...fields }));
      await until(() =>
        messages.some((m) => m.type === "receipt" && m.id === id),
      );
      return messages.find((m) => m.type === "receipt" && m.id === id);
    };
    return { ws, messages, request };
  };
  const c = await connect();
  assert.equal((await c.request({ op: "agents" })).ok, false);
  assert.equal(f.requests.length, 0);
  set(...CONTROL);
  assert.equal((await c.request(form())).ok, false);
  assert.equal(
    (await c.request({ op: "permissions" })).data.workspaceManagement,
    false,
  );
  assert.equal(
    f.requests.some((r) => r.type === "spawn"),
    false,
  );
  const removeWorktree = {
    op: "workspace.removeWorktreeLocal",
    operationId: "paired-remove-worktree",
    machine: "local",
    projectId: "/registered",
    worktreeId: "wt-one",
    confirm: true,
  };
  set(...VIEW, "create_worktree");
  assert.equal((await c.request(removeWorktree)).ok, false);
  assert.equal(
    f.requests.some((r) => r.type.startsWith("delete_worktree")),
    false,
  );
  set(...CONTROL, "create_worktree");
  assert.equal((await c.request(removeWorktree)).data.state, "succeeded");
  assert.deepEqual(
    f.requests.filter((r) => r.type.startsWith("delete_worktree")),
    [
      {
        type: "delete_worktree_local",
        project_root: "/registered",
        worktree_id: "wt-one",
      },
    ],
  );
  const launched = await c.request(form());
  assert.equal(launched.data.state, "succeeded");
  // The same operation asked again reconciles to the one launch (across a
  // reconnect too: the test after this one).
  assert.equal((await c.request(form())).data.state, "succeeded");
  assert.equal(f.agents.length, 1);
  set(...CONTROL);
  assert.equal(
    (
      await c.request({
        op: "workspace.operation",
        operationId: "request-0001",
      })
    ).data.detail,
    undefined,
  );
  assert.equal(
    (await c.request(form({ operationId: "denied-002" }))).ok,
    false,
  );
  set(...CONTROL, "create_worktree");
  f.hold(true);
  const held = c.request(form({ operationId: "held-00001" }));
  await until(() => f.requests.filter((r) => r.type === "spawn").length === 2);
  set(...CONTROL);
  // A device's grants are asked again at its next request, which fences the
  // launch still in flight.
  assert.equal(
    (await c.request({ op: "permissions" })).data.workspaceManagement,
    false,
  );
  const heldReceipt = await held;
  assert.equal(heldReceipt.data.state, "uncertain");
  assert.equal(heldReceipt.data.detail, undefined);
  f.release();
  assert.equal(f.agents.length, 2);
  set(...CONTROL, "create_worktree");
  assert.equal(
    (await c.request(form({ operationId: "held-00001" }))).data.state,
    "uncertain",
  );
  assert.equal(f.requests.filter((r) => r.type === "spawn").length, 2);
  assert.equal((await c.request({ op: "sync" })).data.chatReady, true);
});

test("a mesh device that reconnects and asks its launch again reconciles to the one launch", async (t) => {
  const f = await fixture(t);
  const device = await bridge(tempDir(), {
    grants: [...CONTROL, "create_worktree"],
    connection: (options) =>
      terminalConnection({ ...options, daemons: f.daemons }),
  });
  t.after(device.close);
  const connect = async () => {
    const { ws, request } = await deviceSocket(device.handoff);
    t.after(() => ws.terminate());
    return { ws, request: (fields) => request(fields.op, fields) };
  };
  let c = await connect();
  assert.equal((await c.request(form())).data.state, "succeeded");
  c.ws.terminate();
  c = await connect();
  assert.equal((await c.request(form())).data.state, "succeeded");
  assert.equal(f.agents.length, 1);
});

test("opaque bounded config keys preserve dotted, spaced and Unicode agent types in catalog, presets and fixed launches", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  const keys = [
    "custom",
    "claude.v2",
    "custom agent",
    "自定义代理",
    " spaced ",
    "é".repeat(64),
  ];
  f.catalog(keys, "custom agent");
  const catalog = await c.request({
    op: "workspace.catalog",
    machine: "local",
    projectId: "/registered",
  });
  assert.deepEqual(
    catalog.agents.map((a) => a.id),
    keys,
  );
  assert.equal(catalog.terminalAvailable, true);
  assert.equal(catalog.presets[0].agentType, "custom agent");
  for (const [index, agentType] of keys.entries()) {
    const result = await c.request(
      form({
        op: "workspace.spawn",
        operationId: `opaque-${index}`,
        agentType,
        prompt: "Do work",
        ...(agentType === "custom agent" ? { presetId: "review" } : {}),
      }),
    );
    assert.equal(result.state, "succeeded");
  }
  const terminal = await c.request(form({ operationId: "opaque-terminal" }));
  assert.equal(terminal.state, "succeeded");
  const requests = f.requests.filter((r) => r.type === "spawn");
  assert.deepEqual(
    requests.map((r) => r.agent),
    [...keys, "terminal"],
  );
  assert.equal(
    requests.every(
      (r) =>
        r.project_root === "/registered" &&
        r.root === true &&
        !r.command &&
        !r.extra_args &&
        !r.env,
    ),
    true,
  );
  const unknown = await c.request(
    form({
      op: "workspace.spawn",
      operationId: "opaque-unknown",
      agentType: "unknown.agent",
      prompt: "Do work",
    }),
  );
  assert.equal(unknown.state, "failed");
  assert.equal(
    f.requests.filter((r) => r.type === "spawn").length,
    keys.length + 1,
  );
  for (const [index, agentType] of ["", "bad\nkey", "é".repeat(65)].entries()) {
    const result = await c.request(
      form({
        op: "workspace.spawn",
        operationId: `opaque-invalid-${index}`,
        agentType,
        prompt: "Do work",
      }),
    );
    assert.equal(result.state, "failed");
  }
});

test("screen-confirmed spawn receipts stay pending beyond the old deadline for root, existing and new worktrees", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.hold(true);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  for (const [index, target] of ["root", "worktree", "newWorktree"].entries()) {
    const observed = once(f.events, "spawn");
    const operationId = `slow-spawn-${index}`;
    const pending = c.request(
      form({
        op: "workspace.spawn",
        operationId,
        target,
        agentType: "custom",
        prompt: "日本語\n".repeat(6553) + "abcdef",
        ...(target === "worktree"
          ? { worktreeId: "wt-one" }
          : target === "newWorktree"
            ? { name: "slow-fixture" }
            : {}),
      }),
    );
    const [ipc] = await observed;
    assert.equal(Buffer.byteLength(ipc.prompt), 65536);
    t.mock.timers.tick(65001);
    await new Promise(setImmediate);
    assert.equal(
      (await c.request({ op: "workspace.operation", operationId })).state,
      "pending",
    );
    f.release();
    assert.equal((await pending).state, "succeeded");
  }
  assert.equal(f.requests.filter((r) => r.type === "spawn").length, 3);
});

test("full spawn deadline expiration preserves uncertain ledger across reconnect without rollback or replay", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.hold(true);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const observed = once(f.events, "spawn"),
    operationId = "spawn-deadline";
  const pending = c.request(
    form({
      op: "workspace.spawn",
      operationId,
      agentType: "custom",
      prompt: "Do work",
    }),
  );
  const [ipc] = await observed;
  assert.equal(ipc.cancel_on_disconnect, undefined);
  t.mock.timers.tick(359999);
  await new Promise(setImmediate);
  assert.equal(
    (await c.request({ op: "workspace.operation", operationId })).state,
    "pending",
  );
  t.mock.timers.tick(2);
  await new Promise(setImmediate);
  assert.equal((await pending).state, "uncertain");
  f.release();
  assert.equal(f.agents.length, 1);
  c.dispose();
  const reconnect = f.connect();
  t.after(reconnect.dispose);
  assert.equal(
    (await reconnect.request({ op: "workspace.operation", operationId })).state,
    "uncertain",
  );
  assert.equal(
    (
      await reconnect.request(
        form({
          op: "workspace.spawn",
          operationId,
          agentType: "custom",
          prompt: "Do work",
        }),
      )
    ).state,
    "uncertain",
  );
  assert.equal(f.requests.filter((r) => r.type === "spawn").length, 1);
});

test("terminal, worktree, rename and stop retain their 65-second bridge caps and uncertain ledger", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  f.hold(true);
  f.agents.push({
    id: "ag-known",
    name: "Known",
    agent_type: "custom",
    state: "running",
    project_root: "/registered",
    worktree_id: null,
  });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const cases = [
    { op: "workspace.terminal", target: "root", ipc: "spawn" },
    { op: "workspace.createWorktree", name: "fixture", ipc: "create_worktree" },
    {
      op: "workspace.rename",
      agentId: "ag-known",
      name: "Renamed",
      ipc: "rename",
    },
    { op: "workspace.stop", agentId: "ag-known", confirm: true, ipc: "kill" },
  ];
  for (const [index, { ipc, ...fields }] of cases.entries()) {
    const operationId = `short-budget-${index}`,
      observed = once(f.events, ipc);
    const pending = c.request({
      machine: "local",
      projectId: "/registered",
      operationId,
      ...fields,
    });
    await observed;
    t.mock.timers.tick(64999);
    await new Promise(setImmediate);
    assert.equal(
      (await c.request({ op: "workspace.operation", operationId })).state,
      "pending",
    );
    t.mock.timers.tick(2);
    await new Promise(setImmediate);
    assert.equal((await pending).state, "uncertain");
    f.release();
    assert.equal(
      (await c.request({ op: "workspace.operation", operationId })).state,
      "uncertain",
    );
  }
  assert.equal(
    f.requests.filter((r) =>
      ["spawn", "create_worktree", "rename", "kill"].includes(r.type),
    ).length,
    4,
  );
});

test("project removal needs confirmation and a daemon that can forget projects for every device", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  const remove = (operationId, extra = {}) =>
    c.request({
      op: "workspace.removeProject",
      operationId,
      machine: "local",
      projectId: "/registered",
      ...extra,
    });
  assert.equal((await remove("remove-0001")).state, "failed");
  const old = await remove("remove-0002", { confirm: true });
  assert.equal(old.state, "failed");
  assert.match(old.message, /Update the machine's daemon/);
  assert.equal(f.requests.filter((r) => r.type === "remove_project").length, 0);

  assert.equal(
    (await projectMetadata(await f.daemons.resolve("local")))
      .projectListAuthoritative,
    true,
  );
  f.protocolVersion(13);
  const removed = await remove("remove-0003", { confirm: true });
  assert.equal(removed.state, "succeeded");
  assert.match(removed.message, /Stopped 1 session/);
  // Partial worktree metadata (an unreadable manifest) does not block removal.
  f.partial(true);
  assert.equal(
    (await remove("remove-0004", { confirm: true })).state,
    "succeeded",
  );
  f.inventory(partialFleet);
  f.protocolVersion(14);
  const ordered = await c.request({
    op: "workspace.reorderProjects",
    operationId: "order-unavailable",
    machine: "local",
    projectIds: ["/missing", "/registered"],
  });
  assert.equal(ordered.state, "succeeded");
  assert.deepEqual(ordered.detail.projectIds, ["/missing", "/registered"]);
  assert.equal(
    (await remove("remove-0005", { projectId: "/missing", confirm: true }))
      .state,
    "succeeded",
  );
  f.partial(false);
  const sent = f.requests.filter((r) => r.type === "remove_project");
  const expected = {
    type: "remove_project",
    project_root: "/registered",
    suspend_agents: true,
  };
  assert.deepEqual(sent, [
    expected,
    expected,
    { ...expected, project_root: "/missing" },
  ]);
});

test("worktree conversion previews, converts only when confirmed, and runs in an unavailable project", async (t) => {
  const f = await fixture(t),
    c = f.connect();
  t.after(c.dispose);
  // A v1 manifest leaves the project unavailable; conversion is what fixes it.
  const needsMigration = {
    project_root: "/old",
    name: "Old project",
    available: false,
    error:
      "Worktree migration required. In the primary checkout, run `pu migrate-worktrees` to preview, then `pu migrate-worktrees --apply`.",
    counts: { agents: 0 },
  };
  f.inventory((request, reply) =>
    request.project_root
      ? reply
      : {
          ...reply,
          complete: false,
          projects: [...reply.projects, needsMigration],
        },
  );
  const convert = (operationId, extra = {}) =>
    c.request({
      op: "workspace.migrateWorktrees",
      operationId,
      machine: "local",
      projectId: "/old",
      ...extra,
    });
  const sent = () => f.requests.filter((r) => r.type === "migrate_worktrees");

  for (const [operationId, extra, message] of [
    ["convert-unconfirmed", { apply: true }, /confirmation/],
    ["convert-not-bool", { apply: "yes" }, /booleans/],
  ]) {
    const refused = await convert(operationId, extra);
    assert.equal(refused.state, "failed");
    assert.match(refused.message, message);
  }
  await assert.rejects(
    convert("convert-extra-field", { apply: false, force: true }),
    /Unsupported operation fields/,
  );
  assert.deepEqual(sent(), []);
  f.grant("control", false);
  await assert.rejects(convert("convert-no-grant"), /workspace_permission/);
  f.grant("control", true);
  assert.equal(
    (await convert("convert-unregistered", { projectId: "/nowhere" })).state,
    "failed",
  );
  assert.deepEqual(sent(), []);

  const preview = await convert("convert-preview");
  assert.equal(preview.state, "succeeded");
  assert.deepEqual(preview.detail.migration, {
    applied: false,
    alreadyMigrated: false,
    backup: "/old/.pu/manifest.v1.json",
    worktrees: [
      {
        worktreeId: "wt-old",
        branch: "pu/old",
        previousBase: "main",
        parentWorktreeId: null,
        disposition: "kept",
      },
    ],
    recoveryNeeded: false,
  });
  const applied = await convert("convert-apply", {
    apply: true,
    confirm: true,
  });
  assert.equal(applied.state, "succeeded");
  assert.equal(applied.detail.migration.applied, true);
  assert.equal(applied.detail.migration.recoveryNeeded, true);
  assert.deepEqual(sent(), [
    { type: "migrate_worktrees", project_root: "/old", apply: false },
    { type: "migrate_worktrees", project_root: "/old", apply: true },
  ]);

  // The daemon's refusal (a peer without the projects grant) changed nothing: final, with its reason.
  f.migrationReply(() => ({
    type: "error",
    code: "NOT_GRANTED",
    message: "This device lacks the projects grant",
  }));
  const refused = await convert("convert-refused", {
    apply: true,
    confirm: true,
  });
  assert.equal(refused.state, "failed");
  assert.equal(refused.message, "This device lacks the projects grant");
  f.migrationReply(() => ({
    type: "error",
    code: "PARSE_ERROR",
    message: "unknown variant migrate_worktrees",
  }));
  const old = await convert("convert-old-daemon");
  assert.equal(old.state, "failed");
  assert.match(old.message, /Update the machine's daemon to convert worktrees/);
  // A malformed receipt may hide a committed conversion.
  f.migrationReply((r) => ({
    type: "worktree_migration",
    project_root: r.project_root,
    report: { applied: "yes" },
  }));
  assert.equal(
    (await convert("convert-malformed", { apply: true, confirm: true })).state,
    "uncertain",
  );
});

test("local-only worktree removal requires confirmation, the exact target, and full grants", async (t) => {
  const f = await fixture(t);
  const c = f.connect();
  t.after(c.dispose);
  const request = {
    op: "workspace.removeWorktreeLocal",
    operationId: "remove-worktree-local",
    machine: "local",
    projectId: "/registered",
    worktreeId: "wt-one",
    confirm: true,
  };

  for (const [terminals, management] of [
    ["view", true],
    ["control", false],
  ]) {
    f.grant(terminals, management);
    await assert.rejects(c.request(request), /workspace_permission/);
    assert.deepEqual(f.requests, []);
  }

  f.grant("control", true);
  for (const [operationId, change, message] of [
    ["cancel-worktree", { confirm: false }, /confirmation/],
    ["wrong-worktree", { worktreeId: "wt-missing" }, /workspace_target/],
    ["wrong-project", { projectId: "/unregistered" }, /workspace_target/],
    ["wrong-machine", { machine: "unregistered" }, /machine/i],
  ]) {
    const result = await c.request({ ...request, ...change, operationId });
    assert.equal(result.state, "failed");
    assert.match(result.message, message);
  }
  assert.equal(
    f.requests.some((r) => r.type.startsWith("delete_worktree")),
    false,
  );

  const result = await c.request(request);
  assert.equal(result.state, "succeeded");
  assert.deepEqual(
    f.requests.filter((r) => r.type.startsWith("delete_worktree")),
    [
      {
        type: "delete_worktree_local",
        project_root: "/registered",
        worktree_id: "wt-one",
      },
    ],
  );
});

test("an old daemon refuses local-only worktree removal without a legacy fallback", async (t) => {
  const f = await fixture(t);
  f.legacy(true);
  const c = f.connect();
  t.after(c.dispose);
  const request = {
    op: "workspace.removeWorktreeLocal",
    operationId: "old-daemon-worktree",
    machine: "local",
    projectId: "/registered",
    worktreeId: "wt-one",
    confirm: true,
  };
  const result = await c.request(request);
  assert.equal(result.state, "failed");
  assert.match(result.message, /workspace_unsupported: Update/);
  assert.deepEqual(await c.request(request), result);
  assert.deepEqual(
    f.requests
      .filter((r) => r.type.startsWith("delete_worktree"))
      .map((r) => r.type),
    ["delete_worktree_local"],
  );
});

test("worktree removal reports a retained local branch without retrying directory removal", async (t) => {
  const f = await fixture(t, { branchDeleted: false });
  const c = f.connect();
  t.after(c.dispose);
  const request = {
    op: "workspace.removeWorktreeLocal",
    operationId: "retained-local-branch",
    machine: "local",
    projectId: "/registered",
    worktreeId: "wt-one",
    confirm: true,
  };
  const result = await c.request(request);
  assert.equal(result.state, "succeeded");
  assert.equal(
    result.message,
    "The worktree directory was removed, but its local branch remains.",
  );
  assert.deepEqual(
    await c.request({
      op: "workspace.operation",
      operationId: request.operationId,
    }),
    result,
  );
  assert.deepEqual(await c.request(request), result);
  assert.deepEqual(
    f.requests
      .filter((r) => r.type.startsWith("delete_worktree"))
      .map((r) => r.type),
    ["delete_worktree_local"],
  );
});

test("removed directory with a manifest error returns a retryable failure without replay", async (t) => {
  const message =
    "The directory was removed. Resolve the manifest error and retry the same removal option.";
  const f = await fixture(t, {
    branchDeleted: false,
    worktreeRemovalError: message,
  });
  const c = f.connect();
  t.after(c.dispose);
  const request = {
    op: "workspace.removeWorktreeLocal",
    operationId: "manifest-write-failed",
    machine: "local",
    projectId: "/registered",
    worktreeId: "wt-one",
    confirm: true,
  };
  const result = await c.request(request);
  assert.deepEqual(result, {
    operationId: request.operationId,
    state: "failed",
    message,
  });
  assert.deepEqual(
    await c.request({
      op: "workspace.operation",
      operationId: request.operationId,
    }),
    result,
  );
  assert.deepEqual(await c.request(request), result);
  assert.deepEqual(
    f.requests
      .filter((r) => r.type.startsWith("delete_worktree"))
      .map((r) => r.type),
    ["delete_worktree_local"],
  );
});

test("given a paired Home grant, should fence launch by the exact machine and account", async (t) => {
  const f = await fixture(t);
  const paired = f.connect();
  const request = {
    op: "workspace.terminal",
    operationId: "home-first",
    machine: "local",
    projectId: "/private/state/home",
    target: "root",
  };
  assert.equal((await paired.request(request)).state, "failed");
  assert.equal(
    f.requests.some((r) => r.type === "spawn_machine_home"),
    false,
  );

  f.grantHome(request.projectId);
  const result = await paired.request({
    ...request,
    operationId: "home-authorized",
  });
  assert.equal(result.state, "succeeded");
  assert.equal(result.detail.agentId, "ag-home-first");
  const sent = f.requests.find((r) => r.type === "spawn_machine_home");
  assert.equal(sent.scope, request.projectId);
  assert.equal(sent.launch.project_root, "");

  const current = await paired.request({
    ...request,
    op: "workspace.inventory",
  });
  assert.equal(current.project.isMachineHome, true);
  assert.deepEqual(
    current.agents.map((agent) => agent.id),
    ["ag-home-first"],
  );
  assert.deepEqual(current.worktrees, []);

  const beforePlacement = f.requests.length;
  const placement = await paired.request({
    ...request,
    operationId: "home-placement",
    workspaceId: "ws-ag-home-first",
    anchorAgentId: "ag-home-first",
    leafId: 0,
    placementAction: "tab",
  });
  assert.equal(placement.state, "failed");
  assert.match(placement.message, /requires a registered project/);
  assert.equal(
    f.requests
      .slice(beforePlacement)
      .some(({ type }) =>
        ["fs_read", "fs_write", "spawn_machine_home"].includes(type),
      ),
    false,
  );

  f.reportHome("/private/state/different-home");
  assert.equal(
    (await paired.request({ ...request, operationId: "home-repointed" })).state,
    "failed",
  );
  f.grantHome(null);
  await assert.rejects(
    paired.request({
      op: "workspace.operation",
      operationId: "home-authorized",
    }),
    /Home grant removed/,
  );
  await assert.rejects(
    paired.request({ ...request, operationId: "home-authorized" }),
    /Home grant removed/,
  );
  await assert.rejects(
    paired.request({ ...request, op: "workspace.inventory" }),
    /registered available project/i,
  );
  assert.equal(
    f.requests.filter((r) => r.type === "spawn_machine_home").length,
    1,
  );
});
