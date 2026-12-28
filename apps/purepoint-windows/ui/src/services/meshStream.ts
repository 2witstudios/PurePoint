// This computer's mesh, followed (C41, C44): the roster from the local daemon's `mesh_status`,
// and each computer's state from its `SubscribeMesh` stream (`src-tauri/src/subscriptions/mesh.rs`,
// the `mesh-changed` event). The machines list takes its mesh computers from the roster; Settings ›
// Machines & devices builds its rows from both (`model/meshDeviceCatalog.ts`).
//
// The roster is read when following starts, on every snapshot, and on an event for a member the
// roster doesn't list. The daemon sends a snapshot when the stream opens, after a lag, after a
// policy apply, and when a member leaves the roster or this computer leaves the mesh: a removal
// arrives as a fresh snapshot, never as an event (#545, mesh/monitor.rs). A failed read keeps the
// last roster, so a busy daemon never drops a mesh computer from the sidebar.
//
// While the stream is down (`subscription-state` retrying, daemon_lost or failed) the entries are
// cleared and `live` is false: the page then waits for this computer's daemon rather than showing
// states it can no longer vouch for.
//
// What this computer may do on each mesh computer (`mesh_effective_grants`, C43 "Before acting")
// is read for every listed computer on the first roster read, whenever the computers or the policy
// version change, and when a mesh computer's daemon comes up. An error (an older daemon's
// PARSE_ERROR included) leaves that computer's grants unknown, and nothing is greyed for it.
//
// The page's admin actions (grant, revoke a grant, remove a member; Grant… on a refusal) go to the
// local daemon through `adminRequests`, which reads the roster again afterwards.
//
// Device joins (C46, ruling 31): `invite` asks for a new QR. The joins waiting for an admin come
// only from the stream: the snapshot's `pending`, then a `pending` frame with the full list on every
// change (Approve and Refuse included). Nothing reads them by request.
//
// The hub-side project settings (MESH-PROJ.6) come from the stream too: the snapshot's
// `project_settings`, then a `project_settings` frame with the whole document on each change. They
// stay shown while the stream is down. `updateProjectSettings` shows a change at once and sends it
// to the local daemon, which forwards it to the hub; a refusal puts back the daemon's document.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { MemberKind, MeshJoining, PendingMember, Request, Response } from '../protocol';
import {
  EMPTY_PROJECT_SETTINGS,
  type ProjectSettings,
  type ProjectSettingsChange,
  applyProjectSettingsChange,
  projectSettingsFromFrame,
} from '../model/projectSettings';
import type { Machine } from '../model/machine';
import {
  applyMeshStream,
  type MeshMemberEntry,
  type MeshStreamMessage,
} from '../model/meshDeviceCatalog';
import {
  type MeshRoster,
  meshMachinesFrom,
  meshRosterFrom,
  type DaemonRefusal,
  meshStreamChangesRoster,
} from '../model/meshMachines';
import { type MeshEffectiveGrants, meshEffectiveGrantsFrom } from '../model/meshGrants';
import { type MachinesInTheWay, machinesInTheWay } from '../model/meshAdmins';
import {
  type ApproveAdmin,
  type DeviceSession,
  type MeshDeviceInvite,
  approveRequest,
  inviteFrom,
  joiningFromFrame,
  pendingFromFrame,
  refuseRequest,
  sessionsFromFrame,
} from '../model/meshDeviceJoin';
import { MESH_GRANT_NOT_FOUND, type MeshPreset } from '../model/meshGrants';
import { PAGE_WORDS, setAccessRequests } from '../model/machinesPage';
import { MachineUpdates } from './machineUpdates';
import { type DaemonErrorKind, daemonRequest, isDaemonError } from './daemon';
import { SUBSCRIPTION_EVENTS, type SubscriptionStateEvent } from './subscriptions';

/** What the page's admin actions send. */
export type MeshAdminRequest = Request;

/** Raised by the backend with each `SubscribeMesh` frame. */
export const MESH_EVENT = 'mesh-changed';

