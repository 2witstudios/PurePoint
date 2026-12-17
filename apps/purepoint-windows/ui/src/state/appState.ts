// Port of apps/purepoint-macos/purepoint-macos/State/AppState.swift (WIN-6.0).
//
// The multi-project container: one ProjectState per open project, the machines reachable over
// SSH, Point Guard's folders, the active project and sidebar selection, pending selections and the
// daemon error banner. It follows the local daemon's registered projects, and owns the app-wide
// listeners for the backend's events, forwarding each to the project it names.
//
// Shape (DEC-14): what Swift's `@Observable` publishes lives in a Zustand store (`app.store`);
// `projectRevision` advances whenever any project's own store changes, so a view that projects
// `projectSnapshots()` re-renders. The sidebar consumes `projectSnapshots()` and
// `machineSnapshots()` (WIN-6.5's `ProjectSnapshot` / `MachineSnapshot`).
//
// Differences from Swift:
// - Agent signal notifications (WIN-7.7): the window's focus stands in for `NSApp.isActive` and
//   the key window (`setWindowFocused`), and a notification's route is checked against the
//   project's status as last reported, not a fresh `status` request (the status subscription
//   streams every change, so the reported status is current).
// - Machines (WIN-8.14) arrive through the injected `MachineDirectory` (the app's is
//   `TauriMachineDirectory`); the machine list stays empty without one. Remote projects' status,
//   grid and subscription events carry their machine's id and go to that machine's project.
// - The binary watcher that restarts an updated daemon is the backend's (WIN-5.3 lifecycle).
// - Canonical paths: the daemon reports the roots it registered and the Windows app opens them
//   as reported, so no `realpath` step is needed to match them.
// - Library screens' states (agents hub, schedules, triggers) are their own leaves (WIN-8.x).

import { samePath } from '../model/fileNode';
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { Machine } from '../model/machine';
import type { Response, WorkspaceAnswer, WorktreeMigrationReport } from '../protocol';
import type { ConnectionLogEntry } from '../model/machineConnectionPolicy';
import { type DaemonRefusal, refusalMessage } from '../model/meshMachines';
import { MachineOpenProjectError } from './machineStateOpenProject';
import { type AgentModel, agentSignalPresentation, isAgentAlive } from '../model/workspaceModel';
import { makeSignalAlertAgent, type SignalAlertAgent } from '../model/agentSignalPolicy';
import {
  type AgentSignalDestination,
  type SignalRoutingTarget,
  destinationMatches,
  isSignalVisible,
  signalRoutingTarget,
} from '../model/agentSignalRouting';
import { opaqueKey, signalQualificationKey } from '../model/agentSignalSnapshot';
import { isPointGuard, workspaceSurfaces } from '../model/workspace';
import type { AgentSignalNotifications } from '../services/agentSignalNotifications';
import { parseProjectKey, projectKey, projectKeyId } from '../model/projectKey';
import { sortedByProjectOrder } from '../model/projectOrder';
import {
  type CheckoutHealth,
  type ProjectGroup,
  type ProjectIdentity,
  ONLINE,
  groupIndexBefore,
  identitiesByRoot,
  identityFromWire,
  isLocalLocation,
  localLocation,
  machineLocation,
  movingGroup,
  nextLocalDaemonHealth,
  stepTarget,
  unreachableReason,
} from '../model/projectGroup';
import { LOCAL_COMPUTER_NAME, sidebarProjectGroups } from '../model/sidebarOutline';
import type {
  MachineSnapshot,
  ProjectSnapshot,
  SidebarSelection,
  WorktreeDestination,
} from '../model/sidebarItem';
import {
  isDaemonRunning,
  projectGroupRowKey,
  selection as sidebarSelection,
} from '../model/sidebarItem';
import { PublishProjectError } from '../model/publishProject';
import {
  type OpenAtTarget,
  CloneProjectError,
  cancelCloneRequest,
  cloneProjectRequest,
  openAtTargets,
  speaksProjectPlacement,
  suggestCloneDirRequest,
} from '../model/openAtComputer';
import { updateActiveProject } from '../model/sidebarOutline';
import {
  loadWorktreeSelection,
  loadWorkspaceSelection,
  saveWorktreeSelection,
  saveWorkspaceSelection,
  type SelectionStorage,
} from '../model/workspaceSelection';
import { daemonBannerMessage, onDaemonState, type DaemonConnectionState } from '../services/daemon';
import {
  decodeCloneFrame,
  decodePublishProjectResult,
  decodeSuggestedCloneDir,
  localDaemonClient,
  type DaemonRequester,
  type DaemonStreamRequester,
} from '../services/daemonConnection';
import { backendStreamRequester, DaemonStreamEnded } from '../services/daemonStream';
import {
  answerWorkspace,
  onProjectsChanged,
  onStatusEvent,
  onSubscriptionState,
  onWorkspaceEvent,
  startProjectsSubscription,
  stopProjectsSubscription,
  type CloneProgress,
  type CloneProjectResult,
  type ProjectsChanged,
  type PublishProjectRequest,
  type PublishProjectResult,
  type StatusEvent,
  type SubscriptionStateEvent,
  type WorkspaceEvent,
} from '../services/subscriptions';
import { onManifestChanged, type ManifestChanged } from '../services/watchers';
import { DaemonWorkspaceService, type WorkspaceService } from '../services/workspaceService';
import type { CachedWorkspacePersistence } from './cachedWorkspacePersistence';
import {
  ProjectState,
  type NewWorktreeSpawnRequest,
  type ProjectEnvironment,
  type ProjectStateOwner,
} from './projectState';
import {
  resolvePendingWorkspaceSelection as resolvePending,
  type WorkspaceRegistry,
} from './workspaceRegistry';

import { type MachineHome, addGitProject, readMachineHome } from './machineHome.ts';
import type { SettingsSection } from '../views/settings/SettingsSection.ts';
import { type SidebarExpansionState, useSidebarExpansionStore } from './sidebarExpansionStore.ts';
import {
  type LocationOption,
  type NewWorktreeOutcome,
  defaultLocation,
  isFullCommit,
  launchErrorMessage,
  locationKey,
  locationOptions,
  showsLocationPicker,
  withProjectLocations,
} from '../model/locationPicker.ts';
import {
  type MeshFollower,
  detachedMeshBackend,
  MeshFollower as Follower,
  sharedMeshFollower,
} from '../services/meshStream.ts';
import { pickerLocation, storedLastLocation, storedLocation } from '../model/projectSettings.ts';
import { type NewWorktreeDialogTarget, useNewWorktreeDialog } from './newWorktreeDialog.ts';
import type { WorktreeFetchFailed } from '../services/subscriptions.ts';

// MARK: - Machines seam (WIN-8.14)

export type { Machine } from '../model/machine';

/**
 * What AppState asks of a machine's live state (Swift `MachineState`; the app's is
 * `LiveMachineState` in `machineState.ts`).
 */
export interface MachineState {
  actionError?: string | null;
  /** The refusal behind `actionError`, when the daemon sent one (Grant… on a refusal, ruling 17). */
  readonly actionRefusal?: DaemonRefusal | null;
  /** Show `message` on the machine row, with the refusal behind it. */
  failAction?(message: string, refusal: DaemonRefusal | null): void;
  readonly machine: Machine;
  readonly projects: readonly ProjectState[];
  readonly homeWorkspace?: ProjectState | null;
  /** Gives each project the identity its daemon reported (by root). */
  applyIdentities?(identities: ReadonlyMap<string, ProjectIdentity | null>): void;
  /** Read the daemon's projects again (a clone just registered one, MESH-PROJ.4). */
  refreshProjects?(): Promise<void>;
  /** A push from the machine's own `subscribe_projects` stream (roots and identities). */
  handleProjectsChanged?(event: ProjectsChanged): void;
  /**
   * The protocol the machine's daemon reported in its last `health_report` while running; null
   * or absent while unknown. Open at… is offered only from protocol 24 (C5 Rev 2.1, C7).
   */
  readonly daemonProtocol?: number | null;
  discoverHome?(): Promise<ProjectState>;
  addGitProject?(root: string, scope: string): Promise<void>;
  /** The machine's daemon, through the backend's ssh relay. */
  readonly client: DaemonRequester;
  snapshot(): MachineSnapshot;
  update(from: Machine): void;
  connect(): void;
  /** `remember`: stay disconnected at the next launch (an explicit Disconnect). */
  /** `forgetting`: drop its checkouts and their snapshot too (Remove Machine). */
  disconnect(options?: {
    readonly keepUnsaved?: boolean;
    readonly remember?: boolean;
    readonly forgetting?: boolean;
  }): void;
  startDaemon(): void;
  showHiddenProjects(): void;
  dismissError(): void;
  /** Register a folder on the machine as a project (`init`); rejects with the daemon's refusal. */
  openProject(root: string): Promise<void>;
  hideProject(root: string): void;
  removeProject(root: string, suspendAgents: boolean): Promise<void>;
  /** Swift `unsavedFileNames`: files with unsaved edits across the machine's projects. */
  readonly unsavedFileNames?: readonly string[];
  /** Swift `unsavedFileNames(in:)`. */
  unsavedFileNamesIn?(project: ProjectState): string[];
  /** The last drops and recoveries, oldest first (machines.md MACH-018). */
  readonly connectionLog?: readonly ConnectionLogEntry[];
}

/** What `migrate_worktrees` answered (`AppState.migrateWorktrees`). */
export interface WorktreeMigrationOutcome {
  readonly report: WorktreeMigrationReport;
  /** Agents were waiting to be recovered: relaunching PurePoint there recovers them. */
  readonly recoveryNeeded: boolean;
}

/** The machine registry and how machine states are made (Swift `MachineRegistryStore`). */
export interface MachineDirectory {
  readonly displayPath: string;
  load(): Promise<Machine[]>;
  add(name: string, sshHost: string, id?: string): Promise<Machine>;
  remove(id: string): Promise<void>;
  /** Turn trusted SSH on or off (D-H5): only a trusted machine is relayed over SSH. */
  setTrusted(id: string, trusted: boolean): Promise<Machine>;
  isUserDisconnected(id: string): boolean;
  makeState(machine: Machine, appState: AppState): MachineState;
  /** Watch the registry file; returns the stop function. */
  watch?(onChange: () => void): () => void;
  /** Forget the checkout snapshots of every computer not in `ids` (Swift `retain(machineIds:)`). */
  retainSnapshots?(ids: ReadonlySet<string>): void;
}

// MARK: - Observable state

