// CLI parity round 2 in the agent chat transcript (CP03): hooks, denials, diagnostics, the turn's
// changes, reasoning summaries, web results, generated images and live subagent progress.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Item } from '../../protocol';
import { chat, daemon, renderChat } from './agentChatTestHarness.tsx';

const user: Item = {
  id: 'u1',
  turn_id: 't1',
  status: 'completed',
  type: 'user_message',
  text: 'go',
};

function show(items: Item[], answer?: Parameters<typeof daemon>[1]) {
  const fake = daemon(() => chat({ items: [user, ...items] }), answer);
  renderChat(fake.client, undefined, 'codex');
  return fake;
}

const read = (id: string): Item => ({
  id,
  turn_id: 't1',
  status: 'completed',
  type: 'tool',
  name: 'Read',
  category: 'read',
  title: `${id}.rs`,
  input: '',
  output: 'x',
});

describe('hook rows', () => {
  it('given a passing hook between reads should fold it into the group, opening to its output', async () => {
    show([
      read('a'),
      {
        id: 'h',
        turn_id: 't1',
        status: 'completed',
        type: 'hook',
        event: 'PreToolUse',
        name: 'Bash',
        output: 'lint-guard: cargo fmt --check passed',
        exit_code: 0,
      },
      read('b'),
    ]);
    const group = await screen.findByRole('button', { name: 'Read 2 files' });
    expect(screen.queryByRole('button', { name: /Hook PreToolUse/ })).not.toBeInTheDocument();
    fireEvent.click(group);
    const hook = screen.getByRole('button', { name: 'Hook PreToolUse:Bash · exit 0' });
    expect(hook).toHaveAttribute('aria-expanded', 'false');
    fireEvent.keyDown(hook, { key: 'Enter' });
    fireEvent.click(hook);
    expect(screen.getByText('lint-guard: cargo fmt --check passed')).toBeInTheDocument();
  });

  it('given a blocking hook should show it on its own amber line, open to stderr', async () => {
    show([
      {
        id: 'h',
        turn_id: 't1',
        status: 'completed',
        type: 'hook',
        event: 'PostToolUse',
        name: 'Edit',
        output: 'daemon_launch.rs is not formatted',
        exit_code: 2,
      },
    ]);
    const hook = await screen.findByRole('button', { name: 'Hook PostToolUse:Edit · exit 2' });
    expect(hook).toHaveAttribute('aria-expanded', 'true');
    expect(within(hook).getByText('exit 2 · blocked')).toHaveAttribute('data-tone', 'warning');
    expect(screen.getByText('daemon_launch.rs is not formatted')).toBeInTheDocument();
  });
});

describe('permission denied rows', () => {
  it('should name the tool and target and open to the rule', async () => {
    show([
      {
        id: 'd',
        turn_id: 't1',
        status: 'completed',
        type: 'permission_denied',
        tool: 'Bash',
        input_summary: 'touch target/.daemon.lock',
        reason: 'Blocked by a rule in your settings: Bash(touch:*)',
      },
    ]);
    const line = await screen.findByRole('button', {
      name: 'Denied Bash · touch target/.daemon.lock',
    });
    fireEvent.click(line);
    expect(
      screen.getByText('Blocked by a rule in your settings: Bash(touch:*)'),
    ).toBeInTheDocument();
  });
});

describe('diagnostics', () => {
  const edit = (
    diagnostics: NonNullable<
      Extract<Item, { type: 'file_change' }>['changes'][number]['diagnostics']
    >,
  ): Item => ({
    id: 'e',
    turn_id: 't1',
    status: 'completed',
    type: 'file_change',
    changes: [
      { path: 'crates/pu-cli/src/daemon_launch.rs', kind: 'modify', diff: '-a\n+b\n', diagnostics },
    ],
  });

  it('given errors should badge them and open the edit with every diagnostic listed', async () => {
    show([
      edit([
        { severity: 'error', message: 'cannot find value', line: 48, column: 34, source: 'rustc' },
        { severity: 'error', message: 'mismatched types', line: 47, column: 24 },
        { severity: 'warning', message: 'unused import', line: 3 },
      ]),
    ]);
    const badge = await screen.findByRole('button', { name: '2 errors after this edit. Show' });
    expect(badge).toHaveTextContent('2 errors');
    expect(badge).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(badge);
    expect(badge).toHaveAttribute('aria-expanded', 'true');
    const list = screen.getByRole('list', { name: '2 errors and 1 warning in daemon_launch.rs' });
    const rows = within(list).getAllByRole('listitem');
    expect(rows.map((row) => row.textContent)).toEqual([
      '47:24mismatched types',
      '48:34cannot find valuerustc',
      '3unused import',
    ]);
    fireEvent.click(badge);
    expect(screen.queryByRole('list', { name: /in daemon_launch.rs/ })).not.toBeInTheDocument();
  });

  it('given only warnings should show no badge, listing them when the edit opens', async () => {
    show([edit([{ severity: 'warning', message: 'unused import', line: 3 }])]);
    const line = await screen.findByRole('button', { name: /Edited crates\/pu-cli/ });
    expect(screen.queryByRole('button', { name: /after this edit/ })).not.toBeInTheDocument();
    fireEvent.click(line);
    expect(screen.getByRole('list', { name: '1 warning in daemon_launch.rs' })).toBeInTheDocument();
  });
});

