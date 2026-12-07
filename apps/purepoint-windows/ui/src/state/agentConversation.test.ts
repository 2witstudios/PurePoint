import { act, renderHook, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, Snapshot } from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection.ts';
import { useAgentConversation } from './agentConversation.ts';

const snapshot: Snapshot = {
  schema_version: 1,
  agent_id: 'ag-1',
  revision: 1,
  thread: { driver: 'claude' },
  capabilities: {
    streaming: true,
    interrupt: true,
    approvals: true,
    questions: true,
    resume: true,
  },
  items: [],
  requests: [],
};

function daemon(
  reply: (request: Request) => Response | Promise<Response> | undefined = () => undefined,
) {
  const sent: Request[] = [];
  const client: DaemonRequester = {
    send: vi.fn((request: Request): Promise<Response> => {
      sent.push(request);
      const custom = reply(request);
      if (custom) return Promise.resolve(custom);
      if (request.type === 'conversation_get') {
        return Promise.resolve({ type: 'conversation', snapshot });
      }
      if (request.type === 'conversation_poll') {
        return Promise.resolve({
          type: 'conversation_updates',
          agent_id: 'ag-1',
          revision: request.after_revision,
          events: [],
        });
      }
      if (
        request.type === 'conversation_submit' ||
        request.type === 'conversation_submit_steered'
      ) {
        return Promise.resolve({
          type: 'conversation_receipt',
          agent_id: request.agent_id,
          delivery: {
            request_id: request.request_id,
            message_id: 'm2',
            turn_id: 't2',
            state: 'starting',
            acknowledged: false,
            ...(request.type === 'conversation_submit_steered'
              ? { steer_outcome: 'queued_for_next_turn' as const }
              : {}),
          },
          requests: [],
        });
      }
      if (request.type === 'conversation_steer_tracked') {
        return Promise.resolve({
          type: 'conversation_receipt',
          agent_id: request.agent_id,
          delivery: {
            request_id: 'queue-action',
            message_id: request.queued_id,
            turn_id: 't2',
            state: 'queued',
            acknowledged: false,
            steer_outcome: 'queued_for_next_turn',
          },
          requests: [],
        });
      }
      return Promise.resolve({ type: 'ok' });
    }),
  };
  const actions = () =>
    sent.filter((r) => r.type !== 'conversation_get' && r.type !== 'conversation_poll');
  return { client, actions, sent };
}

function pendingReply() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>((finish) => {
    resolve = finish;
  });
  return { promise, resolve };
}

async function mounted(client: DaemonRequester) {
  const hook = renderHook(() => useAgentConversation('ag-1', client));
  await waitFor(() => {
    expect(hook.result.current.snapshot).not.toBeNull();
  });
  return hook;
}

