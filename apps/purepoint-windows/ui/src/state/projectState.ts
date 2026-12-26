// Port of apps/purepoint-macos/purepoint-macos/State/ProjectState.swift (WIN-6.0).
//
// Per-project state: root agents, worktrees, manifest watching and daemon interaction. AppState
// holds one per open project.
//
// Shape (DEC-14): the fields Swift's `@Observable` publishes (`rootAgents`, `worktrees`,
// `hasLoadedWorktrees`, `isUnavailable`) live in a Zustand store, `project.store`; everything Swift
// marks `@ObservationIgnored` stays private to the object. Swift's singletons (the daemon
// lifecycle, manifest watchers, subscriptions) are injected as a `ProjectEnvironment` so tests can
// stand in for the daemon.
//
// The backend's status stream and manifest watcher raise app-wide Tauri events, so AppState owns
// the listeners and forwards each event to its project: `applyStatusEvent`,
// `handleSubscriptionState` and `handleManifestChanged`.
//
// Differences from Swift:
// - The layout watcher (`.pu/workspaces.json`) is folded into `refresh`, which runs on every manifest
//   change: it re-stats the document through the cached persistence adapter and adopts a change.
// - A remote project is followed through its machine's daemon client (WIN-8.14); its layout loads
//   and saves through that daemon's `fs_*` requests, and its status and grid streams run on the
//   machine's daemon (the subscriptions take its machine id).

import { sendProjectRegistration } from './machineStateOpenProject';
import { createStore, type StoreApi } from 'zustand/vanilla';
import type {
  RoleInfo,
  AgentDefInfo,
  AgentStatusReport,
  Request,
  Response,
  WorktreeEntry,
} from '../protocol';
import { createsWorktree } from '../model/agentVariant';
import type { CommandPaletteResult } from '../model/commandPalette';
import { lastPathComponent, projectKey, projectKeyId } from '../model/projectKey';
import type { ProjectSnapshot, SidebarSelection, WorktreeDestination } from '../model/sidebarItem';
import {
  loadRemoteLayout,
  workspacesFromText,
  type LayoutHostIO,
} from '../model/workspacePersistence';
import {
  agentDisplayName,
  structurallyEqual,
  type AgentModel,
  type WorktreeModel,
} from '../model/workspaceModel';
import { containerWorktreeId, surfaceById } from '../model/workspace';
import { daemonLayoutHostIO } from '../services/fs';
import {
  DaemonClientError,
  decodeWorktreeFetchFailed,
  localDaemonClient,
  type DaemonRequester,
  describeRequestError,
} from '../services/daemonConnection';
import {
  startProjectSubscriptions,
  stopProjectSubscriptions,
  type FetchFirstFlags,
  type SubscriptionStateEvent,
  type WorktreeFetchFailed,
} from '../services/subscriptions';
import {
  type NewWorktreeOutcome,
  fetchFirstFlags,
  newWorktreeFlags,
  withFetchFirstFlags,
} from '../model/locationPicker.ts';
import {
  sendReleasingWatchers,
  unwatch,
  watchManifest,
  type WatchId,
  type WorktreePaths,
} from '../services/watchers';
import {
  DaemonWorkspaceError,
  DaemonWorkspaceService,
  workspaceSnapshot,
  type WorkspaceService,
  type WorkspaceSnapshot,
} from '../services/workspaceService';
import type { CachedWorkspacePersistence } from './cachedWorkspacePersistence';
import { agentLaunch } from './definitionsState.ts';
import { RemoteLayoutSaver } from './remoteLayoutSaver';
import { resolveSpawnTarget } from './spawnTargetResolver';
import type { WorkspaceRegistry } from './workspaceRegistry';
import { spawnMode } from '../model/conversation.ts';
import { type ProjectIdentity, groupKey, mergedIdentity } from '../model/projectGroup.ts';

// MARK: - Seams

/** What ProjectState reaches through Swift singletons. */
export interface ProjectEnvironment {
  /** `machineId`: a remote project's machine, whose daemon the streams are on. */
  startSubscriptions(projectRoot: string, machineId: string | null): Promise<void>;
  stopSubscriptions(projectRoot: string, machineId: string | null): Promise<unknown>;
  watchManifest(projectRoot: string): Promise<WatchId>;
  unwatch(id: WatchId): Promise<unknown>;
  /**
   * Sends a request, releasing the watchers of a worktree it removes (WIN-3.13). `known` is
   * where the daemon reported each worktree.
   */
  sendReleasingWatchers(
    request: Request,
    send: (request: Request) => Promise<Response>,
    known: WorktreePaths,
  ): Promise<Response>;
  sleep(ms: number): Promise<void>;
  now(): number;
  log(message: string): void;
}

export const DEFAULT_PROJECT_ENVIRONMENT: ProjectEnvironment = {
  startSubscriptions: startProjectSubscriptions,
  stopSubscriptions: stopProjectSubscriptions,
  watchManifest,
  unwatch,
  sendReleasingWatchers,
  sleep: (ms) =>
    new Promise((resolve) => {
      setTimeout(resolve, ms);
    }),
  now: () => Date.now(),
  log: (message) => {
    console.warn(message);
  },
};

/** The AppState members a project reaches (Swift's `weak var appState`). */
export interface ProjectStateOwner {
  showError(message: string): void;
  projectState(id: string): ProjectState | null;
  closeProject?(root: string): boolean;
  setActiveProjectRoot(root: string | null): void;
  setPendingSelectAgentId(agentId: string | null): void;
  setPendingWorktreeDestination(destination: WorktreeDestination | null): void;
  /**
   * New worktree at the project level (MESH-PROJ.5): the owner fetches the base first and shows a
   * failure. False when it does not take it, and the project creates it as before.
   */
  beginNewWorktree?(projectId: string, name: string | null): boolean;
  /**
   * Whether the daemon at `machineId` (null: this computer) speaks protocol 24 (C7). Fetch-first
   * flags go only to one that does; without an owner none are sent.
   */
  speaksProjectPlacement?(machineId: string | null): boolean;
  /**
   * The exact commit a new top-level worktree in checkout `projectId` starts at when that checkout
   * is on a mesh computer (MESH-BRIDGE R2); null on this computer.
   */
  pinnedBaseCommit?(projectId: string): string | null;
  /**
   * Before a launch pinned to this computer's commit: puts the commit in the hub's mirror when no
   * remote branch is known to hold it (MESH-MIRROR, as `pu spawn --at` does). Best effort.
   */
  publishPinnedBase?(projectId: string): Promise<void>;
  /**
   * A spawn into a new worktree whose base could not be fetched (C6): nothing was created, and
   * `retry` sends it again, with the local tip when `allowLocalBase`.
   */
  showWorktreeFetchFailure?(
    projectId: string,
    failure: WorktreeFetchFailed,
    retry: (allowLocalBase: boolean) => Promise<NewWorktreeOutcome>,
  ): void;
}

