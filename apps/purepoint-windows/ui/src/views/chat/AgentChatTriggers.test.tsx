// The Triggers chip and popover against a daemon that keeps one chat's list.
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { TriggerDraft } from '../../model/agentChatTriggers.ts';
import type {
  Request,
  Response,
  Snapshot,
  Trigger,
  TriggerPreset,
  TriggerSummary,
} from '../../protocol';
import { makeAgentModel } from '../../model/workspaceModel.ts';
import type { MachineState } from '../../state/appState.ts';
import { ProjectState } from '../../state/projectState.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { chat, daemon } from './agentChatTestHarness.tsx';
import { type AgentChatHost, AgentChatPane, AgentChatView } from './AgentChatView.tsx';

const realResizeObserver = globalThis.ResizeObserver;
afterEach(() => {
  globalThis.ResizeObserver = realResizeObserver;
});

const now = Date.now();
const failing: Trigger = {
  id: 'tr-1',
  spec: {
    event: 'checks_failed',
    action: { kind: 'send', message: { text: 'Fix the secret failing checks.' } },
    repeat: 'every',
  },
  enabled: true,
  round: 0,
  last: { at_ms: now - 4 * 60_000, outcome: 'sent' },
};
const review: Trigger = {
  ...failing,
  id: 'tr-2',
  spec: { ...failing.spec, event: 'review' },
  paused: { reason: 'comment_limit', at_ms: now },
};
const loop: Trigger = {
  id: 'tr-3',
  spec: {
    event: 'turn_finished',
    action: { kind: 'send', message: { text: 'Loop.', prompt: 'pr-loop' } },
    repeat: 'until_done',
    limit: 20,
  },
  enabled: true,
  round: 4,
};

/** One chat's triggers, as its daemon keeps them. */
function triggerDaemon(
  initial: Trigger[],
  options: { presets?: TriggerPreset[]; refuse?: string; snapshot?: Snapshot } = {},
) {
  let triggers = initial;
  let revision = 1;
  const state = {
    refuse: options.refuse,
    pullRequest: null as number | null,
    offered: false,
  };
  const stored = (draft: TriggerDraft, id: string): Trigger => ({
    id,
    spec: draft as Trigger['spec'],
    enabled: true,
    round: 0,
  });
  const answer = (request: Request): Response | undefined => {
    switch (request.type) {
      case 'list_templates':
        return {
          type: 'template_list',
          templates: ['pr-loop', 'fix'].map((name) => ({
            name,
            description: '',
            agent: 'claude',
            source: 'global',
            variables: name === 'fix' ? ['BUG'] : [],
          })),
        };
      case 'list_trigger_presets':
        return { type: 'trigger_presets', presets: options.presets ?? [] };
      case 'agent_triggers_get':
        break;
      case 'agent_trigger_add':
        if (state.refuse !== undefined) break;
        triggers = [...triggers, ...request.triggers.map((d, i) => stored(d, `new-${String(i)}`))];
        break;
      case 'agent_pr_offer_dismiss':
        break;
      case 'agent_pr_subscribe':
        if (state.refuse !== undefined) break;
        for (const event of ['checks_failed', 'review', 'conflict'] as const) {
          const held = triggers.find((t) => t.spec.event === event);
          triggers =
            held === undefined
              ? [...triggers, { ...failing, id: event, spec: { ...failing.spec, event } }]
              : triggers.map((t) => (t === held ? { ...t, enabled: true } : t));
        }
        break;
      case 'agent_trigger_add_preset':
        triggers = [...triggers, { ...loop, id: 'tr-preset' }];
        break;
      case 'agent_trigger_update':
        triggers = triggers.map((t) =>
          t.id === request.trigger_id ? stored(request.trigger, t.id) : t,
        );
        break;
      case 'agent_trigger_set':
        if (state.refuse !== undefined) break;
        triggers = triggers.map(({ paused, last, ...t }) =>
          t.id === request.trigger_id
            ? { ...t, enabled: request.state !== 'off' }
            : { ...t, ...(paused && { paused }), ...(last && { last }) },
        );
        break;
      case 'agent_trigger_remove':
        triggers = triggers.filter((t) => t.id !== request.trigger_id);
        break;
      default:
        return undefined;
    }
    if (request.type !== 'agent_triggers_get') {
      if (state.refuse !== undefined) {
        return { type: 'error', code: 'EVENT_UNAVAILABLE', message: state.refuse };
      }
      revision += 1;
      if (request.type === 'agent_pr_subscribe' || request.type === 'agent_pr_offer_dismiss') {
        state.offered = false;
      }
    }
    return {
      type: 'agent_triggers',
      agent_id: 'ag-1',
      revision,
      offer_pr_events: state.offered,
      triggers,
      pull_request:
        state.pullRequest === null
          ? null
          : { number: state.pullRequest, url: '', title: '', state: 'open' },
    };
  };
  const { client, sent } = daemon(() => options.snapshot ?? chat(), answer);
  return {
    client,
    state,
    /** Requests of one type, in order. */
    of: <T extends Request['type']>(type: T) =>
      sent.filter((r): r is Extract<Request, { type: T }> => r.type === type),
    /** A change made elsewhere. */
    replace: (next: Trigger[]) => {
      triggers = next;
      revision += 1;
      return revision;
    },
  };
}

