// A fake daemon and chat snapshot for the agent chat view tests (CLI parity rounds 1 and 2).
import { render, screen } from '@testing-library/react';
import { vi } from 'vitest';
import type { Capabilities, Request, Response, SessionInfo, Snapshot } from '../../protocol';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import { type AgentChatHost, AgentChatView } from './AgentChatView.tsx';

const capabilities: Capabilities = {
  streaming: true,
  interrupt: true,
  approvals: true,
  questions: true,
  resume: true,
};

export function chat(
  extra: {
    session?: SessionInfo;
    capabilities?: Partial<Capabilities>;
    running?: boolean;
    driver?: Snapshot['thread']['driver'];
    items?: Snapshot['items'];
  } = {},
): Snapshot {
  return {
    schema_version: 1,
    agent_id: 'ag-1',
    revision: 5,
    thread: { driver: extra.driver ?? 'claude', native_session_id: 's1' },
    capabilities: { ...capabilities, ...extra.capabilities },
    turn: extra.running
      ? { id: 't2', status: 'running', acknowledged: true, started_at_ms: Date.now() }
      : { id: 't1', status: 'completed', acknowledged: true, started_at_ms: 1, ended_at_ms: 2 },
    items: extra.items ?? [
      {
        id: 'u1',
        turn_id: 't1',
        status: 'completed',
        type: 'user_message',
        text: 'fix the test',
      },
      { id: 'a1', turn_id: 't1', status: 'completed', type: 'assistant_message', text: 'Done.' },
    ],
    requests: [],
    ...(extra.session === undefined ? {} : { session: extra.session }),
  };
}

export function daemon(
  current: () => Snapshot,
  answer?: (request: Request) => Response | undefined,
) {
  const sent: Request[] = [];
  const client: DaemonRequester = {
    send: vi.fn((request: Request): Promise<Response> => {
      sent.push(request);
      const custom = answer?.(request);
      if (custom !== undefined) return Promise.resolve(custom);
      if (request.type === 'conversation_get') {
        return Promise.resolve({ type: 'conversation', snapshot: current() });
      }
      if (request.type === 'conversation_poll') {
        // A newer snapshot arrives whole, as after a reset.
        const latest = current();
        if (latest.revision > request.after_revision) {
          return Promise.resolve({ type: 'conversation', snapshot: latest });
        }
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
  return { client, sent, actions };
}

export function result(
  result: Extract<Response, { type: 'conversation_action_result' }>['result'],
) {
  return { type: 'conversation_action_result' as const, agent_id: 'ag-1', result };
}

export function renderChat(client: DaemonRequester, host?: AgentChatHost, agentType = 'claude') {
  return render(
    <AgentChatView agentId="ag-1" agentName="" agentType={agentType} client={client} host={host} />,
  );
}

export const announced = () => screen.getByTestId('agent-chat-announcement').textContent;
