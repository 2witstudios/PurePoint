// Workspace commands an agent sends through the daemon (`pu workspace`, `pu pane`, `pu tab`,
// `pu browser show`): each one is applied to a project's workspaces and answered with what
// changed and the workspace as it now is. The same rules and wording as the macOS app's
// WorkspaceRegistry, so an agent reads the same answer from either app.
//
// Pure: `runWorkspaceCommand` computes the changed workspace and the answer's outcome and
// message; `WorkspaceRegistry.applyWorkspaceCommand` commits the change and adds the snapshot.
//
// Agents never move the person: no command except `focus_pane` changes which pane has
// keyboard focus, and none changes which workspace is on screen.

import {
  allLeafIds,
  canSplit,
  findAdjacentLeaf,
  type PaneAxis,
  type PaneSplitNode,
} from '../model/paneSplit';
import {
  agentContent,
  breakTab,
  browserContent,
  closePane,
  closeTab,
  contentAgentId,
  focusAxisAndDirection,
  leafIdOfSurface,
  moveTab,
  newTab,
  paneActiveTab,
  paneCount,
  primaryAgentId,
  simulatorContent,
  splitPane,
  surfaceById,
  tabCount,
  workspaceSurfaces,
  type Surface,
  type SurfaceContent,
  type Workspace,
} from '../model/workspace';
import type {
  PaneSide,
  PaneSnapshot,
  TabSnapshot,
  WorkspaceCommand,
  WorkspaceOutcome,
  WorkspaceSnapshot,
  WorkspaceSummary,
} from '../protocol';
import { simTabTitle } from '../model/sim';

/** A split may not leave a pane narrower than this (side by side). */
export const MIN_PANE_WIDTH = 480;
/** A split may not leave a pane shorter than this (stacked). */
export const MIN_PANE_HEIGHT = 240;
/** An agent may not split a workspace that already has this many panes. */
export const MAX_AGENT_PANES = 3;

/** A workspace command as the daemon hands it over (`workspace_event`). */
export interface WorkspaceRequest {
  readonly caller: string | null;
  readonly workspace: string | null;
  readonly command: WorkspaceCommand;
}

export interface WorkspaceCommandEnv {
  /** The project's workspaces, in sidebar order. */
  readonly workspaces: readonly Workspace[];
  /** The workspace on screen (any project's), or null. */
  readonly activeWorkspaceId: string | null;
  /** The on-screen workspace's name when it belongs to another project. */
  readonly activeWorkspaceName: string | null;
  /** An agent's display name, or null when the app does not know the agent. */
  readonly agentName: (agentId: string) => string | null;
  /** The agent is running in this project (only those can be opened in a tab). */
  readonly isLive: (agentId: string) => boolean;
  /** The size of the area workspaces are shown in, in points; null when unknown. */
  readonly viewport: { readonly width: number; readonly height: number } | null;
  readonly now: number;
  /** A person drives this simulator now: nothing an agent shows may cover it. */
  readonly simDriven?: (simId: string) => boolean;
  /** This simulator's pane lost its stream; showing it again connects to it again. */
  readonly simEnded?: (simId: string) => boolean;
}

export interface WorkspaceCommandResult {
  readonly outcome: WorkspaceOutcome;
  readonly message: string;
  /** The workspace the command acted on; null when none resolved. */
  readonly workspaceId: string | null;
  /** The workspace after the change; null when nothing changed. */
  readonly next: Workspace | null;
  /** Tabs the change removed (closing them, or their pane). */
  readonly removed: readonly number[];
  /** An agent now shown in a new tab: it must leave any other tab still claiming it. */
  readonly bind: { readonly agentId: string; readonly surfaceId: number } | null;
  /** The simulator tab an agent asked to show: its pane attaches again if its stream ended. */
  readonly shownSim?: number | null;
}

// MARK: - Geometry

