import { describe, expect, it } from 'vitest';
import type { RoleInfo } from '../protocol';
import { CLAUDE, TERMINAL, WORKTREE } from './agentVariant.ts';
import { agentDefItem, builtInItem, swarmItem } from './commandPalette.ts';
import { CommandPaletteFlow } from './commandPaletteFlow.ts';
import { agentDef, swarmDef } from './commandPaletteFixtures.ts';
import { roleNote, roleReview, rolesAreOffered, startsInRole } from './roles.ts';

export function roleInfo(name: string, more: Partial<RoleInfo> = {}): RoleInfo {
  return {
    name,
    place: 'project',
    approved: true,
    digest: `digest-${name}`,
    content: 'permissions: [read]\n',
    role: { description: 'Reads code.', permissions: ['read'], commands: ['git status'] },
    ...more,
  };
}

describe('the role an item starts in', () => {
  it('is Full unless a definition says another, and nothing for what is no agent', () => {
    expect(startsInRole(builtInItem(CLAUDE))).toEqual({ agent: 'claude', role: 'full' });
    expect(startsInRole(agentDefItem(agentDef('a', { role: 'reviewer' })))).toEqual({
      agent: 'claude',
      role: 'reviewer',
    });
    for (const item of [
      builtInItem(TERMINAL),
      builtInItem(WORKTREE),
      agentDefItem(agentDef('t', { agent_type: 'terminal' })),
      agentDefItem(agentDef('c', { command: 'npm test' })),
      swarmItem(swarmDef('s')),
    ]) {
      expect(startsInRole(item)).toBeNull();
    }
    // Never left out, which would start it in Full.
    const named = agentDefItem(agentDef('n', { command: 'npm test', role: 'reviewer' }));
    expect(startsInRole(named)?.role).toBe('reviewer');
  });

  it("goes with what starts, also for an agent that isn't asked about", () => {
    const flow = new CommandPaletteFlow();
    const results: unknown[] = [];
    flow.onSelect = (result) => results.push('role' in result ? result.role : null);
    flow.selectItem(builtInItem(CLAUDE));
    flow.submitPrompt();
    flow.role = 'reviewer';
    flow.submitPrompt();
    flow.selectItem(agentDefItem(agentDef('a', { inline_prompt: 'Go', role: 'tester' })));
    expect(results).toEqual([null, 'reviewer', 'tester']);
  });
});

describe('the note under a role', () => {
  const note = (role: RoleInfo | undefined, agent = 'claude') => roleNote('reviewer', role, agent);

  it('says what holds the agent to it', () => {
    expect(roleNote('full', undefined, 'codex')).toBeNull();
    expect(note(roleInfo('reviewer'))).toEqual({
      text: "Reads code. It has none of your own tools. Held to it by PurePoint's checks, not by a sandbox.",
      blocks: false,
    });
    const tools = roleInfo('reviewer', {
      role: { description: '', permissions: ['read'], commands: [], tools: ['linear', 'desk'] },
    });
    expect(note(tools)?.text).toMatch(/^Of your own tools it has linear, desk\. Held to it/);
    const free = roleInfo('reviewer', { role: { description: '', permissions: ['read'] } });
    expect(note(free, 'codex')?.text).toContain('not its own shell');
  });

  it('keeps an agent from starting in one it cannot have', () => {
    for (const [role, agent, says] of [
      [undefined, 'claude', 'no role'],
      [roleInfo('reviewer', { problem: 'no\u202ework' }), 'claude', 'no\\u{202e}work'],
      [roleInfo('reviewer'), 'codex', 'only Claude'],
      [roleInfo('reviewer', { approved: false }), 'claude', 'Nobody has approved'],
      [roleInfo('reviewer', { approved: false, approved_before: '' }), 'claude', 'changed since'],
    ] as const) {
      const said = note(role, agent);
      expect(said?.blocks).toBe(true);
      expect(said?.text).toContain(says);
    }
  });
});

describe('what there is to approve', () => {
  const review = (content: string, before?: string) =>
    roleReview(
      roleInfo('r', { content, ...(before === undefined ? {} : { approved_before: before }) }),
    ).map(({ kind, text }) => `${kind} ${text}`);

  it('is the whole file of a new role', () => {
    expect(review('a: 1\nb: 2\n')).toEqual(['same a: 1', 'same b: 2']);
  });

  it('is what changed, with the lines around it', () => {
    const before = 'p: 1\nc:\n- a\n- b\n- c\n- d\n- e\n';
    expect(review('p: 2\nc:\n- a\n- b\n- c\n- push\n- d\n- e\n', before)).toEqual([
      'removed p: 1',
      'added p: 2',
      'same c:',
      'same - a',
      'same - b',
      'same - c',
      'added - push',
      'same - d',
      'same - e',
    ]);
    expect(review('0\n1\n2\n3\n4\n5\n6\n7\n9\n', '0\n1\n2\n3\n4\n5\n6\n7\n8\n')).toEqual([
      'gap ',
      'same 6',
      'same 7',
      'removed 8',
      'added 9',
    ]);
    expect(review('a\na\n', 'a\n')).toEqual(['same a', 'added a']);
    expect(review('', 'a\n')).toEqual(['removed a']);
    const long = (word: string) => `${word}\n`.repeat(3000);
    expect(review(long('b'), long('a'))).toHaveLength(6000);
  });

  it('writes out what would not show', () => {
    expect(review('a\u202eb\u200b\tc\u001b[2K\n')).toEqual([
      'same a\\u{202e}b\\u{200b}\tc\\u{1b}[2K',
    ]);
  });
});

it('is asked for in the palette only where there is a role of one’s own', () => {
  const role = (name: string, place: RoleInfo['place']): RoleInfo => ({
    name,
    place,
    approved: true,
    digest: name,
    content: '',
  });
  const builtIn = [role('full', 'built_in'), role('reviewer', 'built_in')];
  expect(rolesAreOffered(builtIn, 'full', 'full')).toBe(false);
  expect(rolesAreOffered(builtIn, 'reviewer', 'full')).toBe(true);
  expect(rolesAreOffered(builtIn, 'full', 'lead')).toBe(true);
  expect(rolesAreOffered([...builtIn, role('lead', 'project')], 'full', 'full')).toBe(true);
  expect(rolesAreOffered([...builtIn, role('lead', 'machine')], 'full', 'full')).toBe(true);
});
