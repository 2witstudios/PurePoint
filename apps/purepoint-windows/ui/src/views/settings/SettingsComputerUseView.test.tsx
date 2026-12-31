import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, ShownComputerRule } from '../../protocol';
import { pickProgram } from '../../services/dialog.ts';
import { meshFollower, rosterReply } from '../../test/meshDaemon.ts';
import { SettingsComputerUseView } from './SettingsComputerUseView.tsx';

vi.mock('../../services/dialog.ts', () => ({ pickProgram: vi.fn() }));

const PROGRAM = 'C:\\Program Files\\Example\\Example.exe';
const NO_PROJECTS: [] = [];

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

const tool = (held?: boolean): ComputerUse['tools'] => [
  held === undefined ? { name: 'hand' } : { name: 'hand', held },
];

function renderView(
  trust: ComputerUse['trust'],
  rules: ShownComputerRule[] = [],
  held?: (boolean | undefined)[],
) {
  let now: ComputerUse = { type: 'computer_trust', trust, rules, tools: [], never_ask: false };
  /** What the tool says each time it is asked, from what is known first. */
  const answers = held === undefined ? null : [...held];
  if (answers !== null) now = { ...now, tools: tool(answers.shift()) };
  const sent: Request[] = [];
  const daemon = { refuses: false, gone: false };
  const client = {
    send: (request: Request): Promise<Response> => {
      // “Which of these are yours?” has tests of its own.
      if (request.type === 'agents_whose') {
        return Promise.resolve({ type: 'agents_whose', agents: [], lost: false });
      }
      sent.push(request);
      if (daemon.refuses) {
        return Promise.resolve({ type: 'error', code: 'X', message: 'The disk is full.' });
      }
      if (request.type === 'own_tool_try') {
        if (answers !== null) now = { ...now, tools: tool(answers.shift()) };
        return Promise.resolve({ type: 'error', code: 'X', message: 'Not read.' });
      }
      if (request.type === 'computer_trust_set') now = { ...now, trust: request.trust };
      if (request.type === 'never_ask_set') now = { ...now, never_ask: request.on };
      if (request.type === 'computer_rule_add') {
        const { rule } = request;
        const added = { kept: { id: 'cr-9', rule }, about: 'the new one', whose: 'every agent' };
        now = { ...now, rules: [...now.rules, added] };
      }
      if (request.type === 'computer_rule_remove' && daemon.gone) {
        return Promise.resolve({ type: 'error', code: 'RULE_GONE', message: 'It is gone.' });
      }
      if (request.type === 'computer_rule_remove') {
        now = { ...now, rules: now.rules.filter(({ kept }) => kept.id !== request.id) };
      }
      return Promise.resolve(now);
    },
  };
  render(<SettingsComputerUseView client={client} projects={NO_PROJECTS} />);
  const elsewhere = (change: Partial<ComputerUse>) => {
    now = { ...now, ...change };
  };
  return { sent, daemon, elsewhere };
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

  it('should say how to open thirdhand’s own settings only where there is one', async () => {
    renderView('ask', [], [true]);
    expect(await screen.findByText(/thirdhand\.exe" settings$/)).toBeInTheDocument();
    // Both what a newer one does and what an older one doesn't.
    expect(
      screen.getByText(/After your yes, its questions come in the agent’s chat/),
    ).toBeVisible();
    expect(screen.getByText(/with an older thirdhand, only limits count/)).toBeVisible();
    cleanup();
    // One that can't be held to a level keeps to no limit either.
    renderView('ask', [], [false]);
    expect(await screen.findByText(/thirdhand\.exe" settings$/)).toBeInTheDocument();
    expect(screen.queryByText(/only limits count/)).not.toBeInTheDocument();
    cleanup();
    renderView('ask');
    expect(await level('Ask me first')).toBeChecked();
    expect(screen.queryByText(/thirdhand\.exe" settings$/)).not.toBeInTheDocument();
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

  it('should promise no level while thirdhand can’t be held to one', async () => {
    const { sent } = renderView('off', [never], [undefined, false]);
    expect(
      await screen.findByText('This thirdhand can’t be held to a level yet'),
    ).toBeInTheDocument();
    expect(sent.filter(({ type }) => type === 'own_tool_try')).toHaveLength(1);
    expect(screen.getAllByRole('radio')).toHaveLength(2);
    expect(await level('Off')).toBeChecked();
    expect(screen.getByText(/^None of them counts/)).toBeInTheDocument();

    fireEvent.click(await level('On, as it is now'));
    await waitFor(async () => {
      expect(await level('On, as it is now')).toBeChecked();
    });
    expect(sent).toContainEqual({ type: 'computer_trust_set', trust: 'ask' });
    // Agents may be using it now.
    expect(sent.filter(({ type }) => type === 'own_tool_try')).toHaveLength(1);
  });

  it('should show On for a thirdhand at Full that can’t be held to it', async () => {
    const { sent } = renderView('full', [], [false]);
    expect(await level('On, as it is now')).toBeChecked();
    expect(sent).toHaveLength(1);
  });

  it('should ask a new thirdhand, and offer the levels once it can be held to them', async () => {
    renderView('off', [], [undefined, true]);
    expect(await level('Full')).toBeInTheDocument();
    expect(screen.queryByRole('status')).toBeNull();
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

  it('should read the rules again when the one to take back is gone already', async () => {
    const { sent, daemon, elsewhere } = renderView('ask', [never, once]);
    const remove = await screen.findByRole('button', { name: /^Remove the rule: Never, Delete/ });
    daemon.gone = true;
    elsewhere({ rules: [once] });
    fireEvent.click(remove);
    await waitFor(() => {
      expect(screen.queryByText('Delete anywhere')).toBeNull();
    });
    expect(sent.at(-1)).toEqual({ type: 'computer_trust' });
    expect(screen.queryByText('It is gone.')).toBeNull();
  });

  it('should show there who may not answer for the person yet', async () => {
    const mesh = meshFollower(rosterReply({ known: ['m-studio', 'm-attic'] }));
    const answer: ComputerUse = {
      type: 'computer_trust',
      trust: 'ask',
      rules: [],
      tools: [],
      never_ask: false,
    };
    const client = { send: () => Promise.resolve(answer) };
    render(<SettingsComputerUseView client={client} projects={NO_PROJECTS} mesh={mesh.follower} />);
    const card = await screen.findByTestId('machines-confirm');
    expect(within(card).getByRole('checkbox', { name: /phone/ })).toBeChecked();
    fireEvent.click(within(card).getByRole('button', { name: 'These Are All Mine' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({ type: 'mesh_confirm', members: ['d-phone'] });
    });
  });

  it('should turn “Never ask me” on only after it was confirmed, and off at once', async () => {
    const { sent } = renderView('ask');
    const never = await screen.findByRole('switch', { name: 'Never ask me' });
    fireEvent.click(never);
    expect(screen.getByRole('dialog')).toHaveAccessibleDescription(
      /^Agents send, pay, publish and submit without asking you\./,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(never).not.toBeChecked();
    expect(sent).toHaveLength(1);

    fireEvent.click(never);
    fireEvent.click(screen.getByRole('button', { name: 'Never Ask Me' }));
    await waitFor(() => {
      expect(never).toBeChecked();
    });
    expect(sent.at(-1)).toEqual({ type: 'never_ask_set', on: true });

    fireEvent.click(never);
    await waitFor(() => {
      expect(never).not.toBeChecked();
    });
    expect(sent.at(-1)).toEqual({ type: 'never_ask_set', on: false });
  });

  it('should show what a phone changed while it is open', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { elsewhere, daemon } = renderView('ask');
      const never = await screen.findByRole('switch', { name: 'Never ask me' });
      expect(never).not.toBeChecked();
      elsewhere({ never_ask: true, never_ask_since: { at: 1_798_740_000, device: 'Pocket' } });
      await vi.advanceTimersByTimeAsync(15_000);
      await waitFor(() => {
        expect(never).toBeChecked();
      });
      expect(
        screen.getByText(/^On since .*2026.*, turned on from “Pocket”\.$/),
      ).toBeInTheDocument();
      // What failed stays until it is tried again.
      daemon.refuses = true;
      fireEvent.click(never);
      expect(await screen.findByText('That wasn’t saved')).toBeInTheDocument();
      daemon.refuses = false;
      await vi.advanceTimersByTimeAsync(30_000);
      expect(screen.getByText('That wasn’t saved')).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it('should add a rule that asks first, and keep the form when it can’t be added', async () => {
    const { sent, daemon } = renderView('full');
    fireEvent.click(await screen.findByRole('button', { name: 'Add a rule…' }));
    fireEvent.change(screen.getByRole('combobox', { name: 'What' }), { target: { value: 'pay' } });
    daemon.refuses = true;
    fireEvent.click(screen.getByRole('button', { name: 'Add Rule' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('The disk is full.');

    daemon.refuses = false;
    fireEvent.click(screen.getByRole('button', { name: 'Add Rule' }));
    expect(await screen.findByText('The new one')).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(sent.at(-1)).toEqual({
      type: 'computer_rule_add',
      rule: { answer: 'ask', about: { what: 'pay' } },
    });
  });

  it('should say what saving on websites means, and add a rule about it', async () => {
    const { sent } = renderView('ask');
    fireEvent.click(await screen.findByRole('button', { name: 'Add a rule…' }));
    const means = 'Save or create something on a web page, where other people may see it.';
    expect(screen.queryByText(means)).toBeNull();
    const what = screen.getByRole('combobox', { name: 'What' });
    fireEvent.change(what, { target: { value: 'keep' } });
    expect(what).toHaveDisplayValue('Save on websites');
    expect(screen.getByText(means)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Add Rule' }));
    await waitFor(() => {
      expect(sent.at(-1)).toEqual({
        type: 'computer_rule_add',
        rule: { answer: 'ask', about: { what: 'keep' } },
      });
    });
  });

  it('should add a rule about one app, by its program', async () => {
    vi.mocked(pickProgram).mockResolvedValue(PROGRAM);
    const { sent } = renderView('full');
    fireEvent.click(await screen.findByRole('button', { name: 'Add a rule…' }));
    fireEvent.change(screen.getByRole('combobox', { name: 'Rule' }), {
      target: { value: 'never' },
    });
    fireEvent.change(screen.getByRole('combobox', { name: 'Where' }), { target: { value: 'app' } });
    fireEvent.change(screen.getByRole('combobox', { name: 'What' }), { target: { value: 'use' } });
    expect(screen.getByRole('button', { name: 'Add Rule' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Choose…' }));
    expect(await screen.findByText('Example')).toHaveAttribute('title', PROGRAM);
    fireEvent.click(screen.getByRole('button', { name: 'Add Rule' }));
    await waitFor(() => {
      expect(sent.at(-1)).toEqual({
        type: 'computer_rule_add',
        rule: { answer: 'never', about: { app: PROGRAM, app_name: 'Example' } },
      });
    });
  });
});
