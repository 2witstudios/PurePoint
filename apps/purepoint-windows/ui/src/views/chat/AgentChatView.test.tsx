import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Delivery, Item, Request, Response, Snapshot } from '../../protocol';
import { ChatReminders, type ReminderHost } from '../../services/chatReminders.ts';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import * as conversationState from '../../state/agentConversation.ts';
import { AgentChatBanners } from './AgentChatBanners.tsx';
import { type AgentChatHost, AgentChatView } from './AgentChatView.tsx';
import { SettledRequests } from './AgentChatApprovals.tsx';
import { stubSight } from './stubSight.ts';

afterEach(() => {
  vi.useRealTimers();
});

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

function submissionReceipt(agentId: string, requestId: string): Response {
  return {
    type: 'conversation_receipt',
    agent_id: agentId,
    delivery: {
      request_id: requestId,
      message_id: 'm2',
      turn_id: 't2',
      state: 'starting',
      acknowledged: false,
    },
    requests: [],
  };
}

function daemon(
  current: () => Snapshot,
  answer?: (request: Request) => Response | Promise<Response> | undefined,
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
        return Promise.resolve({
          type: 'conversation_updates',
          agent_id: 'ag-1',
          revision: request.after_revision,
          events: [],
        });
      }
      if (request.type === 'conversation_submit') {
        return Promise.resolve(submissionReceipt(request.agent_id, request.request_id));
      }
      return Promise.resolve({ type: 'ok' });
    }),
  };
  return { client, sent };
}

function renderChat(client: DaemonRequester, host?: AgentChatHost) {
  return render(
    <AgentChatView
      agentId="ag-1"
      agentName="Chris"
      agentType="claude"
      client={client}
      host={host}
    />,
  );
}

async function typeInto(box: HTMLElement, value: string) {
  await act(async () => {
    fireEvent.change(box, { target: { value, selectionStart: value.length } });
    await Promise.resolve();
  });
}

describe('AgentChatView: a phone that could not answer', () => {
  it('should be confirmed or not by its ID, beside a question only the person answers', async () => {
    const [plain] = snapshot.requests;
    const question = { ...plain, id: 'person:rq-1', title: 'Send it?' };
    const confirm = vi.fn(() => Promise.resolve<string | null>('The disk is full.'));
    const notMine = vi.fn(() => Promise.resolve<string | null>(null));
    const phone = {
      id: 'd-phone',
      name: 'Pocket',
      kind: 'Phone or tablet',
      notes: [],
      means: 'It can answer every later question.',
    };
    const { client } = daemon(() => ({ ...snapshot, requests: [plain, question] }) as Snapshot);
    renderChat(client, { confirming: { offers: [phone], confirm, notMine } });
    const offer = await screen.findByTestId('agent-chat-confirm');
    expect(offer).toHaveTextContent(
      '“Pocket” can’t answer this for you until you confirm it here.Phone or tablet · d-phoneIt can answer every later question.',
    );
    fireEvent.click(within(offer).getByRole('button', { name: 'It’s mine: Pocket' }));
    expect(confirm).toHaveBeenCalledWith('d-phone');
    expect(await within(offer).findByText('The disk is full.')).toBeVisible();
    fireEvent.click(within(offer).getByRole('button', { name: 'Not mine: Pocket' }));
    expect(notMine).toHaveBeenCalledWith('d-phone');
    await waitFor(() => {
      expect(within(offer).queryByText('The disk is full.')).toBeNull();
    });
  });
});

describe('SettledRequests', () => {
  it('should not count a click right after its question or offer moved the buttons', () => {
    const now = vi.spyOn(performance, 'now').mockReturnValue(10_000);
    const [plain] = snapshot.requests;
    const question = (id: string) => ({ ...plain, id }) as NonNullable<typeof plain>;
    const offer = { id: 'd-phone', name: 'Pocket', kind: '', notes: [], means: '' };
    const onClick = vi.fn();
    const shown = (id: string, offers: (typeof offer)[]) => (
      <SettledRequests requests={[question(id)]} offers={offers}>
        <button type="button" onClick={onClick}>
          Yes
        </button>
      </SettledRequests>
    );
    const { rerender } = render(shown('person:rq-1', []));
    const clicks = (at: number) => {
      now.mockReturnValue(at);
      fireEvent.click(screen.getByRole('button', { name: 'Yes' }));
      return onClick.mock.calls.length;
    };
    expect(clicks(10_001)).toBe(1);
    rerender(shown('person:rq-1', [offer]));
    expect(clicks(10_400)).toBe(1);
    expect(clicks(10_501)).toBe(2);
    rerender(shown('person:rq-2', [offer]));
    expect(clicks(10_502)).toBe(2);
    // The same again moves nothing.
    now.mockReturnValue(11_100);
    rerender(shown('person:rq-2', [offer]));
    expect(clicks(11_101)).toBe(3);
    now.mockRestore();
  });
});

