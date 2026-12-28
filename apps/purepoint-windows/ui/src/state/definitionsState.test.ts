import { describe, expect, it } from 'vitest';
import type { Response } from '../protocol';
import { setOpensAgentsAsChat } from '../model/conversation.ts';
import { newDefinition, type Definition } from '../model/library.ts';
import { refusalText } from '../model/meshErrors.ts';
import { agentLaunch, DefinitionsState } from './definitionsState.ts';
import {
  ATLAS,
  HARBOR,
  libraryDaemon,
  storedAgent,
  storedPreset,
  storedPrompt,
  storedSwarm,
  type LibraryDaemon,
} from './library.fixtures.ts';

const setup = (initial: Parameters<typeof libraryDaemon>[0] = {}) => {
  const daemon = libraryDaemon(initial);
  return { daemon, state: new DefinitionsState(daemon) };
};

const failing =
  (matches: (request: Parameters<LibraryDaemon['send']>[0]) => boolean) =>
  (request: Parameters<LibraryDaemon['send']>[0]): Promise<Response> | undefined =>
    matches(request)
      ? Promise.resolve({ type: 'error', code: 'IO', message: 'disk trouble' })
      : undefined;

describe('DefinitionsState lists', () => {
  it('should merge the projects, with an item of every project once', async () => {
    const { state } = setup({
      prompts: {
        [ATLAS]: [storedPrompt('fix')],
        [HARBOR]: [storedPrompt('fix')],
        global: [storedPrompt('ask', { source: 'global' })],
      },
    });
    await state.loadAll([ATLAS, HARBOR]);
    expect(state.items.prompt.map(({ name, projectRoot }) => [name, projectRoot])).toEqual([
      ['ask', null],
      ['fix', ATLAS],
      ['fix', HARBOR],
    ]);
  });

  it('given one list fails, should say so for it alone and keep the others', async () => {
    const { daemon, state } = setup({ agents: { [ATLAS]: [storedAgent('reviewer')] } });
    daemon.intercept = failing(({ type }) => type === 'list_templates');
    await state.loadAll([ATLAS]);
    const { failures, loaded } = state.store.getState();
    expect(failures).toEqual({ prompt: 'disk trouble', agent: null, swarm: null, preset: null });
    expect(loaded.prompt).toBe(true);
    expect(state.items.agent).toHaveLength(1);
  });

  it("given a daemon too old for the request, should say so rather than its parser's words", async () => {
    const { daemon, state } = setup();
    const refusal = { code: 'PARSE_ERROR', message: 'unknown variant `list_trigger_presets`' };
    daemon.intercept = () => Promise.resolve({ type: 'error', ...refusal });
    await state.load('preset', [ATLAS]);
    const { preset } = state.store.getState().failures;
    expect(preset).toBe(refusalText(refusal));
    expect(preset).not.toContain('unknown variant');
  });

  it('given one project fails on a later load, should keep what it listed', async () => {
    const { daemon, state } = setup({
      prompts: { [ATLAS]: [storedPrompt('fix')], [HARBOR]: [storedPrompt('ship')] },
    });
    await state.load('prompt', [ATLAS, HARBOR]);
    daemon.intercept = failing((r) => r.type === 'list_templates' && r.project_root === ATLAS);
    await state.load('prompt', [ATLAS, HARBOR]);
    expect(state.items.prompt.map(({ name }) => name)).toEqual(['fix', 'ship']);
    expect(state.store.getState().failures.prompt).toBe('disk trouble');
  });

  it('given an earlier list replies after a later one, should keep the later', async () => {
    const { daemon, state } = setup();
    const replies: ((response: Response) => void)[] = [];
    daemon.intercept = () =>
      new Promise((resolve) => {
        replies.push(resolve);
      });
    const opening = state.load('prompt', [ATLAS]);
    daemon.intercept = null;
    await state.save(newDefinition('prompt', 'fresh', 'local', ATLAS));
    await state.load('prompt', [ATLAS]);
    replies[0]?.({ type: 'template_list', templates: [] });
    await opening;
    expect(state.items.prompt.map(({ name }) => name)).toEqual(['fresh']);
  });
});

describe('DefinitionsState read and delete', () => {
  it("given a project's own item hides one of every project, should not read it in its place", async () => {
    const { daemon, state } = setup({
      prompts: { global: [storedPrompt('fix', { source: 'global', body: 'Everywhere' })] },
    });
    await state.load('prompt', [ATLAS]);
    const [item] = state.items.prompt;
    if (item === undefined) throw new Error('no prompt');
    expect(await state.read(item)).toMatchObject({ body: 'Everywhere' });
    daemon.prompts[ATLAS] = [storedPrompt('fix', { body: 'Here' })];
    expect(await state.read(item)).toBeNull();
  });

  it('should delete each kind where it is kept', async () => {
    const { daemon, state } = setup({
      prompts: { [ATLAS]: [storedPrompt('a')] },
      agents: { [ATLAS]: [storedAgent('a')] },
      swarms: { [ATLAS]: [storedSwarm('a')] },
      presets: { global: [storedPreset('a', { scope: 'global' })] },
    });
    await state.loadAll([ATLAS]);
    const items: Definition[] = Object.values(state.items).flat();
    expect(items).toHaveLength(4);
    for (const item of items) await state.delete(item);
    expect([daemon.prompts, daemon.agents, daemon.swarms, daemon.presets]).toEqual([
      { [ATLAS]: [] },
      { [ATLAS]: [] },
      { [ATLAS]: [] },
      { global: [] },
    ]);
  });
});

