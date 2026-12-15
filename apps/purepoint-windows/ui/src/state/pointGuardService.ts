// Port of apps/purepoint-macos/purepoint-macos/State/PointGuardServiceModel.swift (WIN-9.3).
//
// The setup side of Point Guard: providers and sign-in, model choice and the working folder, all
// as owner admin requests to the app-owned bridge. Phones and tablets are mesh devices (C46);
// LANP phone pairing and paired devices are gone (C47).
// The process side (launch, readiness, stop, the Quit wait) lives in the backend
// (`src-tauri/src/pointguard/service.rs`); this state mirrors its `pointguard-state`
// snapshots and resets everything tied to a run when the owned runtime exits, as the
// Swift `ownedRuntimeExited` does.
//
// Shape (DEC-14): published values live in a Zustand store (`pointGuard.store`). The Swift
// `chat` binding becomes `onConnection` / `onDisconnect` hooks for the chat (WIN-9.4).
// Windows wording: "this PC" where the Mac says "this Mac".
//
// "Allow phones on this network" (LANP-7, `PointGuardPhoneNetwork.swift`): the backend saves it
// and passes it to each launch (`src-tauri/src/pointguard/phone_network.rs`); its snapshot says
// what the owned child was launched with, which decides whether a change needs a restart.

import { createStore, type StoreApi } from 'zustand/vanilla';
import {
  pointGuardBackend,
  type JsonObject,
  type JsonValue,
  type PointGuardBackend,
  type PointGuardChatConnection,
  type PointGuardLayout,
  type PointGuardSnapshot,
} from '../services/pointguard';

export interface PointGuardServiceFields {
  readonly phase: string;
  readonly error: string | null;
  readonly ready: boolean;
  readonly running: boolean;
  readonly layout: PointGuardLayout | null;
  readonly providers: readonly JsonValue[];
  readonly auth: JsonValue;
  readonly restartRequired: boolean;
  /** A saved "Allow phones on this network" the running bridge has not picked up yet. */
  readonly lanRestartPending: boolean;
  readonly hasPendingAuthCleanup: boolean;
  readonly cwd: string;
  /** The owned Pi process's folder; a saved configuration change applies only after restart. */
  readonly activeCwd: string;
  readonly selectedProvider: string;
  readonly selectedModel: string;
  readonly remoteRecovery: string | null;
  readonly remoteEndpoint: string | null;
  /** This PC's name as the bridge reports it (`hostLabel`), once ready. */
  readonly hostLabel: string | null;
  /** "Allow phones on this network" (LANP-7). Read at each launch of the bridge. */
  readonly allowsLAN: boolean;
}

const INITIAL: PointGuardServiceFields = {
  phase: 'Stopped',
  error: null,
  ready: false,
  running: false,
  layout: null,
  providers: [],
  auth: null,
  restartRequired: false,
  lanRestartPending: false,
  hasPendingAuthCleanup: false,
  cwd: '',
  activeCwd: '',
  selectedProvider: '',
  selectedModel: '',
  remoteRecovery: null,
  remoteEndpoint: null,
  hostLabel: null,
  allowsLAN: true,
};

// MARK: - JSON access (the Swift PiJSONValue subscripts)

/** `value[key]`, or null when `value` is not an object or has no such key. */
export function field(value: JsonValue | undefined, key: string): JsonValue {
  if (value !== null && value !== undefined && typeof value === 'object' && !Array.isArray(value))
    return value[key] ?? null;
  return null;
}

/** The string, or null. */
export function text(value: JsonValue | undefined): string | null {
  return typeof value === 'string' ? value : null;
}

/** The array's elements, or none. */
export function values(value: JsonValue | undefined): JsonValue[] {
  return Array.isArray(value) ? value : [];
}

function describeError(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return String(error);
}

// MARK: - Phone network (the Swift PointGuardPhoneNetwork)

/**
 * Whether changing the setting to `allowed` needs a restart: only when a launch already passed a
 * different value to the bridge (null: no launch has read it yet).
 */
export function lanNeedsRestart(launched: boolean | null, allowed: boolean): boolean {
  return launched !== null && launched !== allowed;
}

// MARK: - The state

export interface PointGuardServiceOptions {
  backend?: PointGuardBackend;
  /** Replaces admin requests (the Swift `requestOverride`, for previews and tests). */
  requestOverride?: (operation: string, fields: JsonObject) => Promise<JsonValue>;
  remoteEndpoint?: string | null;
  /** The sign-in status poll interval. */
  sleep?: (ms: number) => Promise<void>;
  /** The chat binding: called with the local chat endpoint once ready. */
  onConnection?: (connection: PointGuardChatConnection) => void;
  /** The chat binding: called when the owned runtime is gone. */
  onDisconnect?: () => void;
}

const defaultSleep = (ms: number) =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, ms);
  });

