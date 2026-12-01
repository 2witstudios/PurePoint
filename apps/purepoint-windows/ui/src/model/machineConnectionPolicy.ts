// The pure rules of a machine's connection supervision (machines.md MACH-014 – MACH-018): reconnect
// pacing, which device events reconnect at once, wake-from-sleep detection, and the per-machine
// connection log. `MachineConnection` (services/machines.ts) and `LiveMachineState`
// (state/machineState.ts) apply them; the device events come from services/networkMonitor.ts.

import type { MachineConnectionState } from './sidebarItem.ts';

/** Why a connection attempt failed: `pu_core::ssh_failure::SshFailureCause`, snake_case. */
export type SshFailureCause =
  'server_refused' | 'network' | 'auth' | 'host_key' | 'pu_missing' | 'daemon_stopped' | 'other';

/** A short name for the cause, for the machine row and the connection log. */
export function causeLabel(cause: SshFailureCause): string {
  switch (cause) {
    case 'server_refused':
      return 'Login refused';
    case 'network':
      return 'Network';
    case 'auth':
      return 'SSH key rejected';
    case 'host_key':
      return 'Host key changed';
    case 'pu_missing':
      return 'PurePoint not installed';
    case 'daemon_stopped':
      return 'Daemon stopped';
    case 'other':
      return 'Connection failed';
  }
}

// MARK: - Reconnect backoff (MACH-016)

/** The reconnect steps: 1, 2, 4, 8, then every 15 s. */
export const RECONNECT_STEPS_MS: readonly number[] = [1_000, 2_000, 4_000, 8_000, 15_000];

/**
 * The wait after `failures` consecutive failed connects (1-based): its step scaled by a uniformly
 * random factor in [0.5, 1] ("equal jitter"), so machines and clients do not retry in lockstep.
 * `random` returns a sample in [0, 1).
 */
export function reconnectDelayMs(failures: number, random: () => number): number {
  const index = Math.min(Math.max(failures, 1), RECONNECT_STEPS_MS.length) - 1;
  const step = RECONNECT_STEPS_MS[index] ?? 15_000;
  const sample = random();
  const unit = Number.isFinite(sample) ? Math.min(Math.max(sample, 0), 1) : 1;
  return Math.round(step * (0.5 + 0.5 * unit));
}

/** The resume jitter after a machine reconnects (MACH-014): uniform 0–1 s. */
export const RESUME_JITTER_MAX_MS = 1_000;

export function resumeDelayMs(random: () => number): number {
  const sample = random();
  const unit = Number.isFinite(sample) ? Math.min(Math.max(sample, 0), 1) : 0;
  return Math.round(RESUME_JITTER_MAX_MS * unit);
}

// MARK: - Device events (MACH-016)

/** Something that should reset the backoff and probe every machine now. */
export type ReconnectTrigger = 'online' | 'network-change' | 'foreground' | 'focus' | 'wake';

/** What the network monitor reports. */
export type NetworkEvent =
  { readonly kind: 'offline' } | { readonly kind: 'trigger'; readonly trigger: ReconnectTrigger };

/** A DOM event the monitor listens for, plus the timer's wake detection. */
export type DeviceSignal =
  'online' | 'offline' | 'connection-change' | 'visibility' | 'focus' | 'wake';

/** What a device signal means, given whether the page is visible; null when it means nothing. */
export function networkEventFor(signal: DeviceSignal, visible: boolean): NetworkEvent | null {
  switch (signal) {
    case 'offline':
      return { kind: 'offline' };
    case 'online':
      return { kind: 'trigger', trigger: 'online' };
    case 'connection-change':
      return { kind: 'trigger', trigger: 'network-change' };
    case 'visibility':
      return visible ? { kind: 'trigger', trigger: 'foreground' } : null;
    case 'focus':
      return { kind: 'trigger', trigger: 'focus' };
    case 'wake':
      return { kind: 'trigger', trigger: 'wake' };
  }
}

/**
 * While the PC has no network a machine re-checks `navigator.onLine` this often, in case the
 * `online` event was missed; nothing is sent meanwhile.
 */
export const NETWORK_RECHECK_MS = 30_000;