describe('AgentChatView: transcript', () => {
  it('given a conversation should show the bubble and a quiet group for the command and edit', async () => {
    const { client } = daemon(() => snapshot);

    renderChat(client);

    expect(await screen.findByText('fix the test')).toBeInTheDocument();
    const group = screen.getByRole('button', { name: 'Ran 1, edited 1 file 1 added 1 removed' });
    expect(group).toHaveAttribute('aria-expanded', 'false');
    expect(group.querySelectorAll('svg')).toHaveLength(1);
    expect(screen.queryByText('cargo test')).not.toBeInTheDocument();
    fireEvent.click(group);
    const command = screen.getByRole('button', { name: /Ran cargo test/ });
    expect(command).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('ok')).not.toBeInTheDocument();
    fireEvent.click(command);
    expect(screen.getByText('ok')).toBeInTheDocument();
    const card = screen.getByTestId('agent-chat-file-change');
    const edit = within(card).getByRole('button', { name: /Edited src\/lib.rs/ });
    expect(edit).toHaveTextContent('Edited lib.rs');
    expect(edit).toHaveAttribute('title', 'src/lib.rs');
    expect(within(card).queryByText('new')).not.toBeInTheDocument();
    expect(within(card).getByText('+1')).toBeInTheDocument();
    expect(within(card).getByText('−1')).toBeInTheDocument();
  });

  it('given no messages should show the welcome: logo, heading and composer, with New chat in the header', async () => {
    const { client } = daemon(() => fresh());

    renderChat(client, { projectName: 'purepoint', branch: 'pu/chat-redesign' });

    expect(
      await screen.findByRole('heading', { name: 'What are we working on?' }),
    ).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'PurePoint' })).toBeInTheDocument();
    expect(screen.getByText('New chat · Claude')).toBeInTheDocument();
    expect(screen.getByText('purepoint · pu/chat-redesign')).toBeInTheDocument();
    expect(screen.getByText('Ready')).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveAttribute(
      'placeholder',
      'Message Claude',
    );
  });

  it('given a conversation should head it with the title and "Claude · project · branch"', async () => {
    const { client } = daemon(() => idle({ session: { title: 'Fix stale daemon after update' } }));

    renderChat(client, { projectName: 'purepoint', branch: 'pu/daemon-update-race' });

    const header = screen.getByRole('banner');
    expect(await within(header).findByText('Fix stale daemon after update')).toBeInTheDocument();
    expect(
      within(header).getByText('Claude · purepoint · pu/daemon-update-race'),
    ).toBeInTheDocument();
    expect(header.querySelector('img')).toBeNull();
  });

  it('given reads, searches and a reasoning item should include the thought in the summary and show step metadata when opened', async () => {
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'why?' },
      {
        id: 'r',
        status: 'completed',
        type: 'reasoning',
        text: '',
        started_at_ms: 1_000,
        ended_at_ms: 13_000,
      },
      {
        id: 'a',
        status: 'completed',
        type: 'tool',
        name: 'Read',
        category: 'read',
        title: '/repo/Services/DaemonLifecycle.swift',
        input: '',
        output: 'a\nb\nc',
      },
      {
        id: 'b',
        status: 'completed',
        type: 'tool',
        name: 'Grep',
        category: 'search',
        title: 'PROTOCOL_VERSION',
        input: '',
        output: 'x\ny',
      },
    ];
    const { client } = daemon(() => idle({ items }));

    renderChat(client, { root: '/repo' });

    const summary = await screen.findByRole('button', {
      name: 'Thought 12s, read 1 file, searched 1',
    });
    expect(summary).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(summary);
    expect(screen.getByText('Thought 12s')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Thought 12s' })).not.toBeInTheDocument();
    expect(screen.getByText('Services/DaemonLifecycle.swift')).toBeInTheDocument();
    expect(screen.getByText('3 lines')).toBeInTheDocument();
    expect(screen.getByText('2 matches')).toBeInTheDocument();
  });

  it('given a multiline command should keep its full text available when inspecting the line', async () => {
    const command = 'npm test\nnpm run lint';
    const { client } = daemon(() =>
      idle({
        items: [
          {
            id: 'c',
            type: 'command',
            status: 'completed',
            command,
            output: 'passed',
            exit_code: 0,
          },
        ],
      }),
    );
    renderChat(client);

    const line = await screen.findByRole('button', { name: 'Ran npm test' });
    expect(line).not.toHaveTextContent('npm run lint');
    expect(line).toHaveAttribute('title', command);
    fireEvent.click(line);
    expect(screen.getByText('npm test npm run lint')).toBeInTheDocument();
  });

  it('given a running command should show its duration with output closed until clicked', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true, now: 20_000 });
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'test it' },
      {
        id: 'c',
        status: 'running',
        type: 'command',
        command: 'cargo test -p pu-core',
        output: 'running 42 tests',
        started_at_ms: 6_000,
      },
    ];
    const { client } = daemon(() => ({ ...snapshot, requests: [], items }));

    renderChat(client);

    const line = await screen.findByRole('button', { name: /Running cargo test -p pu-core/ });
    expect(line).toHaveTextContent('0:14');
    expect(line).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('running 42 tests')).not.toBeInTheDocument();
    fireEvent.click(line);
    expect(screen.getByText('running 42 tests')).toBeInTheDocument();
  });

  it('given a reply with code should identify both speakers accessibly, omit the reply logo and copy the exact code', async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.assign(navigator, { clipboard: { writeText } });
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'show me' },
      {
        id: 'a',
        status: 'completed',
        type: 'assistant_message',
        text: 'Here:\n\n```swift\nlet x = 1\n```',
      },
    ];
    const { client } = daemon(() => idle({ items }));

    renderChat(client);

    const user = await screen.findByRole('group', { name: 'You' });
    expect(within(user).getByText('show me')).toBeInTheDocument();
    const reply = screen.getByRole('group', { name: 'Claude' });
    expect(within(reply).getByText('Here:')).toBeInTheDocument();
    expect(reply.querySelector('.pure-point-logo')).toBeNull();
    const code = within(reply).getByTestId('agent-chat-code');
    expect(within(code).getByText('swift')).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(within(code).getByRole('button', { name: 'Copy' }));
      await Promise.resolve();
    });
    expect(writeText).toHaveBeenCalledWith('let x = 1');
    expect(within(code).getByRole('button', { name: 'Copy' })).toHaveAttribute(
      'data-copied',
      'true',
    );
  });

  it('given a diff with hunks should show its header first, then all numbered lines on click', async () => {
    const lines = ['-old', '+new1', '+new2', '+new3', '+new4', ' tail'];
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'edit' },
      {
        id: 'f',
        status: 'completed',
        type: 'file_change',
        changes: [
          {
            path: '/repo/Services/DaemonLifecycle.swift',
            kind: 'modify',
            diff: '',
            hunks: [{ old_start: 108, old_lines: 2, new_start: 108, new_lines: 5, lines }],
          },
        ],
      },
    ];
    const openFile = vi.fn();
    const { client } = daemon(() => idle({ items }));

    renderChat(client, { root: '/repo', openFile });

    const card = await screen.findByTestId('agent-chat-file-change');
    const toggle = within(card).getByRole('button', {
      name: /Edited \/repo\/Services\/DaemonLifecycle.swift/,
    });
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(toggle).toHaveTextContent('+4');
    expect(toggle).toHaveTextContent('−1');
    expect(within(card).queryByText('@@ -108,2 +108,5 @@')).not.toBeInTheDocument();
    expect(within(card).queryByText('old')).not.toBeInTheDocument();
    expect(within(card).queryByRole('button', { name: 'Open' })).not.toBeInTheDocument();
    fireEvent.click(toggle);
    expect(within(card).getByText('@@ -108,2 +108,5 @@')).toBeInTheDocument();
    expect(within(card).getAllByText('108')).toHaveLength(2);
    expect(within(card).getByText('new4')).toBeInTheDocument();
    fireEvent.click(within(card).getByRole('button', { name: 'Open' }));
    expect(openFile).toHaveBeenCalledWith('/repo/Services/DaemonLifecycle.swift');
    fireEvent.click(toggle);
    expect(within(card).queryByText('new4')).not.toBeInTheDocument();
  });

  it('given a long diff should remember the expanded preview when reopened', async () => {
    const change: Item = {
      type: 'file_change',
      id: 'f',
      status: 'completed',
      changes: [
        {
          path: 'src/new.txt',
          kind: 'add',
          diff: Array.from({ length: 25 }, (_, i) => `+changed-${String(i)}`).join('\n'),
        },
      ],
    };
    const { client } = daemon(() => idle({ items: [change] }));
    renderChat(client);

    const edit = await screen.findByRole('button', { name: 'Created src/new.txt 25 added' });
    expect(edit).toHaveTextContent('Created new.txt +25');
    expect(edit).not.toHaveTextContent('−0');
    fireEvent.click(edit);
    expect(screen.queryByText('changed-24')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: '1 more line' }));
    expect(screen.getByText('changed-24')).toBeInTheDocument();
    fireEvent.click(edit);
    expect(screen.queryByText('changed-24')).not.toBeInTheDocument();
    fireEvent.click(edit);
    expect(screen.getByText('changed-24')).toBeInTheDocument();
  });

  it('given a running subagent should show its live duration and keep nested items closed until clicked', async () => {
    vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'], now: 20_000 });
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'map it' },
      {
        id: 's',
        status: 'running',
        type: 'subagent',
        title: 'Map the chat UI',
        agent: 'explore',
        started_at_ms: 0,
      },
      {
        id: 'k',
        status: 'completed',
        type: 'tool',
        name: 'Read',
        category: 'read',
        title: 'views/chat/AgentChatView.tsx',
        input: '',
        output: '',
        parent_item_id: 's',
      },
      {
        id: 'm',
        status: 'completed',
        type: 'assistant_message',
        text: 'Chat agents render everywhere.',
        parent_item_id: 's',
      },
      {
        id: 'nested',
        status: 'running',
        type: 'subagent',
        title: 'Inspect scroll handling',
        parent_item_id: 's',
      },
      {
        id: 'nested-reply',
        status: 'completed',
        type: 'assistant_message',
        text: 'Scrolling follows new output.',
        parent_item_id: 'nested',
      },
    ];
    const { client } = daemon(() => ({ ...snapshot, requests: [], items }));

    renderChat(client);

    const toggle = await screen.findByRole('button', { name: /Explore agent/ });
    const card = screen.getByTestId('agent-chat-subagent');
    expect(toggle.querySelector('.pure-point-logo')).toBeNull();
    expect(toggle.querySelectorAll('svg')).toHaveLength(1);
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(toggle).toHaveTextContent('20s');
    expect(within(card).queryByText('Chat agents render everywhere.')).not.toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    // The clock's effect may start after the advance (React can flush it later): its first
    // tick then reads the faked 21 s. Either way it shows 21s, and never more.
    await waitFor(() => {
      expect(toggle).toHaveTextContent('21s');
    });
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(toggle);
    const nested = within(card).getByTestId('agent-chat-subagent');
    const nestedToggle = within(nested).getByRole('button', {
      name: 'Inspect scroll handling, running',
    });
    expect(nestedToggle).toHaveAttribute('aria-expanded', 'false');
    expect(within(nested).queryByText('Scrolling follows new output.')).not.toBeInTheDocument();
    fireEvent.click(nestedToggle);
    expect(within(nested).getByText('Scrolling follows new output.')).toBeInTheDocument();
    expect(toggle).toHaveTextContent('Explore agent, map the chat UI, 21s');
    expect(within(card).getByText('views/chat/AgentChatView.tsx')).toBeInTheDocument();
    expect(within(card).getByText('Chat agents render everywhere.')).toBeInTheDocument();
    expect(screen.queryByTestId('agent-chat-activity')).not.toBeInTheDocument();
    fireEvent.click(toggle);
    expect(within(card).queryByText('Chat agents render everywhere.')).not.toBeInTheDocument();
  });

  it('keeps an opened live command visible after it joins the completed group', async () => {
    const running: Item = {
      id: 'c1',
      status: 'running',
      type: 'command',
      command: 'npm test',
      output: 'still going',
      started_at_ms: 1,
    };
    const read: Item = {
      id: 'read',
      status: 'completed',
      type: 'tool',
      category: 'read',
      name: 'Read',
      title: 'README.md',
      input: '',
      output: 'project info',
    };
    let finish: (response: Response) => void = () => {};
    const update = new Promise<Response>((resolve) => {
      finish = resolve;
    });
    const { client } = daemon(
      () => ({ ...snapshot, items: [read, running], requests: [] }),
      (request) =>
        request.type === 'conversation_poll' && request.after_revision === 5 ? update : undefined,
    );
    renderChat(client);

    const live = await screen.findByRole('button', { name: /^Running npm test/ });
    expect(live.querySelectorAll('svg')).toHaveLength(1);
    expect(live).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(live);
    expect(screen.getByText('still going')).toBeInTheDocument();

    await act(async () => {
      finish({
        type: 'conversation_updates',
        agent_id: 'ag-1',
        revision: 6,
        events: [
          {
            type: 'item',
            item: { ...running, status: 'completed', output: 'all tests passed', exit_code: 0 },
          },
        ],
      });
      await update;
    });
    const group = await screen.findByRole('button', { name: 'Read 1 file, ran 1' });
    expect(group).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByRole('button', { name: 'Ran npm test' })).toHaveAttribute(
      'aria-expanded',
      'true',
    );
    expect(screen.getByText('all tests passed')).toBeInTheDocument();
    fireEvent.click(group);
    expect(screen.queryByText('all tests passed')).not.toBeInTheDocument();
    fireEvent.click(group);
    expect(screen.getByText('all tests passed')).toBeInTheDocument();
  });

  it('given compaction and a notice should draw the divider and a muted line', async () => {
    const items: Item[] = [
      { id: 'c', status: 'completed', type: 'compaction' },
      { id: 'n', status: 'completed', type: 'notice', level: 'info', text: 'Session restarted' },
    ];
    const { client } = daemon(() => idle({ items }));

    renderChat(client);

    expect(await screen.findByRole('separator')).toHaveTextContent('Earlier messages summarized');
    expect(screen.getByText('Session restarted')).toBeInTheDocument();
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
    expect(sent[0]).toEqual({ type: 'conversation_get', agent_id: 'ag-1', limit: 400 });
    expect(sent).toContainEqual({
      type: 'conversation_poll',
      agent_id: 'ag-1',
      after_revision: 5,
      limit: 400,
    });
  });

  it('loads older messages at the top, keeps the reader anchored, and stops at the first message', async () => {
    const newest: Item = {
      type: 'user_message',
      id: 'new',
      status: 'completed',
      text: 'Recent message',
    };
    const older: Item = {
      type: 'user_message',
      id: 'old',
      status: 'completed',
      text: 'Earlier message',
    };
    const initial = idle({ items: [newest], omitted_items: 1, session: { title: 'Live title' } });
    let finishPage!: (response: Response) => void;
    const page = new Promise<Response>((resolve) => {
      finishPage = resolve;
    });
    const { client, sent } = daemon(
      () => initial,
      (request) => {
        if (request.type === 'conversation_get' && 'before_item_id' in request) return page;
      },
    );
    renderChat(client);
    await screen.findByText('Recent message');
    const scroll = screen.getByRole('main').closest('.agent-chat-scroll');
    if (!(scroll instanceof HTMLDivElement)) throw new Error('Missing transcript scroller');
    Object.defineProperties(scroll, {
      scrollHeight: { get: () => screen.getAllByTestId('agent-chat-user').length * 400 },
      clientHeight: { value: 200 },
    });
    scroll.scrollTop = 100;
    fireEvent.scroll(scroll);
    expect(sent.filter((request) => request.type === 'conversation_get')).toHaveLength(1);

    scroll.scrollTop = 0;
    fireEvent.scroll(scroll);
    fireEvent.scroll(scroll);
    expect(sent.filter((request) => request.type === 'conversation_get')).toEqual([
      { type: 'conversation_get', agent_id: 'ag-1', limit: 400 },
      { type: 'conversation_get', agent_id: 'ag-1', limit: 400, before_item_id: 'new' },
    ]);
    await act(async () => {
      finishPage({
        type: 'conversation',
        snapshot: {
          ...initial,
          items: [older],
          omitted_items: 0,
          session: { title: 'Page metadata' },
        },
      });
      await page;
    });
    expect(screen.getAllByTestId('agent-chat-user').map((item) => item.textContent)).toEqual([
      'Earlier message',
      'Recent message',
    ]);
    expect(screen.getByText('Live title')).toBeInTheDocument();
    expect(scroll.scrollTop).toBe(400);

    scroll.scrollTop = 0;
    fireEvent.scroll(scroll);
    expect(sent.filter((request) => request.type === 'conversation_get')).toHaveLength(2);
  });

  it('shows a sent image thumbnail in an image-only user bubble', async () => {
    const path = '/home/u/.pu/attachments/upload/shot.png';
    const data =
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip9sAAAAASUVORK5CYII=';
    const { client, sent } = daemon(
      () =>
        idle({
          items: [
            {
              type: 'user_message',
              id: 'image',
              status: 'completed',
              text: '',
              attachments: [
                { path: '/home/u/notes.txt', mime: 'text/plain' },
                { path, mime: 'image/png' },
              ],
            },
          ],
        }),
      (request) => {
        if (request.type !== 'conversation_attachment_read') return;
        return { type: 'conversation_attachment_data', data_base64: data };
      },
    );
    renderChat(client);
    const bubble = await screen.findByTestId('agent-chat-user');
    expect(await within(bubble).findByRole('img', { name: 'shot.png' })).toHaveAttribute(
      'src',
      `data:image/png;base64,${data}`,
    );
    expect(bubble).toHaveTextContent('');
    expect(sent.filter((request) => request.type === 'conversation_attachment_read')).toEqual([
      {
        type: 'conversation_attachment_read',
        agent_id: 'ag-1',
        item_id: 'image',
        attachment_index: 1,
        offset: 0,
      },
    ]);
  });
});