function summary(on: number, paused = 0, revision = 1): TriggerSummary {
  return { on, paused, revision, offer_pr_events: false };
}

function view(client: ReturnType<typeof triggerDaemon>['client'], host: AgentChatHost) {
  return (
    <AgentChatView agentId="ag-1" agentName="" agentType="claude" client={client} host={host} />
  );
}

const chip = () => screen.getByRole('button', { name: /^Triggers, / });
const popover = () => within(screen.getByRole('dialog', { name: 'Triggers' }));
const button = (name: string | RegExp) => popover().getByRole('button', { name });

async function open(
  fake: ReturnType<typeof triggerDaemon>,
  triggers: TriggerSummary = summary(2, 1),
  host: AgentChatHost = {},
) {
  const rendered = render(view(fake.client, { projectRoot: '/repo', triggers, ...host }));
  // The first snapshot settles before the popover opens.
  await screen.findByText('Done.');
  fireEvent.click(chip());
  await waitFor(() => {
    expect(
      popover().queryByRole('list') ?? popover().queryByText('No triggers yet'),
    ).not.toBeNull();
  });
  return rendered;
}

async function openAdd(fake: ReturnType<typeof triggerDaemon>) {
  await open(fake, summary(0));
  fireEvent.click(button('Add'));
}

describe('the Triggers chip', () => {
  it('should count from the status alone, without reading the list', async () => {
    const fake = triggerDaemon([failing, review, loop]);
    render(view(fake.client, { projectRoot: '/repo', triggers: summary(2, 1) }));
    await screen.findByText('Done.');
    expect(chip()).toHaveAccessibleName('Triggers, 2 on, 1 paused');
    expect(chip()).toHaveTextContent('Triggers 2');
    expect(chip().querySelector('.agent-chat-dot')).not.toBeNull();
    expect(fake.of('agent_triggers_get')).toEqual([]);
  });

  it('given none on, should show the word alone and no dot', async () => {
    const fake = triggerDaemon([]);
    render(view(fake.client, { projectRoot: '/repo', triggers: summary(0) }));
    await screen.findByText('Done.');
    expect(chip()).toHaveTextContent(/^Triggers$/);
    expect(chip().querySelector('.agent-chat-dot')).toBeNull();
  });

  it('given a chat with no project, should not be there', async () => {
    render(view(triggerDaemon([]).client, {}));
    await screen.findByText('Done.');
    expect(screen.queryByRole('button', { name: /^Triggers/ })).toBeNull();
  });

  it('given a narrow header, should open from ⋯ and give focus back to it', async () => {
    globalThis.ResizeObserver = class {
      private readonly callback: ResizeObserverCallback;
      constructor(callback: ResizeObserverCallback) {
        this.callback = callback;
      }
      observe(target: Element) {
        this.callback(
          [{ target, contentRect: { width: 380, height: 600 } } as unknown as ResizeObserverEntry],
          this,
        );
      }
      unobserve() {}
      disconnect() {}
    };
    const fake = triggerDaemon([failing, review, loop]);
    render(view(fake.client, { projectRoot: '/repo', triggers: summary(2, 1) }));
    await screen.findByText('Done.');
    expect(screen.queryByRole('button', { name: /^Triggers/ })).toBeNull();
    const more = screen.getByRole('button', { name: 'More options' });
    fireEvent.click(more);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Triggers…, 2 on, 1 paused' }));
    await popover().findByText('Checks fail');
    expect(screen.queryByRole('menu')).toBeNull();
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Triggers' })).toBeNull();
    expect(more).toHaveFocus();
  });
});