describe('changes in this turn', () => {
  it('should total the files and lines and open to one diff per file', async () => {
    show([
      {
        id: 't',
        turn_id: 't1',
        status: 'completed',
        type: 'turn_diff',
        changes: [
          { path: 'a.rs', kind: 'modify', diff: '+one\n+two\n-three\n' },
          { path: 'b.rs', kind: 'add', diff: '+new\n' },
        ],
      },
    ]);
    const line = await screen.findByRole('button', {
      name: 'Changes in this turn · 2 files +3 −1',
    });
    fireEvent.click(line);
    const files = screen.getAllByTestId('agent-chat-file-change');
    expect(files).toHaveLength(2);
    expect(
      within(files[1] ?? document.body).getByRole('button', { name: /Created b.rs/ }),
    ).toBeInTheDocument();
  });
});

describe('reasoning summary and web results', () => {
  it('given a Codex reasoning summary should open to its paragraphs', async () => {
    show([
      {
        id: 'r',
        turn_id: 't1',
        status: 'completed',
        type: 'reasoning',
        summary: true,
        text: '**Tracing the restart**\n\nThe CLI compares mtimes.',
        started_at_ms: 1_000,
        ended_at_ms: 15_000,
      },
    ]);
    fireEvent.click(await screen.findByRole('button', { name: 'Thought 14s' }));
    expect(screen.getByText('Tracing the restart').tagName).toBe('STRONG');
    expect(screen.getByText('The CLI compares mtimes.')).toBeInTheDocument();
  });

  it('should list each result as a link named by its title with its domain', async () => {
    show([
      {
        id: 'w',
        turn_id: 't1',
        status: 'completed',
        type: 'web_search',
        query: 'macOS SIGKILL code signature',
        results: [
          { title: 'Updating Mac software', url: 'https://developer.apple.com/documentation/x' },
          { title: 'Signature checks', url: 'https://www.eclecticlight.co/post' },
        ],
      },
    ]);
    fireEvent.click(await screen.findByRole('button', { name: /macOS SIGKILL/ }));
    const list = screen.getByRole('list', { name: 'Results' });
    expect(within(list).getByRole('link', { name: 'Updating Mac software' })).toBeInTheDocument();
    expect(within(list).getByText('developer.apple.com')).toBeInTheDocument();
    expect(within(list).getByText('eclecticlight.co')).toBeInTheDocument();
  });
});

describe('generated images', () => {
  it('should load the image, enlarge it with the revised prompt and close on Esc', async () => {
    const fake = show(
      [
        {
          id: 'img',
          turn_id: 't1',
          status: 'completed',
          type: 'generated_image',
          path: '/codex/generated_images/t/c.png',
          revised_prompt: 'A clean flow diagram',
        },
      ],
      (request) =>
        request.type === 'conversation_attachment_read'
          ? { type: 'conversation_attachment_data', data_base64: btoa('png'), done: true }
          : undefined,
    );
    const button = await screen.findByRole('button', {
      name: 'Generated image: A clean flow diagram. Enlarge',
    });
    await waitFor(() => {
      expect(button).toBeEnabled();
    });
    expect(fake.sent).toContainEqual({
      type: 'conversation_attachment_read',
      agent_id: 'ag-1',
      item_id: 'img',
      attachment_index: 0,
      offset: 0,
    });
    fireEvent.click(button);
    const dialog = screen.getByRole('dialog', { name: 'Generated image' });
    const close = within(dialog).getByRole('button', { name: 'Close image' });
    expect(close).toHaveFocus();
    expect(within(dialog).getByText('Revised prompt: “A clean flow diagram”')).toBeInTheDocument();
    fireEvent.keyDown(close, { key: 'Tab' });
    expect(close).toHaveFocus();
    fireEvent.keyDown(close, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Generated image' })).not.toBeInTheDocument();
    expect(button).toHaveFocus();
  });

  it('given an image the daemon no longer has should say so', async () => {
    show(
      [{ id: 'img', turn_id: 't1', status: 'completed', type: 'generated_image', path: '/x.png' }],
      (request) =>
        request.type === 'conversation_attachment_read'
          ? { type: 'error', code: 'NOT_FOUND', message: 'gone' }
          : undefined,
    );
    expect(await screen.findByText('The image is no longer available.')).toBeInTheDocument();
  });
});

describe('subagent progress', () => {
  it('should show tokens, tool uses and the last tool under a running subagent', async () => {
    const fake = daemon(() =>
      chat({
        running: true,
        items: [
          { ...user, turn_id: 't2' },
          {
            id: 's',
            turn_id: 't2',
            status: 'running',
            type: 'subagent',
            title: 'map the restart path',
            agent: 'Explore',
            progress: { tokens: 18_400, tool_uses: 9, last_tool: 'Grep' },
          },
        ],
      }),
    );
    renderChat(fake.client);
    expect(
      await screen.findByRole('button', { name: 'Explore agent, map the restart path, running' }),
    ).toBeInTheDocument();
    expect(screen.getByText('18.4k tokens · 9 tool uses · Grep')).toBeInTheDocument();
  });
});
