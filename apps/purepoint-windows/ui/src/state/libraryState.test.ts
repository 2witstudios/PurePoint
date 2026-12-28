import { describe, expect, it, vi } from 'vitest';
import type { Definition, DefinitionKind } from '../model/library.ts';
import { DefinitionsState } from './definitionsState.ts';
import {
  ATLAS,
  HARBOR,
  libraryDaemon,
  storedAgent,
  storedPreset,
  storedPrompt,
  storedSkill,
  storedSwarm,
} from './library.fixtures.ts';
import { LibraryState } from './libraryState.ts';
import { SkillsState } from './skillsState.ts';

const review = storedSkill('review');
const script = `${review.dir}\\scripts\\check.sh`;

async function open(initial: Parameters<typeof libraryDaemon>[0] = {}, roots = [ATLAS, HARBOR]) {
  const daemon = libraryDaemon(initial);
  const library = new LibraryState({
    definitions: new DefinitionsState(daemon),
    skills: new SkillsState(daemon),
    host: daemon.host,
  });
  await library.load(roots);
  return { daemon, library };
}

const itemNamed = (library: LibraryState, name: string): Definition => {
  const item = (['prompt', 'agent', 'swarm', 'preset'] as const)
    .flatMap((kind): readonly Definition[] => library.listed(kind))
    .find((listed) => listed.name === name);
  if (item === undefined) throw new Error(`no ${name}`);
  return item;
};

const newItem = { description: '', projectRoot: null, source: null };

describe('selection', () => {
  it("should start on the person's first skill, else a built-in, else anything", async () => {
    const pu = storedSkill('pu', 'builtin');
    const prompts = { [ATLAS]: [storedPrompt('fix')] };
    const starts = await Promise.all(
      [{ skills: [pu, review], prompts }, { skills: [pu], prompts }, { prompts }, {}].map(
        async (initial) => (await open(initial)).library.selected()?.id ?? null,
      ),
    );
    expect(starts).toEqual([review.dir, pu.dir, `prompt:${ATLAS}:fix`, null]);
  });

  it('should show nothing before the skills are listed, so the first item does not change', () => {
    expect(new LibraryState({ skills: new SkillsState(libraryDaemon()) }).selected()).toBeNull();
  });

  it('given a section, should show its first item and clear Find, or keep one of it', async () => {
    const { library } = await open({
      skills: [review],
      prompts: { [ATLAS]: [storedPrompt('a'), storedPrompt('b')] },
    });
    library.setQuery('rev');
    library.selectSection('prompt');
    expect(library.selected()?.id).toBe(`prompt:${ATLAS}:a`);
    expect(library.store.getState().query).toBe('');
    library.select({ kind: 'prompt', id: `prompt:${ATLAS}:b` });
    library.selectSection('prompt');
    expect(library.selected()?.id).toBe(`prompt:${ATLAS}:b`);
  });

  it("given a link in a skill's text, should open the file in its folder, and nothing outside one", async () => {
    const { library } = await open({ skills: [review], files: { [script]: 'x' } });
    library.openSkillFile(script);
    expect(library.selected()).toEqual({ kind: 'skill', id: review.dir, file: script });
    library.openSkillFile('C:\\elsewhere\\notes.md');
    expect(library.selected()?.file).toBe(script);
    library.openSkillFile(review.path);
    expect(library.selected()?.file).toBeUndefined();
  });
});

