// This computer's mesh, followed (C41, C44): the roster from the local daemon's `mesh_status`,
// and each computer's state from its `SubscribeMesh` stream (`src-tauri/src/subscriptions/mesh.rs`,
// the `mesh-changed` event). The machines list takes its mesh computers from the roster; Settings ›
// Devices builds its rows from both (`model/meshDeviceCatalog.ts`).
//
// The roster is read when following starts, on every snapshot, and on an event for a member the
// roster doesn't list. The daemon sends a snapshot when the stream opens, after a lag, after a
// policy apply, and when a member leaves the roster or this computer leaves the mesh: a removal
// arrives as a fresh snapshot, never as an event (#545, mesh/monitor.rs). A failed read keeps the
// last roster, so a busy daemon never drops a mesh computer from the sidebar.
//
// While the stream is down (`subscription-state` retrying, daemon_lost or failed) the entries are
// cleared and `live` is false: Devices then waits for this computer's daemon rather than showing
// states it can no longer vouch for.
//
// What this computer may do on each mesh computer (`mesh_effective_grants`, C43 "Before acting")
// is read for every listed computer on the first roster read, whenever the computers or the policy
// version change, and when a mesh computer's daemon comes up. An error (an older daemon's
// PARSE_ERROR included) leaves that computer's grants unknown, and nothing is greyed for it.
//
// Devices' admin actions (grant, revoke a grant, remove a member; Grant… on a refusal) go to the
// local daemon through `adminRequests`, which reads the roster again afterwards.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { Request, Response } from '../protocol';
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
import {
  type MeshEffectiveGrants,
  type MeshUngrantRequest,
  meshEffectiveGrantsFrom,
} from '../model/meshGrants';
import { daemonRequest } from './daemon';
import { SUBSCRIPTION_EVENTS, type SubscriptionStateEvent } from './subscriptions';

/** What Devices' admin actions send (`mesh_ungrant` isn't in the generated `Request` yet). */
export type MeshAdminRequest = Request | MeshUngrantRequest;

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
  request: (request) => daemonRequest(request as Request),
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
}

function machineIds(roster: MeshRoster | null): string {
  return meshMachinesFrom(roster)
    .map((machine) => `${machine.id}\t${machine.name}`)
    .join('\n');
}

export class MeshFollower {
  readonly store: StoreApi<MeshFollowState>;
  private readonly backend: MeshBackend;
  private readonly rosterListeners = new Set<() => void>();
  private readonly policyListeners = new Set<() => void>();
  private stopListening: (() => void) | null = null;
  private reading: Promise<void> | null = null;

  constructor(backend: MeshBackend = tauriMeshBackend) {
    this.backend = backend;
    this.store = createStore<MeshFollowState>()(() => ({
      roster: null,
      loaded: false,
      entries: new Map(),
      live: false,
      grants: new Map(),
    }));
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
    const send = this.backend.request?.bind(this.backend);
    let refusal: DaemonRefusal | null = null;
    if (send === undefined) {
      refusal = { code: '', message: 'This computer cannot change the mesh.' };
    } else {
      for (const request of requests) {
        try {
          const response = await send(request);
          if (response.type === 'error') {
            refusal = {
              code: response.code,
              message: response.message,
              ...(response.detail == null ? {} : { detail: response.detail }),
            };
          }
        } catch (error) {
          refusal = { code: '', message: error instanceof Error ? error.message : String(error) };
        }
        if (refusal !== null) break;
      }
    }
    // A read already under way may predate the change: wait for it, then read again.
    await this.reading;
    await this.refreshRoster();
    return refusal;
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
    this.store.setState({ entries: new Map(), live: false });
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

  /** Read the roster again (one read at a time; a call during a read waits for it). */
  refreshRoster(): Promise<void> {
    this.reading ??= this.readRoster().finally(() => {
      this.reading = null;
    });
    return this.reading;
  }

  private async readRoster(): Promise<void> {
    let response: Response;
    try {
      response = await this.backend.status();
    } catch (error) {
      // Keep the last roster: a busy or restarting daemon must not drop a computer.
      console.warn('PurePoint: could not read the mesh roster', error);
      return;
    }
    const before = this.store.getState();
    // BUSY and other transient refusals keep the last roster too; an answer naming no mesh, or
    // NOT_IN_MESH (this computer left: every mesh row goes, C43), clears it.
    if (response.type === 'error' && response.code !== 'NOT_IN_MESH' && before.loaded) return;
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
  }

  /** The mesh stream's state (exposed for tests): down clears the entries. */
  handleStreamState(state: SubscriptionStateEvent['state']): void {
    if (state === 'subscribed') {
      this.store.setState({ live: true });
      return;
    }
    this.store.setState({ entries: new Map(), live: false });
  }

  /** One stream frame (exposed for tests). */
  handle(message: MeshStreamMessage): void {
    const state = this.store.getState();
    // A frame is a stream that is up.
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
