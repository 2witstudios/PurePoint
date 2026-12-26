import { describe, expect, it } from 'vitest';
import type { AgentDefInfo, SwarmDefInfo, TemplateInfo, TriggerPreset } from '../protocol';
import { triggerDraft } from './agentChatTriggers.ts';
import {
  agentDefinition,
  definitionReach,
  definitionText,
  duplicateName,
  isComplete,
  isNameTaken,
  matchesQuery,
  newDefinition,
  parseTags,
  presetDefinition,
  promptNamed,
  promptsFor,
  promptTextVariables,
  projectNameOf,
  savedPrompt,
  saveRequest,
  scopeBadge,
  swarmDefinition,
  withDefinitionText,
} from './library.ts';

const ATLAS = 'C:\\code\\atlas';
const HARBOR = '/code/harbor';

const template = (name: string, source: string): TemplateInfo => ({
  name,
  source,
  description: 'Code review',
  agent: 'claude',
  variables: ['BRANCH'],
});
const agent: AgentDefInfo = {
  name: 'reviewer',
  agent_type: 'claude',
  template: 'review',
  inline_prompt: 'my own words',
  tags: ['review'],
  scope: 'local',
  available_in_command_dialog: true,
  icon: 'shield',
  role: 'reviewer',
  command: 'claude --model x',
};
const swarm: SwarmDefInfo = {
  name: 'pair',
  worktree_count: 3,
  worktree_template: 'feature',
  roster: [{ agent_def: 'reviewer', role: 'review' }],
  include_terminal: true,
  scope: 'global',
};
const preset: TriggerPreset = {
  name: 'green',
  scope: 'local',
  description: 'Checks run',
  error: null,
  triggers: [
    {
      event: 'turn_finished',
      action: {
        kind: 'run',
        command: 'npm test',
        expect_exit: 3,
        on_fail: { prompt: 'fix', variables: { WHAT: 'tests' } },
      },
      repeat: 'until_passes',
      limit: 5,
    },
  ],
};

describe('library items', () => {
  it('given the same name twice in projects, in every project and in another section, should be four items', () => {
    const ids = [
      agentDefinition({ ...agent, name: 'review' }, ATLAS),
      savedPrompt(template('review', 'local'), ATLAS),
      savedPrompt(template('review', 'local'), HARBOR),
      savedPrompt(template('review', 'global'), HARBOR),
    ].map(({ id }) => id);
    expect(new Set(ids).size).toBe(4);
  });

  it('given an item of every project, should keep the project it was listed for', () => {
    const item = savedPrompt(template('review', 'global'), HARBOR);
    expect([item.projectRoot, item.root]).toEqual([null, HARBOR]);
    expect(scopeBadge(item)).toBe('Global');
    expect(scopeBadge(savedPrompt(template('review', 'local'), ATLAS))).toBe('atlas');
  });

  it('given a save, should send back every value unchanged, also those the page does not show', () => {
    expect(saveRequest(agentDefinition(agent, ATLAS))).toEqual({
      type: 'save_agent_def',
      project_root: ATLAS,
      ...agent,
    });
    expect(saveRequest(swarmDefinition(swarm, ATLAS))).toEqual({
      type: 'save_swarm_def',
      project_root: ATLAS,
      ...swarm,
      roster: [{ agent_def: 'reviewer', role: 'review', quantity: 1 }],
    });
    const { name, scope, description, triggers } = preset;
    expect(saveRequest(presetDefinition(preset, ATLAS))).toEqual({
      type: 'save_trigger_preset',
      project_root: ATLAS,
      ...{ name, scope, description, triggers },
    });
    expect(
      saveRequest(savedPrompt({ ...template('review', 'global'), body: 'Do it' }, ATLAS)),
    ).toEqual({
      type: 'save_template',
      project_root: ATLAS,
      name: 'review',
      scope: 'global',
      description: 'Code review',
      agent: 'claude',
      body: 'Do it',
      command: null,
    });
  });

  it('given a stored trigger, its form should give the same trigger back', () => {
    const [trigger] = presetDefinition(preset, ATLAS).triggers;
    if (trigger === undefined) throw new Error('no trigger');
    expect(triggerDraft(trigger.form, [{ name: 'fix', variables: ['WHAT'] }])).toEqual(
      preset.triggers[0],
    );
    // The prompt it names isn't listed: its variables are kept.
    expect(triggerDraft({ ...trigger.form, limit: 7 }, [])).toEqual({
      ...preset.triggers[0],
      limit: 7,
    });
  });

  it('given a preset with an unfinished trigger, or none, should not be complete', () => {
    const item = newDefinition('preset', 'p', 'global', ATLAS);
    if (item.kind !== 'preset') throw new Error('not a preset');
    expect(isComplete(item)).toBe(true);
    expect(isComplete({ ...item, triggers: [] })).toBe(false);
    expect(
      isComplete({ ...item, triggers: item.triggers.map((t) => ({ ...t, draft: null })) }),
    ).toBe(false);
    expect(isComplete(newDefinition('swarm', 'p', 'global', ATLAS))).toBe(true);
  });

  it('given new text, should put it in a prompt or in an agent of its own', () => {
    const prompt = withDefinitionText(newDefinition('prompt', 'a', 'local', ATLAS), 'Hello');
    expect(definitionText(prompt)).toBe('Hello');
    const own = agentDefinition(agent, ATLAS);
    expect(withDefinitionText(own, 'my own words')).toBe(own);
    expect(withDefinitionText(own, '')).toMatchObject({ inlinePrompt: null });
  });

  it('should say who each is for', () => {
    expect(definitionReach(savedPrompt(template('review', 'local'), ATLAS))).toBe(
      'Saved prompt for atlas',
    );
    expect(definitionReach(agentDefinition(agent, HARBOR))).toBe('Agent for harbor');
    expect(definitionReach(swarmDefinition(swarm, ATLAS))).toBe('Swarm for every project');
    expect(definitionReach(presetDefinition(preset, ATLAS))).toBe('Trigger preset for atlas');
  });
});

