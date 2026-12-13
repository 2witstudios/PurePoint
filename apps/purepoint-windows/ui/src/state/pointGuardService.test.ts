// PointGuardServiceState (WIN-9.3): the setup side of PointGuardServiceModel.swift against a
// fake backend. The process side (launch, readiness, stop, Quit) is tested in Rust.
import { describe, expect, it, vi } from 'vitest';
import type {
  JsonObject,
  JsonValue,
  PointGuardBackend,
  PointGuardSnapshot,
} from '../services/pointguard';
import {
  lanNeedsRestart,
  phoneAccessLevel,
  phoneAccessSteps,
  phoneAccessSummary,
  phoneReachabilityMessage,
  PointGuardServiceState,
} from './pointGuardService';

const STOPPED: PointGuardSnapshot = {
  phase: 'Stopped',
  error: null,
  ready: false,
  running: false,
  instanceId: null,
  remoteEndpoint: null,
  layout: null,
  restarts: 0,
  allowsLan: true,
  launchedAllowsLan: null,
};

function ready(instanceId = 'run-1', remoteEndpoint: string | null = null): PointGuardSnapshot {
  return {
    ...STOPPED,
    phase: 'Point Guard ready',
    ready: true,
    running: true,
    instanceId,
    remoteEndpoint,
    layout: 'bundled',
    launchedAllowsLan: true,
  };
}

type Handler = (operation: string, fields: JsonObject) => JsonValue | Promise<JsonValue>;

function fakeBackend(handler: Handler) {
  const sent: { operation: string; fields: JsonObject }[] = [];
  let emit: (snapshot: PointGuardSnapshot) => void = () => {};
  const mocks = {
    start: vi.fn((cwd?: string) => Promise.resolve(cwd).then(() => undefined)),
    restart: vi.fn((cwd?: string) => Promise.resolve(cwd).then(() => undefined)),
    setAllowsLAN: vi.fn((allowed: boolean) => Promise.resolve(allowed).then(() => undefined)),
    request: vi.fn(async (operation: string, fields: JsonObject = {}) => {
      sent.push({ operation, fields });
      return handler(operation, fields);
    }),
  };
  const backend: PointGuardBackend = {
    status: () => Promise.resolve(STOPPED),
    start: mocks.start,
    stop: () => Promise.resolve(),
    restart: mocks.restart,
    request: mocks.request,
    setAllowsLAN: mocks.setAllowsLAN,
    chatConnection: vi.fn(() =>
      Promise.resolve({ endpoint: 'ws://127.0.0.1:1/v1', clientId: 'c' }),
    ),
    validateFolder: vi.fn((path: string) =>
      path.startsWith('C:\\')
        ? Promise.resolve(path)
        : Promise.reject(
            new Error('Choose an existing working folder before starting Point Guard.'),
          ),
    ),
    onState: vi.fn((handler: (snapshot: PointGuardSnapshot) => void) => {
      emit = handler;
      return Promise.resolve(() => {});
    }),
  };
  return {
    backend,
    mocks,
    sent,
    emit: (snapshot: PointGuardSnapshot) => {
      emit(snapshot);
    },
  };
}

const STATUS = {
  cwd: 'C:\\work',
  provider: 'anthropic',
  model: 'm1',
  remoteRecovery: { message: 'Connect Tailscale.', recovery: 'Then restart.' },
};

