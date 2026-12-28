// The Agents & skills page against an in-memory daemon: the list, each kind's fields, and what is
// said and offered for them. The state's own rules are in state/libraryState.test.ts and
// state/definitionSession.test.ts.
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { RoleInfo, SkillConflict } from '../../protocol';
import { DefinitionsState } from '../../state/definitionsState.ts';
import {
  ATLAS,
  HARBOR,
  libraryDaemon,
  storedAgent,
  storedPreset,
  storedPrompt,
  storedSkill,
  storedSwarm,
  type LibraryDaemon,
} from '../../state/library.fixtures.ts';
import { LibraryState } from '../../state/libraryState.ts';
import { ownToolsDaemon } from '../../state/ownTools.fixtures.ts';
import { ProjectState } from '../../state/projectState.ts';
import { SkillsState } from '../../state/skillsState.ts';
import { ToolsState } from '../../state/toolsState.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { LibraryPageView } from './LibraryPageView.tsx';

Element.prototype.scrollIntoView = () => undefined;

type OpenerSpyGlobal = typeof globalThis & { __PU_OPENER_SPY__?: string[] };

afterEach(() => {
  vi.restoreAllMocks();
  delete (globalThis as OpenerSpyGlobal).__PU_OPENER_SPY__;
});

const pu = storedSkill('pu', 'builtin', { description: 'Spawn agents' });
const review = storedSkill('review', 'user', { description: 'Before a merge' });
const script = `${review.dir}\\scripts\\check.sh`;

async function open(
  initial: Parameters<typeof libraryDaemon>[0] = {},
  projects: readonly string[] = [ATLAS, HARBOR],
) {
  const daemon = libraryDaemon(initial);
  const library = new LibraryState({
    definitions: new DefinitionsState(daemon),
    skills: new SkillsState(daemon),
    tools: new ToolsState({ clientFor: () => ownToolsDaemon() }),
    host: daemon.host,
  });
  const app = makeTestApp();
  for (const root of projects) app.openProject(root);
  const view = render(<LibraryPageView app={app} library={library} />);
  await waitFor(() => {
    expect(screen.queryByText('Loading…')).toBeNull();
  });
  return { app, daemon, library, view };
}

const list = () => within(document.querySelector<HTMLElement>('.library-list') as HTMLElement);
const detail = () => within(screen.getByTestId('library-detail'));
const section = (name: string) => within(list().getByRole('region', { name }));
const row = (name: string) => {
  const found = document.querySelector<HTMLButtonElement>(`.library-row[data-name="${name}"]`);
  if (found === null) throw new Error(`no row ${name}`);
  return found;
};
const rowNames = () =>
  [...document.querySelectorAll('.library-row')].map((element) =>
    element.getAttribute('data-name'),
  );
const button = (name: string | RegExp) => detail().getByRole('button', { name });
const change = (label: string, value: string) => {
  fireEvent.change(detail().getByLabelText(label), { target: { value } });
};
const heading = () => detail().getByRole('heading', { level: 2 }).textContent;
const save = async (daemon: LibraryDaemon, type: Parameters<LibraryDaemon['of']>[0]) => {
  fireEvent.click(button('Save'));
  await waitFor(() => {
    expect(daemon.of(type)).toHaveLength(1);
  });
  await waitFor(() => {
    expect(detail().queryByRole('button', { name: 'Save' })).toBeNull();
  });
};