export interface ProjectStateFields {
  readonly rootAgents: readonly AgentModel[];
  readonly worktrees: readonly WorktreeModel[];
  /**
   * Whether a snapshot of this project's manifest has been applied at least once. `worktrees` is
   * empty both before that and for a project that genuinely has none.
   */
  readonly hasLoadedWorktrees: boolean;
  readonly worktreeMigrationRequired: boolean;
  /**
   * A remote project kept in the sidebar while its machine is unreachable, because it has file
   * tabs with unsaved edits. Nothing is watched until the daemon is back.
   */
  readonly isUnavailable: boolean;
  /**
   * This checkout's git identity, once its daemon reports it (MESH-PROJ.1). Null until then, and
   * always from a daemon older than the identity fields.
   */
  readonly identity: ProjectIdentity | null;
}

import { type MachineHome, spawnHomeRequest } from './machineHome.ts';

export interface ProjectStateOptions {
  readonly homeInfo?: MachineHome;
  readonly projectRoot: string;
  /** The machine that owns the project; null for this PC. */
  readonly machineId?: string | null;
  readonly service?: WorkspaceService;
  readonly registry?: WorkspaceRegistry | null;
  /** The project's daemon. Defaults to the local daemon. */
  readonly client?: DaemonRequester;
  /** Local projects: the registry's cached persistence, opened before the first reconcile. */
  readonly layout?: CachedWorkspacePersistence | null;
  /** Remote projects: where the layout document is read and written. */
  readonly layoutHost?: LayoutHostIO;
  readonly environment?: Partial<ProjectEnvironment>;
}

/** How long explicit registration can retry a daemon that returns BUSY. */
export const DAEMON_CONNECT_BUDGET_MS = 20_000;
/** The delayed resubscribe after a remote daemon was lost. */
export const REMOTE_RESUBSCRIBE_DELAY_MS = 5_000;

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return String(error);
}

function isCancellation(error: unknown): boolean {
  return (
    error instanceof Error &&
    (error.name === 'AbortError' ||
      (error instanceof DaemonClientError && error.code === 'cancelled'))
  );
}

type Token = object;

const withoutSignal = (agent: AgentModel): AgentModel =>
  agent.signal === null ? agent : { ...agent, signal: null };

// MARK: - ProjectState

export class ProjectState {
  /** The root on the machine that owns the project: what daemon requests and file paths use. */
  readonly projectRoot: string;
  /** Identity `(machine, root)` as a string: keys the registry, sidebar and selection. */
  readonly projectId: string;
  readonly machineId: string | null;
  readonly store: StoreApi<ProjectStateFields>;
  readonly client: DaemonRequester;
  /** Remote projects write their layout through their machine; quit and disconnect flush it. */
  readonly remoteLayoutSaver: RemoteLayoutSaver | null;
  homeInfo: MachineHome | null;

  registry: WorkspaceRegistry | null;
  owner: ProjectStateOwner | null = null;
  /**
   * Whether a status applied now is its machine's own live inventory, so a worktree missing from it
   * is known to be gone. Always for this PC's daemon; `MachineState` answers for a remote project,
   * and until it does nothing is known gone.
   */
  reportsLiveInventory: () => boolean = () => !this.isRemote;
  /**
   * Leaves suspended agents paused on the next open: a project another device or the CLI added
   * was not suspended by this app's quit, so its benched agents stay benched.
   */
  keepsSuspendedAgentsOnNextOpen = false;
  isRegistering = false;
  private pendingMigrationRegistration: 'picker' | 'legacy' | undefined;

  private readonly service: WorkspaceService;
  private readonly layout: CachedWorkspacePersistence | null;
  private readonly layoutHost: LayoutHostIO | null;
  private readonly env: ProjectEnvironment;

  private openTask: Token | null = null;
  private refreshTask: Token | null = null;
  private refreshPending = false;
  /** How many status events the stream has delivered. */
  private statusEvents = 0;
  private remoteLayoutTask: Token | null = null;
  private resubscribeTask: Token | null = null;
  private manifestWatch: Promise<WatchId | null> | null = null;
  private subscribed = false;
  /** Resolves once the local layout document has been read (the registry may reconcile). */
  private layoutReady: Promise<void> = Promise.resolve();
  /**
   * Agents killed locally whose removal the daemon has not written to the manifest yet. Without
   * this, a refresh landing in that window would re-adopt the dead agent into a new workspace.
   */
  private readonly killedAgentIds = new Set<string>();

  constructor(options: ProjectStateOptions) {
    this.projectRoot = options.projectRoot;
    this.homeInfo = options.homeInfo ?? null;
    this.machineId = options.machineId ?? null;
    this.projectId = projectKeyId(projectKey(this.projectRoot, this.machineId));
    this.client = options.client ?? localDaemonClient;
    this.service = options.service ?? new DaemonWorkspaceService(this.client);
    this.registry = options.registry ?? null;
    this.layout = this.machineId === null ? (options.layout ?? null) : null;
    this.layoutHost =
      this.machineId === null ? null : (options.layoutHost ?? daemonLayoutHostIO(this.client));
    this.remoteLayoutSaver =
      this.layoutHost === null
        ? null
        : RemoteLayoutSaver.forHost(this.projectRoot, this.layoutHost);
    this.env = { ...DEFAULT_PROJECT_ENVIRONMENT, ...options.environment };
    this.store = createStore<ProjectStateFields>()(() => ({
      rootAgents: [],
      worktrees: [],
      hasLoadedWorktrees: false,
      worktreeMigrationRequired: false,
      isUnavailable: false,
      identity: null,
    }));
  }

  // MARK: Observable accessors

  get id(): string {
    return this.projectId;
  }

  get isRemote(): boolean {
    return this.machineId !== null;
  }

  get isMachineHome(): boolean {
    return this.homeInfo !== null;
  }

  get projectName(): string {
    return this.isMachineHome ? 'Home' : lastPathComponent(this.projectRoot);
  }

