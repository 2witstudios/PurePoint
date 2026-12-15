// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarMenuModel.swift (WIN-6.5).
//
// The sidebar's menus and the confirmations their actions ask for. Each entry carries an action
// descriptor naming what it acts on — never a callback — so the view only renders entries and
// WIN-7.8 maps each descriptor to its daemon request or app command.

import type { Workspace } from './workspace.ts';
import { tabCount, workspaceAgentIds } from './workspace.ts';
import { type AgentModel, type WorktreeModel, isAgentAlive } from './workspaceModel.ts';
import {
  type MachineSnapshot,
  type ProjectSnapshot,
  type SidebarNode,
  isDaemonStopped,
  machineIsConnectedOrConnecting,
  projectAllAgents,
  projectIsRemote,
  projectName,
} from './sidebarItem.ts';
import { type ProjectGroup, isReachable, unreachableReason } from './projectGroup.ts';
import { isUnpublished } from './publishProject.ts';
import type { OpenAtTarget } from './openAtComputer.ts';
import { MESH_ADMIN_TEXTS, type MeshActionGate, type MeshActionId } from './meshGrants.ts';

/**
 * The device a hidden project stays hidden on — "Mac" on the Mac, "iPad" on the iPad. Windows
 * names itself "PC"; every other word of the labels is the Mac's.
 */
export const SIDEBAR_DEVICE = 'PC';

// MARK: - Menus

/** Everything a sidebar row's menus can do, with the ids each action addresses. */
export type SidebarMenuAction =
  | { readonly kind: 'connectMachine'; readonly machineId: string }
  | { readonly kind: 'disconnectMachine'; readonly machineId: string }
  | { readonly kind: 'startDaemon'; readonly machineId: string }
  | { readonly kind: 'showHiddenProjects'; readonly machineId: string }
  | { readonly kind: 'dismissMachineError'; readonly machineId: string }
  /** Grant… on a machine's `not_granted` refusal, on an admin (ruling 17). */
  | { readonly kind: 'grantRefusal'; readonly machineId: string }
  | { readonly kind: 'showConnectionLog'; readonly machineId: string }
  | { readonly kind: 'removeMachine'; readonly machineId: string }
  | { readonly kind: 'renameWorkspace'; readonly workspaceId: string }
  | {
      readonly kind: 'killWorkspace';
      readonly workspaceId: string;
      readonly agentIds: readonly string[];
    }
  | { readonly kind: 'killWorktreeAgents'; readonly projectId: string; readonly worktreeId: string }
  | {
      readonly kind: 'deleteWorktree';
      readonly projectId: string;
      readonly worktreeId: string;
      readonly localOnly: boolean;
    }
  | { readonly kind: 'killAllProjectAgents'; readonly projectId: string }
  | { readonly kind: 'retryLayout'; readonly projectId: string }
  | { readonly kind: 'hideProject'; readonly projectId: string }
  | { readonly kind: 'removeProject'; readonly projectId: string }
  /** Add a remote to a checkout with none, and push (MESH-PROJ.3, contract C4). */
  | { readonly kind: 'publishProject'; readonly projectId: string }
  /** Open at <computer>… (MESH-PROJ.4): clone the project there; null `machineId` is this PC. */
  | { readonly kind: 'openAtComputer'; readonly groupId: string; readonly machineId: string | null }
  /** Projects move whole, by project ID, in this client's order (D-H18). */
  | { readonly kind: 'moveProjectUp'; readonly groupId: string }
  | { readonly kind: 'moveProjectDown'; readonly groupId: string };

/** Whether the daemon carries the action out, so it waits for a reachable computer. */
export function needsLiveDaemon(action: SidebarMenuAction): boolean {
  switch (action.kind) {
    case 'killWorkspace':
    case 'killWorktreeAgents':
    case 'deleteWorktree':
    case 'killAllProjectAgents':
    case 'removeProject':
    case 'publishProject':
    case 'startDaemon':
    case 'renameWorkspace':
      return true;
    default:
      return false;
  }
}

/** One line of a sidebar menu. */
export type SidebarMenuEntry =
  | {
      readonly type: 'action';
      readonly title: string;
      readonly action: SidebarMenuAction;
      readonly isEnabled: boolean;
      /** Why it is disabled, when it says more than the title (a mesh grant it lacks, C43). */
      readonly tooltip?: string;
    }
  | { readonly type: 'separator' };

function item(title: string, action: SidebarMenuAction, isEnabled = true): SidebarMenuEntry {
  return { type: 'action', title, action, isEnabled };
}

const SEPARATOR: SidebarMenuEntry = { type: 'separator' };

