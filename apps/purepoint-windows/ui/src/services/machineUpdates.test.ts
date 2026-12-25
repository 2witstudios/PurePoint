import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Request, Response, UpdatePhase } from '../protocol';
import { MachineUpdates } from './machineUpdates.ts';

const record = (phase: UpdatePhase): Response => ({
  type: 'update_status',
  member: 'm-a',
  update: {
    id: 'up-1',
    phase,
    from_version: '0.19.0',
    to_version: null,
    message: null,
    started_at: 1,
    updated_at: 1,
  },
});
const NONE: Response = { type: 'update_status', member: 'm-a', update: null };

function updatesOver(answer: (request: Request) => Response | string) {
  const send = vi.fn((request: Request) => {
    const reply = answer(request);
    return Promise.resolve(
      typeof reply === 'string'
        ? { response: null, refusal: { code: reply, message: reply } }
        : { response: reply, refusal: null },
    );
  });
  const updates = new MachineUpdates(send);
  return { updates, send, known: () => updates.store.getState().known.get('m-a') };
}

describe('the updates of other machines', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('given a silent machine, should ask less often and still learn how it went', async () => {
    let back = false;
    const { updates, send, known } = updatesOver((request) => {
      if (request.type === 'mesh_update') return record('restarting');
      return back ? record('done') : 'PEER_UNREACHABLE';
    });
    const done = updates.update('m-a', '0.19.0');
    await vi.advanceTimersByTimeAsync(181_000);
    expect(known()).toMatchObject({ kind: 'record', silentSeconds: 180 });
    const asked = send.mock.calls.length;
    await vi.advanceTimersByTimeAsync(30_000);
    expect(send).toHaveBeenCalledTimes(asked + 2);
    back = true;
    await vi.advanceTimersByTimeAsync(15_000);
    await done;
    expect(known()).toMatchObject({ kind: 'record', update: { phase: 'done' }, silentSeconds: 0 });
  });

  it('given a page that opens twice while one runs, should follow it once', async () => {
    const { updates, send } = updatesOver(() => record('installing'));
    void updates.refresh('m-a');
    await vi.advanceTimersByTimeAsync(0);
    void updates.refresh('m-a');
    await vi.advanceTimersByTimeAsync(2_000);
    expect(send).toHaveBeenCalledTimes(2);
  });

  it('given a machine too old to report, should keep that it was started', async () => {
    const { updates, known } = updatesOver((request) =>
      request.type === 'mesh_update' ? NONE : 'PARSE_ERROR',
    );
    await updates.update('m-a', '0.19.0');
    await updates.refresh('m-a');
    expect(known()).toEqual({ kind: 'started', from: '0.19.0' });
  });

  it('given a lost answer to an update that did start, should follow it', async () => {
    const { updates, known } = updatesOver((request) =>
      request.type === 'mesh_update' ? 'ANSWER_LOST' : record('downloading'),
    );
    void updates.update('m-a', '0.19.0');
    await vi.advanceTimersByTimeAsync(0);
    expect(known()).toMatchObject({ kind: 'record', update: { phase: 'downloading' } });
  });

  it('given a refusal, should not bring back an older result', async () => {
    const { updates, known } = updatesOver((request) =>
      request.type === 'mesh_update' ? 'UPDATE_UNSUPPORTED' : record('done'),
    );
    await updates.update('m-a', '0.19.0');
    await updates.refresh('m-a');
    expect(known()).toMatchObject({ kind: 'refused', refusal: { code: 'UPDATE_UNSUPPORTED' } });
  });
});