/** Owns only the bridge this app launched; descriptors never authorize process adoption. */
export class PointGuardServiceState {
  readonly store: StoreApi<PointGuardServiceFields>;
  private readonly backend: PointGuardBackend;
  private readonly requestOverride: PointGuardServiceOptions['requestOverride'];
  private readonly sleep: (ms: number) => Promise<void>;
  private readonly onConnection: PointGuardServiceOptions['onConnection'];
  private readonly onDisconnect: PointGuardServiceOptions['onDisconnect'];
  private runtimeGeneration = 0;
  private refreshSequence = 0;
  private authGeneration = 0;
  private activeAttemptId: string | null = null;
  private readonly pendingAuthCleanup = new Set<string>();
  private launchCwd: string | null = null;
  private snapshot: PointGuardSnapshot | null = null;
  private unlisten: (() => void) | null = null;
  /**
   * Apply and restart is needed for new credentials or folder (`settingsRestartRequired`), or a
   * LAN setting the running bridge has not picked up (`lanRestartPending`). `restartRequired` is
   * derived from both, so reverting the LAN setting clears only its own reason.
   */
  private settingsRestartRequired = false;
  private lanRestartPending = false;

  constructor(options: PointGuardServiceOptions = {}) {
    this.backend = options.backend ?? pointGuardBackend;
    this.requestOverride = options.requestOverride;
    this.sleep = options.sleep ?? defaultSleep;
    this.onConnection = options.onConnection;
    this.onDisconnect = options.onDisconnect;
    this.store = createStore<PointGuardServiceFields>()(() => ({
      ...INITIAL,
      remoteEndpoint: options.remoteEndpoint ?? null,
    }));
  }

  private get s(): PointGuardServiceFields {
    return this.store.getState();
  }
  private set(patch: Partial<PointGuardServiceFields>): void {
    this.store.setState(patch);
  }
  private setRestartReasons(reasons: { settings?: boolean; lan?: boolean }): void {
    if (reasons.settings !== undefined) this.settingsRestartRequired = reasons.settings;
    if (reasons.lan !== undefined) this.lanRestartPending = reasons.lan;
    this.set({
      restartRequired: this.settingsRestartRequired || this.lanRestartPending,
      lanRestartPending: this.lanRestartPending,
    });
  }

  get phase(): string {
    return this.s.phase;
  }
  get error(): string | null {
    return this.s.error;
  }
  set error(value: string | null) {
    this.set({ error: value });
  }
  get ready(): boolean {
    return this.s.ready;
  }

  /** Follow the backend's snapshots; resolves once the current one is applied. */
  async attach(): Promise<void> {
    if (!this.unlisten) {
      this.unlisten = await this.backend.onState((snapshot) => {
        this.apply(snapshot);
      });
    }
    this.apply(await this.backend.status());
  }

  detach(): void {
    this.unlisten?.();
    this.unlisten = null;
  }

  /** Mirror one backend snapshot; a new or ended run resets the run's state. */
  apply(snapshot: PointGuardSnapshot): void {
    const previous = this.snapshot;
    this.snapshot = snapshot;
    const ended =
      previous !== null &&
      previous.instanceId !== null &&
      previous.instanceId !== snapshot.instanceId;
    if (ended || (previous?.ready === true && !snapshot.ready)) this.ownedRuntimeExited();
    this.set({
      phase: snapshot.phase,
      ready: snapshot.ready,
      running: snapshot.running,
      layout: snapshot.layout,
      allowsLAN: snapshot.allowsLan,
      ...(snapshot.error !== (previous?.error ?? null) ? { error: snapshot.error } : {}),
      ...(snapshot.ready ? { remoteEndpoint: snapshot.remoteEndpoint } : {}),
    });
    // A running child says which LAN setting it launched with, so the LAN reason follows it: a
    // launch that read the saved value (a restart, or the backend's own restart after a crash)
    // clears it, and a change saved after that launch read the old value keeps it.
    if (snapshot.running && snapshot.launchedAllowsLan !== null) {
      const pending = lanNeedsRestart(snapshot.launchedAllowsLan, snapshot.allowsLan);
      if (pending !== this.lanRestartPending) this.setRestartReasons({ lan: pending });
    }
    if (snapshot.ready && previous?.ready !== true) void this.becameReady();
  }

  private async becameReady(): Promise<void> {
    const generation = this.runtimeGeneration;
    this.launchCwd = null;
    if (this.onConnection) {
      try {
        const connection = await this.backend.chatConnection();
        if (generation === this.runtimeGeneration) this.onConnection(connection);
      } catch (error) {
        this.error = describeError(error);
      }
    }
    await this.refresh();
  }

  /** Start (or Retry) the owned runtime; a folder chosen while stopped applies to this launch. */
  async start(): Promise<void> {
    try {
      await this.backend.start(this.launchCwd ?? undefined);
    } catch (error) {
      this.error = describeError(error);
    }
  }

