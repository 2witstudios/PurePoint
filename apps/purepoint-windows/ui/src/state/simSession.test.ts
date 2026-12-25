// Tests for the simulator pane's session state and actions, over a fake backend stream.
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, SimInfo, SimOp } from '../protocol';
import type { OpenSimStream, SimOpenOptions, SimStream, SimStreamEvent } from '../services/sim';
import { SimSession, listSims, type SimSessionOptions } from './simSession';
import { simCover } from '../model/sim';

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
  const forgotten: string[] = [];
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
    forgetDrop: (path: string) => {
      forgotten.push(path);
    },
    ...overrides,
  });
  return { s, backend, requests, reply, forgotten };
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
    stream?.emit({ type: 'sim', sim: sim({ appearance: 'light' }) });
    stream?.emit({ type: 'live' });
    s.input({ kind: 'touch', phase: 'begin', x: 0.5, y: 0.5 });
    s.frameDrawn(3);
    s.setHumanDriving(false);
    s.rotate();
    s.toggleAppearance();
    s.setRecording(true);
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
    s.turnOn();
    await settle();
    expect(requests).toEqual([
      { type: 'sim', project_root: '/p', op: { action: 'open', sim: 'S1', wait: false } },
    ]);
    expect(s.state.sim?.power).toBe('booting');
    // Still the same stream: frames resume on it.
    expect(backend.streams).toHaveLength(1);
  });

  it('keeps a frame that arrives just before the state saying it is on, and acks it once drawn', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim({ power: 'booting' }) });
    stream?.emit({ type: 'live' });
    stream?.emit({ type: 'frame', seq: 1, data: 'x', width: 1, height: 2, rotation: 0 });
    // Progress while it starts does not drop it.
    stream?.emit({
      type: 'sim',
      sim: sim({ power: 'booting', progress: { message: 'Starting', percent: 90 } }),
    });
    expect(s.state.frame?.seq).toBe(1);
    expect(simCover(s.state.phase, s.state.sim, s.state.frame !== null, 'x')?.working).toBe(true);
    s.frameDrawn(1);
    stream?.emit({ type: 'sim', sim: sim({ power: 'on' }) });
    expect(s.state.frame?.seq).toBe(1);
    expect(simCover(s.state.phase, s.state.sim, s.state.frame !== null, 'x')).toBeNull();
    expect(stream?.sent).toEqual([{ action: 'frame_ack', seq: 1 }]);
  });

  it('drops the picture once it is turning off', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim() });
    stream?.emit({ type: 'live' });
    stream?.emit({ type: 'frame', seq: 1, data: 'x', width: 1, height: 2, rotation: 0 });
    stream?.emit({ type: 'sim', sim: sim({ power: 'shutting_down' }) });
    expect(s.state.frame).toBeNull();
  });

  it('shows a gone simulator’s message, and attaches again when it is booted', async () => {
    const { s, backend, reply } = session();
    s.start();
    await settle();
    backend.streams[0]?.emit({ type: 'closed', reason: 'removed', message: 'No simulator S1' });
    expect(s.state.phase).toEqual({ kind: 'closed', message: 'No simulator S1' });
    expect(backend.streams[0]?.closed).toBe(true);

    reply.mockImplementation(() => ({ type: 'sim', sim: sim({ power: 'booting' }) }));
    s.turnOn();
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
    expect(s.state.notice).toEqual({ kind: 'saved', path: '/Users/j/shot.png', recording: false });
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

  it('says a refused start over the screen', async () => {
    const { s, requests, reply } = session();
    reply.mockImplementation(() => ({ type: 'error', code: 'SIM_NOT_READY', message: 'Busy' }));
    s.turnOn();
    await settle();
    expect(requests).toEqual([
      { type: 'sim', project_root: '/p', op: { action: 'open', sim: 'S1', wait: false } },
    ]);
    expect(s.state.notice).toEqual({ kind: 'text', text: 'Busy' });
  });

  it('sends nothing but acks while it may only watch, and its size once it may drive', async () => {
    const { s, backend } = session({ mayDrive: false });
    s.resize(600, 1300);
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'live' });
    s.frameDrawn(1);
    expect(stream?.sent).toEqual([{ action: 'frame_ack', seq: 1 }]);
    s.setMayDrive(true);
    expect(stream?.sent.at(-1)).toEqual({ action: 'resize', width: 600, height: 1300 });
  });

  it('as a watcher sends nothing but frame acks, whatever it is asked to do', async () => {
    const { s, backend, requests } = session({ mayDrive: false });
    s.resize(600, 1300);
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim({ claim: { agent_id: 'ag-1' } }) });
    stream?.emit({ type: 'live' });
    s.input({ kind: 'touch', phase: 'begin', x: 0.5, y: 0.5 });
    s.paste('hello');
    s.setHumanDriving(true);
    s.rotate();
    s.toggleAppearance();
    s.screenshot();
    s.setRecording(true);
    s.resize(700, 1400);
    s.turnOn();
    s.frameDrawn(1);
    await settle();
    expect(stream?.sent).toEqual([{ action: 'frame_ack', seq: 1 }]);
    expect(requests).toEqual([]);
    expect(s.state.notice).toBeNull();
  });

  it('says nothing when the daemon refuses a size the person never asked for', async () => {
    // Grants not known yet: the size goes out, and the daemon refuses it.
    const { s, backend } = session();
    s.resize(600, 1300);
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'live' });
    s.frameDrawn(1);
    stream?.emit({ type: 'notice', code: 'not_granted', message: 'Not allowed' });
    expect(s.state.refused).toBe(true);
    expect(s.state.notice).toBeNull();
    stream?.emit({ type: 'sim', sim: sim() });
    s.input({ kind: 'text', text: 'x' });
    s.resize(700, 1400);
    s.frameDrawn(2);
    expect(stream?.sent).toEqual([
      { action: 'resize', width: 600, height: 1300 },
      { action: 'frame_ack', seq: 1 },
      { action: 'frame_ack', seq: 2 },
    ]);
  });

  it('watches only after a not_granted refusal, and says so when the person had acted', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim() });
    stream?.emit({ type: 'live' });
    s.rotate();
    stream?.emit({ type: 'notice', code: 'not_granted', message: 'Not granted' });
    expect(s.state.refused).toBe(true);
    expect(s.state.notice).toEqual({ kind: 'text', text: 'Not granted' });
    s.rotate();
    expect(stream?.sent).toEqual([{ action: 'rotate' }]);
  });

  it('says You’re driving only once the state confirms this pane took control', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim({ claim: { agent_id: 'ag-1' } }) });
    stream?.emit({ type: 'live' });
    s.input({ kind: 'touch', phase: 'begin', x: 0.5, y: 0.5 });
    expect(s.state.drivingHere).toBe(false);
    stream?.emit({ type: 'sim', sim: sim({ driver: 'human' }) });
    expect(s.state.drivingHere).toBe(true);
    // The stream dropped: the daemon gave control back.
    stream?.emit({ type: 'retrying', attempt: 1, delayMs: 300, message: 'x' });
    expect(s.state.drivingHere).toBe(false);
  });

  it('ignores input while it is off, and refuses a paste too large to send', async () => {
    const { s, backend } = session();
    s.start();
    await settle();
    const stream = backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim({ power: 'off' }) });
    stream?.emit({ type: 'live' });
    s.input({ kind: 'text', text: 'x' });
    expect(stream?.sent).toEqual([]);
    stream?.emit({ type: 'sim', sim: sim() });
    s.paste('x'.repeat(20 * 1024 * 1024 + 1));
    expect(stream?.sent).toEqual([]);
    expect(s.state.notice).toEqual({
      kind: 'text',
      text: 'That’s too much text to paste at once.',
    });
    s.paste('hello');
    expect(stream?.sent).toEqual([{ action: 'input', event: { kind: 'text', text: 'hello' } }]);
  });
});

