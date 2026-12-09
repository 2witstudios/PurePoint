const version = 4;
const maxPanes = 6;
const maxLayoutBytes = 4 * 1024 * 1024;
// The bridge's daemon transport bounds outgoing NDJSON backlog to 256 KiB.
const maxWriteBytes = 180 * 1024;

function fail(code, message) {
  throw new Error(`workspace_${code}: ${message}`);
}

function allocationCounter(value) {
  if (!Number.isSafeInteger(value) || value < 0)
    fail("unsupported", "Invalid saved workspace allocation counter");
  return value;
}

function nextAfter(id) {
  if (!Number.isSafeInteger(id) || id < 0)
    fail("unsupported", "Invalid saved pane or tab ID");
  return id === Number.MAX_SAFE_INTEGER ? id : id + 1;
}

function requireAllocation(id) {
  if (allocationCounter(id) === Number.MAX_SAFE_INTEGER)
    fail("unsupported", "The saved workspace has no remaining IDs");
}

function panesOf(node) {
  if (node.type === "leaf") return [node];
  return [...panesOf(node.first), ...panesOf(node.second)];
}

function emptyWorkspace(agentId, worktreeId) {
  return {
    id: `ws-${agentId}`,
    ...(worktreeId ? { worktreeId } : {}),
    focusedLeafId: 0,
    nextLeafId: 1,
    nextSurfaceId: 1,
    tree: {
      type: "leaf",
      leafId: 0,
      activeTabId: 0,
      tabs: [{ id: 0, kind: "agent", agentId }],
    },
  };
}

export function parseWorkspaceLayout(text) {
  if (text == null) return { version, workspaces: [] };
  const document = JSON.parse(text);
  if (
    ![2, 3, version].includes(document?.version) ||
    !Array.isArray(document.workspaces)
  )
    fail("unsupported", "Unsupported saved workspace layout version");
  for (const workspace of document.workspaces) {
    let nextLeafId = allocationCounter(workspace.nextLeafId ?? 0);
    let nextSurfaceId = allocationCounter(workspace.nextSurfaceId ?? 0);
    for (const pane of panesOf(workspace.tree)) {
      if (document.version === 2 && pane.leafId == null) {
        requireAllocation(nextLeafId);
        pane.leafId = nextLeafId;
      }
      nextLeafId = Math.max(nextLeafId, nextAfter(pane.leafId));
      if (document.version === 2) {
        if (pane.tabs?.length) {
          pane.activeTabId ??= pane.tabs[0].id;
        } else {
          requireAllocation(nextSurfaceId);
          const file = workspace.filePanes?.find(
            ({ leafId }) => leafId === pane.leafId,
          );
          const content = pane.agentId
            ? { kind: "agent", agentId: pane.agentId }
            : file
              ? { kind: "file", path: file.path }
              : { kind: "empty" };
          pane.activeTabId = nextSurfaceId;
          pane.tabs = [{ id: nextSurfaceId, ...content }];
        }
        delete pane.agentId;
      }
      if (!Array.isArray(pane.tabs))
        fail("unsupported", "Invalid saved pane or tab ID");
      for (const tab of pane.tabs)
        nextSurfaceId = Math.max(nextSurfaceId, nextAfter(tab?.id));
    }
    workspace.nextLeafId = nextLeafId;
    workspace.nextSurfaceId = nextSurfaceId;
    if (document.version === 2) delete workspace.filePanes;
  }
  document.version = version;
  return document;
}

function hasAgent(workspace, agentId) {
  return panesOf(workspace.tree).some(({ tabs }) =>
    tabs.some((tab) => tab.kind === "agent" && tab.agentId === agentId),
  );
}

function findWorkspace(document, agentId, worktreeId) {
  return (
    document.workspaces.find(
      (workspace) =>
        (workspace.worktreeId ?? null) === (worktreeId ?? null) &&
        hasAgent(workspace, agentId),
    ) ?? emptyWorkspace(agentId, worktreeId)
  );
}

/** A browser tab names the daemon tab it shows; anything else names none. */
const browserTabOf = (tab) =>
  tab?.kind === "browser" &&
  typeof tab.browserTab === "string" &&
  tab.browserTab
    ? tab.browserTab
    : null;

export function projectWorkspace(document, agentId, worktreeId) {
  return projectedWorkspace(findWorkspace(document, agentId, worktreeId));
}

/**
 * A saved workspace by its ID, for one that holds no agent (only browser tabs, say).
 * Point guard's workspace is not a sidebar row and is never projected.
 */
export function projectWorkspaceById(document, workspaceId) {
  const workspace = document.workspaces.find(
    (workspace) =>
      workspace?.id === workspaceId &&
      !workspace.id.startsWith("ws-point-guard:"),
  );
  if (!workspace) fail("target", "Saved workspace not found");
  return projectedWorkspace(workspace);
}

