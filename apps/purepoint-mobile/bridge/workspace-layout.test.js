import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import {
  parseWorkspaceLayout,
  placeWorkspaceAgent,
  projectWorkspace,
  projectWorkspaceById,
  selectWorkspaceTab,
  workspaceLayout,
  workspaceSummaries,
} from "./workspace-layout.js";

const fixture = async (version) => {
  const url = new URL(
    `../../../docs/reference/fixtures/workspaces/v${version}.json`,
    import.meta.url,
  );
  return parseWorkspaceLayout(await readFile(url, "utf8"));
};

test("reads only the designated workspace and migrates version 2 tabs", async () => {
  const document = await fixture(2);
  const workspace = projectWorkspace(document, "ag-a", "wt-1");
  assert.equal(workspace.id, "ws-ag-a");
  assert.deepEqual(
    workspace.panes.map(({ tabs }) => tabs.map(({ kind }) => kind)),
    [["agent"], ["file"], ["empty"]],
  );
  assert.equal(
    projectWorkspace(document, "ag-unrelated", "wt-1").id,
    "ws-ag-unrelated",
  );
});

test("summarizes saved workspaces in order, without point guard or file paths", async () => {
  const document = await fixture(4);
  document.workspaces.unshift({
    id: "ws-point-guard:/projects/demo",
    tree: {
      type: "leaf",
      leafId: 0,
      activeTabId: 0,
      tabs: [{ id: 0, kind: "point_guard" }],
    },
  });
  document.workspaces.push({
    id: "ws-ag-c",
    tree: {
      type: "leaf",
      leafId: 0,
      activeTabId: 0,
      tabs: [{ id: 0, kind: "agent", agentId: "ag-c" }],
    },
  });
  const summaries = workspaceSummaries(document);
  assert.deepEqual(summaries, [
    {
      id: "ws-ag-a",
      worktreeId: "wt-1",
      panes: [["ag-a", ""], ["ag-b"], [null, ""]],
      browserTabs: [],
    },
    { id: "ws-ag-c", worktreeId: null, panes: [["ag-c"]], browserTabs: [] },
  ]);
  assert.ok(!JSON.stringify(summaries).includes("/"));
});

test("projects browser tabs, and opens a browser-only workspace by its ID", async () => {
  const document = await fixture(4);
  const browser = (id, browserTab, url) => ({
    id,
    kind: "browser",
    browserTab,
    url,
  });
  document.workspaces.push({
    id: "ws-browser",
    worktreeId: "wt-1",
    focusedLeafId: 0,
    tree: {
      type: "split",
      first: {
        type: "leaf",
        leafId: 0,
        activeTabId: 0,
        tabs: [browser(0, "T-1", "http://localhost:3000/")],
      },
      second: {
        type: "leaf",
        leafId: 1,
        activeTabId: 1,
        // A browser tab that has not opened its daemon tab yet names none.
        tabs: [
          browser(1, "T-2", "https://example.com/"),
          { id: 2, kind: "browser" },
        ],
      },
    },
  });
  const summary = workspaceSummaries(document).find(
    (w) => w.id === "ws-browser",
  );
  assert.deepEqual(summary, {
    id: "ws-browser",
    worktreeId: "wt-1",
    panes: [[""], ["", ""]],
    browserTabs: ["T-1", "T-2"],
  });
  const projected = projectWorkspaceById(document, "ws-browser");
  assert.deepEqual(projected.panes[1].tabs, [
    { id: 1, kind: "browser", browserTab: "T-2", url: "https://example.com/" },
    { id: 2, kind: "browser" },
  ]);
  assert.equal(projected.panes[0].tabs[0].url, "http://localhost:3000/");
  assert.throws(
    () => projectWorkspaceById(document, "ws-missing"),
    /workspace_target/,
  );
  document.workspaces.push({
    id: "ws-point-guard:/p",
    tree: { type: "leaf", leafId: 0, tabs: [] },
  });
  assert.throws(
    () => projectWorkspaceById(document, "ws-point-guard:/p"),
    /workspace_target/,
  );
});

test("keeps a literal Unix backslash and negotiates conditional creation", async () => {
  const calls = [];
  const layout = workspaceLayout({
    projectId: "/projects/demo\\",
    request: async (request) => {
      calls.push(request);
      if (request.type === "fs_read")
        throw Object.assign(new Error("missing"), { daemonCode: "not_found" });
      return { type: "fs_stat_result", exists: false };
    },
  });
  await assert.rejects(
    layout.place(
      {
        workspaceId: "ws-ag-a",
        anchorAgentId: "ag-a",
        leafId: 0,
        action: "tab",
      },
      null,
      "ag-new",
      false,
    ),
    /Update the owning machine/,
  );
  assert.equal(calls[0].path, "/projects/demo\\/.pu/workspaces.json");
  assert.deepEqual(
    calls.map(({ type }) => type),
    ["fs_read", "fs_stat"],
  );
});

test("reopening preserves a selected pane and surface, including file tabs", async () => {
  const document = await fixture(4);
  const selection = {
    workspaceId: "ws-ag-a",
    anchorAgentId: "ag-b",
    leafId: 0,
    surfaceId: 3,
  };
  const before = projectWorkspace(document, "ag-b", "wt-1");
  assert.ok(selectWorkspaceTab(document, selection, "wt-1"));
  const reopened = parseWorkspaceLayout(JSON.stringify(document));
  const after = projectWorkspace(reopened, "ag-a", "wt-1");
  assert.equal(after.focusedLeafId, 0);
  assert.equal(after.panes[0].activeTabId, 3);
  assert.deepEqual(
    after.panes.map(({ tabs }) => tabs),
    before.panes.map(({ tabs }) => tabs),
  );
  assert.equal(selectWorkspaceTab(reopened, selection, "wt-1"), false);
  assert.throws(
    () => selectWorkspaceTab(reopened, { ...selection, leafId: 1 }, "wt-1"),
    /tab changed/,
  );
  assert.throws(
    () => selectWorkspaceTab(reopened, selection, "wt-other"),
    /workspace changed/,
  );
});

