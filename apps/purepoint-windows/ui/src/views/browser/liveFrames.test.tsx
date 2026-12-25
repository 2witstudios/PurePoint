// Drawing and acking live frames: every frame the live stream sent is acked once handled.
import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type LiveFrame, useLiveFrames } from './liveFrames';

/** Images whose decodes the test finishes, in any order. */
const decodes: (() => void)[] = [];
const RealImage = globalThis.Image;

beforeEach(() => {
  decodes.length = 0;
  globalThis.Image = class {
    src = '';
    decode() {
      return new Promise<void>((resolve) => {
        decodes.push(resolve);
      });
    }
  } as unknown as typeof Image;
});

afterEach(() => {
  globalThis.Image = RealImage;
});

async function settle() {
  await act(async () => {
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
  });
}

describe('useLiveFrames', () => {
  it('acks frames decoding while the picture is cleared and shown again on the same stream', async () => {
    const onDrawn = vi.fn();
    const draw = vi.fn(() => true);
    const frame = (seq: number): LiveFrame => ({ stream: 1, seq, data: 'x' });
    const start: { current: LiveFrame | null } = { current: frame(1) };
    const { rerender } = renderHook(
      ({ current }: { current: LiveFrame | null }) => {
        useLiveFrames({
          frame: current,
          stream: 1,
          liveStream: () => 1,
          draw,
          clear: () => undefined,
          onDrawn,
        });
      },
      { initialProps: start },
    );
    rerender({ current: frame(2) });
    // Turned off, then on again in the same pane, while both still decode.
    rerender({ current: null });
    rerender({ current: frame(3) });
    for (const finish of decodes.splice(0)) finish();
    await settle();
    expect(onDrawn.mock.calls.map(([seq]) => seq as number).sort()).toEqual([1, 2, 3]);
    // Only the frame shown after the picture came back is drawn.
    expect(draw).toHaveBeenCalledTimes(1);
  });

  it('never acks a frame of a stream that is no longer live', async () => {
    const onDrawn = vi.fn();
    let live = 1;
    renderHook(() => {
      useLiveFrames({
        frame: { stream: 1, seq: 1, data: 'x' },
        stream: 1,
        liveStream: () => live,
        draw: () => true,
        clear: () => undefined,
        onDrawn,
      });
    });
    live = 2;
    for (const finish of decodes.splice(0)) finish();
    await settle();
    expect(onDrawn).not.toHaveBeenCalled();
  });
});