describe('the list', () => {
  it('should show each trigger’s name and status, never its message', async () => {
    const fake = triggerDaemon([failing, review, loop]);
    fake.state.pullRequest = 702;
    await open(fake);
    const rows = popover().getAllByRole('listitem');
    expect(rows.map((row) => row.querySelector('.trigger-row-open')?.textContent)).toEqual([
      'Checks fail4 min ago',
      'Review or commentPaused: 10 pull request updates in a row',
      'Turn finishespr-loop, round 4 of 20',
    ]);
    expect(popover().getByText('PR #702')).toBeInTheDocument();
    expect(popover().queryByText(/secret/)).toBeNull();
  });

  it('given no triggers, should say what they are for', async () => {
    await open(triggerDaemon([]), summary(0));
    expect(popover().getByText('No triggers yet')).toBeInTheDocument();
    expect(
      popover().getByText('Wake this chat when checks fail or a review arrives.'),
    ).toBeInTheDocument();
  });

  it('should switch one off and on, and count it at once', async () => {
    const fake = triggerDaemon([failing]);
    await open(fake, summary(1));
    const toggle = popover().getByRole('switch', { name: 'Checks fail' });
    expect(toggle).toBeChecked();
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(toggle).not.toBeChecked();
    });
    expect(chip()).toHaveAccessibleName('Triggers, 0 on');
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(toggle).toBeChecked();
    });
    expect(fake.of('agent_trigger_set')).toEqual([
      {
        type: 'agent_trigger_set',
        project_root: '/repo',
        agent_id: 'ag-1',
        trigger_id: 'tr-1',
        state: 'off',
      },
      expect.objectContaining({ state: 'on' }),
    ]);
  });

  it('given a paused trigger, should resume it and move focus to its switch', async () => {
    const fake = triggerDaemon([review]);
    await open(fake, summary(0, 1));
    expect(popover().queryByRole('switch')).toBeNull();
    fireEvent.click(button('Resume Review or comment'));
    const toggle = await popover().findByRole('switch', { name: 'Review or comment' });
    await waitFor(() => {
      expect(toggle).toHaveFocus();
    });
    expect(fake.of('agent_trigger_set')[0]).toMatchObject({ trigger_id: 'tr-2', state: 'resume' });
  });

  it('given a refusal, should say why and keep the switch where it was', async () => {
    const fake = triggerDaemon([failing], { refuse: 'This machine needs the spawn grant.' });
    await open(fake, summary(1));
    fireEvent.click(popover().getByRole('switch'));
    expect(await popover().findByRole('alert')).toHaveTextContent(
      'This machine needs the spawn grant.',
    );
    expect(popover().getByRole('switch')).toBeChecked();
  });

  it('given a newer revision in the status, should read the list again', async () => {
    const fake = triggerDaemon([failing]);
    const { rerender } = await open(fake, summary(1));
    const revision = fake.replace([failing, loop]);
    const host = { projectRoot: '/repo', triggers: summary(2, 0, revision) };
    rerender(view(fake.client, host));
    expect(await popover().findByText('pr-loop, round 4 of 20')).toBeInTheDocument();
    expect(fake.of('agent_triggers_get')).toHaveLength(2);
  });

  it('should lead to the commit checks in Settings', async () => {
    let opened = 0;
    await open(triggerDaemon([]), summary(0), {
      openCommitChecks: () => {
        opened += 1;
      },
    });
    fireEvent.click(button('Commit checks in Settings'));
    expect(opened).toBe(1);
    expect(screen.queryByRole('dialog', { name: 'Triggers' })).toBeNull();
  });
});

