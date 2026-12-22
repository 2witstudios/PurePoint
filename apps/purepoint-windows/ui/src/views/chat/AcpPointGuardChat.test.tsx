// The ACP Point Guard composer (moved out of AgentChatView.test.tsx): it sends through the
// selected Point Guard session and honors its permission result.
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { JsonValue } from '../../model/piChatDomain.ts';
import type { Snapshot } from '../../protocol';
import { AcpPointGuardChat } from './AcpPointGuardChat.tsx';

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

const idle = (extra: Partial<Snapshot> = {}): Snapshot => ({
  ...snapshot,
  turn: { id: 't1', status: 'completed', acknowledged: true, started_at_ms: 1, ended_at_ms: 2 },
  requests: [],
  ...extra,
});

/** A chat with no messages and no turn yet. */
function fresh(): Snapshot {
  const chat = idle({ items: [] });
  delete chat.turn;
  return chat;
}

async function typeInto(box: HTMLElement, value: string) {
  await act(async () => {
    fireEvent.change(box, { target: { value, selectionStart: value.length } });
    await Promise.resolve();
  });
}

describe('ACP Point Guard composer', () => {
  it('sends through the selected Point Guard session and honors its permission result', async () => {
    const selected = { session: 'pg-1', sessions: ['pg-1'], label: 'Pi (ACP)', cwd: '/project' };
    let canSend = false;
    const chat = {
      pointGuardRequest: vi.fn(
        (op: string, fields: Record<string, JsonValue>): Promise<JsonValue> => {
          if (op === 'point_guard_get') {
            return Promise.resolve({
              type: 'conversation',
              snapshot: { ...fresh(), agent_id: selected.session, thread: { driver: 'acp' } },
            });
          }
          if (op === 'point_guard_poll') {
            return Promise.resolve({
              type: 'conversation_updates',
              agent_id: selected.session,
              revision: 5,
              events: [],
            });
          }
          if (op === 'point_guard_send' && fields.session === selected.session) {
            if (!canSend) return Promise.reject(new Error('Point Guard chat permission changed.'));
            return Promise.resolve({
              type: 'conversation_sent',
              agent_id: selected.session,
              turn_id: 'turn-1',
            });
          }
          return Promise.reject(new Error(`Unexpected Point Guard operation: ${op}`));
        },
      ),
    };
    render(
      <AcpPointGuardChat
        chat={chat}
        selection={selected}
        compact={false}
        expanded
        onToggle={vi.fn()}
        isFocused
      />,
    );

    const composer = await screen.findByRole('combobox');
    await typeInto(composer, 'Check the release');
    const send = screen.getByRole('button', { name: 'Send message' });
    fireEvent.click(send);

    expect(await screen.findByText('Point Guard chat permission changed.')).toBeInTheDocument();
    const request = [
      'point_guard_send',
      { agent_id: 'pg-1', session: 'pg-1', text: 'Check the release', expected_session_id: '' },
    ];
    const mutations = () =>
      chat.pointGuardRequest.mock.calls.filter(
        ([op]) => op !== 'point_guard_get' && op !== 'point_guard_poll',
      );
    expect(mutations()).toEqual([request]);
    expect(composer).toHaveValue('Check the release');

    canSend = true;
    fireEvent.click(send);
    await waitFor(() => {
      expect(composer).toHaveValue('');
    });
    expect(mutations()).toEqual([request, request]);
  });
});
