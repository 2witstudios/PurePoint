// Tests for the simulator pane's session state and actions, over a fake backend stream.
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, SimInfo, SimOp } from '../protocol';
import type { OpenSimStream, SimOpenOptions, SimStream, SimStreamEvent } from '../services/sim';
import { SimSession, listSims, type SimSessionOptions } from './simSession';

interface FakeStream {
  readonly projectRoot: string;
  readonly options: SimOpenOptions;
  readonly emit: (event: SimStreamEvent) => void;
  readonly sent: SimOp[];
  readonly bound: (number | undefined)[];
  closed: boolean;
}

function fakeBackend() {
  const streams: FakeStream[] = [];
  const open: OpenSimStream = (projectRoot, options, onEvent) => {
    const fake: FakeStream = {
      projectRoot,
      options,
      emit: onEvent,
      sent: [],
      bound: [],
      closed: false,
    };
    streams.push(fake);
    const stream: SimStream = {
      id: streams.length,
      send: (op, live) => {
        fake.sent.push(op);
        fake.bound.push(live);
        return Promise.resolve();
      },
      close: () => {
        fake.closed = true;
        return Promise.resolve();
      },
    };
    return Promise.resolve(stream);
  };
  return { open, streams };
}

function sim(overrides: Partial<SimInfo> = {}): SimInfo {
  return {
    sim_id: 'S1',
    name: 'Pixel 9',
    platform: 'android',
    os_version: '16',
    power: 'on',
    driver: 'agent',
    buttons: ['home', 'back'],
    ...overrides,
  };
}

async function settle(): Promise<void> {
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
}

function session(overrides: Partial<SimSessionOptions> = {}) {
  const backend = fakeBackend();
  const requests: Request[] = [];
  const reply = vi.fn<(request: Request) => Response>(() => ({ type: 'ok' }));
  const s = new SimSession({
    projectRoot: '/p',
    machineId: null,
    simId: 'S1',
    open: backend.open,
    request: (request) => {
      requests.push(request);
      return Promise.resolve(reply(request));
    },
    setTimer: () => 0,
    clearTimer: () => undefined,
    ...overrides,
  });
  return { s, backend, requests, reply };
}

