// Codex review in the agent chat (CP04; CX-D, decisions 15–17): the Review… picker, the Reviewing
// pill and line, the finish announcement and the findings.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Item, Request, Response, Snapshot } from '../../protocol';
import { announced, chat, daemon, renderChat } from './agentChatTestHarness.tsx';

const host = { root: '/w', baseBranch: 'pu/driver-gaps' };

const encode = (text: string) => btoa(text);

function git(request: Request): Response | undefined {
  if (request.type !== 'git_exec') return undefined;
  const args = request.args ?? [];
  const out = (text: string): Response => ({
    type: 'git_exec_result',
    exit_code: 0,
    stdout_base64: encode(text),
    stderr_base64: '',
    truncated: false,
  });
  if (args[0] === 'diff') return out('12\t3\ta.rs\n30\t6\tb.rs\n0\t0\tc.rs\n');
  if (args[0] === 'for-each-ref') return out('main\npu/driver-gaps\norigin/HEAD\n');
  if (args[0] === 'log') {
    return out(
      [
        `abc1234def\u001ffix(cli): defer to the attached app\u001f${String(Date.now() / 1000 - 600)}`,
        `9f8e7d6aaa\u001fdocs: restart notes\u001f${String(Date.now() / 1000 - 7400)}`,
      ].join('\n'),
    );
  }
  return undefined;
}

function codex(extra: { running?: boolean; items?: Item[] } = {}): Snapshot {
  return chat({ driver: 'codex', capabilities: { review_targets: true }, ...extra });
}

async function openReview() {
  fireEvent.click(await screen.findByRole('button', { name: 'More options' }));
  fireEvent.click(screen.getByRole('menuitem', { name: /Review…/ }));
  return screen.getByRole('dialog', { name: 'Review' });
}

/** A protocol-20 daemon: review sources come from `conversation_review_sources`. */
function daemonSources(request: Request): Response | undefined {
  if (request.type !== 'conversation_review_sources') return undefined;
  return {
    type: 'conversation_review_sources',
    agent_id: 'ag-1',
    sources: {
      uncommitted: { files: 3, added: 42, removed: 9 },
      base_branch: 'pu/driver-gaps',
      branches: ['main', 'pu/driver-gaps', 'origin/main'],
      commits: [
        {
          sha: 'abc1234def5678',
          title: 'fix(cli): defer to the attached app',
          author: 'Ada',
          at_ms: Date.now() - 600_000,
        },
      ],
    },
  };
}

describe('review sources from the daemon', () => {
  it('given a remote chat should offer the daemon’s recorded base, changes and commits without git', async () => {
    const fake = daemon(() => codex(), daemonSources);
    // No root or recorded base on this side: a chat on another machine.
    renderChat(fake.client, undefined, 'codex');
    const dialog = await openReview();
    const select = await within(dialog).findByRole('combobox', { name: 'Base branch' });
    await waitFor(() => {
      expect((select as HTMLSelectElement).value).toBe('pu/driver-gaps');
    });
    expect(within(dialog).getByRole('radio', { name: 'Against base branch' })).toBeChecked();
    expect(
      within(select)
        .getAllByRole('option')
        .map((o) => o.textContent),
    ).toEqual(['pu/driver-gaps (recorded base)', 'main', 'origin/main']);
    expect(within(dialog).getByText('3 files +42 −9')).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole('radio', { name: 'A commit' }));
    fireEvent.click(
      await within(dialog).findByRole('option', { name: /fix\(cli\): defer to the attached app/ }),
    );
    fireEvent.click(within(dialog).getByRole('button', { name: 'Start review' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({
          action: {
            type: 'review',
            target: {
              type: 'commit',
              sha: 'abc1234def5678',
              title: 'fix(cli): defer to the attached app',
            },
          },
        }),
      );
    });
    expect(fake.sent).toContainEqual({ type: 'conversation_review_sources', agent_id: 'ag-1' });
    expect(fake.sent.some((request) => request.type === 'git_exec')).toBe(false);
  });

  it('given an older daemon should read the same sources with git', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const dialog = await openReview();
    expect(await within(dialog).findByText('3 files +42 −9')).toBeInTheDocument();
    expect(fake.sent).toContainEqual(
      expect.objectContaining({ type: 'git_exec', args: ['diff', 'HEAD', '--numstat'] }),
    );
  });
});

