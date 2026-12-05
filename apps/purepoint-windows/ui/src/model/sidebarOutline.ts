// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineModel.swift (WIN-6.5),
// plus the active-project routing from `AppState.updateActiveProject` that its selection drives.
//
// The sidebar outline's platform-free model: what the tree holds, which rows are open and what a
// row's selection means. The view only draws it. Menus live in `sidebarMenu.ts`.

import { type Workspace, isPointGuard, containersEqual, worktreeContainer } from './workspace.ts';
import { isAgentAlive } from './workspaceModel.ts';
import { LEGACY_RELAY_NOTE } from './machine.ts';
import {
  type MachineConnectionState,
  type MachineSnapshot,
  type ProjectSnapshot,
  type SidebarNode,
  type SidebarSelection,
  isExpandable,
  machineNode,
  machineNodeId,
  rowKey,
  machineReportsCompleteProjects,
  attentionLabels,
  projectName,
  workspaceRenderState,
  type WorkspaceRenderState,
  projectIsRemote,
  projectNode,
  sectionHeaderNode,
} from './sidebarItem.ts';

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
  readonly rootWorkspaces: readonly WorkspaceRenderState[];
  readonly worktrees: readonly WorktreeRenderState[];
  /** Reaches the render state so a load that adds no rows still lets the tree be pruned. */
  readonly hasLoadedWorktrees: boolean;
}

export interface MachineRenderState {
  readonly home: ProjectRenderState | null;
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
}

/**
 * Everything the rows show, compared (`structurallyEqual`) before a rebuild so an unchanged
 * refresh costs nothing.
 */
export interface SidebarRenderState {
  readonly activeWorkspaceId: string | null;
  readonly projects: readonly ProjectRenderState[];
  readonly machines: readonly MachineRenderState[];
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
): SidebarRenderState {
  const render = (project: ProjectSnapshot) =>
    projectRenderState(project, workspacesByProject[project.projectId] ?? [], now);
  return {
    activeWorkspaceId,
    projects: projects.map(render),
    machines: machines.map((machine) => ({
      id: machine.id,
      name: machine.name,
      home: machine.home == null ? null : render(machine.home),
      sshHost: machine.sshHost,
      state: machine.state,
      statusText: machine.statusText,
      actionError: machine.actionError,
      isStartingDaemon: machine.isStartingDaemon,
      hiddenRevision: machine.hiddenCountRevision,
      projects: machine.projects.map(render),
      hasLoadedProjects: machine.hasLoadedProjects,
    })),
  };
}

// MARK: - Tree

/** The local projects, then a MACHINES section with each machine's projects nested under it. */
export function buildSidebarTree(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
  workspacesByProject: WorkspacesByProject,
  now = Date.now(),
): SidebarNode[] {
  const nodes = projects.map((project) =>
    projectNode(project, workspacesByProject[project.projectId] ?? [], null, now),
  );
  if (machines.length > 0) {
    nodes.push(sectionHeaderNode('Environments'));
    for (const machine of machines) {
      const key = machineNode(machine, []).rowKey;
      nodes.push(
        machineNode(machine, [
          ...(machine.home == null
            ? []
            : projectNode(
                machine.home,
                workspacesByProject[machine.home.projectId] ?? [],
                key,
                now,
              ).children.map((child) => ({
                ...child,
                rowKey: rowKey('workspace', child.id, key),
              }))),
          ...machine.projects.map((project) =>
            projectNode(project, workspacesByProject[project.projectId] ?? [], key, now),
          ),
        ]),
      );
    }
  }
  return nodes;
}

export interface ProjectDrop {
  readonly project: ProjectSnapshot;
  readonly index: number;
}

/**
 * Where a dragged project lands when dropped at `childIndex` under `parent` (null for the top
 * level): the project and its index among its siblings once it's moved, or null when the drop is
 * outside its own section or would leave it where it is. A project only moves among its own
 * section: the local projects, or one machine's.
 */
