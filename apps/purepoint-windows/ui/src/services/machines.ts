// Port of apps/purepoint-macos/purepoint-macos/Services/MachineConnection.swift (WIN-8.14): the
// front end of `src-tauri/src/daemon/machine.rs`.
//
// The Mac's `MachineConnection` keeps an `ssh -L` forward up and probes the daemon through it.
// Windows has no forward (WINAPP-013): the backend reaches a machine through one `ssh.exe … pu
// daemon proxy --mux` session per machine (MACH-013, `src-tauri/src/daemon/mux.rs`; one `ssh.exe`
// per connection for an older `pu`), so `MachineConnection` here only supervises — it probes the
// daemon with a relayed `health` (never starting it, MACH-003), which also re-establishes a dropped
// session, and reports the machine's state.
//
// Differences from Swift:
// - No forward, `forward.lock`, pid file or stale-forward sweep (REQ-WINAPP-055). Several app
//   instances each probe on their own.
// - A probe's relay exit status is definitive where the Mac has to infer: exit 69 reports the
//   daemon stopped at once, and ssh failing (or no `pu` on the machine) reports offline with the
//   reason, its cause and the cause's summary (MACH-018). Other failures still count toward
//   `HealthProbeTracker`'s verdict.
// - A mesh computer (C41) is probed on its virtual socket. A mesh refusal reports offline with the
//   shared table's title and message (C43). It is never reported stopped: nothing here starts its
//   daemon (MACH-003), so the failures that would read as stopped read as offline.
//
// Connection hardening (machines.md MACH-014, MACH-016):
// - Offline retries wait 1, 2, 4, 8, then 15 s, each scaled by a random factor in [0.5, 1].
// - Coming online, a network change, the window returning to the foreground or gaining focus, and
//   waking from sleep (services/networkMonitor.ts) reset that backoff and probe at once. While the
//   PC has no network the machine shows as waiting for it, and nothing is probed.
// - Every change of whether the machine is reachable (connected, daemon running) is reported to
//   the backend (`machine_set_reachable`), whose subscriptions, attaches and requests for the
//   machine wait while it is not; a connected state reaches the app only once the backend knows,
//   so nothing asked of the machine afterwards is refused. A remote stream failing while the
//   machine looks up raises `machine-suspect`, which probes now.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { Request, Response } from '../protocol';
import type { DaemonAvailability, MachineConnectionState } from '../model/sidebarItem';
import {
  type HealthProbe,
  HealthProbeTracker,
  type Machine,
  connectionStatesEqual,
} from '../model/machine';
import {
  NETWORK_RECHECK_MS,
  isReachable,
  reconnectDelayMs,
  triggerProbesNow,
  type NetworkEvent,
} from '../model/machineConnectionPolicy';
import { isOnlineRefusal, meshOfflineState } from '../model/meshMachines';
import type { DaemonRequester } from './daemonConnection';
import { type NetworkMonitor, sharedNetworkMonitor } from './networkMonitor';
import { onMachinesChanged, unwatch, watchMachines } from './watchers';

// MARK: - Backend commands

interface WireMachine {
  readonly id: string;
  readonly name: string;
  readonly ssh_host: string;
}

function fromWire(machine: WireMachine): Machine {
  return { id: machine.id.toLowerCase(), name: machine.name, sshHost: machine.ssh_host };
}

/** The registered machines (`machines_load`). */
export async function loadMachineRegistry(): Promise<Machine[]> {
  return (await invoke<WireMachine[]>('machines_load')).map(fromWire);
}

/** Register a machine under the registry lock (`machines_add`); rejects with its message. */
export async function addMachineToRegistry(
  name: string,
  sshHost: string,
  id?: string,
): Promise<Machine> {
  return fromWire(await invoke<WireMachine>('machines_add', { name, sshHost, id: id ?? null }));
}

/** Forget a machine (`machines_remove`); its daemon is untouched. */
export function removeMachineFromRegistry(id: string): Promise<boolean> {
  return invoke<boolean>('machines_remove', { id });
}

/** `%USERPROFILE%\.ssh\config`, empty when there is none. */
export function readSshConfig(): Promise<string> {
  return invoke<string>('machines_ssh_config');
}