describe('Add', () => {
  it('should lead to the presets, also when there are none', async () => {
    let opened = 0;
    await open(triggerDaemon([]), summary(0), {
      openPresets: () => {
        opened += 1;
      },
    });
    fireEvent.click(button('Add'));
    fireEvent.click(await popover().findByRole('button', { name: 'Manage presets' }));
    expect(opened).toBe(1);
    expect(screen.queryByRole('dialog', { name: 'Triggers' })).toBeNull();
  });

  it.each([
    ['this PC', null, true],
    ['another machine', 'studio', false],
  ] as const)(
    'given a chat on %s, should lead to the presets and the commit checks only when they are shown there',
    async (_place, machineId, shown) => {
      const project = new ProjectState({
        projectRoot: '/repo',
        machineId,
        client: triggerDaemon([]).client,
      });
      const agent = makeAgentModel({
        id: 'ag-1',
        name: 'Claude',
        agentType: 'claude',
        status: 'running',
        prompt: '',
        startedAt: '',
        isChat: true,
        triggers: summary(0),
      });
      project.store.setState({ rootAgents: [agent] });
      const app = makeTestApp();
      app.store.setState(
        machineId === null
          ? { projects: [project] }
          : { machines: [{ projects: [project] } as unknown as MachineState] },
      );
      render(
        <AppStateContext value={app}>
          <AgentChatPane agentId="ag-1" />
        </AppStateContext>,
      );
      await screen.findByText('Done.');
      fireEvent.click(chip());
      expect(await popover().findByText('No triggers yet')).toBeInTheDocument();
      const link = (name: string) => popover().queryByRole('button', { name }) !== null;
      expect(link('Commit checks in Settings')).toBe(shown);
      fireEvent.click(button('Add'));
      await popover().findByRole('heading', { name: 'Wake this chat when…' });
      expect(link('Manage presets')).toBe(shown);
    },
  );

  it('should add a loop on the turn with a typed message and return to the list', async () => {
    const fake = triggerDaemon([]);
    await openAdd(fake);
    expect(popover().getByRole('heading', { name: 'Wake this chat when…' })).toBeInTheDocument();
    expect(popover().getByRole('region', { name: 'Pull request' })).toBeInTheDocument();
    expect(button('Cancel')).toHaveFocus();
    fireEvent.click(button('Turn finishes'));
    expect(popover().getByRole('radio', { name: 'Until it’s done' })).toBeChecked();
    fireEvent.change(popover().getByLabelText('Message'), { target: { value: 'Keep going.' } });
    fireEvent.click(button('Fewer rounds'));
    expect(popover().getByText('19 rounds')).toBeInTheDocument();
    fireEvent.click(button('Add trigger'));
    expect(await popover().findByRole('switch', { name: 'Turn finishes' })).toBeChecked();
    expect(button('Add')).toHaveFocus();
    expect(chip()).toHaveAccessibleName('Triggers, 1 on');
    expect(screen.getByTestId('agent-chat-announcement')).toHaveTextContent('Added Turn finishes');
    expect(fake.of('agent_trigger_add')[0]?.triggers).toEqual([
      {
        event: 'turn_finished',
        action: { kind: 'send', message: { text: 'Keep going.' } },
        repeat: 'until_done',
        limit: 19,
      },
    ]);
  });

  it('given a saved prompt with variables, should ask for them before it can be added', async () => {
    const fake = triggerDaemon([]);
    await openAdd(fake);
    fireEvent.click(button('Turn finishes'));
    await popover().findByRole('option', { name: 'fix' });
    fireEvent.change(popover().getByLabelText('Prompt'), { target: { value: 'prompt:fix' } });
    expect(popover().queryByLabelText('Message')).toBeNull();
    expect(button('Add trigger')).toBeDisabled();
    fireEvent.change(popover().getByLabelText('BUG'), { target: { value: 'the crash' } });
    fireEvent.click(popover().getByRole('radio', { name: 'Once' }));
    expect(popover().queryByText('Give up after')).toBeNull();
    fireEvent.click(button('Add trigger'));
    await popover().findByRole('switch');
    expect(fake.of('agent_trigger_add')[0]?.triggers[0]).toEqual({
      event: 'turn_finished',
      action: { kind: 'send', message: { prompt: 'fix', variables: { BUG: 'the crash' } } },
      repeat: 'once',
    });
  });

  it('should add a check that repeats until it passes', async () => {
    const fake = triggerDaemon([]);
    await openAdd(fake);
    fireEvent.click(button('Turn finishes'));
    fireEvent.click(button('Run a check'));
    expect(button('Add trigger')).toBeDisabled();
    fireEvent.change(popover().getByLabelText('Command'), { target: { value: 'npm test' } });
    expect(popover().getByLabelText('If it fails, send')).toHaveDisplayValue('The output');
    expect(popover().getByText('3 rounds')).toBeInTheDocument();
    fireEvent.click(button('Add trigger'));
    await popover().findByRole('switch');
    expect(fake.of('agent_trigger_add')[0]?.triggers[0]).toMatchObject({
      action: { kind: 'run', command: 'npm test' },
      repeat: 'until_passes',
      limit: 3,
    });
  });

  it('given a refusal, should say why and keep what was typed', async () => {
    const fake = triggerDaemon([], { refuse: 'Not available yet.' });
    await openAdd(fake);
    fireEvent.click(button('Turn finishes'));
    fireEvent.change(popover().getByLabelText('Message'), { target: { value: 'Mine.' } });
    fireEvent.click(button('Add trigger'));
    expect(await popover().findByRole('alert')).toHaveTextContent('Not available yet.');
    expect(popover().getByLabelText('Message')).toHaveValue('Mine.');
    fireEvent.click(button('Cancel'));
    expect(popover().queryByRole('alert')).toBeNull();
  });

  it('should show what a preset runs before it is added, and refuse an invalid one', async () => {
    const fake = triggerDaemon([], {
      presets: [
        {
          name: 'ship-it',
          description: '',
          scope: 'local',
          triggers: [
            {
              event: 'turn_finished',
              action: { kind: 'run', command: 'cargo test' },
              repeat: 'until_passes',
            },
          ],
          error: null,
        },
        {
          name: 'broken',
          description: '',
          scope: 'global',
          triggers: [],
          error: 'unknown field `spawn`',
        },
      ],
    });
    await openAdd(fake);
    const broken = await popover().findByRole('button', { name: /broken/ });
    expect(broken).toBeDisabled();
    expect(broken).toHaveAttribute('title', 'unknown field `spawn`');
    fireEvent.click(button('ship-it'));
    expect(popover().getByText('Until it passes · 3 rounds')).toBeInTheDocument();
    expect(fake.of('agent_trigger_add_preset')).toEqual([]);
    fireEvent.click(button('Add'));
    await popover().findByRole('switch');
    expect(fake.of('agent_trigger_add_preset')[0]?.name).toBe('ship-it');
  });
});

