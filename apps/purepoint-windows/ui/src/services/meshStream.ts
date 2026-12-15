// This computer's mesh, followed (C41, C44): the roster from the local daemon's `mesh_status`,
// and each computer's state from its `SubscribeMesh` stream (`src-tauri/src/subscriptions/mesh.rs`,
// the `mesh-changed` event). The machines list takes its mesh computers from the roster; Settings ›
// Devices builds its rows from both (`model/meshDeviceCatalog.ts`).
//
// The roster is read when following starts, every minute after (a member removed from the roster
// sends no frame), on every snapshot (the daemon sends one when the stream opens, after a
// lag, and so after a policy apply that changed who is listed) and on an event for a member the
// roster doesn't list. A failed read keeps the last roster, so a busy daemon never drops a mesh
// computer from the sidebar.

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
}

export const tauriMeshBackend: MeshBackend = {
  status: () => daemonRequest({ type: 'mesh_status' }),
  start: () => invoke<boolean>('subscriptions_start_mesh'),
  stop: () => invoke<boolean>('subscriptions_stop_mesh'),
  onMessage: (handler) => {
    let stopped = false;
    let stop: (() => void) | null = null;
    void listen<MeshStreamMessage>(MESH_EVENT, (event) => {
      handler(event.payload);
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
  },
};

export interface MeshFollowState {
  /** Null outside a mesh (or before the first read). */
  readonly roster: MeshRoster | null;
  /** Whether the roster was read at least once. */
  readonly loaded: boolean;
  /** Each computer's last entry, by member ID. */
  readonly entries: ReadonlyMap<string, MeshMemberEntry>;
}

function machineIds(roster: MeshRoster | null): string {
  return meshMachinesFrom(roster)
    .map((machine) => `${machine.id}\t${machine.name}`)
    .join('\n');
}

/** How often the roster is read again while followed (matches macOS). */
export const MESH_ROSTER_INTERVAL_MS = 60_000;

export class MeshFollower {
  readonly store: StoreApi<MeshFollowState>;
  private readonly backend: MeshBackend;
  private readonly rosterInterval: number;
  private readonly rosterListeners = new Set<() => void>();
  private stopListening: (() => void) | null = null;
  private rosterTimer: ReturnType<typeof setInterval> | null = null;
  private streamViewers = 0;
  private reading: Promise<void> | null = null;

  constructor(backend: MeshBackend = tauriMeshBackend, rosterInterval = MESH_ROSTER_INTERVAL_MS) {
    this.backend = backend;
    this.rosterInterval = rosterInterval;
    this.store = createStore<MeshFollowState>()(() => ({
      roster: null,
      loaded: false,
      entries: new Map(),
    }));
  }

  get roster(): MeshRoster | null {
    return this.store.getState().roster;
  }

  /** Read the roster now and every `rosterInterval`; idempotent. The machines list uses it. */
  start(): void {
    if (this.rosterTimer !== null) return;
    this.rosterTimer = setInterval(() => void this.refreshRoster(), this.rosterInterval);
    void this.refreshRoster();
  }

  /**
   * Follow `SubscribeMesh` for a view that shows it (Settings › Devices); each call is paired with
   * `stopStream`. The daemon probes the roster every 30 s while anyone listens (C44), so the
   * stream runs only while shown, as on macOS.
   */
  startStream(): void {
    this.start();
    this.streamViewers += 1;
    if (this.stopListening !== null) return;
    this.stopListening = this.backend.onMessage((message) => {
      this.handle(message);
    });
    void this.backend.start().catch((error: unknown) => {
      console.warn('PurePoint: could not follow the mesh', error);
    });
  }

  stopStream(): void {
    this.streamViewers = Math.max(0, this.streamViewers - 1);
    if (this.streamViewers > 0 || this.stopListening === null) return;
    this.stopListening();
    this.stopListening = null;
    // Not followed: no entry is current any more.
    this.store.setState({ entries: new Map() });
    void this.backend.stop().catch(() => false);
  }

  /** Stop reading the roster and following the stream. */
  stop(): void {
    if (this.rosterTimer !== null) clearInterval(this.rosterTimer);
    this.rosterTimer = null;
    this.streamViewers = 1;
    this.stopStream();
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
  }

  /** One stream frame (exposed for tests). */
  handle(message: MeshStreamMessage): void {
    const state = this.store.getState();
    this.store.setState({ entries: applyMeshStream(state.entries, message) });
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