describe('useAgentConversation controls', () => {
  it('given each control, should send its daemon request for this agent', async () => {
    const { client, actions } = daemon();
    const hook = await mounted(client);

    await act(async () => {
      const c = hook.result.current;
      await c.setModel('opus');
      await c.setMode('acceptEdits');
      await c.sendNow('user-1');
      await c.unqueue('user-2');
      await c.compact();
      await c.retry();
    });

    expect(actions()).toEqual([
      { type: 'conversation_set_model', agent_id: 'ag-1', model: 'opus' },
      { type: 'conversation_set_mode', agent_id: 'ag-1', mode: 'acceptEdits' },
      { type: 'conversation_steer_tracked', agent_id: 'ag-1', queued_id: 'user-1' },
      { type: 'conversation_unqueue', agent_id: 'ag-1', queued_id: 'user-2' },
      { type: 'conversation_compact', agent_id: 'ag-1' },
      { type: 'conversation_retry', agent_id: 'ag-1' },
    ]);
  });

  it('given text alone, should send it with no attachments or mentions', async () => {
    const { client, actions } = daemon();
    const hook = await mounted(client);

    await act(async () => {
      await hook.result.current.send('hello');
    });

    expect(actions()).toEqual([
      {
        type: 'conversation_submit',
        agent_id: 'ag-1',
        text: 'hello',
        ui: true,
        expected_session_id: '',
        request_id: expect.any(String) as unknown,
      },
    ]);
  });

  it('given attachments and mentions, should send them with the message', async () => {
    const { client, actions } = daemon();
    const hook = await mounted(client);

    await act(async () => {
      await hook.result.current.send(
        'see this',
        [{ path: '/home/u/.pu/attachments/up-1/shot.png', mime: 'image/png' }],
        [{ path: 'src/lib.rs' }],
      );
    });

    expect(actions()).toEqual([
      {
        type: 'conversation_submit',
        ui: true,
        expected_session_id: '',
        request_id: expect.any(String) as unknown,
        agent_id: 'ag-1',
        text: 'see this',
        attachments: [{ path: '/home/u/.pu/attachments/up-1/shot.png', mime: 'image/png' }],
        mentions: [{ path: 'src/lib.rs' }],
      },
    ]);
  });

  it('given a lost receipt should use the original request ID when retrying the same draft', async () => {
    let first = true;
    let knownSession = false;
    const { client, actions } = daemon((request) => {
      if (
        (request.type === 'conversation_get' || request.type === 'conversation_poll') &&
        knownSession
      ) {
        return {
          type: 'conversation',
          snapshot: {
            ...snapshot,
            revision: 2,
            thread: { ...snapshot.thread, native_session_id: 'native-1' },
          },
        };
      }
      if (request.type === 'conversation_submit' && first) {
        first = false;
        return Promise.reject(new Error('Connection lost'));
      }
      return undefined;
    });
    const hook = await mounted(client);

    await act(async () => {
      expect(await hook.result.current.send('same draft')).toBe(false);
      knownSession = true;
      await hook.result.current.retry();
    });
    await waitFor(() => {
      expect(hook.result.current.snapshot?.thread.native_session_id).toBe('native-1');
    });
    await act(async () => {
      expect(await hook.result.current.send('same draft')).toBe(true);
    });

    const submissions = actions().filter((request) => request.type === 'conversation_submit');
    expect(submissions).toHaveLength(2);
    expect(submissions[0]?.request_id).toBe(submissions[1]?.request_id);
    expect(submissions.map((request) => request.expected_session_id)).toEqual(['', '']);
  });

  it('given effort and a setting, should send them for this agent', async () => {
    const { client, actions } = daemon();
    const hook = await mounted(client);

    await act(async () => {
      await hook.result.current.setEffort('high');
      await hook.result.current.setSetting('sandbox', 'read-only');
    });

    expect(actions()).toEqual([
      { type: 'conversation_set_effort', agent_id: 'ag-1', effort: 'high' },
      {
        type: 'conversation_set_setting',
        agent_id: 'ag-1',
        setting_id: 'sandbox',
        value: 'read-only',
      },
    ]);
  });

  it('given a session action, should resolve the agent’s answer and refresh', async () => {
    const { client, actions, sent } = daemon((request) =>
      request.type === 'conversation_action' && request.action.type === 'fork'
        ? {
            type: 'conversation_action_result',
            agent_id: 'ag-1',
            result: { type: 'spawned', agent_id: 'ag-2' },
          }
        : undefined,
    );
    const hook = await mounted(client);
    const before = sent.length;

    let forked: unknown = null;
    let stopped: unknown = null;
    await act(async () => {
      forked = await hook.result.current.runAction({ type: 'fork' });
      stopped = await hook.result.current.runAction({ type: 'stop_task', task_id: 'b1' });
    });

    expect(forked).toEqual({ type: 'spawned', agent_id: 'ag-2' });
    expect(stopped).toEqual({ type: 'ok' });
    expect(actions()).toEqual([
      { type: 'conversation_action', agent_id: 'ag-1', action: { type: 'fork' } },
      {
        type: 'conversation_action',
        agent_id: 'ag-1',
        action: { type: 'stop_task', task_id: 'b1' },
      },
    ]);
    await waitFor(() => {
      expect(sent.slice(before).some((request) => request.type === 'conversation_poll')).toBe(true);
    });
  });

  it('given a refused action, should resolve null and show why unless quiet', async () => {
    const { client } = daemon((request) =>
      request.type === 'conversation_action'
        ? { type: 'error', code: 'NOT_SUPPORTED', message: 'no breakdown' }
        : undefined,
    );
    const hook = await mounted(client);

    let result: unknown = 'unset';
    await act(async () => {
      result = await hook.result.current.runAction({ type: 'context_breakdown' }, true);
    });
    expect(result).toBeNull();
    expect(hook.result.current.error).toBeNull();

    await act(async () => {
      result = await hook.result.current.runAction({ type: 'redo' });
    });
    expect(result).toBeNull();
    expect(hook.result.current.error).toBe('no breakdown');
  });

  it('given an answer for another agent, should not take it as the result', async () => {
    const { client } = daemon((request) =>
      request.type === 'conversation_action'
        ? {
            type: 'conversation_action_result',
            agent_id: 'ag-9',
            result: { type: 'spawned', agent_id: 'ag-2' },
          }
        : undefined,
    );
    const hook = await mounted(client);
    let result: unknown = 'unset';
    await act(async () => {
      result = await hook.result.current.runAction({ type: 'fork' });
    });
    expect(result).toBeNull();
    expect(hook.result.current.error).toBe('PurePoint sent an unexpected answer.');
  });

  it('given a control the agent does not support, should resolve false and show why', async () => {
    const { client } = daemon((request) =>
      request.type === 'conversation_steer_tracked'
        ? {
            type: 'error',
            code: 'NOT_SUPPORTED',
            message: 'this agent does not support sending a queued message now',
          }
        : undefined,
    );
    const hook = await mounted(client);

    let sent = true;
    await act(async () => {
      sent = await hook.result.current.sendNow('user-1');
    });

    expect(sent).toBe(false);
    expect(hook.result.current.error).toBe(
      'this agent does not support sending a queued message now',
    );
  });

  it('reconciles a steered draft against its original request and turn after a lost reply', async () => {
    let first = true;
    const { client, actions } = daemon((request) => {
      if (request.type === 'conversation_submit_steered' && first) {
        first = false;
        return Promise.reject(new Error('Connection lost'));
      }
      return undefined;
    });
    const hook = await mounted(client);
    await act(async () => {
      expect(await hook.result.current.send('same draft', [], [], 'old-turn')).toBe(false);
      expect(await hook.result.current.send('same draft', [], [], 'new-turn')).toBe(true);
    });
    const submissions = actions().filter(
      (request) => request.type === 'conversation_submit_steered',
    );
    expect(submissions).toHaveLength(2);
    expect(submissions[0]).toEqual(submissions[1]);
    expect(submissions[1]?.expected_turn_id).toBe('old-turn');
    expect(hook.result.current.steeringFeedback).toBe('Queued for next turn');
  });
});