describe('AgentChatView: header and usage', () => {
  const usage = {
    context_used: 76_000,
    context_window: 200_000,
    total: {
      input_tokens: 48_200,
      output_tokens: 6_100,
      cache_read_tokens: 21_600,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
    },
    cost: { amount: 0.42, currency: 'USD' },
  };

  it('given a running turn should say Working with the time since it started', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true, now: 49_000 });
    const { client } = daemon(() => ({
      ...snapshot,
      requests: [],
      turn: { id: 't1', status: 'running', acknowledged: false, started_at_ms: 1_000 },
    }));

    renderChat(client);

    expect(await screen.findByText('Working · 0:48')).toBeInTheDocument();
  });

  it('given usage and the cost capability should show the context line, cost and the popover', async () => {
    const { client, sent } = daemon(() =>
      idle({
        capabilities: { ...snapshot.capabilities, cost: true, compact: true },
        session: {
          usage,
          models: [{ id: 'opus', label: 'Opus 5.5' }],
          current_model: 'opus',
          mcp_servers: [
            { name: 'a', status: 'connected' },
            { name: 'b', status: 'connected' },
            { name: 'c', status: 'connected' },
          ],
          account: { label: 'someone@example.com', plan: 'Max plan' },
        },
      }),
    );

    renderChat(client);

    const ring = await screen.findByRole('button', {
      name: 'Context used: 38 percent of 200k tokens.',
    });
    expect(ring).toHaveAttribute('title', '76k of 200k');
    expect(screen.queryByText('38%')).not.toBeInTheDocument();
    expect(screen.getByText('$0.42')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'More options' })).not.toBeInTheDocument();
    fireEvent.click(ring);
    const popover = screen.getByTestId('agent-chat-usage');
    for (const text of ['76k of 200k', 'context used', '48.2k', '21.6k', '6.1k', 'Cost this chat'])
      expect(within(popover).getByText(text)).toBeInTheDocument();
    expect(within(popover).getByText('Opus 5.5')).toBeInTheDocument();
    expect(within(popover).getByText('3 connected')).toBeInTheDocument();
    expect(within(popover).getByText('Max plan')).toBeInTheDocument();
    expect(within(popover).queryByText('someone@example.com')).not.toBeInTheDocument();
    fireEvent.click(within(popover).getByRole('button', { name: 'Compact now' }));
    expect(sent).toContainEqual({ type: 'conversation_compact', agent_id: 'ag-1' });
  });

  it('given no cost or compact capability should show neither', async () => {
    const { client } = daemon(() => idle({ session: { usage } }));

    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: /Context used/ }));
    expect(screen.queryByText('$0.42')).not.toBeInTheDocument();
    expect(screen.queryByText('Cost this chat')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Compact now' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'More options' })).not.toBeInTheDocument();
  });

  it('given the agent compacts should show the live row and turn the context line to the accent', async () => {
    const { client } = daemon(() =>
      idle({
        turn: { id: 't1', status: 'running', acknowledged: true, started_at_ms: 1 },
        session: {
          usage: { context_used: 165_000, context_window: 200_000, compact_at: 167_000 },
          activity: { kind: 'compacting', message: '', since_ms: Date.now() },
        },
      }),
    );
    renderChat(client);
    const row = await screen.findByRole('status', {
      name: 'Claude is compacting the conversation',
    });
    expect(row).toHaveTextContent('Claude is summarizing earlier messages (165k tokens)');
    expect(screen.getByTestId('agent-chat-context-line')).toHaveAttribute(
      'data-tone',
      'compacting',
    );
  });

  it('given no usage should show no ring', async () => {
    const { client } = daemon(() => idle());
    renderChat(client);
    await screen.findByText('fix the test');
    expect(screen.queryByRole('button', { name: /Context used/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Usage' })).not.toBeInTheDocument();
  });

  it('keeps Compact now in the usage popover before the agent reports token counts', async () => {
    const { client, sent } = daemon(() =>
      idle({ capabilities: { ...snapshot.capabilities, compact: true } }),
    );

    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: 'Usage' }));
    const popover = screen.getByRole('dialog', { name: 'Usage' });
    expect(within(popover).queryByText('context used')).not.toBeInTheDocument();
    fireEvent.click(within(popover).getByRole('button', { name: 'Compact now' }));
    expect(sent).toContainEqual({ type: 'conversation_compact', agent_id: 'ag-1' });
  });

  it('given a plan and a narrow pane should offer the plan chip that opens the panel', async () => {
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'go' },
      {
        id: 'p',
        status: 'completed',
        type: 'plan',
        entries: [
          { text: 'Find why', status: 'completed' },
          { text: 'Run tests', status: 'in_progress' },
          { text: 'Open the PR', status: 'pending' },
        ],
      },
    ];
    const { client } = daemon(() => idle({ items }));

    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: 'Plan · 1 of 3' }));
    const plan = screen.getByTestId('agent-chat-plan');
    expect(within(plan).getByText('1 of 3')).toBeInTheDocument();
    expect(within(plan).getByText('Run tests')).toBeInTheDocument();
  });
});

describe('AgentChatView: banners', () => {
  const failed = (failure: 'usage_limit' | 'auth' | 'other', extra = {}): Snapshot => ({
    ...snapshot,
    requests: [],
    turn: { id: 't1', status: 'failed', acknowledged: true, started_at_ms: 1, failure, ...extra },
  });

  it('given a usage limit with a reset time should offer Notify me, which schedules the reminder', async () => {
    const post = vi.fn(() => Promise.resolve());
    const timers: (() => void)[] = [];
    const host: ReminderHost = {
      post,
      setTimer: (run) => timers.push(run),
      now: () => Date.now(),
    };
    const reminders = new ChatReminders(host);
    const at = Date.now() + 3_600_000;
    const { client } = daemon(() => failed('usage_limit', { retry_at_ms: at }));

    renderChat(client, { reminders });

    const banner = await screen.findByText(/^Usage limit reached · resets at /);
    expect(banner).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Notify me' }));
    expect(screen.queryByRole('button', { name: 'Notify me' })).not.toBeInTheDocument();
    expect(reminders.has('ag-1', at)).toBe(true);
    expect(timers).toHaveLength(1);
  });

  it('given a failure for another reason should say the connection was lost and Retry when it can', async () => {
    const { client, sent } = daemon(() => failed('other'));

    renderChat(client);

    const banner = await screen.findByRole('alert');
    expect(banner).toHaveTextContent('Lost connection to Claude');
    expect(screen.queryByRole('button', { name: 'More options' })).not.toBeInTheDocument();
    fireEvent.click(within(banner).getByRole('button', { name: 'Retry' }));
    expect(sent).toContainEqual({ type: 'conversation_retry', agent_id: 'ag-1' });
  });

  it('given a new reset time should offer a reminder again', () => {
    const notify = vi.fn();
    const now = Date.now();
    const reset = now + 3_600_000;
    const { rerender } = render(
      <AgentChatBanners
        agent="Claude"
        now={now}
        banners={[{ kind: 'usageLimit', resetsAtMs: reset }]}
        actions={{ notify }}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Notify me' }));
    expect(notify).toHaveBeenCalledWith(reset);
    expect(screen.queryByRole('button', { name: 'Notify me' })).not.toBeInTheDocument();

    rerender(
      <AgentChatBanners
        agent="Claude"
        now={now}
        banners={[{ kind: 'usageLimit', resetsAtMs: reset + 3_600_000 }]}
        actions={{ notify }}
      />,
    );
    expect(screen.getByRole('button', { name: 'Notify me' })).toBeInTheDocument();
  });

  it('given a sign-in failure should offer Sign in, which runs the agent’s login command', async () => {
    const signIn = vi.fn();
    const { client } = daemon(() => failed('auth'));

    renderChat(client, { signIn });

    const banner = await screen.findByRole('alert');
    expect(banner).toHaveTextContent('Claude isn’t signed in');
    expect(banner.querySelector('.pure-point-logo')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Sign in' }));
    expect(signIn).toHaveBeenCalledWith('claude /login');
  });

  it('given a successful login should refresh health on return and keep the failed turn available', async () => {
    let signedIn = false;
    const { client, sent } = daemon(
      () => failed('auth'),
      (request) =>
        request.type === 'agent_health'
          ? {
              type: 'agent_health_report',
              agents: [
                { agent: 'claude', installed: true, signed_in: signedIn, chat: 'supported' },
              ],
            }
          : undefined,
    );
    const signIn = vi.fn();
    const host = { projectRoot: '/repo', signIn };
    const view = (autoFocus: boolean) => (
      <AgentChatView
        agentId="ag-1"
        agentName="Chris"
        agentType="claude"
        client={client}
        host={host}
        autoFocus={autoFocus}
      />
    );
    const { rerender } = render(view(true));
    fireEvent.click(await screen.findByRole('button', { name: 'Sign in' }));
    expect(signIn).toHaveBeenCalledWith('claude /login');
    rerender(view(false));
    const checksBeforeReturn = sent.filter(({ type }) => type === 'agent_health').length;
    signedIn = true;
    rerender(view(true));

    await waitFor(() => {
      expect(screen.queryByText('Claude isn’t signed in')).not.toBeInTheDocument();
    });
    expect(sent.filter(({ type }) => type === 'agent_health')).toHaveLength(checksBeforeReturn + 1);
    expect(screen.queryByText('Lost connection to Claude')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'More options' })).not.toBeInTheDocument();
    const banner = screen.getByRole('alert');
    expect(banner).toHaveTextContent('Message failed');
    fireEvent.click(within(banner).getByRole('button', { name: 'Retry' }));
    expect(sent).toContainEqual({ type: 'conversation_retry', agent_id: 'ag-1' });
  });

  it('given the agent reports it is signed out should show the sign-in banner before any message', async () => {
    const { client } = daemon(
      () => fresh(),
      (request) =>
        request.type === 'agent_health'
          ? {
              type: 'agent_health_report',
              agents: [{ agent: 'claude', installed: true, signed_in: false, chat: 'supported' }],
            }
          : undefined,
    );

    renderChat(client, { projectRoot: '/repo' });

    expect(await screen.findByText('Claude isn’t signed in')).toBeInTheDocument();
  });

  it('given a daemon that refuses should show its reason', async () => {
    const client: DaemonRequester = {
      send: () => Promise.resolve({ type: 'error', code: 'AGENT_NOT_FOUND', message: 'gone' }),
    };

    renderChat(client);

    expect(await screen.findByRole('alert')).toHaveTextContent('gone');
  });
});

