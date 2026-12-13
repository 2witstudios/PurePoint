// Command wiring of the streamed request; the stream itself is tested in Rust (daemon/stream.rs).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>();
const channels: { onmessage: (message: unknown) => void }[] = [];
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: Record<string, unknown>) => invoke(command, args),
  Channel: class {
    onmessage: (message: unknown) => void;
    constructor(onmessage: (message: unknown) => void) {
      this.onmessage = onmessage;
      channels.push(this);
    }
  },
}));

const { backendStreamRequester, DaemonStreamEnded } = await import('./daemonStream');

const CLONE = {
  type: 'clone_project',
  request_id: 'r-1',
  remote_url: 'git@github.com:me/notes.git',
  dest_dir: '/Users/me/code/notes',
};
const PROGRESS = { type: 'clone_progress', request_id: 'r-1', phase: 'receiving', percent: 42 };
const RESULT = {
  type: 'clone_project_result',
  request_id: 'r-1',
  project_root: '/Users/me/code/notes',
  identity: {},
};
const isLast = (frame: unknown) => (frame as { type: string }).type !== 'clone_progress';

describe('backendStreamRequester', () => {
  beforeEach(() => {
    invoke.mockReset();
    channels.length = 0;
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('given the local daemon should stream every frame through the result', async () => {
    invoke.mockImplementation(() => {
      const channel = channels.at(-1);
      channel?.onmessage(PROGRESS);
      channel?.onmessage(RESULT);
      return Promise.resolve(null);
    });
    const frames: unknown[] = [];
    await backendStreamRequester(null).stream(CLONE, (frame) => {
      frames.push(frame);
      return isLast(frame);
    });
    expect(invoke).toHaveBeenCalledWith('daemon_stream_request', {
      json: CLONE,
      onFrame: channels[0],
    });
    expect(frames).toEqual([PROGRESS, RESULT]);
  });

  it("given a machine should use that machine's command", async () => {
    invoke.mockImplementation(() => {
      channels.at(-1)?.onmessage(RESULT);
      return Promise.resolve(null);
    });
    await backendStreamRequester('m-1').stream(CLONE, isLast);
    expect(invoke).toHaveBeenCalledWith('machine_stream_request', {
      machineId: 'm-1',
      json: CLONE,
      onFrame: channels[0],
    });
  });

  it('given a last frame that arrives after the command returns should still resolve', async () => {
    vi.useFakeTimers();
    invoke.mockResolvedValue(null);
    const done = backendStreamRequester(null).stream(CLONE, isLast);
    await vi.advanceTimersByTimeAsync(100);
    channels.at(-1)?.onmessage(RESULT);
    await expect(done).resolves.toBeUndefined();
  });

  it('given a stream that ends without a last frame should reject', async () => {
    vi.useFakeTimers();
    invoke.mockImplementation(() => {
      channels.at(-1)?.onmessage(PROGRESS);
      return Promise.resolve(null);
    });
    const done = backendStreamRequester(null).stream(CLONE, isLast);
    const settled = expect(done).rejects.toBeInstanceOf(DaemonStreamEnded);
    await vi.advanceTimersByTimeAsync(2000);
    await settled;
  });

  it("given the backend's error should reject with its message", async () => {
    invoke.mockRejectedValue({ kind: 'not_running', message: 'Daemon is not running' });
    await expect(backendStreamRequester('m-1').stream(CLONE, isLast)).rejects.toThrow(
      'Daemon is not running',
    );
  });
});
