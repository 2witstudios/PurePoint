// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineModel.swift (WIN-6.5),
// plus the active-project routing from `AppState.updateActiveProject` that its selection drives.
//
// The sidebar outline's platform-free model: what the tree holds, which rows are open and what a
// row's selection means. The view only draws it. Menus live in `sidebarMenu.ts`.

import { type Workspace, isPointGuard, containersEqual, worktreeContainer } from './workspace.ts';
import { isAgentAlive } from './workspaceModel.ts';
import {
  type MachineConnectionState,
  type MachineSnapshot,
  type ProjectSnapshot,
  type SidebarNode,
  type SidebarSelection,
  isExpandable,
  rowKey,
  machineReportsCompleteProjects,
  attentionLabels,
  projectName,
  workspaceRenderState,
  type WorkspaceRenderState,
  projectIsRemote,
  checkoutNodes,
  legacyMachineKey,
  projectGroupNodeId,
  projectGroupRowKey,
} from './sidebarItem.ts';
import { divergenceNote, divergenceSummary, sharedBranches } from './checkoutDivergence.ts';
import {
  ALL_LOCATIONS,
  type CheckoutHealth,
  type CheckoutLocation,
  type ExpansionMigrationRow,
  type ProjectCheckout,
  type ProjectGroup,
  type ProjectIdentity,
  type SidebarLocationFilter,
  branchTitle,
  filteredGroups,
  groupPrimary,
  groupProjects,
  isReachable,
  localLocation,
  locationBadge,
  machineLocation,
  resolvedLocationFilter,
  unreachableReason,
} from './projectGroup.ts';

/** Workspaces by project key id (`registry.workspacesByProject`). */
export type WorkspacesByProject = Readonly<Record<string, readonly Workspace[] | undefined>>;

// MARK: - Render state

export { workspaceRenderState, type WorkspaceRenderState } from './sidebarItem.ts';

export interface WorktreeRenderState {
  readonly id: string;
  readonly branch: string;
  readonly parentWorktreeId: string | null;
  readonly agentCount: number;
  readonly liveAgentCount: number;
  readonly name: string;
  readonly workspaces: readonly WorkspaceRenderState[];
}

export interface ProjectRenderState {
  readonly name: string;
  readonly channelUnread: number;
  readonly isUnavailable: boolean;
  readonly layoutError: string | null;
  readonly worktreeMigrationRequired: boolean;
  readonly liveRootAgentCount: number;
  readonly projectRoot: string;
  /** Which project the checkout joins, and the branch its row is titled by. */
  readonly identity: ProjectIdentity | null;
  readonly rootWorkspaces: readonly WorkspaceRenderState[];
  readonly worktrees: readonly WorktreeRenderState[];
  /** Reaches the render state so a load that adds no rows still lets the tree be pruned. */
  readonly hasLoadedWorktrees: boolean;
}

export interface MachineRenderState {
  readonly home: ProjectRenderState | null;
  readonly isLocal: boolean;
  readonly sshHost: string;
  readonly id: string;
  readonly name: string;
  readonly state: MachineConnectionState;
  readonly statusText: string;
  readonly actionError: string | null;
  readonly isStartingDaemon: boolean;
  readonly hiddenRevision: number;
  readonly projects: readonly ProjectRenderState[];
  readonly hasLoadedProjects: boolean;
  readonly showsSnapshot: boolean;
  /** This computer's daemon, which greys the Local checkouts when it is stopped. */
  readonly localHealth: CheckoutHealth | null;
}

/**
 * Everything the rows show, compared (`structurallyEqual`) before a rebuild so an unchanged
 * refresh costs nothing.
 */
export interface SidebarRenderState {
  readonly activeWorkspaceId: string | null;
  readonly projects: readonly ProjectRenderState[];
  readonly machines: readonly MachineRenderState[];
  /** Project order by project ID, and the location filter: both reshape the tree. */
  readonly order: readonly string[];
  readonly filter: SidebarLocationFilter;
}