  get rootAgents(): readonly AgentModel[] {
    return this.store.getState().rootAgents;
  }

  get worktrees(): readonly WorktreeModel[] {
    return this.store.getState().worktrees;
  }

  get hasLoadedWorktrees(): boolean {
    return this.store.getState().hasLoadedWorktrees;
  }

  get isUnavailable(): boolean {
    return this.store.getState().isUnavailable;
  }

  set isUnavailable(value: boolean) {
    this.store.setState({ isUnavailable: value });
  }

  /** Stands in for the daemon in tests, as Swift's `markWorktreesLoadedForTesting`. */
  markWorktreesLoadedForTesting(): void {
    this.store.setState({ hasLoadedWorktrees: true });
  }

  get identity(): ProjectIdentity | null {
    return this.store.getState().identity;
  }

  /**
   * The project this checkout belongs to: its project ID, or its own key when its daemon reports
   * none (RF-6). `projectId` stays the checkout's address.
   */
  get groupKey(): string {
    return groupKey({ projectId: this.projectId, identity: this.identity });
  }

  /**
   * Takes a fresh identity report, writing only a change. A changed `origin` moves the checkout to
   * its new project on the next build, and its checkout-level state (keyed by `projectId`) goes
   * with it (D-H17). A report that names no project ID (a transient git error, or an entry without
   * identity fields) keeps the last-known identity with the report's reason (`mergedIdentity`), so
   * a checkout never drops out of its project for one bad read; only a different ID moves it.
   */
  applyIdentity(report: ProjectIdentity | null): void {
    const next = mergedIdentity(this.identity, report);
    if (JSON.stringify(next) !== JSON.stringify(this.identity)) {
      this.store.setState({ identity: next });
    }
  }

  /** What the sidebar reads (WIN-6.5's `ProjectSnapshot`). */
  snapshot(): ProjectSnapshot {
    const s = this.store.getState();
    return {
      projectId: this.projectId,
      projectRoot: this.projectRoot,
      rootAgents: s.rootAgents,
      worktrees: s.worktrees,
      hasLoadedWorktrees: s.hasLoadedWorktrees,
      worktreeMigrationRequired: s.worktreeMigrationRequired,
      isUnavailable: s.isUnavailable,
      layoutError: this.registry?.layoutErrorsByProject[this.projectId] ?? null,
      identity: s.identity,
    };
  }

  // MARK: Lifecycle

  startWatching(source = this.pendingMigrationRegistration): void {
    if (this.isRemote) {
      this.startWatchingRemote();
      return;
    }
    const root = this.projectRoot;
    // One open only, whether or not it succeeds.
    const keepsSuspendedAgents = this.keepsSuspendedAgentsOnNextOpen;
    this.keepsSuspendedAgentsOnNextOpen = false;

    const task: Token = {};
    this.isRegistering = source !== undefined;
    this.openTask = task;
    this.cancelRefresh();
    this.stopManifestWatch();
    this.store.setState({ hasLoadedWorktrees: false });
    const layout = this.layout;
    if (layout !== null && !layout.isOpen(this.projectId)) {
      this.layoutReady = layout.open(this.projectId);
    }
    const current = () => this.openTask === task;

    void (async () => {
      if (source !== undefined) {
        const deadline = this.env.now() + DAEMON_CONNECT_BUDGET_MS;
        let attempt = 0;
        try {
          for (;;) {
            const response =
              source === 'picker'
                ? await sendProjectRegistration(this.client, root)
                : await this.client.send({ type: 'init', project_root: root });
            if (!current()) return;
            if (response.type === 'init_result') {
              this.pendingMigrationRegistration = undefined;
              break;
            }
            if (response.type === 'error' && response.code === 'MANIFEST_MIGRATION_REQUIRED') {
              this.pendingMigrationRegistration = source;
              this.store.setState({ worktreeMigrationRequired: true });
              break;
            }
            // BUSY explicitly refused the operation, so it is safe to retry.
            if (
              response.type === 'error' &&
              response.code === 'BUSY' &&
              this.env.now() < deadline
            ) {
              attempt += 1;
              await this.env.sleep(Math.min(attempt, 4) * 1000);
              if (!current()) return;
              continue;
            }
            throw new Error(
              response.type === 'error' ? response.message : 'Unexpected registration response',
            );
          }
          this.isRegistering = this.pendingMigrationRegistration !== undefined;
        } catch (error) {
          if (!current()) return;
          this.isRegistering = false;
          this.owner?.closeProject?.(root);
          this.owner?.showError(`Could not open ${root}: ${errorMessage(error)}`);
          return;
        }
      }

      this.manifestWatch = this.env.watchManifest(root).then(
        (id) => id,
        () => null,
      );
      this.startSubscriptions();
      // Resume from the snapshot taken after init, not after a fixed delay: a slow first load
      // would otherwise resume against the agents from before init and leave new ones paused.
      try {
        const snapshot = await this.service.loadWorkspace(root);
        await this.layoutReady;
        if (!current()) return;
        if (this.pendingMigrationRegistration !== undefined) {
          // Migration may have completed before the manifest watch started.
          this.startWatching();
          return;
        }
        this.apply(snapshot);
        this.store.setState({ hasLoadedWorktrees: true });
      } catch (error) {
        if (!current()) return;
        this.captureWorktreeMigration(error);
        this.logBackground(error, `loading ${root} after opening it`);
        return;
      }
      if (!keepsSuspendedAgents && !this.isMachineHome) this.resumeSuspendedAgents();
    })();
  }

  /**
   * A remote daemon is never started or initialized from here (MACH-003): the machine's connection
   * owns reachability. Load the layout through the host, then read status like a local project.
   */
  private startWatchingRemote(): void {
    const task: Token = {};
    this.openTask = task;
    this.cancelRefresh();
    this.resubscribeTask = null;
    this.store.setState({ hasLoadedWorktrees: false });
    this.startRemoteLayoutRestore();
    // Status and grid stream from the machine's daemon, like a local project's.
    this.startSubscriptions();
    void (async () => {
      try {
        const snapshot = await this.service.loadWorkspace(this.projectRoot);
        if (this.openTask !== task) return;
        this.apply(snapshot);
        this.store.setState({ hasLoadedWorktrees: true });
      } catch (error) {
        if (this.openTask !== task) return;
        this.captureWorktreeMigration(error);
        // The machine row reports reachability; the status stream retries on its own.
        this.env.log(`[Remote ${this.projectId}] status failed: ${errorMessage(error)}`);
      }
    })();
  }