describe('Edit', () => {
  it('should save a change to a loop and keep its copied prompt', async () => {
    const fake = triggerDaemon([loop]);
    await open(fake, summary(1));
    fireEvent.click(button(/Turn finishes/));
    expect(popover().getByLabelText('Prompt')).toHaveDisplayValue('pr-loop');
    fireEvent.click(button('More rounds'));
    fireEvent.click(button('Save'));
    const row = await popover().findByRole('button', { name: /Turn finishes/ });
    expect(row).toHaveFocus();
    expect(fake.of('agent_trigger_update')[0]).toMatchObject({
      trigger_id: 'tr-3',
      trigger: {
        action: { kind: 'send', message: { text: 'Loop.', prompt: 'pr-loop' } },
        repeat: 'until_done',
        limit: 21,
      },
    });
  });

  it('should cancel back to the row it came from without saving', async () => {
    const fake = triggerDaemon([failing, loop]);
    await open(fake, summary(2));
    fireEvent.click(button(/Checks fail/));
    expect(popover().getByText('Details and links are added.')).toBeInTheDocument();
    fireEvent.click(button('Cancel'));
    expect(button(/Checks fail/)).toHaveFocus();
    expect(fake.of('agent_trigger_update')).toEqual([]);
  });

  it('should remove a trigger', async () => {
    const fake = triggerDaemon([failing]);
    await open(fake, summary(1));
    fireEvent.click(button(/Checks fail/));
    fireEvent.click(button('Remove'));
    expect(await popover().findByText('No triggers yet')).toBeInTheDocument();
    expect(fake.of('agent_trigger_remove')[0]?.trigger_id).toBe('tr-1');
    expect(button('Add')).toHaveFocus();
  });
});