function projectRenderState(
  project: ProjectSnapshot,
  workspaces: readonly Workspace[],
  now: number,
): ProjectRenderState {
  return {
    name: projectName(project),
    channelUnread: project.channelUnread,
    isUnavailable: project.isUnavailable,
    layoutError: projectIsRemote(project) ? project.layoutError : null,
    worktreeMigrationRequired: project.worktreeMigrationRequired === true,
    liveRootAgentCount: project.rootAgents.filter(isAgentAlive).length,
    projectRoot: project.projectId,
    identity: project.identity ?? null,
    rootWorkspaces: workspaces
      .filter((workspace) => workspace.container.kind === 'projectRoot' && !isPointGuard(workspace))
      .map((workspace) => workspaceRenderState(workspace, project, now)),
    worktrees: project.worktrees.map((worktree) => {
      const container = worktreeContainer(worktree.id);
      return {
        id: worktree.id,
        branch: worktree.branch,
        parentWorktreeId: worktree.parentWorktreeId,
        name: worktree.name,
        liveAgentCount: worktree.agents.filter(isAgentAlive).length,
        agentCount: worktree.agents.length,
        workspaces: workspaces
          .filter((workspace) => containersEqual(workspace.container, container))
          .map((workspace) => workspaceRenderState(workspace, project, now)),
      };
    }),
    hasLoadedWorktrees: project.hasLoadedWorktrees,
  };
}

export function makeSidebarRenderState(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
  workspacesByProject: WorkspacesByProject,
  activeWorkspaceId: string | null,
  now = Date.now(),
  order: readonly string[] = [],
  filter: SidebarLocationFilter = ALL_LOCATIONS,
): SidebarRenderState {
  const render = (project: ProjectSnapshot) =>
    projectRenderState(project, workspacesByProject[project.projectId] ?? [], now);
  return {
    activeWorkspaceId,
    order,
    filter,
    projects: projects.map(render),
    machines: machines.map((machine) => ({
      id: machine.id,
      name: machine.name,
      isLocal: machine.isLocal === true,
      home: machine.home == null ? null : render(machine.home),
      sshHost: machine.sshHost,
      state: machine.state,
      statusText: machine.statusText,
      actionError: machine.actionError,
      isStartingDaemon: machine.isStartingDaemon,
      hiddenRevision: machine.hiddenCountRevision,
      projects: machine.projects.map(render),
      hasLoadedProjects: machine.hasLoadedProjects,
      showsSnapshot: machine.showsSnapshot === true,
      localHealth: machine.localHealth ?? null,
    })),
  };
}

// MARK: - Tree

/** The name this computer goes by in the tree when no local machine snapshot names it. */
const THIS_COMPUTER = 'This computer';

/** The name this computer's machine row and Local checkouts go by on Windows. */
export const LOCAL_COMPUTER_NAME = 'Windows';

/**
 * Every checkout the sidebar shows, where it lives: local projects, then each computer's. The
 * local ones take the local machine snapshot's location when there is one, else `localHealth`.
 */
export function projectCheckouts(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
  localHealth?: CheckoutHealth,
): ProjectCheckout[] {
  const localMachine = machines.find((machine) => machine.isLocal === true);
  const local =
    localMachine === undefined
      ? localLocation(THIS_COMPUTER, localHealth)
      : machineLocation(localMachine);
  return [
    ...projects.map((project) => ({ project, location: local })),
    ...machines.flatMap((machine) => {
      const location = machineLocation(machine);
      return machine.projects.map((project) => ({ project, location }));
    }),
  ];
}

/** The sidebar's projects, one per project ID, in this client's order. */
export function sidebarProjectGroups(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
  order: readonly string[] = [],
  localHealth?: CheckoutHealth,
): ProjectGroup[] {
  return groupProjects(projectCheckouts(projects, machines, localHealth), order);
}

/** Where a checkout row lives, as one key per computer. */
function locationKey(location: CheckoutLocation | null | undefined): string {
  return location?.machineId?.toLowerCase() ?? 'local';
}

/** The branch a checkout row is on: a main checkout's current branch, or a worktree's. */
function rowBranch(node: SidebarNode): string | null {
  if (node.kind === 'project') return node.project.identity?.currentBranch ?? null;
  if (node.kind === 'worktree') return node.worktree.branch;
  return null;
}

/** Every main checkout and worktree row, nested ones included. */
function checkoutRows(nodes: readonly SidebarNode[]): SidebarNode[] {
  return nodes.flatMap((node) =>
    node.kind === 'project' || node.kind === 'worktree'
      ? [node, ...checkoutRows(node.children)]
      : [],
  );
}