/**
 * What the menus read from `AppState` beyond the row itself. Every member is optional: an absent
 * one behaves as the Mac does with no `AppState` attached (no sibling order, the machine called
 * "Machine", no Point Guard folders, nothing unsaved).
 */
export interface SidebarMenuContext {
  /**
   * The IDs of the projects the sidebar shows, in this client's order: Move Up/Down step among
   * these, so a project the location filter hides is not a place to step to.
   */
  readonly projectGroupIds?: () => readonly string[];
  /** The name of the machine a remote project lives on. */
  readonly machineName?: (project: ProjectSnapshot) => string | null;
  /** `AppState.isPointGuardFolder(_:)`. */
  readonly isPointGuardFolder?: (root: string) => boolean;
  /** `MachineState.unsavedFileNames(in:)` for a remote project. */
  readonly unsavedFileNames?: (project: ProjectSnapshot) => readonly string[];
  /**
   * The computers "Open at <computer>…" offers for a project (MESH-PROJ.4): connected, with a
   * running daemon and no checkout of it (`AppState.openAtTargets`).
   */
  readonly openAtTargets?: (group: ProjectGroup) => readonly OpenAtTarget[];
  /**
   * Whether this computer may run `action` on mesh computer `machineId` (for the project whose key
   * is `projectKey`): null to allow, else the words to grey it out with (C43 "Before acting",
   * `meshActionGate`). Absent, or for any machine it doesn't know, nothing is greyed.
   */
  readonly meshActionGate?: (
    machineId: string,
    action: MeshActionId,
    projectKey: string | null,
  ) => MeshActionGate | null;
  /**
   * Whether to offer Grant… for the refusal behind machine `machineId`'s error: this computer is
   * an admin and the refusal drafts a grant (`meshGrantDraft`, ruling 17).
   */
  readonly meshGrantOffer?: (machineId: string) => boolean;
}

/** The mesh grant an entry's action needs, and on which computer and project (null: none). */
function meshActionFor(
  action: SidebarMenuAction,
): { readonly id: MeshActionId; readonly machineId?: string | null } | null {
  switch (action.kind) {
    case 'renameWorkspace':
      return { id: 'renameAgent' };
    case 'killWorkspace':
    case 'killWorktreeAgents':
    case 'killAllProjectAgents':
      return { id: 'killAgent' };
    case 'deleteWorktree':
      return { id: action.localOnly ? 'deleteWorktreeLocal' : 'deleteWorktree' };
    case 'publishProject':
      return { id: 'publishProject' };
    case 'removeProject':
      return { id: 'removeProject' };
    // A clone runs on the chosen computer, before any project of it is there.
    case 'openAtComputer':
      return { id: 'cloneProject', machineId: action.machineId };
    default:
      return null;
  }
}

/**
 * `entries` with each action this computer's mesh grants don't allow on `machineId` disabled, its
 * tooltip saying why (C43). A hint: the computer itself decides.
 */
export function meshGated(
  entries: readonly SidebarMenuEntry[],
  machineId: string | null,
  projectKey: string | null,
  context: SidebarMenuContext,
): SidebarMenuEntry[] {
  const gateFor = context.meshActionGate;
  if (gateFor === undefined) return [...entries];
  return entries.map((entry) => {
    if (entry.type !== 'action') return entry;
    const needed = meshActionFor(entry.action);
    if (needed === null) return entry;
    const target = needed.machineId === undefined ? machineId : needed.machineId;
    if (target === null) return entry;
    const gate = gateFor(target, needed.id, needed.machineId === undefined ? projectKey : null);
    if (gate === null) return entry;
    return { ...entry, isEnabled: false, tooltip: `${gate.title}. ${gate.message}` };
  });
}

function nodeProjectKey(node: SidebarNode): string | null {
  switch (node.kind) {
    case 'workspace':
    case 'worktree':
      return node.projectId;
    case 'project':
      return node.project.projectId;
    default:
      return null;
  }
}