/** What the follower asks of the backend. */
export interface MeshBackend {
  /** The local daemon's `mesh_status`. */
  status(): Promise<Response>;
  /** The local daemon's `mesh_effective_grants` for `member`; absent, nothing is greyed. */
  effectiveGrants?(member: string): Promise<Response>;
  /** Send an admin request (`mesh_grant`, `mesh_ungrant`, `mesh_revoke`) to the local daemon. */
  request?(request: MeshAdminRequest): Promise<Response>;
  /** Follow the local daemon's mesh stream (idempotent). */
  start(): Promise<unknown>;
  stop(): Promise<unknown>;
  /** Call `handler` with every frame; returns unlisten. */
  onMessage(handler: (message: MeshStreamMessage) => void): () => void;
  /** Call `handler` with each state change of the mesh stream; returns unlisten. */
  onStreamState?(handler: (state: SubscriptionStateEvent['state']) => void): () => void;
}

/** Listen for a backend event; returns unlisten (safe to call before listening started). */
function listenFor(event: string, handler: (payload: unknown) => void): () => void {
  let stopped = false;
  let stop: (() => void) | null = null;
  void listen(event, (received) => {
    handler(received.payload);
  }).then(
    (unlisten) => {
      if (stopped) unlisten();
      else stop = unlisten;
    },
    () => {},
  );
  return () => {
    stopped = true;
    stop?.();
  };
}

export const tauriMeshBackend: MeshBackend = {
  status: () => daemonRequest({ type: 'mesh_status' }),
  effectiveGrants: (member) => daemonRequest({ type: 'mesh_effective_grants', member }),
  // The daemon reads the JSON; `mesh_ungrant` reaches it as sent.
  request: (request) => daemonRequest(request),
  start: () => invoke<boolean>('subscriptions_start_mesh'),
  stop: () => invoke<boolean>('subscriptions_stop_mesh'),
  onMessage: (handler) =>
    listenFor(MESH_EVENT, (payload) => {
      handler(payload as MeshStreamMessage);
    }),
  onStreamState: (handler) =>
    listenFor(SUBSCRIPTION_EVENTS.state, (payload) => {
      const event = payload as SubscriptionStateEvent;
      if (event.kind === 'mesh') handler(event.state);
    }),
};

/**
 * The backend of an app that follows no daemon (tests): no stream, no mesh, and every change it
 * sends is taken.
 */
export const detachedMeshBackend: MeshBackend = {
  status: () => Promise.resolve({ type: 'error', code: 'NOT_IN_MESH', message: 'not in a mesh' }),
  request: () => Promise.resolve({ type: 'ok' }),
  start: () => Promise.resolve(false),
  stop: () => Promise.resolve(false),
  onMessage: () => () => {},
};

export interface MeshFollowState {
  /** Null outside a mesh (or before the first read). */
  readonly roster: MeshRoster | null;
  /** Whether the roster was read at least once. */
  readonly loaded: boolean;
  /** Each computer's last entry, by member ID. */
  readonly entries: ReadonlyMap<string, MeshMemberEntry>;
  /** Whether the mesh stream is up; false while it retries or after it ended. */
  readonly live: boolean;
  /**
   * What this computer may do on each mesh computer, by member ID; null (or absent) when not known,
   * and then nothing is greyed.
   */
  readonly grants: ReadonlyMap<string, MeshEffectiveGrants | null>;
  /** The device joins waiting for an admin (C46), from the stream; null when not known (none listed). */
  readonly pending: readonly PendingMember[] | null;
  /** This machine's own join (V8), from the stream; null when there is none. */
  readonly joining: MeshJoining | null;
  /**
   * The recovery key of a mesh just made here, until the person says they saved it. The daemon
   * sends it once and never keeps it, so it lives here, not in a sheet that can close.
   */
  readonly recoveryKey: string | null;
  /** This computer's device sessions (C45, ruling 33), from the stream; null when not known. */
  readonly sessions: readonly DeviceSession[] | null;
  /** The hub-side project settings (MESH-PROJ.6) as shown: the daemon's, with a change in flight. */
  readonly projectSettings: ProjectSettings;
}

function machineIds(roster: MeshRoster | null): string {
  return meshMachinesFrom(roster)
    .map((machine) => `${machine.id}\t${machine.name}`)
    .join('\n');
}

/** Why a device's access could not be changed. */
export interface AccessRefusal extends DaemonRefusal {
  /** False when the roster could not be read after asking, so what it shows may be old. */
  readonly certain: boolean;
}

const DAEMON_SILENT: DaemonRefusal = {
  code: '',
  message: PAGE_WORDS.daemonSilent,
};

/** Failures after the request was sent: the daemon may have done it, or still be at it. */
const NO_ANSWER: ReadonlySet<DaemonErrorKind> = new Set(['timeout', 'eof', 'malformed', 'io']);

