import { describe, expect, it } from 'vitest';
import type { FileChange, Item } from '../protocol';
import {
  activityRow,
  activitySummary,
  activitySummaryParts,
  diffPreview,
  fileName,
  lineCountLabels,
  diffRowCounts,
  diffRows,
  fileChangeVerb,
  isInlineActivity,
  isWelcome,
  latestPlan,
  relativeToRoot,
  runningClock,
  subagentDuration,
  subagentReply,
  subagentTitle,
  thoughtLabel,
  transcriptSections,
} from './agentChatTranscript.ts';

const read = (id: string, path: string, output = '', extra: Partial<Item> = {}): Item =>
  ({
    id,
    status: 'completed',
    type: 'tool',
    name: 'Read',
    category: 'read',
    title: path,
    input: '',
    output,
    ...extra,
  }) as Item;
const search = (id: string, pattern: string, output = ''): Item => ({
  id,
  status: 'completed',
  type: 'tool',
  name: 'Grep',
  category: 'search',
  title: pattern,
  input: '',
  output,
});
const command = (id: string, text: string, extra: Partial<Item> = {}): Item =>
  ({
    id,
    status: 'completed',
    type: 'command',
    command: text,
    output: '',
    exit_code: 0,
    ...extra,
  }) as Item;
const text = (id: string, body: string, extra: Partial<Item> = {}): Item =>
  ({ id, status: 'completed', type: 'assistant_message', text: body, ...extra }) as Item;
const user = (id: string, body: string): Item => ({
  id,
  status: 'completed',
  type: 'user_message',
  text: body,
});
const thinking = (id: string, extra: Partial<Item> = {}): Item =>
  ({ id, status: 'completed', type: 'reasoning', text: '', ...extra }) as Item;

describe('activitySummary', () => {
  it('given a thought before completed tools should include its duration in order', () => {
    expect(
      activitySummary([
        thinking('r', { started_at_ms: 1000, ended_at_ms: 9000 }),
        read('1', 'a'),
        read('2', 'b'),
        read('3', 'c'),
        read('4', 'd'),
        search('5', 'q'),
        search('6', 'q'),
      ]),
    ).toBe('Thought 8s, read 4 files, searched 2');
  });

  it('given edits and a failure should color only the line counts and failure count', () => {
    const changes: Item = {
      id: 'f',
      type: 'file_change',
      status: 'completed',
      changes: [
        { path: 'a', kind: 'modify', diff: '+one\n+two' },
        { path: 'b', kind: 'modify', diff: '-three' },
        { path: 'c', kind: 'modify', diff: '+four' },
      ],
    };
    const items = [changes, command('1', 'npm test'), command('2', 'npm test', { exit_code: 1 })];
    expect(activitySummary(items)).toBe('Edited 3 files +3 −1, ran 2, 1 failed');
    expect(
      activitySummaryParts(items)
        .filter((part) => part.tone)
        .map((part) => [part.text, part.tone]),
    ).toEqual([
      ['+3', 'add'],
      ['−1', 'remove'],
      ['1 failed', 'error'],
    ]);
    expect(
      lineCountLabels(2, 0)
        .map((part) => part.text)
        .join(''),
    ).toBe(' +2');
    expect(fileName('C:\\repo\\agentChat.css')).toBe('agentChat.css');
  });

  it('given reads, searches and a command should count them in order of first appearance', () => {
    const items = [
      read('1', 'a.swift'),
      read('2', 'b.swift'),
      search('3', 'PROTOCOL_VERSION'),
      search('4', 'ensureDaemon('),
      read('5', 'daemon.log'),
      command('6', 'pu health'),
    ];
    expect(activitySummary(items)).toBe('Read 3 files, searched 2, ran 1');
  });

  it('given one file and a failure should use the singular and append the failures', () => {
    expect(activitySummary([read('1', 'a'), command('2', 'cargo test', { exit_code: 1 })])).toBe(
      'Read 1 file, ran 1, 1 failed',
    );
  });

  it('given a search first should capitalise it, and count web searches and other tools', () => {
    const web: Item = { id: 'w', status: 'completed', type: 'web_search', query: 'q', results: [] };
    const tool: Item = {
      id: 't',
      status: 'completed',
      type: 'tool',
      name: 'mcp__linear__list',
      category: 'other',
      title: '',
      input: '',
      output: '',
    };
    expect(activitySummary([search('s', 'x'), web, tool, { ...tool, id: 't2' }])).toBe(
      'Searched 1, searched the web 1, used 2 tools',
    );
  });
});

