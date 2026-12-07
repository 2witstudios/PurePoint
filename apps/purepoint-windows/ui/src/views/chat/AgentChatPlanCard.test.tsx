// The Codex plan card (CP04; CX-C): Implement plan / Keep planning, collapsing to a "Plan" line
// once something is sent after it.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Item, SessionInfo } from '../../protocol';
import { announced, chat, daemon, renderChat } from './agentChatTestHarness.tsx';

const session = (mode: string): SessionInfo => ({
  modes: [
    { id: 'default', label: 'Ask first' },
    { id: 'plan', label: 'Plan' },
  ],
  current_mode: mode,
});

const user: Item = {
  id: 'u1',
  turn_id: 't1',
  status: 'completed',
  type: 'user_message',
  text: 'plan it',
};
const plan: Item = {
  id: 'p1',
  turn_id: 't1',
  status: 'completed',
  type: 'plan_proposal',
  text: '1. Read the launcher\n2. Defer to the app',
};

describe('the Codex plan card', () => {
  it('should implement the plan and announce the mode Codex returns to', async () => {
    let mode = 'plan';
    const fake = daemon(
      () => ({
        ...chat({
          driver: 'codex',
          session: session(mode),
          capabilities: { implement_plan: true, set_mode: true },
          items: [user, plan],
        }),
        revision: mode === 'plan' ? 5 : 6,
      }),
      (request) => {
        if (request.type === 'conversation_action') mode = 'default';
        return undefined;
      },
    );
    renderChat(fake.client, undefined, 'codex');
    const card = await screen.findByRole('group', { name: 'Plan' });
    expect(within(card).getByText('Defer to the app')).toBeInTheDocument();
    fireEvent.click(within(card).getByRole('button', { name: 'Implement plan' }));
    await waitFor(() => {
      expect(fake.actions()).toContainEqual({
        type: 'conversation_action',
        agent_id: 'ag-1',
        action: { type: 'implement_plan', item_id: 'p1' },
      });
    });
    await waitFor(
      () => {
        expect(announced()).toBe('Mode: Ask first');
      },
      { timeout: 4000 },
    );
  });

  it('should keep planning by focusing the message box and sending nothing', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        session: session('plan'),
        capabilities: { implement_plan: true },
        items: [user, plan],
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    fireEvent.click(await screen.findByRole('button', { name: 'Keep planning' }));
    expect(screen.getByRole('combobox')).toHaveFocus();
    expect(fake.actions()).toEqual([]);
  });

  it('given a message after the plan should collapse it to a Plan line that opens in place', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        capabilities: { implement_plan: true },
        items: [
          user,
          plan,
          {
            id: 'u2',
            turn_id: 't2',
            status: 'completed',
            type: 'user_message',
            text: 'Implement the plan.',
          },
        ],
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    const line = await screen.findByRole('button', { name: 'Plan' });
    expect(screen.queryByRole('button', { name: 'Implement plan' })).not.toBeInTheDocument();
    expect(screen.queryByText('Defer to the app')).not.toBeInTheDocument();
    fireEvent.click(line);
    expect(screen.getByText('Defer to the app')).toBeInTheDocument();
  });

  it('given a running turn should show the plan without its buttons', async () => {
    const fake = daemon(() =>
      chat({
        driver: 'codex',
        running: true,
        capabilities: { implement_plan: true },
        items: [user, { ...plan, turn_id: 't2' }],
      }),
    );
    renderChat(fake.client, undefined, 'codex');
    const card = await screen.findByRole('group', { name: 'Plan' });
    expect(card).toHaveTextContent('Defer to the app');
    expect(within(card).queryByRole('button')).not.toBeInTheDocument();
  });

  it('given no implement_plan should show the plan without its buttons', async () => {
    const fake = daemon(() => chat({ driver: 'codex', items: [user, plan] }));
    renderChat(fake.client, undefined, 'codex');
    const card = await screen.findByRole('group', { name: 'Plan' });
    expect(card).toHaveTextContent('Defer to the app');
    expect(within(card).queryByRole('button')).not.toBeInTheDocument();
  });
});
