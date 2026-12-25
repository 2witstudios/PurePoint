import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Request, Response, UpdatePhase } from '../protocol';
import { MachineUpdates } from './machineUpdates.ts';

const record = (phase: UpdatePhase, id = 'up-1'): Response => ({
  type: 'update_status',
  member: 'm-a',
  update: {
    id,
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

  it('given a retry that is answered, should count the silence from that answer', async () => {
    let answers = true;
    const { updates, known } = updatesOver((request) =>
      request.type === 'mesh_update' && answers ? record('restarting') : 'PEER_UNREACHABLE',
    );
    void updates.update('m-a', '0.19.0');
    await vi.advanceTimersByTimeAsync(190_000);
    expect(known()).toMatchObject({ silentSeconds: 180 });
    void updates.update('m-a', '0.19.0');
    answers = false;
    await vi.advanceTimersByTimeAsync(20_000);
    expect(known()).toMatchObject({ kind: 'record', silentSeconds: 20 });
  });

  it('given a late answer to a page that opened earlier, should keep what is newer', async () => {
    let late: ((reply: { response: Response; refusal: null }) => void) | null = null;
    const replies = [record('downloading', 'up-2'), record('done', 'up-2')];
    const updates = new MachineUpdates(() => {
      if (late === null) {
        return new Promise((resolve) => {
          late = resolve;
        });
      }
      return Promise.resolve({ response: replies.shift() ?? NONE, refusal: null });
    });
    const phase = () => {
      const known = updates.store.getState().known.get('m-a');
      return known?.kind === 'record' ? `${known.update.id} ${known.update.phase}` : known?.kind;
    };
    void updates.refresh('m-a');
    void updates.update('m-a', '0.19.0');
    await vi.advanceTimersByTimeAsync(2_000);
    expect(phase()).toBe('up-2 done');
    (late as unknown as (reply: { response: Response; refusal: null }) => void)({
      response: record('failed', 'up-1'),
      refusal: null,
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(phase()).toBe('up-2 done');
  });

  it.each([
    ['the one before', 'up-1', { kind: 'refused' }],
    ['this one', 'up-2', { kind: 'record', update: { id: 'up-2', phase: 'failed' } }],
  ])(
    'given a lost answer and a failure of %s, should show the right one',
    async (_, id, expected) => {
      let last = record('failed', 'up-1');
      const { updates, known } = updatesOver((request) => {
        if (request.type !== 'mesh_update') return last;
        last = record('failed', id);
        return 'ANSWER_LOST';
      });
      await updates.refresh('m-a');
      await updates.update('m-a', '0.19.0');
      expect(known()).toMatchObject(expected);
    },
  );

  it('given a silent machine and a retry whose answer is lost, should still find it', async () => {
    let lost = false;
    const { updates, known } = updatesOver((request) => {
      if (request.type === 'mesh_update') return lost ? 'ANSWER_LOST' : record('restarting');
      return lost ? record('downloading', 'up-2') : 'PEER_UNREACHABLE';
    });
    void updates.update('m-a', '0.19.0');
    await vi.advanceTimersByTimeAsync(190_000);
    lost = true;
    void updates.update('m-a', '0.19.0');
    await vi.advanceTimersByTimeAsync(0);
    expect(known()).toMatchObject({ kind: 'record', update: { id: 'up-2' }, silentSeconds: 0 });
  });
});