describe('the Review… picker', () => {
  it('should preselect the recorded base, start the review and return focus to ⋯', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const dialog = await openReview();
    const base = within(dialog).getByRole('radio', { name: 'Against base branch' });
    expect(base).toBeChecked();
    expect(base).toHaveFocus();
    const select = await within(dialog).findByRole('combobox', { name: 'Base branch' });
    await waitFor(() => {
      expect(
        within(select).getByRole('option', { name: 'pu/driver-gaps (recorded base)' }),
      ).toBeInTheDocument();
    });
    expect((select as HTMLSelectElement).value).toBe('pu/driver-gaps');
    expect(
      within(select)
        .getAllByRole('option')
        .map((o) => o.textContent),
    ).toEqual(['pu/driver-gaps (recorded base)', 'main']);
    expect(fake.sent).toContainEqual({
      type: 'git_exec',
      cwd: '/w',
      program: 'git',
      args: ['log', '--format=%H%x1f%s%x1f%ct', '-n', '50', 'pu/driver-gaps..HEAD'],
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Start review' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({
        type: 'conversation_action',
        agent_id: 'ag-1',
        action: { type: 'review', target: { type: 'base_branch', branch: 'pu/driver-gaps' } },
      });
    });
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Review' })).not.toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'More options' })).toHaveFocus();
    expect(announced()).toBe("Reviewing changes against 'pu/driver-gaps'");
  });

  it('should total the uncommitted changes and review them', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const dialog = await openReview();
    const uncommitted = within(dialog).getByRole('radio', { name: /Uncommitted changes/ });
    expect(await within(dialog).findByText('3 files +42 −9')).toBeInTheDocument();
    fireEvent.click(uncommitted);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Start review' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({ action: { type: 'review', target: { type: 'uncommitted' } } }),
      );
    });
  });

  it('should search this branch’s commits with the keyboard and review the chosen one', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const dialog = await openReview();
    fireEvent.click(within(dialog).getByRole('radio', { name: 'A commit' }));
    const search = within(dialog).getByRole('combobox', { name: 'Search commits' });
    const list = within(dialog).getByRole('listbox', { name: 'Recent commits' });
    await waitFor(() => {
      expect(within(list).getAllByRole('option')).toHaveLength(2);
    });
    expect(within(list).getByText(/^\d+ min ago$/)).toBeInTheDocument();
    expect(within(list).getByText('2 h ago')).toBeInTheDocument();
    const start = within(dialog).getByRole('button', { name: 'Start review' });
    expect(start).toBeDisabled();
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    fireEvent.keyDown(search, { key: 'ArrowUp' });
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(within(list).getByRole('option', { name: /restart notes/ })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    fireEvent.change(search, { target: { value: 'nothing like it' } });
    expect(within(dialog).getByText('No matching commits')).toBeInTheDocument();
    fireEvent.change(search, { target: { value: 'defer' } });
    fireEvent.click(within(list).getByRole('option', { name: /defer to the attached app/ }));
    fireEvent.click(start);
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({
          action: {
            type: 'review',
            target: {
              type: 'commit',
              sha: 'abc1234def',
              title: 'fix(cli): defer to the attached app',
            },
          },
        }),
      );
    });
  });

  it('should need instructions for a custom review', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const dialog = await openReview();
    fireEvent.click(within(dialog).getByRole('radio', { name: 'Custom instructions' }));
    const start = within(dialog).getByRole('button', { name: 'Start review' });
    expect(start).toBeDisabled();
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Review instructions' }), {
      target: { value: ' Focus on error handling ' },
    });
    fireEvent.click(start);
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({
          action: {
            type: 'review',
            target: { type: 'custom', instructions: 'Focus on error handling' },
          },
        }),
      );
    });
  });

  it('should close on Esc and keep Tab inside the dialog', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const dialog = await openReview();
    const start = within(dialog).getByRole('button', { name: 'Start review' });
    start.focus();
    fireEvent.keyDown(start, { key: 'Tab' });
    expect(within(dialog).getByRole('radio', { name: /Uncommitted changes/ })).toHaveFocus();
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(start).toHaveFocus();
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Review' })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'More options' })).toHaveFocus();
  });

  it('given a running turn should show Review… as "After this turn"', async () => {
    const fake = daemon(() => codex({ running: true }), git);
    renderChat(fake.client, host, 'codex');
    fireEvent.click(await screen.findByRole('button', { name: 'More options' }));
    const item = screen.getByRole('menuitem', { name: /Review…/ });
    expect(item).toHaveAttribute('aria-disabled', 'true');
    expect(item).toHaveTextContent('After this turn');
    fireEvent.click(item);
    expect(screen.queryByRole('dialog', { name: 'Review' })).not.toBeInTheDocument();
  });

  it('given /review typed and sent should open the picker instead of sending', async () => {
    const fake = daemon(() => codex(), git);
    renderChat(fake.client, host, 'codex');
    const box = await screen.findByRole('combobox');
    fireEvent.change(box, { target: { value: '/review' } });
    fireEvent.keyDown(box, { key: 'Escape' });
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(await screen.findByRole('dialog', { name: 'Review' })).toBeInTheDocument();
    expect(fake.actions().some((r) => r.type === 'conversation_submit')).toBe(false);
  });

  it('given a turn that starts while the picker is open should wait with "After this turn"', async () => {
    let running = false;
    const fake = daemon(() => ({ ...codex({ running }), revision: running ? 6 : 5 }), git);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      renderChat(fake.client, host, 'codex');
      const dialog = await openReview();
      running = true;
      await vi.advanceTimersByTimeAsync(3000);
      await waitFor(() => {
        expect(within(dialog).getByText('After this turn')).toBeInTheDocument();
      });
      expect(within(dialog).getByRole('button', { name: 'Start review' })).toBeDisabled();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('the review result', () => {
  const findings = [
    'Two paths still race.',
    '',
    'Full review comments:',
    '',
    '- [P1] Restart races the attach — /w/crates/pu-cli/src/daemon_launch.rs:47-49',
    '  The CLI can relaunch before the marker exists.',
    '- [P3] Typo in the log line — /w/crates/pu-engine/src/attach.rs:12',
    '  "attachd".',
  ].join('\n');

  const reviewMessage: Item = {
    id: 'u9',
    turn_id: 't9',
    status: 'completed',
    type: 'user_message',
    text: "Review the code changes against the base branch 'pu/driver-gaps'",
    review: { type: 'base_branch', branch: 'pu/driver-gaps' },
  };

  it('given a reload during a review should read Reviewing from the transcript', async () => {
    const base = codex();
    const fake = daemon(() => ({
      ...base,
      turn: { id: 't9', status: 'running', acknowledged: true, started_at_ms: Date.now() },
      items: [...base.items, reviewMessage],
    }));
    renderChat(fake.client, host, 'codex');
    expect(await screen.findByRole('status', { name: 'Status: Reviewing' })).toBeInTheDocument();
    expect(screen.getByTestId('agent-chat-reviewing')).toHaveTextContent(
      "Reviewing changes against 'pu/driver-gaps'",
    );
  });

  it('given an ordinary running turn should not read Reviewing', async () => {
    const base = codex();
    const fake = daemon(() => ({
      ...base,
      turn: { id: 't9', status: 'running', acknowledged: true, started_at_ms: Date.now() },
      items: [
        ...base.items,
        { id: 'u9', turn_id: 't9', status: 'completed', type: 'user_message', text: 'fix it' },
      ],
    }));
    renderChat(fake.client, host, 'codex');
    await screen.findByRole('combobox', { name: 'Message Codex' });
    expect(screen.queryByRole('status', { name: 'Status: Reviewing' })).not.toBeInTheDocument();
    expect(screen.queryByTestId('agent-chat-reviewing')).not.toBeInTheDocument();
  });

  it('should read Reviewing while it runs, then announce and list the findings', async () => {
    let phase: 'idle' | 'running' | 'done' = 'idle';
    const reviewTurn = (status: 'running' | 'completed'): NonNullable<Snapshot['turn']> => ({
      id: 't9',
      status,
      acknowledged: true,
      started_at_ms: Date.now() - 1000,
      ...(status === 'completed' ? { ended_at_ms: Date.now() } : {}),
    });
    const fake = daemon(
      () => {
        const base = codex();
        if (phase === 'idle') return base;
        return {
          ...base,
          revision: phase === 'running' ? 6 : 7,
          turn: reviewTurn(phase === 'running' ? 'running' : 'completed'),
          items:
            phase === 'running'
              ? [...base.items, reviewMessage]
              : [
                  ...base.items,
                  reviewMessage,
                  {
                    id: 'r1',
                    turn_id: 't9',
                    status: 'completed',
                    type: 'assistant_message',
                    text: findings,
                  },
                ],
        };
      },
      (request) => {
        if (request.type === 'conversation_action') phase = 'running';
        return git(request);
      },
    );
    const openFile = vi.fn();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      renderChat(fake.client, { ...host, openFile }, 'codex');
      const dialog = await openReview();
      fireEvent.click(within(dialog).getByRole('button', { name: 'Start review' }));
      await waitFor(() => {
        expect(screen.getByRole('status', { name: 'Status: Reviewing' })).toBeInTheDocument();
      });
      expect(screen.getByTestId('agent-chat-reviewing')).toHaveTextContent(
        "Reviewing changes against 'pu/driver-gaps'",
      );
      phase = 'done';
      await vi.advanceTimersByTimeAsync(3000);
      await waitFor(() => {
        expect(announced()).toBe('Review finished, 2 findings');
      });
    } finally {
      vi.useRealTimers();
    }
    const result = screen.getByTestId('agent-chat-review-result');
    expect(within(result).getByRole('heading', { name: 'Review, 2 findings' })).toHaveTextContent(
      'Review · 2 findings',
    );
    expect(within(result).getByText('Two paths still race.')).toBeInTheDocument();
    const finding = within(result).getByRole('button', {
      name: 'P1, Restart races the attach, crates/pu-cli/src/daemon_launch.rs line 47',
    });
    expect(within(finding).getByText('P1')).toHaveAttribute('data-priority', '1');
    expect(
      within(finding).getByText('crates/pu-cli/src/daemon_launch.rs:47-49'),
    ).toBeInTheDocument();
    fireEvent.click(finding);
    expect(
      within(result).getByText('The CLI can relaunch before the marker exists.'),
    ).toBeInTheDocument();
    fireEvent.click(
      within(result).getByRole('button', { name: 'Open crates/pu-cli/src/daemon_launch.rs:47-49' }),
    );
    expect(openFile).toHaveBeenCalledWith('/w/crates/pu-cli/src/daemon_launch.rs');
    fireEvent.click(within(result).getByRole('button', { name: 'Parsed from Codex’s result' }));
    expect(within(result).getByText(/Full review comments:/)).toBeInTheDocument();
    expect(screen.queryByTestId('agent-chat-reviewing')).not.toBeInTheDocument();
  });

  it('given another agent should leave finding-like text as ordinary text', async () => {
    const fake = daemon(() =>
      chat({
        items: [
          {
            id: 'a',
            turn_id: 't1',
            status: 'completed',
            type: 'assistant_message',
            text: findings,
          },
        ],
      }),
    );
    renderChat(fake.client, host, 'claude');
    expect(await screen.findByText('Two paths still race.')).toBeInTheDocument();
    expect(screen.queryByTestId('agent-chat-review-result')).not.toBeInTheDocument();
  });
});
