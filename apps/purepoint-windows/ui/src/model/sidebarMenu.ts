// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarMenuModel.swift (WIN-6.5).
//
// The sidebar's menus and the confirmations their actions ask for. Each entry carries an action
// descriptor naming what it acts on — never a callback — so the view only renders entries and
// WIN-7.8 maps each descriptor to its daemon request or app command.

import type { Workspace } from './workspace.ts';
import { tabCount, workspaceAgentIds } from './workspace.ts';
import { type AgentModel, type WorktreeModel, isAgentAlive } from './workspaceModel.ts';
import {
  type ProjectSnapshot,
  type SidebarNode,
  projectAllAgents,
  projectIsRemote,
  projectName,
} from './sidebarItem.ts';
import { type CheckoutLocation, type ProjectGroup, unreachableReason } from './projectGroup.ts';
import { isUnpublished } from './publishProject.ts';
import type { OpenAtTarget } from './openAtComputer.ts';
import { MESH_ADMIN_TEXTS, type MeshActionGate, type MeshActionId } from './meshGrants.ts';

/**
 * The device a hidden project stays hidden on — "Mac" on the Mac, "iPad" on the iPad. Windows
 * names itself "PC"; every other word of the labels is the Mac's.
 */
export const SIDEBAR_DEVICE = 'PC';

/** Why a machine's Rename… and Remove from mesh… are off. */
export const NOT_MESH_ADMIN = `Only a mesh admin can rename or remove machines. You can make this ${SIDEBAR_DEVICE} an admin in Settings › Machines & devices.`;

// MARK: - Menus

/** Everything a sidebar row's menus can do, with the ids each action addresses. */
export type SidebarMenuAction =
  | { readonly kind: 'connectMachine'; readonly machineId: string }
  | { readonly kind: 'showConnectionLog'; readonly machineId: string }
  /** Rename… and Remove from mesh… on a machine: `memberId` is its ID in the roster. */
  | { readonly kind: 'renameMachine'; readonly memberId: string; readonly name: string }
  | { readonly kind: 'removeMachine'; readonly memberId: string; readonly name: string }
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
  /** Convert… a project whose worktree manifest predates the current format (`migrate_worktrees`). */
  | { readonly kind: 'convertWorktrees'; readonly projectId: string }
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
    case 'convertWorktrees':
    case 'publishProject':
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
      /** Drawn in red. */
      readonly isDestructive?: boolean;
    }
  | { readonly type: 'separator' };

function item(title: string, action: SidebarMenuAction, isEnabled = true): SidebarMenuEntry {
  return { type: 'action', title, action, isEnabled };
}

const SEPARATOR: SidebarMenuEntry = { type: 'separator' };

/**
 * What the menus read from `AppState` beyond the row itself. Every member is optional: an absent
 * one behaves as the Mac does with no `AppState` attached (no sibling order, the machine called
 * "Machine", nothing unsaved).
 */