export function projectDrop(
  projectId: string,
  parent: SidebarNode | null,
  childIndex: number,
  roots: readonly SidebarNode[],
): ProjectDrop | null {
  let siblings: readonly SidebarNode[];
  if (parent !== null) {
    if (parent.kind !== 'machine') return null;
    siblings = parent.children;
  } else {
    // Local projects lead the top level, ahead of the MACHINES section.
    const end = roots.findIndex((node) => node.kind !== 'project');
    siblings = end === -1 ? roots : roots.slice(0, end);
  }
  const projects = siblings.flatMap((node) => (node.kind === 'project' ? [node.project] : []));
  const from = projects.findIndex((project) => project.projectId === projectId);
  childIndex -= siblings.length - projects.length;
  if (childIndex < 0 || childIndex > projects.length || from === -1) return null;
  // `childIndex` counts the dragged row, which leaves its old place first.
  const to = childIndex > from ? childIndex - 1 : childIndex;
  const project = projects[from];
  return to === from || project === undefined ? null : { project, index: to };
}

/**
 * Whether every row in the tree holds all the rows it will ever hold. False while a project has
 * yet to read its snapshot or a machine has yet to answer its inventory — an empty row in that
 * window is not evidence that nothing is under it, so nothing may be pruned on that basis.
 */