/** A row's context menu, top to bottom. Empty for rows without one. */
export function contextMenu(
  node: SidebarNode,
  context: SidebarMenuContext = {},
): SidebarMenuEntry[] {
  let entries: SidebarMenuEntry[];
  switch (node.kind) {
    case 'workspace':
      entries = workspaceMenu(node.workspace);
      break;
    case 'worktree':
      entries = worktreeMenu(node.worktree, node.projectId);
      break;
    case 'project':
      entries = projectMenu(node.project, context);
      break;
    case 'projectGroup':
      return meshGated(projectGroupMenu(node.group, context), null, null, context);
    case 'machine':
      return machineMenu(node.machine, context);
    case 'sectionHeader':
    case 'addProjectPrompt':
      return [];
  }
  const location = node.location ?? null;
  entries = meshGated(entries, location?.machineId ?? null, nodeProjectKey(node), context);
  const reason = unreachableReason(location);
  const machineId = location?.machineId ?? null;
  if (location === null || reason === null || machineId === null) return entries;
  const unreachableEntries = unreachable(entries, reason, machineId);
  // A computer the user disconnected is one click from back (MESH-TREE.1).
  if (location.health.kind !== 'disconnected') return unreachableEntries;
  return [
    item(`Connect ${location.name}`, { kind: 'connectMachine', machineId }),
    ...unreachableEntries,
  ];
}

/**
 * `entries` for a row whose computer cannot be reached: every action its daemon carries out is
 * disabled, under a first line that says why.
 */
export function unreachable(
  entries: readonly SidebarMenuEntry[],
  reason: string,
  machineId: string,
): SidebarMenuEntry[] {
  return [
    item(reason, { kind: 'showConnectionLog', machineId }, false),
    SEPARATOR,
    ...entries.map((entry) =>
      entry.type === 'action' && needsLiveDaemon(entry.action)
        ? { ...entry, isEnabled: false }
        : entry,
    ),
  ];
}

/**
 * A project row's menu: Open at <computer>… for each connected computer without a checkout of it,
 * Publish… for a project with no remote (its one checkout's), then moving the whole project among
 * the others (by project ID).
 */
function projectGroupMenu(group: ProjectGroup, context: SidebarMenuContext): SidebarMenuEntry[] {
  const entries: SidebarMenuEntry[] = [];
  for (const target of context.openAtTargets?.(group) ?? []) {
    entries.push(
      item(`Open at ${target.name}…`, {
        kind: 'openAtComputer',
        groupId: group.id,
        machineId: target.machineId,
      }),
    );
  }
  const only = group.checkouts.length === 1 ? group.checkouts[0] : undefined;
  if (group.remoteKey === null && only !== undefined && isUnpublished(only.project)) {
    if (entries.length > 0) entries.push(SEPARATOR);
    // Disabled, like every daemon action, while its computer cannot be reached, and on a mesh
    // computer whose grants don't allow it (C43).
    entries.push(
      ...meshGated(
        [
          item(
            'Publish…',
            { kind: 'publishProject', projectId: only.project.projectId },
            isReachable(only.location),
          ),
        ],
        only.location.machineId,
        only.project.projectId,
        context,
      ),
    );
  }
  const ids = context.projectGroupIds?.() ?? [];
  const index = ids.indexOf(group.id);
  if (ids.length < 2 || index === -1) return entries;
  if (entries.length > 0) entries.push(SEPARATOR);
  entries.push(
    item('Move Up', { kind: 'moveProjectUp', groupId: group.id }, index > 0),
    item('Move Down', { kind: 'moveProjectDown', groupId: group.id }, index < ids.length - 1),
  );
  return entries;
}

export interface SidebarAccessibilityAction {
  readonly name: string;
  readonly action: SidebarMenuAction;
}

/** The machine's menu actions, reachable from a screen reader's actions list. */
export function machineAccessibilityActions(
  machine: MachineSnapshot,
): SidebarAccessibilityAction[] {
  const machineId = machine.id;
  const actions: SidebarAccessibilityAction[] = [];
  if (machineIsConnectedOrConnecting(machine)) {
    actions.push({ name: 'Disconnect', action: { kind: 'disconnectMachine', machineId } });
  } else {
    actions.push({ name: 'Connect', action: { kind: 'connectMachine', machineId } });
  }
  if (isDaemonStopped(machine.state) && !machine.isStartingDaemon) {
    actions.push({ name: 'Start Daemon', action: { kind: 'startDaemon', machineId } });
  }
  if (machine.hiddenProjectCount > 0) {
    actions.push({
      name: 'Show Hidden Projects',
      action: { kind: 'showHiddenProjects', machineId },
    });
  }
  if (machine.actionError !== null) {
    actions.push({ name: 'Dismiss Error', action: { kind: 'dismissMachineError', machineId } });
  }
  actions.push({ name: 'Connection Log', action: { kind: 'showConnectionLog', machineId } });
  // A mesh computer leaves with the roster, never from here (C41).
  if (machine.isMesh !== true) {
    actions.push({ name: 'Remove Machine', action: { kind: 'removeMachine', machineId } });
  }
  return actions;
}