/** The branches checked out on more than one computer among `rows` (MESH-ONE). */
export function branchesOnSeveralComputers(rows: readonly SidebarNode[]): Set<string> {
  const computers = new Map<string, Set<string>>();
  for (const row of checkoutRows(rows)) {
    const branch = rowBranch(row);
    if (branch === null) continue;
    const seen = computers.get(branch) ?? new Set<string>();
    seen.add(locationKey(row.location));
    computers.set(branch, seen);
  }
  return new Set([...computers].flatMap(([branch, seen]) => (seen.size > 1 ? [branch] : [])));
}

/** `nodes` with the rows on one of `branches` marked to show their computer's name. */
function markingLocations(
  nodes: readonly SidebarNode[],
  branches: ReadonlySet<string>,
): SidebarNode[] {
  return nodes.map((node) => {
    if (node.kind !== 'project' && node.kind !== 'worktree') return node;
    const branch = rowBranch(node);
    const children = markingLocations(node.children, branches);
    return branch !== null && branches.has(branch)
      ? { ...node, children, showsLocation: true }
      : { ...node, children };
  });
}

/**
 * A project row: its main checkouts (Local first, then by computer name), then each checkout's
 * worktrees in the same location order, so the same branch at two locations is two rows with Local
 * first (D-H19). Only those rows name their computer (MESH-ONE).
 */
export function projectGroupNode(
  group: ProjectGroup,
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
): SidebarNode {
  const mains: SidebarNode[] = [];
  const worktrees: SidebarNode[] = [];
  const shared = sharedBranches(group.checkouts.map((checkout) => checkout.project.identity));
  for (const checkout of group.checkouts) {
    const rows = checkoutNodes(
      checkout.project,
      workspacesByProject[checkout.project.projectId] ?? [],
      checkout.location,
      now,
    );
    const branch = checkout.project.identity?.currentBranch ?? null;
    mains.push(
      branch !== null && shared.has(branch) && rows.main.kind === 'project'
        ? { ...rows.main, sharesBranch: true }
        : rows.main,
    );
    worktrees.push(...rows.worktrees);
  }
  const children = [...mains, ...worktrees];
  return {
    kind: 'projectGroup',
    group,
    id: projectGroupNodeId(group.id),
    rowKey: projectGroupRowKey(group.id),
    children: markingLocations(children, branchesOnSeveralComputers(children)),
    // The machine-first tree's project row for each checkout: closing it closed the project.
    legacyRowKeys: group.checkouts.map((checkout) =>
      rowKey('project', checkout.project.projectId, legacyMachineKey(checkout.location)),
    ),
  };
}

/**
 * The project-first tree (D-H18, D-H19): one row per project, holding one row per checkout — each
 * main checkout by its branch, each worktree by its branch. Machines are not a level of the tree,
 * and the tree has no Computers section: a computer's Home is opened from Settings › Devices
 * (MESH-ONE).
 */
export function buildSidebarTree(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
  order: readonly string[] = [],
  filter: SidebarLocationFilter = ALL_LOCATIONS,
): SidebarNode[] {
  const allGroups = sidebarProjectGroups(projects, machines, order);
  const remoteIds = machines.filter((machine) => machine.isLocal !== true).map((m) => m.id);
  const shown = filteredGroups(allGroups, resolvedLocationFilter(filter, remoteIds));
  const nodes = shown.map((group) => projectGroupNode(group, workspacesByProject, now));
  if (allGroups.length === 0) {
    nodes.push({
      kind: 'addProjectPrompt',
      id: 'add-project',
      rowKey: rowKey('prompt', 'add-project'),
      children: [],
    });
  }
  const home = homeGroupNode(machines, workspacesByProject, now);
  if (home !== null) nodes.push(home);
  return nodes;
}

/**
 * The Home group (MESH-ONE): every computer's running Home sessions, this computer's first, as
 * ordinary agent and terminal rows. Shown while any is running, and while this computer has its
 * Home, whose + starts one there. Sessions name their computer when two computers run some.
 */