describe('SimSession dropped apps (SIM-35)', () => {
  async function live() {
    const made = session();
    made.s.start();
    await settle();
    const stream = made.backend.streams[0];
    stream?.emit({ type: 'sim', sim: sim() });
    stream?.emit({ type: 'live' });
    return { ...made, stream };
  }

  it('installs the dropped app on the stream, then opens the app it answers', async () => {
    const { s, stream, forgotten } = await live();
    s.installAndLaunch('C:\\drops\\a\\Example.apk', 'Example.apk');
    expect(s.state.notice).toEqual({ kind: 'text', text: 'Installing Example.apk\u2026' });
    stream?.emit({ type: 'apps', apps: [{ app_id: 'com.example', name: 'Example' }] });
    expect(stream?.sent).toEqual([
      { action: 'install', path: 'C:\\drops\\a\\Example.apk' },
      { action: 'launch', app_id: 'com.example' },
    ]);
    expect(s.state.notice).toEqual({ kind: 'text', text: 'Installed Example; opening it.' });
    expect(forgotten).toEqual(['C:\\drops\\a\\Example.apk']);
  });

  it('says to open it from the home screen when the install could not say which app', async () => {
    const { s, stream } = await live();
    s.installAndLaunch('/d/x.apk', 'x.apk');
    stream?.emit({ type: 'done' });
    expect(s.state.notice).toEqual({
      kind: 'text',
      text: 'Installed x.apk. Open it from the home screen.',
    });
    expect(stream?.sent).toEqual([{ action: 'install', path: '/d/x.apk' }]);
  });

  it('drops the copy on a refused install, but not on an unrelated refusal', async () => {
    const { s, stream, forgotten } = await live();
    s.installAndLaunch('/d/x.apk', 'x.apk');
    stream?.emit({ type: 'notice', code: 'SIM_NO_BUTTON', message: 'No such button' });
    expect(forgotten).toEqual([]);
    stream?.emit({ type: 'notice', code: 'SIM_BAD_APP', message: 'Not an app' });
    expect(forgotten).toEqual(['/d/x.apk']);
    expect(s.state.notice).toEqual({ kind: 'text', text: 'Not an app' });
    // Its late answer opens nothing.
    stream?.emit({ type: 'apps', apps: [{ app_id: 'com.x', name: 'X' }] });
    expect(stream?.sent).toEqual([{ action: 'install', path: '/d/x.apk' }]);
  });

  it('refuses a drop while it is off, or while another install runs', async () => {
    const { s, stream, forgotten } = await live();
    s.installAndLaunch('/d/a.apk', 'a.apk');
    s.installAndLaunch('/d/b.apk', 'b.apk');
    expect(s.state.notice).toEqual({ kind: 'text', text: 'a.apk is still being installed.' });
    expect(forgotten).toEqual(['/d/b.apk']);
    stream?.emit({ type: 'sim', sim: sim({ power: 'off' }) });
    s.installAndLaunch('/d/c.apk', 'c.apk');
    expect(s.state.notice).toEqual({
      kind: 'text',
      text: 'Start the simulator first, then drop the app again.',
    });
    s.stop();
    expect(forgotten).toEqual(['/d/b.apk', '/d/c.apk', '/d/a.apk']);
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