  async request(operation: string, fields: JsonObject = {}): Promise<JsonValue> {
    if (this.requestOverride) return this.requestOverride(operation, fields);
    if (!this.s.ready) throw new Error('Start Point Guard before changing setup.');
    try {
      return await this.backend.request(operation, fields);
    } catch (error) {
      throw new Error(describeError(error), { cause: error });
    }
  }

  async refresh(): Promise<void> {
    const generation = this.runtimeGeneration;
    // Overlapping refreshes (the Devices timer) can finish out of order; only the latest writes.
    const sequence = ++this.refreshSequence;
    const current = () =>
      generation === this.runtimeGeneration && sequence === this.refreshSequence;
    try {
      const status = await this.request('status');
      if (!current()) return;
      const activeCwd = text(field(status, 'cwd')) ?? '';
      const recovery = field(status, 'remoteRecovery');
      const remoteRecovery = [text(field(recovery, 'message')), text(field(recovery, 'recovery'))]
        .filter((part): part is string => part !== null)
        .join(' ');
      this.set({
        activeCwd,
        cwd: activeCwd,
        remoteRecovery: remoteRecovery === '' ? null : remoteRecovery,
        hostLabel: text(field(status, 'hostLabel')),
        selectedProvider: text(field(status, 'provider')) ?? '',
        selectedModel: text(field(status, 'model')) ?? '',
      });
      const providers = values(field(await this.request('providers'), 'providers'));
      if (!current()) return;
      this.set({ providers });
    } catch (error) {
      if (current()) this.error = describeError(error);
    }
  }

  get authMessage(): string | null {
    const auth = this.s.auth;
    const name = text(field(auth, 'providerName')) ?? 'your provider';
    const status = text(field(auth, 'status'));
    switch (status) {
      case 'pending':
        return `Signing in to ${name}… Complete the provider’s instructions below.`;
      case 'complete':
        return text(field(auth, 'type')) === 'oauth'
          ? `Signed in to ${name}.`
          : `Credentials saved for ${name}.`;
      case 'canceled':
      case 'cancelled':
        return 'Sign-in canceled. Try again when you’re ready.';
      case 'expired':
        return 'Sign-in expired. Start a new sign-in to try again.';
      case 'failed':
        return 'Sign-in failed. Start a new sign-in to try again.';
      case null:
        return null;
      default:
        return 'Sign-in could not be confirmed. Start a new sign-in to try again.';
    }
  }

  async login(provider: string, type: string): Promise<void> {
    const generation = ++this.authGeneration;
    const lifetime = this.runtimeGeneration;
    this.error = null;
    try {
      if (this.activeAttemptId !== null) this.pendingAuthCleanup.add(this.activeAttemptId);
      if (!(await this.retryAuthCleanup()) || generation !== this.authGeneration) return;
      this.activeAttemptId = null;
      const match = this.s.providers.find((p) => text(field(p, 'id')) === provider);
      const name = text(field(match, 'name')) ?? provider;
      const identity: JsonObject = { provider, providerName: name, type };
      this.set({ auth: { ...identity, status: 'pending' } });
      const result = await this.request('auth.start', { provider, type });
      if (lifetime !== this.runtimeGeneration) return;
      const id = text(field(result, 'attemptId'));
      if (id === null) throw new Error('Provider login did not start.');
      if (generation !== this.authGeneration) {
        this.pendingAuthCleanup.add(id);
        await this.retryAuthCleanup();
        return;
      }
      this.activeAttemptId = id;
      void this.pollAuth(id, identity, generation);
    } catch (error) {
      if (generation === this.authGeneration) {
        this.error = describeError(error);
        if (this.activeAttemptId === null) this.set({ auth: null });
      }
    }
  }

  private async pollAuth(id: string, identity: JsonObject, generation: number): Promise<void> {
    try {
      while (generation === this.authGeneration) {
        const status = await this.request('auth.status', { attemptId: id });
        if (generation !== this.authGeneration) return;
        const display: JsonObject = { ...identity };
        for (const key of ['status', 'attemptId', 'error']) display[key] = field(status, key);
        const state = text(field(status, 'status'));
        if (state === 'pending') {
          display.events = field(status, 'events');
          display.prompt = field(status, 'prompt');
        }
        this.set({ auth: display });
        if (state !== 'pending') {
          this.activeAttemptId = null;
          if (state === 'complete') {
            this.setRestartReasons({ settings: true });
            await this.refresh();
          }
          return;
        }
        await this.sleep(500);
      }
    } catch (error) {
      if (generation === this.authGeneration) this.error = describeError(error);
    }
  }