describe('activityRow', () => {
  it('given a read inside the project should show its relative path and line count', () => {
    expect(activityRow(read('1', '/repo/Services/Daemon.swift', 'a\nb\nc\n'), '/repo')).toEqual({
      id: '1',
      kind: 'read',
      verb: 'Read',
      target: 'Services/Daemon.swift',
      meta: '3 lines',
      failed: false,
    });
  });

  it('given a finished search should count its matches', () => {
    expect(activityRow(search('1', 'TODO', 'a.rs:1\nb.rs:2\n\n'))?.meta).toBe('2 matches');
    expect(activityRow(search('1', 'TODO', 'a.rs:1'))?.meta).toBe('1 match');
  });

  it('given a command that exited non-zero should show the exit code', () => {
    const row = activityRow(command('1', 'cargo test', { exit_code: 101 }));
    expect(row?.verb).toBe('Ran');
    expect(row?.meta).toBe('exit 101');
    expect(row?.failed).toBe(true);
  });

  it('given a failed tool should say failed', () => {
    expect(activityRow(read('1', 'gone.txt', '', { status: 'failed' }))?.meta).toBe('failed');
  });

  it('given a web search and another tool should use their verbs', () => {
    const web: Item = {
      id: 'w',
      status: 'completed',
      type: 'web_search',
      query: 'tauri',
      results: [],
    };
    expect(activityRow(web)).toMatchObject({ verb: 'Searched web', target: 'tauri' });
    const tool: Item = {
      id: 't',
      status: 'completed',
      type: 'tool',
      name: 'TodoWrite',
      category: 'other',
      title: 'Update plan',
      input: '',
      output: '',
    };
    expect(activityRow(tool)).toMatchObject({ verb: 'Used', target: 'Update plan' });
  });
});

describe('relativeToRoot', () => {
  it('given Windows paths should compare without case and slash differences', () => {
    expect(relativeToRoot('C:\\Repo\\src\\main.rs', 'c:\\repo')).toBe('src/main.rs');
    expect(relativeToRoot('/elsewhere/x', '/repo')).toBe('/elsewhere/x');
    expect(relativeToRoot('src/x', null)).toBe('src/x');
  });
});

describe('thoughtLabel', () => {
  it('given reasoning should say Thinking while it runs and Thought with its duration once ended', () => {
    expect(thoughtLabel(thinking('r', { status: 'running', started_at_ms: 1 }))).toBe('Thinking');
    expect(thoughtLabel(thinking('r', { started_at_ms: 1_000, ended_at_ms: 13_000 }))).toBe(
      'Thought 12s',
    );
    expect(thoughtLabel(thinking('r'))).toBe('Thought');
  });
});

describe('runningClock', () => {
  it('given a running command should tick from its daemon start', () => {
    expect(runningClock(command('c', 'x', { status: 'running', started_at_ms: 0 }), 14_200)).toBe(
      '0:14',
    );
    expect(runningClock(command('c', 'x', { status: 'running' }), 14_200)).toBeNull();
  });
});

