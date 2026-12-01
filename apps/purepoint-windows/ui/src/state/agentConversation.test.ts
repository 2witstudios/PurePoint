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

function daemon(reply: (request: Request) => Response | undefined = () => undefined) {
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
      return Promise.resolve({ type: 'ok' });
    }),
  };
  const actions = () =>
    sent.filter((r) => r.type !== 'conversation_get' && r.type !== 'conversation_poll');
  return { client, actions };
}

async function mounted(client: DaemonRequester) {
  const hook = renderHook(() => useAgentConversation('ag-1', client));
  await waitFor(() => { expect(hook.result.current.snapshot).not.toBeNull(); });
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
      { type: 'conversation_steer', agent_id: 'ag-1', queued_id: 'user-1' },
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

    expect(actions()).toEqual([{ type: 'conversation_send', agent_id: 'ag-1', text: 'hello' }]);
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
        type: 'conversation_send',
        agent_id: 'ag-1',
        text: 'see this',
        attachments: [{ path: '/home/u/.pu/attachments/up-1/shot.png', mime: 'image/png' }],
        mentions: [{ path: 'src/lib.rs' }],
      },
    ]);
  });

  it('given a control the agent does not support, should resolve false and show why', async () => {
    const { client } = daemon((request) =>
      request.type === 'conversation_steer'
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
});