function machineMenu(machine: MachineSnapshot, context: SidebarMenuContext): SidebarMenuEntry[] {
  if (machine.isLocal === true) return [];
  const machineId = machine.id;
  const entries: SidebarMenuEntry[] = [];
  if (machineIsConnectedOrConnecting(machine)) {
    entries.push(item('Disconnect', { kind: 'disconnectMachine', machineId }));
  } else {
    entries.push(item('Connect', { kind: 'connectMachine', machineId }));
  }
  if (isDaemonStopped(machine.state)) {
    const title = machine.isStartingDaemon ? 'Starting Daemon…' : 'Start Daemon';
    entries.push(item(title, { kind: 'startDaemon', machineId }, !machine.isStartingDaemon));
  }
  if (machine.hiddenProjectCount > 0) {
    entries.push(
      item(`Show Hidden Projects (${String(machine.hiddenProjectCount)})`, {
        kind: 'showHiddenProjects',
        machineId,
      }),
    );
  }
  if (machine.actionError !== null) {
    if (context.meshGrantOffer?.(machineId) === true) {
      entries.push(item(MESH_ADMIN_TEXTS.grant, { kind: 'grantRefusal', machineId }));
    }
    entries.push(item('Dismiss Error', { kind: 'dismissMachineError', machineId }));
  }
  // MACH-018: the last drops and recoveries, and why each happened.
  entries.push(item('Connection Log…', { kind: 'showConnectionLog', machineId }));
  // A mesh computer leaves with the roster, never from here (C41).
  if (machine.isMesh !== true) {
    entries.push(SEPARATOR);
    entries.push(item('Remove Machine…', { kind: 'removeMachine', machineId }));
  }
  return entries;
}

function workspaceMenu(workspace: Workspace): SidebarMenuEntry[] {
  const agentIds = workspaceAgentIds(workspace);
  const agentCount = agentIds.length;
  let title: string;
  if (agentCount === 0) title = 'Close Workspace';
  else if (agentCount === 1 && tabCount(workspace) === 1) title = 'Kill Agent';
  else if (agentCount === 1) title = 'Close Workspace (1 agent)';
  else title = `Close Workspace (${String(agentCount)} agents)`;
  return [
    item('Rename…', { kind: 'renameWorkspace', workspaceId: workspace.id }),
    SEPARATOR,
    item(title, { kind: 'killWorkspace', workspaceId: workspace.id, agentIds }),
  ];
}

function aliveCount(agents: readonly AgentModel[]): number {
  return agents.filter(isAgentAlive).length;
}

function worktreeMenu(worktree: WorktreeModel, projectId: string): SidebarMenuEntry[] {
  const entries: SidebarMenuEntry[] = [];
  const alive = aliveCount(worktree.agents);
  const worktreeId = worktree.id;
  if (alive > 0) {
    entries.push(
      item(`Kill All Agents (${String(alive)})`, {
        kind: 'killWorktreeAgents',
        projectId,
        worktreeId,
      }),
    );
    entries.push(SEPARATOR);
  }
  entries.push(
    item('Remove Locally Only…', {
      kind: 'deleteWorktree',
      projectId,
      worktreeId,
      localOnly: true,
    }),
    item('Remove Locally and From GitHub…', {
      kind: 'deleteWorktree',
      projectId,
      worktreeId,
      localOnly: false,
    }),
  );
  return entries;
}

function projectMenu(project: ProjectSnapshot, context: SidebarMenuContext): SidebarMenuEntry[] {
  const projectId = project.projectId;
  const entries: SidebarMenuEntry[] = [];
  const alive = aliveCount(projectAllAgents(project));
  if (alive > 0) {
    entries.push(
      item(`Kill All Agents (${String(alive)})`, { kind: 'killAllProjectAgents', projectId }),
    );
    entries.push(SEPARATOR);
  }
  // A repository with no identifying remote can get one (MESH-PROJ.3).
  if (isUnpublished(project)) {
    entries.push(item('Publish…', { kind: 'publishProject', projectId }));
    entries.push(SEPARATOR);
  }
  const isRemote = projectIsRemote(project);
  if (isRemote && project.layoutError !== null) {
    entries.push(item('Retry Layout', { kind: 'retryLayout', projectId }));
  }
  if (isRemote) {
    // Hiding is this device's choice; removing changes the machine for every device.
    entries.push(item(`Hide on This ${SIDEBAR_DEVICE}…`, { kind: 'hideProject', projectId }));
    entries.push(
      item(`Remove from ${machineName(project, context)}…`, {
        kind: 'removeProject',
        projectId,
      }),
    );
  } else {
    entries.push(item('Remove Project…', { kind: 'removeProject', projectId }));
  }
  return entries;
}