describe('useAgentConversation refreshes', () => {
  it.each([5, 8])(
    'replaces revision 8 with an authoritative crash recovery snapshot at revision %i',
    async (recoveredRevision) => {
      const persisted = {
        id: 'reply',
        type: 'assistant_message' as const,
        status: 'running' as const,
        text: 'Persisted reply',
      };
      const recovered: Snapshot = {
        ...snapshot,
        revision: recoveredRevision,
        items: [persisted],
      };
      const page = pendingReply();
      const polls: number[] = [];
      const { client } = daemon((request) => {
        if (request.type === 'conversation_get') {
          return request.before_item_id === undefined
            ? {
                type: 'conversation',
                snapshot: {
                  ...recovered,
                  revision: 8,
                  omitted_items: 1,
                  items: [
                    { ...persisted, text: 'Reply with unsaved changes' },
                    { ...persisted, id: 'lost', text: 'Lost on restart' },
                  ],
                },
              }
            : page.promise;
        }
        if (request.type !== 'conversation_poll') return;
        polls.push(request.after_revision);
        return polls.length === 1
          ? { type: 'conversation', snapshot: recovered }
          : {
              type: 'conversation_updates',
              agent_id: 'ag-1',
              revision: recoveredRevision + 1,
              events: [{ type: 'text_delta', item_id: 'reply', text: ' resumed' }],
            };
      });
      const hook = await mounted(client);
      const beforePrepend = vi.fn();
      let loading = Promise.resolve();
      await act(async () => {
        loading = hook.result.current.loadOlder(beforePrepend);
        await hook.result.current.retry();
      });
      expect(hook.result.current.snapshot).toEqual(recovered);

      await act(async () => {
        page.resolve({
          type: 'conversation',
          snapshot: { ...snapshot, revision: 8, items: [{ ...persisted, id: 'old-history' }] },
        });
        await loading;
        await hook.result.current.retry();
      });
      expect(beforePrepend).not.toHaveBeenCalled();
      expect(polls).toEqual([8, recoveredRevision]);
      expect(hook.result.current.snapshot?.revision).toBe(recoveredRevision + 1);
      expect(hook.result.current.snapshot?.items).toEqual([
        { ...persisted, text: 'Persisted reply resumed' },
      ]);
    },
  );

  it('serializes overlapping refreshes and discards a late older revision without replaying its delta', async () => {
    const first = pendingReply();
    const late = pendingReply();
    const polls: number[] = [];
    const { client } = daemon((request) => {
      if (request.type === 'conversation_get') {
        return {
          type: 'conversation',
          snapshot: {
            ...snapshot,
            items: [{ id: 'reply', type: 'assistant_message', status: 'running', text: 'A' }],
          },
        };
      }
      if (request.type !== 'conversation_poll') return;
      polls.push(request.after_revision);
      return polls.length === 1 ? first.promise : late.promise;
    });
    const hook = await mounted(client);
    const actions: Promise<boolean>[] = [];
    await act(async () => {
      actions.push(hook.result.current.sendNow('q1'));
      actions.push(hook.result.current.retry());
      await Promise.resolve();
    });
    expect(polls).toEqual([1]);

    await act(async () => {
      first.resolve({
        type: 'conversation_updates',
        agent_id: 'ag-1',
        revision: 3,
        events: [
          { type: 'text_delta', item_id: 'reply', text: 'B' },
          { type: 'text_delta', item_id: 'reply', text: 'C' },
        ],
      });
      await first.promise;
    });
    expect(polls).toEqual([1, 3]);

    await act(async () => {
      late.resolve({
        type: 'conversation_updates',
        agent_id: 'ag-1',
        revision: 2,
        events: [{ type: 'text_delta', item_id: 'reply', text: 'B' }],
      });
      await Promise.all(actions);
    });
    expect(hook.result.current.snapshot?.revision).toBe(3);
    expect(hook.result.current.snapshot?.items[0]).toMatchObject({ text: 'ABC' });
  });

  it('uses the daemon turn times when a turn and its running item finish between two polls', async () => {
    const startedAt = 1_700_000_000_000;
    const endedAt = startedAt + 12_000;
    const start = { type: 'turn_started' as const, turn_id: 't', started_at_ms: startedAt };
    const end = {
      type: 'turn_ended' as const,
      turn_id: 't',
      status: 'completed' as const,
      ended_at_ms: endedAt,
    };
    const { client } = daemon((request) =>
      request.type === 'conversation_poll'
        ? {
            type: 'conversation_updates',
            agent_id: 'ag-1',
            revision: 4,
            events: [
              start,
              {
                type: 'item',
                item: {
                  id: 'r',
                  turn_id: 't',
                  type: 'reasoning',
                  status: 'running',
                  text: '',
                  started_at_ms: startedAt + 1000,
                },
              },
              end,
            ],
          }
        : undefined,
    );
    const hook = await mounted(client);
    await act(async () => {
      await hook.result.current.retry();
    });
    expect(hook.result.current.snapshot?.turn).toMatchObject({
      started_at_ms: startedAt,
      ended_at_ms: endedAt,
    });
    expect(hook.result.current.snapshot?.items[0]).toMatchObject({
      started_at_ms: startedAt + 1000,
      ended_at_ms: endedAt,
    });
  });

  it('prepends a page that races with live output and retains the page across a newer tail snapshot', async () => {
    const page = pendingReply();
    const current = {
      ...snapshot,
      items: [
        { id: 'recent', type: 'assistant_message' as const, status: 'running' as const, text: 'A' },
      ],
      omitted_items: 2,
    };
    let polls = 0;
    const { client, sent } = daemon((request) => {
      if (request.type === 'conversation_get') {
        return request.before_item_id === undefined
          ? { type: 'conversation', snapshot: current }
          : page.promise;
      }
      if (request.type !== 'conversation_poll') return;
      polls += 1;
      return polls === 1
        ? {
            type: 'conversation_updates',
            agent_id: 'ag-1',
            revision: 2,
            events: [{ type: 'text_delta', item_id: 'recent', text: 'B' }],
          }
        : {
            type: 'conversation',
            snapshot: {
              ...current,
              revision: 3,
              items: [
                { id: 'recent', type: 'assistant_message', status: 'completed', text: 'ABC' },
              ],
            },
          };
    });
    const hook = await mounted(client);
    const beforePrepend = vi.fn();
    let loading = Promise.resolve();
    await act(async () => {
      loading = hook.result.current.loadOlder(beforePrepend);
      await hook.result.current.retry();
    });
    await act(async () => {
      page.resolve({
        type: 'conversation',
        snapshot: {
          ...current,
          omitted_items: 1,
          items: [{ id: 'earlier', type: 'user_message', status: 'completed', text: 'Earlier' }],
        },
      });
      await loading;
    });
    expect(beforePrepend).toHaveBeenCalledOnce();
    expect(hook.result.current.snapshot?.revision).toBe(2);
    expect(hook.result.current.snapshot?.items[1]).toMatchObject({ text: 'AB' });
    await act(async () => {
      await hook.result.current.retry();
    });
    expect(hook.result.current.snapshot?.items.map((item) => item.id)).toEqual([
      'earlier',
      'recent',
    ]);
    expect(hook.result.current.snapshot?.omitted_items).toBe(1);
    expect(sent).toContainEqual({
      type: 'conversation_get',
      agent_id: 'ag-1',
      limit: 400,
      before_item_id: 'recent',
    });
  });
});