test("v2 implicit leaf and surface IDs follow the persisted native counters", () => {
  const document = parseWorkspaceLayout(
    JSON.stringify({
      version: 2,
      workspaces: [
        {
          id: "ws-ag-a",
          nextLeafId: 9,
          focusedLeafId: 9,
          nextSurfaceId: 13,
          filePanes: [{ leafId: 9, path: "notes.md" }],
          tree: {
            type: "split",
            axis: "horizontal",
            ratio: 0.3,
            first: { type: "leaf", leafId: 0, agentId: "ag-a" },
            second: { type: "leaf" },
          },
        },
      ],
    }),
  );
  const layout = projectWorkspace(document, "ag-a", null);
  assert.equal(layout.focusedLeafId, 9);
  assert.deepEqual(
    layout.panes.map(({ leafId, activeTabId, tabs }) => ({
      leafId,
      activeTabId,
      tabs,
    })),
    [
      {
        leafId: 0,
        activeTabId: 13,
        tabs: [{ id: 13, kind: "agent", agentId: "ag-a" }],
      },
      {
        leafId: 9,
        activeTabId: 14,
        tabs: [{ id: 14, kind: "file", path: "notes.md" }],
      },
    ],
  );
  assert.equal(document.workspaces[0].nextSurfaceId, 15);
  assert.equal(document.workspaces[0].nextLeafId, 10);
});

test("rejects invalid native counters and exhausted prospective allocations", async () => {
  const document = await fixture(4);
  const workspace = document.workspaces[0];
  for (const version of [2, 3, 4]) {
    for (const counter of ["nextLeafId", "nextSurfaceId"]) {
      for (const invalid of ["invalid", -1, 0.5, Number.MAX_SAFE_INTEGER + 1]) {
        const malformed = structuredClone(document);
        malformed.version = version;
        malformed.workspaces[0][counter] = invalid;
        assert.throws(
          () => parseWorkspaceLayout(JSON.stringify(malformed)),
          /invalid saved workspace allocation counter/i,
        );
      }
    }
  }
  const target = {
    workspaceId: workspace.id,
    anchorAgentId: "ag-a",
    leafId: 0,
    action: "splitBelow",
  };
  for (const counter of ["nextLeafId", "nextSurfaceId"]) {
    const exhausted = structuredClone(document);
    exhausted.workspaces[0][counter] = Number.MAX_SAFE_INTEGER;
    const parsed = parseWorkspaceLayout(JSON.stringify(exhausted));
    assert.throws(
      () => placeWorkspaceAgent(parsed, target, "wt-1", "ag-new"),
      /no remaining IDs/,
    );
    assert.deepEqual(parsed, exhausted);
  }
  delete workspace.nextLeafId;
  delete workspace.nextSurfaceId;
  assert.ok(
    placeWorkspaceAgent(
      parseWorkspaceLayout(JSON.stringify(document)),
      target,
      "wt-1",
      "ag-new",
    ),
  );
});

test("inserts a tab after the active surface and survives decoding again", async () => {
  const document = await fixture(4);
  const target = {
    workspaceId: "ws-ag-a",
    anchorAgentId: "ag-a",
    leafId: 0,
    action: "tab",
  };
  assert.ok(placeWorkspaceAgent(document, target, "wt-1", "ag-new"));
  const restored = parseWorkspaceLayout(JSON.stringify(document));
  const workspace = projectWorkspace(restored, "ag-new", "wt-1");
  assert.equal(workspace.focusedLeafId, 0);
  assert.deepEqual(
    workspace.panes[0].tabs.map(({ id }) => id),
    [0, 3, 5],
  );
  assert.equal(workspace.panes[0].activeTabId, 5);
  assert.equal(workspace.panes[0].tabs[1].kind, "file");
  assert.equal(placeWorkspaceAgent(restored, target, "wt-1", "ag-new"), false);
});

test("splits only the targeted pane while preserving unrelated workspace state", async () => {
  const document = await fixture(4);
  const pointGuard = structuredClone(document.workspaces[1]);
  const target = {
    workspaceId: "ws-ag-a",
    anchorAgentId: "ag-b",
    leafId: 1,
    action: "splitBelow",
  };
  assert.ok(placeWorkspaceAgent(document, target, "wt-1", "ag-new"));
  assert.deepEqual(document.workspaces[1], pointGuard);
  const workspace = projectWorkspace(document, "ag-new", "wt-1");
  assert.deepEqual(
    workspace.panes.map(({ leafId }) => leafId),
    [0, 1, 3, 2],
  );
  assert.equal(workspace.focusedLeafId, 3);
  assert.equal(workspace.panes[2].tabs[0].agentId, "ag-new");
});

test("rejects a pane or workspace that changed before launch completes", async () => {
  const document = await fixture(4);
  const target = {
    workspaceId: "ws-ag-a",
    anchorAgentId: "ag-a",
    leafId: 99,
    action: "tab",
  };
  assert.throws(
    () => placeWorkspaceAgent(document, target, "wt-1", "ag-new"),
    /pane/,
  );
  assert.throws(
    () => placeWorkspaceAgent(document, target, "wt-other", "ag-new"),
    /workspace/,
  );
  assert.throws(
    () => parseWorkspaceLayout('{"version":5,"workspaces":[]}'),
    /version/,
  );
});
