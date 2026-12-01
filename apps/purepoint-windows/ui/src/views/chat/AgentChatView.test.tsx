import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, Snapshot } from '../../protocol';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import { AgentChatView } from './AgentChatView.tsx';

const snapshot: Snapshot = {
  schema_version: 1,
  agent_id: 'ag-1',
  revision: 5,
  thread: { driver: 'claude', native_session_id: 's1', model: 'claude-x' },
  capabilities: {
    streaming: true,
    interrupt: true,
    approvals: true,
    questions: true,
    resume: true,
  },
  turn: { id: 't1', status: 'running', acknowledged: true, started_at_ms: 1 },
  items: [
    { id: 'u1', turn_id: 't1', status: 'completed', type: 'user_message', text: 'fix the test' },
    {
      id: 'c1',
      turn_id: 't1',
      status: 'completed',
      type: 'command',
      command: 'cargo test',
      output: 'ok',
      exit_code: 0,
    },
    {
      id: 'f1',
      turn_id: 't1',
      status: 'completed',
      type: 'file_change',
      changes: [{ path: 'src/lib.rs', kind: 'modify', diff: '-old\n+new\n' }],
    },
  ],
  requests: [
    {
      id: 'r1',
      turn_id: 't1',
      kind: 'command',
      title: 'Run a command',
      detail: 'git push',
      options: [
        { id: 'allow', label: 'Allow once', kind: 'allow_once' },
        { id: 'deny', label: 'Deny', kind: 'deny' },
      ],
      status: 'pending',
    },
  ],
};

function daemon(current: () => Snapshot) {
  const sent: Request[] = [];
  const client: DaemonRequester = {
    send: vi.fn((request: Request): Promise<Response> => {
      sent.push(request);
      if (request.type === 'conversation_get') {
        return Promise.resolve({ type: 'conversation', snapshot: current() });
      }
      if (request.type === 'conversation_poll') {
        return Promise.resolve({
          type: 'conversation_updates',
          agent_id: 'ag-1',
          revision: request.after_revision,
          events: [],
        });
      }
      if (request.type === 'conversation_send') {
        return Promise.resolve({ type: 'conversation_sent', agent_id: 'ag-1', turn_id: 't2' });
      }
      return Promise.resolve({ type: 'ok' });
    }),
  };
  return { client, sent };
}

function renderChat(client: DaemonRequester) {
  return render(
    <AgentChatView agentId="ag-1" agentName="Chris" agentType="claude" client={client} />,
  );
}

