import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Request, Response } from '../protocol';
import { useChatComputer } from './chatComputer.ts';

type Shown = Extract<Response, { type: 'conversation_computer' }>;

const shown = (revision: string, using: Shown['using'] = []): Shown => ({
  type: 'conversation_computer',
  revision,
  level: { trust: 'ask', computer: 'full', role: 'mail' },
  using,
  never_ask: false,
});

/** Each request waits until it is answered here. */
function daemon() {
  const sent: Request[] = [];
  const waiting: ((answer: Response | Error) => void)[] = [];
  const client = {
    send: (request: Request) =>
      new Promise<Response>((resolve, reject) => {
        sent.push(request);
        waiting.push((answer) => {
          if (answer instanceof Error) reject(answer);
          else resolve(answer);
        });
      }),
  };
  const answer = (answer: Response | Error) =>
    act(async () => {
      waiting.shift()?.(answer);
      await vi.advanceTimersByTimeAsync(0);
    });
  return { client, sent, answer };
}

describe('useChatComputer', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('should ask for what comes after what it has, and show it', async () => {
    const { client, sent, answer } = daemon();
    const { result } = renderHook(() => useChatComputer(client, 'ag-1'));
    expect(result.current).toEqual({ level: null, using: [], neverAsks: false });
    await answer(shown('r1'));
    expect(result.current.level?.trust).toBe('ask');
    expect(sent).toEqual([
      { type: 'conversation_computer', agent_id: 'ag-1' },
      { type: 'conversation_computer', agent_id: 'ag-1', after: 'r1' },
    ]);
  });

  it('should keep an app in view between two steps, and not for longer', async () => {
    const { client, answer } = daemon();
    const { result } = renderHook(() => useChatComputer(client, 'ag-1'));
    await answer(shown('r1', [{ app: 'Mail' }]));
    await answer(shown('r2'));
    expect(result.current.using).toEqual([{ app: 'Mail' }]);
    await answer(shown('r3', [{ app: 'Safari' }]));
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(result.current.using).toEqual([{ app: 'Safari' }]);
    await answer(shown('r4'));
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(result.current.using).toEqual([]);
    expect(result.current.level?.trust).toBe('ask');
  });

  it('given a lost connection, should promise nothing and ask anew', async () => {
    const { client, sent, answer } = daemon();
    const { result } = renderHook(() => useChatComputer(client, 'ag-1'));
    await answer(shown('r1', [{ app: 'Mail' }]));
    await answer(new Error('gone'));
    expect(result.current).toEqual({ level: null, using: [], neverAsks: false });
    expect(sent).toHaveLength(2);
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(sent[2]).toEqual({ type: 'conversation_computer', agent_id: 'ag-1' });
  });

  it('given a refusal, or no daemon to ask, should ask no more', async () => {
    const { client, sent, answer } = daemon();
    const { result, unmount } = renderHook(() => useChatComputer(client, 'ag-1'));
    await answer({ type: 'error', code: 'not_granted', message: 'No.' });
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(result.current.level).toBeNull();
    expect(sent).toHaveLength(1);
    unmount();
    renderHook(() => useChatComputer(null, 'ag-1'));
    expect(sent).toHaveLength(1);
  });
});