describe('AgentChatView: approvals', () => {
  it('given a command approval should show the command and send the chosen option', async () => {
    const { client, sent } = daemon(() => snapshot);
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(card.querySelector('.pure-point-logo')).toBeInTheDocument();
    expect(within(card).getByText('Run this command?')).toBeInTheDocument();
    expect(within(card).getByText('git push')).toBeInTheDocument();
    expect(within(card).getByRole('button', { name: 'Deny' })).toBeInTheDocument();
    fireEvent.click(within(card).getByRole('button', { name: 'Allow' }));

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'r1',
        decision: { option_id: 'allow' },
      });
    });
  });

  describe('given a question with a whole plan', () => {
    let sight: ReturnType<typeof stubSight>;
    beforeEach(() => {
      sight = stubSight();
    });
    afterEach(() => {
      vi.unstubAllGlobals();
      vi.restoreAllMocks();
    });
    const scrollsToTheEnd = async () => {
      // The card is there a moment before it watches for its end.
      await waitFor(() => {
        expect(sight.has('.agent-chat-plan-end')).toBe(true);
      });
      sight.shows('.agent-chat-plan-end', true);
    };
    const readsTheTitle = () => {
      sight.shows('.agent-chat-card-title-first', true);
      sight.shows('.agent-chat-card-title-last', true);
    };
    const no = { id: 'no', label: "Don't allow", kind: 'deny' as const };
    const standIn = {
      id: 'person:plan:rq-1',
      kind: 'tool' as const,
      title: 'Will you look at a plan?',
      detail: 'too old',
      options: [no],
      status: 'pending' as const,
    };
    const asked = {
      type: 'conversation_plan' as const,
      request: {
        ...standIn,
        title: 'Replace the page?',
        detail: 'App: Shop',
        options: [{ id: 'once', label: 'Allow once', kind: 'allow_once' as const }, no],
      },
      plan: ['Replace the description, en-US', 'And **de-DE**'],
    };

    it('should show every line, and take a yes only after the end was in view', async () => {
      const { client, sent } = daemon(
        () => ({ ...snapshot, requests: [standIn] }),
        (request) => (request.type === 'conversation_plan' ? asked : undefined),
      );
      renderChat(client);
      const list = await screen.findByRole('region', {
        name: "What it will do, in the tool's words (2)",
      });
      const lines = within(list).getAllByRole('listitem');
      // In plain text: nothing is taken for formatting.
      const [first, last] = asked.plan;
      // A screen reader hears where the list ends.
      expect(lines.map((line) => line.textContent)).toEqual([
        first,
        `${String(last)}End of the list`,
      ]);
      const card = screen.getByTestId('agent-chat-request');
      expect(card).toHaveTextContent('Replace the page?');
      expect(card).not.toHaveTextContent('too old');
      const allow = within(card).getByRole('button', { name: 'Allow once' });
      expect(allow).toBeDisabled();
      expect(allow).toHaveAccessibleDescription(/more below/);
      expect(within(card).getByRole('button', { name: "Don't allow" })).toBeEnabled();
      await scrollsToTheEnd();
      expect(card).not.toHaveTextContent('more below');
      // The end alone isn't enough: the title says what it is about.
      sight.shows('.agent-chat-card-title-first', false);
      expect(allow).toBeDisabled();
      expect(allow).toHaveAccessibleDescription(/begins further up/);
      readsTheTitle();
      await waitFor(() => {
        expect(allow).toBeEnabled();
      });
      fireEvent.click(allow);
      await waitFor(() => {
        expect(sent).toContainEqual({
          type: 'conversation_respond',
          agent_id: 'ag-1',
          request_id: 'person:plan:rq-1',
          decision: { option_id: 'once' },
        });
      });
    });

    it('should unfold the whole text of a line, which the yes does not wait for', async () => {
      const text = 'First **line**\nSecond line';
      const { client } = daemon(
        () => ({ ...snapshot, requests: [standIn] }),
        (request) =>
          request.type === 'conversation_plan'
            ? { ...asked, texts: [{ line: 2, text }] }
            : undefined,
      );
      renderChat(client);
      const list = await screen.findByRole('region', { name: /What it will do/ });
      await scrollsToTheEnd();
      readsTheTitle();
      const allow = screen.getByRole('button', { name: 'Allow once' });
      await waitFor(() => {
        expect(allow).toBeEnabled();
      });
      expect(list).not.toHaveTextContent('Second line');
      // Only the line that has one.
      const unfold = within(list).getByRole('button', { name: 'Show the whole text of line 2' });
      fireEvent.click(unfold);
      // In plain text, with its line breaks.
      const whole = within(list).getByText((_, node) => node?.textContent === text);
      expect(whole).toBeVisible();
      expect(allow).toBeEnabled();
      fireEvent.click(within(list).getByRole('button', { name: 'Hide the whole text of line 2' }));
      expect(whole).not.toBeInTheDocument();
    });

    it('should offer only a no while it is not here, and ask for it again', async () => {
      let answers = false;
      const { client } = daemon(
        () => ({ ...snapshot, requests: [standIn] }),
        (request) => {
          if (request.type !== 'conversation_plan') return undefined;
          return answers ? asked : { type: 'error', code: 'IO_ERROR', message: 'gone' };
        },
      );
      renderChat(client);
      const again = await screen.findByRole('button', { name: 'Try again' });
      expect(screen.queryByRole('button', { name: 'Allow once' })).not.toBeInTheDocument();
      expect(screen.getByRole('button', { name: "Don't allow" })).toBeEnabled();
      answers = true;
      fireEvent.click(again);
      expect(await screen.findByText('Replace the page?')).toBeInTheDocument();
      // Until it watches for its end: it would ask for what is unstubbed by then.
      await waitFor(() => {
        expect(sight.has('.agent-chat-plan-end')).toBe(true);
      });
    });
  });

  it('given a safety-check reason should show it under the heading, after the warning notice', async () => {
    const reason =
      'Dangerous rm operation on statically-unresolvable target: command substitution output';
    const { client } = daemon(() => ({
      ...snapshot,
      items: [
        ...snapshot.items,
        {
          id: 'n',
          status: 'completed',
          type: 'notice',
          level: 'warning',
          text: 'Claude asks even in bypass mode',
        },
      ],
      requests: snapshot.requests.map((request) => ({
        ...request,
        title: 'Bash',
        reason,
        detail: 'rm -rf "$(x)"',
      })),
    }));
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    const heading = within(card).getByText('Run this command?');
    const line = within(card).getByText(reason);
    expect(line).toHaveClass('agent-chat-approval-reason');
    expect(heading.compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(within(card).getByText('rm -rf "$(x)"')).toBeInTheDocument();
    const notice = screen.getByText('Claude asks even in bypass mode');
    expect(notice.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('given a plain title containing " — " should not show part of it as a reason', async () => {
    const { client } = daemon(() => ({
      ...snapshot,
      requests: snapshot.requests.map((request) => ({
        ...request,
        kind: 'tool' as const,
        title: 'Write — draft notes',
      })),
    }));
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(within(card).getByText('Write — draft notes?')).toBeInTheDocument();
    expect(card.querySelector('.agent-chat-approval-reason')).toBeNull();
  });

  it('given a command approval without a reason should show no reason line', async () => {
    const { client } = daemon(() => snapshot);
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(within(card).getByText('Run this command?')).toBeInTheDocument();
    expect(card.querySelector('.agent-chat-approval-reason')).toBeNull();
  });

  it('given an edit approval should preview the diff and offer Apply', async () => {
    const items: Item[] = [
      { id: 'u', status: 'completed', type: 'user_message', text: 'edit' },
      {
        id: 'f',
        status: 'running',
        type: 'file_change',
        changes: [
          {
            path: 'Services/CLIInstaller.swift',
            kind: 'modify',
            diff: '',
            hunks: [
              {
                old_start: 31,
                old_lines: 1,
                new_start: 31,
                new_lines: 2,
                lines: ['-a()', '+b()', '+c()'],
              },
            ],
          },
        ],
      },
    ];
    const { client } = daemon(() => ({
      ...snapshot,
      items,
      requests: [
        {
          id: 'r',
          kind: 'file_change',
          title: 'Edit',
          item_id: 'f',
          status: 'pending',
          options: [
            { id: 'y', label: 'Yes', kind: 'allow_once' },
            { id: 's', label: 'Yes, all', kind: 'allow_session' },
            { id: 'n', label: 'No', kind: 'deny' },
          ],
        },
      ],
    }));

    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(within(card).getByText('Edit')).toBeInTheDocument();
    expect(within(card).getByText('+2')).toBeInTheDocument();
    expect(within(card).getByText('c()')).toBeInTheDocument();
    expect(
      within(card)
        .getAllByRole('button')
        .map((button) => button.textContent),
    ).toEqual(['Apply', 'Apply all edits this session', 'Deny']);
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
              allow_custom: true,
            },
          ],
        },
      ],
    };
    const { client, sent } = daemon(() => question);
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(card.querySelector('.pure-point-logo')).toBeInTheDocument();
    const answer = within(card).getByRole('button', { name: 'Answer' });
    expect(answer).toBeDisabled();
    expect(screen.getByPlaceholderText('Something else…')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('radio', { name: /Move/ }));
    fireEvent.click(answer);

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'r2',
        decision: { answers: { q0: ['Move'] } },
      });
    });
  });

  it('given a single question should show no page counter and keep Answer grey until a pick', async () => {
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
              header: 'Focus',
              question: 'Where should focus go?',
              options: [{ label: 'Stay' }, { label: 'Move' }],
              multi_select: false,
              allow_custom: false,
            },
          ],
        },
      ],
    };
    const { client } = daemon(() => question);
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(within(card).getByText('Focus')).toBeInTheDocument();
    expect(within(card).queryByText(/of 1/)).not.toBeInTheDocument();
    expect(within(card).queryByPlaceholderText('Something else…')).not.toBeInTheDocument();
    expect(
      within(card)
        .getAllByRole('button')
        .map((button) => button.textContent),
    ).toEqual(['Skip', 'Answer']);
    expect(within(card).getByRole('button', { name: 'Answer' })).toBeDisabled();
  });

  it('given several questions should page through them and send every answer', async () => {
    const questions: Snapshot = {
      ...snapshot,
      requests: [
        {
          id: 'r3',
          kind: 'question',
          title: 'Questions',
          status: 'pending',
          questions: [
            {
              id: 'platform',
              header: 'Platform',
              question: 'Which apps first?',
              options: [{ label: 'macOS', description: 'Shared SwiftUI' }, { label: 'Windows' }],
              multi_select: false,
              allow_custom: false,
            },
            {
              id: 'checks',
              header: 'Checks',
              question: 'Which checks should I run?',
              options: [{ label: 'Unit tests' }, { label: 'Clippy' }],
              multi_select: true,
              allow_custom: true,
            },
          ],
        },
      ],
    };
    const { client, sent } = daemon(() => questions);
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(within(card).getByText('Platform')).toBeInTheDocument();
    expect(within(card).getByText('1 of 2')).toBeInTheDocument();
    expect(within(card).queryByText('Which checks should I run?')).not.toBeInTheDocument();
    expect(within(card).getByRole('button', { name: 'Next' })).toBeDisabled();
    expect(within(card).queryByRole('button', { name: 'Back' })).not.toBeInTheDocument();

    fireEvent.click(within(card).getByRole('radio', { name: /Windows/ }));
    expect(await within(card).findByText('Which checks should I run?')).toBeInTheDocument();
    expect(within(card).getByText('2 of 2')).toBeInTheDocument();
    expect(within(card).getByText('Pick any that apply.')).toBeInTheDocument();
    const answer = within(card).getByRole('button', { name: 'Answer' });
    expect(answer).toBeDisabled();

    fireEvent.keyDown(card, { key: '2' });
    expect(within(card).getByRole('checkbox', { name: /Clippy/ })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    fireEvent.change(within(card).getByPlaceholderText('Something else…'), {
      target: { value: 'Lint' },
    });

    fireEvent.keyDown(card, { key: 'Escape' });
    expect(within(card).getByRole('radio', { name: /Windows/ })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    fireEvent.keyDown(card, { key: 'Enter' });
    fireEvent.click(await within(card).findByRole('button', { name: 'Answer' }));

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'r3',
        decision: { answers: { platform: ['Windows'], checks: ['Clippy', 'Lint'] } },
      });
    });
  });

  const stepper = (
    questions: NonNullable<Snapshot['requests'][number]['questions']>,
    id = 'rs',
  ): Snapshot => ({
    ...snapshot,
    requests: [{ id, kind: 'question', title: 'A few choices', status: 'pending', questions }],
  });
  const single = (id: string, labels: string[], allowCustom = false) => ({
    id,
    header: id,
    question: `${id}?`,
    options: labels.map((label) => ({ label })),
    multi_select: false,
    allow_custom: allowCustom,
  });
  const settle = () =>
    new Promise((resolve) => {
      setTimeout(resolve, 260);
    });

  it('given several questions should label the card with the request title', async () => {
    const { client } = daemon(() => stepper([single('a', ['A']), single('b', ['B'])]));
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(card).toHaveAccessibleName('A few choices');
  });

  it('given a number or Escape typed in Something else should type it, not pick or go back', async () => {
    const { client } = daemon(() =>
      stepper([single('a', ['A']), single('b', ['One', 'Two'], true)]),
    );
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    fireEvent.click(within(card).getByRole('radio', { name: 'A' }));
    const field = await within(card).findByPlaceholderText('Something else…');

    fireEvent.keyDown(field, { key: '1' });
    fireEvent.keyDown(field, { key: 'Escape' });
    expect(within(card).getByRole('radio', { name: 'One' })).toHaveAttribute(
      'aria-checked',
      'false',
    );
    expect(within(card).getByText('b?')).toBeInTheDocument();
  });

  it('given Back or Escape before the move on should stay where the person went', async () => {
    const { client } = daemon(() =>
      stepper([single('a', ['A']), single('b', ['B']), single('c', ['C'])]),
    );
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    fireEvent.click(within(card).getByRole('radio', { name: 'A' }));
    await within(card).findByText('b?');
    await settle();

    fireEvent.click(within(card).getByRole('radio', { name: 'B' }));
    fireEvent.keyDown(card, { key: 'Escape' });
    expect(within(card).getByText('a?')).toBeInTheDocument();
    await settle();
    expect(within(card).getByText('a?')).toBeInTheDocument();

    fireEvent.click(within(card).getByRole('button', { name: 'Next' }));
    expect(within(card).getByText('b?')).toBeInTheDocument();
    fireEvent.click(within(card).getByRole('button', { name: 'Back' }));
    expect(within(card).getByText('a?')).toBeInTheDocument();
    expect(card).toHaveFocus();
  });

  it('given typing into Something else before the move on should stay on the page', async () => {
    const { client } = daemon(() => stepper([single('a', ['A'], true), single('b', ['B'])]));
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    fireEvent.click(within(card).getByRole('radio', { name: 'A' }));
    fireEvent.focus(within(card).getByPlaceholderText('Something else…'));
    await settle();
    expect(within(card).getByText('a?')).toBeInTheDocument();
  });

  it('given a pick on the last page should neither move nor send', async () => {
    const { client, sent } = daemon(() => stepper([single('a', ['A']), single('b', ['B'])]));
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    fireEvent.click(within(card).getByRole('radio', { name: 'A' }));
    fireEvent.click(await within(card).findByRole('radio', { name: 'B' }));
    await settle();
    expect(within(card).getByText('b?')).toBeInTheDocument();
    expect(sent.some((request) => request.type === 'conversation_respond')).toBe(false);
  });

  it('given a double-click on a single choice should not pick on the next page too', async () => {
    const { client } = daemon(() => stepper([single('a', ['A']), single('b', ['B'])]));
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    fireEvent.click(within(card).getByRole('radio', { name: 'A' }));
    fireEvent.click(await within(card).findByRole('radio', { name: 'B' }));
    expect(within(card).getByRole('radio', { name: 'B' })).toHaveAttribute('aria-checked', 'false');
    await settle();
    fireEvent.click(within(card).getByRole('radio', { name: 'B' }));
    expect(within(card).getByRole('radio', { name: 'B' })).toHaveAttribute('aria-checked', 'true');
  });

  it('given more than nine options should number the first nine and leave Ctrl+1 to the app', async () => {
    const labels = Array.from({ length: 10 }, (_, index) => `Option ${String(index + 1)}`);
    const { client } = daemon(() => stepper([single('a', labels)]));
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    const keys = [...card.querySelectorAll('.agent-chat-choice-key')].map((key) => key.textContent);
    expect(keys).toEqual(['1', '2', '3', '4', '5', '6', '7', '8', '9', '']);

    fireEvent.keyDown(card, { key: '1', ctrlKey: true });
    expect(within(card).getByRole('radio', { name: 'Option 1' })).toHaveAttribute(
      'aria-checked',
      'false',
    );
    fireEvent.keyDown(card, { key: '1' });
    expect(within(card).getByRole('radio', { name: 'Option 1' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
  });

  it('given Enter while an input method is composing should not send', async () => {
    const { client, sent } = daemon(() => stepper([single('a', [], true)]));
    renderChat(client);
    const card = await screen.findByTestId('agent-chat-request');
    const field = within(card).getByRole('textbox');
    fireEvent.change(field, { target: { value: 'にほん' } });
    fireEvent.keyDown(field, { key: 'Enter', isComposing: true });
    expect(sent.some((request) => request.type === 'conversation_respond')).toBe(false);
    fireEvent.keyDown(field, { key: 'Enter' });
    await waitFor(() => {
      expect(sent).toContainEqual(
        expect.objectContaining({ decision: { answers: { a: ['にほん'] } } }),
      );
    });
  });

  it('given a question to skip should send no answers', async () => {
    const question: Snapshot = {
      ...snapshot,
      requests: [
        {
          id: 'r4',
          kind: 'question',
          title: 'Question',
          status: 'pending',
          questions: [
            {
              id: 'q0',
              question: 'Why?',
              options: [],
              multi_select: false,
              allow_custom: false,
            },
          ],
        },
      ],
    };
    const { client, sent } = daemon(() => question);
    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    fireEvent.click(within(card).getByRole('button', { name: 'Skip' }));

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'r4',
        decision: {},
      });
    });
  });

  it('given a plan to sign off should list its steps with Start building and Keep planning', async () => {
    const { client } = daemon(() => ({
      ...snapshot,
      requests: [
        {
          id: 'rp',
          kind: 'plan',
          title: 'Plan',
          detail: '1. Split the view\n2. Group tool calls',
          status: 'pending',
          options: [
            { id: 'y', label: 'Yes', kind: 'allow_once' },
            { id: 'n', label: 'No', kind: 'deny' },
          ],
        },
      ],
    }));

    renderChat(client);

    const card = await screen.findByTestId('agent-chat-request');
    expect(card.querySelector('.pure-point-logo')).toBeInTheDocument();
    expect(within(card).getAllByRole('listitem')).toHaveLength(2);
    expect(within(card).getByRole('button', { name: 'Start building' })).toBeInTheDocument();
    expect(within(card).getByRole('button', { name: 'Keep planning' })).toBeInTheDocument();
  });
});