export function homeGroupNode(
  machines: readonly MachineSnapshot[],
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
): SidebarNode | null {
  const key = rowKey('home', 'all');
  const ordered = [
    ...machines.filter((machine) => machine.isLocal === true),
    ...machines.filter((machine) => machine.isLocal !== true),
  ];
  const homes: ProjectSnapshot[] = [];
  const sessions: SidebarNode[][] = [];
  for (const machine of ordered) {
    const home = machine.home;
    if (home == null) continue;
    homes.push(home);
    const rows = checkoutNodes(
      home,
      workspacesByProject[home.projectId] ?? [],
      machineLocation(machine),
      now,
    ).main.children.map((child) => ({ ...child, rowKey: rowKey('workspace', child.id, key) }));
    if (rows.length > 0) sessions.push(rows);
  }
  const canStart = machines.some((machine) => machine.isLocal === true && machine.home != null);
  if (sessions.length === 0 && !canStart) return null;
  const namesComputer = sessions.length > 1;
  return {
    kind: 'homeGroup',
    homes,
    canStart,
    id: 'home-group',
    rowKey: key,
    children: sessions.flat().map((row) => (namesComputer ? { ...row, showsLocation: true } : row)),
  };
}

/** Where a dropped project lands: the project ID it then sits before (null: the end). */
export interface ProjectDrop {
  readonly groupId: string;
  readonly before: string | null;
}

/**
 * Where a dragged project lands when dropped at `childIndex` among the top-level rows, or null when
 * the drop is not among the projects or would leave it where it is. Projects move whole, by
 * project ID; checkouts are ordered, not dragged.
 */
export function projectDrop(
  groupId: string,
  parent: SidebarNode | null,
  childIndex: number,
  roots: readonly SidebarNode[],
): ProjectDrop | null {
  if (parent !== null) return null;
  const end = roots.findIndex((node) => node.kind !== 'projectGroup');
  const groups = (end === -1 ? roots : roots.slice(0, end)).flatMap((node) =>
    node.kind === 'projectGroup' ? [node.group] : [],
  );
  const from = groups.findIndex((group) => group.id === groupId);
  if (childIndex < 0 || childIndex > groups.length || from === -1) return null;
  // `childIndex` counts the dragged row, which leaves its old place first.
  if (childIndex === from || childIndex === from + 1) return null;
  return { groupId, before: groups[childIndex]?.id ?? null };
}

/** The rows in the tree that were saved under other keys before projects had IDs. */
export function migrationRows(nodes: readonly SidebarNode[]): ExpansionMigrationRow[] {
  return nodes.flatMap((node) => [
    ...(node.legacyRowKeys === undefined || node.legacyRowKeys.length === 0
      ? []
      : [{ rowKey: node.rowKey, legacyRowKeys: node.legacyRowKeys }]),
    ...migrationRows(node.children),
  ]);
}

/**
 * Whether every row in the tree holds all the rows it will ever hold. False while a project has
 * yet to read its snapshot or a machine has yet to answer its inventory — an empty row in that
 * window is not evidence that nothing is under it, so nothing may be pruned on that basis.
 */
export function isSettled(nodes: readonly SidebarNode[]): boolean {
  return nodes.every((node) => {
    switch (node.kind) {
      case 'projectGroup':
        return isSettled(node.children);
      case 'project':
        return node.project.hasLoadedWorktrees && isSettled(node.children);
      case 'worktree':
      case 'workspace':
      case 'addProjectPrompt':
      case 'homeGroup':
        return true;
    }
  });
}

/**
 * Whether every computer has reported its project list: until one has, the checkouts it will
 * report are not in the tree yet, so their closed rows may not be pruned (an offline computer
 * keeps them for when it is back).
 */
export function machinesSettled(machines: readonly MachineSnapshot[]): boolean {
  return machines.every(
    (machine) => machine.isLocal === true || machineReportsCompleteProjects(machine),
  );
}

export interface SidebarExpansion {
  /** Rows to expand, parents before children. */
  readonly open: SidebarNode[];
  /** Every recorded-closed row still in the tree. */
  readonly closed: Set<string>;
}

/**
 * Which rows to open and which are closed, given the rows the user closed. A row inside a closed
 * row has no row of its own, so it is not opened, but it is still closed — that is what lets it
 * come back as it was when its parent opens again.
 */
export function sidebarExpansion(
  nodes: readonly SidebarNode[],
  closedRowKeys: ReadonlySet<string>,
  parentOpen = true,
): SidebarExpansion {
  const open: SidebarNode[] = [];
  const closed = new Set<string>();
  for (const node of nodes) {
    if (!isExpandable(node)) continue;
    const isClosed = closedRowKeys.has(node.rowKey);
    if (isClosed) {
      closed.add(node.rowKey);
    } else if (parentOpen) {
      open.push(node);
    }
    const below = sidebarExpansion(node.children, closedRowKeys, parentOpen && !isClosed);
    open.push(...below.open);
    for (const key of below.closed) closed.add(key);
  }
  return { open, closed };
}

