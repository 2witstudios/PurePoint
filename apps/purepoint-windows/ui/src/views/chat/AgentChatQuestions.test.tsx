// MCP server questions in the agent chat (CP03 G; VIS-G, CL-J): the form card with Send / Decline /
// Cancel, the URL-mode sign-in card, and the quiet line an answered question leaves.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Item, RuntimeRequest, Snapshot } from '../../protocol';
import { announced, chat, daemon, renderChat } from './agentChatTestHarness.tsx';

const form: RuntimeRequest = {
  id: 'q1',
  kind: 'question',
  title: 'Linear needs details',
  detail: 'Which team should the issue use?',
  status: 'pending',
  server: 'linear',
  questions: [
    { id: 'title', question: 'Title', options: [], multi_select: false, allow_custom: true },
    {
      id: 'team',
      question: 'Team',
      options: [{ label: 'Desktop' }, { label: 'Engine' }],
      multi_select: false,
      allow_custom: false,
    },
  ],
};

const signIn: RuntimeRequest = {
  id: 'q2',
  kind: 'tool',
  title: 'github asks you to open a link',
  detail: 'Authorize the GitHub MCP server.',
  status: 'pending',
  server: 'github',
  url: 'https://github.com/login/oauth/authorize?client=1',
  options: [
    { id: 'accept', label: 'Done', kind: 'allow_once' },
    { id: 'decline', label: 'Decline', kind: 'deny' },
    { id: 'cancel', label: 'Cancel', kind: 'cancel' },
  ],
};

/**
 * A chat waiting on `request` until it is answered; the daemon then records the question item
 * (`question:<id>`) as cli-contract's driver does, and the client renders its line from that.
 */
function waiting(request: RuntimeRequest) {
  let pending = true;
  let outcome: Item | null = null;
  const current = (): Snapshot => {
    const base = chat({ running: true });
    return {
      ...base,
      revision: pending ? 5 : 6,
      items: outcome === null ? base.items : [...base.items, outcome],
      requests: pending ? [request] : [],
    };
  };
  const fake = daemon(current, (sent) => {
    if (sent.type !== 'conversation_respond') return undefined;
    pending = false;
    const { option_id: option, answers } = sent.decision;
    const summary = Object.values(answers ?? {})
      .flat()
      .join(', ');
    outcome = {
      id: `question:${request.id}`,
      turn_id: 't2',
      status: 'completed',
      type: 'question',
      title: request.title,
      ...(request.server === undefined ? {} : { server: request.server }),
      ...(request.url === undefined ? {} : { page: true }),
      outcome: option === 'decline' ? 'declined' : option === 'cancel' ? 'cancelled' : 'answered',
      ...(summary === '' ? {} : { summary }),
    };
    return undefined;
  });
  return fake;
}

const line = () => screen.findByTestId('agent-chat-answered', {}, { timeout: 10_000 });

describe('MCP form questions', () => {
  it('should page through the server form and send typed and chosen answers, leaving a quiet line', async () => {
    const fake = waiting(form);
    renderChat(fake.client);
    const card = await screen.findByRole('group', { name: 'Linear needs details' });
    expect(within(card).getByText('linear')).toBeInTheDocument();
    expect(within(card).getByText('Which team should the issue use?')).toBeInTheDocument();
    expect(within(card).getByText('1 of 2')).toBeInTheDocument();
    expect(within(card).getByRole('button', { name: 'Next' })).toBeDisabled();
    expect(within(card).queryByRole('radio', { name: 'Engine' })).not.toBeInTheDocument();
    fireEvent.change(within(card).getByRole('textbox', { name: 'Title' }), {
      target: { value: 'Daemon restarts twice' },
    });
    fireEvent.click(within(card).getByRole('button', { name: 'Next' }));
    const send = within(card).getByRole('button', { name: 'Send' });
    expect(send).toBeDisabled();
    fireEvent.click(within(card).getByRole('radio', { name: 'Engine' }));
    fireEvent.click(send);
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({
        type: 'conversation_respond',
        agent_id: 'ag-1',
        request_id: 'q1',
        decision: { answers: { title: ['Daemon restarts twice'], team: ['Engine'] } },
      });
    });
    expect(await line()).toHaveTextContent('Sent to linear · Daemon restarts twice, Engine');
    // Announced from an effect once the item arrives: a render after the line.
    await waitFor(() => {
      expect(announced()).toBe('Sent to linear · Daemon restarts twice, Engine');
    });
  });

  it('should decline or cancel without answers', async () => {
    const fake = waiting(form);
    renderChat(fake.client);
    const card = await screen.findByRole('group', { name: 'Linear needs details' });
    fireEvent.click(within(card).getByRole('button', { name: 'Decline' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({ decision: { option_id: 'decline' } }),
      );
    });
    expect(await line()).toHaveTextContent('Declined linear’s request');
  });

  it('should cancel with the cancel option', async () => {
    const fake = waiting(form);
    renderChat(fake.client);
    const card = await screen.findByRole('group', { name: 'Linear needs details' });
    fireEvent.click(within(card).getByRole('button', { name: 'Cancel' }));
    expect(await line()).toHaveTextContent('Cancelled linear’s request');
  });

  it('given an answer that does not reach the agent should leave no line', async () => {
    const fake = daemon(
      () => ({ ...chat({ running: true }), requests: [form] }),
      (sent) =>
        sent.type === 'conversation_respond'
          ? { type: 'error', code: 'invalid', message: 'nope' }
          : undefined,
    );
    renderChat(fake.client);
    const card = await screen.findByRole('group', { name: 'Linear needs details' });
    fireEvent.click(within(card).getByRole('button', { name: 'Decline' }));
    await waitFor(() => {
      expect(within(card).getByRole('button', { name: 'Decline' })).toBeEnabled();
    });
    expect(screen.queryByTestId('agent-chat-answered')).not.toBeInTheDocument();
  });
});