describe('AgentChatView: composer', () => {
  it('given a typed message and Enter should send it and clear the box', async () => {
    const { client, sent } = daemon(() => idle());
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, 'also update the docs');
    await act(async () => {
      fireEvent.keyDown(box, { key: 'Enter' });
      await Promise.resolve();
    });

    expect(sent).toContainEqual({
      type: 'conversation_submit',
      ui: true,
      request_id: expect.any(String) as unknown,
      agent_id: 'ag-1',
      text: 'also update the docs',
      expected_session_id: 's1',
    });
    expect(box).toHaveValue('');
  });

  it('given Shift+Enter or an input method composing should not send', async () => {
    const { client, sent } = daemon(() => idle());
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, 'line one');
    fireEvent.keyDown(box, { key: 'Enter', shiftKey: true });
    fireEvent.keyDown(box, { key: 'Enter', isComposing: true });

    expect(sent.some((request) => request.type === 'conversation_submit')).toBe(false);
  });

  it('given a running turn and an empty box should offer Stop, which interrupts the turn', async () => {
    const { client, sent } = daemon(() => ({ ...snapshot, requests: [] }));
    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: 'Stop Claude' }));

    await waitFor(() => {
      expect(sent).toContainEqual({ type: 'conversation_interrupt', agent_id: 'ag-1' });
    });
  });

  it('given Esc in an empty composer while the agent works should stop it', async () => {
    const { client, sent } = daemon(() => ({ ...snapshot, requests: [] }));
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    // Esc stops only once the running snapshot has loaded (Stop shows then).
    await screen.findByRole('button', { name: 'Stop Claude' });

    fireEvent.keyDown(box, { key: 'Escape' });

    await waitFor(() => {
      expect(sent).toContainEqual({ type: 'conversation_interrupt', agent_id: 'ag-1' });
    });
  });

  it('given text while the agent works should offer send, which queues it', async () => {
    const { client } = daemon(() => ({ ...snapshot, requests: [] }));
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, 'next');

    expect(screen.getByRole('button', { name: 'Send message' })).toBeEnabled();
    expect(screen.queryByRole('button', { name: 'Stop Claude' })).not.toBeInTheDocument();
  });

  it('given / at the start should list commands, skills and saved prompts and insert the choice', async () => {
    const { client } = daemon(
      () =>
        idle({
          session: {
            commands: [
              { name: 'review', description: 'Review the changes on this branch', kind: 'command' },
              { name: 'rust-skills', description: 'Rust guidelines', kind: 'skill' },
            ],
          },
        }),
      (request) =>
        request.type === 'list_templates'
          ? {
              type: 'template_list',
              templates: [
                {
                  name: 'refactor',
                  description: '',
                  agent: 'claude',
                  source: 'local',
                  variables: [],
                },
              ],
            }
          : request.type === 'get_template'
            ? {
                type: 'template_detail',
                name: 'refactor',
                description: '',
                agent: 'claude',
                body: 'Refactor this for clarity.',
                source: 'local',
                variables: [],
              }
            : undefined,
    );
    renderChat(client, { projectRoot: '/repo' });
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, '/');

    const menu = await screen.findByRole('listbox');
    expect(within(menu).getByRole('group', { name: 'Commands' })).toBeInTheDocument();
    expect(within(menu).getByRole('group', { name: 'Skills' })).toBeInTheDocument();
    expect(await within(menu).findByText('PurePoint · refactor.md')).toBeInTheDocument();
    expect(within(menu).getAllByRole('option')[0]).toHaveAttribute('aria-selected', 'true');

    const command = within(menu).getByRole('option', { name: /^\/review/ });
    const skill = within(menu).getByRole('option', { name: /rust-skills/ });
    const scrollIntoView = vi.fn();
    Object.assign(command, { scrollIntoView: vi.fn() });
    Object.assign(skill, { scrollIntoView });
    fireEvent.keyDown(box, { key: 'ArrowDown' });
    expect(skill).toHaveAttribute('aria-selected', 'true');
    expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' });
    fireEvent.keyDown(box, { key: 'ArrowUp' });
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(box).toHaveValue('/review ');

    await typeInto(box, '/ref');
    await act(async () => {
      fireEvent.keyDown(box, { key: 'Tab' });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(box).toHaveValue('Refactor this for clarity.');
    });
  });

  it('offers only skills inline and submits multiple selections in one draft', async () => {
    const { client, sent } = daemon(() =>
      idle({
        session: {
          commands: [
            { name: 'compact', kind: 'command' },
            { name: 'review', kind: 'skill' },
            { name: 'simplify', kind: 'skill' },
          ],
        },
      }),
    );
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, 'Use /');
    const menu = await screen.findByRole('listbox', { name: 'Skills' });
    expect(
      within(menu)
        .getAllByRole('option')
        .map((row) => row.textContent),
    ).toEqual(['/review', '/simplify']);
    expect(sent).not.toContainEqual(expect.objectContaining({ type: 'list_templates' }));
    fireEvent.keyDown(box, { key: 'Tab' });
    expect(box).toHaveValue('Use /review ');

    await typeInto(box, 'Use /review then /si');
    expect(await screen.findByRole('option', { name: '/simplify' })).toBeInTheDocument();
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(box).toHaveValue('Use /review then /simplify ');
    await typeInto(box, 'Use /review then /simplify on the diff');
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(sent).toContainEqual(
      expect.objectContaining({
        type: 'conversation_submit',
        text: 'Use /review then /simplify on the diff',
      }),
    );
  });

  it('keeps a refused draft when an earlier saved prompt finishes loading', async () => {
    let finishTemplate!: (value: Response) => void;
    const template = new Promise<Response>((resolve) => {
      finishTemplate = resolve;
    });
    const savedPrompt = {
      name: 'refactor',
      description: '',
      agent: 'claude',
      source: 'local',
      variables: [],
    };
    const { client, sent } = daemon(
      () => idle(),
      (request) => {
        if (request.type === 'list_templates')
          return { type: 'template_list', templates: [savedPrompt] };
        if (request.type === 'get_template') return template;
        if (request.type === 'conversation_submit')
          return { type: 'error', code: 'REFUSED', message: 'Try again' };
        return undefined;
      },
    );
    renderChat(client, { projectRoot: '/repo' });
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    await typeInto(box, '/ref');
    await screen.findByRole('option', { name: /refactor/ });
    fireEvent.keyDown(box, { key: 'Tab' });
    expect(sent).toContainEqual(expect.objectContaining({ type: 'get_template' }));
    fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
    expect(sent).toContainEqual(
      expect.objectContaining({ type: 'conversation_submit', text: '/ref' }),
    );
    expect(await screen.findByText('Try again')).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Send message' })).toBeEnabled();
    });
    await act(async () => {
      finishTemplate({ type: 'template_detail', ...savedPrompt, body: 'A late template' });
      await template;
    });
    expect(box).toHaveValue('/ref');
  });

  it('given Esc with the menu open should close it and keep the text', async () => {
    const { client } = daemon(() =>
      idle({ session: { commands: [{ name: 'review', kind: 'command' }] } }),
    );
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, '/re');
    expect(await screen.findByRole('listbox')).toBeInTheDocument();
    fireEvent.keyDown(box, { key: 'Escape' });

    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
    expect(box).toHaveValue('/re');
  });

  it('given @ should list project files and send the chosen one as a mention', async () => {
    const listFiles = vi.fn(() =>
      Promise.resolve([
        {
          relativePath: 'apps/ui/AgentChatView.tsx',
          absolutePath: '/repo/apps/ui/AgentChatView.tsx',
        },
        { relativePath: 'README.md', absolutePath: '/repo/README.md' },
      ]),
    );
    const { client, sent } = daemon(() => idle());
    renderChat(client, { listFiles });
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });

    await typeInto(box, 'Look at @agent');
    const option = await screen.findByRole('option', { name: /AgentChatView\.tsx/ });
    expect(within(option).getByText('apps/ui')).toBeInTheDocument();
    fireEvent.click(option);
    expect(box).toHaveValue('Look at @apps/ui/AgentChatView.tsx ');

    await act(async () => {
      fireEvent.keyDown(box, { key: 'Enter' });
      await Promise.resolve();
    });
    expect(sent).toContainEqual({
      type: 'conversation_submit',
      ui: true,
      request_id: expect.any(String) as unknown,
      agent_id: 'ag-1',
      text: 'Look at @apps/ui/AgentChatView.tsx',
      expected_session_id: 's1',
      mentions: [{ path: 'apps/ui/AgentChatView.tsx' }],
    });
  });

  it('given a managed sender and uncertain delivery should identify both on the original message', async () => {
    const { client } = daemon(() => ({
      ...idle(),
      items: [
        {
          id: 'm-sender',
          type: 'user_message',
          status: 'completed',
          text: 'original prompt',
          sender: {
            source: 'managed_agent',
            id: 'ag-sender',
            name: 'Builder',
            worktree_id: 'wt-1',
          },
        },
      ],
      deliveries: {
        'r-uncertain': {
          request_id: 'r-uncertain',
          message_id: 'm-sender',
          turn_id: 't2',
          state: 'uncertain',
          acknowledged: false,
        },
      },
    }));
    renderChat(client);

    const bubble = await screen.findByRole('group', { name: 'Builder' });
    expect(bubble).toHaveTextContent('original prompt');
    expect(bubble).toHaveTextContent('Delivery or outcome uncertain');
  });

  it('uses the daemon queue projection while an idle send is being admitted', async () => {
    vi.useFakeTimers();
    const start = idle({
      deliveries: {
        first: {
          request_id: 'first',
          message_id: 'm-first',
          turn_id: 't-first',
          state: 'queued',
          acknowledged: false,
        },
      },
    });
    const { client, sent } = daemon(
      () => start,
      (request) => {
        if (request.type !== 'conversation_poll' || request.after_revision !== start.revision) {
          return undefined;
        }
        return {
          type: 'conversation_updates',
          agent_id: 'ag-1',
          revision: start.revision + 1,
          events: [
            { type: 'queued', message: { id: 'm-second', text: 'Wait my turn', state: 'held' } },
          ],
        };
      },
    );
    await act(async () => {
      renderChat(client);
      await Promise.resolve();
    });
    expect(screen.getByText('Ready')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Queued/ })).not.toBeInTheDocument();

    // The previous turn is still idle while a real backlog waits.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(conversationState.CONVERSATION_POLL_IDLE_MS);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Queued · 1' }));
    expect(screen.getByRole('list', { name: 'Queued messages' })).toHaveTextContent('Wait my turn');
    fireEvent.click(screen.getByRole('button', { name: 'Remove queued message' }));
    expect(sent).toContainEqual({
      type: 'conversation_unqueue',
      agent_id: 'ag-1',
      queued_id: 'm-second',
    });
  });

  it('given a burst should start collapsed and expose the last row actions without replacing chat', async () => {
    const { client, sent } = daemon(() => ({
      ...snapshot,
      requests: [],
      capabilities: { ...snapshot.capabilities, steer: true },
      queued: Array.from({ length: 64 }, (_, index) => ({
        id: `q${String(index + 1)}`,
        text: index === 63 ? 'Also update the Linux guide' : 'a'.repeat(64 * 1024),
        state: index === 63 ? 'handed_over' : 'held',
        sender: { source: 'managed_agent', name: 'Builder' },
      })),
    }));

    renderChat(client);

    const toggle = await screen.findByRole('button', { name: 'Queued · 64' });
    const composer = screen.getByTestId('agent-chat-composer');
    const transcript = screen.getByRole('main');
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByRole('list', { name: 'Queued messages' })).not.toBeInTheDocument();
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute('aria-expanded', 'true');
    const list = screen.getByRole('list', { name: 'Queued messages' });
    const rows = within(list).getAllByRole('listitem');
    expect(rows).toHaveLength(64);
    expect(list).not.toHaveTextContent('a'.repeat(200));
    expect(screen.getByTestId('agent-chat-composer')).toBe(composer);
    expect(screen.getByRole('main')).toBe(transcript);
    const row = rows[63];
    if (row === undefined) throw new Error('Missing the last queue row');
    expect(row).toHaveTextContent('Builder · Awaiting agent');
    expect(row).toHaveTextContent('“Also update the Linux guide”');
    expect(
      within(row).queryByRole('button', { name: 'Interrupt and send next' }),
    ).not.toBeInTheDocument();
    const held = rows[62];
    if (held === undefined) throw new Error('Missing a held row');
    fireEvent.click(within(held).getByRole('button', { name: 'Interrupt and send next' }));
    expect(sent).toContainEqual({
      type: 'conversation_steer_tracked',
      agent_id: 'ag-1',
      queued_id: 'q63',
      expected_turn_id: 't1',
    });
    fireEvent.click(within(row).getByRole('button', { name: 'Remove queued message' }));
    expect(sent).toContainEqual({
      type: 'conversation_unqueue',
      agent_id: 'ag-1',
      queued_id: 'q64',
    });
  });

  it('uses the observed turn for ordinary Send and offers a strict next-turn choice', async () => {
    const { client, sent } = daemon(() => ({
      ...snapshot,
      requests: [],
      capabilities: { ...snapshot.capabilities, steer: true, native_follow_up: true },
    }));
    renderChat(client);
    const draft = await screen.findByRole('combobox', { name: 'Message Claude' });
    fireEvent.change(draft, { target: { value: 'Follow up during the tool' } });
    fireEvent.keyDown(draft, { key: 'Enter' });
    await waitFor(() => {
      expect(draft).toHaveValue('');
    });
    expect(sent).toContainEqual(
      expect.objectContaining({
        type: 'conversation_submit',
        text: 'Follow up during the tool',
        follow_up_turn_id: 't1',
        ui: true,
      }),
    );

    fireEvent.change(draft, { target: { value: 'Wait until it finishes' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send options' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Queue for next turn' }));
    await waitFor(() => {
      expect(draft).toHaveValue('');
    });
    const queued = sent.find(
      (request) =>
        request.type === 'conversation_submit' && request.text === 'Wait until it finishes',
    );
    expect(queued).toBeDefined();
    expect(queued).not.toHaveProperty('follow_up_turn_id');
  });

  it('offers the negotiated Claude action and shows the resulting deferral', async () => {
    const { client, sent } = daemon(
      () => ({
        ...snapshot,
        requests: [],
        capabilities: { ...snapshot.capabilities, steer: true },
      }),
      (request) => {
        if (request.type !== 'conversation_submit_steered') return undefined;
        return {
          type: 'conversation_receipt',
          agent_id: request.agent_id,
          requests: [],
          delivery: {
            request_id: request.request_id,
            message_id: 'user-2',
            turn_id: 'reserved',
            state: 'queued',
            acknowledged: false,
            steer_outcome: 'queued_for_next_turn',
          },
        };
      },
    );
    renderChat(client);
    const draft = await screen.findByRole('combobox', { name: 'Message Claude' });
    fireEvent.change(draft, { target: { value: 'Follow a different plan' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send options' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Interrupt and send next' }));
    expect(await screen.findByText('Queued for next turn')).toBeInTheDocument();
    expect(sent).toContainEqual(
      expect.objectContaining({
        type: 'conversation_submit_steered',
        text: 'Follow a different plan',
        expected_turn_id: 't1',
      }),
    );
    expect(draft).toHaveValue('');
  });

  it.each(['snapshot', 'receipt'] as const)(
    'shows the sent message and clears pending steering feedback when joined via %s',
    async (source) => {
      const pending: Delivery = {
        request_id: 'follow-up-request',
        message_id: 'follow-up',
        turn_id: 'reserved',
        state: 'starting',
        acknowledged: false,
        steer_outcome: 'pending',
      };
      let joined: Delivery = {
        ...pending,
        accepted_turn_id: 't1',
        state: 'accepted',
        acknowledged: true,
        steer_outcome: 'joined_running_turn',
      };
      let current: Snapshot = {
        ...snapshot,
        thread: { driver: 'codex' },
        requests: [],
        capabilities: { ...snapshot.capabilities, steer: true, native_follow_up: true },
        queued: [{ id: pending.message_id, text: 'Follow up', state: 'held' }],
      };
      const { client } = daemon(
        () => current,
        (request) => {
          if (request.type === 'conversation_poll' && request.after_revision < current.revision) {
            return { type: 'conversation', snapshot: current };
          }
          if (request.type === 'conversation_steer_tracked') {
            return {
              type: 'conversation_receipt',
              agent_id: 'ag-1',
              requests: [],
              delivery: pending,
            };
          }
          if (request.type === 'conversation_submit') {
            joined = {
              ...joined,
              request_id: request.request_id,
              message_id: 'new-follow-up',
              turn_id: 'new-reserved',
            };
            return {
              type: 'conversation_receipt',
              agent_id: 'ag-1',
              requests: [],
              delivery: joined,
            };
          }
          return undefined;
        },
      );
      renderChat(client);
      fireEvent.click(await screen.findByRole('button', { name: 'Queued · 1' }));
      fireEvent.click(screen.getByRole('button', { name: 'Send now' }));
      const acknowledgement = await screen.findByText('Awaiting steering acknowledgement');
      expect(acknowledgement).toHaveAttribute('role', 'status');

      const sentText = source === 'receipt' ? 'Another follow up' : 'Follow up';
      if (source === 'receipt') {
        const composer = screen.getByTestId('agent-chat-composer');
        fireEvent.change(within(composer).getByRole('combobox'), { target: { value: sentText } });
        fireEvent.click(within(composer).getByRole('button', { name: 'Send message' }));
        await waitFor(() => {
          expect(within(composer).getByRole('combobox')).toHaveValue('');
        });
        expect(acknowledgement).not.toBeInTheDocument();
        expect(screen.queryByText('Joined running turn')).not.toBeInTheDocument();
      }

      current = {
        ...current,
        revision: current.revision + 1,
        deliveries: { [pending.request_id]: pending, [joined.request_id]: joined },
        queued: source === 'receipt' ? (current.queued ?? []) : [],
        items: [
          ...current.items,
          {
            id: joined.message_id,
            turn_id: 't1',
            type: 'user_message',
            status: 'completed',
            text: sentText,
            sender: { source: 'ui' },
          },
        ],
      };
      const sent = await within(screen.getByRole('main')).findByText(sentText);
      expect(sent).toBeInTheDocument();
      expect(acknowledgement).not.toBeInTheDocument();
      expect(screen.queryByText('Joined running turn')).not.toBeInTheDocument();

      current = {
        ...current,
        revision: current.revision + 1,
        deliveries: { ...current.deliveries, [joined.request_id]: { ...joined, state: 'failed' } },
      };
      expect(
        await screen.findByText('Turn failed', { selector: '[role="status"]' }),
      ).toBeInTheDocument();
    },
  );

  it('given a message from another mesh computer should label it with the roster name', async () => {
    const { client } = daemon(() => ({
      ...idle(),
      items: [
        {
          id: 'm-peer',
          type: 'user_message',
          status: 'completed',
          text: 'from the studio',
          sender: { source: 'mesh_peer', id: 'ag-claimed', name: 'Claimed', machine: 'm-studio' },
        },
      ],
      queued: [
        {
          id: 'q-peer',
          text: 'next',
          state: 'held',
          sender: { source: 'mesh_peer', machine: 'm-laptop' },
        },
      ],
    }));
    renderChat(client, { meshMemberNames: new Map([['m-studio', 'Studio']]) });

    const bubble = await screen.findByRole('group', { name: 'from Studio' });
    expect(bubble).toHaveTextContent('from the studio');
    expect(bubble).not.toHaveTextContent('Claimed');
    fireEvent.click(await screen.findByRole('button', { name: 'Queued · 1' }));
    // Not in the roster, and never its member ID.
    expect(
      within(screen.getByRole('list', { name: 'Queued messages' })).getByText(
        'from another machine · Queued',
      ),
    ).toBeInTheDocument();
  });

  it('given queued senders and no steer capability should show provenance and hide Send now', async () => {
    const { client } = daemon(() => ({
      ...snapshot,
      requests: [],
      queued: [
        { id: 'q1', text: 'legacy', state: 'held' },
        { id: 'q2', text: 'from UI', state: 'held', sender: { source: 'ui' } },
      ],
    }));
    renderChat(client);
    fireEvent.click(await screen.findByRole('button', { name: 'Queued · 2' }));
    const list = within(screen.getByRole('list', { name: 'Queued messages' }));
    expect(list.getByText('Unattributed · Queued')).toBeInTheDocument();
    expect(list.getByText('You · Queued')).toBeInTheDocument();
    expect(list.queryByRole('button', { name: 'Send now' })).not.toBeInTheDocument();
  });

  it('given the mode and model capabilities should show the confirmed values and change them', async () => {
    const { client, sent } = daemon(() =>
      idle({
        capabilities: { ...snapshot.capabilities, set_mode: true, set_model: true },
        session: {
          modes: [
            { id: 'default', label: 'Ask first' },
            { id: 'acceptEdits', label: 'Accept edits' },
          ],
          current_mode: 'default',
          models: [
            { id: 'opus', label: 'Opus 5.5' },
            { id: 'sonnet', label: 'Sonnet 5.5' },
          ],
          current_model: 'opus',
        },
      }),
    );

    renderChat(client);

    fireEvent.click(await screen.findByRole('button', { name: /Ask first/ }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: /Accept edits/ }));
    expect(sent).toContainEqual({
      type: 'conversation_set_mode',
      agent_id: 'ag-1',
      mode: 'acceptEdits',
    });
    fireEvent.click(screen.getByRole('button', { name: /Opus 5\.5/ }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: /Sonnet 5\.5/ }));
    expect(sent).toContainEqual({
      type: 'conversation_set_model',
      agent_id: 'ag-1',
      model: 'sonnet',
    });
  });

  it('given listed models without a confirmed model should open Model with no selection', async () => {
    const { client, sent } = daemon(() =>
      idle({
        thread: { ...snapshot.thread, model: 'opus' },
        capabilities: { ...snapshot.capabilities, set_model: true },
        session: {
          models: [
            { id: 'opus', label: 'Opus 5.5' },
            { id: 'sonnet', label: 'Sonnet 5.5' },
          ],
        },
      }),
    );

    renderChat(client);
    fireEvent.click(await screen.findByRole('button', { name: 'Model' }));
    const opus = screen.getByRole('menuitemradio', { name: 'Opus 5.5' });
    const sonnet = screen.getByRole('menuitemradio', { name: 'Sonnet 5.5' });
    expect(opus).toHaveAttribute('aria-checked', 'false');
    expect(sonnet).toHaveAttribute('aria-checked', 'false');
    fireEvent.click(sonnet);
    expect(sent).toContainEqual({
      type: 'conversation_set_model',
      agent_id: 'ag-1',
      model: 'sonnet',
    });
  });

  it('given no mode or model capability should show neither chip, nor attach without attachments', async () => {
    const { client } = daemon(() =>
      idle({
        session: {
          modes: [{ id: 'default', label: 'Ask first' }],
          current_mode: 'default',
          models: [{ id: 'opus', label: 'Opus 5.5' }],
          current_model: 'opus',
        },
      }),
    );
    renderChat(client);
    await screen.findByText('fix the test');
    expect(screen.queryByRole('button', { name: /Ask first/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Opus 5\.5/ })).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Attach files or images' }),
    ).not.toBeInTheDocument();
  });

  it.each([true, false])(
    'follows attachments=%s even when Retry and the other unrelated actions are absent',
    async (attachments) => {
      const useConversation = conversationState.useAgentConversation;
      const unrelatedActions = new Set([
        'retry',
        'compact',
        'setModel',
        'setMode',
        'sendNow',
        'unqueue',
      ]);
      const hook = vi
        .spyOn(conversationState, 'useAgentConversation')
        .mockImplementation(function useConversationWithoutActions(agentId, client) {
          return new Proxy(useConversation(agentId, client), {
            get(target, property, receiver): unknown {
              return typeof property === 'string' && unrelatedActions.has(property)
                ? undefined
                : Reflect.get(target, property, receiver);
            },
          });
        });
      try {
        const { client } = daemon(() =>
          idle({
            capabilities: { ...snapshot.capabilities, attachments },
          }),
        );
        renderChat(client);
        await screen.findByText('fix the test');
        const attach = screen.queryByRole('button', { name: 'Attach files or images' });
        if (attachments) expect(attach).toBeEnabled();
        else expect(attach).not.toBeInTheDocument();
      } finally {
        hook.mockRestore();
      }
    },
  );

  it('holds the exact draft until acknowledgement and leaves it in place on refusal', async () => {
    const replies: { accept: () => void; refuse: () => void }[] = [];
    const { client, sent } = daemon(
      () => idle(),
      (request) =>
        request.type === 'conversation_submit'
          ? new Promise<Response>((resolve) => {
              replies.push({
                accept: () => {
                  resolve(submissionReceipt(request.agent_id, request.request_id));
                },
                refuse: () => {
                  resolve({ type: 'error', code: 'REFUSED', message: 'Try again' });
                },
              });
            })
          : undefined,
    );
    const submissions = () => sent.filter((request) => request.type === 'conversation_submit');
    renderChat(client);
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    await typeInto(box, '  keep this draft  ');
    const send = screen.getByRole('button', { name: 'Send message' });
    fireEvent.click(send);
    expect(box).toHaveValue('  keep this draft  ');
    expect(send).toBeDisabled();
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(submissions()).toHaveLength(1);

    await act(async () => {
      replies[0]?.refuse();
      await Promise.resolve();
    });
    expect(send).toBeEnabled();
    expect(box).toHaveValue('  keep this draft  ');
    fireEvent.click(send);
    await act(async () => {
      replies[1]?.accept();
      await Promise.resolve();
    });
    expect(box).toHaveValue('');
    expect(submissions().map(({ text }) => text)).toEqual(['keep this draft', 'keep this draft']);
    const [first, retry] = submissions();
    expect(retry?.request_id).toBe(first?.request_id);
  });

  it('given a file from the workspace viewer dropped on the chat header should insert its path once', async () => {
    const { client, sent } = daemon(() => idle());
    renderChat(client, { machineIdentity: 'machine:test' });
    const box = await screen.findByRole('combobox');
    await typeInto(box, 'Review');
    const pane = screen.getByTestId('agent-chat');
    const header = pane.firstElementChild as HTMLElement;
    const type = 'application/x-purepoint-file-path';
    const dataTransfer = {
      types: [type],
      getData: () => JSON.stringify({ path: '/work/a b.txt', host: 'machine:test' }),
    };
    fireEvent.dragOver(header, { dataTransfer });
    expect(pane).toHaveAttribute('data-file-drop');
    fireEvent.drop(header, { dataTransfer });
    expect(box).toHaveValue("Review '/work/a b.txt' ");
    expect(pane).not.toHaveAttribute('data-file-drop');
    expect(
      sent.some(
        (request) => request.type === 'attach_file' || request.type === 'conversation_submit',
      ),
    ).toBe(false);
  });

  it('given a file from another machine should keep the draft and show the reason', async () => {
    const { client } = daemon(() => idle());
    renderChat(client);
    const box = await screen.findByRole('combobox');
    await typeInto(box, 'Review');
    fireEvent.drop(box, {
      dataTransfer: {
        types: ['application/x-purepoint-file-path'],
        getData: () => JSON.stringify({ path: '/work/report.txt', host: 'machine:remote' }),
      },
    });
    expect(box).toHaveValue('Review');
    expect(screen.getByText('This file is on a different machine.')).toBeInTheDocument();
  });

  it('given an external file dropped on the pane should wait for upload and append to the latest draft', async () => {
    let finishUpload!: (response: Response) => void;
    const upload = new Promise<Response>((resolve) => {
      finishUpload = resolve;
    });
    const { client, sent } = daemon(
      () => idle(),
      (request) => (request.type === 'attach_file' ? upload : undefined),
    );
    renderChat(client);
    const box = await screen.findByRole('combobox');
    await typeInto(box, 'Before');
    const file = {
      name: 'notes.txt',
      size: 1,
      type: 'text/plain',
      arrayBuffer: () => Promise.resolve(new Uint8Array([65]).buffer),
    };
    fireEvent.drop(screen.getByTestId('agent-chat'), {
      dataTransfer: { types: ['Files'], items: [], files: [file] },
    });
    await waitFor(() => {
      expect(sent.some((request) => request.type === 'attach_file')).toBe(true);
    });
    await typeInto(box, 'While uploading');
    expect(screen.getByRole('button', { name: 'Send message' })).toBeDisabled();
    finishUpload({ type: 'attach_file_result', received: 1, path: '/host/notes.txt' });
    await waitFor(() => {
      expect(box).toHaveValue("While uploading '/host/notes.txt' ");
    });
    expect(sent.some((request) => request.type === 'conversation_submit')).toBe(false);
  });

  it('given a mixed transcript drop should keep a picture and successful path after a failed file', async () => {
    const { client, sent } = daemon(
      () => idle({ capabilities: { ...snapshot.capabilities, attachments: true } }),
      (request) => {
        if (request.type !== 'attach_file') return undefined;
        return request.name === 'broken.txt'
          ? { type: 'error', code: 'INVALID_STATE', message: 'Upload rejected' }
          : { type: 'attach_file_result', received: 1, path: `/host/${request.name}` };
      },
    );
    const prepareImage = (file: File) =>
      Promise.resolve({ id: 'img1', name: file.name, mimeType: 'image/png', data: 'AAEC' });
    renderChat(client, { prepareImage });
    const box = await screen.findByRole('combobox');
    const externalFile = (name: string, type: string) => ({
      name,
      size: 1,
      type,
      arrayBuffer: () => Promise.resolve(new Uint8Array([65]).buffer),
    });
    fireEvent.drop(screen.getByTestId('agent-chat-user'), {
      dataTransfer: {
        types: ['Files'],
        items: [],
        files: [
          externalFile('broken.txt', 'text/plain'),
          externalFile('picture.png', 'image/png'),
          externalFile('notes.txt', 'text/plain'),
        ],
      },
    });
    expect(await screen.findByRole('button', { name: 'Remove picture.png' })).toBeInTheDocument();
    await waitFor(() => {
      expect(box).toHaveValue(" '/host/notes.txt' ");
    });
    expect(screen.getByText('broken.txt: Upload rejected')).toBeInTheDocument();
    expect(
      sent.flatMap((request) => (request.type === 'attach_file' ? [request.name] : [])),
    ).toEqual(['broken.txt', 'picture.png', 'notes.txt']);
  });

  it('given the attachments capability should upload a pasted image and send it with its path', async () => {
    let finishUpload!: (response: Response) => void;
    const upload = new Promise<Response>((resolve) => {
      finishUpload = resolve;
    });
    const { client, sent } = daemon(
      () => idle({ capabilities: { ...snapshot.capabilities, attachments: true } }),
      (request) => (request.type === 'attach_file' ? upload : undefined),
    );
    const prepareImage = vi.fn((file: File) =>
      Promise.resolve({ id: 'img1', name: file.name, mimeType: 'image/jpeg', data: 'AAEC' }),
    );
    renderChat(client, { prepareImage });
    const box = await screen.findByRole('combobox', { name: 'Message Claude' });
    expect(
      await screen.findByRole('button', { name: 'Attach files or images' }),
    ).toBeInTheDocument();

    const image = new File([new Uint8Array([1, 2, 3])], 'shot.png', { type: 'image/png' });
    await act(async () => {
      fireEvent.paste(box, { clipboardData: { files: [image], getData: () => '' } });
      await Promise.resolve();
    });
    expect(await screen.findByText('shot.png')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Remove shot.png' })).toBeInTheDocument();

    await typeInto(box, 'What is this?');
    const sendButton = screen.getByRole('button', { name: 'Send message' });
    expect(sendButton).toBeDisabled();
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(box).toHaveValue('What is this?');
    expect(sent.some((request) => request.type === 'conversation_submit')).toBe(false);

    finishUpload({
      type: 'attach_file_result',
      received: 3,
      path: '/home/u/.pu/attachments/shot.jpg',
    });
    await waitFor(() => {
      expect(sendButton).toBeEnabled();
    });
    await act(async () => {
      fireEvent.keyDown(box, { key: 'Enter' });
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(sent).toContainEqual({
        type: 'conversation_submit',
        ui: true,
        request_id: expect.any(String) as unknown,
        agent_id: 'ag-1',
        text: 'What is this?',
        expected_session_id: 's1',
        attachments: [{ path: '/home/u/.pu/attachments/shot.jpg', mime: 'image/jpeg' }],
      });
    });
    expect(sent.some((request) => request.type === 'attach_file')).toBe(true);
  });
});

