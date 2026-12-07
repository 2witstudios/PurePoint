// The CLI-parity controls in the agent chat (round 1): effort, ⚙ Options, Shift+Tab, the ⋯ menu,
// rewind, the status pill's pauses, limits, usage additions and background shells.
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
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

function chat(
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

function daemon(current: () => Snapshot, answer?: (request: Request) => Response | undefined) {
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

function result(result: Extract<Response, { type: 'conversation_action_result' }>['result']) {
  return { type: 'conversation_action_result' as const, agent_id: 'ag-1', result };
}

function renderChat(client: DaemonRequester, host?: AgentChatHost, agentType = 'claude') {
  return render(
    <AgentChatView agentId="ag-1" agentName="" agentType={agentType} client={client} host={host} />,
  );
}

const announced = () => screen.getByTestId('agent-chat-announcement').textContent;

const modes: SessionInfo = {
  modes: [
    { id: 'default', label: 'Ask first' },
    { id: 'acceptEdits', label: 'Accept edits' },
    { id: 'plan', label: 'Plan' },
  ],
  current_mode: 'default',
  mode_cycle: ['default', 'acceptEdits', 'plan'],
};

describe('effort chip', () => {
  const session: SessionInfo = {
    models: [{ id: 'opus', label: 'Opus 5.5' }],
    current_model: 'opus',
    efforts: [
      { id: 'low', label: 'Low' },
      { id: 'high', label: 'High' },
    ],
    current_effort: 'high',
  };

  it('given set_effort and efforts should list them under the model and send the choice', async () => {
    const { client, actions } = daemon(() =>
      chat({ session, capabilities: { set_effort: true, set_model: true } }),
    );
    renderChat(client);
    const chip = await screen.findByRole('button', { name: 'Effort: High' });
    fireEvent.keyDown(chip, { key: 'ArrowDown' });
    const menu = screen.getByRole('menu', { name: 'Effort · Opus 5.5' });
    expect(within(menu).getByRole('menuitemradio', { name: 'High' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    fireEvent.keyDown(menu, { key: 'Home' });
    fireEvent.keyDown(menu, { key: 'Enter' });
    expect(actions()).toContainEqual({
      type: 'conversation_set_effort',
      agent_id: 'ag-1',
      effort: 'low',
    });
    expect(announced()).toBe('Effort: Low');
    expect(document.activeElement).toBe(chip);
  });

  it('given no efforts for the model or no capability should hide it', async () => {
    const { client } = daemon(() =>
      chat({ session: { ...session, efforts: [] }, capabilities: { set_effort: true } }),
    );
    renderChat(client);
    await screen.findByRole('combobox', { name: 'Message Claude' });
    expect(screen.queryByRole('button', { name: /^Effort/ })).toBeNull();

    const other = daemon(() => chat({ session }));
    renderChat(other.client);
    await waitFor(() => {
      expect(screen.getAllByRole('combobox', { name: 'Message Claude' })).toHaveLength(2);
    });
    expect(screen.queryByRole('button', { name: /^Effort/ })).toBeNull();
  });

  it('announces a model change that moves the effort', async () => {
    let current = chat({ session, capabilities: { set_effort: true, set_model: true } });
    const { client } = daemon(
      () => current,
      (request) =>
        request.type === 'conversation_poll' && current.revision > request.after_revision
          ? { type: 'conversation', snapshot: current }
          : undefined,
    );
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      renderChat(client);
      await screen.findByRole('button', { name: 'Effort: High' });
      current = chat({
        session: {
          ...session,
          models: [
            { id: 'opus', label: 'Opus 5.5' },
            { id: 'haiku', label: 'Haiku 4.5' },
          ],
          current_model: 'haiku',
          efforts: [],
        },
        capabilities: { set_effort: true, set_model: true },
      });
      current = { ...current, revision: 6 };
      await act(async () => {
        await vi.advanceTimersByTimeAsync(3000);
      });
      await waitFor(() => {
        expect(announced()).toBe('Model: Haiku 4.5. Effort unavailable');
      });
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('options', () => {
  const settings: SessionInfo['settings'] = [
    {
      id: 'sandbox',
      label: 'Sandbox',
      kind: 'choice',
      choices: [
        { id: 'read-only', label: 'Read only' },
        { id: 'workspace-write', label: 'Workspace write' },
        { id: 'full', label: 'Full access' },
      ],
      current: 'workspace-write',
      applies: 'next_turn',
    },
    {
      id: 'output_style',
      label: 'Output style',
      kind: 'choice',
      choices: ['Default', 'Proactive', 'Concise', 'Explanatory', 'Learning'].map((label) => ({
        id: label.toLowerCase(),
        label,
      })),
      current: 'default',
      applies: 'next_turn',
    },
    {
      id: 'fast_mode',
      label: 'Fast mode',
      description: 'Unavailable on this plan',
      kind: 'toggle',
      current: 'false',
      applies: 'immediately',
    },
  ];

  it('given settings should open Options with a row each and send every change', async () => {
    const { client, actions } = daemon(() => chat({ session: { settings } }));
    renderChat(client);
    const chip = await screen.findByRole('button', { name: 'Options' });
    fireEvent.click(chip);
    const dialog = screen.getByRole('dialog', { name: 'Options' });

    const sandbox = within(dialog).getByRole('radiogroup', { name: 'Sandbox' });
    const write = within(sandbox).getByRole('radio', { name: 'Workspace write' });
    expect(write).toHaveAttribute('aria-checked', 'true');
    expect(write).toHaveAttribute('tabindex', '0');
    fireEvent.keyDown(write, { key: 'ArrowRight' });
    const full = within(sandbox).getByRole('radio', { name: 'Full access' });
    expect(full).toHaveAttribute('aria-checked', 'true');
    expect(document.activeElement).toBe(full);
    fireEvent.click(within(sandbox).getByRole('radio', { name: 'Read only' }));

    fireEvent.change(within(dialog).getByRole('combobox', { name: 'Output style' }), {
      target: { value: 'concise' },
    });
    const fast = within(dialog).getByRole('switch', { name: 'Fast mode' });
    expect(fast).toHaveAccessibleDescription('Unavailable on this plan');
    fireEvent.click(fast);
    expect(fast).toHaveAttribute('aria-checked', 'true');

    const set = (setting_id: string, value: string) => ({
      type: 'conversation_set_setting',
      agent_id: 'ag-1',
      setting_id,
      value,
    });
    expect(actions()).toEqual([
      set('sandbox', 'full'),
      set('sandbox', 'read-only'),
      set('output_style', 'concise'),
      set('fast_mode', 'true'),
    ]);
    expect(announced()).toBe('Fast mode: On');

    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Options' })).toBeNull();
    expect(document.activeElement).toBe(chip);
  });

  it('given a refused change should show the reported value again', async () => {
    const { client } = daemon(
      () => chat({ session: { settings } }),
      (request) =>
        request.type === 'conversation_set_setting'
          ? { type: 'error', code: 'INVALID_STATE', message: 'not now' }
          : undefined,
    );
    renderChat(client);
    fireEvent.click(await screen.findByRole('button', { name: 'Options' }));
    const sandbox = screen.getByRole('radiogroup', { name: 'Sandbox' });
    fireEvent.click(within(sandbox).getByRole('radio', { name: 'Read only' }));
    await waitFor(() => {
      expect(within(sandbox).getByRole('radio', { name: 'Workspace write' })).toHaveAttribute(
        'aria-checked',
        'true',
      );
    });
    expect(screen.getByRole('alert')).toHaveTextContent('not now');
  });

  it('given no settings should show no Options chip', async () => {
    const { client } = daemon(() => chat());
    renderChat(client);
    await screen.findByRole('combobox', { name: 'Message Claude' });
    expect(screen.queryByRole('button', { name: 'Options' })).toBeNull();
  });
});

describe('Shift+Tab', () => {
  const caps = { set_mode: true };

  it('given the composer focused should step to the next mode, flash the chip and announce it', async () => {
    const { client, actions } = daemon(() => chat({ session: modes, capabilities: caps }));
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    fireEvent.change(box, { target: { value: 'half typed' } });
    const tab = fireEvent.keyDown(box, { key: 'Tab', shiftKey: true });
    expect(tab).toBe(false);
    expect(actions()).toEqual([
      { type: 'conversation_set_mode', agent_id: 'ag-1', mode: 'acceptEdits' },
    ]);
    expect(announced()).toBe('Mode: Accept edits');
    expect(screen.getByRole('button', { name: 'Mode: Ask first' })).toHaveAttribute(
      'data-cue',
      'flash',
    );
    expect(box).toHaveValue('half typed');
  });

  it('given a / menu open should do nothing', async () => {
    const { client, actions } = daemon(() =>
      chat({
        session: { ...modes, commands: [{ name: 'compact', kind: 'command' }] },
        capabilities: caps,
      }),
    );
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    fireEvent.change(box, { target: { value: '/', selectionStart: 1 } });
    await screen.findByRole('listbox', { name: 'Commands' });
    expect(fireEvent.keyDown(box, { key: 'Tab', shiftKey: true })).toBe(false);
    expect(actions()).toEqual([]);
    expect(box).toHaveValue('/');
  });

  it('given Esc first should leave the composer as usual and say so', async () => {
    const { client, actions } = daemon(() => chat({ session: modes, capabilities: caps }));
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    fireEvent.keyDown(box, { key: 'Escape' });
    fireEvent.keyDown(box, { key: 'Shift' });
    expect(fireEvent.keyDown(box, { key: 'Tab', shiftKey: true })).toBe(true);
    expect(actions()).toEqual([]);
    expect(announced()).toBe('Left the message box');
    // The escape lasts one key: the next Shift+Tab steps the mode again.
    fireEvent.keyDown(box, { key: 'Tab', shiftKey: true });
    expect(actions()).toHaveLength(1);
  });

  it('given Codex with a turn running should refuse, shake the chip and say why', async () => {
    const { client, actions } = daemon(() =>
      chat({
        driver: 'codex',
        running: true,
        session: { ...modes, mode_cycle: ['default', 'plan'] },
        capabilities: caps,
      }),
    );
    renderChat(client, undefined, 'codex');
    const box = await screen.findByRole('combobox', { name: 'Message Codex' });
    fireEvent.keyDown(box, { key: 'Tab', shiftKey: true });
    expect(actions()).toEqual([]);
    expect(announced()).toBe('Mode can’t change while Codex is working');
    const chip = screen.getByRole('button', { name: 'Mode: Ask first' });
    expect(chip).toHaveAttribute('data-cue', 'shake');
    expect(chip).toHaveAttribute('aria-disabled', 'true');

    fireEvent.click(chip);
    fireEvent.click(screen.getByRole('menuitemradio', { name: /Plan/ }));
    expect(actions()).toEqual([]);
  });

  it('given no mode cycle should leave Shift+Tab to the browser', async () => {
    const { client, actions } = daemon(() =>
      chat({ session: { ...modes, mode_cycle: [] }, capabilities: caps }),
    );
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    expect(fireEvent.keyDown(box, { key: 'Tab', shiftKey: true })).toBe(true);
    expect(actions()).toEqual([]);
  });
});

describe('⋯ menu', () => {
  const all = {
    list_sessions: true,
    fork: true,
    rename: true,
    stats: true,
    saved_permissions: true,
  };

  it('given running shells without stop_task should list them without Stop', async () => {
    const { client } = daemon(() =>
      chat({
        session: {
          background_tasks: [
            {
              id: 'b1',
              kind: 'shell',
              description: 'dev',
              command: 'npm run dev',
              status: 'running',
            },
          ],
        },
      }),
    );
    renderChat(client);
    fireEvent.click(await screen.findByRole('button', { name: '1 background shell running' }));
    const dialog = screen.getByRole('dialog', { name: 'Background shells' });
    expect(within(dialog).getByText('npm run dev')).toBeInTheDocument();
    expect(within(dialog).queryByRole('button', { name: /^Stop/ })).toBeNull();
  });

  it('given no session capabilities should show no ⋯', async () => {
    const { client } = daemon(() => chat());
    renderChat(client);
    await screen.findByRole('combobox', { name: 'Message Claude' });
    expect(screen.queryByRole('button', { name: 'More options' })).toBeNull();
  });

  it('given a host that cannot open chats should offer neither Fork nor Open', async () => {
    const { client } = daemon(
      () => chat({ capabilities: { fork: true, list_sessions: true } }),
      (request) =>
        request.type === 'conversation_action' && request.action.type === 'list_sessions'
          ? result({ type: 'sessions', sessions: [{ id: 's0', cwd: '/w', label: 'Other' }] })
          : undefined,
    );
    renderChat(client);
    fireEvent.click(await screen.findByRole('button', { name: 'More options' }));
    expect(screen.queryByRole('menuitem', { name: 'Fork this chat' })).toBeNull();
    fireEvent.click(screen.getByRole('menuitem', { name: 'Sessions…' }));
    const dialog = screen.getByRole('dialog', { name: 'Sessions' });
    await within(dialog).findByText('Other');
    expect(within(dialog).queryByRole('button', { name: 'Open Other' })).toBeNull();
  });

  it('opens Sessions, marks this chat Current and opens another in a new tab', async () => {
    const openAgent = vi.fn();
    const { client, actions } = daemon(
      () => chat({ capabilities: all, session: { title: 'Fix the test' } }),
      (request) => {
        if (request.type !== 'conversation_action') return undefined;
        if (request.action.type === 'list_sessions') {
          return result({
            type: 'sessions',
            sessions: [
              { id: 's1', cwd: '/w', label: 'Fix the test' },
              { id: 's0', cwd: '/w', label: 'Map the browser code' },
            ],
          });
        }
        return result({ type: 'spawned', agent_id: 'ag-7' });
      },
    );
    renderChat(client, { openAgent });
    const more = await screen.findByRole('button', { name: 'More options' });
    fireEvent.keyDown(more, { key: 'ArrowDown' });
    const menu = screen.getByRole('menu');
    expect(
      within(menu)
        .getAllByRole('menuitem')
        .map((item) => item.textContent),
    ).toEqual(['Sessions…', 'Fork this chat', 'Rename…', 'Stats', 'Saved permissions']);
    fireEvent.keyDown(menu, { key: 'Enter' });
    const dialog = await screen.findByRole('dialog', { name: 'Sessions' });
    await within(dialog).findByText('Current');
    expect(within(dialog).queryByRole('button', { name: 'Open Fix the test' })).toBeNull();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Open Map the browser code' }));
    await waitFor(() => {
      expect(openAgent).toHaveBeenCalledWith('ag-7');
    });
    expect(actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'open_session', session_id: 's0' },
    });
    expect(announced()).toBe('Opened “Map the browser code” in a new tab');
    expect(screen.queryByRole('dialog', { name: 'Sessions' })).toBeNull();
  });

  it('forks this chat into a new tab', async () => {
    const openAgent = vi.fn();
    const { client } = daemon(
      () => chat({ capabilities: { fork: true }, session: { title: 'Fix the test' } }),
      (request) =>
        request.type === 'conversation_action' && request.action.type === 'fork'
          ? result({ type: 'spawned', agent_id: 'ag-8' })
          : undefined,
    );
    renderChat(client, { openAgent });
    fireEvent.click(await screen.findByRole('button', { name: 'More options' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Fork this chat' }));
    await waitFor(() => {
      expect(openAgent).toHaveBeenCalledWith('ag-8');
    });
    expect(announced()).toBe('Forked “Fix the test” into a new tab');
  });

  it('renames the chat from a small popover; Esc cancels and returns focus', async () => {
    const { client, actions } = daemon(() =>
      chat({ capabilities: { rename: true }, session: { title: 'Old name' } }),
    );
    renderChat(client);
    const more = await screen.findByRole('button', { name: 'More options' });
    fireEvent.click(more);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Rename…' }));
    const field = screen.getByRole('textbox', { name: 'Chat name' });
    expect(document.activeElement).toBe(field);
    fireEvent.keyDown(field, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Rename' })).toBeNull();
    expect(document.activeElement).toBe(more);

    fireEvent.click(more);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Rename…' }));
    fireEvent.change(screen.getByRole('textbox', { name: 'Chat name' }), {
      target: { value: 'New name' },
    });
    fireEvent.submit(screen.getByRole('textbox', { name: 'Chat name' }));
    await waitFor(() => {
      expect(announced()).toBe('Renamed to “New name”');
    });
    expect(actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'rename', title: 'New name' },
    });
  });

  it('shows Stats and revokes a saved permission', async () => {
    const { client, actions } = daemon(
      () => chat({ capabilities: { stats: true, saved_permissions: true } }),
      (request) => {
        if (request.type !== 'conversation_action') return undefined;
        if (request.action.type === 'stats') {
          return result({
            type: 'stats',
            stats: {
              period: 'last 30 days',
              sessions: 42,
              messages: 311,
              tokens: {
                input_tokens: 18_400_000,
                output_tokens: 1_200_000,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                reasoning_tokens: 402_000,
              },
              cost: { amount: 48.12, currency: 'USD' },
              tools: [{ name: 'bash', calls: 5812, failures: 96 }],
            },
          });
        }
        if (request.action.type === 'saved_permissions') {
          return result({
            type: 'saved_permissions',
            rules: [{ id: 'p1', permission: 'shell', pattern: 'cargo test *', action: 'allow' }],
          });
        }
        return undefined;
      },
    );
    renderChat(client, { projectName: 'purepoint' }, 'opencode');
    const more = await screen.findByRole('button', { name: 'More options' });
    fireEvent.click(more);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Stats' }));
    const stats = screen.getByRole('dialog', { name: 'Stats' });
    await within(stats).findByText('Stats · purepoint · last 30 days');
    expect(within(stats).getByText('42')).toBeInTheDocument();
    expect(within(stats).getByText('$48.12')).toBeInTheDocument();
    expect(within(stats).getByText('402k')).toBeInTheDocument();
    expect(within(stats).getByText('5,812 · 96 failed')).toBeInTheDocument();

    fireEvent.click(more);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Saved permissions' }));
    const saved = screen.getByRole('dialog', { name: 'Saved permissions' });
    fireEvent.click(
      await within(saved).findByRole('button', { name: 'Revoke shell cargo test *' }),
    );
    await waitFor(() => {
      expect(announced()).toBe('Revoked shell cargo test *. OpenCode will ask again');
    });
    expect(actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'revoke_permission', id: 'p1' },
    });
  });
});

describe('rewind', () => {
  const files = {
    id: 'files',
    label: 'Restore files',
    description: 'Puts files Claude edited back to before this message.',
    restores_files: true,
    rewinds_conversation: false,
  };
  const conversation = {
    id: 'conversation',
    label: 'Rewind conversation',
    description: 'Claude forgets this message and everything after it.',
    restores_files: false,
    rewinds_conversation: true,
  };
  const items = (rewind: string[]): Snapshot['items'] => [
    { id: 'u1', status: 'completed', type: 'user_message', text: 'fix the test', rewind },
    { id: 'a1', status: 'completed', type: 'assistant_message', text: 'Done.' },
  ];

  it('offers the message’s rewind options with descriptions and sends the choice', async () => {
    const { client, actions } = daemon(() =>
      chat({
        capabilities: { rewind: true },
        session: { rewind_options: [files, conversation] },
        items: items(['files', 'conversation']),
      }),
    );
    renderChat(client);
    const button = await screen.findByRole('button', { name: 'Rewind options for this message' });
    fireEvent.keyDown(button, { key: 'ArrowDown' });
    const menu = screen.getByRole('menu', { name: 'Rewind to before this message' });
    expect(within(menu).getByRole('menuitem', { name: /Restore files/ })).toHaveTextContent(
      'Puts files Claude edited back to before this message.',
    );
    fireEvent.keyDown(menu, { key: 'End' });
    fireEvent.keyDown(menu, { key: 'Enter' });
    await waitFor(() => {
      expect(announced()).toBe('Conversation rewound. Message is back in the composer');
    });
    expect(actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'rewind', item_id: 'u1', option_id: 'conversation' },
    });
    expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveValue('fix the test');
  });

  it('given a message without rewind ids or no capability should show no ↺', async () => {
    const { client } = daemon(() =>
      chat({ session: { rewind_options: [files] }, items: items(['files']) }),
    );
    renderChat(client);
    await screen.findByText('fix the test');
    expect(screen.queryByRole('button', { name: 'Rewind options for this message' })).toBeNull();
  });

  it('after an OpenCode undo should offer Redo until the next message', async () => {
    const undo = {
      id: 'undo',
      label: 'Undo to here',
      description: 'Removes this message and everything after it, and undoes their file changes.',
      restores_files: true,
      rewinds_conversation: true,
    };
    const { client, actions } = daemon(() =>
      chat({
        driver: 'acp',
        capabilities: { rewind: true, redo: true },
        session: { rewind_options: [undo] },
        items: items(['undo']),
      }),
    );
    renderChat(client, undefined, 'opencode');
    fireEvent.click(await screen.findByRole('button', { name: 'Rewind options for this message' }));
    fireEvent.click(screen.getByRole('menuitem', { name: /Undo to here/ }));
    const row = await screen.findByTestId('agent-chat-undo');
    expect(row).toHaveTextContent('Undid 2 messages');
    expect(announced()).toBe('Undid 2 messages');
    fireEvent.click(within(row).getByRole('button', { name: 'Redo' }));
    await waitFor(() => {
      expect(screen.queryByTestId('agent-chat-undo')).toBeNull();
    });
    expect(actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'redo' },
    });
    expect(announced()).toBe('Redone. Messages and file changes restored');
  });

  it('given OpenCode working should list undo dimmed with why', async () => {
    const undo = {
      id: 'undo',
      label: 'Undo to here',
      description: 'Removes this message.',
      restores_files: true,
      rewinds_conversation: true,
    };
    const { client, actions } = daemon(() =>
      chat({
        driver: 'acp',
        running: true,
        capabilities: { rewind: true, redo: true },
        session: { rewind_options: [undo] },
        items: items(['undo']),
      }),
    );
    renderChat(client, undefined, 'opencode');
    fireEvent.click(await screen.findByRole('button', { name: 'Rewind options for this message' }));
    const item = screen.getByRole('menuitem', { name: /Undo to here/ });
    expect(item).toHaveAttribute('aria-disabled', 'true');
    expect(item).toHaveTextContent('Available when OpenCode finishes the turn.');
    fireEvent.click(item);
    expect(actions()).toEqual([]);
  });
});

describe('header status, limits, usage and shells', () => {
  it('given a retry should show the attempt in the pill with its status label', async () => {
    const { client } = daemon(() =>
      chat({
        running: true,
        session: {
          activity: {
            kind: 'retrying',
            message: 'api_retry',
            attempt: 2,
            max_attempts: 5,
            since_ms: Date.now(),
          },
        },
      }),
    );
    renderChat(client);
    const pill = await screen.findByRole('status', { name: 'Status: Retrying, attempt 2 of 5' });
    expect(pill).toHaveTextContent(/Retrying 2\/5 · 0:0\d/);
    expect(pill).toHaveAttribute('data-kind', 'warning');
  });

  it('given a warning window should show the Limit chip, which opens Usage at Limits', async () => {
    const { client } = daemon(() =>
      chat({
        session: {
          usage: { context_used: 76_000, context_window: 200_000 },
          rate_limits: [
            { id: 'five_hour', label: '5-hour limit', status: 'warning', utilization: 0.86 },
            { id: 'weekly', label: 'Weekly limit', status: 'ok', utilization: 0.41 },
          ],
        },
      }),
    );
    renderChat(client);
    const chip = await screen.findByRole('button', {
      name: 'Usage limit 86 percent used. Show limits',
    });
    expect(chip).toHaveTextContent('Limit 86%');
    fireEvent.click(chip);
    const limits = screen.getByTestId('agent-chat-limits');
    expect(document.activeElement).toBe(within(limits).getByText('Limits'));
    expect(within(limits).getByRole('meter', { name: '5-hour limit' })).toHaveAttribute(
      'aria-valuenow',
      '86',
    );
    expect(within(limits).getByRole('meter', { name: 'Weekly limit' })).toBeInTheDocument();
  });

  it('given windows all ok should show Limits in Usage but no chip', async () => {
    const { client } = daemon(() =>
      chat({
        session: {
          usage: { context_used: 1, context_window: 10 },
          rate_limits: [{ id: 'weekly', label: 'Weekly limit', status: 'ok', utilization: 0.4 }],
        },
      }),
    );
    renderChat(client);
    await screen.findByRole('button', { name: /Context used/ });
    expect(screen.queryByRole('button', { name: /Usage limit/ })).toBeNull();
  });

  it('reads the context breakdown when Usage opens and signs in to an MCP server', async () => {
    const openUrl = vi.fn();
    const { client, actions } = daemon(
      () =>
        chat({
          capabilities: { context_breakdown: true, mcp_actions: true },
          session: {
            usage: { context_used: 50_700, context_window: 200_000 },
            mcp_servers: [
              { name: 'github', status: 'needs_auth' },
              { name: 'sentry', status: 'failed' },
            ],
          },
        }),
      (request) => {
        if (request.type !== 'conversation_action') return undefined;
        if (request.action.type === 'context_breakdown') {
          return result({
            type: 'context_breakdown',
            categories: [
              { name: 'System prompt', tokens: 3_100 },
              { name: 'Messages', tokens: 47_600 },
            ],
            total: 50_700,
            window: 200_000,
          });
        }
        if (request.action.type === 'mcp_authenticate') {
          return result({ type: 'auth_url', url: 'https://example.test/login' });
        }
        return undefined;
      },
    );
    renderChat(client, { openUrl });
    fireEvent.click(await screen.findByRole('button', { name: /Context used/ }));
    const popover = screen.getByTestId('agent-chat-usage');
    expect(
      await within(popover).findByRole('img', {
        name: 'Context: System prompt 3.1k, Messages 47.6k, free 149.3k',
      }),
    ).toBeInTheDocument();
    fireEvent.click(within(popover).getByRole('button', { name: 'Sign in to github' }));
    expect(announced()).toBe('Opening sign-in for github in your browser');
    await waitFor(() => {
      expect(openUrl).toHaveBeenCalledWith('https://example.test/login');
    });
    fireEvent.click(within(popover).getByRole('button', { name: 'Reconnect sentry' }));
    await waitFor(() => {
      expect(actions()).toContainEqual({
        type: 'conversation_action',
        agent_id: 'ag-1',
        action: { type: 'mcp_reconnect', server: 'sentry' },
      });
    });
  });

  it('given running background shells should list them with Stop', async () => {
    const { client, actions } = daemon(() =>
      chat({
        capabilities: { background_tasks: true },
        session: {
          background_tasks: [
            {
              id: 'b1',
              kind: 'shell',
              description: 'watch',
              command: 'cargo watch',
              status: 'running',
              started_at_ms: Date.now() - 12.5 * 60_000,
            },
            { id: 'b2', kind: 'shell', description: 'dev server', status: 'running' },
          ],
        },
      }),
    );
    renderChat(client);
    const chip = await screen.findByRole('button', { name: '2 background shells running' });
    expect(chip).toHaveTextContent('2 shells');
    fireEvent.click(chip);
    const dialog = screen.getByRole('dialog', { name: 'Background shells' });
    expect(within(dialog).getByText('Running · 12 min')).toBeInTheDocument();
    const stop = within(dialog).getByRole('button', { name: 'Stop cargo watch' });
    fireEvent.click(stop);
    await waitFor(() => {
      expect(announced()).toBe('Stopped cargo watch');
    });
    expect(stop).toBeDisabled();
    expect(actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'stop_task', task_id: 'b1' },
    });
  });
});