/** Add Machine's Test Connection: resolves what it found, rejects with ssh's reason. */
export function testMachineConnection(sshHost: string): Promise<string> {
  return invoke<string>('machine_test_connection', { sshHost });
}

/** A machine's daemon, through the backend's relay (`machine_request`). */
export function machineDaemonClient(machineId: string): DaemonRequester {
  return {
    send: (request: Request) => invoke<Response>('machine_request', { machineId, json: request }),
  };
}

/** What `MachineConnection` asks of the backend. */
export interface MachineBackend {
  probe(machineId: string): Promise<HealthProbe>;
  /** The error Start daemon met, or null. */
  startDaemon(machineId: string): Promise<string | null>;
  /** Open or close the machine's gate (MACH-014). */
  setReachable?(machineId: string, reachable: boolean): Promise<void>;
  /** Call `listener` when a remote stream failed while the machine looked up; returns unlisten. */
  onSuspect?(machineId: string, listener: () => void): () => void;
}

/** Raised by the backend with a machine's id: probe it now (`daemon/gate.rs`). */
export const MACHINE_SUSPECT_EVENT = 'machine-suspect';

export const tauriMachineBackend: MachineBackend = {
  probe: (machineId) => invoke<HealthProbe>('machine_probe', { machineId }),
  startDaemon: (machineId) => invoke<string | null>('machine_start_daemon', { machineId }),
  setReachable: (machineId, reachable) =>
    invoke<null>('machine_set_reachable', { machineId, reachable }).then(() => undefined),
  onSuspect: (machineId, listener) => {
    let stopped = false;
    let stop: (() => void) | null = null;
    void listen<string>(MACHINE_SUSPECT_EVENT, (event) => {
      if (event.payload.toLowerCase() === machineId.toLowerCase()) listener();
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

/** Watch `machines.json`; resolves the function that stops watching. */
export async function watchMachineRegistry(onChange: () => void): Promise<() => void> {
  const stopListening = await onMachinesChanged(onChange);
  let id: Awaited<ReturnType<typeof watchMachines>> | null = null;
  try {
    id = await watchMachines();
  } catch (error) {
    console.warn('PurePoint: could not watch the machine registry', error);
  }
  return () => {
    stopListening();
    if (id !== null) void unwatch(id).catch(() => false);
  };
}

// MARK: - MachineConnection

export interface MachineConnectionOptions {
  readonly backend?: MachineBackend;
  /** Resolves after `ms`, or early when `signal` aborts. */
  readonly sleep?: (ms: number, signal: AbortSignal) => Promise<void>;
  /** Coming online, network changes, focus and wake (MACH-016). */
  readonly network?: NetworkMonitor;
  /** A uniform sample in [0, 1) for the backoff's jitter. */
  readonly random?: () => number;
  readonly now?: () => number;
}

/** Probe intervals (Swift `MachineConnection.supervise`). */
export const PROBE_INTERVAL_MS = 10_000;
export const INCONCLUSIVE_PROBE_INTERVAL_MS = 2_000;

/** The offline state while this PC has no network. */
export const WAITING_FOR_NETWORK: MachineConnectionState = {
  kind: 'offline',
  reason: 'This PC has no network connection.',
  cause: 'network',
  waitingForNetwork: true,
};

function abortableSleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) {
      resolve();
      return;
    }
    const timer = setTimeout(done, ms);
    function done() {
      clearTimeout(timer);
      signal.removeEventListener('abort', done);
      resolve();
    }
    signal.addEventListener('abort', done);
  });
}

function reason(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return String(error);
}

/**
 * One machine's connection: probes its daemon while connected and reports every state change.
 * The remote daemon and its agents keep running whatever happens here (MACH-004).
 */
export class MachineConnection {
  readonly machine: Machine;
  private readonly onState: (state: MachineConnectionState) => void;
  private readonly backend: MachineBackend;
  private readonly sleep: (ms: number, signal: AbortSignal) => Promise<void>;
  private readonly network: NetworkMonitor;
  private readonly random: () => number;
  private readonly now: () => number;
  private generation = 0;
  private running = false;
  private lastReported: MachineConnectionState = { kind: 'disconnected' };
  private wake: AbortController | null = null;
  /** A wake was asked for while no pause was running (`requestWake`). */
  private pendingWake = false;
  /** A device event asked for the backoff to start over. */
  private resetBackoff = false;
  private lastProbeStartedMs: number | null = null;
  /** What the backend was last told (null: nothing yet, so the first report syncs it). */
  private reportedReachable: boolean | null = null;
  private gateUpdate: Promise<void> = Promise.resolve();
  /** Bumped by every report, so a connected state held for the gate update can be superseded. */
  private reportToken = 0;
  /** Bumped by every gate change, so a deferred close can be superseded by a later open. */
  private gateToken = 0;
  private stopListening: (() => void) | null = null;

