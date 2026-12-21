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
  type SidebarSection,
  sidebarSectionTitle,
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
  computerNodeId,
  legacyMachineKey,
  projectGroupNodeId,
  projectGroupRowKey,
  workspaceNode,
} from './sidebarItem.ts';
import {
  ALL_LOCATIONS,
  type CheckoutHealth,
  type CheckoutLocation,
  type ExpansionMigrationRow,
  type ProjectCheckout,
  type ProjectGroup,
  type ProjectIdentity,
  type SidebarLocationFilter,
  compareLocations,
  computerHues,
  filterIncludes,
  filteredGroups,
  groupPrimary,
  groupProjects,
  isReachable,
  localLocation,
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

/**
 * A project row (MESH-FOUNDATION): the sessions in its main checkouts, then each checkout's
 * worktrees, both in location order (Local first, then by computer name), each naming its
 * computer. The project row is the main checkout: there is no row for it.
 */
export function projectGroupNode(
  group: ProjectGroup,
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
): SidebarNode {
  const sessions: SidebarNode[] = [];
  const worktrees: SidebarNode[] = [];
  for (const checkout of group.checkouts) {
    const rows = checkoutNodes(
      checkout.project,
      workspacesByProject[checkout.project.projectId] ?? [],
      checkout.location,
      now,
    );
    sessions.push(...rows.sessions);
    worktrees.push(...rows.worktrees);
  }
  return {
    kind: 'projectGroup',
    group,
    id: projectGroupNodeId(group.id),
    rowKey: projectGroupRowKey(group.id),
    children: [...sessions, ...worktrees],
    // The machine-first tree's project row for each checkout: closing it closed the project.
    legacyRowKeys: group.checkouts.map((checkout) =>
      rowKey('project', checkout.project.projectId, legacyMachineKey(checkout.location)),
    ),
  };
}

/**
 * A computer's row (MESH-FOUNDATION): its name, holding the sessions running at its root (its
 * `home`, the root workspace; null until its daemon reports one).
 */
export function computerNode(
  machine: MachineSnapshot,
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
): SidebarNode {
  const location = machineLocation(machine);
  const key = rowKey('computer', machine.isLocal === true ? 'local' : machine.id.toLowerCase());
  const home = machine.home ?? null;
  const sessions =
    home === null
      ? []
      : (workspacesByProject[home.projectId] ?? [])
          .filter((workspace) => !isPointGuard(workspace))
          .map((workspace) => workspaceNode(workspace, key, home, now, location));
  return {
    kind: 'computer',
    home,
    location,
    canStart: home !== null && isReachable(location),
    id: computerNodeId(location.machineId),
    rowKey: key,
    children: sessions,
  };
}

/**
 * The tree (MESH-FOUNDATION): under a Machines heading, each computer by its name, this one first,
 * holding the sessions at its root; then under a Projects heading, one row per project, holding
 * the sessions in its main checkouts and its worktrees, each naming its computer. The headings are
 * the outline's (`showsHeadings`); the rail shows no outline.
 */
export function buildSidebarTree(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
  order: readonly string[] = [],
  filter: SidebarLocationFilter = ALL_LOCATIONS,
  showsHeadings = false,
): SidebarNode[] {
  const allGroups = sidebarProjectGroups(projects, machines, order);
  const remoteIds = machines.filter((machine) => machine.isLocal !== true).map((m) => m.id);
  const resolved = resolvedLocationFilter(filter, remoteIds);
  const shown = filteredGroups(allGroups, resolved);
  const computers = [...machines]
    .sort((a, b) => compareLocations(machineLocation(a), machineLocation(b)))
    .filter((machine) => filterIncludes(resolved, machineLocation(machine)))
    .map((machine) => computerNode(machine, workspacesByProject, now));
  const nodes = shown.map((group) => projectGroupNode(group, workspacesByProject, now));
  if (allGroups.length === 0) {
    nodes.push({
      kind: 'addProjectPrompt',
      id: 'add-project',
      rowKey: rowKey('prompt', 'add-project'),
      children: [],
    });
  }
  const hues = computerHues(machines.map((machine) => machineLocation(machine).name));
  const heading = (section: SidebarSection): SidebarNode[] =>
    showsHeadings
      ? [
          {
            kind: 'section',
            section,
            id: 'section:' + section,
            rowKey: rowKey('section', section),
            children: [],
          },
        ]
      : [];
  return [
    ...(computers.length === 0 ? [] : [...heading('machines'), ...computers]),
    ...heading('projects'),
    ...nodes,
  ].map((node) => colored(node, hues));
}

/** Gives every row's location its computer's hue (`CheckoutLocation.hue`). */
function colored(node: SidebarNode, hues: ReadonlyMap<string, number>): SidebarNode {
  const children = node.children.map((child) => colored(child, hues));
  const location = node.location;
  if (location === undefined || location === null) return { ...node, children };
  return {
    ...node,
    location: { ...location, hue: hues.get(location.name.toLowerCase()) ?? 0 },
    children,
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
  // The headings and computer rows sit above the projects.
  const computers = roots.findIndex((node) => node.kind !== 'computer' && node.kind !== 'section');
  const offset = computers === -1 ? roots.length : computers;
  const rest = roots.slice(offset);
  const end = rest.findIndex((node) => node.kind !== 'projectGroup');
  const groups = (end === -1 ? rest : rest.slice(0, end)).flatMap((node) =>
    node.kind === 'projectGroup' ? [node.group] : [],
  );
  childIndex -= offset;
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
        return (
          node.group.checkouts.every((checkout) => checkout.project.hasLoadedWorktrees) &&
          isSettled(node.children)
        );
      case 'computer':
      case 'worktree':
      case 'workspace':
      case 'addProjectPrompt':
      case 'section':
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
        return node.group.checkouts.map((checkout) => checkout.project);
      case 'computer':
        return node.home === null ? [] : [node.home];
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

/** The empty-state prompt and the headings cannot be selected. */
export function isSelectable(node: SidebarNode): boolean {
  return node.kind !== 'addProjectPrompt' && node.kind !== 'section';
}

/** What selecting a row tells the rest of the app; null for rows that report nothing. */
export function selectionFor(node: SidebarNode): SidebarSelection | null {
  switch (node.kind) {
    case 'projectGroup': {
      // Pinned now: the row acts on this checkout until it is selected again.
      const checkout = groupPrimary(node.group)?.projectId;
      return checkout === undefined ? null : { kind: 'projectGroup', id: node.group.id, checkout };
    }
    case 'computer':
      return { kind: 'environment', id: node.location.machineId ?? 'local' };
    case 'worktree':
      return { kind: 'worktree', id: node.worktree.id, projectId: node.projectId };
    case 'workspace':
      return { kind: 'workspace', id: node.workspace.id };
    case 'addProjectPrompt':
    case 'section':
      return null;
  }
}

/** The row id a selection addresses; null means no row should be selected. */
export function targetId(selection: SidebarSelection | null): string | null {
  if (selection === null || selection.kind === 'nav') return null;
  if (selection.kind === 'environment') {
    return computerNodeId(selection.id === 'local' ? null : selection.id);
  }
  if (selection.kind === 'projectGroup') return projectGroupNodeId(selection.id);
  // A checkout (`project`) is its project's row: `selectionMatches` finds it.
  return selection.id;
}

/** Whether `node` is the row `selection` addresses. */
export function selectionMatches(node: SidebarNode, selection: SidebarSelection): boolean {
  if (selection.kind === 'project' && node.kind === 'projectGroup') {
    return node.group.checkouts.some((checkout) => checkout.project.projectId === selection.id);
  }
  if (targetId(selection) !== node.id) return false;
  if (
    selection.kind === 'worktree' &&
    selection.projectId !== undefined &&
    node.kind === 'worktree'
  ) {
    return node.projectId === selection.projectId;
  }
  return true;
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
 * The state after the user selects `selection` in the sidebar. Workspace, worktree and project
 * selections resolve to their owning project; nav and null selections, and ids that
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
  | 'computer'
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
 * A row's trailing computer icon (MESH-FOUNDATION): on a worktree or session row running on
 * another computer, the icon alone, with the computer's name in its tooltip. Rows on this
 * computer, and project rows (universal), carry none.
 */
export type SidebarBadge = {
  /** Every computer is a desktop or server today; providers (Sprite) bring a cloud icon. */
  readonly symbol: 'desktopcomputer';
  readonly name: string;
  /** Its computer's color (`CheckoutLocation.hue`). */
  readonly hue: number;
};

export type SidebarRowPresentation = {
  readonly title: string;
  readonly glyph: SidebarGlyph | null;
  readonly nameSize: number;
  readonly nameIsMedium: boolean;
  readonly notes: readonly SidebarNote[];
  readonly counts: readonly SidebarCount[];
  readonly badge?: SidebarBadge;
  /** A computer row's color (`CheckoutLocation.hue`), which its glyph takes. */
  readonly hue?: number;
  /** The row's computer cannot be reached: drawn greyed with its last-known state. */
  readonly isDimmed?: boolean;
  readonly warning?: string;
  readonly tooltip?: string;
  readonly accessibilityLabel: string;
  /** A section heading: small uppercase faint text, not a row to act on. */
  readonly isHeading?: boolean;
};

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

/** What a checkout's state adds to its project's row: a quiet note, or a warning. */
type CheckoutIssue =
  | { readonly kind: 'note'; readonly text: string; readonly tooltip: string }
  | { readonly kind: 'warning'; readonly text: string; readonly tooltip: string };

/** Why `project` (a checkout) needs saying on its project's row; null when nothing does. */
export function checkoutIssue(project: ProjectSnapshot): CheckoutIssue | null {
  if (project.isUnavailable) {
    return {
      kind: 'note',
      text: 'Unavailable',
      tooltip: "The machine's daemon is unreachable. Unsaved file tabs are kept until it is back.",
    };
  }
  if (project.worktreeMigrationRequired === true) {
    const text = 'Worktree migration required';
    return {
      kind: 'warning',
      text,
      tooltip: text + '. Select this project for upgrade instructions.',
    };
  }
  const layoutError = projectIsRemote(project) ? project.layoutError : null;
  if (layoutError !== null) {
    return {
      kind: 'warning',
      text: 'Layout error',
      tooltip: layoutError + ' Retrying; choose Retry Layout to try now.',
    };
  }
  const identityError = project.identity?.gitIdentityError ?? null;
  if (identityError !== null) {
    return {
      kind: 'note',
      text: 'Git identity unavailable',
      tooltip: project.projectRoot + '\n' + identityError,
    };
  }
  return null;
}

function joinedTooltip(tooltip: string | undefined, line: string): string {
  return tooltip === undefined ? line : tooltip + '\n' + line;
}

function presentProjectGroup(group: ProjectGroup, hasChildren: boolean): SidebarRowPresentation {
  // A repository with no identifying remote (D-H16); its menu offers Publish… (MESH-PROJ.3).
  const noRemote =
    group.remoteKey === null &&
    group.checkouts.some((checkout) => checkout.project.identity?.projectId != null);
  const count = group.checkouts.length;
  // "No remote" only when a daemon reported the identity; an older one reports none.
  const tooltip = group.remoteKey ?? (noRemote ? 'No remote' : null);
  let row = rowPresentation(group.name, 'project', {
    nameSize: 13,
    nameIsMedium: hasChildren,
    notes: noRemote ? [{ text: 'No remote', tone: 'quiet' }] : [],
    ...(tooltip === null ? {} : { tooltip }),
    accessibilityLabel:
      group.name +
      ', project' +
      (noRemote ? ', no remote' : '') +
      (count > 1 ? `, on ${String(count)} computers` : ''),
  });
  // No checkout can be reached: the project is greyed like its rows, and says why.
  const reachable = group.checkouts.some((checkout) => isReachable(checkout.location));
  if (!reachable) return withHealth(row, group.checkouts[0]?.location ?? null);
  // What a checkout's own row used to say, now that the project row is its main checkout.
  for (const { project, location } of group.checkouts) {
    const reason = unreachableReason(location);
    if (reason !== null) {
      // Its computer's row and its own greyed rows show it; the project row says why on hover.
      row = {
        ...row,
        tooltip: joinedTooltip(row.tooltip, reason),
        accessibilityLabel: row.accessibilityLabel + ', ' + reason,
      };
      continue;
    }
    const issue = checkoutIssue(project);
    if (issue === null) continue;
    const on = count > 1 ? ' on ' + location.name : '';
    row = {
      ...row,
      ...(issue.kind === 'note'
        ? { notes: [...row.notes, { text: issue.text + on, tone: 'quiet' as const }] }
        : { warning: row.warning ?? issue.text + on }),
      tooltip: joinedTooltip(row.tooltip, issue.tooltip),
      accessibilityLabel: row.accessibilityLabel + ', ' + issue.text.toLowerCase() + on,
    };
  }
  return row;
}

/**
 * Marks a row running on another computer: its icon, and its name in the tooltip and the
 * accessibility label. A row on this computer is left as it is.
 */
function namingComputer(
  row: SidebarRowPresentation,
  location: CheckoutLocation | null,
): SidebarRowPresentation {
  if (location === null || location.machineId === null) return row;
  return {
    ...row,
    badge: { symbol: 'desktopcomputer', name: location.name, hue: location.hue ?? 0 },
    tooltip: joinedTooltip(row.tooltip, 'On ' + location.name),
    accessibilityLabel: row.accessibilityLabel + ', on ' + location.name,
  };
}

/** Where a row says it lives: the rows under a project name their computer. */
function shownLocation(node: SidebarNode): CheckoutLocation | null {
  return node.namesComputer === true ? (node.location ?? null) : null;
}

function presentNode(node: SidebarNode, isExpanded: boolean): SidebarRowPresentation {
  switch (node.kind) {
    case 'computer':
      return rowPresentation(node.location.name, 'computer', {
        nameSize: 13,
        nameIsMedium: node.children.length > 0,
        ...(node.home === null ? {} : { tooltip: node.home.projectRoot }),
        accessibilityLabel: node.location.name + ', computer',
        hue: node.location.hue ?? 0,
      });
    case 'projectGroup':
      return presentProjectGroup(node.group, node.children.length > 0);
    case 'worktree': {
      const { branch, agents } = node.worktree;
      const count = !isExpanded ? agents.length : 0;
      return namingComputer(
        rowPresentation(displayBranch(branch), 'worktree', {
          tooltip: branch,
          notes: count > 0 ? [{ text: String(count), tone: 'quiet' }] : [],
          accessibilityLabel:
            count > 0 ? `${branch}, ${String(count)} ${count === 1 ? 'agent' : 'agents'}` : branch,
        }),
        shownLocation(node),
      );
    }
    case 'section':
      return rowPresentation(sidebarSectionTitle(node.section).toUpperCase(), null, {
        nameSize: 10,
        isHeading: true,
        accessibilityLabel: sidebarSectionTitle(node.section),
      });
    case 'addProjectPrompt':
      return rowPresentation('No projects yet', null, {
        tooltip: 'Add Project… registers a folder on this computer.',
        accessibilityLabel: 'No projects yet. Add Project',
      });
    case 'workspace': {
      return namingComputer(workspacePresentation(node.workspaceState), shownLocation(node));
    }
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
