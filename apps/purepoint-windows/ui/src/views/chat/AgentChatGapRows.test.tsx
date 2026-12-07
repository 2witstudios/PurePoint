// CLI parity gap-closing round (docs/research/cli-parity-audits/gaps.md, surface W): the claims
// the audit found untested or tested too weakly in the Windows chat.
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Snapshot } from '../../protocol';
import { announced, chat, daemon, renderChat, result } from './agentChatTestHarness.tsx';
import { AgentChatView } from './AgentChatView.tsx';

describe('SES-B: fork from a message', () => {
  /** Two exchanges: Fork from here shows on the second message only (decision: never the first). */
  const twoTurns: Snapshot['items'] = [
    { id: 'u1', turn_id: 't1', status: 'completed', type: 'user_message', text: 'fix the test' },
    { id: 'a1', turn_id: 't1', status: 'completed', type: 'assistant_message', text: 'Done.' },
    { id: 'u2', turn_id: 't2', status: 'completed', type: 'user_message', text: 'now the docs' },
    { id: 'a2', turn_id: 't2', status: 'completed', type: 'assistant_message', text: 'Updated.' },
  ];
  const forking = (driver: Snapshot['thread']['driver'], fork = true, items = twoTurns) =>
    daemon(
      () => chat({ driver, capabilities: { fork }, items }),
      (request) =>
        request.type === 'conversation_action' && request.action.type === 'fork'
          ? result({ type: 'spawned', agent_id: 'ag-7' })
          : undefined,
    );

  it.each([
    ['claude', 'claude'],
    ['codex', 'codex'],
  ] as const)(
    'given %s should fork before the message into a new tab holding it as a draft',
    async (driver, agentType) => {
      const fake = forking(driver);
      const openAgent = vi.fn();
      const view = renderChat(fake.client, { openAgent }, agentType);
      const buttons = await screen.findAllByRole('button', { name: 'Fork from here' });
      expect(buttons).toHaveLength(1);
      fireEvent.click(buttons[0] ?? document.body);
      await waitFor(() => {
        expect(openAgent).toHaveBeenCalledWith('ag-7');
      });
      expect(fake.actions()).toContainEqual({
        type: 'conversation_action',
        agent_id: 'ag-1',
        action: { type: 'fork', at_item_id: 'u2' },
      });
      expect(announced()).toBe('Forked into a new tab. The message is in its message box');
      view.unmount();
      // The new tab opens with the message waiting in its composer.
      const forked = daemon(() => ({
        ...chat({ driver, items: twoTurns.slice(0, 2) }),
        agent_id: 'ag-7',
      }));
      render(
        <AgentChatView agentId="ag-7" agentName="" agentType={agentType} client={forked.client} />,
      );
      expect(
        await screen.findByRole('combobox', {
          name: driver === 'codex' ? 'Message Codex' : 'Message Claude',
        }),
      ).toHaveValue('now the docs');
    },
  );

  it('given only the first message, or earlier history omitted, should offer it only after the first', async () => {
    const first = forking('claude', true, twoTurns.slice(0, 2));
    const view = renderChat(first.client, { openAgent: vi.fn() });
    await screen.findByText('fix the test');
    expect(screen.queryByRole('button', { name: 'Fork from here' })).not.toBeInTheDocument();
    view.unmount();

    // With history omitted, the first message shown is not the conversation's first.
    const omitted = daemon(() => ({
      ...chat({ capabilities: { fork: true }, items: twoTurns.slice(0, 2) }),
      omitted_items: 4,
    }));
    renderChat(omitted.client, { openAgent: vi.fn() });
    expect(await screen.findByRole('button', { name: 'Fork from here' })).toBeInTheDocument();
  });

  it('given OpenCode (ACP), no fork capability or a host that cannot open chats should not offer it', async () => {
    const acp = forking('acp');
    const view = renderChat(acp.client, { openAgent: vi.fn() }, 'opencode');
    await screen.findByText('now the docs');
    expect(screen.queryByRole('button', { name: 'Fork from here' })).not.toBeInTheDocument();
    view.unmount();

    const without = forking('claude', false);
    const second = renderChat(without.client, { openAgent: vi.fn() });
    await screen.findByText('now the docs');
    expect(screen.queryByRole('button', { name: 'Fork from here' })).not.toBeInTheDocument();
    second.unmount();

    renderChat(forking('claude').client);
    await screen.findByText('now the docs');
    expect(screen.queryByRole('button', { name: 'Fork from here' })).not.toBeInTheDocument();
  });

  it('given a refused fork should leave the chat as it was and open nothing', async () => {
    const fake = daemon(
      () => chat({ capabilities: { fork: true }, items: twoTurns }),
      (request) =>
        request.type === 'conversation_action'
          ? { type: 'error', code: 'unsupported', message: 'Claude cannot fork here.' }
          : undefined,
    );
    const openAgent = vi.fn();
    renderChat(fake.client, { openAgent });
    fireEvent.click(await screen.findByRole('button', { name: 'Fork from here' }));
    expect(await screen.findByText(/Claude cannot fork here/)).toBeInTheDocument();
    expect(openAgent).not.toHaveBeenCalled();
    expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveValue('');
  });
});

