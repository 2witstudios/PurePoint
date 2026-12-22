// Port of apps/purepoint-macos/purepoint-macos/Services/MachineConnection.swift (WIN-8.14): the
// front end of `src-tauri/src/daemon/machine.rs`.
//
// Every other machine of the mesh (C41) is reached through this machine's daemon, on its virtual
// socket. `MachineConnection` supervises one: it probes the machine's daemon with `health` and
// reports the machine's state. Every verdict comes from the shared table (`meshProbeVerdict`,
// docs/reference/fixtures/mesh-errors `probe`): connected, a strike (probed again in 2 s), offline
// (the table's title and message), or keep. When to probe next is the verdict's `retry`:
// `reconnect` and `backoff` use the reconnect backoff below, and `policy_apply` and `none` probe no
// more until the roster's policy version changes or the user connects. Nothing here starts another
// machine's daemon (MACH-003).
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
import type { MachineConnectionState } from '../model/sidebarItem';
import { type HealthProbe, type Machine, connectionStatesEqual } from '../model/machine';
import {
  NETWORK_RECHECK_MS,
  isReachable,
  reconnectDelayMs,
  triggerProbesNow,
  type NetworkEvent,
} from '../model/machineConnectionPolicy';
import { meshOfflineState } from '../model/meshMachines';
import {
  type MeshProbeOutcome,
  type MeshProbePrevious,
  type MeshProbeRetry,
  meshProbeVerdict,
} from '../model/meshProbe';
import { sharedMeshFollower } from './meshStream';
import type { DaemonRequester } from './daemonConnection';
import { type NetworkMonitor, sharedNetworkMonitor } from './networkMonitor';

// MARK: - Backend commands

/** A machine's daemon, through the backend (`machine_request`). */
export function machineDaemonClient(machineId: string): DaemonRequester {
  return {
    send: (request: Request) => invoke<Response>('machine_request', { machineId, json: request }),
  };
}

/** What `MachineConnection` asks of the backend. */
export interface MachineBackend {
  probe(machineId: string): Promise<HealthProbe>;
  /** Open or close the machine's gate (MACH-014). */
  setReachable?(machineId: string, reachable: boolean): Promise<void>;
  /** Call `listener` when a remote stream failed while the machine looked up; returns unlisten. */
  onSuspect?(machineId: string, listener: () => void): () => void;
}

/** Raised by the backend with a machine's id: probe it now (`daemon/gate.rs`). */
export const MACHINE_SUSPECT_EVENT = 'machine-suspect';

