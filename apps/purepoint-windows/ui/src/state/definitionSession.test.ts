import { describe, expect, it, vi } from 'vitest';
import { DefinitionSession, savedPromptEditor } from './definitionSession.ts';
import { DefinitionsState } from './definitionsState.ts';
import {
  ATLAS,
  libraryDaemon,
  storedAgent,
  storedPreset,
  storedPrompt,
} from './library.fixtures.ts';

async function open(initial: Parameters<typeof libraryDaemon>[0]) {
  const daemon = libraryDaemon(initial);
  const definitions = new DefinitionsState(daemon);
  await definitions.loadAll([ATLAS]);
  const item = Object.values(definitions.items).flat()[0];
  if (item === undefined) throw new Error('no item');
  const onSaved = vi.fn();
  const session = new DefinitionSession(definitions, item, onSaved);
  await session.refresh();
  return { daemon, definitions, session, onSaved };
}

const fix = () => ({
  prompts: { [ATLAS]: [storedPrompt('fix', { body: 'Fix it', description: 'A bug' })] },
});
const reviewer = storedAgent('reviewer', {
  inline_prompt: 'Review it',
  icon: 'shield',
  command: 'claude --model x',
});

describe('DefinitionSession', () => {
  it('should save the text and the fields together, once', async () => {
    const { daemon, session, onSaved } = await open(fix());
    expect(session.editor.currentFile).toMatchObject({ name: 'fix.md', content: 'Fix it' });
    session.edit({ description: 'Any bug' });
    session.editor.updateContent('Fix it well');
    expect(session.isUnsaved).toBe(true);
    await session.save();
    expect(daemon.of('save_template')).toHaveLength(1);
    expect(daemon.prompts[ATLAS]).toMatchObject([{ body: 'Fix it well', description: 'Any bug' }]);
    expect(session.isUnsaved).toBe(false);
    expect(onSaved).toHaveBeenCalledOnce();
  });

  it('given only a field changed, should save it with the text as it was', async () => {
    const { daemon, session } = await open(fix());
    session.edit({ agent: 'codex' });
    await session.save();
    expect(daemon.prompts[ATLAS]).toMatchObject([{ body: 'Fix it', agent: 'codex' }]);
    expect(session.isUnsaved).toBe(false);
  });

  it('should send back what the page does not show', async () => {
    const { daemon, session } = await open({ agents: { [ATLAS]: [reviewer] } });
    session.edit({ tags: ['review'] });
    await session.save();
    expect(daemon.agents[ATLAS]).toEqual([{ ...reviewer, tags: ['review'] }]);
  });

  it('given a field put back, should have nothing to save', async () => {
    const { session } = await open(fix());
    session.edit({ description: 'Other' });
    session.edit({ description: 'A bug' });
    expect(session.isUnsaved).toBe(false);
  });

  it('given it changed since, should refuse until Overwrite', async () => {
    const { daemon, session } = await open(fix());
    session.editor.updateContent('Mine');
    session.edit({ description: 'Mine too' });
    daemon.prompts[ATLAS] = [storedPrompt('fix', { body: 'Theirs' })];
    await session.save();
    expect(session.editor.store.getState().saveConflict).toBe(true);
    expect(daemon.of('save_template')).toEqual([]);
    await session.editor.requestOverwrite();
    expect(daemon.prompts[ATLAS]).toMatchObject([{ body: 'Mine', description: 'Mine too' }]);
    expect(session.isUnsaved).toBe(false);
  });

  it('given it changed since, should give up the fields and the text for Reload', async () => {
    const { daemon, session } = await open(fix());
    session.edit({ description: 'Mine' });
    daemon.prompts[ATLAS] = [storedPrompt('fix', { body: 'Theirs', description: 'Theirs' })];
    await session.save();
    await session.editor.reloadFile();
    expect(session.editor.currentFile?.content).toBe('Theirs');
    expect(session.draft).toMatchObject({ description: 'Theirs' });
    expect(session.isUnsaved).toBe(false);
  });

  it('given an edit while a save is in flight, should keep it unsaved', async () => {
    const { daemon, session } = await open(fix());
    session.edit({ description: 'First' });
    let finish = () => {};
    daemon.intercept = (request) =>
      request.type === 'save_template'
        ? new Promise((resolve) => {
            finish = () => {
              resolve({ type: 'ok' });
            };
          })
        : undefined;
    const saving = session.save();
    await vi.waitFor(() => {
      expect(daemon.of('save_template')).toHaveLength(1);
    });
    session.edit({ description: 'Second' });
    session.editor.updateContent('Typed since');
    finish();
    await saving;
    expect(session.draft).toMatchObject({ description: 'Second' });
    expect(session.editor.currentFile?.content).toBe('Typed since');
    expect(session.isUnsaved).toBe(true);
  });

  it('given it is shown again, should read a change made elsewhere, but never over unsaved edits', async () => {
    const { daemon, session } = await open(fix());
    daemon.prompts[ATLAS] = [storedPrompt('fix', { body: 'Theirs' })];
    await session.refresh();
    expect(session.editor.currentFile?.content).toBe('Theirs');
    session.edit({ description: 'Mine' });
    daemon.prompts[ATLAS] = [storedPrompt('fix', { body: 'Later' })];
    await session.refresh();
    expect(session.editor.currentFile?.content).toBe('Theirs');
  });

  it('given the daemon refuses, should say why and keep the edits', async () => {
    const { daemon, session } = await open(fix());
    session.editor.updateContent('Mine');
    daemon.intercept = (request) =>
      request.type === 'save_template'
        ? Promise.resolve({ type: 'error', code: 'IO', message: 'disk full' })
        : undefined;
    await session.save();
    expect(session.editor.store.getState().saveError).toBe('Save failed: disk full');
    expect(session.isUnsaved).toBe(true);
  });

  it('given a trigger that misses something, should not save', async () => {
    const { daemon, session } = await open({ presets: { [ATLAS]: [storedPreset('loop')] } });
    const { draft } = session;
    if (draft.kind !== 'preset') throw new Error('not a preset');
    session.edit({ triggers: draft.triggers.map((trigger) => ({ ...trigger, draft: null })) });
    await session.save();
    expect(daemon.of('save_trigger_preset')).toEqual([]);
    expect(session.isUnsaved).toBe(true);
  });
});

describe('savedPromptEditor', () => {
  it('should show the saved text, read-only', async () => {
    const { definitions } = await open(fix());
    const [prompt] = definitions.items.prompt;
    if (prompt === undefined) throw new Error('no prompt');
    const editor = savedPromptEditor(definitions, prompt);
    await vi.waitFor(() => {
      expect(editor.currentFile).toMatchObject({ content: 'Fix it', isReadOnly: true });
    });
  });
});