describe('AgentChatView', () => {
  it('given a conversation should show its message, command and edit', async () => {
    const { client } = daemon(() => snapshot);

    renderChat(client);

    expect(await screen.findByText('fix the test')).toBeInTheDocument();
    expect(screen.getByText('cargo test')).toBeInTheDocument();
    expect(screen.getByText('src/lib.rs')).toBeInTheDocument();
    expect(screen.getByText('+new')).toBeInTheDocument();
  });

  it('given a pending approval should send the chosen option back to the daemon', async () => {
    const { client, sent } = daemon(() => snapshot);
    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: 'Allow once' }));

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'r1',
        decision: { option_id: 'allow' },
      });
    });
  });

  it('given a typed message and Enter should send it and clear the box', async () => {
    const { client, sent } = daemon(() => ({ ...snapshot, requests: [] }));
    renderChat(client);
    const box = await screen.findByRole('textbox', { name: 'Message Chris' });

    fireEvent.change(box, { target: { value: 'also update the docs' } });
    await act(async () => {
      fireEvent.keyDown(box, { key: 'Enter' });
      await Promise.resolve();
    });

    expect(sent).toContainEqual({
      type: 'conversation_send',
      agent_id: 'ag-1',
      text: 'also update the docs',
    });
    expect(box).toHaveValue('');
  });

  it('given a running turn and an empty box should offer Stop, which interrupts the turn', async () => {
    const { client, sent } = daemon(() => ({ ...snapshot, requests: [] }));
    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: 'Stop' }));

    await waitFor(() => {
      expect(sent).toContainEqual({ type: 'conversation_interrupt', agent_id: 'ag-1' });
    });
  });

  it('given a question should answer with the picked choice', async () => {
    const question: Snapshot = {
      ...snapshot,
      requests: [
        {
          id: 'r2',
          kind: 'question',
          title: 'Question',
          status: 'pending',
          questions: [
            {
              id: 'q0',
              question: 'Where should focus go?',
              options: [{ label: 'Stay' }, { label: 'Move' }],
              multi_select: false,
              allow_custom: false,
            },
          ],
        },
      ],
    };
    const { client, sent } = daemon(() => question);
    renderChat(client);

    fireEvent.click(await screen.findByRole('radio', { name: /Move/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Answer' }));

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'r2',
        decision: { answers: { q0: ['Move'] } },
      });
    });
  });

  it('given a daemon that refuses should show its reason', async () => {
    const client: DaemonRequester = {
      send: () => Promise.resolve({ type: 'error', code: 'AGENT_NOT_FOUND', message: 'gone' }),
    };

    renderChat(client);

    expect(await screen.findByRole('alert')).toHaveTextContent('gone');
  });

  it('given a message the agent has not taken yet should say it is starting, not working', async () => {
    const { client } = daemon(() => ({
      ...snapshot,
      requests: [],
      turn: { id: 't1', status: 'running', acknowledged: false, started_at_ms: 1 },
    }));

    renderChat(client);

    expect(await screen.findByRole('status')).toHaveTextContent('Starting Claude Code…');
  });

  it('given a turn that failed for lack of a sign-in should say how to fix it', async () => {
    const { client } = daemon(() => ({
      ...snapshot,
      requests: [],
      turn: {
        id: 't1',
        status: 'failed',
        acknowledged: true,
        started_at_ms: 1,
        error: '401 Unauthorized',
        failure: 'auth',
      },
    }));

    renderChat(client);

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Claude Code is not signed in. Sign in from a terminal, then send the message again.',
    );
  });

  it('given a long conversation cut to its newest items should say how many are not shown', async () => {
    const { client, sent } = daemon(() => ({ ...snapshot, omitted_items: 12 }));

    renderChat(client);

    expect(await screen.findByRole('note')).toHaveTextContent('12 earlier items are not shown');
    expect(sent[0]).toEqual({ type: 'conversation_get', agent_id: 'ag-1', limit: 400 });
  });

  it('given changes since the revision it holds should apply them without refetching', async () => {
    const sent: Request[] = [];
    const client: DaemonRequester = {
      send: (request: Request): Promise<Response> => {
        sent.push(request);
        if (request.type === 'conversation_get') {
          return Promise.resolve({ type: 'conversation', snapshot: { ...snapshot, requests: [] } });
        }
        if (request.type === 'conversation_poll' && request.after_revision === 5) {
          return Promise.resolve({
            type: 'conversation_updates',
            agent_id: 'ag-1',
            revision: 7,
            events: [
              {
                type: 'item',
                item: { id: 'a1', status: 'running', type: 'assistant_message', text: 'All ' },
              },
              { type: 'text_delta', item_id: 'a1', text: 'green.' },
            ],
          });
        }
        return Promise.resolve({
          type: 'conversation_updates',
          agent_id: 'ag-1',
          revision: 7,
          events: [],
        });
      },
    };

    renderChat(client);

    expect(await screen.findByText('All green.', {}, { timeout: 3000 })).toBeInTheDocument();
    expect(sent.filter((request) => request.type === 'conversation_get')).toHaveLength(1);
    expect(sent).toContainEqual({
      type: 'conversation_poll',
      agent_id: 'ag-1',
      after_revision: 5,
      limit: 400,
    });
  });
});