function projectedWorkspace(workspace) {
  const panes = panesOf(workspace.tree);
  return {
    id: workspace.id,
    focusedLeafId: workspace.focusedLeafId,
    canSplit: panes.length < maxPanes,
    panes: panes.map(({ leafId, activeTabId, tabs }) => ({
      leafId,
      activeTabId,
      tabs: tabs.map((tab) => {
        const { id, kind, agentId, path } = tab;
        const browserTab = browserTabOf(tab);
        return {
          id,
          kind,
          ...(agentId === undefined ? {} : { agentId }),
          ...(path === undefined ? {} : { path }),
          ...(browserTab === null
            ? {}
            : {
                browserTab,
                ...(typeof tab.url === "string" ? { url: tab.url } : {}),
              }),
        };
      }),
    })),
  };
}

/**
 * The saved workspaces in sidebar order, as the desktop lists them: one row per
 * workspace, its tabs in pane order then stack order. Point guard's workspace has no
 * sidebar row. Only agent IDs leave the machine; file and browser tabs are counted.
 * `browserTabs` lists the daemon tabs the workspace's browser tabs show, so a workspace
 * holding only browser tabs is still a row the phone can open. It is a separate field so
 * a phone that predates it still reads `panes`.
 */
export function workspaceSummaries(document) {
  return document.workspaces
    .filter(
      (workspace) =>
        typeof workspace?.id === "string" &&
        !workspace.id.startsWith("ws-point-guard:"),
    )
    .map((workspace) => ({
      id: workspace.id,
      worktreeId: workspace.worktreeId ?? null,
      panes: panesOf(workspace.tree).map((pane) =>
        (pane.tabs ?? []).map((tab) =>
          tab.kind === "agent" && typeof tab.agentId === "string"
            ? tab.agentId
            : tab.kind === "empty"
              ? null
              : "",
        ),
      ),
      browserTabs: panesOf(workspace.tree)
        .flatMap((pane) => pane.tabs ?? [])
        .map(browserTabOf)
        .filter((id) => id !== null),
    }));
}

function placementTarget(
  document,
  placement,
  worktreeId,
  requireSaved = false,
) {
  const { workspaceId, anchorAgentId, leafId, action } = placement;
  const workspace = findWorkspace(document, anchorAgentId, worktreeId);
  const saved = document.workspaces.includes(workspace);
  if (
    workspace.id !== workspaceId ||
    (!saved &&
      (requireSaved ||
        document.workspaces.some(({ id }) => id === workspaceId)))
  )
    fail(
      "conflict",
      "The target workspace changed. Refresh and choose it again.",
    );
  const panes = panesOf(workspace.tree);
  const pane = panes.find((pane) => pane.leafId === leafId);
  if (!pane)
    fail("conflict", "The target pane changed. Refresh and choose it again.");
  if (action === "splitBelow" && panes.length >= maxPanes)
    fail("conflict", "This workspace already has six panes.");
  return { workspace, pane, saved };
}

function insertAgent(workspace, pane, action, agentId) {
  requireAllocation(workspace.nextSurfaceId);
  if (action === "splitBelow") requireAllocation(workspace.nextLeafId);
  const tab = { id: workspace.nextSurfaceId++, kind: "agent", agentId };
  if (action === "splitBelow") {
    const newLeafId = workspace.nextLeafId++;
    const original = { ...pane };
    delete pane.leafId;
    delete pane.activeTabId;
    delete pane.tabs;
    Object.assign(pane, {
      type: "split",
      axis: "horizontal",
      ratio: 0.5,
      first: original,
      second: {
        type: "leaf",
        leafId: newLeafId,
        activeTabId: tab.id,
        tabs: [tab],
      },
    });
    workspace.focusedLeafId = newLeafId;
  } else {
    const activeIndex = pane.tabs.findIndex(
      ({ id }) => id === pane.activeTabId,
    );
    pane.tabs.splice(
      activeIndex < 0 ? pane.tabs.length : activeIndex + 1,
      0,
      tab,
    );
    pane.activeTabId = tab.id;
    workspace.focusedLeafId = pane.leafId;
  }
}

export function placeWorkspaceAgent(
  document,
  placement,
  worktreeId,
  agentId,
  requireSaved = false,
) {
  // Repeating a successful write must not allocate another pane or undo a later move.
  const current = document.workspaces.find((workspace) =>
    hasAgent(workspace, agentId),
  );
  if (current?.id === placement.workspaceId) return false;
  if (current) {
    const leaf = current.tree;
    if (
      current.id !== `ws-${agentId}` ||
      leaf.type !== "leaf" ||
      leaf.tabs.length !== 1 ||
      (current.worktreeId ?? null) !== (worktreeId ?? null)
    )
      fail("conflict", "The new agent already belongs to another workspace.");
  }
  const { workspace, pane } = placementTarget(
    document,
    placement,
    worktreeId,
    requireSaved,
  );
  insertAgent(workspace, pane, placement.action, agentId);
  if (current) {
    document.workspaces = document.workspaces.filter(
      (candidate) => candidate !== current,
    );
    if (document.activeWorkspaceId === current.id)
      document.activeWorkspaceId = workspace.id;
  }
  if (!document.workspaces.includes(workspace))
    document.workspaces.push(workspace);
  return true;
}

