// Port of apps/purepoint-macos/purepoint-macos/Models/SidebarItem.swift (WIN-6.5).
//
// The sidebar's selection and its tree nodes. On the Mac a node wraps the live `ProjectState`,
// `MachineState` and `WorktreeModel` objects; those observable states are not ported yet (WIN-6.0
// and WIN-8.14), so here a node holds a plain snapshot of what the sidebar reads from them —
// `ProjectSnapshot` and `MachineSnapshot` below. Whoever owns the live state builds the snapshots.

import {
  type AgentModel,
  type WorktreeModel,
  agentDisplayName,
  agentSignalPresentation,
  isAgentAlive,
} from './workspaceModel.ts';
import {
  type AgentSignalPresentation,
  UNKNOWN_SIGNAL_PRESENTATION,
} from './agentSignalSnapshot.ts';
import {
  type Workspace,
  containersEqual,
  isPointGuard,
  paneCount,
  tabCount,
  workspaceAgentIds,
  workspaceSurfaces,
  worktreeContainer,
} from './workspace.ts';
import { lastPathComponent, parseProjectKey } from './projectKey.ts';
import type { SshFailureCause } from './machineConnectionPolicy.ts';
import type {
  CheckoutHealth,
  CheckoutLocation,
  ProjectGroup,
  ProjectIdentity,
} from './projectGroup.ts';

// MARK: - Nav items

export const SIDEBAR_NAV_ITEMS = ['dashboard', 'agents', 'schedule'] as const;
export type SidebarNavItem = (typeof SIDEBAR_NAV_ITEMS)[number];

export function navItemTitle(item: SidebarNavItem): string {
  return item.charAt(0).toUpperCase() + item.slice(1);
}

/** Lucide icon names (the parity matrix's SF Symbol table). */
export const NAV_ITEM_ICONS: Record<SidebarNavItem, string> = {
  dashboard: 'messages-square',
  agents: 'cpu',
  schedule: 'calendar',
};

// MARK: - Selection

/**
 * What the sidebar can have selected.
 *
 * There is no `agent` case: agents live in panes, and panes live in workspaces, so a pane can
 * never reappear as its own row. `channel` and `project` carry a project key id (the root path
 * for local projects): `project` is a main checkout's row. `projectGroup` is a project's row, by
 * project ID — or the legacy key from an older daemon (RF-6) — with the checkout it acts on,
 * pinned when it was selected (its `ProjectKey` id). The footer, detail and spawn use that
 * checkout and never re-resolve the project's primary, so a regroup or a computer going offline
 * cannot move an action to another computer.
 */
export type SidebarSelection =
  | { readonly kind: 'nav'; readonly item: SidebarNavItem }
  | { readonly kind: 'environment'; readonly id: string }
  | { readonly kind: 'workspace'; readonly id: string }
  | { readonly kind: 'worktree'; readonly id: string; readonly projectId?: string }
  | { readonly kind: 'channel'; readonly id: string }
  | { readonly kind: 'project'; readonly id: string }
  | { readonly kind: 'projectGroup'; readonly id: string; readonly checkout: string };

export interface WorktreeDestination {
  readonly projectId: string;
  readonly worktreeId: string;
}

export const selection = {
  nav: (item: SidebarNavItem): SidebarSelection => ({ kind: 'nav', item }),
  environment: (id: string): SidebarSelection => ({ kind: 'environment', id }),
  workspace: (id: string): SidebarSelection => ({ kind: 'workspace', id }),
  worktree: (id: string, projectId?: string): SidebarSelection =>
    projectId === undefined ? { kind: 'worktree', id } : { kind: 'worktree', id, projectId },
  channel: (id: string): SidebarSelection => ({ kind: 'channel', id }),
  project: (id: string): SidebarSelection => ({ kind: 'project', id }),
  projectGroup: (id: string, checkout: string): SidebarSelection => ({
    kind: 'projectGroup',
    id,
    checkout,
  }),
};