describe('SimSession', () => {
  it('attaches to its simulator on the project’s machine and shows what it streams', async () => {
    const onSim = vi.fn();
    const { s, backend } = session({ machineId: 'm-mac', onSim });
    s.start();
    await settle();
    const stream = backend.streams[0];
    expect(stream?.projectRoot).toBe('/p');
    expect(stream?.options).toEqual({ simId: 'S1', machineId: 'm-mac' });

    stream?.emit({ type: 'sim', sim: sim() });
    stream?.emit({ type: 'live' });
    stream?.emit({ type: 'frame', seq: 1, data: 'x', width: 1080, height: 2400, rotation: 90 });
    expect(s.state.phase).toEqual({ kind: 'live' });
    expect(s.state.frame).toEqual({
      stream: 1,
      seq: 1,
      data: 'x',
      width: 1080,
      height: 2400,
      rotation: 90,
    });
    expect(onSim).toHaveBeenCalledWith(sim());
  });

  it('sends the person’s input, acks and controls bound to the live stream', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'live' });
    s.input({ kind: 'touch', phase: 'begin', x: 0.5, y: 0.5 });
    s.frameDrawn(3);
    s.setHumanDriving(false);
    s.rotate();
    s.setAppearance('dark');
    s.record(true);
    expect(stream?.sent).toEqual([
      { action: 'input', event: { kind: 'touch', phase: 'begin', x: 0.5, y: 0.5 } },
      { action: 'frame_ack', seq: 3 },
      { action: 'control', driver: 'agent' },
      { action: 'rotate' },
      { action: 'appearance', appearance: 'dark' },
      { action: 'record', on: true },
    ]);
    expect(stream?.bound.every((live) => live === 1)).toBe(true);
  });

  it('keeps a size asked for before the stream exists, and sends it once it does', async () => {
    const { s, backend } = session();
    s.resize(600, 1300);
    s.resize(600, 1300);
    s.start();
    await settle();
    expect(backend.streams[0]?.sent).toEqual([{ action: 'resize', width: 600, height: 1300 }]);
  });

  it('boots a simulator that is off on another connection, and drops its stale picture', async () => {
    const { s, backend, requests, reply } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'live' });
    stream?.emit({ type: 'frame', seq: 1, data: 'x', width: 1, height: 2, rotation: 0 });
    stream?.emit({ type: 'sim', sim: sim({ power: 'off' }) });
    expect(s.state.frame).toBeNull();

    reply.mockImplementation(() => ({ type: 'sim', sim: sim({ power: 'booting' }) }));
    s.boot();
    await settle();
    expect(requests).toEqual([
      { type: 'sim', project_root: '/p', op: { action: 'open', sim: 'S1', wait: false } },
    ]);
    expect(s.state.sim?.power).toBe('booting');
    // Still the same stream: frames resume on it.
    expect(backend.streams).toHaveLength(1);
  });

  it('shows a gone simulator’s message, and attaches again when it is booted', async () => {
    const { s, backend, reply } = session();
    s.start();
    await settle();
    backend.streams[0]?.emit({
      type: 'failed',
      code: 'SIM_NOT_FOUND',
      message: 'No simulator S1',
    });
    expect(s.state.phase).toEqual({
      kind: 'failed',
      code: 'SIM_NOT_FOUND',
      message: 'No simulator S1',
    });
    expect(backend.streams[0]?.closed).toBe(true);

    reply.mockImplementation(() => ({ type: 'sim', sim: sim({ power: 'booting' }) }));
    s.boot();
    await settle();
    expect(backend.streams).toHaveLength(2);
  });

  it('ends when another project’s agent takes it', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    backend.streams[0]?.emit({
      type: 'closed',
      reason: 'in_use',
      message: 'An agent of another project is using it',
    });
    expect(s.state.phase).toEqual({
      kind: 'closed',
      message: 'An agent of another project is using it',
    });
  });

  it('reports a saved screenshot, and where it is for a remote machine', async () => {
    const { s, backend } = session({ machineId: 'm-mac' });
    s.start();
    await settle();
    backend.streams[0]?.emit({ type: 'saved', what: 'screenshot', path: '/Users/j/shot.png' });
    expect(s.state.notice).toBe("Screenshot saved on the project's machine: /Users/j/shot.png");
  });

  it('says the connection failed after three misses in a row', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    backend.streams[0]?.emit({ type: 'retrying', attempt: 3, delayMs: 300, message: 'x' });
    expect(s.state.phase).toEqual({ kind: 'connecting' });
    backend.streams[0]?.emit({ type: 'retrying', attempt: 4, delayMs: 2000, message: 'refused' });
    expect(s.state.phase).toEqual({ kind: 'failed', code: null, message: 'refused' });
  });

  it('shuts down on its own connection and shows a refusal', async () => {
    const { s, requests, reply } = session();
    reply.mockImplementation(() => ({ type: 'error', code: 'SIM_NOT_OURS', message: 'Not yours' }));
    s.shutDown();
    await settle();
    expect(requests).toEqual([
      { type: 'sim', project_root: '/p', op: { action: 'shutdown', sim_id: 'S1' } },
    ]);
    expect(s.state.notice).toBe('Not yours');
  });
});

describe('listSims', () => {
  it('returns the machine’s simulators and what it can run', async () => {
    const listing = await listSims(
      () =>
        Promise.resolve({
          type: 'sim_list',
          sims: [sim()],
          support: [{ platform: 'android', available: true }],
        }),
      '/p',
    );
    expect(listing.sims).toHaveLength(1);
    await expect(
      listSims(
        () => Promise.resolve({ type: 'error', code: 'SIM_UNAVAILABLE', message: 'No' }),
        '/p',
      ),
    ).rejects.toThrow('No');
  });
});