  constructor(
    machine: Machine,
    onState: (state: MachineConnectionState) => void,
    options: MachineConnectionOptions = {},
  ) {
    this.machine = machine;
    this.onState = onState;
    this.backend = options.backend ?? tauriMachineBackend;
    this.sleep = options.sleep ?? abortableSleep;
    this.network = options.network ?? sharedNetworkMonitor();
    this.random = options.random ?? Math.random;
    this.now = options.now ?? Date.now;
  }

  get isSupervising(): boolean {
    return this.running;
  }

  connect(): void {
    if (this.running) return;
    this.running = true;
    this.generation += 1;
    this.listen();
    void this.supervise(this.generation);
  }

  /**
   * Stop supervising the machine and report it disconnected. With `closeGateAfter`, the backend's
   * gate (MACH-014) stays open until that settles, so writes still being flushed (layout saves)
   * reach the machine; a later report that opens the gate again supersedes the deferred close.
   */
  disconnect(options: { readonly closeGateAfter?: Promise<unknown> } = {}): void {
    this.running = false;
    this.generation += 1;
    this.stopListening?.();
    this.stopListening = null;
    this.wake?.abort();
    this.report({ kind: 'disconnected' }, options.closeGateAfter);
  }

  private listen(): void {
    this.stopListening?.();
    const stopNetwork = this.network.subscribe((event) => {
      this.handleNetworkEvent(event);
    });
    const stopSuspect = this.backend.onSuspect?.(this.machine.id, () => {
      // Only while it looks up: offline, the backoff already decides when to try.
      if (this.lastReported.kind === 'connected') this.refreshNow();
    });
    this.stopListening = () => {
      stopNetwork();
      stopSuspect?.();
    };
  }

  /** MACH-016: device events reset the backoff and probe at once. */
  private handleNetworkEvent(event: NetworkEvent): void {
    if (!this.running) return;
    if (event.kind === 'offline') {
      // The loop sees `isOnline` false and waits for the network.
      this.requestWake();
      return;
    }
    this.resetBackoff = true;
    if (triggerProbesNow(event.trigger, this.lastProbeStartedMs, this.now())) this.requestWake();
  }

  /** Probe now rather than at the next interval — after Start daemon, for instance. */
  refreshNow(): void {
    this.requestWake();
  }

  /**
   * End the current pause, or, while a probe is in flight (no pause to end), skip the next one: an
   * event that arrives mid-probe still gets its immediate probe.
   */
  private requestWake(): void {
    if (this.wake === null) this.pendingWake = true;
    else this.wake.abort();
  }

  /** Start the remote daemon over ssh (an explicit user action); the error, or null. */
  async startDaemon(): Promise<string | null> {
    let error: string | null;
    try {
      error = await this.backend.startDaemon(this.machine.id);
    } catch (thrown) {
      error = reason(thrown);
    }
    this.refreshNow();
    return error;
  }

  /** A supervisor stays in charge only while it is the latest one. */
  private isCurrent(generation: number): boolean {
    return this.running && generation === this.generation;
  }