export interface AppStateFields {
  /** Local projects, in sidebar order. Remote projects belong to their machine. */
  readonly projects: readonly ProjectState[];
  /** Machines reachable over SSH, each with the projects its daemon has registered. */
  readonly machines: readonly MachineState[];
  /** Unknown until Pi reports its actual configured folder. */
  readonly pointGuardRoot: string | null;
  /** The active project's key (`ProjectKey` id): its root for local projects. */
  readonly activeProjectRoot: string | null;
  /** The shell starts on Dashboard before its first selection-change callback. */
  readonly activeSidebarSelection: SidebarSelection | null;
  readonly daemonError: string | null;
  readonly toast: string | null;
  /** The local daemon connection (the backend's `daemon-state`). */
  readonly daemonConnection: DaemonConnectionState;
  /**
   * This computer's daemon as the Local checkouts show it, from the live connection to it:
   * online while connected, "Daemon stopped" when it could not be started or is lost
   * mid-session until it is back (MESH-TREE.1).
   */
  readonly localDaemonHealth: CheckoutHealth;
  /**
   * The protocol this computer's daemon reported while connected; null while unknown. Open at…
   * offers this PC only from protocol 24 (C5 Rev 2.1, C7).
   */
  readonly localDaemonProtocol: number | null;
  readonly showSettings: boolean;
  /** A Settings section to show, asked for by a link such as Point Guard's Open Devices. */
  readonly requestedSettingsSection: SettingsSection | null;
  /** Agent ID a spawn just returned. Resolved to its workspace once the manifest lands. */
  readonly pendingSelectAgentId: string | null;
  readonly pendingWorktreeDestination: WorktreeDestination | null;
  /** Workspace to select once the sidebar has it: used to restore the last session. */
  readonly pendingSelectWorkspaceId: string | null;
  readonly pendingFocusAgentId: string | null;
  /** A notification's agent to select and focus, consumed by the shell (WIN-7.7). */
  readonly pendingSignalDestination: AgentSignalDestination | null;
  /** Advances when any project's (or machine's) own state changes. */
  readonly projectRevision: number;
  /**
   * Project order by project ID, from the hub-side project settings (MESH-PROJ.6), so every client
   * of the mesh shows it. Before the first move it is empty and the daemons' saved order stands.
   */
  readonly projectGroupOrder: readonly string[];
}

/** Key/value storage (Swift `UserDefaults.standard`). */
export type AppStorage = SelectionStorage;

export interface AppStateOptions {
  readonly registry?: WorkspaceRegistry | null;
  /** The registry's cached persistence, opened per local project. */
  readonly persistence?: CachedWorkspacePersistence | null;
  readonly service?: WorkspaceService;
  readonly client?: DaemonRequester;
  /** How an opened project starts (tests pass one that does nothing). */
  readonly startProject?: (project: ProjectState, source?: 'picker' | 'legacy') => void;
  /** Whether `restoreProjects` follows the local daemon's project list (off in tests). */
  readonly followsLocalDaemon?: boolean;
  readonly storage?: AppStorage | null;
  /** `%USERPROFILE%`, for `isTooBroadProjectRoot`. */
  readonly homeDirectory?: string | null;
  /** Whether a folder exists (an unmounted drive's project waits for the next report). */
  readonly pathExists?: (path: string) => boolean;
  readonly machines?: MachineDirectory | null;
  readonly projectEnvironment?: Partial<ProjectEnvironment>;
  /** Toasts and the taskbar badge (WIN-7.7); none unless given. */
  readonly signalNotifications?: AgentSignalNotifications | null;
  /** The sidebar's closed rows (tests pass their own); defaults to the app's. */
  readonly sidebarExpansion?: {
    getState(): Pick<SidebarExpansionState, 'closedRowKeys' | 'record'>;
  };
  /**
   * The streamed-reply channel to a computer's daemon (null `machineId`: this PC), which a C5
   * clone needs for its progress frames. The backend's streamed-request command by default.
   */
  readonly cloneStreams?: (machineId: string | null) => DaemonStreamRequester;
  /**
   * The mesh follower whose stream carries the hub-side project settings (MESH-PROJ.6): the
   * project order and each project's last location. The app's by default; one following no daemon
   * when `followsLocalDaemon` is off.
   */
  readonly mesh?: MeshFollower;
  /** Shows the New worktree dialog (tests pass their own); defaults to the shell's. */
  readonly showNewWorktreeDialog?: (target: NewWorktreeDialogTarget | null) => void;
  /** Replaces an open dialog's options; the shell's dialog store by default. */
  readonly updateNewWorktreeDialog?: (
    target: NewWorktreeDialogTarget,
    options: readonly LocationOption[],
  ) => void;
  /**
   * Asks this computer's daemon where a project's worktrees can go (`ProjectLocations`); null when
   * it can't say. The local daemon by default.
   */
  readonly projectLocations?: (projectRoot: string) => Promise<Response | null>;
}

const OPEN_PROJECTS_KEY = 'PurePointOpenProjects';
const POINT_GUARD_FOLDERS_KEY = 'PurePointPointGuardFolders';

function defaultStorage(): AppStorage | null {
  try {
    return globalThis.localStorage;
  } catch {
    return null;
  }
}

function readList(storage: AppStorage | null, key: string): string[] | null {
  try {
    const raw = storage?.getItem(key) ?? null;
    if (raw === null) return null;
    const parsed = JSON.parse(raw) as unknown;
    return Array.isArray(parsed) ? parsed.filter((item) => typeof item === 'string') : null;
  } catch {
    return null;
  }
}

function writeList(storage: AppStorage | null, key: string, list: readonly string[] | null): void {
  try {
    if (list === null) storage?.removeItem(key);
    else storage?.setItem(key, JSON.stringify(list));
  } catch {
    // Not worth failing over.
  }
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return String(error);
}