describe('VIS-A, VIS-B: usage limits', () => {
  it('given both Codex windows should show each with its share, warning and reset time', async () => {
    const hour = 3_600_000;
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        session: {
          rate_limits: [
            {
              id: 'primary',
              label: '5-hour limit',
              status: 'ok',
              utilization: 0.3,
              resets_at_ms: Date.now() + 2 * hour,
            },
            {
              id: 'secondary',
              label: 'Weekly limit',
              status: 'ok',
              utilization: 0.85,
              resets_at_ms: Date.now() + 50 * hour,
            },
          ],
        },
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    // The chip warns from the secondary (weekly) window at 85%.
    fireEvent.click(
      await screen.findByRole('button', { name: 'Usage limit 85 percent used. Show limits' }),
    );
    const limits = screen.getByTestId('agent-chat-limits');
    const meters = within(limits).getAllByRole('meter');
    expect(meters.map((meter) => meter.getAttribute('aria-label'))).toEqual([
      '5-hour limit',
      'Weekly limit',
    ]);
    expect(meters.map((meter) => meter.getAttribute('aria-valuenow'))).toEqual(['30', '85']);
    const rows = [...limits.querySelectorAll('.agent-chat-limit')];
    expect(rows.map((row) => row.getAttribute('data-warning'))).toEqual(['false', 'true']);
    for (const row of rows) expect(row).toHaveTextContent(/Resets \S/);
  });
});

describe('VIS-C, VIS-D, OC-B: pauses in the status pill', () => {
  const paused = (
    driver: Snapshot['thread']['driver'],
    activity: NonNullable<NonNullable<Snapshot['session']>['activity']>,
  ) => daemon(() => chat({ driver, running: true, session: { activity } }));

  it.each([
    ['claude', 'claude'],
    ['acp', 'opencode'],
  ] as const)('given %s overloaded should count down to the next try', async (driver, type) => {
    const fake = paused(driver, {
      kind: 'overloaded',
      message: '529 Overloaded',
      since_ms: Date.now(),
      next_retry_at_ms: Date.now() + 8_000,
    });
    renderChat(fake.client, undefined, type);
    const pill = await screen.findByRole('status', { name: 'Status: Overloaded, retrying' });
    expect(pill).toHaveTextContent(/Overloaded · retry in \d+s/);
  });

  it('given compaction should show Compacting with its time', async () => {
    const fake = paused('acp', { kind: 'compacting', message: '', since_ms: Date.now() });
    renderChat(fake.client, undefined, 'opencode');
    const pill = await screen.findByRole('status', { name: 'Status: Compacting' });
    expect(pill).toHaveTextContent(/Compacting · 0:0\d/);
  });
});

describe('VIS-E, OC-A: OpenCode provider errors', () => {
  it('given a turn OpenCode failed with the provider’s message should show it, with Retry', async () => {
    const base = chat({ driver: 'acp' });
    const fake = daemon(() => ({
      ...base,
      turn: {
        id: 't1',
        status: 'failed',
        acknowledged: true,
        started_at_ms: 1,
        ended_at_ms: 2,
        failure: 'other',
        error: "This model's maximum context length is 100 tokens.",
      },
    }));
    renderChat(fake.client, undefined, 'opencode');
    const alert = await screen.findByText("This model's maximum context length is 100 tokens.");
    const banner = alert.closest('[role="alert"]');
    if (!(banner instanceof HTMLElement)) throw new Error('no banner');
    expect(screen.queryByText(/Lost connection to OpenCode/)).not.toBeInTheDocument();
    fireEvent.click(within(banner).getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({ type: 'conversation_retry', agent_id: 'ag-1' });
    });
  });
});

describe('VIS-F: session titles', () => {
  it('given OpenCode reporting a title, then a new one, should head the chat with it', async () => {
    let title = 'New session';
    let revision = 5;
    const fake = daemon(() => ({
      ...chat({ driver: 'acp', running: true, session: { title } }),
      revision,
    }));
    renderChat(fake.client, undefined, 'opencode');
    const header = screen.getByRole('banner');
    expect(await within(header).findByText('New session')).toBeInTheDocument();
    title = 'Wire OpenCode undo and redo';
    revision = 6;
    expect(
      await within(header).findByText('Wire OpenCode undo and redo', {}, { timeout: 3000 }),
    ).toBeInTheDocument();
  });
});

