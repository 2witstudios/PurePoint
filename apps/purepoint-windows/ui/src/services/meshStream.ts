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

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { Response } from '../protocol';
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
  meshStreamChangesRoster,
} from '../model/meshMachines';
import { daemonRequest } from './daemon';
import { SUBSCRIPTION_EVENTS, type SubscriptionStateEvent } from './subscriptions';

/** Raised by the backend with each `SubscribeMesh` frame. */
export const MESH_EVENT = 'mesh-changed';

/** What the follower asks of the backend. */
export interface MeshBackend {
  /** The local daemon's `mesh_status`. */
  status(): Promise<Response>;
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
    }));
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
    if (!before.loaded || machineIds(before.roster) !== machineIds(roster)) {
      for (const listener of this.rosterListeners) listener();
    }
    if (before.loaded && before.roster?.policyVersion !== roster?.policyVersion) {
      for (const listener of this.policyListeners) listener();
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