export function selectionsEqual(a: SidebarSelection | null, b: SidebarSelection | null): boolean {
  if (a === null || b === null) return a === b;
  if (a.kind === 'nav' || b.kind === 'nav') {
    return a.kind === 'nav' && b.kind === 'nav' && a.item === b.item;
  }
  if (a.kind === 'worktree' && b.kind === 'worktree') {
    return (
      a.id === b.id &&
      (a.projectId === undefined || b.projectId === undefined || a.projectId === b.projectId)
    );
  }
  if (a.kind === 'projectGroup' || b.kind === 'projectGroup') {
    return (
      a.kind === 'projectGroup' &&
      b.kind === 'projectGroup' &&
      a.id === b.id &&
      a.checkout === b.checkout
    );
  }
  return a.kind === b.kind && a.id === b.id;
}

// MARK: - Snapshots of the live state (shape assumed until WIN-6.0 / WIN-8.14)

/** What the sidebar reads from one `ProjectState`. */
export interface ProjectSnapshot {
  /** `ProjectKey` id: the bare root locally, `machine:<uuid>:<root>` on a machine. */
  readonly projectId: string;
  /** The root path on the machine that owns the project. */
  readonly projectRoot: string;
  readonly rootAgents: readonly AgentModel[];
  readonly worktrees: readonly WorktreeModel[];
  /** False until the project's first snapshot has been read. */
  readonly hasLoadedWorktrees: boolean;
  readonly worktreeMigrationRequired?: boolean;
  readonly isUnavailable: boolean;
  /** `project.channel.unreadCount`. */
  readonly channelUnread: number;
  /** `registry.layoutErrorsByProject[projectId]`; only ever shown for a remote project. */
  readonly layoutError: string | null;
  /**
   * The checkout's git identity once its daemon reports it (MESH-PROJ.1); null or absent until
   * then, and always from a daemon older than the identity fields.
   */
  readonly identity?: ProjectIdentity | null;
}

export function projectIsRemote(project: ProjectSnapshot): boolean {
  return parseProjectKey(project.projectId).machineId !== null;
}

export function projectMachineId(project: ProjectSnapshot): string | null {
  return parseProjectKey(project.projectId).machineId;
}

export function projectName(project: ProjectSnapshot): string {
  return lastPathComponent(project.projectRoot);
}

/** Worktree agents first, then the root's, as Swift's `allAgents`. */
export function projectAllAgents(project: ProjectSnapshot): AgentModel[] {
  return [...project.worktrees.flatMap((worktree) => worktree.agents), ...project.rootAgents];
}

export function projectAgent(project: ProjectSnapshot, id: string): AgentModel | null {
  for (const worktree of project.worktrees) {
    const agent = worktree.agents.find((candidate) => candidate.id === id);
    if (agent !== undefined) return agent;
  }
  return project.rootAgents.find((candidate) => candidate.id === id) ?? null;
}

export type WorkspaceRenderState = {
  readonly id: string;
  readonly title: string;
  readonly paneCount: number;
  readonly tabCount: number;
  readonly agentIds: readonly string[];
  readonly process: 'files' | 'broken' | 'unresolved' | 'running';
  readonly signal: AgentSignalPresentation | null;
};

export const attentionLabels = ['Permission', 'Question', 'Error'] as const;