export function machineName(project: ProjectSnapshot, context: SidebarMenuContext = {}): string {
  return context.machineName?.(project) ?? 'Machine';
}

// MARK: - Confirmations

/** A confirmation a sidebar action asks for before it runs. */
export interface SidebarConfirmation {
  readonly title: string;
  readonly message: string;
  readonly confirmTitle: string;
}

function confirmation(title: string, message: string, confirmTitle = 'Kill All') {
  return { title, message, confirmTitle };
}

/** Closing a remote project drops its file tabs, edits included. */
function unsavedWarning(names: readonly string[]): string {
  return names.length === 0 ? '' : ` Unsaved changes to ${names.join(', ')} will be lost.`;
}

function plural(count: number): string {
  return count === 1 ? '' : 's';
}

function unsavedFileNames(
  project: ProjectSnapshot,
  context: SidebarMenuContext,
): readonly string[] {
  if (!projectIsRemote(project)) return [];
  return context.unsavedFileNames?.(project) ?? [];
}

export const sidebarConfirmation = {
  /** `unsaved` is `MachineState.unsavedFileNames` across the machine's projects. */
  removeMachine(machine: MachineSnapshot, unsaved: readonly string[] = []): SidebarConfirmation {
    return confirmation(
      `Remove ${machine.name}?`,
      'PurePoint will close its connection and forget it. The daemon, projects and agents on ' +
        `${machine.name} keep running and are not changed.` +
        unsavedWarning(unsaved),
      'Remove',
    );
  },

  closeWorkspace(agentCount: number): SidebarConfirmation {
    return confirmation(
      'Close this workspace?',
      `This will kill ${String(agentCount)} agents across its panes.`,
      'Close',
    );
  },

  killWorktreeAgents(worktree: WorktreeModel): SidebarConfirmation {
    const alive = aliveCount(worktree.agents);
    return confirmation(
      `Kill All Agents in ${worktree.branch}?`,
      `This will kill ${String(alive)} running agent${plural(alive)} in this worktree.`,
    );
  },

  deleteWorktree(worktree: WorktreeModel, localOnly: boolean): SidebarConfirmation {
    const alive = aliveCount(worktree.agents);
    const agentNote =
      alive > 0 ? `This will stop ${String(alive)} running agent${plural(alive)}. ` : '';
    const remoteNote = localOnly
      ? 'The GitHub branch will be kept.'
      : 'The GitHub branch will also be deleted if it exists.';
    return confirmation(
      `Remove ${worktree.branch} ${localOnly ? 'locally only' : 'locally and from GitHub'}?`,
      `${agentNote}The worktree directory and local branch will be deleted. Unsaved changes and local-only commits may be lost. ${remoteNote}`,
      localOnly ? 'Remove Locally Only' : 'Remove Locally and From GitHub',
    );
  },

  killAllProjectAgents(project: ProjectSnapshot): SidebarConfirmation {
    const alive = aliveCount(projectAllAgents(project));
    return confirmation(
      `Kill All Agents in ${projectName(project)}?`,
      `This will kill ${String(alive)} running agent${plural(alive)} in this project.`,
    );
  },

  hideProject(project: ProjectSnapshot, context: SidebarMenuContext = {}): SidebarConfirmation {
    return confirmation(
      `Hide ${projectName(project)}?`,
      `This hides the project in PurePoint on this ${SIDEBAR_DEVICE}. Nothing on the remote machine is changed.` +
        unsavedWarning(unsavedFileNames(project, context)),
      'Hide',
    );
  },

  removeProject(project: ProjectSnapshot, context: SidebarMenuContext = {}): SidebarConfirmation {
    const name = projectName(project);
    const isRemote = projectIsRemote(project);
    const machine = isRemote ? machineName(project, context) : null;
    const alive = projectAllAgents(project).filter(
      (agent) => isAgentAlive(agent) && !agent.suspended,
    ).length;
    const agents =
      alive === 0
        ? ''
        : ` Its ${String(alive)} running agent` +
          (alive === 1 ? ' is suspended' : 's are suspended') +
          ' and can be resumed once the project is added again.';
    return confirmation(
      machine === null ? `Remove ${name}?` : `Remove ${name} from ${machine}?`,
      `It disappears from PurePoint on ${machine ?? `this ${SIDEBAR_DEVICE}`} and every device connected to it.` +
        agents +
        ' Sessions that cannot be resumed are stopped. The checkout, Git data and .pu/ are kept.' +
        unsavedWarning(unsavedFileNames(project, context)),
      'Remove',
    );
  },
};