/** The rows above a matching row, outermost first. Empty when it is top-level or absent. */
export function sidebarAncestors(
  matches: (node: SidebarNode) => boolean,
  nodes: readonly SidebarNode[],
): SidebarNode[] {
  const find = (level: readonly SidebarNode[], chain: SidebarNode[]): SidebarNode[] | null => {
    for (const node of level) {
      if (matches(node)) return chain;
      const found = find(node.children, [...chain, node]);
      if (found !== null) return found;
    }
    return null;
  };
  return find(nodes, []) ?? [];
}

/** Every checkout in the tree, in sidebar order. */
export function allSidebarProjects(nodes: readonly SidebarNode[]): ProjectSnapshot[] {
  return nodes.flatMap((node) => {
    switch (node.kind) {
      case 'projectGroup':
        return allSidebarProjects(node.children);
      case 'project':
        return [node.project];
      case 'homeGroup':
        return [...node.homes];
      default:
        return [];
    }
  });
}

/** The first worktree row with this id. */
export function worktreeNode(id: string, nodes: readonly SidebarNode[]): SidebarNode | null {
  for (const node of nodes) {
    if (node.kind === 'worktree' && node.worktree.id === id) return node;
    const found = worktreeNode(id, node.children);
    if (found !== null) return found;
  }
  return null;
}

/** The empty-state prompt cannot be selected. */
export function isSelectable(node: SidebarNode): boolean {
  return node.kind !== 'addProjectPrompt';
}

/** What selecting a row tells the rest of the app; null for rows that report nothing. */
export function selectionFor(node: SidebarNode): SidebarSelection | null {
  switch (node.kind) {
    case 'projectGroup': {
      // Pinned now: the row acts on this checkout until it is selected again.
      const checkout = groupPrimary(node.group)?.projectId;
      return checkout === undefined ? null : { kind: 'projectGroup', id: node.group.id, checkout };
    }
    case 'project':
      return { kind: 'project', id: node.project.projectId };
    case 'worktree':
      return { kind: 'worktree', id: node.worktree.id, projectId: node.projectId };
    case 'workspace':
      return { kind: 'workspace', id: node.workspace.id };
    case 'addProjectPrompt':
    case 'homeGroup':
      return null;
  }
}

/** The row id a selection addresses; null means no row should be selected. */
export function targetId(selection: SidebarSelection | null): string | null {
  if (selection === null || selection.kind === 'nav') return null;
  // A computer's Home has no row in the tree (MESH-ONE).
  if (selection.kind === 'environment') return null;
  if (selection.kind === 'projectGroup') return projectGroupNodeId(selection.id);
  return selection.id;
}

// MARK: - Active project routing (AppState.updateActiveProject)

/** The two `AppState` fields the sidebar selection drives. */
export interface ActiveProjectState {
  readonly activeProjectRoot: string | null;
  readonly activeSidebarSelection: SidebarSelection | null;
}

/**
 * What routing reads from `AppState`: every open project (local and machines'), and the
 * registry's workspaces by project key id.
 */
export interface ActiveProjectInputs {
  readonly projects: readonly ProjectSnapshot[];
  readonly workspacesByProject: WorkspacesByProject;
}

function projectRootForWorkspace(id: string, inputs: ActiveProjectInputs): string | null {
  for (const [root, workspaces] of Object.entries(inputs.workspacesByProject)) {
    if (workspaces?.some((workspace) => workspace.id === id) === true) return root;
  }
  return null;
}

/**
 * The state after the user selects `selection` in the sidebar. Workspace, worktree, channel and
 * project selections resolve to their owning project; nav and null selections, and ids that
 * resolve to nothing, keep the last-known project. A Point Guard workspace names no project.
 */