/** A refusal here, or a request that got no answer. */
interface SendRefusal extends DaemonRefusal {
  readonly unanswered?: 'silent' | 'unread';
}

/** What to say of a change that failed: without an answer it may have gone through. */
function changeRefusal({ unanswered, ...refusal }: SendRefusal): DaemonRefusal {
  if (unanswered === undefined) return refusal;
  const said = unanswered === 'unread' ? PAGE_WORDS.answerUnread : PAGE_WORDS.daemonSilent;
  return { ...refusal, message: `${said} ${PAGE_WORDS.maybeDone}` };
}

export class MeshFollower {
  readonly store: StoreApi<MeshFollowState>;
  /** The other machines' updates, asked for from here or shown on their pages. */
  readonly updates = new MachineUpdates(async (request) => {
    const reply = await this.send(request);
    if (reply.refusal === null) return reply;
    const lost = reply.refusal.unanswered !== undefined;
    return { ...reply, refusal: changeRefusal(reply.refusal), lost };
  });
  private readonly backend: MeshBackend;
  private readonly rosterListeners = new Set<() => void>();
  private readonly policyListeners = new Set<() => void>();
  private stopListening: (() => void) | null = null;
  private reading: Promise<boolean> | null = null;

  constructor(backend: MeshBackend = tauriMeshBackend) {
    this.backend = backend;
    this.store = createStore<MeshFollowState>()(() => ({
      roster: null,
      loaded: false,
      entries: new Map(),
      live: false,
      grants: new Map(),
      pending: null,
      joining: null,
      recoveryKey: null,
      sessions: null,
      projectSettings: EMPTY_PROJECT_SETTINGS,
    }));
  }

  /** The project settings as the local daemon last sent them. */
  private daemonProjectSettings: ProjectSettings = EMPTY_PROJECT_SETTINGS;

  /**
   * Ask the local daemon for `change` to the hub-side project settings (it forwards it to the
   * hub), showing it at once. A refusal puts back the document the daemon last sent; returns it.
   */
  async updateProjectSettings(change: ProjectSettingsChange): Promise<DaemonRefusal | null> {
    this.store.setState({
      projectSettings: applyProjectSettingsChange(this.store.getState().projectSettings, change),
    });
    const { refusal } = await this.send({ type: 'project_settings_update', change });
    if (refusal !== null) this.store.setState({ projectSettings: this.daemonProjectSettings });
    return refusal;
  }

  /** A new invite (C46, V8): a phone's QR payload or a machine's code, or why not. */
  async invite(kind: MemberKind): Promise<MeshDeviceInvite | DaemonRefusal> {
    const reply = await this.send({ type: 'mesh_invite', for: kind });
    if (reply.refusal !== null) return reply.refusal;
    return inviteFrom(reply.response) ?? { code: '', message: 'The daemon sent no invite.' };
  }

  /**
   * Make a mesh with this computer as its first admin, or say why not. Its recovery key, which the
   * daemon sends this once, stays in `recoveryKey` until `recoveryKeySaved`, whatever closed since.
   */
  async create(): Promise<DaemonRefusal | null> {
    const { response, refusal } = await this.send({ type: 'mesh_create' });
    if (refusal !== null) return refusal;
    const recoveryKey = response.type === 'mesh_result' ? response.recovery_key : undefined;
    if (recoveryKey !== undefined) this.store.setState({ recoveryKey });
    await this.rereadRoster();
    return recoveryKey === undefined
      ? { code: '', message: 'The daemon sent no recovery key.' }
      : null;
  }

  /** The person saved the new mesh's recovery key: forget it. */
  recoveryKeySaved(): void {
    this.store.setState({ recoveryKey: null });
  }