describe('VIS-G: Codex asking the person', () => {
  it('given a Codex question should answer it with the chosen option', async () => {
    const fake = daemon(() => ({
      ...chat({ driver: 'codex', running: true }),
      requests: [
        {
          id: 'q1',
          kind: 'question',
          title: 'Which test command?',
          status: 'pending',
          questions: [
            {
              id: 'cmd',
              question: 'Which test command?',
              options: [{ label: 'cargo test -p pu-engine' }, { label: 'npm test' }],
              multi_select: false,
              allow_custom: true,
            },
          ],
        },
      ],
    }));
    renderChat(fake.client, undefined, 'codex');
    fireEvent.click(await screen.findByRole('radio', { name: 'npm test' }));
    fireEvent.click(screen.getByRole('button', { name: 'Answer' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'q1',
        decision: { answers: { cmd: ['npm test'] } },
      });
    });
  });
});

describe('SES-D: Codex rewinds the conversation only', () => {
  const codexRewind = {
    id: 'conversation',
    label: 'Rewind conversation',
    description:
      "Removes this message and everything after it from Codex's history. Files are not restored.",
    restores_files: false,
    rewinds_conversation: true,
  };

  it('should say files are not restored, rewind, and put the message back', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        capabilities: { rewind: true },
        session: { rewind_options: [codexRewind] },
        items: [
          {
            id: 'u1',
            turn_id: 't1',
            status: 'completed',
            type: 'user_message',
            text: 'fix the test',
            rewind: ['conversation'],
          },
          {
            id: 'a1',
            turn_id: 't1',
            status: 'completed',
            type: 'assistant_message',
            text: 'Done.',
          },
        ],
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    fireEvent.click(await screen.findByRole('button', { name: 'Rewind options for this message' }));
    const option = screen.getByRole('menuitem', { name: /Rewind conversation/ });
    expect(option).toHaveTextContent('Files are not restored.');
    expect(screen.queryByRole('menuitem', { name: /Restore files/ })).not.toBeInTheDocument();
    fireEvent.click(option);
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({
        type: 'conversation_action',
        agent_id: 'ag-1',
        action: { type: 'rewind', item_id: 'u1', option_id: 'conversation' },
      });
    });
    expect(announced()).toBe('Conversation rewound. Message is back in the composer');
    expect(screen.getByRole('combobox', { name: 'Message Codex' })).toHaveValue('fix the test');
  });
});

describe('CX-C: Plan at any time', () => {
  const codexModes = {
    modes: [
      { id: 'ask', label: 'Ask' },
      { id: 'accept_edits', label: 'Accept edits' },
      { id: 'auto', label: 'Auto' },
      { id: 'plan', label: 'Plan' },
    ],
    current_mode: 'ask',
    mode_cycle: ['ask', 'plan'],
  };

  it('should offer Plan in the mode picker and on Shift+Tab', async () => {
    const fake = daemon(() =>
      chat({ driver: 'codex', capabilities: { set_mode: true }, session: codexModes }),
    );
    renderChat(fake.client, undefined, 'codex');
    const box = await screen.findByRole('combobox', { name: 'Message Codex' });
    await screen.findByRole('button', { name: /^Mode: / }); // Mode chip loaded: the cycle is known.
    fireEvent.keyDown(box, { key: 'Tab', shiftKey: true });
    fireEvent.click(screen.getByRole('button', { name: /^Mode: Ask/ }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: /Plan/ }));
    const setMode = (mode: string) => ({ type: 'conversation_set_mode', agent_id: 'ag-1', mode });
    await waitFor(() => {
      expect(fake.actions()).toEqual([setMode('plan'), setMode('plan')]);
    });
  });

  it('given a running Codex turn should leave the decision to Codex: a non-Plan switch goes through', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        running: true,
        capabilities: { set_mode: true },
        session: codexModes,
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    fireEvent.click(await screen.findByRole('button', { name: /^Mode: Ask/ }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: /Auto/ }));
    await waitFor(() => {
      expect(fake.actions()).toEqual([
        { type: 'conversation_set_mode', agent_id: 'ag-1', mode: 'auto' },
      ]);
    });
    await waitFor(() => {
      expect(announced()).toBe('Mode: Auto');
    });
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });
});