  /** (Re)start reading the remote layout: Retry Layout tries now instead of after the backoff. */
  retryRemoteLayout(): void {
    if (!this.isRemote || this.isUnavailable) return;
    this.startRemoteLayoutRestore();
  }

  private startRemoteLayoutRestore(): void {
    this.remoteLayoutTask = null;
    const registry = this.registry;
    const saver = this.remoteLayoutSaver;
    const host = this.layoutHost;
    if (registry === null || saver === null || host === null) return;
    const task: Token = {};
    this.remoteLayoutTask = task;
    void ProjectState.restoreRemoteLayout({
      projectRoot: this.projectRoot,
      projectId: this.projectId,
      host,
      registry,
      saver,
      isCancelled: () => this.remoteLayoutTask !== task,
      sleep: (ms) => this.env.sleep(ms),
    });
  }

  /**
   * Read a remote layout through its host until it arrives, then adopt it and route the project's
   * saves to `saver`. A failed read (anything but a missing file) surfaces as a layout error and is
   * retried with backoff; the saver is not registered meanwhile, so no empty layout can be saved
   * over the real one.
   */
  static async restoreRemoteLayout(options: {
    projectRoot: string;
    projectId: string;
    host: LayoutHostIO;
    registry: WorkspaceRegistry;
    saver: RemoteLayoutSaver;
    isCancelled: () => boolean;
    sleep: (ms: number) => Promise<void>;
    retryDelayMs?: (attempt: number) => number;
  }): Promise<void> {
    const { projectRoot, projectId, host, registry, saver, isCancelled } = options;
    const retryDelayMs = options.retryDelayMs ?? ((attempt) => Math.min(2 * attempt, 30) * 1000);
    let attempt = 0;
    while (!isCancelled()) {
      try {
        const layout = await loadRemoteLayout(host, projectRoot);
        if (isCancelled()) return;
        saver.loaded(layout.modifiedMs);
        saver.onConflict((document, modified) => {
          registry.adoptExternalLayout(projectId, workspacesFromText(document));
          saver.loaded(modified);
        });
        registry.registerRemoteProject(projectId, layout.workspaces, (workspaces, active) => {
          saver.save(workspaces, active, () => {
            registry.layoutWritten(projectId, [...workspaces]);
          });
        });
        return;
      } catch (error) {
        if (isCancelled()) return;
        attempt += 1;
        registry.setRemoteLayoutError(projectId, errorMessage(error));
        await options.sleep(retryDelayMs(attempt));
      }
    }
  }

  stopWatching(): void {
    this.invalidateSignals();
    this.openTask = null;
    this.remoteLayoutTask = null;
    this.resubscribeTask = null;
    this.cancelRefresh();
    this.stopManifestWatch();
    if (this.subscribed) {
      this.subscribed = false;
      void this.env.stopSubscriptions(this.projectRoot, this.machineId).catch(() => false);
    }
  }

  private stopManifestWatch(): void {
    const watch = this.manifestWatch;
    this.manifestWatch = null;
    void watch?.then((id) => (id === null ? false : this.env.unwatch(id).catch(() => false)));
  }

  private startSubscriptions(): void {
    this.subscribed = true;
    void this.env.startSubscriptions(this.projectRoot, this.machineId).catch((error: unknown) => {
      this.env.log(`[Subscriptions ${this.projectId}] ${errorMessage(error)}`);
    });
  }

  // MARK: Events (forwarded by AppState)

  /** A `status-event` for this project: the full status, on subscribe and after every change. */
  applyStatusEvent(
    worktrees: readonly WorktreeEntry[],
    agents: readonly AgentStatusReport[],
  ): void {
    const snapshot = workspaceSnapshot(worktrees, agents);
    this.statusEvents += 1;
    const task = this.openTask;
    void this.layoutReady.then(() => {
      if (
        (task !== null && this.openTask !== task) ||
        this.pendingMigrationRegistration !== undefined
      )
        return;
      this.apply(snapshot);
    });
  }

  /** `subscription-state` for this project's status stream. */
  handleSubscriptionState(event: SubscriptionStateEvent): void {
    if (event.kind !== 'status' || event.state !== 'daemon_lost') return;
    // A project stopped as its stream dropped stays stopped.
    if (!this.subscribed) return;
    // The daemon is gone (crashed, or exited with the instance that launched it). startWatching
    // inits and resumes, so this project's agents come back on the new one.
    this.invalidateSignals();
    if (!this.isRemote) {
      this.startWatching();
      return;
    }
    // Never start a remote daemon; resubscribe once it answers again.
    const task: Token = {};
    this.resubscribeTask = task;
    void this.env.sleep(REMOTE_RESUBSCRIBE_DELAY_MS).then(() => {
      if (this.resubscribeTask === task) this.startWatching();
    });
  }

  /** `manifest-changed` for this project. */
  handleManifestChanged(): void {
    this.refresh();
  }

  /**
   * Its computer converted the worktree manifest (Convert…): drop the guidance and reload. A
   * registration that was waiting on the conversion is retried by the refresh.
   */
  worktreesConverted(): void {
    this.store.setState({ worktreeMigrationRequired: false });
    this.refresh();
  }

  // MARK: Data

  private invalidateSignals(): void {
    const s = this.store.getState();
    this.store.setState({
      rootAgents: s.rootAgents.map(withoutSignal),
      worktrees: s.worktrees.map((worktree) => ({
        ...worktree,
        agents: worktree.agents.map(withoutSignal),
      })),
    });
  }

  refresh(): void {
    const root = this.projectRoot;
    // Swift's layout watcher: the document may have changed (or appeared) under this app.
    const layout = this.layout;
    if (layout !== null && layout.isOpen(this.projectId)) {
      void layout.refresh(this.projectId).then((changed) => {
        if (changed) this.registry?.adoptLocalLayoutIfChanged(this.projectId);
      });
    }
    if (this.refreshTask !== null) {
      this.refreshPending = true;
      return;
    }
    void this.startRefresh(root);
  }

  /**
   * Re-reads a remote project's status, in case its stream missed a change: nothing else would
   * notice. Nothing to do while a load is running or the project isn't followed.
   */
  async pollStatus(): Promise<void> {
    if (!this.isRemote || this.isUnavailable || !this.subscribed || this.refreshTask !== null) {
      return;
    }
    await this.startRefresh(this.projectRoot, true);
  }