  /**
   * Leave `member` with exactly `ops` on `targets`: the new grants first, so it is never cut off in
   * between, then the ones it no longer needs. Each signature can rewrite the grants it carries
   * over (v0.17's presets become today's), so what to remove is read again before each removal.
   * Null when the roster says so, else why not.
   */
  async setAccess(
    member: string,
    ops: readonly string[],
    targets: readonly string[],
  ): Promise<AccessRefusal | null> {
    const plan = () => {
      const requests = setAccessRequests(this.roster?.grants ?? [], member, ops, targets);
      return {
        missing: requests.filter((request) => request.type === 'mesh_grant'),
        stale: requests.filter((request) => request.type === 'mesh_ungrant'),
      };
    };
    let { missing, stale } = plan();
    // Every grant it has: two equal ones are one request, so `stale` alone can't show one went.
    const held = () =>
      JSON.stringify((this.roster?.grants ?? []).filter((grant) => grant.from === member));
    if (missing.length > 0) {
      const { refusal, read } = await this.sendAll(missing);
      if (refusal !== null) return { ...refusal, certain: read };
      if (!read) return { ...DAEMON_SILENT, certain: false };
      ({ missing, stale } = plan());
    }
    while (missing.length === 0) {
      const [next] = stale;
      if (next === undefined) return null;
      const before = held();
      const reply = await this.sendAll([next]);
      // Gone, or rewritten since the roster was read: reading it again says which.
      const refusal = reply.refusal?.code === MESH_GRANT_NOT_FOUND ? null : reply.refusal;
      if (!reply.read) return { ...(refusal ?? DAEMON_SILENT), certain: false };
      ({ missing, stale } = plan());
      if (stale.length === 0) continue;
      if (refusal !== null) return { ...refusal, certain: true };
      if (held() === before) {
        return { code: '', message: PAGE_WORDS.accessNotRemoved, certain: true };
      }
    }
    // Another admin's change took the new access away meanwhile: the old one stays.
    return { code: '', message: PAGE_WORDS.accessChanged, certain: true };
  }

  /** Join a mesh with a code (V8); the daemon then waits for an admin (`joining`). */
  async join(code: string): Promise<DaemonRefusal | null> {
    const { response, refusal } = await this.send({ type: 'mesh_join', code });
    if (refusal !== null) return refusal;
    if (response.type === 'mesh_join_result') this.store.setState({ joining: response.joining });
    await this.rereadRoster();
    return null;
  }

  /**
   * Approve… : sign the member in, a device with `preset` on `to`, a machine as an admin too if
   * asked; the stream then drops it from the list. A machine can join and still not become an
   * admin (`adminRefusal`).
   */
  async approve(
    member: string,
    preset: MeshPreset,
    to: string,
    admin: ApproveAdmin = {},
  ): Promise<{ refusal: DaemonRefusal | null; adminRefusal: DaemonRefusal | null }> {
    const { response, refusal } = await this.send(approveRequest(member, preset, to, admin));
    await this.rereadRoster();
    const adminRefusal =
      response?.type === 'mesh_policy_result' ? (response.admin_error ?? null) : null;
    return { refusal: refusal && changeRefusal(refusal), adminRefusal };
  }

  /**
   * The machines that stand in the way of a new admin (up to 10 seconds): `newAdmin`, or null for
   * one that is still joining. A check that fails names none: making the admin checks again, and
   * says why it can't.
   */
  async adminCheck(newAdmin: string | null): Promise<MachinesInTheWay> {
    const { response } = await this.send({ type: 'mesh_admin_check' });
    return machinesInTheWay(response, this.roster, newAdmin);
  }

  /** Refuse… : the member is told; the stream then drops it from the list. */
  async refuse(member: string): Promise<DaemonRefusal | null> {
    return (await this.send(refuseRequest(member))).refusal;
  }

  /** One request to the local daemon: its reply, or a refusal (a failed send has no code). */
  private async send(
    request: MeshAdminRequest,
  ): Promise<{ response: Response; refusal: null } | { response: null; refusal: SendRefusal }> {
    const refused = (refusal: SendRefusal) => ({ response: null, refusal });
    const send = this.backend.request?.bind(this.backend);
    if (send === undefined) {
      return refused({ code: '', message: 'This machine cannot change the mesh.' });
    }
    try {
      const response = await send(request);
      if (response.type !== 'error') return { response, refusal: null };
      return refused({
        code: response.code,
        message: response.message,
        ...(response.detail == null ? {} : { detail: response.detail }),
      });
    } catch (error) {
      if (!isDaemonError(error)) {
        return refused({
          code: '',
          message: error instanceof Error ? error.message : String(error),
        });
      }
      const { kind, message } = error;
      if (!NO_ANSWER.has(kind)) return refused({ code: '', message });
      return refused({
        code: '',
        message,
        unanswered: kind === 'malformed' ? 'unread' : 'silent',
      });
    }
  }

  /** The latest `mesh_effective_grants` read started for each member (macOS: `meshGrantsRevision`). */
  private readonly grantReads = new Map<string, number>();

  /** What this computer may do on mesh computer `member`; null when not known (nothing greyed). */
  grantsFor(member: string): MeshEffectiveGrants | null {
    return this.store.getState().grants.get(member) ?? null;
  }