  private async supervise(generation: number): Promise<void> {
    let failures = 0;
    let tracker = new HealthProbeTracker();
    this.report({ kind: 'connecting' });
    while (this.isCurrent(generation)) {
      if (this.takeBackoffReset()) failures = 0;
      if (!this.network.isOnline) {
        // No network: nothing to try until it is back (an `online` event wakes this early).
        tracker = new HealthProbeTracker();
        this.report(WAITING_FOR_NETWORK);
        await this.pause(NETWORK_RECHECK_MS);
        continue;
      }
      this.lastProbeStartedMs = this.now();
      let probe: HealthProbe;
      try {
        probe = await this.backend.probe(this.machine.id);
      } catch (error) {
        probe = { kind: 'failed', reason: reason(error) };
      }
      if (!this.isCurrent(generation)) return;
      // A device event during the probe resets the backoff this probe's verdict is paced by.
      if (this.takeBackoffReset()) failures = 0;
      let delay: number;
      if (probe.kind === 'meshOffline' && isOnlineRefusal(probe.code)) {
        // The table keeps the row online (HUB_UNREACHABLE, NOT_THE_HUB, not_granted): like BUSY,
        // nothing changes and the probe runs again soon.
        delay = INCONCLUSIVE_PROBE_INTERVAL_MS;
      } else if (probe.kind === 'meshOffline') {
        tracker = new HealthProbeTracker();
        this.report(meshOfflineState(probe.code, probe.reason, this.machine.name));
        failures += 1;
        delay = reconnectDelayMs(failures, this.random);
      } else if (probe.kind === 'offline') {
        tracker = new HealthProbeTracker();
        this.report({
          kind: 'offline',
          reason: probe.reason,
          ...(probe.cause === undefined ? {} : { cause: probe.cause }),
          ...(probe.summary === undefined ? {} : { summary: probe.summary }),
        });
        failures += 1;
        delay = reconnectDelayMs(failures, this.random);
      } else {
        failures = 0;
        let availability: DaemonAvailability | null;
        if (probe.kind === 'stopped') {
          tracker = new HealthProbeTracker();
          availability = { kind: 'stopped' };
        } else {
          availability = tracker.record(probe.kind === 'failed' ? { kind: 'failed' } : probe);
        }
        if (availability?.kind === 'stopped' && this.machine.kind === 'mesh') {
          // MACH-003: no Start daemon on a mesh computer; it is down, not stopped here.
          availability = null;
          tracker = new HealthProbeTracker();
          this.report(
            meshOfflineState(
              undefined,
              probe.kind === 'failed' ? probe.reason : 'No answer',
              this.machine.name,
            ),
          );
        }
        if (availability !== null) this.report({ kind: 'connected', daemon: availability });
        // An inconclusive probe (BUSY, or a failure short of the limit) retries soon.
        delay = availability === null ? INCONCLUSIVE_PROBE_INTERVAL_MS : PROBE_INTERVAL_MS;
      }
      await this.pause(delay);
    }
  }

  /** Whether a device event asked for the backoff to start over since the last call. */
  private takeBackoffReset(): boolean {
    const reset = this.resetBackoff;
    this.resetBackoff = false;
    return reset;
  }

  /** Sleep `ms`, or until `refreshNow` or a device event wakes the loop. */
  private async pause(ms: number): Promise<void> {
    if (this.pendingWake) {
      this.pendingWake = false;
      return;
    }
    const wake = new AbortController();
    this.wake = wake;
    await this.sleep(ms, wake.signal);
    if (this.wake === wake) this.wake = null;
  }

  private report(state: MachineConnectionState, gateAfter?: Promise<unknown>): void {
    if (connectionStatesEqual(state, this.lastReported)) return;
    this.lastReported = state;
    this.reportToken += 1;
    const token = this.reportToken;
    const reachable = isReachable(state);
    if (reachable !== this.reportedReachable) {
      this.reportedReachable = reachable;
      this.gateToken += 1;
      const gateToken = this.gateToken;
      this.gateUpdate =
        gateAfter === undefined
          ? this.updateGate(reachable)
          : gateAfter.then(
              () => this.updateGateIfCurrent(gateToken, reachable),
              () => this.updateGateIfCurrent(gateToken, reachable),
            );
    }
    if (!reachable) {
      this.onState(state);
      return;
    }
    // MACH-014: the backend's gate opens first, so what the app then asks of the machine passes.
    void this.gateUpdate.then(() => {
      if (token === this.reportToken) this.onState(state);
    });
  }

  /** A deferred gate update, unless a later report changed the gate meanwhile. */
  private updateGateIfCurrent(gateToken: number, reachable: boolean): Promise<void> {
    return gateToken === this.gateToken ? this.updateGate(reachable) : Promise.resolve();
  }

  private async updateGate(reachable: boolean): Promise<void> {
    try {
      await this.backend.setReachable?.(this.machine.id, reachable);
    } catch (error) {
      console.warn('PurePoint: could not report the machine state', error);
    }
  }
}