describe('unsaved edits', () => {
  it('should stay with their item while another is shown and the lists load again', async () => {
    const { library } = await open({
      prompts: { [ATLAS]: [storedPrompt('a'), storedPrompt('b')] },
    });
    const a = itemNamed(library, 'a');
    const session = library.session(a);
    session.edit({ description: 'Mine' });
    library.select({ kind: 'prompt', id: itemNamed(library, 'b').id });
    await library.load([ATLAS]);
    expect(library.store.getState().unsaved).toEqual(new Set([a.id]));
    expect(library.session(itemNamed(library, 'a'))).toBe(session);
    expect(session.draft).toMatchObject({ description: 'Mine' });
  });

  it('given the item went from the list, should keep it listed until it is deleted', async () => {
    const { daemon, library } = await open({ prompts: { [ATLAS]: [storedPrompt('a')] } });
    const a = itemNamed(library, 'a');
    library.session(a).edit({ description: 'Mine' });
    daemon.prompts = {};
    await library.load([ATLAS]);
    expect(library.listed('prompt').map(({ name }) => name)).toEqual(['a']);
    await library.delete(a);
    expect(library.listed('prompt')).toEqual([]);
    expect(library.store.getState().unsaved.size).toBe(0);
  });

  it("should count a skill's files, and list the skills again once its SKILL.md is saved", async () => {
    const { daemon, library } = await open({ skills: [review], files: { [script]: 'x' } });
    const files = library.files(review);
    const editor = files.editor(review.path);
    await vi.waitFor(() => {
      expect(editor.currentFile).not.toBeNull();
    });
    const lists = daemon.of('skills_list').length;
    editor.updateContent('---\nname: review\ndescription: New\n---\n');
    expect(library.hasUnsavedFiles(review)).toBe(true);
    expect(library.store.getState().unsaved).toEqual(new Set([review.path]));
    expect(daemon.of('skills_list')).toHaveLength(lists);
    await editor.requestSave();
    expect(library.hasUnsavedFiles(review)).toBe(false);
    expect(daemon.of('skills_list').length).toBeGreaterThan(lists);
  });

  it('given a file with unsaved edits is renamed, should keep them and show it by its new name', async () => {
    const { daemon, library } = await open({ skills: [review], files: { [script]: 'x' } });
    const files = library.files(review);
    const stop = files.watch();
    await vi.waitFor(() => {
      expect(files.store.getState().files.map((f) => f.relativePath)).toEqual(['scripts/check.sh']);
    });
    const [node] = files.store.getState().files;
    if (node === undefined) throw new Error('no file');
    library.openSkillFile(script);
    const editor = files.editor(script);
    await vi.waitFor(() => {
      expect(editor.currentFile).not.toBeNull();
    });
    editor.updateContent('mine');
    const target = `${review.dir}\\scripts\\test.sh`;
    await daemon.host.rename?.(script, target);
    await library.skillFileMoved(review, node, target);
    expect(library.selected()?.file).toBe(target);
    expect(files.editor(target).currentFile).toMatchObject({ content: 'mine', isDirty: true });
    expect(library.store.getState().unsaved).toEqual(new Set([target]));
    stop();
  });
});