  /**
   * Read what this computer may do on `members` (default: every listed computer). An error leaves
   * that computer's grants unknown.
   */
  async refreshGrants(members?: readonly string[]): Promise<void> {
    const ask = this.backend.effectiveGrants?.bind(this.backend);
    if (ask === undefined) return;
    const ids = members ?? meshMachinesFrom(this.roster).map((machine) => machine.id);
    await Promise.all(
      ids.map(async (member) => {
        // A later read (a newer policy) wins: a reply to an older one that lands after it is dropped.
        const read = (this.grantReads.get(member) ?? 0) + 1;
        this.grantReads.set(member, read);
        const grants = await ask(member).then(meshEffectiveGrantsFrom, () => null);
        if (this.grantReads.get(member) !== read) return;
        const next = new Map(this.store.getState().grants);
        next.set(member, grants);
        this.store.setState({ grants: next });
      }),
    );
  }

  /**
   * Send admin `requests` to the local daemon in order, stopping at the first refusal, then read
   * the roster again. Returns that refusal (a failed send reads as one with no code), or null.
   */
  async adminRequests(requests: readonly MeshAdminRequest[]): Promise<DaemonRefusal | null> {
    const { refusal } = await this.sendAll(requests);
    return refusal && changeRefusal(refusal);
  }

  /** The person says that `members`, by ID, may answer for them on this PC (HAND-5.12). */
  confirmMembers(members: readonly string[]): Promise<DaemonRefusal | null> {
    return this.adminRequests([{ type: 'mesh_confirm', members: [...members] }]);
  }

  /** The person says that `member` isn't theirs, or not any more: it stays in the mesh (HAND-5.15). */
  notMine(member: string): Promise<DaemonRefusal | null> {
    return this.adminRequests([{ type: 'mesh_not_mine', member }]);
  }

  /** The person was asked which are theirs, and isn't asked again on this PC. */
  askedWhose(): Promise<DaemonRefusal | null> {
    return this.adminRequests([{ type: 'mesh_asked_whose' }]);
  }

  /** `adminRequests`, and whether the roster could be read afterwards. */
  private async sendAll(
    requests: readonly MeshAdminRequest[],
  ): Promise<{ refusal: SendRefusal | null; read: boolean }> {
    let refusal: SendRefusal | null = null;
    for (const request of requests) {
      ({ refusal } = await this.send(request));
      if (refusal !== null) break;
    }
    return { refusal, read: await this.rereadRoster() };
  }

  /** Read the roster after a change: a read already under way may predate it, so wait for it first. */
  private async rereadRoster(): Promise<boolean> {
    await this.reading;
    return await this.refreshRoster();
  }

  get roster(): MeshRoster | null {
    return this.store.getState().roster;
  }

  /** Whether the roster was read at least once (until then, no mesh computer is known gone). */
  get loaded(): boolean {
    return this.store.getState().loaded;
  }

  /**
   * Read the roster and follow `SubscribeMesh` for the app's lifetime; idempotent. One daemon
   * stream, no polling (C44, R18): the daemon sends a fresh snapshot when a member leaves the
   * roster or this computer leaves the mesh, and each snapshot reads the roster again.
   */
  start(): void {
    if (this.stopListening !== null) return;
    const stopMessages = this.backend.onMessage((message) => {
      this.handle(message);
    });
    const stopStates = this.backend.onStreamState?.((state) => {
      this.handleStreamState(state);
    });
    this.stopListening = () => {
      stopMessages();
      stopStates?.();
    };
    void this.backend.start().catch((error: unknown) => {
      console.warn('PurePoint: could not follow the mesh', error);
    });
    void this.refreshRoster();
  }

  stop(): void {
    this.stopListening?.();
    this.stopListening = null;
    this.store.setState({
      entries: new Map(),
      live: false,
      pending: null,
      joining: null,
      sessions: null,
    });
    void this.backend.stop().catch(() => false);
  }

  /** The mesh computers to list as machines; reads the roster first if it never was. */
  async machines(): Promise<Machine[]> {
    if (!this.store.getState().loaded) await this.refreshRoster();
    return meshMachinesFrom(this.roster);
  }

  /** Called when the mesh computers listed may have changed; returns unsubscribe. */
  onRosterChange(listener: () => void): () => void {
    this.rosterListeners.add(listener);
    return () => {
      this.rosterListeners.delete(listener);
    };
  }