describe('CX-E, CX-F: Codex sandbox and speed', () => {
  const settings: NonNullable<Snapshot['session']>['settings'] = [
    {
      id: 'sandbox',
      label: 'Sandbox',
      description: 'What commands Codex runs may touch.',
      kind: 'choice',
      choices: [
        { id: 'read-only', label: 'Read only', description: 'Read files; change nothing.' },
        {
          id: 'workspace-write',
          label: 'Workspace write',
          description: 'Change files in the workspace; no network.',
        },
        {
          id: 'danger-full-access',
          label: 'Full access',
          description: 'No sandbox: any file and the network.',
        },
      ],
      current: 'workspace-write',
      applies: 'next_turn',
    },
    {
      id: 'service_tier',
      label: 'Speed',
      description: 'The service tier model requests use.',
      kind: 'choice',
      choices: [
        { id: 'default', label: 'Standard', description: 'The standard tier.' },
        { id: 'priority', label: 'Fast', description: 'Faster responses.' },
      ],
      current: 'default',
      applies: 'next_turn',
    },
  ];

  it('should choose full access and the Fast tier by Codex’s own IDs', async () => {
    const fake = daemon(() => chat({ driver: 'codex', session: { settings } }));
    renderChat(fake.client, undefined, 'codex');
    fireEvent.click(await screen.findByRole('button', { name: 'Options' }));
    const dialog = screen.getByRole('dialog', { name: 'Options' });
    const sandbox = within(dialog).getByRole('radiogroup', { name: 'Sandbox' });
    fireEvent.click(within(sandbox).getByRole('radio', { name: 'Full access' }));
    const speed = within(dialog).getByRole('radiogroup', { name: 'Speed' });
    expect(within(speed).getByRole('radio', { name: 'Standard' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    fireEvent.click(within(speed).getByRole('radio', { name: 'Fast' }));
    const set = (setting_id: string, value: string) => ({
      type: 'conversation_set_setting',
      agent_id: 'ag-1',
      setting_id,
      value,
    });
    await waitFor(() => {
      expect(fake.actions()).toEqual([
        set('sandbox', 'danger-full-access'),
        set('service_tier', 'priority'),
      ]);
    });
  });
});

describe('CX-I: Codex terminal commands', () => {
  it('given /permissions should show the equivalent Codex names and keep the draft', async () => {
    const fake = daemon(
      () => chat({ driver: 'codex' }),
      (request) =>
        request.type === 'conversation_submit'
          ? {
              type: 'error',
              code: 'INVALID_STATE',
              message:
                '/permissions is a Codex terminal command. Choose what Codex may do with the mode picker and the sandbox setting.',
            }
          : undefined,
    );
    renderChat(fake.client, undefined, 'codex');
    const box = await screen.findByRole('combobox', { name: 'Message Codex' });
    fireEvent.change(box, { target: { value: '/permissions' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
    expect(
      await screen.findByText(
        '/permissions is a Codex terminal command. Choose what Codex may do with the mode picker and the sandbox setting.',
      ),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(box).toHaveValue('/permissions');
    });
  });
});

describe('OC-D: OpenCode subagents', () => {
  it('given child-session items should show them only inside the subagent card', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'acp',
        items: [
          { id: 'u1', turn_id: 't1', status: 'completed', type: 'user_message', text: 'map it' },
          {
            id: 's1',
            turn_id: 't1',
            status: 'completed',
            type: 'subagent',
            title: 'Map the chat UI',
            agent: 'explore',
            started_at_ms: 1_000,
            ended_at_ms: 5_000,
          },
          {
            id: 'c1',
            turn_id: 't1',
            parent_item_id: 's1',
            status: 'completed',
            type: 'command',
            command: 'rg AgentChat',
            output: '',
          },
        ],
      }),
    );
    renderChat(fake.client, undefined, 'opencode');
    const toggle = await screen.findByRole('button', { name: /Explore agent/ });
    const card = screen.getByTestId('agent-chat-subagent');
    // Nothing done under the subagent shows in the main transcript, only in its card.
    expect(screen.queryByText(/rg AgentChat/)).not.toBeInTheDocument();
    fireEvent.click(toggle);
    expect(await within(card).findByText(/rg AgentChat/)).toBeInTheDocument();
    expect(screen.getAllByText(/rg AgentChat/)).toHaveLength(1);
  });
});

describe('OC-K: OpenCode MCP sign-in', () => {
  it('should ask OpenCode for the sign-in page and open it in the browser', async () => {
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
          ? result({ type: 'auth_url', url: 'https://linear.app/oauth/authorize?x=1' })
          : undefined,
    );
    const openUrl = vi.fn();
    renderChat(fake.client, { openUrl }, 'opencode');
    fireEvent.click(await screen.findByRole('button', { name: /Context used/ }));
    const popover = screen.getByTestId('agent-chat-usage');
    fireEvent.click(within(popover).getByRole('button', { name: 'Sign in to linear' }));
    await waitFor(() => {
      expect(openUrl).toHaveBeenCalledWith('https://linear.app/oauth/authorize?x=1');
    });
    expect(fake.actions()).toContainEqual({
      type: 'conversation_action',
      agent_id: 'ag-1',
      action: { type: 'mcp_authenticate', server: 'linear' },
    });
    expect(announced()).toBe('Opening sign-in for linear in your browser');
  });
});
