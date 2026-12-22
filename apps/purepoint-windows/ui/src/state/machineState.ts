// Port of apps/purepoint-macos/purepoint-macos/State/MachineState.swift (WIN-8.14).
//
// One machine in the sidebar: its connection state and the projects its daemon has registered,
// each a full `ProjectState` whose daemon, files and git are on that machine (reached through the
// backend's ssh relay). `TauriMachineDirectory` is AppState's `MachineDirectory`: the registry in
// `%USERPROFILE%\.pu\machines.json` and how a machine's state is made.
//
// Shape (DEC-14): what Swift's `@Observable` publishes lives in `machine.store`; every change also
// tells the owner (`machineChanged`), whose `projectRevision` re-renders the sidebar. Remote
// projects are followed by the owner like local ones (`followProject`).
//
// Differences from Swift:
// - Like the Mac, the machine's `subscribe_projects` stream (through the backend's relay) brings
//   roots and identities, C16 upstream included, as the daemon pushes them, once its daemon
//   reports protocol 13 or later; it closes on a disconnect or removal. The project list is also
//   polled (`inventory`, every 30 s while the daemon runs) as the fallback, and re-read after an
//   open or a removal.
// - Disconnect has no forward to close: pending layout saves are flushed (bounded) and probing
//   stops. Quit's synchronous flush is the backend's to do (each remote save is its own relay).
// - The editor windows of worktree and checkout views (`OpenEditors`) are not ported yet, so
//   unsaved file names come from the registry's file tabs only.
// - Preferences (hidden projects, user-disconnected machines) live in the webview's
//   `localStorage` under the Mac's `UserDefaults` keys.
// - The project refresh starts a uniformly random 0–1 s after the daemon is back (MACH-014), so
//   a reconnect does not ask everything of the machine at once; it never runs while the machine
//   is not connected.
// - The machine keeps an in-memory connection log of its last 50 drops and recoveries (MACH-018),
//   which the sidebar's Connection Log dialog lists.

import { createStore, type StoreApi } from 'zustand/vanilla';
import {
  MACHINE_REGISTRY_DISPLAY_PATH,
  type Machine,
  connectionStatesEqual,
  machineStatusText,
  relaysOverSsh,
} from '../model/machine';
import {
  type ConnectionLogEntry,
  nextConnectionLog,
  resumeDelayMs,
} from '../model/machineConnectionPolicy';
import {
  type DaemonRefusal,
  actionErrorMessage,
  isMemberId,
  mergeMachineLists,
} from '../model/meshMachines';
import type { MeshMemberEntry } from '../model/meshDeviceCatalog';
import { type MeshFollower, sharedMeshFollower } from '../services/meshStream';
import { type ProjectIdentity, identitiesByRoot } from '../model/projectGroup';
import {
  type MachineConnectionState,
  type MachineSnapshot,
  isDaemonRunning,
} from '../model/sidebarItem';
import type { DaemonRequester } from '../services/daemonConnection';
import {
  MachineConnection,
  addMachineToRegistry,
  loadMachineRegistry,
  machineDaemonClient,
  removeMachineFromRegistry,
  setMachineMember,
  setMachineTrusted,
  watchMachineRegistry,
} from '../services/machines';
import {
  type ProjectsChanged,
  startMachineProjectsSubscription,
  stopMachineProjectsSubscription,
} from '../services/subscriptions';
import { DaemonWorkspaceService } from '../services/workspaceService';
import type { AppStorage, MachineDirectory, MachineState } from './appState';
import { openMachineProject, removeMachineProject } from './machineStateOpenProject';
import { ProjectState, type ProjectEnvironment, type ProjectStateOwner } from './projectState';
import type { RemoteLayoutSaver } from './remoteLayoutSaver';
import type { WorkspaceRegistry } from './workspaceRegistry';

import { type MachineHome, addGitProject, readMachineHome } from './machineHome.ts';
import {
  type MachineCheckoutSnapshotStore,
  machineCheckoutSnapshot,
  sharedMachineCheckoutSnapshots,
  snapshotCheckout,
  snapshotIdentity,
  snapshotWorktree,
  snapshotWorktreeModel,
} from './machineCheckoutSnapshotStore.ts';

/** What a machine reaches in AppState (Swift's `weak var appState`). */
export interface MachineStateOwner extends ProjectStateOwner {
  readonly registry: WorkspaceRegistry | null;
  /** The machine's own state changed: the sidebar re-renders. */
  machineChanged(): void;
  /** Re-render when a remote project's own state changes, as for local ones. */
  followProject(project: ProjectState): void;
  unfollowProject(project: ProjectState): void;
  initializeActiveProjectIfNeeded(root: string): void;
  /** Applies identities, carrying the UI state of any project whose ID changes (MESH-PROJ.3). */
  trackProjectGroupChanges?(apply: () => void): void;
}

/** What `MachineState` needs of its connection (`MachineConnection`; tests stand in). */
export interface MachineConnectionLike {
  connect(): void;
  /** Stop supervising; the backend gate closes once `closeGateAfter` settles. */
  disconnect(options?: { readonly closeGateAfter?: Promise<unknown> }): void;
  refreshNow(): void;
  startDaemon(): Promise<string | null>;
}