describe('closing', () => {
  it('given Escape, should close from any view and return focus to the chip', async () => {
    await open(triggerDaemon([loop]), summary(1));
    fireEvent.click(button(/Turn finishes/));
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Triggers' })).toBeNull();
    expect(chip()).toHaveFocus();
    expect(chip()).toHaveAttribute('aria-expanded', 'false');
  });

  it('given a click outside, should close', async () => {
    await open(triggerDaemon([loop]), summary(1));
    act(() => {
      fireEvent.mouseDown(screen.getByText('Done.'));
    });
    expect(screen.queryByRole('dialog', { name: 'Triggers' })).toBeNull();
  });

  it('given ↓ on the chip, should open', async () => {
    const fake = triggerDaemon([loop]);
    render(view(fake.client, { projectRoot: '/repo', triggers: summary(1) }));
    await screen.findByText('Done.');
    fireEvent.keyDown(chip(), { key: 'ArrowDown' });
    expect(await popover().findByText('pr-loop, round 4 of 20')).toBeInTheDocument();
  });
});

describe('a message a trigger sent', () => {
  it('should name the trigger above the message', async () => {
    const snapshot = chat({
      items: [
        {
          id: 'u1',
          turn_id: 't1',
          status: 'completed',
          type: 'user_message',
          text: 'Fix the failing checks, then push.',
          sender: { source: 'trigger', id: 'tr-1', name: 'Checks fail' },
        },
      ],
    });
    render(view(triggerDaemon([], { snapshot }).client, { projectRoot: '/repo' }));
    expect(await screen.findByText('Sent by trigger: Checks fail')).toBeInTheDocument();
    expect(screen.getByTestId('agent-chat-user')).toHaveTextContent(
      /^Fix the failing checks, then push\.$/,
    );
  });
});

