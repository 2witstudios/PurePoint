// The connection supervision rules (machines.md MACH-014 – MACH-018).
import { describe, expect, it } from 'vitest';
import {
  CONNECTION_LOG_LIMIT,
  type ConnectionLogEntry,
  causeLabel,
  dropOf,
  formatRecovery,
  isReachable,
  isWakeFromSleep,
  networkEventFor,
  nextConnectionLog,
  reconnectDelayMs,
  resumeDelayMs,
  triggerProbesNow,
} from './machineConnectionPolicy';
import type { MachineConnectionState } from './sidebarItem';

const RUNNING: MachineConnectionState = { kind: 'connected', daemon: { kind: 'running' } };
const STOPPED: MachineConnectionState = { kind: 'connected', daemon: { kind: 'stopped' } };
const REFUSED: MachineConnectionState = {
  kind: 'offline',
  reason: 'kex_exchange_identification: Connection closed by remote host',
  cause: 'server_refused',
};
const NETWORK: MachineConnectionState = { kind: 'offline', reason: 'timed out', cause: 'network' };

describe('reconnectDelayMs', () => {
  it('given consecutive failures, should step 1, 2, 4, 8, then 15 s', () => {
    const top = () => 1;
    expect([1, 2, 3, 4, 5, 6, 50].map((n) => reconnectDelayMs(n, top))).toEqual([
      1_000, 2_000, 4_000, 8_000, 15_000, 15_000, 15_000,
    ]);
  });

  it('given the random sample, should scale each step by a factor in [0.5, 1]', () => {
    expect(reconnectDelayMs(1, () => 0)).toBe(500);
    expect(reconnectDelayMs(5, () => 0.5)).toBe(11_250);
    expect(reconnectDelayMs(5, () => 0)).toBe(7_500);
    // Out-of-range samples are clamped; a broken one waits the full step.
    expect(reconnectDelayMs(2, () => 7)).toBe(2_000);
    expect(reconnectDelayMs(2, () => Number.NaN)).toBe(2_000);
    expect(reconnectDelayMs(0, () => 1)).toBe(1_000);
  });

  it('given the resume jitter, should spread over 0–1 s', () => {
    expect(resumeDelayMs(() => 0)).toBe(0);
    expect(resumeDelayMs(() => 0.25)).toBe(250);
    expect(resumeDelayMs(() => 1)).toBe(1_000);
    expect(resumeDelayMs(() => Number.NaN)).toBe(0);
  });
});

describe('device events', () => {
  it('given each signal, should say whether it reconnects or waits for the network', () => {
    expect(networkEventFor('offline', true)).toEqual({ kind: 'offline' });
    expect(networkEventFor('online', true)).toEqual({ kind: 'trigger', trigger: 'online' });
    expect(networkEventFor('connection-change', false)).toEqual({
      kind: 'trigger',
      trigger: 'network-change',
    });
    expect(networkEventFor('visibility', true)).toEqual({ kind: 'trigger', trigger: 'foreground' });
    expect(networkEventFor('visibility', false)).toBeNull();
    expect(networkEventFor('focus', true)).toEqual({ kind: 'trigger', trigger: 'focus' });
    expect(networkEventFor('wake', true)).toEqual({ kind: 'trigger', trigger: 'wake' });
  });

  it('given a late timer tick, should read it as a wake from sleep', () => {
    expect(isWakeFromSleep(0, 5_000)).toBe(false);
    expect(isWakeFromSleep(0, 20_000)).toBe(false);
    expect(isWakeFromSleep(0, 20_001)).toBe(true);
    expect(isWakeFromSleep(10_000, 3_600_000)).toBe(true);
  });

  it('given focus soon after a probe, should not probe again; other triggers always do', () => {
    expect(triggerProbesNow('focus', null, 0)).toBe(true);
    expect(triggerProbesNow('focus', 1_000, 2_500)).toBe(false);
    expect(triggerProbesNow('foreground', 1_000, 3_000)).toBe(true);
    for (const trigger of ['online', 'network-change', 'wake'] as const) {
      expect(triggerProbesNow(trigger, 1_000, 1_001)).toBe(true);
    }
  });

  it('given a state, should open the gate only while the daemon runs', () => {
    expect(isReachable(RUNNING)).toBe(true);
    expect(isReachable(STOPPED)).toBe(false);
    expect(isReachable({ kind: 'connected', daemon: { kind: 'incompatible', version: 2 } })).toBe(
      false,
    );
    expect(isReachable(NETWORK)).toBe(false);
    expect(isReachable({ kind: 'connecting' })).toBe(false);
    expect(isReachable({ kind: 'disconnected' })).toBe(false);
  });
});

describe('connection log', () => {
  it('given a drop and a recovery, should record the cause, message and time to recover', () => {
    let log: readonly ConnectionLogEntry[] = [];
    log = nextConnectionLog(log, RUNNING, REFUSED, 1_000);
    expect(log).toEqual([{ at: 1_000, cause: 'server_refused', message: REFUSED.reason }]);
    // Down for the same cause: no new entry.
    expect(nextConnectionLog(log, REFUSED, { ...REFUSED, reason: 'again' }, 2_000)).toBe(log);
    // Down for another cause: a new drop.
    log = nextConnectionLog(log, REFUSED, NETWORK, 3_000);
    expect(log.map((entry) => entry.cause)).toEqual(['server_refused', 'network']);
    log = nextConnectionLog(log, NETWORK, RUNNING, 5_500);
    expect(log[1]?.recoveredAfterMs).toBe(2_500);
    expect(log[0]?.recoveredAfterMs).toBeUndefined();
    // Already recovered: nothing changes.
    expect(nextConnectionLog(log, NETWORK, RUNNING, 9_000)).toBe(log);
  });

  it('given a stopped daemon or no network, should log them as drops', () => {
    expect(dropOf(STOPPED)).toMatchObject({ cause: 'daemon_stopped' });
    expect(
      dropOf({ kind: 'offline', reason: 'x', cause: 'other', waitingForNetwork: true }),
    ).toMatchObject({ cause: 'network' });
    expect(dropOf({ kind: 'offline', reason: 'x' })).toEqual({ cause: 'other', message: 'x' });
    expect(dropOf(RUNNING)).toBeNull();
    expect(dropOf({ kind: 'connecting' })).toBeNull();
  });

  it('given a connect after the user disconnected, should not count it as a recovery', () => {
    const log = nextConnectionLog([], RUNNING, REFUSED, 1_000);
    expect(nextConnectionLog(log, { kind: 'connecting' }, RUNNING, 9_000)).toBe(log);
  });

  it('given more than the limit, should keep the newest 50', () => {
    let log: readonly ConnectionLogEntry[] = [];
    for (let i = 0; i < CONNECTION_LOG_LIMIT + 5; i++) {
      log = nextConnectionLog(log, RUNNING, NETWORK, i);
      log = nextConnectionLog(log, NETWORK, RUNNING, i);
    }
    expect(log).toHaveLength(CONNECTION_LOG_LIMIT);
    expect(log[0]?.at).toBe(5);
  });

  it('given durations and causes, should describe them', () => {
    expect(formatRecovery(2_340)).toBe('2.3 s');
    expect(formatRecovery(42_000)).toBe('42 s');
    expect(formatRecovery(250_000)).toBe('4 min 10 s');
    expect(formatRecovery(3_900_000)).toBe('1 h 5 min');
    expect(causeLabel('server_refused')).toBe('Login refused');
    expect(causeLabel('pu_missing')).toBe('PurePoint not installed');
  });
});
