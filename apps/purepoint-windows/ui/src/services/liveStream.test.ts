// The sender a simulator stream writes through: one op at a time, joining what waits.
import { describe, expect, it } from 'vitest';
import { joiningSender } from './liveStream';

describe('joiningSender', () => {
  it('writes in order, and joins an op to the last one still waiting when it can', async () => {
    const written: string[] = [];
    let release: () => void = () => undefined;
    const write = (op: string) => {
      written.push(op);
      // The first write is slow, so the rest wait behind it.
      return written.length === 1
        ? new Promise<void>((resolve) => {
            release = resolve;
          })
        : Promise.resolve();
    };
    // Moves join; anything else must go.
    const join = (waiting: string, op: string) =>
      waiting.startsWith('move') && op.startsWith('move') ? op : null;
    const send = joiningSender(write, join);

    const sent = [send('begin', 1), send('move1', 1), send('move2', 1), send('end', 1)];
    expect(written).toEqual(['begin']);
    release();
    await Promise.all(sent);
    expect(written).toEqual(['begin', 'move2', 'end']);
  });

  it('never joins ops made for different streams', async () => {
    const written: string[] = [];
    let release: () => void = () => undefined;
    const send = joiningSender(
      (op: string) => {
        written.push(op);
        return written.length === 1
          ? new Promise<void>((resolve) => {
              release = resolve;
            })
          : Promise.resolve();
      },
      (_waiting, op) => op,
    );
    const sent = [send('a', 1), send('b', 1), send('c', 2)];
    release();
    await Promise.all(sent);
    expect(written).toEqual(['a', 'b', 'c']);
  });
});