/** Name the row after the first agent, while surfacing attention from any pane or tab. */
export function workspaceRenderState(
  workspace: Workspace,
  project: ProjectSnapshot,
  now = Date.now(),
): WorkspaceRenderState {
  const ids = workspaceAgentIds(workspace);
  const agents = ids.map((id) => projectAgent(project, id));
  const primary = agents[0];
  const firstFile = workspaceSurfaces(workspace)
    .map(({ surface }) => surface.content)
    .find((content) => content.kind === 'file');
  const fileTitle =
    firstFile === undefined
      ? null
      : firstFile.path === null
        ? 'Files'
        : lastPathComponent(firstFile.path);
  const title = (primary == null ? ids[0] : agentDisplayName(primary)) ?? fileTitle ?? workspace.id;
  const signals = agents.map((agent) =>
    agent === null ? null : agentSignalPresentation(agent, !project.isUnavailable, now),
  );
  const attention = attentionLabels
    .map((label) => signals.find((signal) => signal?.label === label))
    .find((signal) => signal !== undefined);
  let process: WorkspaceRenderState['process'] = 'running';
  if (ids.length === 0) process = 'files';
  else if (agents.some((agent) => agent !== null && !isAgentAlive(agent))) process = 'broken';
  else if (agents.includes(null)) process = 'unresolved';
  return {
    id: workspace.id,
    title,
    paneCount: paneCount(workspace),
    tabCount: tabCount(workspace),
    agentIds: ids,
    process,
    signal:
      attention ?? (process === 'broken' ? UNKNOWN_SIGNAL_PRESENTATION : (signals[0] ?? null)),
  };
}

/** Swift `DaemonAvailability`. */
export type DaemonAvailability =
  /** `legacyRelay`: the machine's `pu` lacks `--mux` (MACH-013); see `HealthProbe`. */
  | { readonly kind: 'running'; readonly legacyRelay?: boolean }
  | { readonly kind: 'stopped' }
  /** The daemon speaks another protocol version; no other requests are made. */
  | { readonly kind: 'incompatible'; readonly version: number };

/** Swift `MachineConnectionState`. */
export type MachineConnectionState =
  | { readonly kind: 'disconnected' }
  | { readonly kind: 'connecting' }
  | { readonly kind: 'connected'; readonly daemon: DaemonAvailability }
  | {
      readonly kind: 'offline';
      /** ssh's own message, or what the app saw. */
      readonly reason: string;
      /** Why the last attempt failed (MACH-018), and what that means for the user. */
      readonly cause?: SshFailureCause;
      readonly summary?: string;
      /** A mesh computer's refusal code (C43), when the mesh refused it. */
      readonly meshCode?: string;
      /** What the machine row says instead of the cause: the mesh table's title (C43). */
      readonly label?: string;
      /** This PC has no network: nothing is tried until it has (MACH-016). */
      readonly waitingForNetwork?: boolean;
    };

export function isDaemonRunning(state: MachineConnectionState): boolean {
  return state.kind === 'connected' && state.daemon.kind === 'running';
}

export function isDaemonStopped(state: MachineConnectionState): boolean {
  return state.kind === 'connected' && state.daemon.kind === 'stopped';
}

/** What the sidebar reads from one `MachineState`. */
export interface MachineSnapshot {
  /** Lowercase UUID. */
  readonly id: string;
  readonly name: string;
  readonly sshHost: string;
  readonly isLocal?: boolean;
  /** A mesh computer (C41): nothing to start or remove here. */
  readonly isMesh?: boolean;
  /** This computer's daemon as its Local checkouts show it (only with `isLocal`); online if absent. */
  readonly localHealth?: CheckoutHealth;
  readonly home?: ProjectSnapshot | null;
  readonly state: MachineConnectionState;
  readonly statusText: string;
  /** The latest failure of an explicit action (start daemon, project discovery). */
  readonly actionError: string | null;
  readonly isStartingDaemon: boolean;
  readonly hiddenProjectCount: number;
  /** Bumped when the hidden set changes, so the render state notices. */
  readonly hiddenCountRevision: number;
  /** Whether the machine has reported its project list at least once. */
  readonly hasLoadedProjects: boolean;
  /**
   * Whether `projects` are this computer's last snapshot, seeded at launch, rather than what it
   * reports now. They are shown greyed ("Not connected yet") until its first inventory.
   */
  readonly showsSnapshot?: boolean;
  readonly projects: readonly ProjectSnapshot[];
}

export function machineIsConnectedOrConnecting(machine: MachineSnapshot): boolean {
  return machine.state.kind !== 'disconnected';
}

/**
 * Whether this machine answers for the rows it shows: its daemon is running and has reported its
 * list at least once.
 */