export const tauriMachineBackend: MachineBackend = {
  probe: (machineId) => invoke<HealthProbe>('machine_probe', { machineId }),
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

// MARK: - MachineConnection

/** What a probe got, for the table. */
function meshOutcome(probe: HealthProbe): MeshProbeOutcome {
  switch (probe.kind) {
    case 'mesh':
      return probe.outcome;
    case 'running':
      return { kind: 'answered' };
    case 'incompatible':
      return { kind: 'answered', protocolVersion: probe.version };
  }
}

/** What the machine's row showed before a probe. */
function meshPrevious(state: MachineConnectionState): MeshProbePrevious {
  if (state.kind === 'connected') return 'connected';
  if (state.kind === 'offline') return 'offline';
  return 'connecting';
}

export interface MachineConnectionOptions {
  readonly backend?: MachineBackend;
  /** Resolves after `ms`, or early when `signal` aborts. */
  readonly sleep?: (ms: number, signal: AbortSignal) => Promise<void>;
  /** Coming online, network changes, focus and wake (MACH-016). */
  readonly network?: NetworkMonitor;
  /** A uniform sample in [0, 1) for the backoff's jitter. */
  readonly random?: () => number;
  readonly now?: () => number;
  /** When a policy applies (default: the app's mesh follower). */
  readonly meshPolicy?: MeshPolicySource;
}

/** Tells a machine's connection that a policy applied (the roster's policy version moved). */
export interface MeshPolicySource {
  onPolicyChange(listener: () => void): () => void;
}

/** Probe intervals (Swift `MachineConnection.supervise`). */
export const PROBE_INTERVAL_MS = 10_000;
export const INCONCLUSIVE_PROBE_INTERVAL_MS = 2_000;

/** The offline state while this PC has no network. */
export const WAITING_FOR_NETWORK: MachineConnectionState = {
  kind: 'offline',
  reason: 'This PC has no network connection.',
  waitingForNetwork: true,
};

/** A pause that only a wake ends: a mesh probe waiting for a policy apply or the user. */
export const UNTIL_WOKEN_MS = Number.POSITIVE_INFINITY;

function abortableSleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) {
      resolve();
      return;
    }
    const timer = Number.isFinite(ms) ? setTimeout(done, ms) : undefined;
    function done() {
      clearTimeout(timer);
      signal.removeEventListener('abort', done);
      resolve();
    }
    signal.addEventListener('abort', done);
  });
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
  private readonly meshPolicy: MeshPolicySource | undefined;
  private generation = 0;
  /** A mesh probe waits for a policy apply or the user (`retry` policy_apply or none). */
  private parked = false;
  /** A policy applied, or the user connected, since the current probe started. */
  private unparkPending = false;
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
    this.meshPolicy = options.meshPolicy;
  }

  get isSupervising(): boolean {
    return this.running;
  }

  connect(): void {
    if (this.running) {
      // The user's Connect probes a parked machine again.
      this.unpark();
      return;
    }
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
      if (this.lastReported.kind === 'connected' && !this.parked) this.refreshNow();
    });
    const stopPolicy = (this.meshPolicy ?? sharedMeshFollower()).onPolicyChange(() => {
      this.unpark();
    });
    this.stopListening = () => {
      stopNetwork();
      stopSuspect?.();
      stopPolicy();
    };
  }

  /** A policy applied or the user connected: a parked mesh probe runs now. */
  private unpark(): void {
    if (!this.running) return;
    if (!this.parked) {
      // Mid-probe: the verdict it brings must not park past this.
      this.unparkPending = true;
      return;
    }
    this.parked = false;
    this.requestWake();
  }

  /** MACH-016: device events reset the backoff and probe at once. */
  private handleNetworkEvent(event: NetworkEvent): void {
    // A parked mesh probe waits for a policy apply or the user, not the network.
    if (!this.running || this.parked) return;
    if (event.kind === 'offline') {
      // The loop sees `isOnline` false and waits for the network.
      this.requestWake();
      return;
    }
    this.resetBackoff = true;
    if (triggerProbesNow(event.trigger, this.lastProbeStartedMs, this.now())) this.requestWake();
  }

  /** Probe now rather than at the next interval. */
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

  /** A supervisor stays in charge only while it is the latest one. */
  private isCurrent(generation: number): boolean {
    return this.running && generation === this.generation;
  }

  private async supervise(generation: number): Promise<void> {
    let failures = 0;
    let strikes = 0;
    this.report({ kind: 'connecting' });
    while (this.isCurrent(generation)) {
      if (this.takeBackoffReset()) failures = 0;
      if (!this.network.isOnline) {
        // No network: nothing to try until it is back (an `online` event wakes this early).
        this.report(WAITING_FOR_NETWORK);
        await this.pause(NETWORK_RECHECK_MS);
        continue;
      }
      this.lastProbeStartedMs = this.now();
      this.unparkPending = false;
      let probe: HealthProbe;
      try {
        probe = await this.backend.probe(this.machine.id);
      } catch {
        probe = { kind: 'mesh', outcome: { kind: 'no_answer' } };
      }
      if (!this.isCurrent(generation)) return;
      // A device event during the probe resets the backoff this probe's verdict is paced by.
      if (this.takeBackoffReset()) failures = 0;
      const outcome = meshOutcome(probe);
      const verdict = meshProbeVerdict(outcome, {
        computerName: this.machine.name,
        memberId: this.machine.id,
        previous: meshPrevious(this.lastReported),
        strikes,
      });
      strikes = verdict.verdict === 'strike' ? strikes + 1 : 0;
      if (verdict.verdict === 'connected') {
        failures = 0;
        this.report({
          kind: 'connected',
          daemon:
            probe.kind === 'incompatible'
              ? { kind: 'incompatible', version: probe.version }
              : { kind: 'running' },
        });
      } else if (verdict.verdict === 'offline') {
        this.report(meshOfflineState(verdict, outcome));
      }
      const delay = this.meshDelay(verdict.retry, failures);
      if (verdict.retry === 'reconnect' || verdict.retry === 'backoff') failures += 1;
      await this.pause(delay);
    }
  }

  /** How long a mesh probe waits for its verdict's `retry`; parks for policy_apply and none. */
  private meshDelay(retry: MeshProbeRetry, failures: number): number {
    switch (retry) {
      case 'probe':
        return PROBE_INTERVAL_MS;
      case 'strike':
        return INCONCLUSIVE_PROBE_INTERVAL_MS;
      case 'reconnect':
      case 'backoff':
        return reconnectDelayMs(failures + 1, this.random);
      case 'policy_apply':
      case 'none':
        if (this.unparkPending) {
          // A policy applied (or the user connected) during the probe: try again now.
          this.unparkPending = false;
          return 0;
        }
        // Only a policy apply or the user wakes it, not a device event during the probe.
        this.pendingWake = false;
        this.parked = true;
        return UNTIL_WOKEN_MS;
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
      this.parked = false;
      return;
    }
    const wake = new AbortController();
    this.wake = wake;
    await this.sleep(ms, wake.signal);
    if (this.wake === wake) this.wake = null;
    this.parked = false;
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