export interface MachineStateFields {
  readonly machine: Machine;
  readonly state: MachineConnectionState;
  readonly projects: readonly ProjectState[];
  /** The latest failure of an explicit action (start daemon, project discovery). */
  readonly actionError: string | null;
  readonly isStartingDaemon: boolean;
  /** Bumped when the hidden set changes so the sidebar menu re-reads the count. */
  readonly hiddenCountRevision: number;
  /**
   * Whether the machine has reported its project list at least once. `projects` is empty both
   * before the first inventory reply and for a machine with nothing registered.
   */
  readonly hasLoadedProjects: boolean;
  /**
   * Whether `projects` are this computer's last snapshot, seeded at launch, rather than what it
   * reports now. They are shown greyed ("Not connected yet") until its first inventory.
   */
  readonly showsSnapshot: boolean;
  /**
   * The protocol the daemon reported in its last `health_report` while running; null while
   * unknown (not running, or not asked yet). Open at… needs 24 (C5 Rev 2.1, C7).
   */
  readonly daemonProtocol: number | null;
  /** The last drops and recoveries, oldest first (MACH-018). */
  readonly connectionLog: readonly ConnectionLogEntry[];
}

export interface LiveMachineStateOptions {
  readonly machine: Machine;
  readonly owner: MachineStateOwner;
  readonly makeConnection?: (
    machine: Machine,
    onState: (state: MachineConnectionState) => void,
  ) => MachineConnectionLike;
  readonly makeClient?: (machineId: string) => DaemonRequester;
  readonly storage?: AppStorage | null;
  /**
   * Each computer's last report (default: the app's store, or one over `storage` when that is
   * given, so a test's storage keeps its snapshots too).
   */
  readonly snapshots?: MachineCheckoutSnapshotStore;
  readonly projectEnvironment?: Partial<ProjectEnvironment>;
  /** How often the project list is re-read while the daemon is up. */
  readonly refreshIntervalMs?: number;
  /** The wait before the first refresh once the daemon is up (default: uniform 0–1 s). */
  readonly resumeDelayMs?: () => number;
  readonly now?: () => number;
  /** The machine's `subscribe_projects` stream (default: through the relay, in the backend). */
  readonly projectsStream?: MachineProjectsStream;
  /** Where a mesh computer's effective grants are read again when it comes up (default: the follower). */
  readonly meshGrants?: Pick<MeshFollower, 'refreshGrants'>;
  /** A mesh computer's last `SubscribeMesh` entry (default: the follower's). */
  readonly meshEntry?: (member: string) => MeshMemberEntry | undefined;
  /**
   * Records in the registry the mesh member a trusted machine's daemon reports it is (R14;
   * default: `machines_set_member`).
   */
  readonly recordMember?: (machineId: string, memberId: string) => Promise<unknown>;
}

/** Starts and stops a machine's `subscribe_projects` stream; its pushes reach `handleProjectsChanged`. */
export interface MachineProjectsStream {
  start(machineId: string): Promise<unknown>;
  stop(machineId: string): Promise<unknown>;
}

const relayProjectsStream: MachineProjectsStream = {
  start: startMachineProjectsSubscription,
  stop: stopMachineProjectsSubscription,
};

/** The first protocol whose daemon answers `subscribe_projects` (protocol 13). */
export const PROJECTS_STREAM_PROTOCOL = 13;

/** How often the project list is re-read while the daemon is up (Swift `refreshInterval`). */
export const PROJECT_REFRESH_INTERVAL_MS = 30_000;
/** How long a disconnect waits for pending layout saves. */
const DISCONNECT_FLUSH_MS = 2_000;

const USER_DISCONNECTED_KEY = 'PurePointDisconnectedMachines';

function hiddenKey(id: string): string {
  return 'PurePointHiddenRemoteProjects.' + id.toLowerCase();
}

function defaultStorage(): AppStorage | null {
  try {
    return globalThis.localStorage;
  } catch {
    return null;
  }
}

function readList(storage: AppStorage | null, key: string): string[] {
  try {
    const raw = storage?.getItem(key) ?? null;
    const parsed = raw === null ? null : (JSON.parse(raw) as unknown);
    return Array.isArray(parsed) ? parsed.filter((item) => typeof item === 'string') : [];
  } catch {
    return [];
  }
}