export function machineReportsCompleteProjects(machine: MachineSnapshot): boolean {
  return isDaemonRunning(machine.state) && machine.hasLoadedProjects;
}

// MARK: - SidebarNode

interface NodeBase {
  /** What a selection addresses: the project key, worktree id or workspace id. */
  readonly id: string;
  /**
   * Row identity: every ancestor's scope, then this row's own kind and id. `id` alone is not
   * enough — a worktree id under two projects, or the same project root under two machines,
   * would otherwise be one row as far as expansion is concerned.
   */
  readonly rowKey: string;
  readonly children: readonly SidebarNode[];
  /**
   * Where a checkout row, and every row under it, lives: its badge and health. Absent for project
   * and computer rows.
   */
  readonly location?: CheckoutLocation | null;
  /** The keys this row was saved under in the machine-first tree, for the expansion migration. */
  readonly legacyRowKeys?: readonly string[];
}

export type SidebarNode =
  /** A project: every checkout of one repository, wherever it is (RF-6). */
  | (NodeBase & { readonly kind: 'projectGroup'; readonly group: ProjectGroup })
  /** A main checkout, titled by its current branch with its location badge (D-H19). */
  | (NodeBase & {
      readonly kind: 'project';
      readonly project: ProjectSnapshot;
      /**
       * Its branch is also checked out at another location of its project, so the row always
       * shows its upstream state, "Up to date" included (C16).
       */
      readonly sharesBranch?: boolean;
    })
  | (NodeBase & {
      readonly kind: 'worktree';
      readonly worktree: WorktreeModel;
      /** The owning project's key id, which a worktree's menu actions address. */
      readonly projectId: string;
    })
  | (NodeBase & {
      readonly kind: 'workspace';
      readonly workspace: Workspace;
      readonly workspaceState: WorkspaceRenderState;
      readonly projectId: string;
    })
  /** The "Computers" section title below the projects. */
  | (NodeBase & { readonly kind: 'sectionHeader'; readonly title: string })
  | (NodeBase & { readonly kind: 'machine'; readonly machine: MachineSnapshot })
  /** The empty state: no projects yet, with Add Project. */
  | (NodeBase & { readonly kind: 'addProjectPrompt' });

export function isExpandable(node: SidebarNode): boolean {
  return (
    node.kind === 'projectGroup' ||
    node.kind === 'project' ||
    node.kind === 'worktree' ||
    node.kind === 'machine'
  );
}

/**
 * Reserved by the key grammar: the tier separator `:`, the parent separator `/`, and the escape
 * itself. A project root is an arbitrary path, so these must not pass through raw.
 */
function escapeKey(id: string): string {
  return id.replaceAll('%', '%25').replaceAll(':', '%3A').replaceAll('/', '%2F');
}

export function rowKey(kind: string, id: string, parent: string | null = null): string {
  const component = `${kind}:${escapeKey(id)}`;
  return parent === null ? component : `${parent}/${component}`;
}

/** A machine row's key. Projects on it are keyed under this. */
export function machineKey(machineId: string): string {
  return rowKey('machine', machineId.toLowerCase());
}

export function machineNodeId(machineId: string): string {
  return 'machine-node:' + machineId.toLowerCase();
}

export function sectionHeaderNode(title: string): SidebarNode {
  return {
    kind: 'sectionHeader',
    title,
    id: 'section:' + title.toUpperCase(),
    rowKey: rowKey('section', title.toUpperCase()),
    children: [],
  };
}

export function machineNode(
  machine: MachineSnapshot,
  children: readonly SidebarNode[],
): SidebarNode {
  return {
    kind: 'machine',
    machine,
    id: machineNodeId(machine.id),
    rowKey: machineKey(machine.id),
    children,
  };
}

/** A main checkout row's key: its `ProjectKey`, whichever project it belongs to. */
export function checkoutRowKey(projectId: string): string {
  return rowKey('checkout', projectId);
}