  private cancelRefresh(): void {
    this.refreshTask = null;
    this.refreshPending = false;
  }

  /** `polling`: a status event that arrives during the load is newer than its answer. */
  private startRefresh(root: string, polling = false): Promise<void> {
    const statusEvents = this.statusEvents;
    const task: Token = {};
    this.refreshTask = task;
    this.refreshPending = false;
    return (async () => {
      try {
        const snapshot = await this.service.loadWorkspace(root);
        await this.layoutReady;
        if (this.refreshTask !== task) return;
        if (this.pendingMigrationRegistration !== undefined) {
          this.startWatching();
          return;
        }
        if (polling && this.statusEvents !== statusEvents) return;
        this.apply(snapshot);
        if (!this.hasLoadedWorktrees) this.store.setState({ hasLoadedWorktrees: true });
      } catch (error) {
        if (this.refreshTask === task) {
          this.captureWorktreeMigration(error);
          this.logBackground(error, `refreshing ${root}`);
        }
      } finally {
        if (this.refreshTask === task) {
          this.refreshTask = null;
          if (this.refreshPending) void this.startRefresh(root);
        }
      }
    })();
  }

  // MARK: Queries

  agent(id: string): AgentModel | null {
    for (const worktree of this.worktrees) {
      const agent = worktree.agents.find((candidate) => candidate.id === id);
      if (agent !== undefined) return agent;
    }
    return this.rootAgents.find((candidate) => candidate.id === id) ?? null;
  }

  get allAgents(): AgentModel[] {
    return [...this.worktrees.flatMap((worktree) => worktree.agents), ...this.rootAgents];
  }

  worktreeId(agentId: string): string | null {
    return (
      this.worktrees.find((worktree) => worktree.agents.some((agent) => agent.id === agentId))
        ?.id ?? null
    );
  }

  // MARK: Agent operations

  createAgent(options: {
    agent: string;
    prompt: string;
    isWorktree?: boolean;
    selection: SidebarSelection | null;
    command?: string | null;
    /** Absent for Full. */
    role?: string | undefined;
    /** Runs once the daemon has started the agent, and not when it fails. */
    onStarted?: (() => void) | undefined;
  }): void {
    const target = resolveSpawnTarget({
      isWorktree: options.isWorktree ?? false,
      selection: options.selection,
      worktreeIdForWorkspace: (id) => {
        const workspace = this.registry?.workspace(id) ?? null;
        return workspace === null ? null : containerWorktreeId(workspace.container);
      },
    });
    const request = {
      type: 'spawn',
      project_root: this.projectRoot,
      prompt: options.prompt,
      agent: options.agent,
      name: null,
      root: target.root,
      worktree: target.worktree,
      command: options.command ?? null,
      mode: spawnMode(),
      ...(options.role === undefined ? {} : { role: options.role }),
    } as const;
    const parent = options.isWorktree ? this.worktreeParentForSelection(options.selection) : null;
    if (options.isWorktree === true && parent === null && !this.isMachineHome) {
      // A new worktree at the project level fetches its base first (C6).
      void this.spawnFetchFirst(request, false).then((outcome) => {
        if (outcome.kind === 'error' && outcome.message !== '')
          this.owner?.showError(outcome.message);
        if (outcome.kind !== 'fetchFailed') return;
        this.owner?.showWorktreeFetchFailure?.(this.projectId, outcome.failure, (allowLocalBase) =>
          this.spawnFetchFirst(request, allowLocalBase),
        );
      });
      return;
    }
    this.sendDaemonRequest(
      this.isMachineHome ? this.scopedSpawn(request) : this.withWorktreeParent(request, parent),
      (response) => {
        if (response.type !== 'spawn_result') return;
        this.showSpawnedAgent(response.agent_id);
        options.onStarted?.();
      },
    );
  }

  private showSpawnedAgent(agentId: string): void {
    if (this.owner?.projectState(this.projectId) != null) {
      this.owner.setActiveProjectRoot(this.projectId);
    }
    this.owner?.setPendingSelectAgentId(agentId);
  }

  /** A spawn into a new worktree with fetch-first (C6); see {@link createWorktreeFetchFirst}. */
  private async spawnFetchFirst(
    request: Extract<Request, { type: 'spawn' }>,
    allowLocalBase: boolean,
  ): Promise<NewWorktreeOutcome> {
    const flagged = withFetchFirstFlags(request, this.fetchFlags(allowLocalBase));
    let response: Response;
    try {
      if (flagged.base_commit != null) await this.owner?.publishPinnedBase?.(this.projectId);
      response = await this.send(flagged);
    } catch (error) {
      // A cancelled request (the project closed) says nothing.
      return { kind: 'error', message: isCancellation(error) ? '' : errorMessage(error) };
    }
    const failure = decodeWorktreeFetchFailed(response);
    if (failure !== null) return { kind: 'fetchFailed', failure };
    if (response.type === 'error') {
      return { kind: 'error', message: response.message, code: response.code };
    }
    if (response.type !== 'spawn_result') {
      return {
        kind: 'error',
        message: `The daemon did not start an agent in ${this.projectName}.`,
      };
    }
    this.showSpawnedAgent(response.agent_id);
    return { kind: 'created', worktreeId: response.worktree_id ?? null };
  }

  reopenHomeTerminal(agentId: string): void {
    if (!this.isMachineHome) return;
    this.sendDaemonRequest(
      { type: 'resume', project_root: this.projectRoot, agent_id: agentId },
      () => {},
    );
  }

  private scopedSpawn(launch: Extract<Request, { type: 'spawn' }>): Request {
    return this.isMachineHome ? spawnHomeRequest(this.projectRoot, launch) : launch;
  }