describe('making items', () => {
  it('should save a new item at once and show it', async () => {
    const { daemon, library } = await open();
    expect(await library.create('swarm', { ...newItem, name: 'team', projectRoot: HARBOR })).toBe(
      null,
    );
    expect(daemon.swarms[HARBOR]).toEqual([storedSwarm('team')]);
    expect(library.selected()).toEqual({ kind: 'swarm', id: `swarm:${HARBOR}:team` });
  });

  it('should refuse a taken name, also one taken since the list was read', async () => {
    const { daemon, library } = await open();
    daemon.prompts['global'] = [storedPrompt('fix', { source: 'global', body: 'Keep me' })];
    expect(await library.create('prompt', { ...newItem, name: 'fix' })).toBe('fix already exists.');
    expect(daemon.prompts['global']).toMatchObject([{ body: 'Keep me' }]);
  });

  it.each<[DefinitionKind, Parameters<typeof libraryDaemon>[0]]>([
    ['prompt', { prompts: { [ATLAS]: [storedPrompt('review', { body: 'Keep me' })] } }],
    ['agent', { agents: { [ATLAS]: [storedAgent('review', { inline_prompt: 'Keep me' })] } }],
    ['swarm', { swarms: { [ATLAS]: [storedSwarm('review')] } }],
    ['preset', { presets: { [ATLAS]: [storedPreset('review')] } }],
  ])(
    'given a %s whose name differs only in case, should not save over it',
    async (kind, stored) => {
      const { daemon, library } = await open(stored);
      const fields = { ...newItem, name: 'Review', projectRoot: ATLAS };
      expect(await library.create(kind, fields)).toBe('Review already exists.');
      const source = itemNamed(library, 'review');
      expect(await library.create(kind, { ...fields, source })).toBe('Review already exists.');
      expect(daemon.sent.filter(({ type }) => type.startsWith('save_'))).toEqual([]);
    },
  );

  it('given no project, should list, make and change the items of every project', async () => {
    const fix = storedPrompt('fix', { source: 'global' });
    const { daemon, library } = await open({ prompts: { global: [fix] } }, []);
    expect(library.listed('prompt').map(({ name }) => name)).toEqual(['fix']);
    for (const kind of ['prompt', 'agent', 'swarm', 'preset'] as const) {
      expect(await library.create(kind, { name: 'mine', ...newItem })).toBeNull();
      expect(library.selected()).toMatchObject({ kind });
      expect(library.listed(kind).some(({ name }) => name === 'mine')).toBe(true);
    }
    expect(await library.create('prompt', { name: 'Fix', ...newItem })).toBe('Fix already exists.');
    expect(daemon.prompts['global']).toHaveLength(2);
    await library.delete(itemNamed(library, 'fix'));
    expect(library.listed('prompt').map(({ name }) => name)).toEqual(['mine']);
  });

  it("given another project's list cannot be read, should still make one for this project", async () => {
    const { daemon, library } = await open();
    daemon.intercept = (request) =>
      request.type === 'list_templates' && request.project_root === HARBOR
        ? Promise.resolve({ type: 'error', code: 'IO_ERROR', message: 'harbor is gone' })
        : undefined;
    expect(await library.create('prompt', { ...newItem, name: 'fix', projectRoot: ATLAS })).toBe(
      null,
    );
    expect(library.selected()?.id).toBe(`prompt:${ATLAS}:fix`);
    // One for every project could hide behind, or be hidden by, any of them.
    expect(await library.create('prompt', { ...newItem, name: 'ask' })).toBe('harbor is gone');
    expect(await library.create('prompt', { ...newItem, name: 'ask', projectRoot: HARBOR })).toBe(
      'harbor is gone',
    );
  });

  it('should copy everything the item has, for another project', async () => {
    const agent = storedAgent('reviewer', { icon: 'shield', inline_prompt: 'Go', tags: ['x'] });
    const { daemon, library } = await open({ agents: { [ATLAS]: [agent] } });
    const source = itemNamed(library, 'reviewer');
    await library.create('agent', { ...newItem, name: 'second', projectRoot: HARBOR, source });
    expect(daemon.agents[HARBOR]).toEqual([{ ...agent, name: 'second' }]);
  });

  it('should make a skill and show it, or give the reason it could not', async () => {
    const { library } = await open({ skills: [review] });
    expect(await library.create('skill', { ...newItem, name: 'deploy' })).toBeNull();
    expect(library.selected()?.id).toBe(storedSkill('deploy').dir);
    expect(await library.create('skill', { ...newItem, name: 'deploy' })).toBe(
      'a skill named "deploy" already exists',
    );
    // The sheet says it, not the list as well.
    expect(library.skills.error).toBeNull();
  });
});

describe('deleting and starting', () => {
  it('should show the item that takes its place', async () => {
    const { library } = await open({
      prompts: { [ATLAS]: ['a', 'b', 'c'].map((name) => storedPrompt(name)) },
    });
    library.select({ kind: 'prompt', id: itemNamed(library, 'b').id });
    await library.delete(itemNamed(library, 'b'));
    expect(library.selected()?.id).toBe(`prompt:${ATLAS}:c`);
    await library.delete(itemNamed(library, 'c'));
    expect(library.selected()?.id).toBe(`prompt:${ATLAS}:a`);
  });

  it("should start in the item's project, else in the active one, and say what started", async () => {
    const { daemon, library } = await open({
      prompts: { [ATLAS]: [storedPrompt('a')], global: [storedPrompt('g', { source: 'global' })] },
    });
    for (const name of ['a', 'g']) {
      const item = itemNamed(library, name);
      if (item.kind === 'prompt') await library.launch(item, HARBOR);
    }
    expect(daemon.of('spawn').map((request) => request.project_root)).toEqual([ATLAS, HARBOR]);
    expect(library.store.getState().notice).toEqual({ text: 'Started ag-1', isError: false });
  });
});
