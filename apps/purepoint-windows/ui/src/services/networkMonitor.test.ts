// The device events that reconnect machines (machines.md MACH-016).
import { describe, expect, it } from 'vitest';
import type { NetworkEvent } from '../model/machineConnectionPolicy';
import { BrowserNetworkMonitor, type NetworkEnvironment } from './networkMonitor';

class Target {
  readonly handlers = new Map<string, Set<() => void>>();
  addEventListener(type: string, listener: () => void) {
    const set = this.handlers.get(type) ?? new Set();
    set.add(listener);
    this.handlers.set(type, set);
  }
  removeEventListener(type: string, listener: () => void) {
    this.handlers.get(type)?.delete(listener);
  }
  fire(type: string) {
    for (const listener of this.handlers.get(type) ?? []) listener();
  }
  get count(): number {
    return [...this.handlers.values()].reduce((sum, set) => sum + set.size, 0);
  }
}

function environment() {
  const win = new Target();
  const doc = Object.assign(new Target(), { visibilityState: 'visible' });
  const connection = new Target();
  const nav = { onLine: true, connection };
  const clock = { now: 0 };
  let tick: (() => void) | null = null;
  const env: NetworkEnvironment = {
    window: win,
    document: doc,
    navigator: nav,
    now: () => clock.now,
    setInterval: (callback) => {
      tick = callback;
      return 1;
    },
    clearInterval: () => {
      tick = null;
    },
  };
  return {
    env,
    win,
    doc,
    nav,
    connection,
    clock,
    tick: () => {
      tick?.();
    },
    ticking: () => tick !== null,
  };
}

describe('BrowserNetworkMonitor', () => {
  it('given device events, should report each as a reconnect or an offline', () => {
    const e = environment();
    const monitor = new BrowserNetworkMonitor(e.env);
    const events: NetworkEvent[] = [];
    const stop = monitor.subscribe((event) => events.push(event));
    e.win.fire('offline');
    e.win.fire('online');
    e.win.fire('focus');
    e.connection.fire('change');
    e.doc.fire('visibilitychange');
    e.doc.visibilityState = 'hidden';
    e.doc.fire('visibilitychange');
    expect(events).toEqual([
      { kind: 'offline' },
      { kind: 'trigger', trigger: 'online' },
      { kind: 'trigger', trigger: 'focus' },
      { kind: 'trigger', trigger: 'network-change' },
      { kind: 'trigger', trigger: 'foreground' },
    ]);
    stop();
  });

  it('given a timer tick far later than due, should report a wake from sleep', () => {
    const e = environment();
    const monitor = new BrowserNetworkMonitor(e.env);
    const events: NetworkEvent[] = [];
    const stop = monitor.subscribe((event) => events.push(event));
    e.clock.now = 5_000;
    e.tick();
    expect(events).toEqual([]);
    e.clock.now = 65_000;
    e.tick();
    expect(events).toEqual([{ kind: 'trigger', trigger: 'wake' }]);
    stop();
  });

  it('given a hidden page whose timers are throttled, should not report a wake', () => {
    const e = environment();
    const monitor = new BrowserNetworkMonitor(e.env);
    const events: NetworkEvent[] = [];
    const stop = monitor.subscribe((event) => events.push(event));
    e.doc.visibilityState = 'hidden';
    e.clock.now = 60_000;
    e.tick();
    e.clock.now = 120_000;
    e.tick();
    expect(events).toEqual([]);
    stop();
  });

  it('given its last listener leaving, should stop listening; it reads onLine', () => {
    const e = environment();
    const monitor = new BrowserNetworkMonitor(e.env);
    const first = monitor.subscribe(() => {});
    const second = monitor.subscribe(() => {});
    expect(e.win.count).toBe(3);
    expect(e.ticking()).toBe(true);
    first();
    expect(e.win.count).toBe(3);
    second();
    expect(e.win.count + e.doc.count + e.connection.count).toBe(0);
    expect(e.ticking()).toBe(false);
    expect(monitor.isOnline).toBe(true);
    e.nav.onLine = false;
    expect(monitor.isOnline).toBe(false);
  });

  it('given no browser, should report online and nothing else', () => {
    const monitor = new BrowserNetworkMonitor(null);
    expect(monitor.isOnline).toBe(true);
    monitor.subscribe(() => {})();
  });
});