function standard(extra: Handler = () => ({})): Handler {
  return (operation, fields) => {
    switch (operation) {
      case 'status':
        return STATUS;
      case 'providers':
        return { providers: [{ id: 'anthropic', name: 'Anthropic' }] };
      case 'devices.list':
        return { devices: [{ deviceId: 'd1', terminals: 'view', workspaceManagement: true }] };
      default:
        return extra(operation, fields);
    }
  };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

async function readyState(handler: Handler, options = {}) {
  const fake = fakeBackend(handler);
  const connections: unknown[] = [];
  let disconnects = 0;
  const state = new PointGuardServiceState({
    backend: fake.backend,
    sleep: () => Promise.resolve(),
    onConnection: (c) => connections.push(c),
    onDisconnect: () => disconnects++,
    ...options,
  });
  await state.attach();
  fake.emit(ready('run-1', 'wss://100.100.1.2:8787/v1'));
  await flush();
  await flush();
  return { state, fake, connections, disconnects: () => disconnects };
}

describe('PointGuardPhoneAccess', () => {
  it('maps stored grants to one level', () => {
    expect(phoneAccessLevel('control', true)).toBe('full');
    expect(phoneAccessLevel('control', false)).toBe('terminals');
    expect(phoneAccessLevel('view', true)).toBe('view');
    expect(phoneAccessLevel('nope', false)).toBe('off');
  });

  it('orders writes so workspace management never outlives Control', () => {
    expect(phoneAccessSteps('control', true, 'view')).toEqual([
      { kind: 'workspaceManagement', allowed: false },
      { kind: 'terminals', terminals: 'view' },
    ]);
    expect(phoneAccessSteps('off', false, 'full')).toEqual([
      { kind: 'terminals', terminals: 'control' },
      { kind: 'workspaceManagement', allowed: true },
    ]);
    // A legacy management grant hidden under View is still cleared.
    expect(phoneAccessSteps('view', true, 'view')).toEqual([
      { kind: 'workspaceManagement', allowed: false },
    ]);
    expect(phoneAccessSteps('control', true, 'full')).toEqual([]);
  });

  it('describes grants for this PC', () => {
    expect(phoneAccessSummary('control', true)).toContain('on this PC');
    expect(phoneAccessSummary('off', false)).toBe(
      'No access to agents, terminals or Point Guard chat.',
    );
  });
});

// DevicesTests.swift (PointGuardPhoneNetwork): restart and reachability rules.
describe('PointGuardPhoneNetwork', () => {
  it('testChangingAllowPhonesRestartsOnlyWhenTheRunningLaunchUsedTheOtherValue', () => {
    expect(lanNeedsRestart(null, false)).toBe(false);
    expect(lanNeedsRestart(true, true)).toBe(false);
    expect(lanNeedsRestart(true, false)).toBe(true);
    expect(lanNeedsRestart(false, true)).toBe(true);
  });

  it('testReachabilityMentionsTailscaleOnlyWhenTailnetOnly', () => {
    const base = { ready: true, endpoints: [] as string[], recovery: null, allowsLAN: true };
    expect(phoneReachabilityMessage({ ...base, ready: false })).toBeNull();
    expect(
      phoneReachabilityMessage({ ...base, endpoints: ['wss://192.168.1.20:8787/v1'] }),
    ).toBeNull();
    expect(phoneReachabilityMessage({ ...base, recovery: 'Port busy. Restart.' })).toBe(
      'Port busy. Restart.',
    );
    expect(phoneReachabilityMessage(base)).toContain('No Wi-Fi or wired network address');
    expect(phoneReachabilityMessage(base)).not.toContain('Mac');
    const off = phoneReachabilityMessage({ ...base, allowsLAN: false });
    expect(off).toContain('Phones on this network are turned off');
    expect(off).toContain('Tailscale');
  });
});

describe('PointGuardServiceState', () => {
  it('mirrors backend snapshots and refreshes once ready', async () => {
    const { state, fake, connections } = await readyState(standard());
    const s = state.store.getState();
    expect(s.phase).toBe('Point Guard ready');
    expect(s.ready).toBe(true);
    expect(s.layout).toBe('bundled');
    expect(s.activeCwd).toBe('C:\\work');
    expect(s.cwd).toBe('C:\\work');
    expect(s.selectedProvider).toBe('anthropic');
    expect(s.selectedModel).toBe('m1');
    expect(s.remoteRecovery).toBe('Connect Tailscale. Then restart.');
    expect(s.remoteEndpoint).toBe('wss://100.100.1.2:8787/v1');
    expect(s.providers).toHaveLength(1);
    expect(s.devices).toHaveLength(1);
    expect(connections).toEqual([{ endpoint: 'ws://127.0.0.1:1/v1', clientId: 'c' }]);
    expect(fake.sent.map((r) => r.operation)).toEqual(['status', 'providers', 'devices.list']);
  });

  it('shows backend errors and refuses requests while stopped', async () => {
    const fake = fakeBackend(standard());
    const state = new PointGuardServiceState({ backend: fake.backend });
    await state.attach();
    fake.emit({ ...STOPPED, phase: 'Setup needs attention', error: 'Reinstall PurePoint.' });
    expect(state.error).toBe('Reinstall PurePoint.');
    expect(state.phase).toBe('Setup needs attention');
    await expect(state.request('status')).rejects.toThrow(
      'Start Point Guard before changing setup.',
    );
    expect(fake.mocks.request).not.toHaveBeenCalled();
  });

  it('signs in and polls until complete, then requires a restart', async () => {
    let polls = 0;
    const { state, fake } = await readyState(
      standard((operation) => {
        if (operation === 'auth.start') return { attemptId: 'a1' };
        if (operation === 'auth.status')
          return ++polls < 2
            ? { status: 'pending', attemptId: 'a1', prompt: { id: 'p1', message: 'Paste' } }
            : { status: 'complete', attemptId: 'a1' };
        return {};
      }),
    );
    await state.login('anthropic', 'oauth');
    expect(state.authMessage).toMatch(/^Signing in to Anthropic/);
    await vi.waitFor(() => {
      expect(state.store.getState().restartRequired).toBe(true);
    });
    expect(state.authMessage).toBe('Signed in to Anthropic.');
    expect(fake.sent.filter((r) => r.operation === 'auth.status')).toHaveLength(2);
  });

  it('keeps cancellations owned until the server confirms them', async () => {
    let failCancel = true;
    const { state, fake } = await readyState(
      standard((operation) => {
        if (operation === 'auth.start') return { attemptId: 'a1' };
        if (operation === 'auth.status') return new Promise<JsonValue>(() => {});
        if (operation === 'auth.cancel' && failCancel) throw new Error('unreachable');
        return {};
      }),
    );
    await state.login('anthropic', 'api');
    await state.cancelLogin();
    expect(state.store.getState().hasPendingAuthCleanup).toBe(true);
    expect(state.error).toMatch(/^Login cancellation could not be confirmed/);
    failCancel = false;
    await state.cancelLogin();
    expect(state.store.getState().hasPendingAuthCleanup).toBe(false);
    expect(state.authMessage).toBe('Sign-in canceled. Try again when you’re ready.');
    expect(fake.sent.filter((r) => r.operation === 'auth.cancel')).toHaveLength(2);
  });

  it('pairs a phone only on the actual tailnet endpoint and revokes a replaced code', async () => {
    let n = 0;
    const { state, fake } = await readyState(
      standard((operation) => {
        if (operation === 'pairing.create') return { enrollmentId: `e${String(++n)}`, code: 'x' };
        if (operation === 'pairing.status') return { status: 'consumed' };
        return {};
      }),
    );
    await state.createPairingCode();
    expect(state.store.getState().enrollmentStatus).toBe('pending');
    expect(fake.sent.at(-1)).toEqual({
      operation: 'pairing.create',
      fields: {},
    });
    await state.createPairingCode();
    expect(fake.sent.map((r) => r.operation)).toContain('pairing.revoke');
    await state.refreshEnrollment();
    expect(state.store.getState().enrollmentStatus).toBe('consumed');
    await state.closeEnrollment();
    expect(state.store.getState().enrollment).toBeNull();
  });

  it('given a pairing code, should poll its status only until it expires', async () => {
    let clock = 1_000_000;
    const { state, fake } = await readyState(
      standard((operation) => {
        if (operation === 'pairing.create')
          return { enrollmentId: 'e1', code: 'x', expiresAt: clock + 2500 };
        if (operation === 'pairing.status') {
          clock += 1000;
          return { status: 'pending' };
        }
        return {};
      }),
    );
    await state.createPairingCode();
    await state.pollEnrollment(
      () => false,
      0,
      () => clock,
    );
    // Asked at +0, +1000 and +2000 (each answer moves the clock on); then the code has expired.
    expect(fake.sent.filter((r) => r.operation === 'pairing.status')).toHaveLength(3);
    expect(state.store.getState().enrollmentStatus).toBe('pending');
    const before = fake.sent.length;
    await state.pollEnrollment(
      () => false,
      0,
      () => clock,
    );
    expect(fake.sent.length).toBe(before);
  });

  it('given a cancelled or consumed poll, should stop asking', async () => {
    const { state, fake } = await readyState(
      standard((operation) => {
        if (operation === 'pairing.create')
          return { enrollmentId: 'e1', code: 'x', expiresAt: Date.now() + 60_000 };
        if (operation === 'pairing.status') return { status: 'consumed' };
        return {};
      }),
    );
    await state.createPairingCode();
    await state.pollEnrollment(() => true, 0);
    expect(fake.sent.filter((r) => r.operation === 'pairing.status')).toHaveLength(0);
    await state.pollEnrollment(() => false, 0);
    expect(fake.sent.filter((r) => r.operation === 'pairing.status')).toHaveLength(1);
    expect(state.store.getState().enrollmentStatus).toBe('consumed');
  });

  it('lets the runtime choose the routes even before an address is advertised', async () => {
    const fake = fakeBackend(standard());
    const state = new PointGuardServiceState({ backend: fake.backend });
    await state.attach();
    fake.emit(ready('run-1', null));
    await state.createPairingCode();
    expect(fake.sent.find((r) => r.operation === 'pairing.create')).toEqual({
      operation: 'pairing.create',
      fields: {},
    });
  });

  it('changes device access in order and holds the row while it runs', async () => {
    const { state, fake } = await readyState(standard());
    const pending = state.setAccess('d1', 'full');
    expect(state.store.getState().deviceUpdates.has('d1')).toBe(true);
    await state.setAccess('d1', 'off'); // ignored while d1 is updating
    await pending;
    expect(state.store.getState().deviceUpdates.has('d1')).toBe(false);
    const writes = fake.sent.filter(
      (r) => r.operation.startsWith('devices.') && r.operation !== 'devices.list',
    );
    expect(writes).toEqual([
      { operation: 'devices.terminals', fields: { deviceId: 'd1', terminals: 'control' } },
    ]);
    await state.revokeDevice('d1');
    expect(fake.sent.some((r) => r.operation === 'devices.revoke')).toBe(true);
  });

  it('applies a folder now when ready and to the next launch when stopped', async () => {
    const { state, fake } = await readyState(standard());
    await state.configure('C:\\other');
    expect(fake.sent.at(-1)).toEqual({
      operation: 'runtime.configure',
      fields: { cwd: 'C:\\other' },
    });
    expect(state.store.getState().restartRequired).toBe(true);

    const stopped = fakeBackend(standard());
    const later = new PointGuardServiceState({ backend: stopped.backend });
    await later.attach();
    await later.configure('relative');
    expect(later.error).toBe('Choose an existing working folder before starting Point Guard.');
    await later.configure('C:\\recovery');
    expect(later.phase).toBe('Folder selected · Start / Retry');
    await later.start();
    expect(stopped.mocks.start).toHaveBeenCalledWith('C:\\recovery');
  });

  it('resets the run state when the owned runtime exits or is replaced', async () => {
    const { state, fake, disconnects } = await readyState(
      standard((operation) => (operation === 'pairing.create' ? { enrollmentId: 'e1' } : {})),
    );
    await state.createPairingCode();
    expect(state.store.getState().enrollment).not.toBeNull();
    fake.emit({ ...STOPPED, phase: 'Point Guard stopped', error: 'Point Guard exited (7).' });
    const s = state.store.getState();
    expect(s.enrollment).toBeNull();
    expect(s.activeCwd).toBe('');
    expect(s.ready).toBe(false);
    expect(s.error).toBe('Point Guard exited (7).');
    expect(disconnects()).toBe(1);
    fake.emit(ready('run-2'));
    await flush();
    expect(state.store.getState().ready).toBe(true);
  });

  it('refuses to restart while the chat is busy', async () => {
    const { state, fake } = await readyState(standard());
    await state.restart(true);
    expect(state.error).toBe('Wait for Point Guard to finish or Stop this run before restarting.');
    expect(fake.mocks.restart).not.toHaveBeenCalled();
    await state.restart(false);
    expect(fake.mocks.restart).toHaveBeenCalledWith(undefined);
  });

  it('reads every route from the bridge status and drops them when the run ends', async () => {
    const routes = ['wss://studio.local:8787/v1', 'wss://100.100.1.2:8787/v1'];
    const { state, fake } = await readyState((operation, fields) =>
      operation === 'status' ? { ...STATUS, endpoints: routes } : standard()(operation, fields),
    );
    expect(state.store.getState().endpoints).toEqual(routes);
    fake.emit(STOPPED);
    expect(state.store.getState().endpoints).toEqual([]);
  });

  it('given LAN changed while running idle, should save it and restart once', async () => {
    const { state, fake } = await readyState(standard());
    // The backend's restart publishes a child that launched with the saved value.
    fake.mocks.restart.mockImplementationOnce(() => {
      fake.emit({ ...ready('run-2'), allowsLan: false, launchedAllowsLan: false });
      return Promise.resolve(undefined);
    });
    await state.setAllowsLAN(false);
    expect(fake.mocks.setAllowsLAN).toHaveBeenCalledWith(false);
    expect(state.store.getState().allowsLAN).toBe(false);
    expect(fake.mocks.restart).toHaveBeenCalledTimes(1);
    expect(state.store.getState().restartRequired).toBe(false);
  });

  it('given LAN changed while the chat is busy, should wait for Apply and restart', async () => {
    const { state, fake } = await readyState(standard());
    await state.setAllowsLAN(false, true);
    expect(fake.mocks.restart).not.toHaveBeenCalled();
    expect(state.store.getState().restartRequired).toBe(true);
    // Reverting to the launched value clears only the LAN reason.
    await state.setAllowsLAN(true, true);
    expect(state.store.getState().restartRequired).toBe(false);
  });

  it('given a pending LAN change, should keep other restart reasons when it is reverted', async () => {
    const { state } = await readyState(standard());
    await state.configure('C:\\elsewhere');
    expect(state.store.getState().restartRequired).toBe(true);
    await state.setAllowsLAN(false, true);
    await state.setAllowsLAN(true, true);
    expect(state.store.getState().restartRequired).toBe(true);
  });

  it('given a failed automatic restart, should keep the LAN change pending', async () => {
    const { state, fake } = await readyState(standard());
    fake.mocks.restart.mockRejectedValueOnce(new Error('Point Guard could not start.'));
    await state.setAllowsLAN(false);
    expect(state.store.getState().restartRequired).toBe(true);
    expect(state.error).toBe('Point Guard could not start.');
    // A launch that read the saved value and became ready has applied it.
    fake.emit({ ...ready('run-2'), allowsLan: false, launchedAllowsLan: false });
    expect(state.store.getState().restartRequired).toBe(false);
  });

  it('given a child published with an older LAN setting than the saved one, should ask for Apply and restart', async () => {
    const { state, fake } = await readyState(standard());
    // The launch read "on", then LAN was turned off before the child was published.
    fake.emit({ ...ready('run-1'), allowsLan: false, launchedAllowsLan: true });
    expect(state.store.getState().lanRestartPending).toBe(true);
    expect(state.store.getState().restartRequired).toBe(true);
  });

  it('given LAN changed again while a restart is in flight, should keep the newer change pending', async () => {
    const { state, fake } = await readyState(standard());
    // The replacement child launched with "on", then the saved value became "off".
    fake.mocks.restart.mockImplementationOnce(() => {
      fake.emit({ ...ready('run-2'), allowsLan: false, launchedAllowsLan: true });
      return Promise.resolve(undefined);
    });
    await state.restart();
    expect(state.store.getState().restartRequired).toBe(true);
    fake.emit({ ...ready('run-3'), allowsLan: false, launchedAllowsLan: false });
    expect(state.store.getState().restartRequired).toBe(false);
  });

  it('given overlapping refreshes finishing out of order, should keep the newest routes', async () => {
    const answers: ((value: JsonValue) => void)[] = [];
    let hold = false;
    const { state } = await readyState((operation, fields) =>
      hold && operation === 'status'
        ? new Promise<JsonValue>((resolve) => answers.push(resolve))
        : standard()(operation, fields),
    );
    hold = true;
    const older = state.refresh();
    const newer = state.refresh();
    await flush();
    answers[1]?.({ ...STATUS, endpoints: ['wss://new.local:8787/v1'] });
    await newer;
    answers[0]?.({ ...STATUS, endpoints: ['wss://old.local:8787/v1'] });
    await older;
    expect(state.store.getState().endpoints).toEqual(['wss://new.local:8787/v1']);
  });

  it('testAllowPhonesOnThisNetworkDefaultsOnAndPersists: given no running bridge, should save LAN for the next start without restarting', async () => {
    const fake = fakeBackend(standard());
    const state = new PointGuardServiceState({ backend: fake.backend });
    await state.attach();
    await state.setAllowsLAN(false);
    expect(fake.mocks.setAllowsLAN).toHaveBeenCalledWith(false);
    expect(fake.mocks.restart).not.toHaveBeenCalled();
    expect(state.store.getState().restartRequired).toBe(false);
  });

  it('given the saved LAN setting, should mirror it and report a failed save', async () => {
    const fake = fakeBackend(standard());
    const state = new PointGuardServiceState({ backend: fake.backend });
    await state.attach();
    fake.emit({ ...STOPPED, allowsLan: false });
    expect(state.store.getState().allowsLAN).toBe(false);
    fake.mocks.setAllowsLAN.mockRejectedValueOnce('Could not save the phone network setting.');
    await state.setAllowsLAN(true);
    expect(state.store.getState().allowsLAN).toBe(false);
    expect(state.error).toBe('Could not save the phone network setting.');
  });

  it('uses the request override without a runtime', async () => {
    const state = new PointGuardServiceState({
      backend: fakeBackend(standard()).backend,
      requestOverride: (operation) => Promise.resolve({ operation }),
    });
    await expect(state.request('status')).resolves.toEqual({ operation: 'status' });
  });
});
