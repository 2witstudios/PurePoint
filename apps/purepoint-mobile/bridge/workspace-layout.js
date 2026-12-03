const version = 4;
const maxPanes = 6;
const maxLayoutBytes = 4 * 1024 * 1024;
// The bridge's daemon transport bounds outgoing NDJSON backlog to 256 KiB.
const maxWriteBytes = 180 * 1024;

function fail(code, message) {
  throw new Error(`workspace_${code}: ${message}`);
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
    const panes = panesOf(workspace.tree);
    if (document.version === 2) {
      let nextLeafId = workspace.nextLeafId ?? 0;
      let nextSurfaceId = workspace.nextSurfaceId ?? 0;
      for (const pane of panes) {
        pane.leafId ??= nextLeafId;
        nextLeafId = Math.max(nextLeafId, pane.leafId + 1);
        if (pane.tabs?.length) {
          nextSurfaceId = Math.max(
            nextSurfaceId,
            ...pane.tabs.map(({ id }) => id + 1),
          );
          pane.activeTabId ??= pane.tabs[0].id;
        } else {
          const file = workspace.filePanes?.find(
            ({ leafId }) => leafId === pane.leafId,
          );
          const content = pane.agentId
            ? { kind: "agent", agentId: pane.agentId }
            : file
              ? { kind: "file", path: file.path }
              : { kind: "empty" };
          pane.activeTabId = nextSurfaceId;
          pane.tabs = [{ id: nextSurfaceId++, ...content }];
        }
        delete pane.agentId;
      }
      workspace.nextLeafId = nextLeafId;
      workspace.nextSurfaceId = nextSurfaceId;
      delete workspace.filePanes;
    }
    if (
      panes.some(
        (pane) =>
          !Number.isSafeInteger(pane.leafId) ||
          !Array.isArray(pane.tabs) ||
          pane.tabs.some(({ id }) => !Number.isSafeInteger(id)),
      )
    )
      fail("unsupported", "Invalid saved pane or tab ID");
    workspace.nextLeafId = Math.max(
      workspace.nextLeafId ?? 0,
      ...panes.map((pane) => pane.leafId + 1),
    );
    workspace.nextSurfaceId = Math.max(
      workspace.nextSurfaceId ?? 0,
      ...panes.flatMap((pane) => pane.tabs.map((tab) => tab.id + 1)),
    );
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

export function projectWorkspace(document, agentId, worktreeId) {
  const workspace = findWorkspace(document, agentId, worktreeId);
  const panes = panesOf(workspace.tree);
  return {
    id: workspace.id,
    focusedLeafId: workspace.focusedLeafId,
    canSplit: panes.length < maxPanes,
    panes: panes.map(({ leafId, activeTabId, tabs }) => ({
      leafId,
      activeTabId,
      tabs: tabs.map(({ id, kind, agentId, path }) => ({
        id,
        kind,
        ...(agentId === undefined ? {} : { agentId }),
        ...(path === undefined ? {} : { path }),
      })),
    })),
  };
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
  const tab = { id: workspace.nextSurfaceId++, kind: "agent", agentId };
  if (placement.action === "splitBelow") {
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
      const data = Buffer.from(JSON.stringify(document));
      if (data.byteLength > maxWriteBytes)
        fail(
          "unsupported",
          "The saved layout is too large to update from this connection",
        );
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
    async project(agentId, worktreeId) {
      return projectWorkspace((await load()).document, agentId, worktreeId);
    },
    async validate(placement, worktreeId) {
      return placementTarget((await load()).document, placement, worktreeId)
        .saved;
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