interface Rect {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/** Each pane's region as fractions of the workspace. */
export function paneRects(root: PaneSplitNode): Map<number, Rect> {
  const rects = new Map<number, Rect>();
  const visit = (node: PaneSplitNode, rect: Rect): void => {
    if (node.type === 'leaf') {
      rects.set(node.id, rect);
      return;
    }
    if (node.axis === 'vertical') {
      const first = rect.width * node.ratio;
      visit(node.first, { ...rect, width: first });
      visit(node.second, { ...rect, x: rect.x + first, width: rect.width - first });
    } else {
      const first = rect.height * node.ratio;
      visit(node.first, { ...rect, height: first });
      visit(node.second, { ...rect, y: rect.y + first, height: rect.height - first });
    }
  };
  visit(root, { x: 0, y: 0, width: 1, height: 1 });
  return rects;
}

const EPSILON = 1e-6;

/** Pane IDs in reading order: top to bottom, then left to right. */
export function readingOrder(root: PaneSplitNode): number[] {
  const rects = paneRects(root);
  return allLeafIds(root).sort((a, b) => {
    const ra = rects.get(a);
    const rb = rects.get(b);
    if (ra === undefined || rb === undefined) return 0;
    if (Math.abs(ra.y - rb.y) > EPSILON) return ra.y - rb.y;
    return ra.x - rb.x;
  });
}

function axisOf(side: PaneSide): PaneAxis {
  return side === 'below' ? 'horizontal' : 'vertical';
}

function sideWords(side: PaneSide): string {
  return side === 'below' ? 'below' : 'to the right';
}

/** Why an agent may not split `leafId` on `side`, or null when it may. */
function splitRefusal(
  workspace: Workspace,
  leafId: number,
  side: PaneSide,
  env: WorkspaceCommandEnv,
): string | null {
  const panes = paneCount(workspace);
  if (panes >= MAX_AGENT_PANES) {
    return `This workspace already has ${String(panes)} panes; open a tab in one of them instead.`;
  }
  if (!canSplit(workspace.root)) return noRoom(leafId);
  const rect = paneRects(workspace.root).get(leafId);
  if (env.viewport === null || rect === undefined) return null;
  // Compare the exact size; only the message shows it in whole points.
  if (side === 'below') {
    const height = (rect.height * env.viewport.height) / 2;
    if (height < MIN_PANE_HEIGHT) {
      return `Splitting p${String(leafId)} would leave panes ${String(Math.floor(height))}pt tall, under the ${String(MIN_PANE_HEIGHT)}pt minimum; open a tab in p${String(leafId)} instead.`;
    }
    return null;
  }
  const width = (rect.width * env.viewport.width) / 2;
  if (width < MIN_PANE_WIDTH) {
    return `Splitting p${String(leafId)} would leave panes ${String(Math.floor(width))}pt wide, under the ${String(MIN_PANE_WIDTH)}pt minimum; open a tab in p${String(leafId)} instead.`;
  }
  return null;
}

/** The answer when the pane tree can take no more panes. */
function noRoom(leafId: number): string {
  return `This workspace has no room for another pane; open a tab in p${String(leafId)} instead.`;
}

// MARK: - Names

/**
 * The workspace's sidebar title (`workspaceRenderState`, macOS `SidebarRenderState.workspace`):
 * its first agent's name, else that agent's id, else its first file's name, else its id.
 */
export function workspaceName(
  workspace: Workspace,
  agentName: (agentId: string) => string | null,
): string {
  const agentId = primaryAgentId(workspace);
  if (agentId !== null) return agentName(agentId) ?? agentId;
  const file = workspaceSurfaces(workspace)
    .map(({ surface }) => surface.content)
    .find((content) => content.kind === 'file');
  if (file !== undefined) return file.path === null ? 'Files' : baseName(file.path);
  return workspace.id;
}

function baseName(path: string): string {
  const parts = path.split(/[\\/]/).filter((part) => part !== '');
  return parts.at(-1) ?? path;
}

function tabSnapshot(
  surface: Surface,
  shown: boolean,
  agentName: (agentId: string) => string | null,
): TabSnapshot {
  const base = {
    id: surface.id,
    shown,
    agent_id: null,
    url: null,
    path: null,
    sim_id: null,
    opened_by: surface.openedBy ?? null,
    opened_at_ms: surface.openedAtMs ?? null,
  };
  const { content } = surface;
  switch (content.kind) {
    case 'agent':
      return {
        ...base,
        content: 'agent',
        title: agentName(content.agentId) ?? content.agentId,
        agent_id: content.agentId,
      };
    case 'browser':
      return { ...base, content: 'page', title: content.url ?? 'Page', url: content.url };
    case 'simulator':
      return {
        ...base,
        content: 'simulator',
        title: simTabTitle(content.simName),
        sim_id: content.simId,
      };
    case 'file':
      return {
        ...base,
        content: 'file',
        title: content.path === null ? 'Files' : baseName(content.path),
        path: content.path,
      };
    case 'empty':
      return { ...base, content: 'empty', title: 'Empty' };
  }
}

/** The workspace as an agent reads it. */
export function workspaceSnapshot(
  workspace: Workspace,
  env: WorkspaceCommandEnv,
): WorkspaceSnapshot {
  const rects = paneRects(workspace.root);
  const onScreen = env.activeWorkspaceId === workspace.id;
  let personIn: string | null = null;
  if (!onScreen && env.activeWorkspaceId !== null) {
    const active = env.workspaces.find((candidate) => candidate.id === env.activeWorkspaceId);
    personIn =
      active === undefined ? env.activeWorkspaceName : workspaceName(active, env.agentName);
  }
  const panes: PaneSnapshot[] = readingOrder(workspace.root).map((leafId) => {
    const rect = rects.get(leafId) ?? { x: 0, y: 0, width: 1, height: 1 };
    const pane = workspace.panes[leafId];
    const shownId = pane === undefined ? null : (paneActiveTab(pane)?.id ?? null);
    return {
      id: leafId,
      x: rect.x,
      y: rect.y,
      width: rect.width,
      height: rect.height,
      focused: leafId === workspace.focusedLeafId,
      tabs: (pane?.tabs ?? []).map((tab) => tabSnapshot(tab, tab.id === shownId, env.agentName)),
    };
  });
  return {
    id: workspace.id,
    name: workspaceName(workspace, env.agentName),
    on_screen: onScreen,
    person_in: personIn,
    panes,
  };
}

export function workspaceSummary(workspace: Workspace, env: WorkspaceCommandEnv): WorkspaceSummary {
  return {
    id: workspace.id,
    name: workspaceName(workspace, env.agentName),
    on_screen: env.activeWorkspaceId === workspace.id,
    panes: paneCount(workspace),
    tabs: tabCount(workspace),
  };
}

// MARK: - Helpers

function pane(id: number): string {
  return `p${String(id)}`;
}

function tab(id: number): string {
  return `t${String(id)}`;
}

/** `workspace` with the person's focus put back where it was, if that pane still exists. */
function keepingFocus(before: Workspace, after: Workspace): Workspace {
  if (after.focusedLeafId === before.focusedLeafId) return after;
  if (after.panes[before.focusedLeafId] === undefined) return after;
  return { ...after, focusedLeafId: before.focusedLeafId };
}

/** Record who opened a tab and when. */
function stamped(
  workspace: Workspace,
  surfaceId: number,
  openedBy: string | null,
  now: number,
): Workspace {
  const leafId = leafIdOfSurface(workspace, surfaceId);
  const target = leafId === null ? undefined : workspace.panes[leafId];
  if (leafId === null || target === undefined) return workspace;
  const tabs = target.tabs.map((surface): Surface => {
    if (surface.id !== surfaceId) return surface;
    const opener = openedBy === null ? {} : { openedBy };
    return { id: surface.id, content: surface.content, ...opener, openedAtMs: now };
  });
  return { ...workspace, panes: { ...workspace.panes, [leafId]: { ...target, tabs } } };
}

/** Show a tab in its pane without moving focus. */
function shownInPane(workspace: Workspace, surfaceId: number): Workspace {
  const leafId = leafIdOfSurface(workspace, surfaceId);
  const target = leafId === null ? undefined : workspace.panes[leafId];
  if (leafId === null || target === undefined) return workspace;
  return {
    ...workspace,
    panes: { ...workspace.panes, [leafId]: { ...target, activeTabId: surfaceId } },
  };
}

/** Add a tab after the pane's shown one; `select` shows it. Focus stays. */
function addedTab(
  workspace: Workspace,
  leafId: number,
  content: SurfaceContent,
  select: boolean,
): { workspace: Workspace; surfaceId: number | null } {
  const result = newTab(workspace, leafId, content);
  if (result.surfaceId === null) return result;
  let next = keepingFocus(workspace, result.workspace);
  if (!select) {
    const before = workspace.panes[leafId];
    if (before !== undefined) next = shownInPane(next, before.activeTabId);
  }
  return { workspace: next, surfaceId: result.surfaceId };
}

function plural(count: number, word: string): string {
  return `${String(count)} ${word}${count === 1 ? '' : 's'}`;
}

interface Resolved {
  readonly workspace: Workspace;
  /** The pane holding the caller's chat, if the caller has one here. */
  readonly callerPane: number | null;
}

function resolve(
  env: WorkspaceCommandEnv,
  request: WorkspaceRequest,
): Resolved | { readonly missing: string } {
  const { caller } = request;
  const holdsCaller = (workspace: Workspace): boolean =>
    caller !== null &&
    workspaceSurfaces(workspace).some(({ surface }) => contentAgentId(surface.content) === caller);
  let workspace: Workspace | undefined;
  if (request.workspace !== null) {
    workspace = env.workspaces.find((candidate) => candidate.id === request.workspace);
    if (workspace === undefined) return { missing: `No workspace ${request.workspace}.` };
  } else {
    workspace =
      env.workspaces.find(holdsCaller) ??
      env.workspaces.find((candidate) => candidate.id === env.activeWorkspaceId);
    if (workspace === undefined) {
      return {
        missing: 'No workspace of this project is on screen; name one with its id.',
      };
    }
  }
  const callerTab = workspaceSurfaces(workspace).find(
    ({ surface }) => caller !== null && contentAgentId(surface.content) === caller,
  );
  return { workspace, callerPane: callerTab?.leafId ?? null };
}

// MARK: - Commands

/** Apply `request` to the project's workspaces (see the module comment). */
export function runWorkspaceCommand(
  env: WorkspaceCommandEnv,
  request: WorkspaceRequest,
): WorkspaceCommandResult {
  const resolved = resolve(env, request);
  if ('missing' in resolved) {
    return {
      outcome: 'not_found',
      message: resolved.missing,
      workspaceId: null,
      next: null,
      removed: [],
      bind: null,
    };
  }
  const { workspace } = resolved;
  const name = workspaceName(workspace, env.agentName);
  const callerPane = resolved.callerPane ?? workspace.focusedLeafId;
  const done = (
    outcome: WorkspaceOutcome,
    message: string,
    next: Workspace | null = null,
    extra: Partial<Pick<WorkspaceCommandResult, 'removed' | 'bind'>> = {},
  ): WorkspaceCommandResult => ({
    outcome,
    message,
    workspaceId: workspace.id,
    next,
    removed: extra.removed ?? [],
    bind: extra.bind ?? null,
  });
  const noPane = (id: number): WorkspaceCommandResult =>
    done('not_found', `No pane ${pane(id)} in ${name}.`);
  const noTab = (id: number): WorkspaceCommandResult =>
    done('not_found', `No tab ${tab(id)} in ${name}.`);
  const hasPane = (id: number): boolean => workspace.panes[id] !== undefined;
  const { command } = request;

  switch (command.action) {
    case 'snapshot':
      return done('unchanged', '');

    case 'split_pane': {
      const target = command.pane ?? callerPane;
      if (!hasPane(target)) return noPane(target);
      const side = command.side ?? 'right';
      const refusal = splitRefusal(workspace, target, side, env);
      if (refusal !== null) return done('refused', refusal);
      const result = splitPane(workspace, target, axisOf(side));
      const created = result.leafId === null ? undefined : result.workspace.panes[result.leafId];
      if (result.leafId === null || created === undefined) return done('refused', noRoom(target));
      const where = side === 'below' ? 'below' : 'to the right';
      return done(
        'applied',
        `Split ${pane(target)}; new empty pane ${pane(result.leafId)} is ${where}.`,
        stamped(
          keepingFocus(workspace, result.workspace),
          created.activeTabId,
          request.caller,
          env.now,
        ),
      );
    }

    case 'close_pane': {
      const target = workspace.panes[command.pane];
      if (target === undefined) return noPane(command.pane);
      if (paneCount(workspace) === 1) {
        return done('refused', `${pane(command.pane)} is the only pane; close its tabs instead.`);
      }
      const agentTab = target.tabs.find((surface) => contentAgentId(surface.content) !== null);
      const agentId = agentTab === undefined ? null : contentAgentId(agentTab.content);
      if (agentTab !== undefined && agentId !== null) {
        return done(
          'refused',
          `${pane(command.pane)} holds ${env.agentName(agentId) ?? agentId} (${tab(agentTab.id)}); closing it would stop that agent. Move that tab to another pane first.`,
        );
      }
      const result = closePane(workspace, command.pane);
      return done(
        'applied',
        `Closed ${pane(command.pane)} and its ${plural(target.tabs.length, 'tab')}.`,
        keepingFocus(workspace, result.workspace),
        { removed: target.tabs.map((surface) => surface.id) },
      );
    }

    case 'focus_pane': {
      // A direction starts from the person's focused pane.
      const hasDirection = command.direction !== null && command.direction !== undefined;
      const origin = hasDirection ? workspace.focusedLeafId : (command.pane ?? callerPane);
      if (!hasPane(origin)) return noPane(origin);
      let target = origin;
      if (command.direction !== null && command.direction !== undefined) {
        const [axis, forward] = focusAxisAndDirection(command.direction);
        const adjacent = findAdjacentLeaf(workspace.root, origin, axis, forward);
        if (adjacent === null) {
          return done('not_found', `No pane ${command.direction} of ${pane(origin)}.`);
        }
        target = adjacent;
      }
      if (target === workspace.focusedLeafId) {
        return done('unchanged', `${pane(target)} already has focus.`);
      }
      return done('applied', `Focused ${pane(target)}.`, { ...workspace, focusedLeafId: target });
    }

    case 'open_tab': {
      const target = command.pane ?? callerPane;
      if (!hasPane(target)) return noPane(target);
      const agentId = command.agent_id ?? null;
      let title = 'an empty tab';
      let content: SurfaceContent = { kind: 'empty' };
      if (agentId !== null) {
        if (!env.isLive(agentId)) return done('not_found', `No agent ${agentId}.`);
        title = env.agentName(agentId) ?? agentId;
        content = agentContent(agentId);
      }
      const newPane = command.new_pane ?? null;
      let next: Workspace;
      let surfaceId: number;
      let leafId: number;
      if (newPane !== null) {
        const refusal = splitRefusal(workspace, target, newPane, env);
        if (refusal !== null) return done('refused', refusal);
        const result = splitPane(workspace, target, axisOf(newPane), content);
        const created = result.leafId === null ? undefined : result.workspace.panes[result.leafId];
        if (result.leafId === null || created === undefined) return done('refused', noRoom(target));
        leafId = result.leafId;
        surfaceId = created.activeTabId;
        next = keepingFocus(workspace, result.workspace);
      } else {
        const result = addedTab(workspace, target, content, true);
        if (result.surfaceId === null) return noPane(target);
        leafId = target;
        surfaceId = result.surfaceId;
        next = result.workspace;
      }
      next = stamped(next, surfaceId, request.caller, env.now);
      const message =
        newPane === null
          ? `Opened ${title} as ${tab(surfaceId)} in ${pane(leafId)}.`
          : `Opened ${title} as ${tab(surfaceId)} in a new pane ${pane(leafId)} ${sideWords(newPane)}.`;
      return done('applied', message, next, {
        bind: agentId === null ? null : { agentId, surfaceId },
      });
    }

    case 'select_tab': {
      const leafId = leafIdOfSurface(workspace, command.tab);
      const target = leafId === null ? undefined : workspace.panes[leafId];
      if (leafId === null || target === undefined) return noTab(command.tab);
      if (paneActiveTab(target)?.id === command.tab) {
        return done('unchanged', `${tab(command.tab)} is already shown in ${pane(leafId)}.`);
      }
      return done(
        'applied',
        `Showing ${tab(command.tab)} in ${pane(leafId)}.`,
        shownInPane(workspace, command.tab),
      );
    }

    case 'move_tab': {
      const sourceLeaf = leafIdOfSurface(workspace, command.tab);
      if (sourceLeaf === null) return noTab(command.tab);
      const newPane = command.new_pane ?? null;
      if (newPane !== null) {
        const source = workspace.panes[sourceLeaf];
        if (source === undefined || source.tabs.length <= 1) {
          return done(
            'unchanged',
            `${tab(command.tab)} is the only tab in ${pane(sourceLeaf)}; it already has a pane of its own.`,
          );
        }
        const refusal = splitRefusal(workspace, sourceLeaf, newPane, env);
        if (refusal !== null) return done('refused', refusal);
        const result = breakTab(workspace, command.tab, axisOf(newPane));
        if (result.leafId === null) return done('refused', noRoom(sourceLeaf));
        return done(
          'applied',
          `Moved ${tab(command.tab)} to a new pane ${pane(result.leafId)} ${sideWords(newPane)}.`,
          keepingFocus(workspace, result.workspace),
        );
      }
      const toPane = command.to_pane ?? null;
      if (toPane === null) {
        return done('refused', `Name a pane to move ${tab(command.tab)} to, or a new pane.`);
      }
      if (!hasPane(toPane)) return noPane(toPane);
      const index =
        command.index === null || command.index === undefined ? null : command.index - 1;
      const moved = moveTab(workspace, command.tab, toPane, index);
      return done(
        'applied',
        `Moved ${tab(command.tab)} to ${pane(toPane)}.`,
        keepingFocus(workspace, moved),
      );
    }

    case 'close_tab': {
      const closing = surfaceById(workspace, command.tab);
      if (closing === null) return noTab(command.tab);
      const agentId = contentAgentId(closing.content);
      if (agentId !== null) {
        return done(
          'refused',
          `${tab(command.tab)} shows ${env.agentName(agentId) ?? agentId}; closing it would stop that agent.`,
        );
      }
      const result = closeTab(workspace, command.tab);
      return done(
        'applied',
        `Closed ${tab(command.tab)}.`,
        keepingFocus(workspace, result.workspace),
        {
          removed: [command.tab],
        },
      );
    }

    case 'show_page':
      return showBeside(
        workspace,
        name,
        resolved.callerPane,
        request.caller,
        PAGE(command.browser_tab),
        env,
        done,
      );

    case 'show_sim': {
      const result = showBeside(
        workspace,
        name,
        resolved.callerPane,
        request.caller,
        SIMULATOR(command.sim_id),
        env,
        done,
      );
      const after = result.next ?? workspace;
      const shownSim = workspaceSurfaces(after).find(
        ({ surface }) =>
          surface.content.kind === 'simulator' && surface.content.simId === command.sim_id,
      );
      return { ...result, shownSim: shownSim?.surface.id ?? null };
    }
  }
}

type Done = (
  outcome: WorkspaceOutcome,
  message: string,
  next?: Workspace | null,
) => WorkspaceCommandResult;

/** What an agent shows the person beside its chat: a page, or a simulator. */
interface Shown {
  /** "page", "simulator": what the answer calls it. */
  readonly noun: string;
  readonly content: SurfaceContent;
  /** A tab already showing it. */
  readonly isIt: (content: SurfaceContent) => boolean;
  /** A tab whose pane takes it as another tab: pages and simulators share one (APP-009). */
  readonly isKind: (content: SurfaceContent) => boolean;
  /** The simulator shown, whose ended stream showing it again restarts; null for a page. */
  readonly simId: string | null;
}

/** Pages and simulators an agent shows share one pane, as on the Mac (APP-009). */
const shownBeside = (content: SurfaceContent): boolean =>
  content.kind === 'browser' || content.kind === 'simulator';

const PAGE = (browserTab: string): Shown => ({
  noun: 'page',
  content: browserContent(browserTab, null),
  isIt: (content) => content.kind === 'browser' && content.tabId === browserTab,
  isKind: shownBeside,
  simId: null,
});

const SIMULATOR = (simId: string): Shown => ({
  noun: 'simulator',
  content: simulatorContent(simId, null),
  isIt: (content) => content.kind === 'simulator' && content.simId === simId,
  isKind: shownBeside,
  simId,
});

/** The placement rule for a page or simulator an agent shows the person. */
function showBeside(
  workspace: Workspace,
  name: string,
  callerPane: number | null,
  caller: string | null,
  shown: Shown,
  env: WorkspaceCommandEnv,
  done: Done,
): WorkspaceCommandResult {
  const order = readingOrder(workspace.root);
  const surfaces = workspaceSurfaces(workspace).sort(
    (a, b) => order.indexOf(a.leafId) - order.indexOf(b.leafId),
  );

  // Nothing an agent shows covers a simulator a person is driving: its tab goes in unselected.
  const covers = (leafId: number): boolean => {
    const showing = workspace.panes[leafId];
    const active = showing === undefined ? null : paneActiveTab(showing)?.content;
    return (
      active?.kind === 'simulator' &&
      active.simId !== null &&
      env.simDriven?.(active.simId) === true
    );
  };
  const behind = ', behind the simulator the person is driving. Ask them to look at it.';
  const reconnects = shown.simId !== null && env.simEnded?.(shown.simId) === true;

  // 1. Already open: bring it forward.
  const open = surfaces.find(({ surface }) => shown.isIt(surface.content));
  if (open !== undefined) {
    const shown = workspace.panes[open.leafId];
    const where = `Already open as ${tab(open.surface.id)} in ${pane(open.leafId)}`;
    if (shown !== undefined && paneActiveTab(shown)?.id === open.surface.id) {
      // Its pane attaches again (`shownSim`): the stream had ended.
      if (reconnects) return done('applied', `${where}; connected to it again.`);
      return done('unchanged', `${where}.`);
    }
    if (covers(open.leafId)) return done('unchanged', `${where}${behind}`);
    return done(
      'applied',
      `${where}; brought it forward${reconnects ? ' and connected to it again' : ''}.`,
      shownInPane(workspace, open.surface.id),
    );
  }

  const page = shown.content;
  const noun = shown.noun;

  // 2. A pane already showing this agent's pages or simulators (any, without an agent), other
  // than the chat's own: one put beside the chat must not later be selected over it.
  const pages = surfaces.find(
    ({ leafId, surface }) =>
      leafId !== callerPane &&
      shown.isKind(surface.content) &&
      (caller === null || surface.openedBy === caller),
  );
  if (pages !== undefined) {
    const hidden = covers(pages.leafId);
    const result = addedTab(workspace, pages.leafId, page, !hidden);
    if (result.surfaceId !== null) {
      const opened = `Opened the ${noun} as ${tab(result.surfaceId)} in ${pane(pages.leafId)}`;
      return done(
        'applied',
        hidden ? `${opened}${behind}` : `${opened}, beside your other ${noun}s.`,
        stamped(result.workspace, result.surfaceId, caller, env.now),
      );
    }
  }

  // 3. Room beside the chat: a new pane to its right.
  const anchor = callerPane ?? workspace.focusedLeafId;
  if (splitRefusal(workspace, anchor, 'right', env) === null) {
    const result = splitPane(workspace, anchor, 'vertical', page);
    const created = result.leafId === null ? undefined : result.workspace.panes[result.leafId];
    if (result.leafId !== null && created !== undefined) {
      const beside = callerPane === null ? pane(anchor) : 'your chat';
      return done(
        'applied',
        `Opened the ${noun} as ${tab(created.activeTabId)} in a new pane ${pane(result.leafId)} to the right of ${beside}.`,
        stamped(keepingFocus(workspace, result.workspace), created.activeTabId, caller, env.now),
      );
    }
  }

  // 4. No room: a tab beside the chat, left unselected so the chat's pane keeps what it shows.
  const besideChat = callerPane !== null;
  const hidden = !besideChat && covers(anchor);
  const result = addedTab(workspace, anchor, page, !besideChat && !hidden);
  if (result.surfaceId === null) return done('not_found', `No pane ${pane(anchor)} in ${name}.`);
  const message = hidden
    ? `Opened the ${noun} as ${tab(result.surfaceId)} in ${pane(anchor)}${behind}`
    : !besideChat
      ? `Opened the ${noun} as ${tab(result.surfaceId)} in ${pane(anchor)}.`
      : `Opened the ${noun} as ${tab(result.surfaceId)} in ${pane(anchor)}, beside your chat; there is no room for another pane. Ask the person to look at it, or select it with \`pu tab select ${tab(result.surfaceId)}\`.`;
  return done('applied', message, stamped(result.workspace, result.surfaceId, caller, env.now));
}
