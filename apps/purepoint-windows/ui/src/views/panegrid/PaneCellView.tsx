// Port of apps/purepoint-macos/purepoint-macos/Views/PaneGrid/PaneCellView.swift (WIN-7.4): one pane
// of the grid, its tab strip above the active tab's content: a terminal, the file navigator, a
// browser, or the empty-tab placeholder.
//
// Only the active tab is rendered. A background agent's terminal stays alive in the terminal cache
// (keyed by agent ID), so switching back is instant and keeps scrollback.
//
// Differences from Swift:
// - A file tab is FilePaneView (WIN-8.5), rooted at `AppState.fileRoot` on the project's host.
// - A browser tab is BrowserPaneView, on the project's daemon (a remote project's machine runs
//   its browser, reached through the same relay as its terminals).
// - The empty tab's Open in Tab button, and the tab a split or New Tab creates, open the command
//   palette (views/palette/openPalette.ts `openEmptyTabPalette`).
// - While a tab is dragged, the content is covered by a drop overlay: the centre appends the tab
//   to this pane, an edge splits it off on that side (tabDrag.ts).
import { type DragEvent, useCallback, useEffect, useMemo, useState } from 'react';
import { useStore } from 'zustand';
import { canOpenProjectBrowser } from '../../model/browser.ts';
import { paneActiveTab } from '../../model/workspace.ts';
import type { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import { projectFileHost } from '../../services/fileHost.ts';
import { Icon } from '../../theme/Icon.tsx';
import { FilePaneView } from '../filePane/FilePaneView.tsx';
import { openEmptyTabPalette } from '../palette/openPalette.ts';
import { useAppState } from '../shell/appContext.ts';
import { TerminalPane } from '../terminal/TerminalPane.tsx';
import { AgentChatPane } from '../chat/AgentChatView.tsx';
import { BrowserPaneView } from '../browser/BrowserPaneView.tsx';
import { SimPaneView } from '../sim/SimPaneView.tsx';
import { canDriveSims, canOpenProjectSimulator, chooseChat } from '../../model/sim.ts';
import type { SimChat } from '../../state/simSession.ts';
import { addToChatDraft, chatUsedAt } from '../../state/chatDrafts.ts';
import { workspaceAgentIds } from '../../model/workspace.ts';
import { agentDisplayName } from '../../model/workspaceModel.ts';
import type { Request, SimInfo } from '../../protocol';
import { daemonRequest } from '../../services/daemon.ts';
import { machineDaemonClient } from '../../services/machines.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import { PaneTabBar } from './PaneTabBar.tsx';
import {
  type PaneDropZone,
  dropZoneAt,
  droppedSurfaceId,
  isTabDrag,
  useTabDrag,
} from './tabDrag.ts';

export interface PaneCellViewProps {
  workspaceId: string;
  leafId: number;
  isFocused: boolean;
  registry: WorkspaceRegistry;
}

export function PaneCellView({ workspaceId, leafId, isFocused, registry }: PaneCellViewProps) {
  const pane = useStore(registry.store, () => registry.workspace(workspaceId)?.panes[leafId]);
  const activeTab = pane === undefined ? null : paneActiveTab(pane);
  const focus = () => {
    registry.setFocus(workspaceId, leafId);
  };

  return (
    <div
      className="pane-cell"
      data-testid="pane-cell"
      data-leaf-id={leafId}
      data-focused={isFocused}
      onMouseDown={focus}
    >
      <PaneTabBar
        workspaceId={workspaceId}
        leafId={leafId}
        isFocused={isFocused}
        registry={registry}
      />
      <div className="pane-cell-content">
        {activeTab !== null && (
          <PaneContent
            workspaceId={workspaceId}
            leafId={leafId}
            surfaceId={activeTab.id}
            content={activeTab.content}
            isFocused={isFocused}
            onFocus={focus}
            registry={registry}
          />
        )}
        <PaneDropOverlay workspaceId={workspaceId} leafId={leafId} registry={registry} />
      </div>
    </div>
  );
}

function PaneContent({
  workspaceId,
  leafId,
  surfaceId,
  content,
  isFocused,
  onFocus,
  registry,
}: {
  workspaceId: string;
  leafId: number;
  surfaceId: number;
  content: NonNullable<ReturnType<typeof paneActiveTab>>['content'];
  isFocused: boolean;
  onFocus: () => void;
  registry: WorkspaceRegistry;
}) {
  const app = useAppState();
  // An agent the manifest has not delivered yet shows the terminal background until it does.
  const known = useStore(
    app.store,
    () => content.kind === 'agent' && app.agent(content.agentId) !== null,
  );
  // The daemon drives a chat agent: its pane is a conversation, not a terminal.
  const isChat = useStore(
    app.store,
    () => content.kind === 'agent' && (app.agent(content.agentId)?.isChat ?? false),
  );
  const endedTerminal = useStore(app.store, () => {
    if (content.kind !== 'agent') return false;
    const agent = app.agent(content.agentId);
    return agent?.agentType === 'terminal' && agent.status === 'broken';
  });
  switch (content.kind) {
    case 'agent': {
      const project = app.projectStateForWorkspace(workspaceId);
      if (endedTerminal && project?.isMachineHome === true) {
        return (
          <div className="pane-terminal-pending">
            <p>Terminal ended</p>
            <button
              type="button"
              disabled={project.isUnavailable || project.homeInfo?.available !== true}
              onClick={() => {
                project.reopenHomeTerminal(content.agentId);
              }}
            >
              Reopen Terminal
            </button>
          </div>
        );
      }
      return known ? (
        isChat ? (
          <AgentChatPane
            key={content.agentId}
            agentId={content.agentId}
            autoFocus={isFocused}
            onFocus={onFocus}
            workspaceId={workspaceId}
            leafId={leafId}
            registry={registry}
          />
        ) : (
          <TerminalPane agentId={content.agentId} autoFocus={isFocused} onFocus={onFocus} />
        )
      ) : (
        <div className="pane-terminal-pending" data-testid="pane-terminal-pending" />
      );
    }
    case 'file':
      return (
        <FileTab
          key={surfaceId}
          workspaceId={workspaceId}
          surfaceId={surfaceId}
          path={content.path}
          isFocused={isFocused}
          registry={registry}
        />
      );
    case 'browser':
      return (
        <BrowserTab
          key={surfaceId}
          workspaceId={workspaceId}
          surfaceId={surfaceId}
          tabId={content.tabId}
          url={content.url}
          isFocused={isFocused}
          onFocus={onFocus}
          registry={registry}
        />
      );
    case 'simulator':
      return (
        <SimTab
          key={surfaceId}
          workspaceId={workspaceId}
          surfaceId={surfaceId}
          simId={content.simId}
          simName={content.simName}
          isFocused={isFocused}
          onFocus={onFocus}
          registry={registry}
        />
      );
    case 'empty':
      return (
        <EmptyTabView
          key={surfaceId}
          workspaceId={workspaceId}
          surfaceId={surfaceId}
          registry={registry}
        />
      );
  }
}

/** Swift `PaneCellView`'s `.file` case: the tab's FilePaneView, one per tab. */
function FileTab({
  workspaceId,
  surfaceId,
  path,
  isFocused,
  registry,
}: {
  workspaceId: string;
  surfaceId: number;
  path: string | null;
  isFocused: boolean;
  registry: WorkspaceRegistry;
}) {
  const app = useAppState();
  const rootPath = useStore(app.store, () => app.fileRoot(workspaceId));
  const projectId = registry.projectRoot(workspaceId);
  const project = projectId === null ? null : app.projectState(projectId);
  const host = useMemo(() => projectFileHost(project), [project]);
  const onPathChange = useCallback(
    (next: string) => {
      registry.openFile(workspaceId, surfaceId, next);
    },
    [registry, surfaceId, workspaceId],
  );
  if (rootPath === null) return null;
  return (
    <FilePaneView
      rootPath={rootPath}
      host={host}
      initialPath={path}
      session={registry.fileTabs.session(workspaceId, surfaceId, path)}
      isFocused={isFocused}
      onPathChange={onPathChange}
    />
  );
}

/** Swift `PaneCellView`'s `.browser` case: a project's tab in its machine's browser. */
function BrowserTab({
  workspaceId,
  surfaceId,
  tabId,
  url,
  isFocused,
  onFocus,
  registry,
}: {
  workspaceId: string;
  surfaceId: number;
  tabId: string | null;
  url: string | null;
  isFocused: boolean;
  onFocus: () => void;
  registry: WorkspaceRegistry;
}) {
  const app = useAppState();
  const projectId = registry.projectRoot(workspaceId);
  const project = useStore(app.store, () =>
    projectId === null ? null : app.projectState(projectId),
  );
  const onTabChange = useCallback(
    (nextTab: string, nextUrl: string | null) => {
      registry.updateBrowser(workspaceId, surfaceId, nextTab, nextUrl);
    },
    [registry, surfaceId, workspaceId],
  );
  if (project === null) {
    return (
      <div className="pane-browser-unavailable" onMouseDown={onFocus}>
        The project is not connected
      </div>
    );
  }
  return (
    <BrowserPaneView
      // A new project connection is a new session.
      key={project.projectId}
      projectRoot={project.projectRoot}
      machineId={project.machineId}
      machineName={app.machine(project)?.machine.name ?? null}
      tabId={tabId}
      url={url}
      isFocused={isFocused}
      onFocus={onFocus}
      onTabChange={onTabChange}
    />
  );
}

/** A simulator of the project's machine (SIM), or the picker while the tab chooses one. */
function SimTab({
  workspaceId,
  surfaceId,
  simId,
  simName,
  isFocused,
  onFocus,
  registry,
  mesh = sharedMeshFollower(),
}: {
  workspaceId: string;
  surfaceId: number;
  simId: string | null;
  simName: string | null;
  isFocused: boolean;
  onFocus: () => void;
  registry: WorkspaceRegistry;
  mesh?: Pick<MeshFollower, 'store'>;
}) {
  const app = useAppState();
  const projectId = registry.projectRoot(workspaceId);
  const project = useStore(app.store, () =>
    projectId === null ? null : app.projectState(projectId),
  );
  const machineId = project?.machineId ?? null;
  // A View grant on the project's machine watches without controls.
  const grants = useStore(mesh.store, (state) =>
    machineId === null ? null : (state.grants.get(machineId) ?? null),
  );
  const request = useMemo(
    () =>
      machineId === null
        ? daemonRequest
        : (next: Request) => machineDaemonClient(machineId).send(next),
    [machineId],
  );
  const onChoose = useCallback(
    (sim: SimInfo) => {
      registry.updateSimulator(workspaceId, surfaceId, sim.sim_id, sim.name);
    },
    [registry, surfaceId, workspaceId],
  );
  const projectRoot = project?.projectRoot ?? null;
  const onDriven = useCallback(
    (driven: boolean) => {
      if (projectRoot !== null && simId !== null) registry.setSimDriven(projectRoot, simId, driven);
    },
    [registry, projectRoot, simId],
  );
  const onEnded = useCallback(
    (ended: boolean) => {
      if (projectRoot !== null && simId !== null) registry.setSimEnded(projectRoot, simId, ended);
    },
    [registry, projectRoot, simId],
  );
  // Where a picked element goes (SIM-31): the chat of this workspace used last, else the first
  // on screen, else the first. Its agent can open the picture when it runs on the simulator's
  // machine.
  const chat = useCallback((): SimChat | null => {
    const workspace = registry.workspace(workspaceId);
    if (workspace === null) return null;
    const shown = new Set(
      Object.values(workspace.panes).flatMap((pane) => {
        const content = pane === undefined ? undefined : paneActiveTab(pane)?.content;
        return content?.kind === 'agent' ? [content.agentId] : [];
      }),
    );
    const chats = workspaceAgentIds(workspace).flatMap((id) => {
      const agent = app.agent(id);
      return agent?.isChat === true ? [agent] : [];
    });
    const chosen = chooseChat(
      chats,
      (agent) => chatUsedAt(agent.id),
      (agent) => shown.has(agent.id),
    );
    if (chosen === null) return null;
    const chatMachine = app.projectStateForAgent(chosen.id)?.machineId ?? null;
    return {
      name: agentDisplayName(chosen),
      sharesFiles: chatMachine === machineId,
      add: (text) => {
        addToChatDraft(chosen.id, text);
      },
    };
  }, [app, machineId, registry, workspaceId]);
  // An agent showed this simulator again (`show_sim`): a stream that ended attaches again.
  const [revive, setRevive] = useState(0);
  useEffect(
    () =>
      registry.onSimShown((shownIn, shown) => {
        if (shownIn === workspaceId && shown === surfaceId) setRevive((n) => n + 1);
      }),
    [registry, surfaceId, workspaceId],
  );
  if (project === null) {
    return (
      <div className="pane-browser-unavailable" onMouseDown={onFocus}>
        The project is not connected
      </div>
    );
  }
  const identity = project.snapshot().identity;
  return (
    <SimPaneView
      // A new project connection is a new session.
      key={project.projectId}
      projectRoot={project.projectRoot}
      machineId={machineId}
      machineName={app.machine(project)?.machine.name ?? null}
      simId={simId}
      simName={simName}
      onWindows={machineId === null}
      mayDrive={canDriveSims(grants, identity?.projectId ?? null)}
      isFocused={isFocused}
      onFocus={onFocus}
      onChoose={onChoose}
      agentName={(agentId) => registry.agentName(project.projectRoot, agentId)}
      request={request}
      revive={revive}
      onDriven={onDriven}
      onEnded={onEnded}
      chat={chat}
    />
  );
}

/** Swift `EmptyTabView`: an empty tab, which opens the palette to spawn an agent or open files. */
function EmptyTabView({
  workspaceId,
  surfaceId,
  registry,
}: {
  workspaceId: string;
  surfaceId: number;
  registry: WorkspaceRegistry;
}) {
  const app = useAppState();
  const pending = useStore(registry.store, (state) => state.pendingPaletteSurfaceId);
  const supportsBrowser = useStore(app.store, () =>
    canOpenProjectBrowser(app.projectStateForWorkspace(workspaceId)),
  );
  const supportsSimulator = useStore(app.store, () =>
    canOpenProjectSimulator(app.projectStateForWorkspace(workspaceId)),
  );
  // A split or New Tab marks the tab it created; that tab opens the palette once it is on screen.
  useEffect(() => {
    if (pending !== surfaceId) return;
    registry.markPendingPalette(null);
    openEmptyTabPalette(app, workspaceId, surfaceId);
  }, [app, pending, registry, surfaceId, workspaceId]);

  return (
    <div className="pane-empty-tab" data-testid="pane-empty-tab">
      <Icon name="rectangle.dashed" size={32} className="pane-empty-tab-icon" />
      <span className="pane-empty-tab-title">Empty Tab</span>
      <span className="pane-empty-tab-caption">
        {supportsBrowser
          ? 'Spawn a new agent, open files, or open a browser or simulator'
          : 'Spawn a new agent or open files'}
      </span>
      <div className="pane-empty-tab-buttons">
        <button
          type="button"
          className="pane-empty-tab-button"
          onClick={() => {
            openEmptyTabPalette(app, workspaceId, surfaceId);
          }}
        >
          Open in Tab{'…'}
        </button>
        {supportsBrowser && (
          <button
            type="button"
            className="pane-empty-tab-button"
            onClick={() => {
              registry.openBrowser(workspaceId, surfaceId);
            }}
          >
            Open Browser
          </button>
        )}
        {supportsSimulator && (
          <button
            type="button"
            className="pane-empty-tab-button"
            onClick={() => {
              registry.openSimulator(workspaceId, surfaceId);
            }}
          >
            Open Simulator
          </button>
        )}
      </div>
    </div>
  );
}

/** Covers the content while a tab is dragged: the centre appends, an edge splits (tabDrag.ts). */
function PaneDropOverlay({
  workspaceId,
  leafId,
  registry,
}: {
  workspaceId: string;
  leafId: number;
  registry: WorkspaceRegistry;
}) {
  const dragging = useTabDrag((state) => state.surfaceId !== null);
  const [zone, setZone] = useState<PaneDropZone | null>(null);
  if (!dragging) return null;

  const zoneOf = (event: DragEvent<HTMLDivElement>): PaneDropZone => {
    const rect = event.currentTarget.getBoundingClientRect();
    return dropZoneAt(event.clientX - rect.left, event.clientY - rect.top, rect.width, rect.height);
  };

  return (
    <div
      className="pane-drop-overlay"
      data-testid="pane-drop-overlay"
      data-leaf-id={leafId}
      data-zone={zone ?? undefined}
      onDragEnter={(event) => {
        if (!isTabDrag(event.dataTransfer)) return;
        event.preventDefault();
        setZone(zoneOf(event));
      }}
      onDragOver={(event) => {
        if (!isTabDrag(event.dataTransfer)) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = 'move';
        const next = zoneOf(event);
        if (next !== zone) setZone(next);
      }}
      onDragLeave={() => {
        setZone(null);
      }}
      onDrop={(event) => {
        const where = zoneOf(event);
        setZone(null);
        useTabDrag.getState().end();
        const surfaceId = droppedSurfaceId(event.dataTransfer);
        if (surfaceId === null) return;
        event.preventDefault();
        if (where === 'center') registry.moveTab(workspaceId, surfaceId, leafId);
        else registry.dropTabOnEdge(workspaceId, surfaceId, leafId, where);
      }}
    >
      {zone !== null && <div className="pane-drop-indicator" data-zone={zone} />}
    </div>
  );
}