  async respond(value: string): Promise<void> {
    const auth = this.s.auth;
    const id = text(field(auth, 'attemptId'));
    const promptId = text(field(field(auth, 'prompt'), 'id'));
    if (id === null || promptId === null) return;
    try {
      await this.request('auth.respond', { attemptId: id, promptId, value });
    } catch (error) {
      this.error = describeError(error);
    }
  }

  /** Cleanup IDs remain owned until an explicit successful server receipt. */
  async retryAuthCleanup(): Promise<boolean> {
    const lifetime = this.runtimeGeneration;
    for (const id of [...this.pendingAuthCleanup].sort()) {
      try {
        await this.request('auth.cancel', { attemptId: id });
        if (lifetime !== this.runtimeGeneration) return false;
        this.pendingAuthCleanup.delete(id);
      } catch {
        if (lifetime !== this.runtimeGeneration) return false;
        this.set({
          hasPendingAuthCleanup: true,
          error:
            'Login cancellation could not be confirmed. Retry pending cancellations when Point Guard is reachable.',
        });
        return false;
      }
    }
    const pending = this.pendingAuthCleanup.size > 0;
    this.set({ hasPendingAuthCleanup: pending });
    return !pending;
  }

  async cancelLogin(): Promise<void> {
    const auth = this.s.auth;
    if (
      this.activeAttemptId === null &&
      text(field(auth, 'status')) !== 'pending' &&
      !this.s.hasPendingAuthCleanup
    )
      return;
    const generation = ++this.authGeneration;
    if (this.activeAttemptId !== null) this.pendingAuthCleanup.add(this.activeAttemptId);
    if (!(await this.retryAuthCleanup()) || generation !== this.authGeneration) return;
    this.activeAttemptId = null;
    this.set({
      auth: {
        status: 'canceled',
        provider: field(auth, 'provider'),
        providerName: field(auth, 'providerName'),
        type: field(auth, 'type'),
      },
    });
  }

  async selectModel(provider: string, model: string): Promise<void> {
    try {
      await this.request('model.select', { provider, model });
      await this.refresh();
    } catch (error) {
      this.error = describeError(error);
    }
  }

  async configure(cwd: string): Promise<void> {
    try {
      const folder = await this.backend.validateFolder(cwd);
      if (this.s.ready) {
        await this.request('runtime.configure', { cwd: folder });
        this.launchCwd = null;
        this.setRestartReasons({ settings: true });
      } else {
        // Explicit recovery override is passed to the next owned launch;
        // the runtime still validates schema/lock/private state before saving.
        this.launchCwd = folder;
        this.set({ phase: 'Folder selected · Start / Retry' });
      }
      this.set({ cwd: folder });
    } catch (error) {
      this.error = describeError(error);
    }
  }

  /**
   * Saves "Allow phones on this network" and applies it: a running, idle service restarts now;
   * a busy or starting one asks for Apply and restart; a stopped one uses it next start.
   */
  async setAllowsLAN(allowed: boolean, chatBusy = false): Promise<void> {
    if (allowed === this.s.allowsLAN) return;
    try {
      await this.backend.setAllowsLAN(allowed);
    } catch (error) {
      this.error = describeError(error);
      return;
    }
    this.set({ allowsLAN: allowed });
    // No child yet: a launch that has not read the setting will use the new value.
    const launched = this.snapshot?.running === true ? this.snapshot.launchedAllowsLan : null;
    if (!lanNeedsRestart(launched, allowed)) {
      this.setRestartReasons({ lan: false });
      return;
    }
    // Pending until a restart succeeds (`restart` clears it), so a failed automatic restart
    // still offers Apply and restart.
    this.setRestartReasons({ lan: true });
    if (!this.s.ready || chatBusy) return;
    await this.restart(chatBusy);
  }

  /** Restart to apply saved changes; refused while the chat is busy (the Swift `chat.busy`). */
  async restart(chatBusy = false): Promise<void> {
    if (chatBusy) {
      this.error = 'Wait for Point Guard to finish or Stop this run before restarting.';
      return;
    }
    try {
      await this.backend.restart(this.launchCwd ?? undefined);
      // The LAN reason follows the new child's snapshot (`apply`): a change saved while this
      // restart was in flight stays pending.
      this.setRestartReasons({ settings: false });
    } catch (error) {
      this.error = describeError(error);
    }
  }

  async stop(): Promise<void> {
    try {
      await this.backend.stop();
    } catch (error) {
      this.error = describeError(error);
    }
  }

  /** Only the exact owned child exit invalidates its ephemeral provider IDs. */
  private ownedRuntimeExited(): void {
    this.runtimeGeneration++;
    this.authGeneration++;
    this.activeAttemptId = null;
    this.pendingAuthCleanup.clear();
    this.set({
      activeCwd: '',
      remoteRecovery: null,
      auth: null,
      hasPendingAuthCleanup: false,
    });
    this.onDisconnect?.();
  }
}