export function selectWorkspaceTab(document, selection, worktreeId) {
  const { workspace, pane } = placementTarget(document, selection, worktreeId);
  if (!pane.tabs.some(({ id }) => id === selection.surfaceId))
    fail("conflict", "The target tab changed. Refresh and choose it again.");
  if (
    workspace.focusedLeafId === pane.leafId &&
    pane.activeTabId === selection.surfaceId
  )
    return false;
  workspace.focusedLeafId = pane.leafId;
  pane.activeTabId = selection.surfaceId;
  return true;
}

function encodedForWrite(document) {
  const data = Buffer.from(JSON.stringify(document));
  if (data.byteLength > maxWriteBytes)
    fail(
      "unsupported",
      "The saved layout is too large to update from this connection",
    );
  return data;
}

export function workspaceLayout({ projectId, request }) {
  // Project IDs come from the machine's verified inventory, never a phone-supplied file path.
  // A registered Unix directory can end in a literal backslash. Windows
  // roots use drive or UNC syntax and accept forward slashes in appended paths.
  const windows = /^[A-Za-z]:[/\\]|^\\\\/.test(projectId);
  const root = windows
    ? projectId.replace(/[/\\]+$/, "")
    : projectId.replace(/\/+$/, "");
  const path = `${root}/.pu/workspaces.json`;
  const load = async () => {
    try {
      const reply = await request({
        type: "fs_read",
        path,
        max_bytes: maxLayoutBytes,
      });
      if (
        reply.type !== "fs_read_result" ||
        reply.truncated ||
        !Number.isSafeInteger(reply.modified_ms)
      )
        fail("unsupported", "Could not read a complete saved workspace layout");
      return {
        modifiedMs: reply.modified_ms,
        document: parseWorkspaceLayout(
          Buffer.from(reply.data_base64, "base64").toString("utf8"),
        ),
      };
    } catch (error) {
      if (error.daemonCode !== "not_found") throw error;
      return { modifiedMs: -1, document: parseWorkspaceLayout(null) };
    }
  };
  const update = async (mutate) => {
    for (let attempt = 0; attempt < 3; attempt++) {
      const { document, modifiedMs } = await load();
      if (!mutate(document)) return;
      if (modifiedMs === -1) {
        const stat = await request({ type: "fs_stat", path });
        if (
          stat.type !== "fs_stat_result" ||
          stat.supports_exclusive_create !== true
        )
          fail(
            "unsupported",
            "Update the owning machine's daemon to create a saved workspace layout",
          );
        if (stat.exists) {
          if (attempt === 2)
            fail(
              "conflict",
              "The saved workspace layout changed during creation",
            );
          continue;
        }
      }
      const data = encodedForWrite(document);
      try {
        const reply = await request({
          type: "fs_write",
          path,
          data_base64: data.toString("base64"),
          expected_modified_ms: modifiedMs,
          create_dirs: true,
        });
        if (reply.type !== "fs_write_result")
          fail("unsupported", "Could not confirm the saved layout");
        return;
      } catch (error) {
        if (error.daemonCode !== "conflict" || attempt === 2) throw error;
      }
    }
  };
  return {
    async summaries() {
      return workspaceSummaries((await load()).document);
    },
    async project(agentId, worktreeId) {
      return projectWorkspace((await load()).document, agentId, worktreeId);
    },
    async projectById(workspaceId) {
      return projectWorkspaceById((await load()).document, workspaceId);
    },
    async validate(placement, worktreeId) {
      const { document } = await load();
      const { workspace, pane, saved } = placementTarget(
        document,
        placement,
        worktreeId,
      );
      // Reserve space for the longest agent ID accepted by the spawn receipt.
      insertAgent(workspace, pane, placement.action, "a".repeat(128));
      if (!saved) document.workspaces.push(workspace);
      encodedForWrite(document);
      return saved;
    },
    async select(selection, worktreeId) {
      await update((document) =>
        selectWorkspaceTab(document, selection, worktreeId),
      );
    },
    async place(placement, worktreeId, agentId, requireSaved) {
      await update((document) =>
        placeWorkspaceAgent(
          document,
          placement,
          worktreeId,
          agentId,
          requireSaved,
        ),
      );
    },
  };
}