describe('library words and rules', () => {
  it('should find the variables of a text once each, in order', () => {
    expect(promptTextVariables('{{ISSUE}} on {{ BRANCH }}, {{ISSUE}} {{}} {not}')).toEqual([
      'ISSUE',
      'BRANCH',
    ]);
  });

  it('should find names and descriptions ignoring case', () => {
    expect(matchesQuery(' REV ', 'review', '')).toBe(true);
    expect(matchesQuery('branch', 'review', 'Look at a Branch')).toBe(true);
    expect(matchesQuery('swarm', 'review', '')).toBe(false);
    expect(matchesQuery('  ', 'review')).toBe(true);
  });

  it('should refuse a taken name where the item would go', () => {
    const items = [
      savedPrompt(template('a', 'local'), ATLAS),
      savedPrompt(template('b', 'global'), ATLAS),
    ];
    expect(isNameTaken(items, 'a', ATLAS)).toBe(true);
    expect(isNameTaken(items, 'a', HARBOR)).toBe(false);
    // A project may have its own item of a name every project has, not the other way round.
    expect(isNameTaken(items, 'b', ATLAS)).toBe(false);
    expect(isNameTaken(items, 'a', null)).toBe(true);
    // A file system may take the two for one file.
    expect(isNameTaken(items, 'A', ATLAS)).toBe(true);
  });

  it('should resolve a saved prompt to the project’s own, then every project’s', () => {
    const own = savedPrompt(template('fix', 'local'), ATLAS);
    const other = savedPrompt(template('fix', 'local'), HARBOR);
    const all = savedPrompt(template('fix', 'global'), HARBOR);
    expect(promptNamed([other, all, own], 'fix', ATLAS)).toBe(own);
    expect(promptNamed([other, all, own], 'fix', null)).toBe(all);
    expect(promptNamed([other], 'fix', ATLAS)).toBeNull();
    expect(promptsFor([other, all, own], ATLAS)).toEqual([own]);
    expect(promptsFor([other, all, own], null)).toEqual([all]);
  });

  it('should name a duplicate with a free name', () => {
    expect(duplicateName('review', [])).toBe('review-copy');
    expect(duplicateName('review', ['Review-Copy'])).toBe('review-copy-2');
  });

  it('should split tags on commas, and name a project by its folder', () => {
    expect(parseTags(' a, ,b ,')).toEqual(['a', 'b']);
    expect([projectNameOf(ATLAS), projectNameOf(HARBOR)]).toEqual(['atlas', 'harbor']);
  });
});