describe('transcriptSections', () => {
  it('given a turn should show the bubble, then one section with grouped thought and tools, text and live line', () => {
    const items = [
      user('u', 'Fix it'),
      thinking('r', { turn_id: 't', started_at_ms: 0 }),
      read('1', 'a', '', { turn_id: 't' }),
      search('2', 'b'),
      text('a', 'Found it.', { turn_id: 't' }),
      command('c', 'cargo test', { turn_id: 't', status: 'running' }),
    ];
    const sections = transcriptSections(items);
    expect(sections.map((s) => s.kind)).toEqual(['user', 'agent']);
    const agent = sections[1];
    expect(agent?.kind === 'agent' && agent.blocks.map((b) => b.kind)).toEqual([
      'activity',
      'text',
      'running',
    ]);
  });

  it('given reasoning between tool calls should keep one group with the thought in transcript order', () => {
    const sections = transcriptSections([
      read('1', 'a'),
      thinking('r', { started_at_ms: 0, ended_at_ms: 1000 }),
      read('2', 'b'),
      thinking('s', { started_at_ms: 4, ended_at_ms: 5, text: 'Checking the model' }),
      text('t', 'done'),
    ]);
    const agent = sections[0];
    expect(agent?.kind === 'agent' && agent.blocks.map((b) => b.kind)).toEqual([
      'activity',
      'text',
    ]);
    const group = agent?.kind === 'agent' ? agent.blocks[0] : undefined;
    expect(group?.kind === 'activity' && group.items.map((i) => i.id)).toEqual([
      '1',
      'r',
      '2',
      's',
    ]);
  });

  it('given thirteen empty millisecond thoughts should keep the visible transcript intact', () => {
    const noise = Array.from({ length: 13 }, (_, index) =>
      thinking(`empty-${String(index)}`, {
        turn_id: 'other',
        started_at_ms: 0,
        ended_at_ms: index % 4,
      }),
    );
    const first = read('read', 'sample.txt', 'first line\nsecond line', { turn_id: 't' });
    const second = command('test', 'npm test', { turn_id: 't', exit_code: 1 });
    const reply = text('reply', 'Done', { turn_id: 't' });
    const prompt = user('user', 'Check the sample');
    const notice: Item = {
      id: 'notice',
      type: 'notice',
      status: 'completed',
      level: 'error',
      text: 'Command failed',
    };
    expect(
      transcriptSections([
        prompt,
        ...noise.slice(0, 4),
        first,
        ...noise.slice(4, 9),
        second,
        ...noise.slice(9),
        reply,
        notice,
      ]),
    ).toEqual([
      { kind: 'user', item: prompt },
      {
        kind: 'agent',
        id: first.id,
        blocks: [
          { kind: 'activity', id: first.id, items: [first, second] },
          { kind: 'text', item: reply },
        ],
      },
      { kind: 'notice', item: notice },
    ]);
    expect(transcriptSections(noise)).toEqual([]);
    expect(isWelcome(noise, 0)).toBe(true);
    expect(isWelcome(noise, 1)).toBe(false);
    expect(isWelcome([...noise, prompt], 0)).toBe(false);
  });

  it('given whitespace or missing or reversed times should hide completed textless thoughts', () => {
    const hidden = [
      thinking('short', { text: ' \n\t', started_at_ms: 0, ended_at_ms: 999 }),
      thinking('start-only', { started_at_ms: 0 }),
      thinking('end-only', { ended_at_ms: 1000 }),
      thinking('no-time'),
      thinking('reversed', { started_at_ms: 2000, ended_at_ms: 0 }),
    ];
    const running = thinking('thinking', { status: 'running', started_at_ms: 0 });
    expect(hidden.filter(isInlineActivity)).toEqual([]);
    expect(transcriptSections([...hidden, running])).toEqual([
      { kind: 'agent', id: running.id, blocks: [{ kind: 'running', item: running }] },
    ]);
  });

  it('given a file change between tools should include it in the same group', () => {
    const change: Item = {
      id: 'f',
      status: 'completed',
      type: 'file_change',
      changes: [{ path: 'a', kind: 'modify', diff: '+x' }],
    };
    const sections = transcriptSections([read('1', 'a'), change, command('2', 'ls')]);
    const agent = sections[0];
    const group = agent?.kind === 'agent' ? agent.blocks[0] : undefined;
    expect(group?.kind === 'activity' && group.items.map((i) => i.id)).toEqual(['1', 'f', '2']);
  });

  it('given a running command that ended should fold into the group', () => {
    const sections = transcriptSections([read('1', 'a'), command('2', 'ls')]);
    const agent = sections[0];
    expect(agent?.kind === 'agent' && agent.blocks.map((b) => b.kind)).toEqual(['activity']);
  });

  it('given items done under a subagent should show them only in its card', () => {
    const sub: Item = {
      id: 's',
      status: 'running',
      type: 'subagent',
      title: 'Map the chat UI',
      agent: 'explore',
    };
    const nested: Item = { ...sub, id: 'nested', parent_item_id: 's' };
    const sections = transcriptSections([
      sub,
      nested,
      read('1', 'a', '', { parent_item_id: nested.id }),
      thinking('empty', { parent_item_id: nested.id, started_at_ms: 0, ended_at_ms: 3 }),
      text('2', 'Mapped.', { parent_item_id: nested.id }),
    ]);
    expect(sections).toHaveLength(1);
    const agent = sections[0];
    const block = agent?.kind === 'agent' ? agent.blocks[0] : undefined;
    expect(block?.kind).toBe('subagent');
    expect(block?.kind === 'subagent' && block.childrenByParent.get('s')?.map((c) => c.id)).toEqual(
      [nested.id],
    );
    const nestedItems =
      block?.kind === 'subagent' ? block.childrenByParent.get(nested.id) : undefined;
    expect(nestedItems?.map((c) => c.id)).toEqual(['1', 'empty', '2']);
    expect(nestedItems?.filter(isInlineActivity).map((c) => c.id)).toEqual(['1']);
  });

  it('given compaction and a notice should give them their own lines and leave plans out', () => {
    const items: Item[] = [
      text('a', 'one'),
      { id: 'c', status: 'completed', type: 'compaction' },
      { id: 'n', status: 'completed', type: 'notice', level: 'info', text: 'Session restarted' },
      { id: 'p', status: 'completed', type: 'plan', entries: [{ text: 'x', status: 'pending' }] },
      text('b', 'two'),
    ];
    expect(transcriptSections(items).map((s) => s.kind)).toEqual([
      'agent',
      'compaction',
      'notice',
      'agent',
    ]);
  });

  it('given the agent speaking in a new turn with no message should start a new section', () => {
    const sections = transcriptSections([
      text('a', 'one', { turn_id: 't1' }),
      text('b', 'two', { turn_id: 't2' }),
    ]);
    expect(sections.map((s) => s.kind)).toEqual(['agent', 'agent']);
  });

  it('given empty assistant text should draw nothing for it', () => {
    expect(transcriptSections([text('a', '')])).toEqual([]);
  });
});

