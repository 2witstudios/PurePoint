import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Request, Response, ShownComputerRule } from '../../protocol';
import { SettingsComputerUseView } from './SettingsComputerUseView.tsx';

type ComputerUse = Extract<Response, { type: 'computer_trust' }>;

const never: ShownComputerRule = {
  kept: { id: 'cr-1', rule: { answer: 'never', about: { what: 'delete' } } },
  about: 'delete anywhere',
  whose: 'every agent',
};

const once: ShownComputerRule = {
  kept: { id: 'cr-2', rule: { answer: 'allow', about: { what: 'pay' }, times: 1 } },
  about: 'pay anywhere',
  whose: 'every agent',
};

function renderView(trust: ComputerUse['trust'], rules: ShownComputerRule[] = []) {
  let now: ComputerUse = { type: 'computer_trust', trust, rules };
  const sent: Request[] = [];
  const daemon = { refuses: false };
  const client = {
    send: (request: Request): Promise<Response> => {
      sent.push(request);
      if (daemon.refuses) {
        return Promise.resolve({ type: 'error', code: 'X', message: 'The disk is full.' });
      }
      if (request.type === 'computer_trust_set') now = { ...now, trust: request.trust };
      if (request.type === 'computer_rule_remove') {
        now = { ...now, rules: now.rules.filter(({ kept }) => kept.id !== request.id) };
      }
      return Promise.resolve(now);
    },
  };
  render(<SettingsComputerUseView client={client} />);
  return { sent, daemon };
}

const level = (name: string) => screen.findByRole('radio', { name });

describe('Settings › Computer use', () => {
  it('should show what every level means before one is chosen', async () => {
    renderView('off');
    expect(screen.getByRole('progressbar')).toBeInTheDocument();
    expect(await level('Off')).toBeChecked();
    const means = {
      Off: 'Agents can’t use the apps on this PC.',
      'Ask me first':
        'Agents ask you before they use an app or website for the first time, and before they send, delete, pay, publish or install anything.',
      Full: 'Agents use your apps for anything, without asking you, except where your rules say otherwise.',
    };
    for (const [name, sentence] of Object.entries(means)) {
      expect(await level(name)).toHaveAccessibleDescription(sentence);
    }
    expect(screen.getByText(/^No rules yet/)).toBeInTheDocument();
  });

  it('should choose Ask me first at once', async () => {
    const { sent } = renderView('off');
    fireEvent.click(await level('Ask me first'));
    await waitFor(async () => {
      expect(await level('Ask me first')).toBeChecked();
    });
    expect(sent.at(-1)).toEqual({ type: 'computer_trust_set', trust: 'ask' });
  });

  it('should choose Full only after it was confirmed', async () => {
    const { sent } = renderView('ask');
    fireEvent.click(await level('Full'));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(await level('Ask me first')).toBeChecked();
    expect(sent).toHaveLength(1);

    fireEvent.click(await level('Full'));
    fireEvent.click(screen.getByRole('button', { name: 'Use Full' }));
    await waitFor(async () => {
      expect(await level('Full')).toBeChecked();
    });
    expect(sent.at(-1)).toEqual({ type: 'computer_trust_set', trust: 'full' });
  });

  it('should keep the level that counts when a change fails, and try it again', async () => {
    const { daemon } = renderView('full');
    const off = await level('Off');
    daemon.refuses = true;
    fireEvent.click(off);
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'That wasn’t savedThe disk is full.',
    );
    expect(await level('Full')).toBeChecked();

    daemon.refuses = false;
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    await waitFor(() => {
      expect(off).toBeChecked();
    });
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('should list the rules and take one back', async () => {
    const { sent } = renderView('ask', [never, once]);
    expect(await screen.findByText('Pay anywhere')).toHaveTextContent('Every agent · once more');
    fireEvent.click(
      screen.getByRole('button', { name: 'Remove the rule: Never, Delete anywhere' }),
    );
    await waitFor(() => {
      expect(screen.queryByText('Delete anywhere')).toBeNull();
    });
    expect(sent.at(-1)).toEqual({ type: 'computer_rule_remove', id: 'cr-1' });
  });
});