  /**
   * Spawn an agent into a specific tab. The tab is reserved before the request goes out, so
   * whichever arrives first (the manifest write or the spawn response) the agent lands in this tab.
   * The request also names the tab, so any other Mac or PC showing this project places it there.
   */
  spawnAgentForSurface(options: {
    agent: string;
    prompt: string;
    workspaceId: string;
    surfaceId: number;
    command?: string | null;
    /** Absent for Full. */
    role?: string | undefined;
  }): void {
    const registry = this.registry;
    const workspace = registry?.workspace(options.workspaceId) ?? null;
    if (registry === null || workspace === null) return;
    const root = this.projectId;
    const { workspaceId, surfaceId } = options;
    const spawnWorktree = containerWorktreeId(workspace.container);

    registry.reserveSurface(root, workspaceId, surfaceId);
    const request = this.scopedSpawn({
      type: 'spawn',
      project_root: this.projectRoot,
      prompt: options.prompt,
      agent: options.agent,
      name: null,
      root: spawnWorktree === null,
      worktree: spawnWorktree,
      command: options.command ?? null,
      placement: { workspace: registry.storedWorkspaceId(root, workspaceId), surface: surfaceId },
      mode: spawnMode(),
      ...(options.role === undefined ? {} : { role: options.role }),
    });

    // Another app showing this project must see the new tab before the agent appears, or it has
    // nowhere to put it: write the layout first.
    registry.saveNow(root);
    const saver = this.remoteLayoutSaver;
    void (async () => {
      let layoutFlushed = true;
      if (saver === null) {
        await this.layout?.flush();
      } else {
        layoutFlushed = await saver.flush(5000);
        // A save that met another machine's write merges and queues the merge; write that too.
        if (layoutFlushed && registry.hasPendingSave(root)) {
          registry.saveNow(root);
          layoutFlushed = await saver.flush(5000);
        }
      }
      // The tab may have been closed or filled while the layout was written.
      const current = registry.workspace(workspaceId);
      const surface = current === null ? null : surfaceById(current, surfaceId);
      if (surface?.content.kind !== 'empty') {
        registry.releaseReservation(root, workspaceId, surfaceId);
        return;
      }
      if (
        saver !== null &&
        (!layoutFlushed || !registry.hasPersistedEmptySurface(root, workspaceId, surfaceId))
      ) {
        registry.releaseReservation(root, workspaceId, surfaceId);
        this.owner?.showError('Could not save the remote tab before starting the agent.');
        return;
      }
      this.sendSurfaceSpawn(request, workspaceId, surfaceId);
    })();
  }

  private sendSurfaceSpawn(request: Request, workspaceId: string, surfaceId: number): void {
    const root = this.projectId;
    const registry = this.registry;
    this.sendDaemonRequest(
      request,
      (response) => {
        if (response.type === 'spawn_result') {
          registry?.fulfillReservation(root, workspaceId, surfaceId, response.agent_id);
        } else {
          registry?.releaseReservation(root, workspaceId, surfaceId);
        }
      },
      () => {
        registry?.releaseReservation(root, workspaceId, surfaceId);
      },
    );
  }

  worktreeParentForSelection(selection: SidebarSelection | null): string | null {
    if (selection?.kind === 'worktree') return selection.id;
    if (selection?.kind !== 'workspace') return null;
    const workspace = this.registry
      ?.workspaces(this.projectId)
      .find(({ id }) => id === selection.id);
    return workspace === undefined ? null : containerWorktreeId(workspace.container);
  }

  private withWorktreeParent(
    request: Extract<Request, { type: 'create_worktree' | 'spawn' }>,
    parentWorktreeId: string | null,
  ): Request {
    return parentWorktreeId === null
      ? request
      : {
          type: 'nested_worktree',
          project_root: this.projectRoot,
          parent_worktree_id: parentWorktreeId,
          request,
        };
  }

  /**
   * The flags for a new top-level worktree here: the pinned commit on a mesh computer, else the C6
   * flags gated on this checkout's daemon (C7).
   */
  private fetchFlags(allowLocalBase: boolean): FetchFirstFlags {
    return newWorktreeFlags(
      this.pinnedBase(),
      fetchFirstFlags(
        this.identity?.remoteKey ?? null,
        this.owner?.speaksProjectPlacement?.(this.machineId) ?? false,
        allowLocalBase,
      ),
    );
  }

  private pinnedSwarmBase(): { base_commit?: string } {
    const pinned = this.pinnedBase();
    return pinned === null ? {} : { base_commit: pinned };
  }

  private pinnedBase(): string | null {
    return this.owner?.pinnedBaseCommit?.(this.projectId) ?? null;
  }

  /**
   * New worktree at the project level with fetch-first (MESH-PROJ.5, contract C6): the daemon
   * fetches the base from the identifying remote and creates the worktree from it. A checkout with
   * no remote creates as before. A failed fetch creates nothing and comes back as `fetchFailed`;
   * `allowLocalBase` is the person's explicit choice of the local tip.
   */
  async createWorktreeFetchFirst(
    name: string | null,
    allowLocalBase = false,
  ): Promise<NewWorktreeOutcome> {
    const request = withFetchFirstFlags(
      { type: 'create_worktree', project_root: this.projectRoot, name } as const,
      this.fetchFlags(allowLocalBase),
    );
    let response: Response;
    try {
      if (request.base_commit != null) await this.owner?.publishPinnedBase?.(this.projectId);
      response = await this.send(request);
    } catch (error) {
      // A cancelled request (the project closed) says nothing.
      return { kind: 'error', message: isCancellation(error) ? '' : errorMessage(error) };
    }
    const failure = decodeWorktreeFetchFailed(response);
    if (failure !== null) return { kind: 'fetchFailed', failure };
    if (response.type === 'error') {
      return { kind: 'error', message: response.message, code: response.code };
    }
    if (response.type !== 'create_worktree_result') {
      return {
        kind: 'error',
        message: `The daemon did not create a worktree in ${this.projectName}.`,
      };
    }
    this.showCreatedWorktree(response.worktree_id);
    return { kind: 'created', worktreeId: response.worktree_id };
  }

  private showCreatedWorktree(worktreeId: string): void {
    if (this.owner?.projectState(this.projectId) != null) {
      this.owner.setActiveProjectRoot(this.projectId);
    }
    this.owner?.setPendingWorktreeDestination({ projectId: this.projectId, worktreeId });
  }

  createWorktree(name: string | null, parentWorktreeId: string | null = null): void {
    const pinned = parentWorktreeId === null ? this.pinnedBase() : null;
    const request = {
      type: 'create_worktree',
      project_root: this.projectRoot,
      name,
      ...(pinned === null ? {} : { base_commit: pinned }),
    } as const;
    void this.publishedFirst(pinned).then(() => {
      this.sendDaemonRequest(this.withWorktreeParent(request, parentWorktreeId), (response) => {
        if (response.type !== 'create_worktree_result') return;
        if (this.owner?.projectState(this.projectId) != null) {
          this.owner.setActiveProjectRoot(this.projectId);
        }
        this.owner?.setPendingWorktreeDestination({
          projectId: this.projectId,
          worktreeId: response.worktree_id,
        });
      });
    });
  }