/** The wake detector's tick, and how late a tick must be to mean the device slept. */
export const WAKE_CHECK_INTERVAL_MS = 5_000;
export const WAKE_DRIFT_THRESHOLD_MS = 20_000;

/** A tick that arrives this late means timers were suspended: the device slept. */
export function isWakeFromSleep(previousTickMs: number, nowMs: number): boolean {
  return nowMs - previousTickMs > WAKE_DRIFT_THRESHOLD_MS;
}

/**
 * Returning to the window (focus, foreground) only probes when the last probe started at least
 * this long ago; it fires on every Alt+Tab, and one probe per machine per switch is plenty. A
 * network change, coming online and waking always probe.
 */
export const FOREGROUND_PROBE_MIN_INTERVAL_MS = 2_000;

export function triggerProbesNow(
  trigger: ReconnectTrigger,
  lastProbeStartedMs: number | null,
  nowMs: number,
): boolean {
  if (trigger !== 'focus' && trigger !== 'foreground') return true;
  return (
    lastProbeStartedMs === null || nowMs - lastProbeStartedMs >= FOREGROUND_PROBE_MIN_INTERVAL_MS
  );
}

// MARK: - Reachability (MACH-014)

/**
 * Whether the backend may open connections to the machine (`machine_set_reachable`): while it is
 * connected and its daemon runs. A stopped or incompatible daemon gets no requests, and an
 * offline machine only the supervisor's probe may try.
 */
export function isReachable(state: MachineConnectionState): boolean {
  return state.kind === 'connected' && state.daemon.kind === 'running';
}

// MARK: - Connection log (MACH-018)

/** One drop, and how long it took to recover once it did. */
export interface ConnectionLogEntry {
  /** When the drop was seen (ms since the epoch). */
  readonly at: number;
  readonly cause: SshFailureCause;
  /** ssh's own message, or what the app saw. */
  readonly message: string;
  /** Set once the machine is back. */
  readonly recoveredAfterMs?: number;
}

export const CONNECTION_LOG_LIMIT = 50;

/** The cause and message of a state that counts as a drop, or null for a healthy one. */
export function dropOf(
  state: MachineConnectionState,
): { readonly cause: SshFailureCause; readonly message: string } | null {
  if (state.kind === 'offline') {
    if (state.waitingForNetwork === true) {
      return { cause: 'network', message: 'This PC has no network connection.' };
    }
    return { cause: state.cause ?? 'other', message: state.reason };
  }
  if (state.kind === 'connected' && state.daemon.kind === 'stopped') {
    return { cause: 'daemon_stopped', message: 'The daemon on the machine is not running.' };
  }
  return null;
}

/**
 * The log after the machine moved from `previous` to `next` at `now` (oldest first, at most
 * {@link CONNECTION_LOG_LIMIT}). Going down, or down for another cause, adds a drop; coming back
 * from a drop (the daemon running again) records how long it took. Connecting after the user
 * disconnected is not a recovery.
 */
export function nextConnectionLog(
  log: readonly ConnectionLogEntry[],
  previous: MachineConnectionState,
  next: MachineConnectionState,
  now: number,
): readonly ConnectionLogEntry[] {
  const drop = dropOf(next);
  if (drop !== null) {
    const before = dropOf(previous);
    if (before !== null && before.cause === drop.cause) return log;
    const added = [...log, { at: now, cause: drop.cause, message: drop.message }];
    return added.slice(-CONNECTION_LOG_LIMIT);
  }
  if (!isReachable(next) || dropOf(previous) === null) return log;
  const last = log.at(-1);
  if (last === undefined || last.recoveredAfterMs !== undefined) return log;
  return [...log.slice(0, -1), { ...last, recoveredAfterMs: Math.max(0, now - last.at) }];
}

/** "2.3 s", "4 min 10 s", "1 h 5 min": how long a recovery took. */
export function formatRecovery(ms: number): string {
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)} s`;
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${String(seconds)} s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${String(minutes)} min ${String(seconds % 60)} s`;
  return `${String(Math.floor(minutes / 60))} h ${String(minutes % 60)} min`;
}