describe('the list', () => {
  it('should group skills, and say who the other items are for', async () => {
    await open({
      skills: [pu, review, storedSkill('ship', 'project', { project_root: ATLAS })],
      prompts: {
        [ATLAS]: [storedPrompt('fix')],
        global: [storedPrompt('ask', { source: 'global' })],
      },
      presets: { [ATLAS]: [storedPreset('broken', { triggers: [], error: 'bad yaml' })] },
    });
    const skills = section('Skills');
    expect(skills.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual([
      'PurePoint',
      'Yours',
      'Project · atlas',
    ]);
    expect(skills.getByText('updates with the app')).toBeInTheDocument();
    expect(row('pu')).toHaveTextContent('built in');
    expect(row('fix')).toHaveTextContent('atlas');
    expect(row('ask')).toHaveTextContent('Global');
    expect(row('broken')).toHaveTextContent('Invalid');
    expect(section('Agents').getByText('None yet')).toBeInTheDocument();
  });

  it('should find by name and description, and say when nothing matches', async () => {
    await open({
      skills: [pu, review],
      prompts: { [ATLAS]: [storedPrompt('fix', { description: 'Before MERGE' })] },
      agents: { [ATLAS]: [storedAgent('writer')] },
    });
    const find = screen.getByRole('searchbox', { name: 'Find' });
    fireEvent.change(find, { target: { value: 'merge' } });
    expect(rowNames()).toEqual(['review', 'fix']);
    expect(list().queryByRole('region', { name: 'Agents' })).toBeNull();
    expect(list().queryByRole('heading', { name: 'PurePoint' })).toBeNull();
    fireEvent.change(find, { target: { value: 'zebra' } });
    expect(list().getByText('Nothing matches “zebra”')).toBeInTheDocument();
  });

  it('should be one Tab stop, moved through with the arrow keys, Home and End', async () => {
    await open({
      skills: [pu, review],
      prompts: { [ATLAS]: [storedPrompt('fix')] },
    });
    const stops = () =>
      [...document.querySelectorAll('.library-row[tabindex="0"]')].map((element) =>
        element.getAttribute('data-name'),
      );
    expect(stops()).toEqual(['review']);
    row('review').focus();
    const press = (key: string) => {
      fireEvent.keyDown(document.activeElement as Element, { key });
    };
    press('ArrowDown');
    expect(row('fix')).toHaveFocus();
    expect(row('fix')).toHaveAttribute('aria-current', 'true');
    expect(heading()).toBe('fix');
    expect(stops()).toEqual(['fix']);
    press('Home');
    expect(row('pu')).toHaveFocus();
    press('End');
    expect(row('fix')).toHaveFocus();
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'pu' } });
    expect(stops()).toEqual(['pu']);
  });

  it('given one section cannot be read, should say so there and show the others', async () => {
    const daemon = libraryDaemon({ agents: { [ATLAS]: [storedAgent('writer')] } });
    daemon.intercept = (request) =>
      request.type === 'list_templates'
        ? Promise.resolve({ type: 'error', code: 'IO', message: 'disk trouble' })
        : undefined;
    const app = makeTestApp();
    app.openProject(ATLAS);
    const library = new LibraryState({
      definitions: new DefinitionsState(daemon),
      skills: new SkillsState(daemon),
      host: daemon.host,
    });
    render(<LibraryPageView app={app} library={library} />);
    expect(
      await section('Prompts').findByText('Could not load prompts: disk trouble'),
    ).toBeInTheDocument();
    expect(section('Prompts').queryByText('None yet')).toBeNull();
    expect(row('writer')).toBeInTheDocument();
  });

  it('should mark an item with unsaved edits until it is saved, and keep them behind another', async () => {
    const { daemon } = await open({
      prompts: { [ATLAS]: [storedPrompt('fix', { body: 'Fix it' }), storedPrompt('ship')] },
    });
    fireEvent.click(row('fix'));
    await detail().findByText('Saved');
    change('Description', 'A bug');
    expect(within(row('fix')).getByRole('img', { name: 'Unsaved changes' })).toBeInTheDocument();
    expect(detail().getByText('Unsaved')).toBeInTheDocument();
    fireEvent.click(row('ship'));
    expect(within(row('ship')).queryByRole('img')).toBeNull();
    fireEvent.click(row('fix'));
    expect(detail().getByLabelText('Description')).toHaveValue('A bug');
    fireEvent.keyDown(detail().getByLabelText('Description'), { key: 's', ctrlKey: true });
    await waitFor(() => {
      expect(within(row('fix')).queryByRole('img')).toBeNull();
    });
    expect(daemon.of('save_template')[0]).toMatchObject({ description: 'A bug', body: 'Fix it' });
  });

  it('should open at the section a link asked for', async () => {
    const { app } = await open({
      skills: [review],
      presets: { [ATLAS]: [storedPreset('loop')] },
    });
    act(() => {
      app.openLibrary('preset');
    });
    expect(heading()).toBe('loop');
    expect(app.store.getState().requestedLibrarySection).toBeNull();
  });
});

