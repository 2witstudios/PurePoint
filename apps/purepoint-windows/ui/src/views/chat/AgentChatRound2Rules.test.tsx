// CLI parity round 2 rules in the agent chat (decisions 4–6, 9, 10): rewind waits for any turn,
// Claude's "Restore files and conversation", the 80% limit chip, OpenCode's MCP rows and the Codex
// `/` menu's commands that wait for the turn.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Snapshot } from '../../protocol';
import { announced, chat, daemon, renderChat, result } from './agentChatTestHarness.tsx';

const files = {
  id: 'files',
  label: 'Restore files',
  description: 'Puts files Claude edited back.',
  restores_files: true,
  rewinds_conversation: false,
};
const both = {
  id: 'both',
  label: 'Restore files and conversation',
  description: 'Puts files back and forgets this message and everything after it.',
  restores_files: true,
  rewinds_conversation: true,
};
const items = (rewind: string[], turn = 't1'): Snapshot['items'] => [
  {
    id: 'u1',
    turn_id: turn,
    status: 'completed',
    type: 'user_message',
    text: 'fix the test',
    rewind,
  },
  { id: 'a1', turn_id: turn, status: 'completed', type: 'assistant_message', text: 'Done.' },
];

describe('rewind', () => {
  it('given Claude working should wait, saying when each option is available', async () => {
    const fake = daemon(() =>
      chat({
        running: true,
        capabilities: { rewind: true },
        session: { rewind_options: [files, both] },
        items: items(['files', 'both'], 't2'),
      }),
    );
    renderChat(fake.client);
    fireEvent.click(await screen.findByRole('button', { name: 'Rewind options for this message' }));
    const menu = screen.getByRole('menu', { name: 'Rewind to before this message' });
    const options = within(menu).getAllByRole('menuitem');
    expect(options.map((option) => option.getAttribute('aria-disabled'))).toEqual(['true', 'true']);
    expect(options[0]).toHaveTextContent('Available when Claude Code finishes the turn.');
    fireEvent.click(options[1] ?? menu);
    expect(fake.actions()).toEqual([]);
  });

  it('given Restore files and conversation should restore both and put the message back', async () => {
    const fake = daemon(() =>
      chat({
        capabilities: { rewind: true },
        session: { rewind_options: [files, both] },
        items: items(['files', 'both']),
      }),
    );
    renderChat(fake.client);
    fireEvent.click(await screen.findByRole('button', { name: 'Rewind options for this message' }));
    fireEvent.click(screen.getByRole('menuitem', { name: /Restore files and conversation/ }));
    await waitFor(() => {
      expect(announced()).toBe(
        'Restored files and rewound the conversation. Message is back in the composer',
      );
    });
    expect(fake.actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'rewind', item_id: 'u1', option_id: 'both' },
    });
    expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveValue('fix the test');
  });
});

describe('limits and MCP', () => {
  it('given a Codex window at 82% should show the Limit chip', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        session: {
          rate_limits: [
            { id: 'primary', label: '5-hour limit', status: 'ok', utilization: 0.82 },
            { id: 'secondary', label: 'Weekly limit', status: 'ok', utilization: 0.3 },
          ],
        },
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    expect(
      await screen.findByRole('button', { name: 'Usage limit 82 percent used. Show limits' }),
    ).toHaveTextContent('Limit 82%');
  });

  it('given OpenCode MCP servers should offer Sign in and Reconnect', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'acp',
        capabilities: { mcp_actions: true },
        session: {
          usage: { context_used: 1_000, context_window: 200_000 },
          mcp_servers: [
            { name: 'linear', status: 'needs_auth' },
            { name: 'sentry', status: 'failed' },
          ],
        },
      }),
    );
    renderChat(fake.client, undefined, 'opencode');
    fireEvent.click(await screen.findByRole('button', { name: /Context used/ }));
    const popover = screen.getByTestId('agent-chat-usage');
    expect(within(popover).getByRole('button', { name: 'Sign in to linear' })).toBeInTheDocument();
    fireEvent.click(within(popover).getByRole('button', { name: 'Reconnect sentry' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({ action: { type: 'mcp_reconnect', server: 'sentry' } }),
      );
    });
  });

  it('given Sign in on an OpenCode MCP server should ask the daemon to authenticate it and open the URL it hands back', async () => {
    const url = 'http://127.0.0.1:55001/authorize?client_id=c1&state=s1';
    const fake = daemon(
      () =>
        chat({
          driver: 'acp',
          capabilities: { mcp_actions: true },
          session: {
            usage: { context_used: 1_000, context_window: 200_000 },
            mcp_servers: [{ name: 'linear', status: 'needs_auth' }],
          },
        }),
      (request) =>
        request.type === 'conversation_action' && request.action.type === 'mcp_authenticate'
          ? result({ type: 'auth_url', url })
          : undefined,
    );
    const openUrl = vi.fn();
    renderChat(fake.client, { openUrl }, 'opencode');
    fireEvent.click(await screen.findByRole('button', { name: /Context used/ }));
    const popover = screen.getByTestId('agent-chat-usage');
    fireEvent.click(within(popover).getByRole('button', { name: 'Sign in to linear' }));
    await waitFor(() => {
      expect(openUrl).toHaveBeenCalledWith(url);
    });
    expect(fake.actions()).toContainEqual(
      expect.objectContaining({ action: { type: 'mcp_authenticate', server: 'linear' } }),
    );
    expect(openUrl).toHaveBeenCalledTimes(1);
  });
});