  /** Resolves once a pinned commit is published (nothing to do when `pinned` is null). */
  private publishedFirst(pinned: string | null): Promise<void> {
    if (pinned === null) return Promise.resolve();
    return this.owner?.publishPinnedBase?.(this.projectId) ?? Promise.resolve();
  }

  /**
   * Swift `handlePaletteResult`. `runLocalSwarm` runs a local swarm as the Agents & skills page
   * does; without it a local swarm runs through the daemon like a remote one.
   */
  handlePaletteResult(
    result: CommandPaletteResult,
    selection: SidebarSelection | null,
    runLocalSwarm?: (projectRoot: string, name: string) => Promise<void>,
    parentWorktreeId = this.worktreeParentForSelection(selection),
    onAgentStarted?: () => void,
  ): void {
    switch (result.kind) {
      case 'spawnBuiltIn':
        this.createAgent({
          agent: result.variant.id,
          prompt: result.prompt ?? '',
          isWorktree: createsWorktree(result.variant),
          selection,
          role: result.role,
          onStarted: onAgentStarted,
        });
        return;
      case 'spawnAgentDef':
        this.withAgentLaunch(result.def, result.prompt, (launch) => {
          this.createAgent({
            ...launch,
            selection,
            role: result.role,
            onStarted: onAgentStarted,
          });
        });
        return;
      case 'runSwarm':
        if (this.isRemote || runLocalSwarm === undefined) {
          // The swarm runs on this project's machine, resolved by its daemon.
          const swarm = {
            type: 'run_swarm',
            project_root: this.projectRoot,
            swarm_name: result.def.name,
            vars: {},
            ...this.pinnedSwarmBase(),
          } as const;
          void this.publishedFirst(swarm.base_commit ?? null).then(() => {
            this.sendDaemonCommand(swarm);
          });
        } else {
          void runLocalSwarm(this.projectRoot, result.def.name);
        }
        return;
      case 'createWorktree':
        // Only Child Worktree creates under the selection. Worktree creates at the project level
        // even while a worktree is selected, which is where the selection is left after creating
        // one or spawning into it.
        if (
          !result.nested &&
          this.owner?.beginNewWorktree?.(this.projectId, result.name) === true
        ) {
          return;
        }
        this.createWorktree(result.name, result.nested ? parentWorktreeId : null);
        return;
      case 'openFilePane':
      case 'addProject':
      case 'openBrowserPane':
      case 'openSimulatorPane':
        return; // Only offered by pane-targeted palettes, which handle it themselves.
    }
  }

  /**
   * What an agent definition starts with: the prompt typed for it, else its saved prompt's text or
   * its own. A saved prompt is read from this project's machine first.
   */
  withAgentLaunch(
    def: AgentDefInfo,
    typed: string | null,
    start: (launch: { agent: string; prompt: string; command: string | null }) => void,
  ): void {
    const agent = def.agent_type;
    const { template, inline_prompt: inlinePrompt } = def;
    const command = def.command ?? null;
    if (typed !== null || template === null || template === '') {
      start({ agent, prompt: typed ?? inlinePrompt ?? '', command });
      return;
    }
    agentLaunch(this.client, this.projectRoot, { template, inlinePrompt, command }).then(
      (launch) => {
        start({ agent, ...launch });
      },
      (error: unknown) => {
        this.owner?.showError(`Could not start ${def.name}: ${describeRequestError(error)}`);
      },
    );
  }

  /** The roles that count in this project, or null when its daemon tells of none. */
  async roles(): Promise<readonly RoleInfo[] | null> {
    const response = await this.send({ type: 'role_list', project_root: this.projectRoot }).catch(
      () => null,
    );
    return response?.type === 'role_list' ? response.roles : null;
  }

  /** Approves `role` as it was shown; what went wrong, or null. */
  async approveRole({ name, digest }: RoleInfo): Promise<string | null> {
    try {
      const response = await this.send({
        type: 'role_approve',
        project_root: this.projectRoot,
        name,
        digest,
      });
      return response.type === 'error' ? response.message : null;
    } catch (error) {
      return errorMessage(error);
    }
  }

  /** Eagerly remove an agent from the local model, then kill it. Prevents a sidebar flash. */
  removeAndKillAgent(agentId: string): void {
    this.killedAgentIds.add(agentId);
    const s = this.store.getState();
    this.store.setState({
      rootAgents: s.rootAgents.filter((agent) => agent.id !== agentId),
      worktrees: s.worktrees.map((worktree) =>
        worktree.agents.some((agent) => agent.id === agentId)
          ? { ...worktree, agents: worktree.agents.filter((agent) => agent.id !== agentId) }
          : worktree,
      ),
    });
    this.reconcile();
    this.killAgent(agentId);
  }

  killAgent(agentId: string): void {
    this.killedAgentIds.add(agentId);
    // The agent stays hidden while the request is pending; if the daemon refuses, it is still
    // alive and must come back.
    this.sendDaemonRequest(
      { type: 'kill', project_root: this.projectRoot, target: { agent: agentId } },
      () => {},
      () => {
        this.killedAgentIds.delete(agentId);
        this.refresh();
      },
    );
  }

  renameAgent(agentId: string, name: string): void {
    this.sendDaemonCommand({
      type: 'rename',
      project_root: this.projectRoot,
      agent_id: agentId,
      name,
    });
  }

  killAllAgents(): void {
    this.sendDaemonCommand({ type: 'kill', project_root: this.projectRoot, target: 'all' });
  }

  deleteWorktree(worktreeId: string, localOnly: boolean): void {
    this.sendDaemonRequest(
      {
        type: localOnly ? 'delete_worktree_local' : 'delete_worktree',
        project_root: this.projectRoot,
        worktree_id: worktreeId,
      },
      (response) => {
        if (
          response.type === 'delete_worktree_result' &&
          (response.error != null || !response.directory_removed)
        ) {
          this.owner?.showError(response.error ?? 'Could not remove the worktree directory.');
        }
      },
    );
  }

  /**
   * The daemon has no such worktree: it was removed elsewhere and this copy is stale. Drop the
   * row, then reload in case more is.
   */
  private dropMissingWorktree(worktreeId: string): void {
    const worktrees = this.worktrees.filter((worktree) => worktree.id !== worktreeId);
    if (worktrees.length !== this.worktrees.length) {
      this.store.setState({ worktrees });
      this.reconcile();
    }
    this.refresh();
  }