export function isSettled(nodes: readonly SidebarNode[]): boolean {
  return nodes.every((node) => {
    switch (node.kind) {
      case 'project':
        return node.project.hasLoadedWorktrees && isSettled(node.children);
      case 'machine':
        return machineReportsCompleteProjects(node.machine) && isSettled(node.children);
      case 'worktree':
      case 'workspace':
      case 'sectionHeader':
        return true;
    }
  });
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

/** Local projects and every machine's projects, in sidebar order. */
export function allSidebarProjects(nodes: readonly SidebarNode[]): ProjectSnapshot[] {
  return nodes.flatMap((node) => {
    switch (node.kind) {
      case 'project':
        return [node.project];
      case 'machine':
        return [
          ...(node.machine.home == null ? [] : [node.machine.home]),
          ...allSidebarProjects(node.children),
        ];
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

/**
 * Section titles cannot be selected. A machine row can — so keyboard and screen-reader users can
 * reach its actions — but it addresses nothing in the detail view.
 */
export function isSelectable(node: SidebarNode): boolean {
  return node.kind !== 'sectionHeader';
}

/** What selecting a row tells the rest of the app; null for rows that report nothing. */
export function selectionFor(node: SidebarNode): SidebarSelection | null {
  switch (node.kind) {
    case 'project':
      return { kind: 'project', id: node.project.projectId };
    case 'worktree':
      return { kind: 'worktree', id: node.worktree.id, projectId: node.projectId };
    case 'workspace':
      return { kind: 'workspace', id: node.workspace.id };
    case 'machine':
      return { kind: 'environment', id: node.machine.id };
    case 'sectionHeader':
      return null;
  }
}

/** The row id a selection addresses; null means no row should be selected. */
export function targetId(selection: SidebarSelection | null): string | null {
  if (selection === null || selection.kind === 'nav') return null;
  return selection.kind === 'environment' ? machineNodeId(selection.id) : selection.id;
}

// MARK: - Machine status

/** The machine row's status dot, as a theme colour role (the Mac's system colours). */
export type MachineStatusColor = 'green' | 'orange' | 'red' | 'yellow' | 'tertiary';

export function sidebarStatusColor(state: MachineConnectionState): MachineStatusColor {
  switch (state.kind) {
    case 'connected':
      return state.daemon.kind === 'running'
        ? 'green'
        : state.daemon.kind === 'stopped'
          ? 'orange'
          : 'red';
    case 'connecting':
      return 'yellow';
    case 'offline':
      return state.waitingForNetwork === true ? 'yellow' : 'red';
    case 'disconnected':
      return 'tertiary';
  }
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
  | 'machine'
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

export type SidebarRowPresentation = {
  readonly title: string;
  readonly glyph: SidebarGlyph | null;
  readonly nameSize: number;
  readonly nameIsMedium: boolean;
  readonly notes: readonly SidebarNote[];
  readonly counts: readonly SidebarCount[];
  readonly unreadCount: number;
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

function presentProject(project: ProjectSnapshot, hasChildren: boolean): SidebarRowPresentation {
  const title = projectName(project);
  const unreadCount = project.channelUnread;
  const prominent = projectIsProminent(hasChildren, unreadCount);
  const layoutError = projectIsRemote(project) ? project.layoutError : null;
  const migration = 'Worktree migration required';
  const unread = unreadCount > 0 ? `, ${String(unreadCount)} unread channel messages` : '';
  const details = project.isUnavailable
    ? 'unavailable'
    : project.worktreeMigrationRequired === true
      ? migration
      : layoutError;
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
        ? {}
        : {
            warning: 'Layout error',
            tooltip: layoutError + ' Retrying; choose Retry Layout to try now.',
          };
  return rowPresentation(title, 'project', {
    nameSize: 13,
    nameIsMedium: prominent,
    unreadCount,
    accessibilityLabel: title + (details === null ? '' : ', ' + details) + unread,
    ...status,
  });
}

function presentMachine(machine: MachineSnapshot): SidebarRowPresentation {
  let details = `${machine.name} (${machine.sshHost}): ${machine.statusText}`;
  if (machine.state.kind === 'offline') {
    details += ' — ' + machine.state.reason;
    if (machine.state.summary !== undefined) details += '\n' + machine.state.summary;
  }
  if (
    machine.state.kind === 'connected' &&
    machine.state.daemon.kind === 'running' &&
    machine.state.daemon.legacyRelay === true
  )
    details += '\n' + LEGACY_RELAY_NOTE;
  if (machine.actionError !== null) details += '\n' + machine.actionError;
  return rowPresentation(machine.name, 'machine', {
    nameSize: 13,
    nameIsMedium: true,
    notes: [{ text: machine.statusText, tone: 'quiet' }],
    ...(machine.actionError === null ? {} : { warning: 'Error' }),
    tooltip: details,
    accessibilityLabel: details,
  });
}

function presentNode(node: SidebarNode, isExpanded: boolean): SidebarRowPresentation {
  switch (node.kind) {
    case 'project':
      return presentProject(node.project, node.children.length > 0);
    case 'machine':
      return node.machine.isLocal === true
        ? rowPresentation(node.machine.name, 'machine', {
            nameIsMedium: true,
            notes: [{ text: '(this machine)', tone: 'quiet' }],
            accessibilityLabel: `${node.machine.name} (this machine)`,
          })
        : presentMachine(node.machine);
    case 'worktree': {
      const { branch, agents } = node.worktree;
      const count = !isExpanded ? agents.length : 0;
      return rowPresentation(displayBranch(branch), 'worktree', {
        tooltip: branch,
        notes: count > 0 ? [{ text: String(count), tone: 'quiet' }] : [],
        accessibilityLabel:
          count > 0 ? `${branch}, ${String(count)} ${count === 1 ? 'agent' : 'agents'}` : branch,
      });
    }
    case 'workspace':
      return workspacePresentation(node.workspaceState);
    case 'sectionHeader':
      return rowPresentation(node.title, null, {
        nameSize: 11,
        nameIsMedium: true,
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
  const row = presentNode(node, isExpanded);
  // A closed row's descendants are missing from the visible rows, so only that ancestor gets the note.
  if (isExpanded || !node.children.some(subtreeNeedsAttention)) return row;
  return {
    ...row,
    notes: [...row.notes, { text: 'Needs you', tone: 'accent' }],
    accessibilityLabel: row.accessibilityLabel + ', Needs you',
  };
}