export function updateActiveProject(
  state: ActiveProjectState,
  selection: SidebarSelection | null,
  inputs: ActiveProjectInputs,
): ActiveProjectState {
  let activeProjectRoot = state.activeProjectRoot;
  switch (selection?.kind) {
    case 'workspace': {
      const root = isPointGuard({ id: selection.id })
        ? null
        : projectRootForWorkspace(selection.id, inputs);
      if (root !== null) activeProjectRoot = root;
      break;
    }
    case 'worktree': {
      const project =
        selection.projectId === undefined
          ? inputs.projects.find((candidate) =>
              candidate.worktrees.some((worktree) => worktree.id === selection.id),
            )
          : inputs.projects.find((candidate) => candidate.projectId === selection.projectId);
      if (project !== undefined) activeProjectRoot = project.projectId;
      break;
    }
    case 'project':
    case 'channel':
      activeProjectRoot = selection.id;
      break;
    case 'projectGroup':
      // A project row speaks through the checkout pinned when it was selected.
      activeProjectRoot = selection.checkout;
      break;
    case 'environment':
      activeProjectRoot = null;
      break;
    case 'nav':
    case undefined:
      break; // keep last known project
  }
  return { activeProjectRoot, activeSidebarSelection: selection };
}

/** The active root after a project opens: `root` only if no project is active yet. */
export function initializeActiveProjectIfNeeded(
  activeProjectRoot: string | null,
  root: string,
): string {
  return activeProjectRoot ?? root;
}

// MARK: - Row presentation

export type SidebarGlyph =
  | 'project'
  | 'worktree'
  | 'working'
  | 'attention'
  | 'error'
  | 'finished'
  | 'idle'
  | 'suspended'
  | 'stopped'
  | 'running'
  | 'unresolved'
  | 'document';

type SidebarNote = {
  readonly text: string;
  readonly tone: 'quiet' | 'accent' | 'error';
};

type SidebarCount = { readonly label: 'panes' | 'tabs'; readonly value: number };

/**
 * A checkout's trailing location badge: `Local`, or the computer's name (D-H12). Shown only on a
 * row whose branch is also checked out on another computer (MESH-ONE).
 */
export type SidebarBadge = {
  /** Every computer is a desktop or server today; providers (Sprite) bring a cloud icon. */
  readonly symbol: 'desktopcomputer';
  readonly text: string;
};

export type SidebarRowPresentation = {
  readonly title: string;
  readonly glyph: SidebarGlyph | null;
  readonly nameSize: number;
  readonly nameIsMedium: boolean;
  readonly notes: readonly SidebarNote[];
  readonly counts: readonly SidebarCount[];
  readonly unreadCount: number;
  readonly badge?: SidebarBadge;
  /** The row's computer cannot be reached: drawn greyed with its last-known state. */
  readonly isDimmed?: boolean;
  readonly warning?: string;
  readonly tooltip?: string;
  readonly accessibilityLabel: string;
};

export function projectIsProminent(hasChildren: boolean, unread: number): boolean {
  return hasChildren || unread > 0;
}

export function displayBranch(branch: string): string {
  return branch.startsWith('pu/') ? branch.slice(3) : branch;
}

export function hasDisclosure(node: SidebarNode): boolean {
  return isExpandable(node) && node.children.length > 0;
}

function attentionNote(signal: WorkspaceRenderState['signal']): SidebarNote | null {
  const text = attentionLabels.find((label) => label === signal?.label);
  return text === undefined ? null : { text, tone: text === 'Error' ? 'error' : 'accent' };
}

function workspaceGlyph(state: WorkspaceRenderState): SidebarGlyph {
  if (state.process === 'files') return 'document';
  switch (state.signal?.label) {
    case 'Permission':
    case 'Question':
      return 'attention';
    case 'Error':
      return 'error';
  }
  if (state.process === 'broken') return 'error';
  switch (state.signal?.label) {
    case 'Working':
      return 'working';
    case 'Finished':
      return 'finished';
    case 'Idle':
      return 'idle';
    case 'Suspended':
      return 'suspended';
    case 'Stopped':
      return 'stopped';
    default:
      return state.process === 'unresolved' ? 'unresolved' : 'running';
  }
}

function workspaceStatus(state: WorkspaceRenderState, glyph: SidebarGlyph): string {
  switch (glyph) {
    case 'document':
      return 'Files';
    case 'running':
      return 'Running';
    case 'unresolved':
      return 'Status unavailable';
    case 'error':
      return attentionNote(state.signal)?.text ?? 'Broken';
    default:
      return state.signal?.label ?? 'Running';
  }
}

function rowPresentation(
  title: string,
  glyph: SidebarGlyph | null,
  overrides: Partial<SidebarRowPresentation> = {},
): SidebarRowPresentation {
  return {
    title,
    glyph,
    nameSize: 12.5,
    nameIsMedium: false,
    notes: [],
    counts: [],
    unreadCount: 0,
    accessibilityLabel: title,
    ...overrides,
  };
}