/** A path with `\` separators, no trailing separator, lowercased (Windows paths ignore case). */
function comparablePath(path: string): string {
  const unified = path.replace(/\//g, '\\');
  const trimmed = /^[A-Za-z]:\\$/.test(unified) ? unified : unified.replace(/\\+$/, '');
  return trimmed.toLowerCase();
}

/**
 * Whether a path is too broad to open as a project: a filesystem or drive root, the home folder,
 * or an ancestor of it. Mirrors the daemon's `is_too_broad_project_root`.
 */
export function isTooBroadProjectRoot(path: string, homeDirectory: string | null): boolean {
  const canonical = comparablePath(path);
  if (canonical === '\\' || canonical === '' || /^[a-z]:\\?$/.test(canonical)) return true;
  if (homeDirectory !== null) {
    const home = comparablePath(homeDirectory);
    if (home === canonical || home.startsWith(canonical + '\\')) return true;
  }
  return false;
}

/** The path normalized the way `URL.standardizedFileURL.path` normalizes it: no `.`/`..`. */
function standardizedPath(path: string): string {
  const separator = path.includes('\\') || /^[A-Za-z]:/.test(path) ? '\\' : '/';
  const parts = path.split(/[\\/]+/);
  const out: string[] = [];
  for (const part of parts) {
    if (part === '.') continue;
    if (part === '..') {
      if (out.length > 1) out.pop();
      continue;
    }
    out.push(part);
  }
  const joined = out.join(separator);
  return joined.length > 1 ? joined.replace(/[\\/]+$/, '') : joined;
}

// MARK: - AppState

export class AppState implements ProjectStateOwner {
  readonly store: StoreApi<AppStateFields>;
  registry: WorkspaceRegistry | null;
  localHome: ProjectState | null = null;

  private readonly persistence: CachedWorkspacePersistence | null;
  private readonly service: WorkspaceService;
  private readonly daemon: DaemonRequester;
  private readonly startProjectFn: NonNullable<AppStateOptions['startProject']>;
  private readonly followsLocalDaemon: boolean;
  private readonly storage: AppStorage | null;
  private homeDirectory: string | null;
  private readonly pathExists: (path: string) => boolean;
  private readonly machineDirectory: MachineDirectory | null;
  private readonly projectEnvironment: Partial<ProjectEnvironment> | undefined;

  /** Folder-backed daemon state for Point Guard, kept out of the project sidebar. */
  private readonly pointGuardProjects = new Map<string, ProjectState>();
  /** Ownership survives project promotion and lazy workspace restoration. */
  private readonly pointGuardFolders = new Set<string>();
  /** Point Guard folders the user also opened as sidebar projects. */
  /** Whether the first local project list reopens last session's sidebar (and resumes it). */
  private resumesOnFirstLocalList = false;
  private followingLocalProjects = false;
  /** The local daemon's projects as last reported; null until the first report. */
  private lastLocalProjects: Set<string> | null = null;
  private readonly projectUnsubscribers = new Map<ProjectState, () => void>();
  private stopMachineWatcher: (() => void) | null = null;
  private readonly signalNotifications: AgentSignalNotifications | null;
  private readonly cloneStreams: (machineId: string | null) => DaemonStreamRequester;
  private readonly mesh: MeshFollower;
  private readonly showNewWorktreeDialog: (target: NewWorktreeDialogTarget | null) => void;
  private readonly updateNewWorktreeDialog: (
    target: NewWorktreeDialogTarget,
    options: readonly LocationOption[],
  ) => void;
  private readonly projectLocations: (projectRoot: string) => Promise<Response | null>;
  private readonly sidebarExpansion: {
    getState(): Pick<SidebarExpansionState, 'closedRowKeys' | 'record'>;
  };
  /** Whether the main window has focus; assumed until the window reports otherwise. */
  private windowFocused = true;
  private savedWorktreeDestination: WorktreeDestination | null;

  constructor(options: AppStateOptions = {}) {
    this.registry = options.registry ?? null;
    this.persistence = options.persistence ?? null;
    this.daemon = options.client ?? localDaemonClient;
    this.service = options.service ?? new DaemonWorkspaceService(this.daemon);
    this.startProjectFn =
      options.startProject ??
      ((project, source) => {
        project.startWatching(source);
      });
    this.followsLocalDaemon = options.followsLocalDaemon ?? true;
    this.storage = options.storage === undefined ? defaultStorage() : options.storage;
    this.savedWorktreeDestination = loadWorktreeSelection(this.storage);
    this.homeDirectory = options.homeDirectory ?? null;
    this.pathExists = options.pathExists ?? (() => true);
    this.machineDirectory = options.machines ?? null;
    this.projectEnvironment = options.projectEnvironment;
    this.signalNotifications = options.signalNotifications ?? null;
    this.sidebarExpansion = options.sidebarExpansion ?? useSidebarExpansionStore;
    // The backend has no streamed-request command yet, so the app has no clone channel (MESH-PROJ.4).
    this.cloneStreams = options.cloneStreams ?? backendStreamRequester;
    this.mesh =
      options.mesh ??
      (this.followsLocalDaemon ? sharedMeshFollower() : new Follower(detachedMeshBackend));
    this.showNewWorktreeDialog =
      options.showNewWorktreeDialog ??
      ((target) => {
        useNewWorktreeDialog.getState().open(target);
      });
    this.updateNewWorktreeDialog =
      options.updateNewWorktreeDialog ??
      ((target, next) => {
        useNewWorktreeDialog.getState().update(target, next);
      });
    this.projectLocations =
      options.projectLocations ??
      ((projectRoot) =>
        this.daemon
          .send({ type: 'project_locations', project_root: projectRoot })
          .catch(() => null));
    this.store = createStore<AppStateFields>()(() => ({
      projects: [],
      machines: [],
      pointGuardRoot: null,
      activeProjectRoot: null,
      activeSidebarSelection: sidebarSelection.nav('dashboard'),
      daemonError: null,
      toast: null,
      daemonConnection: { state: 'idle' },
      localDaemonHealth: ONLINE,
      localDaemonProtocol: null,
      showSettings: false,
      requestedSettingsSection: null,
      pendingSelectAgentId: null,
      pendingWorktreeDestination: null,
      pendingSelectWorkspaceId: null,
      pendingFocusAgentId: null,
      pendingSignalDestination: null,
      projectRevision: 0,
      projectGroupOrder: this.mesh.store.getState().projectSettings.order,
    }));
    // The order shown follows the hub-side document (a change made here included, until the
    // daemon answers; a refusal puts the daemon's back).
    this.mesh.store.subscribe((state, before) => {
      if (state.projectSettings.order !== before.projectSettings.order) {
        this.store.setState({ projectGroupOrder: state.projectSettings.order });
      }
    });
  }

  /** Ask for a change to the hub-side project settings; a refusal is said in a toast. */
  private updateProjectSettings(
    change: Parameters<MeshFollower['updateProjectSettings']>[0],
  ): void {
    void this.mesh.updateProjectSettings(change).then((refusal) => {
      if (refusal !== null) this.showError(refusal.message);
    });
  }

  /** This computer's member ID in its mesh, or null outside one. */
  private get thisMember(): string | null {
    return this.mesh.roster?.thisMember ?? null;
  }

  // MARK: Observable accessors

  private get s(): AppStateFields {
    return this.store.getState();
  }

  get projects(): readonly ProjectState[] {
    return this.s.projects;
  }

  get machines(): readonly MachineState[] {
    return this.s.machines;
  }

  get activeProjectRoot(): string | null {
    return this.s.activeProjectRoot;
  }

  set activeProjectRoot(root: string | null) {
    this.store.setState({ activeProjectRoot: root });
  }

  get activeSidebarSelection(): SidebarSelection | null {
    return this.s.activeSidebarSelection;
  }

  get daemonError(): string | null {
    return this.s.daemonError;
  }

  get pointGuardRoot(): string | null {
    return this.s.pointGuardRoot;
  }

  get pendingSelectWorkspaceId(): string | null {
    return this.s.pendingSelectWorkspaceId;
  }

  set pendingSelectWorkspaceId(id: string | null) {
    this.store.setState({ pendingSelectWorkspaceId: id });
  }

  get isLoaded(): boolean {
    return this.projects.length > 0;
  }

  // ProjectStateOwner

  private toastDismissTimer: ReturnType<typeof setTimeout> | undefined;

  showError(message: string): void {
    clearTimeout(this.toastDismissTimer);
    this.store.setState({ toast: message });
    this.toastDismissTimer = setTimeout(() => {
      this.dismissToast();
    }, 5000);
  }

  dismissToast(): void {
    clearTimeout(this.toastDismissTimer);
    this.toastDismissTimer = undefined;
    this.store.setState({ toast: null });
  }

  reportBackground(error: unknown, context: string): void {
    if (error instanceof Error && error.name === 'AbortError') return;
    console.warn(`[Daemon] ${context}: ${errorMessage(error)}`);
  }

  setDaemonError(message: string | null): void {
    this.store.setState({ daemonError: message });
  }

  setActiveProjectRoot(root: string | null): void {
    this.activeProjectRoot = root;
  }

  setPendingSelectAgentId(agentId: string | null): void {
    this.store.setState({ pendingSelectAgentId: agentId });
  }

  // MARK: New worktree at a location (MESH-PROJ.5, contract C6)

  /**
   * New worktree at the project level. A project with checkouts at several locations offers the
   * location picker, starting on the location last chosen in it (else the project row's pinned
   * checkout, else the first reachable); one with a single checkout creates at once. Either way
   * the base is fetched first, and a failed fetch opens the dialog on that failure.
   */
  beginNewWorktree(projectId: string, name: string | null): boolean {
    const group = this.groupContaining(projectId);
    if (group === undefined) return false;
    const options = locationOptions(group, (machineId) => this.speaksProjectPlacement(machineId));
    const submit = (option: LocationOption, allowLocalBase: boolean) =>
      this.createWorktreeAt(group.id, option, (project) =>
        project.createWorktreeFetchFirst(name, allowLocalBase),
      );
    if (!showsLocationPicker(group)) {
      const project = this.projectState(projectId);
      const only = options.find((candidate) => candidate.checkoutId === projectId);
      if (project === null || only === undefined) return false;
      void project.createWorktreeFetchFirst(name).then((outcome) => {
        this.presentOutcome(outcome, {
          projectName: group.name,
          options,
          showsPicker: false,
          key: only.key,
          submit,
        });
      });
      return true;
    }
    this.showLocationPicker(group, projectId, options, false, submit);
    return true;
  }

  /**
   * An agent into a new top-level worktree (desktop-app APP-023): a project with checkouts at
   * several locations asks where first, then sends `spawn` to the chosen checkout, fetching the
   * base first. False with a single checkout: the project spawns at once, as before.
   */
  beginNewWorktreeSpawn(projectId: string, spawn: NewWorktreeSpawnRequest): boolean {
    const group = this.groupContaining(projectId);
    if (group === undefined || !showsLocationPicker(group)) return false;
    const options = locationOptions(group, (machineId) => this.speaksProjectPlacement(machineId));
    this.showLocationPicker(group, projectId, options, true, (option, allowLocalBase) =>
      this.createWorktreeAt(group.id, option, (project) =>
        project.spawnNewWorktree(spawn, allowLocalBase),
      ),
    );
    return true;
  }

  private groupContaining(projectId: string): ProjectGroup | undefined {
    return this.projectGroups.find((candidate) =>
      candidate.checkouts.some((checkout) => checkout.project.projectId === projectId),
    );
  }

  /**
   * The picker, starting on the last location chosen, else the pinned checkout, else the first.
   * Once this computer's daemon reports the project's locations (MESH-PLACE), the options take its
   * states, spawn grants (for an agent) and TCC warnings.
   */
  private showLocationPicker(
    group: ProjectGroup,
    projectId: string,
    options: readonly LocationOption[],
    forSpawn: boolean,
    submit: (option: LocationOption, allowLocalBase: boolean) => Promise<NewWorktreeOutcome>,
  ): void {
    const selection = this.activeSidebarSelection;
    const pinned =
      selection?.kind === 'projectGroup' && selection.id === group.id
        ? selection.checkout
        : projectId;
    const stored = storedLastLocation(this.mesh.store.getState().projectSettings, group.id);
    const initial = defaultLocation(options, pickerLocation(stored, this.thisMember), pinned);
    const target: NewWorktreeDialogTarget = {
      projectName: group.name,
      options,
      showsPicker: true,
      initialKey: initial?.key ?? null,
      initialFailure: null,
      submit,
    };
    this.showNewWorktreeDialog(target);
    const local = group.checkouts.find((checkout) => isLocalLocation(checkout.location));
    if (local === undefined) return;
    void this.projectLocations(local.project.projectRoot).then((response) => {
      if (response?.type !== 'project_locations') return;
      this.updateNewWorktreeDialog(target, withProjectLocations(options, response, forSpawn));
    });
  }

  /** A spawn into a new worktree whose base could not be fetched: the dialog, on that failure. */
  showWorktreeFetchFailure(
    projectId: string,
    failure: WorktreeFetchFailed,
    retry: (allowLocalBase: boolean) => Promise<NewWorktreeOutcome>,
  ): void {
    const project = this.projectState(projectId);
    const checkout = this.projectGroups
      .flatMap((group) => group.checkouts)
      .find((candidate) => candidate.project.projectId === projectId);
    if (project === null || checkout === undefined) return;
    const option: LocationOption = {
      key: projectId,
      locationKey: locationKey(checkout.location),
      label: checkout.location.name,
      root: null,
      checkoutId: projectId,
      isEnabled: true,
      reason: null,
      // Only a protocol 24 daemon reports a failed fetch.
      baseIsLocal: false,
      warning: null,
    };
    this.showNewWorktreeDialog({
      projectName: project.projectName,
      options: [option],
      showsPicker: false,
      initialKey: option.key,
      initialFailure: { failure, key: option.key },
      submit: (_option, allowLocalBase) => retry(allowLocalBase),
    });
  }

  /** Creates the worktree in `option`'s checkout, remembering the location chosen in the project. */
  private createWorktreeAt(
    groupId: string,
    option: LocationOption,
    create: (project: ProjectState) => Promise<NewWorktreeOutcome>,
  ): Promise<NewWorktreeOutcome> {
    this.updateProjectSettings({
      kind: 'last_location',
      project_id: groupId,
      location: storedLocation(option.locationKey, this.thisMember),
    });
    const project = this.projectState(option.checkoutId);
    if (project === null) {
      return Promise.resolve({
        kind: 'error',
        message: `${option.label} no longer has a checkout of this project.`,
      });
    }
    return create(project);
  }

  private presentOutcome(
    outcome: NewWorktreeOutcome,
    dialog: {
      readonly projectName: string;
      readonly options: readonly LocationOption[];
      readonly showsPicker: boolean;
      readonly key: string;
      readonly submit: NewWorktreeDialogTarget['submit'];
    },
  ): void {
    if (outcome.kind === 'error') {
      const at =
        dialog.options.find((option) => option.key === dialog.key)?.label ?? 'That computer';
      const shown = launchErrorMessage(outcome.code, outcome.message, at);
      if (shown !== '') this.showError(shown);
      return;
    }
    if (outcome.kind !== 'fetchFailed') return;
    this.showNewWorktreeDialog({
      projectName: dialog.projectName,
      options: dialog.options,
      showsPicker: dialog.showsPicker,
      initialKey: dialog.key,
      initialFailure: { failure: outcome.failure, key: dialog.key },
      submit: dialog.submit,
    });
  }

  setPendingWorktreeDestination(destination: WorktreeDestination | null): void {
    this.store.setState({ pendingWorktreeDestination: destination });
  }

  setPendingFocusAgentId(agentId: string | null): void {
    this.store.setState({ pendingFocusAgentId: agentId });
  }

  setShowSettings(show: boolean): void {
    this.store.setState({ showSettings: show });
  }

  /** Shows Settings at `section`, open or not (the Swift `openSettings(_:)`). */
  openSettings(section: SettingsSection): void {
    this.store.setState({ showSettings: true, requestedSettingsSection: section });
  }

  /** The Settings view has shown the requested section. */
  clearRequestedSettingsSection(): void {
    this.store.setState({ requestedSettingsSection: null });
  }

  setPendingSignalDestination(destination: AgentSignalDestination | null): void {
    this.store.setState({ pendingSignalDestination: destination });
  }

  /** Remote projects, every machine's. */
  get remoteProjects(): ProjectState[] {
    return this.machines.flatMap((machine) => [...machine.projects]);
  }

  private get localManagedProjects(): ProjectState[] {
    const hidden = [...this.pointGuardProjects.values()].filter(
      (project) => !this.projects.some((open) => open.projectRoot === project.projectRoot),
    );
    return [...this.projects, ...hidden];
  }

  /** Every project the app follows: local, Point Guard folders, and each machine's. */
  private get managedProjects(): ProjectState[] {
    return [
      ...this.localManagedProjects,
      ...this.remoteProjects,
      ...(this.localHome === null ? [] : [this.localHome]),
      ...this.machines.flatMap((machine) =>
        machine.homeWorkspace == null ? [] : [machine.homeWorkspace],
      ),
    ];
  }

  /** The active project when it is local: library screens talk to the local daemon only. */
  get activeLocalProjectRoot(): string | null {
    const active = this.activeProjectRoot;
    if (active === null || parseProjectKey(active).machineId !== null) {
      return this.projects[0]?.projectRoot ?? null;
    }
    return active;
  }

  /** The project roots the library screens list and create in. */
  get libraryProjectRoots(): string[] {
    return this.projects.map((project) => project.projectRoot);
  }

  /** The agent in the focused pane of the on-screen workspace, or null. */
  get focusedAgentId(): string | null {
    const workspace = this.registry?.activeWorkspace ?? null;
    if (workspace === null) return null;
    const pane = workspace.panes[workspace.focusedLeafId];
    const surface = pane?.tabs.find((tab) => tab.id === pane.activeTabId) ?? null;
    return surface?.content.kind === 'agent' ? surface.content.agentId : null;
  }

  // MARK: Sidebar projections

  /** The local projects as the sidebar reads them. */
  projectSnapshots(): ProjectSnapshot[] {
    return this.projects.map((project) => project.snapshot());
  }

  /** The machines as the sidebar reads them. */
  machineSnapshots(): MachineSnapshot[] {
    return this.machines.map((machine) => machine.snapshot());
  }

  // MARK: Backend events

  /**
   * Listen for the backend's status, workspace, subscription, manifest and daemon events and forward
   * each to the project it names. Resolves the function that stops listening.
   */
  async connect(): Promise<() => void> {
    const stops = await Promise.all([
      onStatusEvent((event) => {
        this.handleStatusEvent(event);
      }),
      onWorkspaceEvent((event) => {
        this.handleWorkspaceEvent(event);
      }),
      onSubscriptionState((event) => {
        this.handleSubscriptionState(event);
      }),
      onManifestChanged((event) => {
        this.handleManifestChanged(event);
      }),
      onProjectsChanged((event) => {
        this.handleProjectsChanged(event);
      }),
      onDaemonState((state) => {
        this.handleDaemonState(state);
      }),
    ]);
    return () => {
      for (const stop of stops) stop();
    };
  }

  private eventProject(root: string, machineId: string | null | undefined): ProjectState | null {
    return this.projectState(projectKeyId(projectKey(root, machineId ?? null)));
  }

  handleStatusEvent(event: StatusEvent): void {
    this.eventProject(event.projectRoot, event.machineId)?.applyStatusEvent(
      event.worktrees,
      event.agents,
    );
  }

  /** Apply an agent's workspace command to the project it names, and answer it. */
  handleWorkspaceEvent(event: WorkspaceEvent): void {
    const machineId = event.machineId ?? null;
    const request = {
      caller: event.caller,
      workspace: event.workspace,
      command: event.command,
    };
    const answer: WorkspaceAnswer = this.registry?.applyWorkspaceCommand(
      projectKeyId(projectKey(event.projectRoot, machineId)),
      request,
    ) ?? {
      outcome: 'not_found',
      message: 'This PurePoint window shows no workspaces.',
      snapshot: null,
      others: [],
    };
    void answerWorkspace(event.projectRoot, event.requestId, answer, machineId).catch(
      (error: unknown) => {
        this.reportBackground(error, 'workspace command');
      },
    );
  }

  handleSubscriptionState(event: SubscriptionStateEvent): void {
    if (event.projectRoot === null) return;
    this.eventProject(event.projectRoot, event.machineId)?.handleSubscriptionState(event);
  }

  handleManifestChanged(event: ManifestChanged): void {
    this.projectState(event.projectRoot)?.handleManifestChanged();
  }

  handleProjectsChanged(event: ProjectsChanged): void {
    const machineId = event.machineId ?? null;
    if (machineId !== null) {
      // A computer's own stream (C16 identities, live): its checkouts, not this PC's.
      this.machines
        .find((candidate) => candidate.machine.id.toLowerCase() === machineId.toLowerCase())
        ?.handleProjectsChanged?.(event);
      return;
    }
    this.applyLocalProjects(event.projects);
    // A current daemon sends each root's git identity with the push (and pushes again when only
    // an identity changed); an older one names roots only, so read them from the inventory.
    const identities = event.identities ?? null;
    if (identities === null) {
      void this.refreshLocalIdentities();
    } else {
      this.applyLocalIdentities(identitiesByRoot(identities));
    }
    if (this.localHome === null && this.followsLocalDaemon) {
      void this.discoverLocalHome().catch(() => undefined);
    }
  }

  handleDaemonState(state: DaemonConnectionState): void {
    const localDaemonHealth = nextLocalDaemonHealth(this.s.localDaemonHealth, state);
    this.store.setState({ daemonConnection: state, localDaemonHealth });
    if (state.state === 'connected') void this.readLocalDaemonProtocol();
    else this.noteLocalDaemonProtocol(null);
    const banner = daemonBannerMessage(state);
    if (banner !== null) {
      this.setDaemonError(banner);
      this.daemonStateBanner = banner;
    } else if (state.state === 'connected') {
      // The daemon is back: drop the banner its earlier failure put up, but keep any
      // unrelated error shown since.
      if (this.daemonStateBanner !== null && this.daemonError === this.daemonStateBanner) {
        this.setDaemonError(null);
      }
      this.daemonStateBanner = null;
    } else if (state.state === 'failed') {
      this.reportBackground(state.message, 'local daemon');
    }
  }

  /** The banner the last failed `daemon-state` showed, cleared once the daemon connects. */
  private daemonStateBanner: string | null = null;

  // MARK: Project management

  private makeProject(root: string, homeInfo?: MachineHome): ProjectState {
    const project = new ProjectState({
      projectRoot: root,
      ...(homeInfo === undefined ? {} : { homeInfo }),
      service: this.service,
      client: this.daemon,
      registry: this.registry,
      layout: this.persistence,
      ...(this.projectEnvironment === undefined ? {} : { environment: this.projectEnvironment }),
    });
    project.owner = this;
    return project;
  }

  private follow(project: ProjectState): void {
    if (this.projectUnsubscribers.has(project)) return;
    const stopProject = project.store.subscribe(() => {
      this.bumpRevision();
    });
    // The sidebar's channel badge (Swift observes `project.channel.unreadCount`).
    const stopChannel = project.channel.store.subscribe((state, previous) => {
      if (state.unreadCount !== previous.unreadCount) this.bumpRevision();
    });
    this.projectUnsubscribers.set(project, () => {
      stopProject();
      stopChannel();
    });
  }

  private unfollow(project: ProjectState): void {
    this.projectUnsubscribers.get(project)?.();
    this.projectUnsubscribers.delete(project);
  }

  /** A machine's own state changed (connection, actions, its project list). */
  machineChanged(): void {
    this.bumpRevision();
  }

  /** Follow a remote project's state for the sidebar, as local projects are followed. */
  followProject(project: ProjectState): void {
    this.follow(project);
  }

  unfollowProject(project: ProjectState): void {
    this.unfollow(project);
  }

  private bumpRevision(): void {
    this.store.setState({ projectRevision: this.s.projectRevision + 1 });
  }

  private startProject(project: ProjectState, source?: 'picker' | 'legacy'): void {
    this.follow(project);
    this.startProjectFn(project, source);
  }

  async discoverLocalHome(): Promise<ProjectState> {
    const info = await readMachineHome(this.daemon);
    if (this.localHome?.projectRoot === info.scope) {
      this.localHome.homeInfo = info;
      return this.localHome;
    }
    if (this.localHome !== null) {
      this.localHome.stopWatching();
      this.unfollow(this.localHome);
      this.registry?.forgetProject(this.localHome.projectId);
    }
    const home = this.makeProject(info.scope, info);
    this.localHome = home;
    this.startProject(home);
    this.bumpRevision();
    return home;
  }

  async addLocalGitProject(root: string, scope: string): Promise<void> {
    await addGitProject(this.daemon, scope, root);
  }

  /** Open a project on this PC. */
  openProject(
    root: string,
    resumingSuspendedAgents = true,
    source: 'picker' | 'legacy' | 'registry' = 'picker',
  ): void {
    if (this.projects.some((project) => project.projectRoot === root)) return;
    const promoted = this.pointGuardProjects.get(root);
    this.pointGuardProjects.delete(root);
    const project = promoted ?? this.makeProject(root);
    project.owner = this;
    if (!resumingSuspendedAgents) project.keepsSuspendedAgentsOnNextOpen = true;
    project.isRegistering = source !== 'registry';
    this.store.setState({ projects: [...this.projects, project] });
    this.startProject(project, source === 'registry' ? undefined : source);
    this.initializeActiveProjectIfNeeded(root);
    this.persistOpenProjects();
  }

  /** Returns true when the root is no longer managed and its local files can be discarded. */
  closeProject(root: string): boolean {
    const key = parseProjectKey(root);
    if (key.machineId !== null) {
      // Removing a remote project only hides it here; nothing on the machine changes.
      const machine = this.machines.find((candidate) => candidate.machine.id === key.machineId);
      if (machine === undefined) return false;
      machine.hideProject(key.root);
      if (this.activeProjectRoot === root) {
        this.activeProjectRoot = this.projects[0]?.projectRoot ?? null;
      }
      return false;
    }
    const project = this.projects.find((candidate) => candidate.projectRoot === root);
    if (project === undefined) return false;
    this.store.setState({ projects: this.projects.filter((candidate) => candidate !== project) });
    if (this.isPointGuardFolder(root)) {
      this.pointGuardFolders.add(root);
      this.pointGuardProjects.set(root, project);
    } else {
      project.stopWatching();
      this.unfollow(project);
      this.registry?.forgetProject(root);
      void this.persistence?.close(root);
    }
    if (this.activeProjectRoot === root) {
      this.activeProjectRoot = this.projects[0]?.projectRoot ?? null;
    }
    this.persistOpenProjects();
    return this.projectState(root) === null;
  }

  /**
   * Whether Point Guard uses this local folder independently of the sidebar.
   */
  isPointGuardFolder(root: string): boolean {
    return (
      root === this.pointGuardRoot ||
      this.pointGuardFolders.has(root) ||
      this.registry?.workspacesByProject[root]?.some(isPointGuard) === true
    );
  }

  /** Remove the project from the owning daemon and close its sidebar entry. */
  async removeProject(project: ProjectState): Promise<void> {
    if (project.isRemote) {
      const machine = this.machine(project);
      if (machine === null) return;
      await machine.removeProject(project.projectRoot, true);
      if (this.activeProjectRoot === project.projectId) {
        this.activeProjectRoot = this.projects[0]?.projectRoot ?? null;
      }
      return;
    }
    const root = project.projectRoot;
    const response = await this.daemon.send({
      type: 'remove_project',
      project_root: root,
      suspend_agents: true,
    });
    if (response.type === 'error') throw new Error(response.message);
    if (response.type !== 'project_removed')
      throw new Error('The daemon did not remove the project.');
    this.closeProject(root);
  }

  /**
   * `migrate_worktrees` on the project's computer, local or remote: a preview, or with `apply` the
   * conversion. Once its manifest is current the project reloads. Rejects with the computer's
   * refusal.
   */
  async migrateWorktrees(project: ProjectState, apply: boolean): Promise<WorktreeMigrationOutcome> {
    const response = await project.client.send({
      type: 'migrate_worktrees',
      project_root: project.projectRoot,
      apply,
    });
    if (response.type === 'error') {
      const machine = this.machine(project);
      if (machine === null) throw new Error(response.message);
      throw new MachineOpenProjectError(
        refusalMessage(response, machine.machine.name, this.mesh.roster),
        response,
      );
    }
    if (response.type !== 'worktree_migration') {
      throw new Error('The daemon did not convert the project.');
    }
    if (response.report.applied || response.report.alreadyMigrated) project.worktreesConverted();
    return { report: response.report, recoveryNeeded: response.recovery_needed };
  }

  /** Whether a path is too broad to open as a project (`/`, a drive root, home or above). */
  isTooBroadProjectRoot(path: string): boolean {
    return isTooBroadProjectRoot(path, this.homeDirectory);
  }

  /** `%USERPROFILE%`, once the app has read it (the window starts before it is known). */
  setHomeDirectory(path: string | null): void {
    this.homeDirectory = path;
  }

  // MARK: Projects by project ID (RF-6)

  /** The sidebar's projects, one per project ID, in the hub-side order (unfiltered). */
  get projectGroups(): ProjectGroup[] {
    return sidebarProjectGroups(
      this.projectSnapshots(),
      this.machineSnapshots(),
      this.s.projectGroupOrder,
      this.s.localDaemonHealth,
    );
  }

  /**
   * Move a whole project, every checkout with it, to `index` among the projects. The order is the
   * hub-side one (MESH-PROJ.6), so every client of the mesh shows it.
   */
  moveProjectGroup(groupId: string, index: number): void {
    const next = movingGroup(this.s.projectGroupOrder, groupId, index, this.projectGroups);
    if (next === null) return;
    this.store.setState({ projectGroupOrder: next });
    this.updateProjectSettings({ kind: 'order', order: next });
  }

  /**
   * Move a whole project to just before another (null: to the end), as a drop places it. Works from
   * the full list, so a drop made while the location filter hides some projects keeps the hidden
   * ones where they were.
   */
  moveProjectGroupBefore(groupId: string, before: string | null): void {
    this.moveProjectGroup(groupId, groupIndexBefore(this.projectGroups, groupId, before));
  }

  /**
   * Move a whole project one place up (`step` -1) or down (+1) among the projects `shown`, past the
   * neighbour there; projects the location filter hides keep their places.
   */
  stepProjectGroup(groupId: string, step: number, shown: readonly string[]): void {
    const all = this.projectGroups.map((group) => group.id);
    const target = stepTarget(groupId, step, shown, all);
    if (target !== null) this.moveProjectGroupBefore(groupId, target.before);
  }

  /** Reads each local project's git identity (MESH-PROJ.1) from the local daemon. */
  async refreshLocalIdentities(): Promise<void> {
    const response = await this.daemon
      .send({ type: 'inventory', kind: 'projects' })
      .catch(() => null);
    if (response?.type !== 'inventory' || response.project_root !== null) return;
    this.applyLocalIdentities(identitiesByRoot(response.projects));
  }

  /** Apply reported git identities to the local projects by root. */
  applyLocalIdentities(identities: ReadonlyMap<string, ProjectIdentity | null>): void {
    this.trackProjectGroupChanges(() => {
      // A root the report leaves out keeps its last-known identity.
      for (const project of this.projects) {
        for (const [root, identity] of identities) {
          if (samePath(root, project.projectRoot)) {
            project.applyIdentity(identity);
            break;
          }
        }
      }
    });
  }

  /**
   * Runs `apply` (which applies identities) and carries the UI state of every project whose ID it
   * changed to the new ID (MESH-PROJ.3): a checkout with no remote that is published moves from its
   * `l-` ID to its `p-` ID, alone or into the project its remote already names.
   */
  trackProjectGroupChanges(apply: () => void): void {
    const checkouts = () => [...this.projects, ...this.remoteProjects];
    const before = new Map(checkouts().map((project) => [project, project.groupKey] as const));
    const existed = new Set(before.values());
    apply();
    const after = checkouts();
    const remaining = new Set(after.map((project) => project.groupKey));
    const moves = new Map<string, string>();
    for (const project of after) {
      const from = before.get(project);
      // A project another checkout still holds keeps its state where it is.
      if (from === undefined || from === project.groupKey || remaining.has(from)) continue;
      moves.set(from, project.groupKey);
    }
    for (const [from, to] of moves) this.migrateProjectGroup(from, to, existed.has(to));
  }

  /**
   * Moves a project's UI state from ID `from` to `to`: its place in this client's order, whether
   * its row is closed, and a selection of its row (which keeps its pinned checkout). When `to`
   * already exists (`joinsExisting`: the checkout joined a project shown from another computer),
   * that project keeps its own place and row state. Idempotent; nothing happens when the IDs match.
   */
  migrateProjectGroup(from: string, to: string, joinsExisting = false): void {
    if (from === to) return;
    const order = this.s.projectGroupOrder;
    if (order.includes(from)) {
      const next = order.includes(to)
        ? order.filter((id) => id !== from)
        : order.map((id) => (id === from ? to : id));
      this.store.setState({ projectGroupOrder: next });
      this.updateProjectSettings({ kind: 'order', order: next });
    }
    const expansion = this.sidebarExpansion.getState();
    const fromKey = projectGroupRowKey(from);
    if (expansion.closedRowKeys.has(fromKey)) {
      const keys = new Set(expansion.closedRowKeys);
      keys.delete(fromKey);
      if (!joinsExisting) keys.add(projectGroupRowKey(to));
      expansion.record(keys);
    }
    const selection = this.activeSidebarSelection;
    if (selection?.kind === 'projectGroup' && selection.id === from) {
      this.store.setState({
        activeSidebarSelection: sidebarSelection.projectGroup(to, selection.checkout),
      });
    }
  }

  /**
   * Publish… (MESH-PROJ.3, contract C4): ask the checkout's own daemon to add the remote and push,
   * then apply the identity it returns at once, so the checkout joins its project without waiting
   * for the next report. Rejects with a `PublishProjectError` carrying the daemon's code.
   */
  async publishProject(
    project: ProjectState,
    request: PublishProjectRequest,
  ): Promise<PublishProjectResult> {
    const machine = this.machine(project);
    if (project.machineId !== null && machine === null) {
      throw new PublishProjectError('UNAVAILABLE', 'That computer is no longer in the sidebar.');
    }
    const client = machine?.client ?? this.daemon;
    const response = await client.send(request);
    if (response.type === 'error') throw new PublishProjectError(response.code, response.message);
    const result = decodePublishProjectResult(response);
    if (result === null) {
      const name = machine?.machine.name ?? LOCAL_COMPUTER_NAME;
      throw new PublishProjectError(
        'UNEXPECTED',
        `${name} did not publish ${project.projectRoot}.`,
      );
    }
    const identities = new Map([[project.projectRoot, identityFromWire(result.identity)]]);
    if (machine === null) this.applyLocalIdentities(identities);
    else machine.applyIdentities?.(identities);
    return result;
  }

  // MARK: Open at <computer> (MESH-PROJ.4, contract C5)

  /** Record this computer's daemon protocol (null: unknown, as while it is not connected). */
  noteLocalDaemonProtocol(protocol: number | null): void {
    if (this.s.localDaemonProtocol !== protocol)
      this.store.setState({ localDaemonProtocol: protocol });
  }

  /** Ask the connected local daemon its protocol; kept only while it is still connected. */
  private async readLocalDaemonProtocol(): Promise<void> {
    const health = await this.daemon.send({ type: 'health' }).catch(() => null);
    if (this.s.daemonConnection.state !== 'connected') return;
    this.noteLocalDaemonProtocol(health?.type === 'health_report' ? health.protocol_version : null);
  }

  /**
   * The computers "Open at <computer>…" offers for `group` (desktop-app APP-022): this PC while
   * its daemon is up, then by name each machine whose daemon is connected and running with its
   * projects read, less those with a checkout of it. None for a project without a remote to clone.
   */
  openAtTargets(group: ProjectGroup): OpenAtTarget[] {
    const machines = this.machines
      .map((machine) => {
        const snapshot = machine.snapshot();
        return {
          machineId: machine.machine.id,
          name: machine.machine.name,
          isRunning: isDaemonRunning(snapshot.state) && snapshot.hasLoadedProjects,
          protocol: machine.daemonProtocol ?? null,
        };
      })
      .sort((a, b) => a.name.localeCompare(b.name));
    return openAtTargets(group, [
      {
        machineId: null,
        name: LOCAL_COMPUTER_NAME,
        isRunning: this.s.localDaemonHealth.kind === 'online',
        protocol: this.s.localDaemonProtocol,
      },
      ...machines,
    ]);
  }

  /** The request channel to a computer's daemon; null for a machine no longer in the sidebar. */
  private computerClient(machineId: string | null): DaemonRequester | null {
    if (machineId === null) return this.daemon;
    return this.machines.find((machine) => machine.machine.id === machineId)?.client ?? null;
  }

  /** The protocol that computer's daemon reported; null while unknown or for a gone machine. */
  /**
   * The exact commit a new top-level worktree in checkout `projectId` starts at, when the checkout
   * is on a mesh computer (MESH-BRIDGE R2): that daemon takes the app as a peer, which must pin it.
   * As `pu spawn --at` does, it is this computer's checkout's HEAD, else (no checkout here) that
   * checkout's own HEAD. Null on this computer or an SSH one, or with no HEAD to name.
   */
  pinnedBaseCommit(projectId: string): string | null {
    return this.pinSource(projectId)?.commit ?? null;
  }

  /**
   * Before a launch pinned to this computer's commit, puts it in the hub's mirror (MESH-MIRROR),
   * as `pu spawn --at` does, unless the checkout's branch is known to be on its upstream (nothing
   * ahead). Best effort: without a hub (`MIRROR_UNAVAILABLE`) or on any error the launch goes on,
   * and a target that can't get the commit says `SOURCE_UNAVAILABLE`.
   */
  async publishPinnedBase(projectId: string): Promise<void> {
    const source = this.pinSource(projectId);
    if (source?.publishFrom == null) return;
    await this.daemon
      .send({ type: 'mirror_publish', project_root: source.publishFrom, commit: source.commit })
      .catch(() => null);
  }

  private pinSource(
    projectId: string,
  ): { readonly commit: string; readonly publishFrom: string | null } | null {
    const project = this.projectState(projectId);
    if (project?.machineId == null) return null;
    const machine = this.machines.find((candidate) => candidate.machine.id === project.machineId);
    if (machine?.machine.kind !== 'mesh') return null;
    const here = this.groupContaining(projectId)?.checkouts.find((checkout) =>
      isLocalLocation(checkout.location),
    );
    const local = here === undefined ? null : this.projectState(here.project.projectId);
    const localHead = local?.identity?.head ?? null;
    if (local !== null && localHead !== null && isFullCommit(localHead)) {
      const upstream = local.identity?.upstream;
      const pushed = upstream !== undefined && upstream.ahead === 0 && !upstream.gone;
      return { commit: localHead, publishFrom: pushed ? null : local.projectRoot };
    }
    const own = project.identity?.head ?? null;
    return own !== null && isFullCommit(own) ? { commit: own, publishFrom: null } : null;
  }

  /** Whether the daemon at `machineId` (null: this computer) speaks protocol 24 (C7). */
  speaksProjectPlacement(machineId: string | null): boolean {
    return speaksProjectPlacement(this.computerProtocol(machineId));
  }

  private computerProtocol(machineId: string | null): number | null {
    if (machineId === null) return this.s.localDaemonProtocol;
    const machine = this.machines.find((candidate) => candidate.machine.id === machineId);
    return machine?.daemonProtocol ?? null;
  }

  /**
   * Where a clone of `remoteUrl` would go on that computer by default; null when it cannot say.
   * Asked only of a daemon at protocol 24 or later; any error means no suggestion (C5 Rev 2.1).
   */
  async suggestCloneDir(machineId: string | null, remoteUrl: string): Promise<string | null> {
    const client = this.computerClient(machineId);
    if (client === null || !speaksProjectPlacement(this.computerProtocol(machineId))) return null;
    const response = await client.send(suggestCloneDirRequest(remoteUrl)).catch(() => null);
    return decodeSuggestedCloneDir(response)?.path ?? null;
  }

  /**
   * Clone `remoteUrl` into `destDir` on that computer (contract C5), reporting each progress frame.
   * The daemon registers the clone once it completes; the computer's projects are then read again
   * and the returned identity applied, so the checkout joins its project at once, and the project
   * row is selected with the new checkout pinned. Rejects with a `CloneProjectError` carrying the
   * daemon's code; then nothing was registered and the sidebar is unchanged.
   */
  async cloneProject(
    machineId: string | null,
    remoteUrl: string,
    destDir: string,
    requestId: string,
    onProgress: (progress: CloneProgress) => void = () => undefined,
  ): Promise<CloneProjectResult> {
    const machine =
      machineId === null
        ? null
        : (this.machines.find((candidate) => candidate.machine.id === machineId) ?? null);
    const name =
      machineId === null ? LOCAL_COMPUTER_NAME : (machine?.machine.name ?? 'That computer');
    if (machineId !== null && machine === null) {
      throw new CloneProjectError('UNAVAILABLE', 'That computer is no longer in the sidebar.');
    }
    if (!speaksProjectPlacement(this.computerProtocol(machineId))) {
      throw new CloneProjectError(
        'UNSUPPORTED',
        `${name}'s daemon can't open projects yet. Update PurePoint there.`,
      );
    }
    const streams = this.cloneStreams(machineId);
    const stoppedAnswering = () =>
      new CloneProjectError('UNEXPECTED', `${name} stopped answering before the clone finished.`);
    let outcome: CloneProjectResult | CloneProjectError | null = null;
    const streamed = streams.stream(cloneProjectRequest(requestId, remoteUrl, destDir), (value) => {
      const frame = decodeCloneFrame(value);
      if (frame === null) return false;
      if (frame.type === 'error') {
        outcome = new CloneProjectError(frame.code, frame.message);
        return true;
      }
      if (frame.request_id !== requestId) return false;
      if (frame.type === 'clone_progress') {
        onProgress(frame);
        return false;
      }
      outcome = frame;
      return true;
    });
    try {
      await streamed;
    } catch (error) {
      if (error instanceof DaemonStreamEnded) throw stoppedAnswering();
      throw error;
    }
    const result = outcome as CloneProjectResult | CloneProjectError | null;
    if (result === null) throw stoppedAnswering();
    if (result instanceof CloneProjectError) throw result;
    await this.showClonedCheckout(machine, result);
    return result;
  }

  /**
   * Ask the daemon to stop a clone. It answers Ok at once, even for a clone already finished
   * (C5 Rev 2.1): that means the cancel was sent. The clone's own stream then ends, with CANCELLED
   * or, for a clone that had already finished, its result.
   */
  async cancelClone(machineId: string | null, requestId: string): Promise<void> {
    const client = this.computerClient(machineId);
    if (client === null || !speaksProjectPlacement(this.computerProtocol(machineId))) return;
    await client.send(cancelCloneRequest(requestId)).catch(() => null);
  }

  /** The cloned checkout, in the sidebar with its identity and its project row selected. */
  private async showClonedCheckout(
    machine: MachineState | null,
    result: CloneProjectResult,
  ): Promise<void> {
    const identity = identityFromWire(result.identity);
    const identities = new Map([[result.project_root, identity]]);
    if (machine === null) {
      const roots = this.projects.map((project) => project.projectRoot);
      if (!roots.some((root) => samePath(root, result.project_root))) {
        this.applyLocalProjects([...roots, result.project_root]);
      }
      this.applyLocalIdentities(identities);
    } else {
      await machine.refreshProjects?.();
      machine.applyIdentities?.(identities);
    }
    const checkout = projectKeyId(projectKey(result.project_root, machine?.machine.id ?? null));
    const project = this.projectState(checkout);
    if (project === null) return;
    this.store.setState({
      activeSidebarSelection: sidebarSelection.projectGroup(project.groupKey, checkout),
    });
  }

  /**
   * Open the projects this PC shows. With a root (`--project-root`) only that one; otherwise the
   * local daemon's registered projects, followed from then on.
   */
  restoreProjects(projectRoot: string | null = null): void {
    // A list saved before the daemon owned it is opened once, which registers each project with
    // the daemon, and then deleted.
    const paths =
      projectRoot === null ? (readList(this.storage, OPEN_PROJECTS_KEY) ?? []) : [projectRoot];
    // Opening projects persists current state, so snapshot the saved lists first.
    const savedPointGuardFolders = readList(this.storage, POINT_GUARD_FOLDERS_KEY) ?? [];
    for (const root of savedPointGuardFolders) this.pointGuardFolders.add(root);
    const notImported: string[] = [];
    for (const path of paths) {
      if (projectRoot === null && !this.pathExists(path)) {
        // On a drive that is not mounted yet: try again next launch.
        notImported.push(path);
        continue;
      }
      if (this.isTooBroadProjectRoot(path)) continue;
      this.openProject(path, true, projectRoot === null ? 'legacy' : 'picker');
    }
    // The first list reopens last session's sidebar, unless that came from the legacy list.
    this.resumesOnFirstLocalList = paths.length === notImported.length;
    if (projectRoot === null) {
      writeList(this.storage, OPEN_PROJECTS_KEY, notImported.length === 0 ? null : notImported);
    }
    for (const root of savedPointGuardFolders) {
      if (!this.pathExists(root) || this.isTooBroadProjectRoot(root)) continue;
      this.ensurePointGuardProject(root);
    }
    if (projectRoot === null && this.followsLocalDaemon) this.followLocalProjects();
    // Workspace layouts load lazily, on the first manifest read for each project.
  }

  private followLocalProjects(): void {
    if (this.followingLocalProjects) return;
    this.followingLocalProjects = true;
    // The daemon holds the project list, so it runs even before any project opens.
    void startProjectsSubscription().catch((error: unknown) => {
      this.reportBackground(error, 'following local projects');
    });
  }

  /** Stop following the local daemon's projects. */
  stopFollowingLocalProjects(): void {
    if (!this.followingLocalProjects) return;
    this.followingLocalProjects = false;
    void stopProjectsSubscription().catch(() => false);
  }

  /** Match the sidebar to the owning daemon's authoritative registry. */
  applyLocalProjects(roots: readonly string[]): void {
    const registered = new Set(roots);
    for (const project of this.projects) {
      if (roots.some((root) => samePath(root, project.projectRoot))) {
        project.isRegistering = false;
      } else if (!project.isRegistering) {
        this.closeProject(project.projectRoot);
      }
    }
    const resuming = this.resumesOnFirstLocalList;
    this.resumesOnFirstLocalList = false;
    for (const root of roots) {
      if (this.projects.some((project) => samePath(project.projectRoot, root))) continue;
      if (!this.pathExists(root) || this.isTooBroadProjectRoot(root)) continue;
      const owner = [...this.pointGuardProjects.keys()].find((path) => samePath(path, root));
      this.openProject(owner ?? root, resuming, 'registry');
    }
    // The daemon's list is in its saved order. Projects are shown in this client's order by project
    // ID (the hub-side `projectGroupOrder`), which starts from this one.
    this.sortLocalProjects(roots);
    this.lastLocalProjects = registered;
  }

  private sortLocalProjects(roots: readonly string[]): void {
    const ordered = sortedByProjectOrder(this.projects, roots, (project) => project.projectRoot);
    if (ordered.some((project, index) => project !== this.projects[index])) {
      this.store.setState({ projects: ordered });
    }
  }

  /** Until the local daemon first reports its projects, a saved selection may name one of them. */
  private get awaitingLocalProjects(): boolean {
    return this.followingLocalProjects && this.lastLocalProjects === null;
  }

  /** The machine a remote project lives on; null for a local one. */
  machine(project: ProjectState): MachineState | null {
    if (project.machineId === null) return null;
    return this.machines.find((machine) => machine.machine.id === project.machineId) ?? null;
  }

  // MARK: Machines

  /** Read the machine registry, connect every machine not disconnected, and watch the file. */
  async loadMachines(): Promise<void> {
    await this.reloadMachines();
    const directory = this.machineDirectory;
    if (directory?.watch !== undefined && this.stopMachineWatcher === null) {
      this.stopMachineWatcher = directory.watch(() => {
        void this.reloadMachines();
      });
    }
  }

  /**
   * Re-read the registry and diff against the current machines: connect new ones, update changed
   * ones, and remove any no longer registered.
   */
  async reloadMachines(): Promise<void> {
    const directory = this.machineDirectory;
    if (directory === null) return;
    let registered: Machine[];
    try {
      registered = await directory.load();
    } catch (error) {
      this.reportBackground(error, `reading machines from ${directory.displayPath}`);
      return;
    }
    let machines = [...this.machines];
    for (const machine of registered) {
      const existing = machines.find((state) => state.machine.id === machine.id);
      if (existing !== undefined) {
        existing.update(machine);
      } else {
        const state = directory.makeState(machine, this);
        machines.push(state);
        if (!directory.isUserDisconnected(machine.id)) state.connect();
      }
    }
    // Remove machines no longer in the registry; unsaved tabs keep their projects unavailable.
    const ids = new Set(registered.map((machine) => machine.id));
    // A computer removed anywhere (here, the CLI, another instance) leaves no snapshot behind.
    directory.retainSnapshots?.(ids);
    for (const state of machines.filter((candidate) => !ids.has(candidate.machine.id))) {
      state.disconnect({ keepUnsaved: true, forgetting: true });
      machines = machines.filter((candidate) => candidate !== state);
      const active = this.activeProjectRoot;
      if (active !== null && parseProjectKey(active).machineId === state.machine.id) {
        this.activeProjectRoot = this.projects[0]?.projectRoot ?? null;
      }
    }
    this.store.setState({ machines });
  }

  async addMachine(name: string, sshHost: string, id?: string): Promise<MachineState | null> {
    const directory = this.machineDirectory;
    if (directory === null) return null;
    const machine = await directory.add(name, sshHost, id);
    // The watcher may have reloaded meanwhile and added it already: reuse that state.
    const existing = this.machines.find((state) => state.machine.id === machine.id);
    if (existing !== undefined) {
      existing.update(machine);
      if (!directory.isUserDisconnected(machine.id)) existing.connect();
      return existing;
    }
    const state = directory.makeState(machine, this);
    this.store.setState({ machines: [...this.machines, state] });
    state.connect();
    return state;
  }

  /**
   * Trusted SSH on or off (MESH-SSH, D-H5): the registry keeps it, and the machine reconnects
   * (relayed over SSH when trusted; otherwise only as its mesh computer).
   */
  async setMachineTrusted(state: MachineState, trusted: boolean): Promise<void> {
    const directory = this.machineDirectory;
    if (directory === null) return;
    try {
      state.update(await directory.setTrusted(state.machine.id, trusted));
    } catch (error) {
      this.showError(
        `Could not ${trusted ? 'trust' : 'stop trusting'} ${state.machine.name} for SSH: ${errorMessage(error)}`,
      );
    }
  }

  /** Forget a machine: its forward closes and it leaves the registry; its daemon is untouched. */
  removeMachine(state: MachineState): void {
    state.disconnect({ forgetting: true });
    this.store.setState({ machines: this.machines.filter((candidate) => candidate !== state) });
    const { id, name } = state.machine;
    const directory = this.machineDirectory;
    if (directory !== null) {
      void directory.remove(id).catch((error: unknown) => {
        this.showError(
          `Could not remove ${name} from ${directory.displayPath}: ${errorMessage(error)}`,
        );
      });
    }
    const active = this.activeProjectRoot;
    if (active !== null && parseProjectKey(active).machineId === id) {
      this.activeProjectRoot = this.projects[0]?.projectRoot ?? null;
    }
  }

  // MARK: Active project routing

  /**
   * Update `activeProjectRoot` and `activeSidebarSelection` for a sidebar selection. Workspace,
   * worktree, channel and project selections resolve to their owning project; nav and null keep
   * the last-known project.
   */
  updateActiveProject(selection: SidebarSelection | null): void {
    const next = updateActiveProject(
      {
        activeProjectRoot: this.activeProjectRoot,
        activeSidebarSelection: this.activeSidebarSelection,
      },
      selection,
      {
        projects: this.managedProjects.map((project) => project.snapshot()),
        workspacesByProject: this.registry?.workspacesByProject ?? {},
      },
    );
    this.store.setState(next);
  }

  /** Set the active project if none is: a newly opened project can take Ctrl+N at once. */
  initializeActiveProjectIfNeeded(root: string): void {
    if (this.activeProjectRoot === null) this.activeProjectRoot = root;
  }

  /** Pi's configured folder is independent of the selected coding project. */
  updatePointGuardRoot(cwd: string): void {
    this.store.setState({ pointGuardRoot: cwd === '' ? null : standardizedPath(cwd) });
  }

  private ensurePointGuardProject(root: string): void {
    this.pointGuardFolders.add(root);
    this.persistOpenProjects();
    if (this.projectState(root) !== null) return;
    const project = this.makeProject(root);
    this.pointGuardProjects.set(root, project);
    if (this.isTooBroadProjectRoot(root)) return;
    project.keepsSuspendedAgentsOnNextOpen = true;
    this.startProject(project);
  }

  activatePointGuardWorkspace(): string | null {
    const registry = this.registry;
    if (registry === null) return null;
    const root = this.pointGuardRoot;
    if (root === null || this.isTooBroadProjectRoot(root)) {
      registry.activeWorkspaceId = null;
      return null;
    }
    this.ensurePointGuardProject(root);
    let id: string;
    try {
      id = registry.ensurePointGuardWorkspace(root);
    } catch {
      registry.activeWorkspaceId = null;
      return null;
    }
    registry.activate(id);
    return id;
  }

  /** Ctrl+N uses the same folder and palette as Point Guard splits. */
  newPointGuardTab(): void {
    const registry = this.registry;
    const id = this.activatePointGuardWorkspace();
    if (registry === null || id === null) return;
    const workspace = registry.workspace(id);
    if (workspace === null) return;
    registry.pendingPaletteSurfaceId = registry.newTab(id, workspace.focusedLeafId);
  }

  /**
   * The pane's own local definitions as well as definitions from visible projects. The owning root
   * comes first so a Point Guard-only session still queries global definitions.
   */
  paletteProjectRoots(workspaceId: string): string[] {
    const visibleRoots = this.projects.map((project) => project.projectRoot);
    // Definitions come from the local daemon, so a remote workspace adds no root of its own.
    const root = this.registry?.projectRoot(workspaceId) ?? null;
    if (root === null || parseProjectKey(root).machineId !== null) return visibleRoots;
    return [root, ...visibleRoots.filter((candidate) => candidate !== root)];
  }

  // MARK: Cross-project queries

  agent(id: string): AgentModel | null {
    for (const project of this.managedProjects) {
      const agent = project.agent(id);
      if (agent !== null) return agent;
    }
    return null;
  }

  projectStateForAgent(agentId: string): ProjectState | null {
    return this.managedProjects.find((project) => project.agent(agentId) !== null) ?? null;
  }

  projectStateForWorktree(worktreeId: string, projectId?: string): ProjectState | null {
    // A newly created worktree can be selected before its snapshot arrives.
    if (projectId !== undefined) return this.projectState(projectId);
    return (
      this.managedProjects.find((project) =>
        project.worktrees.some((worktree) => worktree.id === worktreeId),
      ) ?? null
    );
  }

  /** The project with this key (`ProjectKey` id; a local project's id is its root). */
  projectState(id: string): ProjectState | null {
    return this.managedProjects.find((project) => project.projectId === id) ?? null;
  }

  /** This computer's daemon as the Local checkouts show it. */
  get localDaemonHealth(): CheckoutHealth {
    return this.s.localDaemonHealth;
  }

  /**
   * Why the checkout a project row was pinned to cannot take an action now, or null when it can:
   * it left the project's computers, or its computer (this one included) cannot answer.
   */
  pinnedCheckoutUnavailableReason(checkout: string): string | null {
    const project = this.projectState(checkout);
    if (project === null) {
      return 'The checkout this project row acted on is gone. Select the project again.';
    }
    const machineId = project.machineId?.toLowerCase() ?? null;
    let reason: string | null;
    if (machineId === null) {
      reason = unreachableReason(localLocation(LOCAL_COMPUTER_NAME, this.s.localDaemonHealth));
    } else {
      const machine = this.machines.find(
        (candidate) => candidate.machine.id.toLowerCase() === machineId,
      );
      reason =
        machine === undefined ? null : unreachableReason(machineLocation(machine.snapshot()));
    }
    if (reason !== null) return reason;
    return project.isUnavailable ? `${project.projectName} is unavailable.` : null;
  }

  projectStateForWorkspace(workspaceId: string): ProjectState | null {
    const root = this.registry?.projectRoot(workspaceId) ?? null;
    return root === null ? null : this.projectState(root);
  }

  agentIdForSession(sessionId: string): string | null {
    for (const project of this.managedProjects) {
      const agent = project.allAgents.find((candidate) => candidate.sessionId === sessionId);
      if (agent !== undefined) return agent.id;
    }
    return null;
  }

  worktreeIdForPath(path: string): string | null {
    const normalized = comparablePath(standardizedPath(path));
    for (const project of this.managedProjects) {
      const worktree = project.worktrees.find(
        (candidate) => comparablePath(standardizedPath(candidate.path)) === normalized,
      );
      if (worktree !== undefined) return worktree.id;
    }
    return null;
  }

  /** The directory a workspace's file panes are rooted at: its worktree, else the project root. */
  fileRoot(workspaceId: string): string | null {
    const registry = this.registry;
    const projectId = registry?.projectRoot(workspaceId) ?? null;
    if (registry === null || projectId === null) return null;
    const project = this.projectState(projectId);
    if (project?.isMachineHome === true) return null;
    const container = registry.workspace(workspaceId)?.container;
    if (container?.kind === 'worktree') {
      const path = project?.worktrees.find((w) => w.id === container.worktreeId)?.path;
      if (path !== undefined) return path;
    }
    return project?.projectRoot ?? parseProjectKey(projectId).root;
  }

  /** The daemon owning an agent, so terminals attach to the right machine. */
  client(agentId: string): DaemonRequester | null {
    return this.projectStateForAgent(agentId)?.client ?? null;
  }

  // MARK: Agent signals (WIN-7.7)

  /** Every pane holding a surface, per project, for notification routing. */
  get signalRoutingTargets(): SignalRoutingTarget[] {
    const registry = this.registry;
    if (registry === null) return [];
    return Object.entries(registry.workspacesByProject).flatMap(([projectId, workspaces]) =>
      workspaces.flatMap((workspace, ordinal) =>
        workspaceSurfaces(workspace).map(({ leafId, surface }) => ({
          projectId,
          worktreeId:
            workspace.container.kind === 'worktree' ? workspace.container.worktreeId : null,
          workspaceId: workspace.id,
          agentId: surface.content.kind === 'agent' ? surface.content.agentId : null,
          leafId,
          surfaceId: surface.id,
          workspaceOrdinal: ordinal,
        })),
      ),
    );
  }

  /** The workspace whose panes are on screen for the sidebar's selection. */
  private get visibleSignalWorkspaceId(): string | null {
    const selection = this.activeSidebarSelection;
    if (selection?.kind === 'workspace') return selection.id;
    const active = this.registry?.activeWorkspace ?? null;
    if (selection?.kind === 'nav' && selection.item === 'dashboard' && active !== null) {
      return isPointGuard(active) ? active.id : null;
    }
    return null;
  }

  /** The window gained or lost focus: toasts post only while it is unfocused. */
  setWindowFocused(focused: boolean): void {
    if (this.windowFocused === focused) return;
    this.windowFocused = focused;
    this.signalNotifications?.windowFocusChanged(focused);
    this.updateAgentSignals();
  }

  /** The current agents as signal alerts, and the one on screen (Swift `updateAgentSignals`). */
  signalAlertAgents(nowMs: number = Date.now()): {
    agents: SignalAlertAgent[];
    foreground: string | null;
  } {
    let foreground: string | null = null;
    const targets = this.signalRoutingTargets;
    const visibleWorkspaceId = this.visibleSignalWorkspaceId;
    const agents = this.managedProjects.flatMap((project) =>
      project.allAgents.map((agent) => {
        const worktreeId = project.worktreeId(agent.id);
        const identity = opaqueKey([project.projectId, worktreeId, agent.id]);
        const presentation = agentSignalPresentation(agent, !project.isUnavailable, nowMs);
        const signal = agent.signal;
        let destination: AgentSignalDestination | null = null;
        let target: SignalRoutingTarget | null = null;
        if (signal !== null && presentation.eventId !== null) {
          const candidate: AgentSignalDestination = {
            projectId: project.projectId,
            worktreeId,
            agentId: agent.id,
            launchId: signal.identity.launch_id,
            generation: signal.identity.generation,
            nativeSessionId: signal.identity.native_session_id,
            eventId: presentation.eventId,
          };
          target = signalRoutingTarget(candidate, targets);
          if (target !== null && destinationMatches(candidate, signal, nowMs)) {
            destination = candidate;
          }
        }
        if (
          destination !== null &&
          target?.workspaceId === visibleWorkspaceId &&
          isSignalVisible(
            {
              appActive: this.windowFocused,
              keyWindow: this.windowFocused,
              settingsVisible: this.s.showSettings,
              selectedWorkspaceId: visibleWorkspaceId,
              activeWorkspaceId: this.registry?.activeWorkspaceId ?? null,
              focusedAgentId: this.focusedAgentId,
              activeProjectId: this.activeProjectRoot,
            },
            destination,
          )
        ) {
          foreground = identity;
        }
        return makeSignalAlertAgent({
          identity,
          launch: signal?.identity.launch_id ?? '',
          presentation,
          qualificationKey: signal === null ? null : signalQualificationKey(signal),
          destination,
        });
      }),
    );
    return { agents, foreground };
  }

  /** Project the agents' signals into the badge and toasts; the shell runs it every second. */
  updateAgentSignals(nowMs: number = Date.now()): void {
    const notifications = this.signalNotifications;
    if (notifications === null) return;
    const { agents, foreground } = this.signalAlertAgents(nowMs);
    notifications.open = (agent) => Promise.resolve(this.openSignal(agent));
    notifications.update(agents, foreground);
  }

  /** Whether a destination still names a live, reachable agent's same launch, session and event. */
  private signalDestinationIsCurrent(destination: AgentSignalDestination, nowMs: number): boolean {
    const project = this.projectState(destination.projectId);
    const agent = project?.agent(destination.agentId) ?? null;
    return (
      project !== null &&
      agent !== null &&
      destinationMatches(destination, agent.signal, nowMs) &&
      isAgentAlive(agent) &&
      !agent.suspended &&
      !project.isUnavailable &&
      signalRoutingTarget(destination, this.signalRoutingTargets) !== null
    );
  }

  /** Route a notification to its agent (Swift `signalNotifications.open`); whether it did. */
  openSignal(agent: SignalAlertAgent, nowMs: number = Date.now()): boolean {
    const destination = agent.destination;
    if (destination === null || !this.signalDestinationIsCurrent(destination, nowMs)) return false;
    this.setPendingSignalDestination(destination);
    return true;
  }

  /**
   * The pending notification destination's pane, consumed once (Swift ContentView
   * `selectSignalDestination`): the active project is set and the pane's tab selected and
   * focused. Ambiguous or expired destinations never fall back to a global ID lookup.
   */
  takeSignalDestination(nowMs: number = Date.now()): SignalRoutingTarget | null {
    const destination = this.s.pendingSignalDestination;
    if (destination === null) return null;
    this.setPendingSignalDestination(null);
    const registry = this.registry;
    if (registry === null || !this.signalDestinationIsCurrent(destination, nowMs)) return null;
    const target = signalRoutingTarget(destination, this.signalRoutingTargets);
    if (target === null) return null;
    this.activeProjectRoot = destination.projectId;
    registry.selectTab(target.workspaceId, target.surfaceId);
    registry.setFocus(target.workspaceId, target.leafId);
    return target;
  }

  // MARK: Lifecycle

  /**
   * Suspend this app's agents and shut the daemon down on quit, within five seconds. Only an
   * instance that launched the daemon stops anything: a second instance attached to a shared
   * daemon must leave the owner's agents running.
   */
  async shutdownWithSuspend(timeoutMs = 5000): Promise<void> {
    this.persistSelectedAgent();
    this.registry?.saveAll();
    for (const project of this.managedProjects) project.stopWatching();
    for (const machine of this.machines) machine.disconnect();
    this.stopMachineWatcher?.();
    this.stopMachineWatcher = null;
    this.stopFollowingLocalProjects();
    const roots = this.localManagedProjects.map((project) => project.projectRoot);
    const launched =
      this.s.daemonConnection.state === 'connected' && this.s.daemonConnection.launched;
    const work = (async () => {
      await this.persistence?.flush();
      if (!launched) return;
      for (const root of roots) {
        await this.daemon
          .send({ type: 'suspend', project_root: root, target: 'all' })
          .catch(() => null);
      }
      await this.daemon.send({ type: 'shutdown' }).catch(() => null);
    })();
    let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([
      work,
      new Promise<void>((resolve) => {
        timer = setTimeout(resolve, timeoutMs);
      }),
    ]);
    clearTimeout(timer);
  }

  // MARK: Selection persistence

  rememberWorktreeSelection(selection: SidebarSelection | null): void {
    this.savedWorktreeDestination = null;
    const destination =
      selection?.kind === 'worktree' && selection.projectId !== undefined
        ? { projectId: selection.projectId, worktreeId: selection.id }
        : null;
    saveWorktreeSelection(destination, this.storage);
  }

  /** A saved row can only be restored from a fresh snapshot of its owning project. */
  takeRestorableWorktreeDestination(): WorktreeDestination | null {
    const saved = this.savedWorktreeDestination;
    if (saved === null) return null;
    const project = this.projectState(saved.projectId);
    if (project === null || project.isUnavailable || !project.hasLoadedWorktrees) return null;
    this.savedWorktreeDestination = null;
    if (project.worktrees.some(({ id }) => id === saved.worktreeId)) return saved;
    saveWorktreeSelection(null, this.storage);
    return null;
  }

  private persistSelectedAgent(): void {
    saveWorkspaceSelection(this.registry?.activeWorkspaceId ?? null, this.storage);
  }

  /**
   * Remember the workspace that was on screen so the UI can select it once it exists. Reconcile
   * may not have run for every project yet, so existence is not checked here.
   */
  restoreActiveWorkspace(): string | null {
    const saved = loadWorkspaceSelection(this.storage);
    if (saved === null) return null;
    this.pendingSelectWorkspaceId = saved;
    return saved;
  }

  /**
   * The pending workspace to select, once the registry has it. Cleared when it resolves, or when
   * every open local project has reconciled and it still names nothing (WIN-6.2's helper).
   */
  resolvePendingWorkspaceSelection(): string | null {
    const registry = this.registry;
    const pendingId = this.pendingSelectWorkspaceId;
    if (pendingId === null || registry === null) return null;
    const resolution = resolvePending(registry, {
      pendingId,
      awaitingLocalProjects: this.awaitingLocalProjects,
      localProjectIds: this.localManagedProjects.map((project) => project.projectId),
    });
    this.pendingSelectWorkspaceId = resolution.pendingId;
    if (resolution.activeProjectRoot !== null) {
      this.activeProjectRoot = resolution.activeProjectRoot;
    }
    return resolution.selectedId;
  }

  // MARK: Private

  /** The daemon keeps which projects exist; this PC only keeps which Point Guard folders it shows. */
  private persistOpenProjects(): void {
    writeList(this.storage, POINT_GUARD_FOLDERS_KEY, [...this.pointGuardFolders]);
  }
}