/** A project row's key, by project ID. */
export function projectGroupRowKey(groupId: string): string {
  return rowKey('project', groupId);
}

export function projectGroupNodeId(groupId: string): string {
  return 'project-group:' + groupId;
}

/** The machine row a checkout's project sat under in the machine-first tree. */
export function legacyMachineKey(location: CheckoutLocation | null | undefined): string {
  const machineId = location?.machineId ?? null;
  return machineId === null ? rowKey('machine', 'local') : machineKey(machineId);
}

function workspaceNode(
  workspace: Workspace,
  parentKey: string,
  project: ProjectSnapshot,
  now: number,
  location: CheckoutLocation | null,
): SidebarNode {
  return {
    kind: 'workspace',
    workspace,
    projectId: project.projectId,
    workspaceState: workspaceRenderState(workspace, project, now),
    id: workspace.id,
    rowKey: rowKey('workspace', workspace.id, parentKey),
    children: [],
    location,
  };
}

/**
 * A checkout's rows (D-H19): its main checkout, titled by its current branch and holding the
 * project-root workspaces, then its top-level worktrees, each holding its workspaces and nested
 * worktrees. Every row carries the checkout's location, for its badge and health. Checkout rows are
 * keyed by their `ProjectKey`, not their project, so a checkout whose `origin` changes keeps its
 * rows' state as it moves (D-H17). Nothing here assumes where a worktree lives on disk (WTLOC).
 */
export function checkoutNodes(
  project: ProjectSnapshot,
  workspaces: readonly Workspace[],
  location: CheckoutLocation | null = null,
  now = Date.now(),
): { main: SidebarNode; worktrees: SidebarNode[] } {
  const checkoutKey = checkoutRowKey(project.projectId);
  const legacyProjectKey = rowKey('project', project.projectId, legacyMachineKey(location));
  const rootWorkspaces: SidebarNode[] = workspaces
    .filter((workspace) => workspace.container.kind === 'projectRoot' && !isPointGuard(workspace))
    .map((workspace) => workspaceNode(workspace, checkoutKey, project, now, location));
  const knownIds = new Set(project.worktrees.map((worktree) => worktree.id));
  const childrenByParent = new Map<string | null, WorktreeModel[]>();
  for (const worktree of project.worktrees) {
    const parentId = worktree.parentWorktreeId;
    const key = parentId !== null && knownIds.has(parentId) ? parentId : null;
    const siblings = childrenByParent.get(key) ?? [];
    siblings.push(worktree);
    childrenByParent.set(key, siblings);
  }
  const shown = new Set<string>();
  const worktreeNodes = (worktrees: readonly WorktreeModel[]): SidebarNode[] =>
    worktrees.flatMap((worktree) => {
      if (shown.has(worktree.id)) return [];
      shown.add(worktree.id);
      // Keep identity stable for a worktree on this checkout, independent of its tree position.
      const worktreeKey = rowKey('worktree', worktree.id, checkoutKey);
      const container = worktreeContainer(worktree.id);
      return [
        {
          kind: 'worktree',
          worktree,
          projectId: project.projectId,
          id: worktree.id,
          rowKey: worktreeKey,
          location,
          legacyRowKeys: [rowKey('worktree', worktree.id, legacyProjectKey)],
          children: [
            ...workspaces
              .filter((workspace) => containersEqual(workspace.container, container))
              .map((workspace) => workspaceNode(workspace, worktreeKey, project, now, location)),
            ...worktreeNodes(childrenByParent.get(worktree.id) ?? []),
          ],
        },
      ];
    });
  const worktrees = worktreeNodes(childrenByParent.get(null) ?? []);
  // A partial or malformed snapshot must still leave every checkout reachable.
  worktrees.push(...worktreeNodes(project.worktrees));
  return {
    main: {
      kind: 'project',
      project,
      id: project.projectId,
      rowKey: checkoutKey,
      children: rootWorkspaces,
      location,
    },
    worktrees,
  };
}
