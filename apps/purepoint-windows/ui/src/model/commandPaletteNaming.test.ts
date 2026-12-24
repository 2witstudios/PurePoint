// Port of apps/purepoint-macos/purepoint-macosTests/CommandPaletteNamingTests.swift (WIN-6.6).
//
// Each title keeps the Swift test function name. The Mac drives `CommandPaletteViewController`
// through its AppKit fields; these drive the same flow through `CommandPaletteFlow`, with
// `isNameFieldVisible` / `isPromptFieldVisible` standing in for the fields' `isHidden`.
import { describe, expect, it } from 'vitest';
import { CODEX, WORKTREE, allVariants, variantsWithWorktree } from './agentVariant';
import {
  type CommandPaletteItem,
  type CommandPaletteResult,
  FILES_ITEM,
  agentDefItem,
  builtInItem,
  buildItems,
  displayName,
  swarmItem,
} from './commandPalette';
import { agentDef, swarmDef } from './commandPaletteFixtures';
import { CommandPaletteFlow } from './commandPaletteFlow';

function flow(): { vc: CommandPaletteFlow; results: CommandPaletteResult[] } {
  const vc = new CommandPaletteFlow();
  const results: CommandPaletteResult[] = [];
  vc.onSelect = (result) => {
    results.push(result);
  };
  return { vc, results };
}

describe('CommandPaletteNamingTests', () => {
  it('individualLaunchesGoStraightToThePromptAndPreserveDrafts', () => {
    const items: CommandPaletteItem[] = [
      ...allVariants().map(builtInItem),
      agentDefItem(agentDef('custom', { command: 'my-command' })),
    ];
    for (const item of items) {
      const { vc, results } = flow();
      vc.selectItem(item);
      expect(vc.isNameFieldVisible).toBe(false);
      expect(vc.isPromptFieldVisible).toBe(true);
      vc.prompt = 'Investigate login';
      vc.handleEscape();
      expect(vc.phase.kind).toBe('selection');
      expect(results).toEqual([]);
      vc.selectItem(item);
      expect(vc.prompt).toBe('Investigate login');
      vc.submitPrompt();
      expect(results).toHaveLength(1);
      const result = results[0];
      if (result?.kind !== 'spawnBuiltIn' && result?.kind !== 'spawnAgentDef') {
        throw new Error('Expected individual launch');
      }
      expect(result.prompt).toBe('Investigate login');
    }
  });

  it('inlinePromptLaunchesAtOnce', () => {
    const { vc, results } = flow();
    const def = agentDef('review', { inline_prompt: 'Review changes' });
    vc.selectItem(agentDefItem(def));
    expect(results).toEqual([{ kind: 'spawnAgentDef', def, prompt: null }]);
  });

  it('anEmptyPromptLaunchesAndAWorktreeAsksForItsName', () => {
    const { vc, results } = flow();
    let dismissals = 0;
    vc.onDismiss = () => {
      dismissals += 1;
    };
    vc.selectItem(builtInItem(CODEX));
    expect(vc.isNameFieldVisible).toBe(false);
    vc.submitPrompt();
    const first = results[0];
    if (first?.kind !== 'spawnBuiltIn') throw new Error('Expected built-in launch');
    expect(first.prompt).toBeNull();
    results.length = 0;
    vc.selectItem(builtInItem(WORKTREE));
    expect(vc.isNameFieldVisible).toBe(true);
    expect(vc.isPromptFieldVisible).toBe(false);
    vc.handleEscape();
    vc.handleEscape();
    expect(dismissals).toBe(1);
    expect(results).toEqual([]);
    vc.selectItem(FILES_ITEM);
    vc.selectItem(swarmItem(swarmDef('team')));
    expect(results).toHaveLength(2);
  });

  /** The palette offered while a worktree is selected. */
  function nestedPalette(): CommandPaletteItem[] {
    return buildItems({
      builtInVariants: variantsWithWorktree(),
      agents: [],
      swarms: [],
      worktreeSubtitle: 'Create in PurePoint',
      childWorktreeSubtitle: 'Create under pu/integration',
    });
  }

  function worktreeRow(named: string): CommandPaletteItem {
    const item = nestedPalette().find((candidate) => displayName(candidate) === named);
    if (item === undefined) throw new Error(`Expected the ${named} row`);
    return item;
  }

  it('choosingWorktreeInsideAWorktreeCreatesItAtTheProjectLevel', () => {
    const { vc, results } = flow();

    vc.selectItem(worktreeRow('Worktree'));
    expect([vc.isNameFieldVisible, vc.isPromptFieldVisible]).toEqual([true, false]);
    vc.name = 'slice';
    vc.enterName();

    // Wherever the selection is, Worktree never nests: creating several in a row keeps siblings.
    expect(results).toEqual([{ kind: 'createWorktree', name: 'slice', nested: false }]);
  });

  it('choosingChildWorktreeNamesItUnderTheSelectedWorktree', () => {
    const { vc, results } = flow();

    vc.selectItem(worktreeRow('Child Worktree'));
    expect([vc.isNameFieldVisible, vc.isPromptFieldVisible]).toEqual([true, false]);
    vc.name = 'slice';
    vc.enterName();

    expect(results).toEqual([{ kind: 'createWorktree', name: 'slice', nested: true }]);
  });
});