export function workspacePresentation(state: WorkspaceRenderState): SidebarRowPresentation {
  const glyph = workspaceGlyph(state);
  const note = attentionNote(state.signal);
  const counts: SidebarCount[] = [];
  if (state.paneCount > 1) counts.push({ label: 'panes', value: state.paneCount });
  if (state.tabCount > state.paneCount) counts.push({ label: 'tabs', value: state.tabCount });
  const detail = state.signal?.detail;
  const description = [
    state.title,
    workspaceStatus(state, glyph),
    ...(detail ? [detail] : []),
    ...counts.map(({ label, value }) => `${String(value)} ${label}`),
  ].join(', ');
  return rowPresentation(state.title, glyph, {
    notes: note === null ? [] : [note],
    counts,
    tooltip: description,
    accessibilityLabel: description,
  });
}

function presentProjectGroup(
  group: ProjectGroup,
  hasChildren: boolean,
  isExpanded: boolean,
): SidebarRowPresentation {
  const unreadCount = group.checkouts.reduce(
    (sum, checkout) => sum + checkout.project.channelUnread,
    0,
  );
  // Closed, the project row stands in for its checkouts' channel badges; open, each shows its own.
  const badgeCount = isExpanded ? 0 : unreadCount;
  const prominent = projectIsProminent(hasChildren, unreadCount);
  // A repository with no identifying remote (D-H16); its menu offers Publish… (MESH-PROJ.3).
  const noRemote =
    group.remoteKey === null &&
    group.checkouts.some((checkout) => checkout.project.identity?.projectId != null);
  const count = group.checkouts.length;
  // "No remote" only when a daemon reported the identity; an older one reports none.
  const tooltip = group.remoteKey ?? (noRemote ? 'No remote' : null);
  const row = rowPresentation(group.name, 'project', {
    unreadCount: badgeCount,
    nameSize: 13,
    nameIsMedium: prominent,
    notes: noRemote ? [{ text: 'No remote', tone: 'quiet' }] : [],
    ...(tooltip === null ? {} : { tooltip }),
    accessibilityLabel:
      group.name +
      ', project' +
      (noRemote ? ', no remote' : '') +
      (count > 1 ? `, ${String(count)} checkouts` : '') +
      (unreadCount > 0 ? `, ${String(unreadCount)} unread channel messages` : ''),
  });
  // No checkout can be reached: the project is greyed like its rows, and says why.
  const reachable = group.checkouts.some((checkout) => isReachable(checkout.location));
  return reachable ? row : withHealth(row, group.checkouts[0]?.location ?? null);
}

function presentProject(
  project: ProjectSnapshot,
  badge: CheckoutLocation | null,
  sharesBranch = false,
): SidebarRowPresentation {
  const title = branchTitle(project.identity) ?? projectName(project);
  const unreadCount = project.channelUnread;
  const layoutError = projectIsRemote(project) ? project.layoutError : null;
  const migration = 'Worktree migration required';
  const unread = unreadCount > 0 ? `, ${String(unreadCount)} unread channel messages` : '';
  const details = project.isUnavailable
    ? 'unavailable'
    : project.worktreeMigrationRequired === true
      ? migration
      : layoutError;
  const identityError = project.identity?.gitIdentityError ?? null;
  const rootTooltip =
    project.projectRoot +
    (identityError === null ? '' : '\nGit identity unavailable: ' + identityError);
  const status = project.isUnavailable
    ? {
        notes: [{ text: 'Unavailable', tone: 'quiet' }] as const,
        tooltip:
          "The machine's daemon is unreachable. Unsaved file tabs are kept until it is back.",
      }
    : project.worktreeMigrationRequired === true
      ? {
          warning: migration,
          tooltip: migration + '. Select this project for upgrade instructions.',
        }
      : layoutError === null
        ? { tooltip: rootTooltip }
        : {
            warning: 'Layout error',
            tooltip: layoutError + ' Retrying; choose Retry Layout to try now.',
          };
  const row = rowPresentation(title, 'worktree', {
    unreadCount,
    accessibilityLabel: title + (details === null ? '' : ', ' + details) + unread,
    ...(badge === null ? {} : { badge: locationBadgeOf(badge) }),
    ...status,
  });
  // Ahead/behind its upstream (C16): shown when either is non-zero, and always when the same
  // branch is checked out at another location of the project.
  const upstream = project.identity?.upstream;
  const note = divergenceNote(upstream, sharesBranch);
  if (upstream === undefined || note === null) return row;
  const summary = divergenceSummary(upstream);
  return {
    ...row,
    notes: [...row.notes, { text: note, tone: 'quiet' }],
    tooltip: (row.tooltip === undefined ? '' : row.tooltip + '\n') + summary,
    accessibilityLabel: title + (details === null ? '' : ', ' + details) + ', ' + summary + unread,
  };
}

