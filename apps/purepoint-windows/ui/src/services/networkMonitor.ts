// The device events that reconnect machines at once (machines.md MACH-016): coming online, a
// network change (`navigator.connection`, which WebView2 has as Chromium does), the window
// returning to the foreground or gaining focus, and waking from sleep, which no web event reports:
// a timer that fires far later than it was due means the device slept. Going offline is reported
// too, so machines wait for the network instead of trying.
//
// One monitor serves every machine; it listens only while something subscribes. What each signal
// means is `networkEventFor` (model/machineConnectionPolicy.ts).

import {
  type DeviceSignal,
  type NetworkEvent,
  WAKE_CHECK_INTERVAL_MS,
  isWakeFromSleep,
  networkEventFor,
} from '../model/machineConnectionPolicy';

/** What `MachineConnection` asks of the network. */
export interface NetworkMonitor {
  /** False only when the browser knows there is no network (`navigator.onLine`). */
  readonly isOnline: boolean;
  /** Listen for events; returns the function that stops listening. */
  subscribe(listener: (event: NetworkEvent) => void): () => void;
}

interface Listenable {
  addEventListener(type: string, listener: () => void): void;
  removeEventListener(type: string, listener: () => void): void;
}

/** The browser surface the monitor uses (tests stand in). */
export interface NetworkEnvironment {
  readonly window: Listenable;
  readonly document: Listenable & { readonly visibilityState: string };
  readonly navigator: { readonly onLine: boolean; readonly connection?: Listenable };
  now(): number;
  setInterval(callback: () => void, ms: number): unknown;
  clearInterval(handle: unknown): void;
}

function browserEnvironment(): NetworkEnvironment | null {
  if (typeof window === 'undefined' || typeof document === 'undefined') return null;
  const nav = navigator as Navigator & { readonly connection?: Listenable };
  return {
    window,
    document,
    navigator: nav,
    now: () => Date.now(),
    setInterval: (callback, ms) => setInterval(callback, ms),
    clearInterval: (handle) => {
      clearInterval(handle as ReturnType<typeof setInterval>);
    },
  };
}

export class BrowserNetworkMonitor implements NetworkMonitor {
  private readonly env: NetworkEnvironment | null;
  private readonly listeners = new Set<(event: NetworkEvent) => void>();
  private stop: (() => void) | null = null;

  constructor(env: NetworkEnvironment | null = browserEnvironment()) {
    this.env = env;
  }

  get isOnline(): boolean {
    return this.env?.navigator.onLine ?? true;
  }

  subscribe(listener: (event: NetworkEvent) => void): () => void {
    this.listeners.add(listener);
    if (this.stop === null) this.start();
    return () => {
      this.listeners.delete(listener);
      if (this.listeners.size === 0) {
        this.stop?.();
        this.stop = null;
      }
    };
  }

  private emit(signal: DeviceSignal): void {
    const event = networkEventFor(signal, this.env?.document.visibilityState !== 'hidden');
    if (event === null) return;
    for (const listener of [...this.listeners]) listener(event);
  }

  private start(): void {
    const env = this.env;
    if (env === null) {
      this.stop = () => {};
      return;
    }
    const on = (target: Listenable, type: string, signal: DeviceSignal) => {
      const handler = () => {
        this.emit(signal);
      };
      target.addEventListener(type, handler);
      return () => {
        target.removeEventListener(type, handler);
      };
    };
    const stops = [
      on(env.window, 'online', 'online'),
      on(env.window, 'offline', 'offline'),
      on(env.window, 'focus', 'focus'),
      on(env.document, 'visibilitychange', 'visibility'),
    ];
    if (env.navigator.connection !== undefined) {
      stops.push(on(env.navigator.connection, 'change', 'connection-change'));
    }
    let lastTick = env.now();
    const timer = env.setInterval(() => {
      const now = env.now();
      // A hidden page's timers are throttled (Chromium aligns them to once a minute after five
      // minutes hidden), so a late tick there is not a wake; returning to view, `online` and
      // network changes still report one.
      const slept = env.document.visibilityState !== 'hidden' && isWakeFromSleep(lastTick, now);
      lastTick = now;
      if (slept) this.emit('wake');
    }, WAKE_CHECK_INTERVAL_MS);
    this.stop = () => {
      env.clearInterval(timer);
      for (const stop of stops) stop();
    };
  }
}

let shared: BrowserNetworkMonitor | null = null;

/** The app's monitor, made on first use. */
export function sharedNetworkMonitor(): NetworkMonitor {
  shared ??= new BrowserNetworkMonitor();
  return shared;
}