describe('launching', () => {
  const both = { template: 'review', inlinePrompt: 'mine', command: null };

  it('given an agent with a saved prompt and one of its own, should use the saved one', async () => {
    const { daemon } = setup({
      prompts: { [ATLAS]: [storedPrompt('review', { body: 'saved', command: 'claude -p' })] },
    });
    expect(await agentLaunch(daemon, ATLAS, both)).toEqual({
      prompt: 'saved',
      command: 'claude -p',
    });
    expect(await agentLaunch(daemon, ATLAS, { ...both, template: null })).toEqual({
      prompt: 'mine',
      command: null,
    });
  });

  it('given the saved prompt is gone, should say so and start nothing', async () => {
    const { daemon, state } = setup({
      agents: { [ATLAS]: [storedAgent('reviewer', { template: 'review', inline_prompt: 'mine' })] },
    });
    await state.load('agent', [ATLAS]);
    const [agent] = state.items.agent;
    if (agent === undefined) throw new Error('no agent');
    expect(await state.launch(agent, ATLAS)).toEqual({
      started: [],
      error: 'Could not start reviewer: its saved prompt review was not found.',
    });
    expect(daemon.of('spawn')).toEqual([]);
  });

  it('should start a prompt with its saved text, as Claude when it names no agent', async () => {
    const { daemon, state } = setup({
      prompts: { [ATLAS]: [storedPrompt('fix', { body: 'Fix' })] },
    });
    await state.load('prompt', [ATLAS]);
    const [prompt] = state.items.prompt;
    if (prompt === undefined) throw new Error('no prompt');
    expect(await state.launch(prompt, HARBOR)).toEqual({ started: ['ag-1'], error: null });
    expect(daemon.of('spawn')[0]).toMatchObject({
      project_root: HARBOR,
      prompt: 'Fix',
      agent: 'claude',
      root: true,
    });
  });

  it('should start an agent in the role it was saved with', async () => {
    const { daemon, state } = setup({
      agents: {
        [ATLAS]: [
          storedAgent('reviewer', { role: 'reader' }),
          storedAgent('shell', { role: 'reader', agent_type: 'terminal' }),
          storedAgent('writer'),
          storedAgent('all', { role: 'full' }),
        ],
      },
    });
    await state.load('agent', [ATLAS]);
    for (const name of ['reviewer', 'shell', 'writer', 'all']) {
      const agent = state.items.agent.find((item) => item.name === name);
      if (agent === undefined) throw new Error(`no ${name}`);
      expect(await state.launch(agent, ATLAS)).toEqual({ started: ['ag-1'], error: null });
    }
    const roles = daemon.of('spawn').map((request) => ('role' in request ? request.role : 'none'));
    expect(roles).toEqual(['reader', 'reader', 'none', 'none']);
  });

  it('given agents open as terminals, should still name the role, and say why it is refused', async () => {
    const { daemon, state } = setup({
      agents: { [ATLAS]: [storedAgent('reviewer', { role: 'reader' })] },
    });
    await state.load('agent', [ATLAS]);
    const [agent] = state.items.agent;
    if (agent === undefined) throw new Error('no agent');
    setOpensAgentsAsChat(false);
    try {
      daemon.intercept = (request) =>
        request.type === 'spawn'
          ? Promise.resolve({
              type: 'error',
              code: 'NOT_ALLOWED',
              message: "The agent can't be held to the role `reader`: it starts as it is set up",
            })
          : undefined;
      const { started, error } = await state.launch(agent, ATLAS);
      expect(started).toEqual([]);
      expect(error).toContain("can't be held to the role `reader`");
      expect(daemon.of('spawn')).toEqual([
        expect.objectContaining({ role: 'reader', mode: 'terminal' }),
      ]);
    } finally {
      setOpensAgentsAsChat(true);
    }
  });

  it('given a swarm that stopped part way, should name what started and why it stopped', async () => {
    const { daemon, state } = setup();
    daemon.intercept = () =>
      Promise.resolve({
        type: 'run_swarm_partial',
        spawned_agents: ['ag-2'],
        error_code: 'IO',
        error_message: 'no space',
      });
    expect(await state.runSwarm(ATLAS, 'team')).toEqual({
      started: ['ag-2'],
      error: 'Could not run team: no space',
    });
  });
});