  killWorktreeAgents(worktreeId: string): void {
    this.sendDaemonCommand({
      type: 'kill',
      project_root: this.projectRoot,
      target: { worktree: worktreeId },
    });
  }

  // MARK: Resume

  private resumeSuspendedAgents(): void {
    for (const agent of this.allAgents) {
      if (!agent.suspended) continue;
      const name = agentDisplayName(agent);
      void this.client
        .send({ type: 'resume', project_root: this.projectRoot, agent_id: agent.id })
        .then(
          (response) => {
            if (response.type === 'error') {
              this.env.log(`[Daemon] resuming ${name}: ${response.message}`);
            }
          },
          (error: unknown) => {
            this.logBackground(error, `resuming ${name}`);
          },
        );
    }
  }

  /**
   * The one place manifest data enters this project's state. Reconciling on the same edge that
   * delivers the agents keeps panes and rows in step.
   */
  private apply(snapshot: WorkspaceSnapshot): void {
    let filteredRoot: readonly AgentModel[] = snapshot.rootAgents;
    let filteredWorktrees: readonly WorktreeModel[] = snapshot.worktrees;
    if (this.killedAgentIds.size > 0) {
      // A kill the manifest has caught up on can stop being suppressed.
      const stillPresent = new Set(
        [...snapshot.rootAgents, ...snapshot.worktrees.flatMap((w) => w.agents)].map((a) => a.id),
      );
      for (const id of [...this.killedAgentIds]) {
        if (!stillPresent.has(id)) this.killedAgentIds.delete(id);
      }
      filteredRoot = snapshot.rootAgents.filter((agent) => !this.killedAgentIds.has(agent.id));
      filteredWorktrees = snapshot.worktrees.map((worktree) => ({
        ...worktree,
        agents: worktree.agents.filter((agent) => !this.killedAgentIds.has(agent.id)),
      }));
    }
    this.merge(filteredRoot, filteredWorktrees);
    this.reconcile(this.reportsLiveInventory());
  }

  /**
   * Shows the worktrees a computer last reported until it answers (its snapshot, MESH-TREE.1);
   * the next status replaces them.
   */
  restoreWorktrees(worktrees: readonly WorktreeModel[]): void {
    this.store.setState({ worktrees });
  }

  /** Replace only what changed, so unchanged lists keep their identity for subscribers. */
  private merge(rootAgents: readonly AgentModel[], worktrees: readonly WorktreeModel[]): void {
    const s = this.store.getState();
    const next: { -readonly [K in keyof ProjectStateFields]?: ProjectStateFields[K] } = {};
    if (s.worktreeMigrationRequired) next.worktreeMigrationRequired = false;
    if (!structurallyEqual(s.worktrees, worktrees)) next.worktrees = worktrees;
    if (!structurallyEqual(s.rootAgents, rootAgents)) next.rootAgents = rootAgents;
    if (Object.keys(next).length > 0) this.store.setState(next);
  }

  /** `worktreesConfirmed`: the owning machine reported the worktrees just now. */
  private reconcile(worktreesConfirmed = false): void {
    // A local layout that has not been read yet would surface as a restore error; the snapshot
    // reconciles once it has.
    if (this.layout !== null && !this.layout.isOpen(this.projectId)) return;
    this.registry?.reconcile(this.projectId, this.rootAgents, this.worktrees, worktreesConfirmed);
  }

  // MARK: Daemon requests

  private send(request: Request): Promise<Response> {
    const known: WorktreePaths = new Map(
      this.worktrees.map((worktree) => [worktree.id, worktree.path]),
    );
    return this.env.sendReleasingWatchers(request, (r) => this.client.send(r), known);
  }

  private logBackground(error: unknown, context: string): void {
    if (!isCancellation(error)) this.env.log(`[Daemon] ${context}: ${errorMessage(error)}`);
  }

  private captureWorktreeMigration(error: unknown): void {
    if (error instanceof DaemonWorkspaceError && error.code === 'MANIFEST_MIGRATION_REQUIRED') {
      this.store.setState({ worktreeMigrationRequired: true });
    }
  }

  private async sendRetryingOnce(request: Request): Promise<Response> {
    try {
      return await this.send(request);
    } catch (error) {
      const transportFailure =
        error !== null &&
        typeof error === 'object' &&
        'mayHaveReachedDaemon' in error &&
        typeof error.mayHaveReachedDaemon === 'boolean';
      const idempotent =
        request.type === 'health' ||
        request.type === 'status' ||
        (request.type === 'kill' &&
          typeof request.target === 'object' &&
          'agent' in request.target);
      // Even a rename that failed before delivery may be superseded while waiting to retry.
      if (
        request.type === 'rename' ||
        isCancellation(error) ||
        !transportFailure ||
        (error.mayHaveReachedDaemon && !idempotent)
      )
        throw error;
      this.logBackground(error, `retrying ${request.type}`);
      await this.env.sleep(250);
      return this.send(request);
    }
  }

  /** Fire-and-forget daemon command with standard error handling. */
  private sendDaemonCommand(request: Request): void {
    this.sendDaemonRequest(request, () => {});
  }

  /** Daemon request with response routing and standard error handling. */
  private sendDaemonRequest(
    request: Request,
    onSuccess: (response: Response) => void,
    onFailure?: () => void,
  ): void {
    void this.sendRetryingOnce(request).then(
      (response) => {
        if (
          response.type === 'error' &&
          response.code === 'WORKTREE_NOT_FOUND' &&
          (request.type === 'delete_worktree' || request.type === 'delete_worktree_local')
        ) {
          // What was asked for is already so.
          this.dropMissingWorktree(request.worktree_id);
        } else if (response.type === 'error') {
          this.owner?.showError(
            request.type === 'delete_worktree_local' && response.code === 'PARSE_ERROR'
              ? 'Update the daemon to remove worktrees locally only.'
              : request.type === 'nested_worktree' && response.code === 'PARSE_ERROR'
                ? 'Update the daemon to create child worktrees.'
                : response.message,
          );
          onFailure?.();
        } else {
          onSuccess(response);
        }
      },
      (error: unknown) => {
        if (isCancellation(error)) return;
        this.logBackground(error, `${request.type} request`);
        if (request.type === 'delete_worktree_local') {
          this.owner?.showError(
            'The daemon did not confirm removal. Refresh the project before retrying.',
          );
        }
        onFailure?.();
      },
    );
  }
}