export interface SidebarMenuContext {
  /** The IDs of the projects in this client's order: Move Up/Down step among these. */
  readonly projectGroupIds?: () => readonly string[];
  /**
   * This PC's mesh as a machine's Rename… and Remove from mesh… need it: the machine's roster entry
   * (null `machineId`: this PC) and whether this PC is an admin. Null outside a mesh.
   */
  readonly meshMember?: (
    machineId: string | null,
  ) => { readonly id: string; readonly name: string; readonly byAdmin: boolean } | null;
  /** The name of the machine a remote project lives on. */
  readonly machineName?: (project: ProjectSnapshot) => string | null;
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
    // The same grant as adding or reopening a project there (`projects`).
    case 'convertWorktrees':
      return { id: 'addProject' };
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
    case 'projectGroup':
      return meshGated(projectGroupMenu(node.group, context), null, null, context);
    case 'computer':
      return computerMenu(node.location, context);
    case 'addProjectPrompt':
    case 'section':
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
 * A machine row's menu: Connect once the user disconnected it (MESH-TREE.1), then, in a mesh,
 * Rename… and Remove from mesh…. This PC's daemon signs those, so the machine can be offline; only
 * an admin's may. This PC leaves its mesh in Settings.
 */
function computerMenu(location: CheckoutLocation, context: SidebarMenuContext): SidebarMenuEntry[] {
  const { machineId } = location;
  const entries: SidebarMenuEntry[] = [];
  if (machineId !== null && location.health.kind === 'disconnected') {
    entries.push(item(`Connect ${location.name}`, { kind: 'connectMachine', machineId }));
  }
  const member = context.meshMember?.(machineId) ?? null;
  if (member === null) return entries;
  const { id: memberId, name, byAdmin } = member;
  const gate = byAdmin ? {} : { tooltip: NOT_MESH_ADMIN };
  if (entries.length > 0) entries.push(SEPARATOR);
  entries.push({
    type: 'action',
    title: MESH_ADMIN_TEXTS.rename,
    action: { kind: 'renameMachine', memberId, name },
    isEnabled: byAdmin,
    ...gate,
  });
  if (machineId === null) return entries;
  entries.push(SEPARATOR, {
    type: 'action',
    title: MESH_ADMIN_TEXTS.remove,
    action: { kind: 'removeMachine', memberId, name },
    isEnabled: byAdmin,
    isDestructive: true,
    ...gate,
  });
  return entries;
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
 * A project row's menu: each checkout's own actions (the project row is its main checkout), under
 * its computer's name when there are several; Open at <computer>… for each connected computer
 * without a checkout of it; then moving the whole project among the others (by project ID).
 */
function projectGroupMenu(group: ProjectGroup, context: SidebarMenuContext): SidebarMenuEntry[] {
  const entries: SidebarMenuEntry[] = [];
  for (const checkout of group.checkouts) {
    const { project, location } = checkout;
    let own = meshGated(
      projectMenu(project, context),
      location.machineId,
      project.projectId,
      context,
    );
    // Which computer's checkout these act on: the reason it can't be reached names it too.
    const reason = unreachableReason(location);
    if (reason !== null) {
      own = unreachable(own, reason, location.machineId ?? '');
    } else if (group.checkouts.length > 1) {
      own.unshift(
        item(
          location.name,
          { kind: 'showConnectionLog', machineId: location.machineId ?? '' },
          false,
        ),
      );
    }
    if (entries.length > 0) entries.push(SEPARATOR);
    entries.push(...own);
  }
  const openAt = (context.openAtTargets?.(group) ?? []).map((target) =>
    item(`Open at ${target.name}…`, {
      kind: 'openAtComputer',
      groupId: group.id,
      machineId: target.machineId,
    }),
  );
  if (openAt.length > 0) {
    if (entries.length > 0) entries.push(SEPARATOR);
    entries.push(...openAt);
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
  // A worktree manifest in an older format blocks the project until it is converted.
  if (project.worktreeMigrationRequired === true) {
    entries.push(item('Convert…', { kind: 'convertWorktrees', projectId }));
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

/** What `migrate_worktrees` previewed for Convert…: the worktrees it would convert, and the backup. */
export interface WorktreeMigrationPreview {
  readonly worktreeCount: number;
  readonly backup: string | null;
}

/** The computer a project lives on, as the conversion's words name it. */
function conversionComputer(project: ProjectSnapshot, context: SidebarMenuContext): string {
  return projectIsRemote(project) ? machineName(project, context) : `this ${SIDEBAR_DEVICE}`;
}

/** The notice after Convert…, only when agents were waiting to be recovered (null: none). */
export function worktreeConversionNotice(
  project: ProjectSnapshot,
  recoveryNeeded: boolean,
  context: SidebarMenuContext = {},
): string | null {
  if (!recoveryNeeded) return null;
  const relaunch = projectIsRemote(project)
    ? `Relaunch PurePoint on ${machineName(project, context)} once to recover them.`
    : 'Relaunch PurePoint once to recover them.';
  return (
    `${projectName(project)} converted. ` +
    `Some agents in this project were waiting to be recovered. ${relaunch}`
  );
}

export const sidebarConfirmation = {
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

  convertWorktrees(
    project: ProjectSnapshot,
    preview: WorktreeMigrationPreview,
    context: SidebarMenuContext = {},
  ): SidebarConfirmation {
    const computer = conversionComputer(project, context);
    const count = preview.worktreeCount;
    const what =
      count === 0
        ? `this project's manifest on ${computer}`
        : `${String(count)} worktree${plural(count)} on ${computer}`;
    const backup =
      preview.backup === null
        ? ''
        : ` The original manifest is kept as a backup at ${preview.backup}.`;
    return confirmation(
      `Convert worktrees for ${projectName(project)}?`,
      `PurePoint will convert ${what} to the current format.` + backup,
      'Convert',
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