describe('isWelcome', () => {
  it('given no messages and no requests should show the welcome screen', () => {
    expect(isWelcome([], 0)).toBe(true);
    expect(isWelcome([user('u', 'hi')], 0)).toBe(false);
    expect(isWelcome([], 1)).toBe(false);
  });
});

describe('subagents', () => {
  const sub = (extra: Partial<Item> = {}) =>
    ({
      id: 's',
      status: 'completed',
      type: 'subagent',
      title: 'Map the chat UI',
      ...extra,
    }) as Extract<Item, { type: 'subagent' }>;

  it('given an agent type should title the line "{Type} agent, {title}"', () => {
    expect(subagentTitle(sub({ agent: 'explore' }))).toBe('Explore agent, map the chat UI');
    expect(subagentTitle(sub())).toBe('Map the chat UI');
    expect(subagentTitle(sub({ agent: 'Explore', title: 'HTTP routing' }))).toBe(
      'Explore agent, HTTP routing',
    );
  });

  it('given times should measure the subagent, freezing at the turn end if it never finished', () => {
    expect(subagentDuration(sub({ started_at_ms: 0, ended_at_ms: 134_000 }), undefined, 0)).toBe(
      '2m 14s',
    );
    const turn = {
      id: 't',
      status: 'completed' as const,
      acknowledged: true,
      started_at_ms: 0,
      ended_at_ms: 60_000,
    };
    expect(
      subagentDuration(sub({ status: 'running', started_at_ms: 0, turn_id: 't' }), turn, 500_000),
    ).toBe('1m');
  });

  it('given children should reply with the last assistant message', () => {
    expect(subagentReply([text('a', 'first'), read('r', 'x'), text('b', 'final')])).toBe('final');
    expect(subagentReply([read('r', 'x')])).toBeNull();
  });
});

describe('diffs', () => {
  const hunked: FileChange = {
    path: 'Services/DaemonLifecycle.swift',
    kind: 'modify',
    diff: '',
    hunks: [
      {
        old_start: 105,
        old_lines: 4,
        new_start: 105,
        new_lines: 5,
        lines: [' a', ' b', ' c', '-old', '+new1', '+new2', ' d'],
      },
    ],
  };

  it('given hunks should number added and context lines by the new file and removed by the old', () => {
    expect(diffRows(hunked)).toEqual([
      { kind: 'hunk', text: '@@ -105,4 +105,5 @@' },
      { kind: 'context', number: 105, text: 'a' },
      { kind: 'context', number: 106, text: 'b' },
      { kind: 'context', number: 107, text: 'c' },
      { kind: 'remove', number: 108, text: 'old' },
      { kind: 'add', number: 108, text: 'new1' },
      { kind: 'add', number: 109, text: 'new2' },
      { kind: 'context', number: 110, text: 'd' },
    ]);
  });

  it('given no hunks should show the removed and added lines without numbers', () => {
    expect(diffRows({ path: 'a', kind: 'modify', diff: ' same\n-old\n+new\n' })).toEqual([
      { kind: 'remove', number: null, text: 'old' },
      { kind: 'add', number: null, text: 'new' },
    ]);
  });

  it('given a large diff should bound the initial preview and expanded detail', () => {
    expect(diffPreview(diffRows(hunked), false)).toEqual(diffRows(hunked));
    const lines = Array.from({ length: 450 }, (_, i) => `+${String(i)}`).join('\n');
    const rows = diffRows({ path: 'a', kind: 'add', diff: lines });
    expect(diffPreview(rows, false)).toHaveLength(24);
    expect(diffPreview(rows, true)).toHaveLength(400);
  });

  it('given rows should count additions and removals', () => {
    expect(diffRowCounts(diffRows(hunked))).toEqual({ added: 2, removed: 1 });
  });

  it('given a change kind should name it Edited, Created or Deleted', () => {
    expect(fileChangeVerb(hunked)).toBe('Edited');
    expect(fileChangeVerb({ ...hunked, kind: 'add' })).toBe('Created');
    expect(fileChangeVerb({ ...hunked, kind: 'delete' })).toBe('Deleted');
  });
});