function writeList(storage: AppStorage | null, key: string, list: readonly string[]): void {
  try {
    if (list.length === 0) storage?.removeItem(key);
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

/** Machines the user disconnected stay disconnected across launches. */
export function isUserDisconnected(id: string, storage: AppStorage | null = defaultStorage()) {
  return readList(storage, USER_DISCONNECTED_KEY).includes(id.toLowerCase());
}

function setUserDisconnected(id: string, value: boolean, storage: AppStorage | null): void {
  const ids = new Set(readList(storage, USER_DISCONNECTED_KEY));
  if (value) ids.add(id.toLowerCase());
  else ids.delete(id.toLowerCase());
  writeList(storage, USER_DISCONNECTED_KEY, [...ids]);
}

export class LiveMachineState implements MachineState {
  homeWorkspace: ProjectState | null = null;
  readonly store: StoreApi<MachineStateFields>;
  readonly client: DaemonRequester;

  private readonly owner: MachineStateOwner;
  private readonly makeConnection: NonNullable<LiveMachineStateOptions['makeConnection']>;
  private readonly makeClient: (machineId: string) => DaemonRequester;
  private readonly storage: AppStorage | null;
  private readonly snapshots: MachineCheckoutSnapshotStore;
  private readonly projectEnvironment: Partial<ProjectEnvironment> | undefined;
  private readonly refreshIntervalMs: number;
  private connection: MachineConnectionLike;
  private connectionGeneration = 0;
  private hiddenRoots: Set<string>;
  private refreshTimer: ReturnType<typeof setInterval> | null = null;
  private readonly projectsStream: MachineProjectsStream;
  private followsProjects = false;
  private refreshStart: ReturnType<typeof setTimeout> | null = null;
  private readonly resumeDelay: () => number;
  private readonly now: () => number;
  private isUserDisconnecting = false;
  /** Set by Remove Machine: nothing this computer still reports may write its snapshot back. */
  private isForgotten = false;
  private projectListRevision = 0;
  /** Bumped when the daemon stops answering, so a late `health` reply can't stamp a newer one. */
  private daemonRunRevision = 0;
  private pendingDisconnect: Promise<void> = Promise.resolve();
  private readonly meshGrants: Pick<MeshFollower, 'refreshGrants'> | null;
  private readonly meshEntry: (member: string) => MeshMemberEntry | undefined;
  private readonly recordMember: (machineId: string, memberId: string) => Promise<unknown>;

  constructor(options: LiveMachineStateOptions) {
    this.owner = options.owner;
    this.storage = options.storage === undefined ? defaultStorage() : options.storage;
    // One store for the app; a test injects its own.
    this.snapshots = options.snapshots ?? sharedMachineCheckoutSnapshots();
    this.makeClient = options.makeClient ?? machineDaemonClient;
    this.makeConnection =
      options.makeConnection ?? ((machine, onState) => new MachineConnection(machine, onState));
    this.projectEnvironment = options.projectEnvironment;
    this.refreshIntervalMs = options.refreshIntervalMs ?? PROJECT_REFRESH_INTERVAL_MS;
    this.resumeDelay = options.resumeDelayMs ?? (() => resumeDelayMs(Math.random));
    this.now = options.now ?? Date.now;
    this.projectsStream = options.projectsStream ?? relayProjectsStream;
    this.meshGrants = options.meshGrants ?? null;
    this.meshEntry =
      options.meshEntry ?? ((member) => sharedMeshFollower().store.getState().entries.get(member));
    this.recordMember = options.recordMember ?? setMachineMember;
    this.client = this.makeClient(options.machine.id);
    this.hiddenRoots = new Set(readList(this.storage, hiddenKey(options.machine.id)));
    this.store = createStore<MachineStateFields>()(() => ({
      machine: options.machine,
      state: { kind: 'disconnected' },
      projects: [],
      actionError: null,
      isStartingDaemon: false,
      hiddenCountRevision: 0,
      hasLoadedProjects: false,
      showsSnapshot: false,
      daemonProtocol: null,
      connectionLog: [],
    }));
    this.connection = this.newConnection();
    this.seedFromSnapshot();
  }

  /**
   * Shows the checkouts this computer last reported, greyed, until it answers (MESH-TREE.1).
   * Nothing is watched: the first live inventory restores the ones still registered.
   */
  private seedFromSnapshot(): void {
    const snapshot = this.snapshots.snapshot(this.id);
    if (snapshot === null) return;
    const projects = snapshot.checkouts
      .filter((checkout) => !this.hiddenRoots.has(checkout.root))
      .map((checkout) => {
        const project = this.makeProject(checkout.root);
        project.applyIdentity(snapshotIdentity(checkout));
        project.restoreWorktrees(checkout.worktrees.map(snapshotWorktreeModel));
        project.isUnavailable = true;
        return project;
      });
    if (projects.length === 0) return;
    this.store.setState({ projects, showsSnapshot: true });
  }

  /**
   * Records what this computer reports now, for the next launch. Only a live report is written;
   * agents and terminals are not kept (D-H23).
   */
  saveCheckoutSnapshot(): void {
    if (!this.s.hasLoadedProjects || this.s.showsSnapshot || this.isForgotten) return;
    const snapshot = machineCheckoutSnapshot(
      this.projects.map((project) =>
        snapshotCheckout(
          project.projectRoot,
          project.identity,
          project.worktrees.map(snapshotWorktree),
        ),
      ),
    );
    this.snapshots.save(this.id, snapshot);
  }

  get showsSnapshot(): boolean {
    return this.s.showsSnapshot;
  }

  // MARK: Observable accessors

  private get s(): MachineStateFields {
    return this.store.getState();
  }

  private set(fields: Partial<MachineStateFields>): void {
    this.store.setState(fields);
    this.owner.machineChanged();
  }

  get machine(): Machine {
    return this.s.machine;
  }

  get id(): string {
    return this.s.machine.id;
  }

  get state(): MachineConnectionState {
    return this.s.state;
  }

  get projects(): readonly ProjectState[] {
    return this.s.projects;
  }

  private refusal: DaemonRefusal | null = null;

  get actionError(): string | null {
    return this.s.actionError;
  }

  set actionError(message: string | null) {
    this.refusal = null;
    this.set({ actionError: message });
  }

  /** The refusal behind `actionError`, when the daemon sent one (Grant… on a refusal, ruling 17). */
  get actionRefusal(): DaemonRefusal | null {
    return this.refusal;
  }

  failAction(message: string, refusal: DaemonRefusal | null): void {
    this.actionError = message;
    this.refusal = refusal;
  }

  get isStartingDaemon(): boolean {
    return this.s.isStartingDaemon;
  }

  get daemonProtocol(): number | null {
    return this.s.daemonProtocol;
  }

  get hasLoadedProjects(): boolean {
    return this.s.hasLoadedProjects;
  }

  /** The last drops and recoveries, oldest first. */
  get connectionLog(): readonly ConnectionLogEntry[] {
    return this.s.connectionLog;
  }

  get isConnectedOrConnecting(): boolean {
    return this.state.kind !== 'disconnected';
  }

  /** Whether this machine answers for the rows it shows (Swift `reportsCompleteProjects`). */
  get reportsCompleteProjects(): boolean {
    return isDaemonRunning(this.state) && this.hasLoadedProjects;
  }

  get statusText(): string {
    return machineStatusText(this.state, this.projects.length);
  }

  /** Projects hidden from the sidebar; their daemon still has them registered. */
  get hiddenProjectCount(): number {
    return this.hiddenRoots.size;
  }

  snapshot(): MachineSnapshot {
    const s = this.s;
    return {
      id: s.machine.id,
      name: s.machine.name,
      sshHost: s.machine.sshHost,
      ...(s.machine.kind === 'mesh' ? { isMesh: true } : {}),
      state: s.state,
      statusText: this.statusText,
      actionError: s.actionError,
      isStartingDaemon: s.isStartingDaemon,
      hiddenProjectCount: this.hiddenProjectCount,
      hiddenCountRevision: s.hiddenCountRevision,
      hasLoadedProjects: s.hasLoadedProjects,
      showsSnapshot: s.showsSnapshot,
      projects: s.projects.map((project) => project.snapshot()),
      home: this.homeWorkspace?.snapshot() ?? null,
    };
  }

  private newConnection(): MachineConnectionLike {
    this.connectionGeneration += 1;
    const generation = this.connectionGeneration;
    return this.makeConnection(this.machine, (state) => {
      // Ignore callbacks from a superseded connection.
      if (generation === this.connectionGeneration) this.apply(state);
    });
  }

  /**
   * Update from a fresh registry read: refresh the name, and when the SSH host changed,
   * reconnect on the new host. Called by `AppState.reloadMachines()`.
   */
  update(from: Machine): void {
    if (from.id !== this.machine.id) return;
    // Trusted SSH turned on or off changes whether the machine is relayed at all (D-H5).
    const hostChanged =
      from.sshHost !== this.machine.sshHost ||
      (from.kind ?? 'ssh') !== (this.machine.kind ?? 'ssh') ||
      (from.trusted === true) !== (this.machine.trusted === true);
    this.set({ machine: from });
    if (!hostChanged) return;
    const wasActive = this.state.kind !== 'disconnected';
    // Preserve unsaved projects across the host change — the user didn't initiate this.
    this.disconnect({ keepUnsaved: true });
    this.connection = this.newConnection();
    if (wasActive && !isUserDisconnected(this.id, this.storage)) this.connect();
  }

  // MARK: Connection

  connect(): void {
    setUserDisconnected(this.id, false, this.storage);
    this.isUserDisconnecting = false;
    const connection = this.connection;
    void this.pendingDisconnect.then(() => {
      if (!this.isUserDisconnecting) connection.connect();
    });
  }

  /**
   * Stop following the machine. The remote daemon and its agents keep running (MACH-004).
   * Layout changes still pending are written first (bounded). Callers confirm discarding unsaved
   * file tabs before an explicit disconnect. With `keepUnsaved`, projects with open edits are
   * retained as unavailable instead of dropped; with `remember`, the machine stays disconnected
   * at the next launch. Disconnecting stops talking to the computer; it does not forget its work:
   * its checkouts stay, greyed ("Disconnected"). Only `forgetting` (Remove Machine) drops them and
   * their snapshot.
   */
  disconnect(
    options: {
      readonly keepUnsaved?: boolean;
      readonly remember?: boolean;
      readonly forgetting?: boolean;
    } = {},
  ): void {
    if (options.remember === true) setUserDisconnected(this.id, true, this.storage);
    this.isUserDisconnecting = true;
    this.stopRefreshing();
    this.stopProjectsStream();
    let savers: RemoteLayoutSaver[];
    if (options.forgetting === true) {
      this.isForgotten = true;
      savers = this.removeAllProjects(options.keepUnsaved ?? false);
      this.snapshots.remove(this.id);
      if (this.s.showsSnapshot) this.set({ showsSnapshot: false });
    } else {
      savers = this.retainAllProjects();
    }
    this.set({ state: { kind: 'disconnected' } });
    const previous = this.pendingDisconnect;
    this.pendingDisconnect = previous.then(() => LiveMachineState.flush(savers));
    // Supervision stops now, but the machine's gate stays open until the flush is done: a
    // closed gate refuses the very writes being flushed (MACH-014).
    this.connection.disconnect({ closeGateAfter: this.pendingDisconnect });
  }

  private static async flush(savers: readonly RemoteLayoutSaver[]): Promise<void> {
    await Promise.all(savers.map((saver) => saver.flush(DISCONNECT_FLUSH_MS).catch(() => false)));
  }

  /** Bring back every hidden project (they reappear with the next project refresh). */
  showHiddenProjects(): void {
    this.hiddenRoots.clear();
    writeList(this.storage, hiddenKey(this.id), []);
    this.set({ hiddenCountRevision: this.s.hiddenCountRevision + 1 });
    if (isDaemonRunning(this.state)) void this.refreshProjects();
  }

  /** Explicit user action: start the daemon on the machine over ssh (MACH-003). */
  startDaemon(): void {
    // A mesh computer's daemon is started on that computer, never from here (C41).
    if (this.isStartingDaemon || this.machine.kind === 'mesh') return;
    this.set({ isStartingDaemon: true, actionError: null });
    void this.connection.startDaemon().then((error) => {
      this.set({
        isStartingDaemon: false,
        ...(error === null
          ? {}
          : { actionError: `Could not start the daemon on ${this.machine.name}: ${error}` }),
      });
    });
  }

  /** Clear the action error (the sidebar's Dismiss Error). */
  dismissError(): void {
    this.actionError = null;
  }

  private apply(next: MachineConnectionState): void {
    // Reports still in flight from a connection the user closed must not reopen it.
    if (this.isUserDisconnecting && next.kind !== 'disconnected') return;
    if (connectionStatesEqual(next, this.state)) return;
    const wasRunning = isDaemonRunning(this.state);
    const connectionLog = nextConnectionLog(this.s.connectionLog, this.state, next, this.now());
    this.set({ state: next, ...(connectionLog === this.s.connectionLog ? {} : { connectionLog }) });
    if (isDaemonRunning(next)) {
      if (!wasRunning) {
        this.startRefreshing();
        // What this computer may do there (C43 greying): read again whenever it comes up.
        if (this.machine.kind === 'mesh') {
          void (this.meshGrants ?? sharedMeshFollower()).refreshGrants([this.id]).catch(() => {});
        }
      }
      return;
    }
    this.stopRefreshing();
    // An incompatible daemon gets no further requests; a stopped one has nothing to stream; a
    // disconnected computer is not asked. Its checkouts stay, greyed with the reason, until it
    // answers again (MESH-TREE.1: never hidden). While only the SSH link is down
    // (connecting/offline) they stay as they are.
    if (next.kind === 'connected' || next.kind === 'disconnected') this.retainAllProjects();
  }

  // MARK: Projects

  private startRefreshing(): void {
    this.stopRefreshing();
    const begin = () => {
      this.refreshStart = null;
      void this.discoverHome().catch(() => undefined);
      void this.readDaemonProtocol();
      void this.refreshProjects();
      this.refreshTimer = setInterval(() => {
        void this.refreshProjects();
      }, this.refreshIntervalMs);
    };
    const delay = this.resumeDelay();
    if (delay <= 0) begin();
    else this.refreshStart = setTimeout(begin, delay);
  }

  private stopRefreshing(): void {
    this.projectListRevision += 1;
    this.daemonRunRevision += 1;
    // A daemon that comes back may be another version: ask it again then.
    if (this.s.daemonProtocol !== null) this.set({ daemonProtocol: null });
    // The daemon's identity is kept: the merge rule (R14) must not flap while a link drops.
    if (this.refreshStart !== null) clearTimeout(this.refreshStart);
    this.refreshStart = null;
    if (this.refreshTimer !== null) clearInterval(this.refreshTimer);
    this.refreshTimer = null;
    // The projects stream stays open across a dropped link: the backend waits for the machine
    // and backs off each reconnect, so a flapping link does not restart it with a fresh backoff.
  }

  /**
   * Follows the daemon's `subscribe_projects` push (C16 ahead/behind within a second) once its
   * protocol is known to support it; below that, or while unknown, the 30 s poll alone keeps
   * the list and identities. Starting is idempotent in the backend.
   */
  private followProjectsStream(protocol: number | null): void {
    if (protocol === null) return;
    if (protocol < PROJECTS_STREAM_PROTOCOL) {
      this.stopProjectsStream();
      return;
    }
    this.followsProjects = true;
    void this.projectsStream.start(this.id).catch(() => undefined);
  }

  /** Closes the projects stream (the machine was disconnected or removed, or its daemon is older). */
  private stopProjectsStream(): void {
    if (!this.followsProjects) return;
    this.followsProjects = false;
    void this.projectsStream.stop(this.id).catch(() => undefined);
  }

  /**
   * A push from this machine's `subscribe_projects` stream (the Mac's per-machine
   * `DaemonProjectsSubscription`): the full list of roots and, from a current daemon, each
   * root's identity, C16 upstream included; an older daemon names roots only, so its
   * identities are read from the inventory. Supersedes a poll still in flight.
   */
  handleProjectsChanged(event: ProjectsChanged): void {
    if (!this.followsProjects || !isDaemonRunning(this.state)) return;
    this.projectListRevision += 1;
    this.actionError = null;
    this.setProjects(event.projects);
    const identities = event.identities ?? null;
    if (identities === null) {
      void this.refreshProjects();
      return;
    }
    this.applyIdentities(identitiesByRoot(identities));
    this.liveReportApplied();
  }

  /** Ask the running daemon its protocol (`health`); kept only while it is still running. */
  private async readDaemonProtocol(): Promise<void> {
    const revision = this.daemonRunRevision;
    const health = await this.client.send({ type: 'health' }).catch(() => null);
    if (!isDaemonRunning(this.state) || revision !== this.daemonRunRevision) return;
    const protocol = health?.type === 'health_report' ? health.protocol_version : null;
    const machineId = health?.type === 'health_report' ? (health.machine_id ?? null) : null;
    this.set({ daemonProtocol: protocol });
    // R14: the registry, shared with the CLI, keeps which mesh member this machine is.
    const memberId = machineId?.toLowerCase() ?? null;
    if (
      memberId !== null &&
      this.machine.kind !== 'mesh' &&
      memberId !== (this.machine.memberId ?? null)
    ) {
      void this.recordMember(this.id, memberId).catch((error: unknown) => {
        console.warn("PurePoint: could not record the machine's mesh member", error);
      });
    }
    this.followProjectsStream(protocol);
  }

  /** Discover the daemon's registered projects (`inventory`, kind projects, all roots). */
  async refreshProjects(): Promise<void> {
    const revision = ++this.projectListRevision;
    const current = () => isDaemonRunning(this.state) && revision === this.projectListRevision;
    try {
      const response = await this.client.send({ type: 'inventory', kind: 'projects' });
      if (!current()) return;
      if (response.type === 'error') {
        this.failAction(
          actionErrorMessage(
            response,
            this.machine.name,
            `Could not list projects on ${this.machine.name}`,
            sharedMeshFollower().roster,
          ),
          response,
        );
      } else if (response.type === 'inventory' && response.project_root === null) {
        this.actionError = null;
        const roots = response.projects.map((entry) => entry.project_root);
        const identities = identitiesByRoot(response.projects);
        if (response.complete) {
          this.setProjects(roots);
          this.applyIdentities(identities);
          this.liveReportApplied();
          return;
        }
        // Registry membership is independent of whether a manifest was readable.
        const health = await this.client.send({ type: 'health' }).catch(() => null);
        if (!current()) return;
        if (
          health?.type === 'health_report' &&
          health.protocol_version >= PROJECTS_STREAM_PROTOCOL
        ) {
          this.setProjects(health.projects);
        } else {
          // A failed membership check cannot remove any projects.
          this.setProjects(roots, false);
        }
        this.applyIdentities(identities);
        this.liveReportApplied();
      }
    } catch (error) {
      if (current()) {
        this.actionError = `Could not list projects on ${this.machine.name}: ${errorMessage(error)}`;
      }
    }
  }

  /** Live now (`setProjects` replaced the launch snapshot): save this report. */
  private liveReportApplied(): void {
    this.saveCheckoutSnapshot();
  }

  /**
   * Gives each project the identity its daemon reported. A root the report leaves out keeps its
   * last-known identity, so an offline or partial report never splits a project.
   */
  applyIdentities(identities: ReadonlyMap<string, ProjectIdentity | null>): void {
    const apply = () => {
      for (const project of this.projects) {
        if (identities.has(project.projectRoot)) {
          project.applyIdentity(identities.get(project.projectRoot) ?? null);
        }
      }
    };
    if (this.owner.trackProjectGroupChanges === undefined) apply();
    else this.owner.trackProjectGroupChanges(apply);
  }

  applyRemovedProject(root: string): void {
    this.projectListRevision += 1;
    this.unhideProject(root);
    const project = this.projects.find((entry) => entry.projectRoot === root);
    if (project === undefined) return;
    if (this.hasUnsavedTabs(project)) {
      this.markUnavailable(project);
    } else {
      this.forget(project);
      this.set({ projects: this.projects.filter((entry) => entry !== project) });
    }
  }

  private setProjects(roots: readonly string[], complete = true): void {
    const current = this.projects;
    let visible = roots.filter((root) => !this.hiddenRoots.has(root));
    const observed = new Set(visible);
    if (!complete) {
      // The registry stream confirms removals independently of manifest availability. Rows
      // seeded from the last snapshot are not carried through: this computer may have
      // unregistered them while the app was closed.
      const existing = this.s.showsSnapshot ? [] : current.map((project) => project.projectRoot);
      visible = [...existing, ...visible.filter((root) => !existing.includes(root))];
    }
    const wanted = new Set(visible);
    const kept: ProjectState[] = [];
    for (const project of current) {
      if (wanted.has(project.projectRoot)) continue;
      if (this.hasUnsavedTabs(project)) {
        // Gone from the daemon, but its unsaved edits are still open here.
        this.markUnavailable(project);
        kept.push(project);
      } else {
        this.forget(project);
      }
    }
    const next: ProjectState[] = [];
    const seen = new Set<string>();
    // One row per root: a repeated root would otherwise build two sidebar nodes with one identity.
    for (const root of visible) {
      if (seen.has(root)) continue;
      seen.add(root);
      next.push(current.find((project) => project.projectRoot === root) ?? this.makeProject(root));
    }
    next.push(...kept);
    const added = next.filter((candidate) => !current.includes(candidate));
    const restored = next.filter(
      (project) => project.isUnavailable && observed.has(project.projectRoot),
    );
    const changed =
      next.length !== current.length || next.some((project, index) => project !== current[index]);
    // Live now, from any report: the launch snapshot is replaced.
    this.set({
      ...(changed ? { projects: next } : {}),
      hasLoadedProjects: true,
      showsSnapshot: false,
    });
    for (const project of added) project.startWatching();
    for (const project of restored) {
      project.isUnavailable = false;
      project.startWatching();
    }
  }

  async discoverHome(): Promise<ProjectState> {
    if (!isDaemonRunning(this.state))
      throw new Error(`Connect ${this.machine.name} to use Home sessions.`);
    const generation = this.connectionGeneration;
    const info = await readMachineHome(this.client);
    if (generation !== this.connectionGeneration || !isDaemonRunning(this.state)) {
      throw new Error('The machine connection changed. Open the launcher again.');
    }
    if (this.homeWorkspace?.projectRoot === info.scope) {
      this.homeWorkspace.homeInfo = info;
      if (this.homeWorkspace.isUnavailable) {
        this.homeWorkspace.isUnavailable = false;
        this.homeWorkspace.startWatching();
      }
      return this.homeWorkspace;
    }
    if (this.homeWorkspace !== null) this.forget(this.homeWorkspace);
    const home = this.makeProject(info.scope, info);
    this.homeWorkspace = home;
    home.startWatching();
    this.owner.machineChanged();
    return home;
  }

  async addGitProject(root: string, scope: string): Promise<void> {
    await addGitProject(this.client, scope, root);
    this.unhideProject(root);
    await this.refreshProjects();
  }

  private makeProject(root: string, homeInfo?: MachineHome): ProjectState {
    const project = new ProjectState({
      projectRoot: root,
      machineId: this.id,
      ...(homeInfo === undefined ? {} : { homeInfo }),
      client: this.client,
      service: new DaemonWorkspaceService(this.client),
      registry: this.owner.registry,
      ...(this.projectEnvironment === undefined ? {} : { environment: this.projectEnvironment }),
    });
    project.owner = this.owner;
    project.reportsLiveInventory = () => !project.isUnavailable && this.reportsLiveInventory();
    this.owner.followProject(project);
    return project;
  }

  /**
   * Whether a worktree missing from this machine's status is known to be gone: it is online, its
   * projects are loaded, and it is reached directly (trusted SSH, or the mesh's direct route).
   * Through the hub, or by a route not known yet, nothing is.
   */
  private reportsLiveInventory(): boolean {
    const s = this.store.getState();
    if (!isDaemonRunning(s.state) || !s.hasLoadedProjects || s.showsSnapshot) return false;
    if (relaysOverSsh(s.machine)) return true;
    const entry = this.meshEntry(this.id);
    return entry?.state === 'ok' && entry.route === 'direct';
  }

  /**
   * Hide a project on this PC only. Nothing on the machine is deleted or stopped, and other
   * devices still show it; `removeProject` removes it from the machine instead.
   */
  hideProject(root: string): void {
    this.hiddenRoots.add(root);
    writeList(this.storage, hiddenKey(this.id), [...this.hiddenRoots]);
    const project = this.projects.find((candidate) => candidate.projectRoot === root);
    if (project !== undefined) this.forget(project);
    this.set({
      hiddenCountRevision: this.s.hiddenCountRevision + 1,
      projects: this.projects.filter((candidate) => candidate !== project),
    });
  }

  /** Show a hidden project again; it reappears with the next project refresh. */
  unhideProject(root: string): void {
    if (!this.hiddenRoots.delete(root)) return;
    writeList(this.storage, hiddenKey(this.id), [...this.hiddenRoots]);
    this.set({ hiddenCountRevision: this.s.hiddenCountRevision + 1 });
  }

  /** Open a folder on this machine as a project (`MachineState+OpenProject`). */
  openProject(root: string): Promise<void> {
    return openMachineProject(this, root, this.client);
  }

  /** Remove a project from the machine for every device (`remove_project`). */
  removeProject(root: string, suspendAgents: boolean): Promise<void> {
    return removeMachineProject(this, root, suspendAgents, this.client);
  }

  /** The owner, for the open-project helpers. */
  get appState(): MachineStateOwner {
    return this.owner;
  }

  /**
   * Keep every project, unwatched and shown as unavailable, saving what it last reported first.
   * Returns the savers whose queued layout writes should be flushed.
   */
  retainAllProjects(): RemoteLayoutSaver[] {
    this.saveCheckoutSnapshot();
    if (this.homeWorkspace !== null) this.markUnavailable(this.homeWorkspace);
    for (const project of this.projects) this.markUnavailable(project);
    this.owner.machineChanged();
    return this.projects.flatMap((project) =>
      project.remoteLayoutSaver === null ? [] : [project.remoteLayoutSaver],
    );
  }

  /**
   * Drop every project, returning the savers whose queued layout writes should be flushed. With
   * `keepingUnsaved`, a project holding unsaved file tabs stays (unwatched, shown as unavailable).
   */
  removeAllProjects(keepingUnsaved: boolean): RemoteLayoutSaver[] {
    const savers: RemoteLayoutSaver[] = [];
    if (this.homeWorkspace !== null) {
      if (keepingUnsaved) {
        this.markUnavailable(this.homeWorkspace);
      } else {
        const saver = this.forget(this.homeWorkspace);
        if (saver !== null) savers.push(saver);
        this.homeWorkspace = null;
      }
    }
    const kept: ProjectState[] = [];
    for (const project of this.projects) {
      if (keepingUnsaved && this.hasUnsavedTabs(project)) {
        this.markUnavailable(project);
        kept.push(project);
      } else {
        const saver = this.forget(project);
        if (saver !== null) savers.push(saver);
      }
    }
    if (kept.length !== this.projects.length) this.set({ projects: kept });
    return savers;
  }

  /** Names of files with unsaved edits in this machine's projects. */
  get unsavedFileNames(): string[] {
    const names: string[] = [];
    for (const project of this.projects) {
      for (const name of this.unsavedFileNamesIn(project)) {
        if (!names.includes(name)) names.push(name);
      }
    }
    return names;
  }

  unsavedFileNamesIn(project: ProjectState): string[] {
    return this.owner.registry?.unsavedFileNames(project.projectId) ?? [];
  }

  private hasUnsavedTabs(project: ProjectState): boolean {
    return this.unsavedFileNamesIn(project).length > 0;
  }

  private markUnavailable(project: ProjectState): void {
    if (project.isUnavailable) return;
    project.stopWatching();
    project.isUnavailable = true;
  }

  private forget(project: ProjectState): RemoteLayoutSaver | null {
    project.stopWatching();
    this.owner.registry?.forgetProject(project.projectId);
    this.owner.unfollowProject(project);
    return project.remoteLayoutSaver;
  }
}

// MARK: - The machine directory (Swift `MachineRegistryStore` + `MachineState.init`)

export interface TauriMachineDirectoryOptions {
  readonly storage?: AppStorage | null;
  readonly projectEnvironment?: Partial<ProjectEnvironment>;
  /** Where the mesh computers come from (default: the app's follower). */
  readonly mesh?: DirectoryMesh;
  /** machines.json (default: through the backend). */
  readonly loadRegistry?: () => Promise<Machine[]>;
  /** The checkout snapshots (default: the app's store). */
  readonly snapshots?: MachineCheckoutSnapshotStore;
}

/** What the machine directory reads of the mesh follower. */
export type DirectoryMesh = Pick<MeshFollower, 'machines' | 'onRosterChange' | 'start' | 'loaded'>;

/**
 * AppState's machines: `machines.json` through the backend, then the mesh computers from the
 * roster (C41), and live machine states. A mesh computer is never written to machines.json.
 */
export class TauriMachineDirectory implements MachineDirectory {
  readonly displayPath = MACHINE_REGISTRY_DISPLAY_PATH;
  private readonly storage: AppStorage | null;
  private readonly projectEnvironment: Partial<ProjectEnvironment> | undefined;
  private readonly mesh: DirectoryMesh;
  private readonly loadRegistry: () => Promise<Machine[]>;
  private readonly snapshots: MachineCheckoutSnapshotStore | undefined;

  constructor(options: TauriMachineDirectoryOptions = {}) {
    this.storage = options.storage === undefined ? defaultStorage() : options.storage;
    this.projectEnvironment = options.projectEnvironment;
    this.mesh = options.mesh ?? sharedMeshFollower();
    this.loadRegistry = options.loadRegistry ?? loadMachineRegistry;
    this.snapshots = options.snapshots;
  }

  async load(): Promise<Machine[]> {
    const [registered, mesh] = await Promise.all([this.loadRegistry(), this.mesh.machines()]);
    return mergeMachineLists(registered, mesh);
  }

  add(name: string, sshHost: string, id?: string): Promise<Machine> {
    return addMachineToRegistry(name, sshHost, id);
  }

  async remove(id: string): Promise<void> {
    // A mesh computer leaves with the roster (C41 ruling 6: never in machines.json).
    if (isMemberId(id)) return;
    await removeMachineFromRegistry(id);
  }

  setTrusted(id: string, trusted: boolean): Promise<Machine> {
    return setMachineTrusted(id, trusted);
  }

  isUserDisconnected(id: string): boolean {
    return isUserDisconnected(id, this.storage);
  }

  makeState(machine: Machine, appState: MachineStateOwner): MachineState {
    return new LiveMachineState({
      machine,
      owner: appState,
      storage: this.storage,
      ...(this.projectEnvironment === undefined
        ? {}
        : { projectEnvironment: this.projectEnvironment }),
    });
  }

  retainSnapshots(ids: ReadonlySet<string>): void {
    // Before the roster is read (a launch, a daemon that doesn't answer yet) the mesh computers are
    // unknown, not gone: their snapshots stay.
    (this.snapshots ?? sharedMachineCheckoutSnapshots()).retain(ids, {
      keepMeshComputers: !this.mesh.loaded,
    });
  }

  watch(onChange: () => void): () => void {
    // The roster changing (a policy apply, leaving the mesh) reloads the machines too.
    this.mesh.start();
    const stopMesh = this.mesh.onRosterChange(onChange);
    let stopped = false;
    let stop: (() => void) | null = null;
    void watchMachineRegistry(onChange).then(
      (unwatch) => {
        if (stopped) unwatch();
        else stop = unwatch;
      },
      (error: unknown) => {
        console.warn('PurePoint: could not watch the machine registry', error);
      },
    );
    return () => {
      stopped = true;
      stop?.();
      stopMesh();
    };
  }
}