/** The badge of a row that names its computer. */
function locationBadgeOf(location: CheckoutLocation): SidebarBadge {
  return { symbol: 'desktopcomputer', text: locationBadge(location) };
}

/** Where a checkout row says it lives: only when it shows its location (MESH-ONE). */
function shownLocation(node: SidebarNode): CheckoutLocation | null {
  return node.showsLocation === true ? (node.location ?? null) : null;
}

function presentNode(node: SidebarNode, isExpanded: boolean): SidebarRowPresentation {
  switch (node.kind) {
    case 'projectGroup':
      // Every project holds its main checkouts; it is prominent once anything else is in it.
      return presentProjectGroup(
        node.group,
        node.children.some((child) => child.kind !== 'project' || child.children.length > 0),
        isExpanded,
      );
    case 'project':
      return presentProject(node.project, shownLocation(node), node.sharesBranch === true);
    case 'worktree': {
      const { branch, agents } = node.worktree;
      const count = !isExpanded ? agents.length : 0;
      const location = shownLocation(node);
      return rowPresentation(displayBranch(branch), 'worktree', {
        tooltip: branch,
        notes: count > 0 ? [{ text: String(count), tone: 'quiet' }] : [],
        accessibilityLabel:
          count > 0 ? `${branch}, ${String(count)} ${count === 1 ? 'agent' : 'agents'}` : branch,
        ...(location === null ? {} : { badge: locationBadgeOf(location) }),
      });
    }
    case 'addProjectPrompt':
      return rowPresentation('No projects yet', null, {
        tooltip: 'Add Project… registers a folder on this computer.',
        accessibilityLabel: 'No projects yet. Add Project',
      });
    case 'workspace': {
      const row = workspacePresentation(node.workspaceState);
      // A Home session names its computer while two computers run some (MESH-ONE).
      const location = shownLocation(node);
      return location === null
        ? row
        : {
            ...row,
            badge: locationBadgeOf(location),
            accessibilityLabel: row.accessibilityLabel + ', ' + location.name,
          };
    }
    case 'homeGroup':
      // Drawn as a project row (MESH-ONE).
      return rowPresentation('Home', 'project', {
        nameSize: 13,
        nameIsMedium: projectIsProminent(node.children.length > 0, 0),
        accessibilityLabel: 'Home',
      });
  }
}

function subtreeNeedsAttention(node: SidebarNode): boolean {
  return node.kind === 'workspace'
    ? attentionNote(node.workspaceState.signal) !== null
    : node.children.some(subtreeNeedsAttention);
}

export function sidebarRowPresentation(
  node: SidebarNode,
  isExpanded: boolean,
): SidebarRowPresentation {
  let row = presentNode(node, isExpanded);
  // A closed row's descendants are missing from the visible rows, so only that ancestor gets the note.
  if (!isExpanded && node.children.some(subtreeNeedsAttention)) {
    row = {
      ...row,
      notes: [...row.notes, { text: 'Needs you', tone: 'accent' }],
      accessibilityLabel: row.accessibilityLabel + ', Needs you',
    };
  }
  if (row.badge !== undefined) {
    row = { ...row, accessibilityLabel: row.accessibilityLabel + ', ' + row.badge.text };
  }
  return withHealth(row, node.location ?? null);
}

/** Greys a row whose computer cannot be reached and says why; it is never hidden. */
function withHealth(
  row: SidebarRowPresentation,
  location: CheckoutLocation | null,
): SidebarRowPresentation {
  const reason = unreachableReason(location);
  if (reason === null) return row;
  return {
    ...row,
    isDimmed: true,
    tooltip:
      (row.tooltip === undefined ? '' : row.tooltip + '\n') + reason + '. Shown as last known.',
    accessibilityLabel: row.accessibilityLabel + ', ' + reason,
  };
}