describe('the Codex / menu', () => {
  const commands = [
    { name: 'review', description: 'Review uncommitted changes', kind: 'command' as const },
    { name: 'goal', description: 'Set a goal', kind: 'command' as const },
  ];

  it('given a running turn should dim the commands Codex refuses until it ends', async () => {
    const fake = daemon(() => chat({ driver: 'codex', running: true, session: { commands } }));
    renderChat(fake.client, undefined, 'codex');
    const box = await screen.findByRole('combobox', { name: 'Message Codex' });
    fireEvent.change(box, { target: { value: '/', selectionStart: 1 } });
    const list = await screen.findByRole('listbox', { name: 'Commands' });
    const review = within(list).getByRole('option', { name: /\/review/ });
    expect(review).toHaveAttribute('aria-disabled', 'true');
    expect(review).toHaveTextContent('after this turn');
    const goal = within(list).getByRole('option', { name: /\/goal/ });
    expect(goal).not.toHaveAttribute('aria-disabled');
    expect(goal).not.toHaveTextContent('after this turn');
    fireEvent.click(review);
    expect(box).toHaveValue('/');
  });

  it('given no turn running should offer every command', async () => {
    const fake = daemon(() => chat({ driver: 'codex', session: { commands } }));
    renderChat(fake.client, undefined, 'codex');
    const box = await screen.findByRole('combobox', { name: 'Message Codex' });
    fireEvent.change(box, { target: { value: '/', selectionStart: 1 } });
    const list = await screen.findByRole('listbox', { name: 'Commands' });
    expect(within(list).queryByText('after this turn')).not.toBeInTheDocument();
  });
});

describe('keyboard paths', () => {
  it('should open Usage, Limits and the shells popover with ↓', async () => {
    const fake = daemon(() =>
      chat({
        session: {
          usage: { context_used: 1_000, context_window: 200_000 },
          rate_limits: [{ id: 'w', label: 'Weekly limit', status: 'warning', utilization: 0.9 }],
          background_tasks: [
            { id: 'b1', kind: 'shell', description: 'npm run dev', status: 'running' },
          ],
        },
      }),
    );
    renderChat(fake.client);
    const usage = await screen.findByRole('button', { name: /Context used/ });
    fireEvent.keyDown(usage, { key: 'ArrowDown' });
    expect(screen.getByTestId('agent-chat-usage')).toBeInTheDocument();
    fireEvent.keyDown(document.activeElement ?? usage, { key: 'Escape' });
    const limit = screen.getByRole('button', { name: /Usage limit 90 percent/ });
    fireEvent.keyDown(limit, { key: 'ArrowDown' });
    expect(limit).toHaveAttribute('aria-expanded', 'true');
    const shells = screen.getByRole('button', { name: '1 background shell running' });
    fireEvent.keyDown(shells, { key: 'ArrowDown' });
    expect(screen.getByRole('dialog', { name: 'Background shells' })).toBeInTheDocument();
  });
});

describe('provider errors', () => {
  it('given a failed turn should offer Retry on its error notice', async () => {
    const base = chat();
    const fake = daemon(() => ({
      ...base,
      turn: {
        id: 't1',
        status: 'failed',
        acknowledged: true,
        started_at_ms: 1,
        ended_at_ms: 2,
      },
      items: [
        ...base.items,
        {
          id: 'n1',
          turn_id: 't1',
          status: 'completed',
          type: 'notice',
          level: 'error',
          text: 'API Error: 529 Overloaded',
        },
      ],
    }));
    renderChat(fake.client);
    const alerts = await screen.findAllByRole('alert');
    const notice = alerts.find(
      (alert) => alert.closest('.agent-chat-notice') !== null,
    )?.parentElement;
    if (notice == null) throw new Error('no error notice');
    expect(notice).toHaveTextContent('API Error: 529 Overloaded');
    fireEvent.click(within(notice).getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({ type: 'conversation_retry', agent_id: 'ag-1' });
    });
  });
});