  /**
   * Called when a policy applied: the roster's policy version moved. A mesh probe parked by its
   * table row (`policy_apply`, `none`) runs again. Returns unsubscribe.
   */
  onPolicyChange(listener: () => void): () => void {
    this.policyListeners.add(listener);
    return () => {
      this.policyListeners.delete(listener);
    };
  }

  /**
   * Read the roster again (one read at a time; a call during a read waits for it). False when the
   * daemon didn't give it: the last one stays.
   */
  refreshRoster(): Promise<boolean> {
    this.reading ??= this.readRoster().finally(() => {
      this.reading = null;
    });
    return this.reading;
  }

  private async readRoster(): Promise<boolean> {
    let response: Response;
    try {
      response = await this.backend.status();
    } catch (error) {
      // Keep the last roster: a busy or restarting daemon must not drop a computer.
      console.warn('PurePoint: could not read the mesh roster', error);
      return false;
    }
    const before = this.store.getState();
    // BUSY and other transient refusals keep the last roster too; an answer naming no mesh, or
    // NOT_IN_MESH (this computer left: every mesh row goes, C43), clears it.
    if (response.type === 'error' && response.code !== 'NOT_IN_MESH' && before.loaded) return false;
    const roster = meshRosterFrom(response);
    this.store.setState({ roster, loaded: true });
    const computersChanged = !before.loaded || machineIds(before.roster) !== machineIds(roster);
    const policyApplied = before.loaded && before.roster?.policyVersion !== roster?.policyVersion;
    if (computersChanged) {
      for (const listener of this.rosterListeners) listener();
    }
    if (policyApplied) {
      for (const listener of this.policyListeners) listener();
    }
    // A new policy (or new computers) can change what this computer may do on each.
    if (computersChanged || policyApplied) {
      const listed = new Set(meshMachinesFrom(roster).map((machine) => machine.id));
      const kept = new Map([...this.store.getState().grants].filter(([id]) => listed.has(id)));
      this.store.setState({ grants: kept });
      void this.refreshGrants();
    }
    return true;
  }

  /**
   * The mesh stream's state (exposed for tests): down clears the entries and the waiting joins.
   * This machine's own join stays: it is still waiting, and the next snapshot replaces it.
   */
  handleStreamState(state: SubscriptionStateEvent['state']): void {
    if (state === 'subscribed') {
      this.store.setState({ live: true });
      return;
    }
    this.store.setState({
      entries: new Map(),
      live: false,
      pending: null,
      sessions: null,
    });
  }

  /** One stream frame (exposed for tests). */
  handle(message: MeshStreamMessage): void {
    // A frame is a stream that is up. Its joins, if it carries them, replace the list (ruling 31);
    // a snapshot always does.
    const pending = pendingFromFrame(message);
    if (pending !== undefined) this.store.setState({ pending });
    const joining = joiningFromFrame(message);
    if (joining !== undefined) {
      const ended = joining === null && this.store.getState().joining !== null;
      this.store.setState({ joining });
      // Approved: this machine is in the mesh now, so there is a roster to read.
      if (ended && message.type !== 'snapshot') void this.rereadRoster();
    }
    // So do this computer's device sessions (ruling 33).
    const sessions = sessionsFromFrame(message);
    if (sessions !== undefined) this.store.setState({ sessions });
    // So does the hub-side project settings document (MESH-PROJ.6).
    const settings = projectSettingsFromFrame(message);
    if (settings !== undefined) {
      this.daemonProjectSettings = settings;
      this.store.setState({ projectSettings: settings });
    }
    // The admins changed: `mesh_status` lists them, with what this computer may do.
    if (message.type === 'admins') void this.rereadRoster();
    // Only a snapshot or an event names computers: any other frame (pending joins, device
    // sessions, project settings, or a type this client doesn't know) changes no entry or roster.
    if (message.type !== 'snapshot' && message.type !== 'event') {
      this.store.setState({ live: true });
      return;
    }
    const state = this.store.getState();
    this.store.setState({ entries: applyMeshStream(state.entries, message), live: true });
    const listed = new Set((state.roster?.members ?? []).map((member) => member.id));
    if (meshStreamChangesRoster(message, listed)) void this.refreshRoster();
  }
}

let shared: MeshFollower | null = null;

/** The app's one follower. */
export function sharedMeshFollower(): MeshFollower {
  shared ??= new MeshFollower();
  return shared;
}