it('given the pane roster should resolve assistant prose and structured labels without changing command output', async () => {
  const text = 'Checking ag-f8luidyr and ag-outside1.';
  const { client } = daemon(() => ({
    ...snapshot,
    requests: [],
    items: [
      {
        id: 'message',
        turn_id: 't1',
        type: 'assistant_message',
        status: 'completed',
        text,
      },
      {
        id: 'worker',
        turn_id: 't1',
        type: 'subagent',
        status: 'completed',
        title: 'Checking status',
        agent: 'ag-f8luidyr',
      },
      {
        id: 'command',
        turn_id: 't1',
        type: 'command',
        status: 'completed',
        command: 'pu read ag-f8luidyr',
        output: 'ag-f8luidyr',
        exit_code: 0,
      },
    ],
  }));
  renderChat(client, { agentNames: new Map([['ag-f8luidyr', 'River Price']]) });
  expect(await screen.findByText('Checking River Price and ag-outside1.')).toBeInTheDocument();
  expect(
    screen.getByRole('button', { name: 'River Price, checking status, finished' }),
  ).toBeInTheDocument();
  const command = screen.getByRole('button', { name: /pu read ag-f8luidyr/ });
  fireEvent.click(command);
  expect(screen.getByText('ag-f8luidyr')).toBeInTheDocument();
});