describe('skills', () => {
  it('should open a built-in read-only, with only Duplicate to edit', async () => {
    const { daemon } = await open({ skills: [pu] });
    expect(heading()).toBe('pu');
    expect(detail().getByText('Built into PurePoint, updates with the app')).toBeInTheDocument();
    expect(await detail().findByText('Read only')).toBeInTheDocument();
    expect(detail().queryByRole('button', { name: 'Delete' })).toBeNull();
    fireEvent.click(button('Duplicate to edit'));
    const sheet = within(screen.getByRole('dialog', { name: 'Duplicate pu' }));
    expect(sheet.getByLabelText('Name')).toHaveValue('pu-copy');
    fireEvent.click(sheet.getByRole('button', { name: 'Duplicate' }));
    await waitFor(() => {
      expect(heading()).toBe('pu-copy');
    });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(daemon.of('skill_duplicate')[0]).toEqual({
      type: 'skill_duplicate',
      name: 'pu',
      new_name: 'pu-copy',
    });
    expect(await detail().findByText('Saved')).toBeInTheDocument();
  });

  it("should list a skill's other files under it, each with the file tree's menu", async () => {
    const { daemon } = await open({ skills: [review], files: { [script]: 'echo ok' } });
    await waitFor(() => {
      expect(rowNames()).toEqual(['review', 'scripts/check.sh']);
    });
    fireEvent.click(row('scripts/check.sh'));
    expect(heading()).toBe('review');
    expect(detail().getByText('scripts/check.sh')).toBeInTheDocument();
    expect(row('review')).toHaveAttribute('aria-current', 'false');

    fireEvent.contextMenu(row('scripts/check.sh'), { clientX: 10, clientY: 10 });
    fireEvent.click(screen.getByRole('menuitem', { name: 'Delete…' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Delete' }),
    );
    await waitFor(() => {
      expect(rowNames()).toEqual(['review']);
    });
    expect(daemon.host.files.has(script)).toBe(false);
    expect(row('review')).toHaveAttribute('aria-current', 'true');
  });

  it("given a built-in's file, should offer neither Rename nor Delete", async () => {
    await open({ skills: [pu], files: { [`${pu.dir}\\notes.md`]: 'x' } });
    await waitFor(() => {
      expect(rowNames()).toContain('notes.md');
    });
    fireEvent.contextMenu(row('notes.md'), { clientX: 10, clientY: 10 });
    expect(screen.getByRole('menuitem', { name: 'Copy Path' })).toBeInTheDocument();
    expect(screen.queryByRole('menuitem', { name: 'Rename…' })).toBeNull();
    expect(screen.queryByRole('menuitem', { name: 'Delete…' })).toBeNull();
  });

  it('given no skill of their own, should offer to write one', async () => {
    await open({ skills: [pu] });
    const help = within(screen.getByTestId('skills-empty'));
    fireEvent.click(help.getByRole('button', { name: /Write a skill/ }));
    expect(screen.getByRole('dialog', { name: 'New skill' })).toBeInTheDocument();
  });

  it('given the skills cannot be read, should say so and not that there are none', async () => {
    const daemon = libraryDaemon();
    daemon.intercept = (request) =>
      request.type === 'skills_list' ? Promise.reject(new Error('daemon down')) : undefined;
    const library = new LibraryState({
      definitions: new DefinitionsState(daemon),
      skills: new SkillsState(daemon),
      host: daemon.host,
    });
    render(<LibraryPageView app={makeTestApp()} library={library} />);
    expect(await screen.findByText('Could not load skills: daemon down')).toBeInTheDocument();
    expect(screen.queryByTestId('skills-empty')).toBeNull();
    expect(section('Skills').queryByText('None yet')).toBeNull();
  });

  it('should ask before deleting', async () => {
    const { daemon } = await open({ skills: [pu, review] });
    fireEvent.click(button('Delete'));
    const sheet = within(screen.getByRole('dialog', { name: 'Delete review?' }));
    expect(sheet.getByText(/no agent gets it any more/)).toBeInTheDocument();
    expect(daemon.of('skill_delete')).toEqual([]);
    fireEvent.click(sheet.getByRole('button', { name: 'Delete' }));
    await waitFor(() => {
      expect(heading()).toBe('pu');
    });
    expect(daemon.of('skill_delete')).toHaveLength(1);
  });

  it('should ask which copy of a conflicting skill to keep, and name what that deletes', async () => {
    const conflict: SkillConflict = {
      id: 'review',
      name: 'review',
      current: { source: 'current', path: review.dir, description: 'new', modified_ms: 2 },
      parked: [
        {
          source: 'claude',
          path: 'C:\\parked\\claude',
          found_at: 'C:\\Users\\me\\.claude\\skills\\review',
          description: 'old',
          modified_ms: 1,
        },
      ],
      builtin: false,
    };
    const { daemon } = await open({ skills: [review], conflicts: [conflict] });
    fireEvent.click(screen.getByRole('button', { name: 'Choose' }));
    const card = within(screen.getByTestId('skill-conflict'));
    (globalThis as OpenerSpyGlobal).__PU_OPENER_SPY__ = [];
    fireEvent.click(card.getAllByRole('button', { name: 'Show' })[1] as HTMLElement);
    expect((globalThis as OpenerSpyGlobal).__PU_OPENER_SPY__).toEqual([
      'reveal:C:\\parked\\claude',
    ]);
    fireEvent.click(card.getAllByRole('button', { name: 'Keep this' })[1] as HTMLElement);
    const confirm = card.getByRole('alertdialog');
    expect(confirm).toHaveTextContent(
      `Keep from claude's skills folder? This deletes the copy agents use now (${review.dir})`,
    );
    expect(daemon.of('skill_resolve_conflict')).toEqual([]);
    fireEvent.click(within(confirm).getByRole('button', { name: 'Delete the other copy' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(daemon.of('skill_resolve_conflict')).toEqual([
      { type: 'skill_resolve_conflict', id: 'review', keep: 'claude' },
    ]);
  });
});

describe('new items', () => {
  it('should offer each kind, and say in the sheet why one could not be made', async () => {
    const { daemon } = await open({ prompts: { [ATLAS]: [storedPrompt('fix')] } });
    fireEvent.click(screen.getByRole('button', { name: 'New' }));
    expect(screen.getAllByRole('menuitem').map((item) => item.textContent)).toEqual([
      'Skill',
      'Tool',
      'Prompt',
      'Agent',
      'Swarm',
      'Trigger preset',
      'Import skills',
      'Bring in tools',
    ]);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Prompt' }));
    const sheet = within(screen.getByRole('dialog', { name: 'New prompt' }));
    expect(sheet.queryByLabelText('Description')).toBeNull();
    expect(sheet.getByRole('button', { name: 'Create' })).toBeDisabled();
    fireEvent.change(sheet.getByLabelText('Name'), { target: { value: 'fix' } });
    fireEvent.change(sheet.getByLabelText('For'), { target: { value: ATLAS } });
    fireEvent.click(sheet.getByRole('button', { name: 'Create' }));
    expect(await sheet.findByRole('alert')).toHaveTextContent('fix already exists.');
    fireEvent.change(sheet.getByLabelText('For'), { target: { value: HARBOR } });
    fireEvent.click(sheet.getByRole('button', { name: 'Create' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(daemon.prompts[HARBOR]).toMatchObject([{ name: 'fix' }]);
    expect(detail().getByText('Saved prompt for harbor')).toBeInTheDocument();
  });
});

describe('prompts', () => {
  it('should show the variables its text asks for, and Command for a terminal', async () => {
    const { library } = await open({
      prompts: { [ATLAS]: [storedPrompt('fix', { body: 'Fix {{BUG}}' })] },
    });
    expect(await detail().findByText('BUG')).toBeInTheDocument();
    const [prompt] = library.listed('prompt');
    if (prompt === undefined) throw new Error('no prompt');
    act(() => {
      library.session(prompt).editor.updateContent('Fix {{BUG}} on {{BRANCH}}');
    });
    expect(detail().getByText('BUG, BRANCH')).toBeInTheDocument();
    expect(detail().queryByLabelText('Command')).toBeNull();
    change('Agent', 'terminal');
    expect(detail().getByLabelText('Command')).toBeInTheDocument();
  });

  it('should start only what is saved, and say what started', async () => {
    await open({ prompts: { [ATLAS]: [storedPrompt('fix', { body: 'Fix it' })] } });
    await detail().findByText('Saved');
    change('Description', 'A bug');
    expect(button('Spawn')).toBeDisabled();
    expect(button('Spawn')).toHaveAttribute('title', 'Save your changes first');
    change('Description', '');
    fireEvent.click(button('Spawn'));
    expect(await detail().findByText('Started ag-1')).toBeInTheDocument();
    fireEvent.click(button('Dismiss'));
    expect(detail().queryByText('Started ag-1')).toBeNull();
  });
});

describe('agents', () => {
  const daemonWith = (agent: Parameters<typeof storedAgent>[1]) => ({
    agents: { [ATLAS]: [storedAgent('reviewer', agent)] },
    prompts: { [ATLAS]: [storedPrompt('review', { body: 'Saved text' })] },
  });

  it('should show the saved prompt it uses, read-only, with a way to it', async () => {
    await open(daemonWith({ template: 'review', inline_prompt: 'Mine' }));
    fireEvent.click(row('reviewer'));
    expect(detail().getByLabelText('Prompt')).toHaveValue('review');
    expect(await detail().findByText('Read only')).toBeInTheDocument();
    expect(detail().getByText('review.md')).toBeInTheDocument();
    fireEvent.click(button('Open review'));
    expect(heading()).toBe('review');
    expect(row('review')).toHaveAttribute('aria-current', 'true');
  });

  it('should go back to its own prompt, which it kept', async () => {
    const { daemon } = await open(daemonWith({ template: 'review', inline_prompt: 'Mine' }));
    fireEvent.click(row('reviewer'));
    change('Prompt', '');
    expect(await detail().findByText('reviewer.md')).toBeInTheDocument();
    await save(daemon, 'save_agent_def');
    expect(daemon.of('save_agent_def')[0]).toMatchObject({ template: null, inline_prompt: 'Mine' });
  });

  it('given its saved prompt is gone, should keep it chosen and say it is missing', async () => {
    await open(daemonWith({ template: 'gone' }));
    fireEvent.click(row('reviewer'));
    expect(detail().getByLabelText('Prompt')).toHaveDisplayValue('gone (missing)');
    expect(detail().getByText("Saved prompt 'gone' not found")).toBeInTheDocument();
  });

  it('should show a terminal its command in place of a prompt, and keep typed commas in tags', async () => {
    const { daemon } = await open(daemonWith({ tags: ['a'] }));
    fireEvent.click(row('reviewer'));
    change('Tags', 'a, ');
    expect(detail().getByLabelText('Tags')).toHaveValue('a, ');
    change('Tags', 'a, b');
    change('Agent type', 'terminal');
    expect(detail().queryByLabelText('Prompt')).toBeNull();
    expect(document.querySelector('.library-editor')).toBeNull();
    change('Command', 'npm run dev');
    await save(daemon, 'save_agent_def');
    expect(daemon.of('save_agent_def')[0]).toMatchObject({
      agent_type: 'terminal',
      command: 'npm run dev',
      tags: ['a', 'b'],
    });
  });
});

describe('with no project open', () => {
  const everyone = { source: 'global' } as const;

  it('should start nothing, and say what to do first', async () => {
    await open(
      {
        prompts: { global: [storedPrompt('fix', everyone)] },
        agents: { global: [storedAgent('reviewer', { scope: 'global' })] },
        swarms: { global: [storedSwarm('team', { scope: 'global' })] },
      },
      [],
    );
    for (const [name, start] of [
      ['fix', 'Spawn'],
      ['reviewer', 'Spawn'],
      ['team', 'Run'],
    ] as const) {
      fireEvent.click(row(name));
      expect(button(start)).toBeDisabled();
      expect(button(start)).toHaveAttribute('title', 'Open a project first');
    }
  });

  it('given a project opened since, should offer its roles and start there', async () => {
    const { app } = await open(
      { agents: { global: [storedAgent('reviewer', { scope: 'global' })] } },
      [],
    );
    fireEvent.click(row('reviewer'));
    const roles = () =>
      [...detail().getByLabelText<HTMLSelectElement>('Role').options].map(({ value }) => value);
    expect(roles()).toEqual(['full']);
    const spy = vi
      .spyOn(ProjectState.prototype, 'roles')
      .mockResolvedValue([{ name: 'reader' } as RoleInfo]);
    act(() => {
      app.openProject(ATLAS);
    });
    await waitFor(() => {
      expect(roles()).toEqual(['full', 'reader']);
    });
    expect(spy.mock.contexts.map((project) => (project as ProjectState).projectRoot)).toContain(
      ATLAS,
    );
    expect(button('Spawn')).toBeEnabled();
  });
});

describe('swarms', () => {
  it('should edit its roster, and run only with one', async () => {
    const { daemon } = await open({ swarms: { [ATLAS]: [storedSwarm('team')] } });
    expect(button('Run')).toBeDisabled();
    expect(button('Run')).toHaveAttribute('title', 'Add an agent first');
    fireEvent.click(button('Add agent'));
    fireEvent.click(button('Add agent'));
    fireEvent.click(button('Remove agent 2'));
    const entry = within(detail().getByRole('group', { name: 'Agent 1' }));
    fireEvent.change(entry.getByLabelText('Agent'), { target: { value: 'reviewer' } });
    fireEvent.change(entry.getByLabelText('Role'), { target: { value: 'review' } });
    fireEvent.change(entry.getByLabelText('Quantity'), { target: { value: '3' } });
    change('Worktrees', '12');
    fireEvent.click(detail().getByLabelText('Include terminal'));
    await save(daemon, 'save_swarm_def');
    expect(daemon.of('save_swarm_def')[0]).toMatchObject({
      worktree_count: 8,
      include_terminal: true,
      roster: [{ agent_def: 'reviewer', role: 'review', quantity: 3 }],
    });
    fireEvent.click(button('Run'));
    expect(await detail().findByText('Started ag-2, ag-3')).toBeInTheDocument();
  });

  it('given Ctrl+S in a roster field, should keep the focus there, also for the next one', async () => {
    const roster = [{ agent_def: 'reviewer', role: 'review', quantity: 1 }];
    const { daemon } = await open({ swarms: { [ATLAS]: [storedSwarm('team', { roster })] } });
    const field = detail().getByLabelText('Role');
    field.focus();
    for (const [count, value] of [
      [1, 'docs'],
      [2, 'tests'],
    ] as const) {
      fireEvent.change(field, { target: { value } });
      fireEvent.keyDown(field, { key: 's', code: 'KeyS', ctrlKey: true });
      await waitFor(() => {
        expect(daemon.of('save_swarm_def')).toHaveLength(count);
        expect(detail().queryByRole('button', { name: 'Save' })).toBeNull();
      });
      expect(document.activeElement).toBe(field);
      expect(field).toHaveValue(value);
    }
  });

  it('given it changed elsewhere, should offer Reload and Overwrite as a file does', async () => {
    const { daemon } = await open({ swarms: { [ATLAS]: [storedSwarm('team')] } });
    change('Worktrees', '4');
    daemon.swarms[ATLAS] = [storedSwarm('team', { worktree_count: 7 })];
    fireEvent.click(button('Save'));
    fireEvent.click(await detail().findByRole('button', { name: 'Reload' }));
    await waitFor(() => {
      expect(detail().getByLabelText('Worktrees')).toHaveValue(7);
    });
  });
});

describe('trigger presets', () => {
  it('should add, change and remove triggers in order', async () => {
    const { daemon } = await open({ presets: { [ATLAS]: [storedPreset('loop')] } });
    expect(detail().queryByRole('button', { name: /^(Spawn|Run)$/ })).toBeNull();
    fireEvent.click(button('Add trigger'));
    const second = within(detail().getByRole('region', { name: 'Trigger 2' }));
    fireEvent.click(second.getByRole('button', { name: 'Run a check' }));
    // It has no command yet.
    expect(button('Save')).toBeDisabled();
    fireEvent.change(second.getByLabelText('Command'), { target: { value: 'npm test' } });
    fireEvent.click(button('Remove trigger 1'));
    expect(detail().queryByRole('button', { name: 'Remove trigger 1' })).toBeNull();
    await save(daemon, 'save_trigger_preset');
    expect(daemon.of('save_trigger_preset')[0]?.triggers).toMatchObject([
      { event: 'turn_finished', action: { kind: 'run', command: 'npm test' } },
    ]);
  });

  it('should move a trigger, since they run in order', async () => {
    const [first] = storedPreset('loop').triggers;
    if (first === undefined) throw new Error('no trigger');
    const says = (text: string) => ({
      ...first,
      action: { kind: 'send' as const, message: { text } },
    });
    const { daemon } = await open({
      presets: { [ATLAS]: [storedPreset('loop', { triggers: [says('One'), says('Two')] })] },
    });
    expect(button('Move trigger 1 up')).toBeDisabled();
    expect(button('Move trigger 2 down')).toBeDisabled();
    fireEvent.click(button('Move trigger 2 up'));
    await save(daemon, 'save_trigger_preset');
    expect(daemon.of('save_trigger_preset')[0]?.triggers).toMatchObject([
      { action: { message: { text: 'Two' } } },
      { action: { message: { text: 'One' } } },
    ]);
  });

  it('given a save from a trigger, should keep the focus there', async () => {
    const { daemon } = await open({ presets: { [ATLAS]: [storedPreset('loop')] } });
    const field = detail().getByDisplayValue('Keep going');
    field.focus();
    fireEvent.change(field, { target: { value: 'Go on' } });
    await save(daemon, 'save_trigger_preset');
    expect(document.activeElement).toBe(field);
  });

  it('given its file cannot be used, should say why and offer only Delete', async () => {
    const { daemon } = await open({
      presets: { [ATLAS]: [storedPreset('broken', { triggers: [], error: 'bad yaml' })] },
    });
    expect(detail().getByText('bad yaml')).toBeInTheDocument();
    expect(
      detail()
        .getAllByRole('button')
        .map((b) => b.textContent),
    ).toEqual(['Delete']);
    fireEvent.click(button('Delete'));
    const sheet = within(screen.getByRole('dialog', { name: 'Delete broken?' }));
    expect(sheet.getByText('Chats that already added it keep their triggers.')).toBeInTheDocument();
    fireEvent.click(sheet.getByRole('button', { name: 'Delete' }));
    expect(await screen.findByText('Select an item')).toBeInTheDocument();
    expect(daemon.presets[ATLAS]).toEqual([]);
  });
});

describe('the page', () => {
  it('should be found as it was left when it opens again', async () => {
    const { app, library, view } = await open({
      prompts: { [ATLAS]: [storedPrompt('a'), storedPrompt('b')] },
    });
    fireEvent.click(row('b'));
    await detail().findByText('Saved');
    change('Description', 'Mine');
    view.unmount();
    render(<LibraryPageView app={app} library={library} />);
    expect(heading()).toBe('b');
    expect(detail().getByLabelText('Description')).toHaveValue('Mine');
  });
});