describe('the pull request offer', () => {
  const offered: TriggerSummary = { ...summary(0), offer_pr_events: true };
  const bar = () => screen.findByRole('region', { name: 'PR #702 opened' });

  async function renderOffer(initial: Trigger[] = []) {
    const fake = triggerDaemon(initial);
    Object.assign(fake.state, { pullRequest: 702, offered: true });
    render(view(fake.client, { projectRoot: '/repo', triggers: offered }));
    return { fake, offer: within(await bar()) };
  }

  const gone = async () => {
    await waitFor(() => {
      expect(screen.queryByRole('region', { name: 'PR #702 opened' })).toBeNull();
    });
  };

  it('should send nothing until Subscribe, then only that', async () => {
    const { fake, offer } = await renderOffer();
    expect(fake.of('agent_pr_subscribe')).toEqual([]);
    fireEvent.click(offer.getByRole('button', { name: 'Subscribe to PR events' }));
    await gone();
    expect(fake.of('agent_pr_subscribe')).toEqual([
      { type: 'agent_pr_subscribe', project_root: '/repo', agent_id: 'ag-1' },
    ]);
    expect(fake.of('agent_trigger_add')).toEqual([]);
    await waitFor(() => {
      expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveFocus();
    });
  });

  it('given a status that withdraws the offer before the answer, should keep the focus', async () => {
    const fake = triggerDaemon([]);
    Object.assign(fake.state, { pullRequest: 702, offered: true });
    let answer: () => void = () => undefined;
    const client: typeof fake.client = {
      ...fake.client,
      send: async (request) => {
        if (request.type === 'agent_pr_subscribe') {
          await new Promise<void>((resolve) => {
            answer = resolve;
          });
        }
        return fake.client.send(request);
      },
    };
    const { rerender } = render(view(client, { projectRoot: '/repo', triggers: offered }));
    const subscribe = within(await bar()).getByRole('button', { name: 'Subscribe to PR events' });
    subscribe.focus();
    fireEvent.click(subscribe);
    rerender(view(client, { projectRoot: '/repo', triggers: summary(3, 0, 2) }));
    expect(subscribe).toHaveFocus();
    answer();
    await gone();
    await waitFor(() => {
      expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveFocus();
    });
  });

  it('should dismiss without adding anything', async () => {
    const { fake, offer } = await renderOffer();
    fireEvent.click(offer.getByRole('button', { name: 'Dismiss' }));
    await gone();
    expect(fake.of('agent_pr_offer_dismiss')).toHaveLength(1);
    expect(fake.of('agent_pr_subscribe')).toEqual([]);
    await waitFor(() => {
      expect(screen.getByRole('combobox', { name: 'Message Claude' })).toHaveFocus();
    });
  });

  it('given a refusal, should stay with the reason', async () => {
    const { fake, offer } = await renderOffer();
    fake.state.refuse = 'not allowed on that computer';
    fireEvent.click(offer.getByRole('button', { name: 'Subscribe to PR events' }));
    expect(await offer.findByRole('alert')).toHaveTextContent('not allowed on that computer');
  });

  it('given no offer in the status, should show no bar and read nothing', async () => {
    const fake = triggerDaemon([]);
    Object.assign(fake.state, { pullRequest: 702, offered: true });
    render(view(fake.client, { projectRoot: '/repo', triggers: summary(0) }));
    await screen.findByText('Done.');
    expect(screen.queryByRole('region', { name: 'PR #702 opened' })).toBeNull();
    expect(fake.of('agent_triggers_get')).toEqual([]);
  });

  it('given an offer that comes without a newer revision, should read the list again', async () => {
    const fake = triggerDaemon([]);
    const { rerender } = await open(fake, summary(0));
    Object.assign(fake.state, { pullRequest: 702, offered: true });
    rerender(view(fake.client, { projectRoot: '/repo', triggers: offered }));
    expect(await bar()).toBeInTheDocument();
  });

  it('should be in Add too, until each of its events has a trigger that is on', async () => {
    const fake = triggerDaemon([{ ...failing, enabled: false }]);
    await openAdd(fake);
    fireEvent.click(button('Subscribe to PR events'));
    await waitFor(() => {
      expect(popover().getAllByRole('switch')).toHaveLength(3);
    });
    expect(fake.of('agent_pr_subscribe')).toHaveLength(1);
    expect(fake.of('agent_trigger_add')).toEqual([]);
    fireEvent.click(button('Add'));
    expect(popover().queryByRole('button', { name: 'Subscribe to PR events' })).toBeNull();
  });
});