describe('MCP sign-in links', () => {
  it('should open the page, wait for sign-in, then finish with Done', async () => {
    const fake = waiting(signIn);
    const openUrl = vi.fn();
    renderChat(fake.client, { openUrl });
    const card = await screen.findByRole('group', { name: 'github asks you to open a link' });
    expect(within(card).getByText('github.com')).toBeInTheDocument();
    expect(within(card).queryByRole('button', { name: 'Done' })).not.toBeInTheDocument();
    fireEvent.click(within(card).getByRole('button', { name: 'Open sign-in page' }));
    expect(openUrl).toHaveBeenCalledWith('https://github.com/login/oauth/authorize?client=1');
    expect(within(card).getByRole('status')).toHaveTextContent(
      'Waiting for sign-in in your browser…',
    );
    fireEvent.click(within(card).getByRole('button', { name: 'Open again' }));
    expect(openUrl).toHaveBeenCalledTimes(2);
    fireEvent.click(within(card).getByRole('button', { name: 'Done' }));
    expect(await line()).toHaveTextContent('Signed in to github');
    expect(fake.actions()).toContainEqual(
      expect.objectContaining({ request_id: 'q2', decision: { option_id: 'accept' } }),
    );
  });

  it('should cancel the sign-in with a quiet line', async () => {
    const fake = waiting(signIn);
    renderChat(fake.client, { openUrl: vi.fn() });
    const card = await screen.findByRole('group', { name: 'github asks you to open a link' });
    fireEvent.click(within(card).getByRole('button', { name: 'Cancel' }));
    expect(await line()).toHaveTextContent('Sign-in cancelled · github');
  });
});

describe('other questions', () => {
  it('given an agent question should fold the answer into "Answered · …"', async () => {
    const fake = waiting({
      id: 'q3',
      kind: 'question',
      title: 'Which test command?',
      status: 'pending',
      questions: [
        {
          id: 'cmd',
          question: 'Which test command?',
          options: [{ label: 'cargo test -p pu-engine' }],
          multi_select: false,
          allow_custom: true,
        },
      ],
    });
    renderChat(fake.client);
    fireEvent.click(await screen.findByRole('radio', { name: 'cargo test -p pu-engine' }));
    fireEvent.click(screen.getByRole('button', { name: 'Answer' }));
    expect(await line()).toHaveTextContent('Answered · cargo test -p pu-engine');
  });
});

describe('question outcomes in the transcript', () => {
  it('given a reload should keep each question’s quiet line where it happened, unannounced', async () => {
    const base = chat();
    const fake = daemon(() => ({
      ...base,
      items: [
        ...base.items,
        {
          id: 'question:q1',
          turn_id: 't1',
          status: 'completed',
          type: 'question',
          title: 'Linear needs details',
          server: 'linear',
          outcome: 'declined',
        },
        {
          id: 'question:q9',
          turn_id: 't1',
          status: 'completed',
          type: 'question',
          title: 'Which test command?',
          outcome: 'cancelled',
        },
      ],
    }));
    renderChat(fake.client);
    const lines = await screen.findAllByTestId('agent-chat-answered');
    expect(lines.map((node) => node.textContent)).toEqual([
      'Declined linear’s request',
      'Cancelled the question',
    ]);
    expect(announced()).toBe('');
  });
});

describe('secret questions', () => {
  const secret: RuntimeRequest = {
    id: 'q5',
    kind: 'question',
    title: 'Linear API key',
    status: 'pending',
    questions: [
      {
        id: 'key',
        question: 'Paste your Linear API key',
        options: [],
        multi_select: false,
        allow_custom: true,
        secret: true,
      },
    ],
  };

  it('given a secret Codex question should mask the answer and send what was typed', async () => {
    const fake = waiting(secret);
    renderChat(fake.client, undefined, 'codex');
    const input = await screen.findByLabelText('Paste your Linear API key', { selector: 'input' });
    expect(input).toHaveAttribute('type', 'password');
    expect(input).toHaveAttribute('autocomplete', 'off');
    fireEvent.change(input, { target: { value: 'lin_api_123' } });
    fireEvent.click(screen.getByRole('button', { name: 'Answer' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual(
        expect.objectContaining({
          request_id: 'q5',
          decision: { answers: { key: ['lin_api_123'] } },
        }),
      );
    });
  });

  it('given a question that is not secret should keep the answer visible', async () => {
    const fake = waiting({
      ...secret,
      questions: secret.questions?.map((question) => ({ ...question, secret: false })) ?? [],
    });
    renderChat(fake.client, undefined, 'codex');
    const input = await screen.findByRole('textbox');
    expect(input).toHaveAttribute('type', 'text');
  });
});