describe('latestPlan', () => {
  it('given plan items should take the newest with steps and count the done ones', () => {
    const plan = latestPlan([
      {
        id: 'p1',
        status: 'completed',
        type: 'plan',
        entries: [{ text: 'old', status: 'pending' }],
      },
      {
        id: 'p2',
        status: 'completed',
        type: 'plan',
        entries: [
          { text: 'Find why', status: 'completed' },
          { text: 'Run tests', status: 'in_progress' },
          { text: 'Open the PR', status: 'pending' },
        ],
      },
    ]);
    expect(plan).toEqual({
      done: 1,
      total: 3,
      steps: [
        { text: 'Find why', state: 'done' },
        { text: 'Run tests', state: 'active' },
        { text: 'Open the PR', state: 'todo' },
      ],
    });
    expect(latestPlan([])).toBeNull();
  });
});

describe('round-2 transcript items', () => {
  const hook = (id: string, exit: number, extra: Partial<Item> = {}): Item =>
    ({
      id,
      status: 'completed',
      type: 'hook',
      event: 'PreToolUse',
      name: 'Bash',
      output: 'ok',
      exit_code: exit,
      ...extra,
    }) as Item;
  const blocks = (items: Item[]) => {
    const section = transcriptSections(items)[0];
    return section?.kind === 'agent' ? section.blocks : [];
  };

  it('given a hook that exited 0 between tools should fold it into the activity group', () => {
    const result = blocks([read('r1', 'a.rs'), hook('h1', 0), read('r2', 'b.rs')]);
    expect(result).toHaveLength(1);
    expect(result[0]?.kind).toBe('activity');
    expect(activitySummary(result[0]?.kind === 'activity' ? result[0].items : [])).toBe(
      'Read 2 files',
    );
  });

  it('given only hooks in a group should summarize them as hooks', () => {
    expect(activitySummary([hook('h1', 0), hook('h2', 0)])).toBe('Ran 2 hooks');
  });

  it('given a blocking or running hook should give it its own line', () => {
    const result = blocks([
      read('r1', 'a.rs'),
      hook('h1', 2),
      hook('h2', 0, { status: 'running' }),
    ]);
    expect(result.map((block) => block.kind)).toEqual(['activity', 'hook', 'hook']);
  });

  it('given a denial, a turn diff, an image and a plan should give each its own block', () => {
    const items = [
      { id: 'd', status: 'completed', type: 'permission_denied', tool: 'Bash' },
      {
        id: 't',
        status: 'completed',
        type: 'turn_diff',
        changes: [{ path: 'a.rs', kind: 'modify', diff: '+a\n' }],
      },
      { id: 'e', status: 'completed', type: 'turn_diff', changes: [] },
      { id: 'i', status: 'completed', type: 'generated_image', path: '/x/a.png' },
      { id: 'p', status: 'completed', type: 'plan_proposal', text: '1. Read' },
    ] as Item[];
    expect(blocks(items).map((block) => block.kind)).toEqual([
      'denied',
      'turn_diff',
      'image',
      'plan_proposal',
    ]);
    expect(isWelcome(items, 0)).toBe(false);
  });

  it('given a hook under a subagent should count it as an inline step', () => {
    expect(isInlineActivity(hook('h', 0))).toBe(true);
  });
});

describe('question outcomes', () => {
  it('should keep an answered question as its own line where it happened', () => {
    const question: Item = {
      id: 'question:q1',
      turn_id: 't1',
      status: 'completed',
      type: 'question',
      title: 'Linear needs details',
      server: 'linear',
      outcome: 'declined',
    };
    const sections = transcriptSections([
      user('u1', 'file an issue'),
      read('r1', '/w/a.rs'),
      question,
      text('a1', 'Okay, skipping it.'),
    ]);
    const agent = sections[1];
    expect(agent?.kind === 'agent' ? agent.blocks.map((block) => block.kind) : []).toEqual([
      'activity',
      'question',
      'text',
    ]);
  });
});
