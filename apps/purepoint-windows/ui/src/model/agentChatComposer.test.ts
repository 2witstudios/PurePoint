import { describe, expect, it } from 'vitest';
import type { SessionCommand, TemplateInfo } from '../protocol';
import {
  CODEX_AFTER_TURN,
  applyComposerTrigger,
  chatComposerKeyAction,
  type ChatComposerKeyEvent,
  fileMenu,
  findComposerTrigger,
  insertCompletion,
  mentionRuns,
  mentionsInText,
  slashMenu,
} from './agentChatComposer.ts';

// The same cases as AgentChatComposerKeyTests / AgentChatTriggerTests in
// apps/shared/AgentChat/AgentChatTests.swift.
describe('chatComposerKeyAction', () => {
  const action = (
    key: string,
    modifiers: { shift?: boolean; alt?: boolean } = {},
    options: { composing?: boolean; menu?: boolean; canStop?: boolean } = {},
  ) => {
    const event: ChatComposerKeyEvent = {
      key,
      shiftKey: modifiers.shift ?? false,
      altKey: modifiers.alt ?? false,
      composing: options.composing ?? false,
      completionOpen: options.menu ?? false,
      canStop: options.canStop ?? false,
    };
    return chatComposerKeyAction(event).kind;
  };

  it('given Enter should send', () => {
    expect(action('Enter')).toBe('send');
  });

  it('given Shift or Alt with Enter should insert a newline', () => {
    expect(action('Enter', { shift: true })).toBe('insertNewline');
    expect(action('Enter', { alt: true })).toBe('insertNewline');
  });

  it('given an input method composing should leave every key to it', () => {
    for (const key of ['Enter', 'Tab', 'Escape', 'ArrowUp', 'ArrowDown', 'a']) {
      expect(action(key, {}, { composing: true })).toBe('passThrough');
      expect(action(key, {}, { composing: true, menu: true })).toBe('passThrough');
    }
  });

  it('given an open menu should take Enter, Tab, the arrows and Esc', () => {
    expect(action('Enter', {}, { menu: true })).toBe('acceptCompletion');
    expect(action('Tab', {}, { menu: true })).toBe('acceptCompletion');
    expect(
      chatComposerKeyAction({
        key: 'ArrowUp',
        shiftKey: false,
        altKey: false,
        composing: false,
        completionOpen: true,
      }),
    ).toEqual({ kind: 'moveCompletion', by: -1 });
    expect(
      chatComposerKeyAction({
        key: 'ArrowDown',
        shiftKey: false,
        altKey: false,
        composing: false,
        completionOpen: true,
      }),
    ).toEqual({ kind: 'moveCompletion', by: 1 });
    expect(action('Escape', {}, { menu: true })).toBe('dismissCompletion');
    expect(action('Enter', { shift: true }, { menu: true })).toBe('insertNewline');
    expect(action('a', {}, { menu: true })).toBe('passThrough');
  });

  it('given no menu should pass other keys through', () => {
    for (const key of ['Tab', 'Escape', 'ArrowUp', 'ArrowDown', 'a'])
      expect(action(key)).toBe('passThrough');
  });

  it('given Esc with Stop on offer should stop the agent', () => {
    expect(action('Escape', {}, { canStop: true })).toBe('stop');
    expect(action('Escape', {}, { canStop: true, menu: true })).toBe('dismissCompletion');
  });

  describe('Shift+Tab', () => {
    const backTab = (
      options: {
        menu?: boolean;
        canCycleMode?: boolean;
        escapeArmed?: boolean;
        ctrl?: boolean;
        alt?: boolean;
        composing?: boolean;
      } = {},
    ) =>
      chatComposerKeyAction({
        key: 'Tab',
        shiftKey: true,
        altKey: options.alt ?? false,
        ctrlKey: options.ctrl ?? false,
        composing: options.composing ?? false,
        completionOpen: options.menu ?? false,
        canCycleMode: options.canCycleMode ?? true,
        escapeArmed: options.escapeArmed ?? false,
      }).kind;

    it('given no menu open and a mode cycle should step the mode', () => {
      expect(backTab()).toBe('cycleMode');
    });

    it('given a / or @ menu open should do nothing', () => {
      expect(backTab({ menu: true })).toBe('ignore');
      expect(action('Tab', {}, { menu: true })).toBe('acceptCompletion');
    });

    it('given Esc just before should leave the composer', () => {
      expect(backTab({ escapeArmed: true })).toBe('leave');
      expect(backTab({ escapeArmed: true, canCycleMode: false })).toBe('leave');
    });

    it('given no cycle, Ctrl, Alt or an input method should move focus as usual', () => {
      expect(backTab({ canCycleMode: false })).toBe('passThrough');
      expect(backTab({ ctrl: true })).toBe('passThrough');
      expect(backTab({ alt: true })).toBe('passThrough');
      expect(backTab({ composing: true })).toBe('passThrough');
    });
  });
});

describe('insertCompletion', () => {
  it('replaces the partial range and puts the caret after the word', () => {
    expect(insertCompletion('hey @B', { start: 4, end: 6 }, '@Bob')).toEqual({
      text: 'hey @Bob',
      caret: 8,
    });
    expect(insertCompletion('/re tail', { start: 0, end: 3 }, '/review')).toEqual({
      text: '/review tail',
      caret: 7,
    });
  });
});

describe('findComposerTrigger', () => {
  const find = (text: string, cursor?: number) => findComposerTrigger(text, cursor ?? text.length);

  it('opens command completion at the start and skill completion later', () => {
    expect(find('/')).toEqual({ kind: 'command', query: '', range: { start: 0, end: 1 } });
    expect(find('/rev')?.query).toBe('rev');
    expect(find('/rev')?.kind).toBe('command');
    expect(find('see /')).toEqual({ kind: 'skill', query: '', range: { start: 4, end: 5 } });
    expect(find('see /rev')?.query).toBe('rev');
    expect(find('see /plugin:rev')?.query).toBe('plugin:rev');
    expect(find('see /rev,then')).toBeNull();
    expect(find('see\n/rev')?.kind).toBe('skill');
    expect(find('see /src/main.rs', 7)).toBeNull();
    expect(find('a/b')).toBeNull();
    expect(find('/review now')).toBeNull();
  });

  it('replaces an inline skill at the caret and preserves the surrounding text', () => {
    const draft = 'Use /revie, then /sim on the diff';
    const first = find(draft, 8);
    expect(first).not.toBeNull();
    if (first === null) return;
    const completed = applyComposerTrigger(first, '/review', draft);
    expect(completed).toEqual({ text: 'Use /review, then /sim on the diff', cursor: 11 });
    const second = find(completed.text, 22);
    expect(second).not.toBeNull();
    if (second === null) return;
    expect(applyComposerTrigger(second, '/simplify', completed.text)).toEqual({
      text: 'Use /review, then /simplify on the diff',
      cursor: 28,
    });
  });

  it.each([',then continue', ': then continue', ':then continue', '—then continue'])(
    'preserves punctuation and the text after it in %s',
    (tail) => {
      const draft = `Use /rev${tail}`;
      const trigger = find(draft, 8);
      expect(trigger).not.toBeNull();
      if (trigger === null) return;
      expect(applyComposerTrigger(trigger, '/review', draft)).toEqual({
        text: `Use /review${tail}`,
        cursor: 11,
      });
    },
  );

  it('given @ should open at the start of a word', () => {
    expect(find('@')).toEqual({ kind: 'mention', query: '', range: { start: 0, end: 1 } });
    const mention = find('look at @src/ma');
    expect(mention?.kind).toBe('mention');
    expect(mention?.query).toBe('src/ma');
    expect(mention?.range).toEqual({ start: 8, end: 15 });
    expect(find('line\n@Read')?.query).toBe('Read');
    expect(find('me@example.com')).toBeNull();
    expect(find('@src/main.rs ')).toBeNull();
  });

  it('given a cursor should follow it, not the end', () => {
    expect(find('@ab and more', 3)?.query).toBe('ab');
    expect(find('text', 0)).toBeNull();
    expect(find('text', 99)).toBeNull();
  });

  it('given emoji before it should count the cursor in UTF-16 units', () => {
    const text = '😀 @fi';
    expect(find(text)?.query).toBe('fi');
    expect(find(text)?.range).toEqual({ start: 3, end: 6 });
  });

  it('given a choice should replace the trigger and add a space', () => {
    const trigger = find('check @src/ma please', 13);
    expect(trigger).not.toBeNull();
    if (trigger === null) return;
    expect(applyComposerTrigger(trigger, '@src/main.rs', 'check @src/ma please')).toEqual({
      text: 'check @src/main.rs  please',
      cursor: 19,
    });
    const command = find('/re');
    if (command === null) throw new Error('no trigger');
    expect(applyComposerTrigger(command, '/review', '/re')).toEqual({
      text: '/review ',
      cursor: 8,
    });
  });
});

describe('slashMenu', () => {
  const commands: SessionCommand[] = [
    { name: 'review', description: 'Review the changes on this branch', kind: 'command' },
    { name: 'resume', description: 'Pick up an earlier session', kind: 'command' },
    { name: 'compact', kind: 'command' },
    { name: 'rust-skills', description: 'Rust guidelines', kind: 'skill' },
    { name: 'explore', kind: 'agent' },
  ];
  const templates: TemplateInfo[] = [
    { name: 'refactor', description: '', agent: 'claude', source: 'local', variables: [] },
  ];

  it('given / alone should list Commands, Skills and Saved prompts', () => {
    const groups = slashMenu(commands, templates, '');
    expect(groups.map((g) => g.label)).toEqual(['Commands', 'Skills', 'Saved prompts']);
    expect(groups[0]?.rows.map((r) => r.name)).toEqual(['review', 'resume', 'compact']);
    expect(groups[2]?.rows[0]?.detail).toBe('PurePoint · refactor.md');
  });

  it('given typed text should filter, best first, and drop empty groups', () => {
    const groups = slashMenu(commands, templates, 're');
    expect(groups.map((g) => g.label)).toEqual(['Commands', 'Saved prompts']);
    expect(groups[0]?.rows.map((r) => r.name)).toEqual(['review', 'resume']);
    expect(slashMenu(commands, templates, 'rust').map((g) => g.label)).toEqual(['Skills']);
    expect(slashMenu(commands, templates, 'zzz')).toEqual([]);
  });

  it('given a command and a skill with the same name should list both', () => {
    const groups = slashMenu(
      [
        { name: 'shout', kind: 'command' },
        { name: 'shout', kind: 'skill' },
      ],
      [],
      'sh',
    );
    expect(groups.map((g) => [g.label, g.rows.length])).toEqual([
      ['Commands', 1],
      ['Skills', 1],
    ]);
  });

  it('given hundreds of commands should show the best eight per group', () => {
    const many = Array.from({ length: 300 }, (_, i): SessionCommand => ({
      name: `cmd${String(i)}`,
      kind: 'command',
    }));
    expect(slashMenu(many, [], 'cmd')[0]?.rows).toHaveLength(8);
  });
});

describe('fileMenu', () => {
  const files = [
    'apps/purepoint-macos/Views/Chat/AgentChatView.swift',
    'apps/purepoint-windows/ui/src/views/chat/AgentChatView.tsx',
    'apps/purepoint-windows/ui/src/views/chat/agentChat.css',
    'docs/guide/chat-agents.md',
    'README.md',
  ].map((relativePath) => ({ relativePath, absolutePath: `/repo/${relativePath}` }));

  it('given text after @ should list matching files with the name and its folder', () => {
    const rows = fileMenu(files, 'agentchat');
    expect(rows.map((r) => r.name)).toEqual([
      'AgentChatView.swift',
      'AgentChatView.tsx',
      'agentChat.css',
    ]);
    expect(rows[1]).toEqual({
      id: 'apps/purepoint-windows/ui/src/views/chat/AgentChatView.tsx',
      name: 'AgentChatView.tsx',
      folder: 'apps/purepoint-windows/ui/src/views/chat',
      path: 'apps/purepoint-windows/ui/src/views/chat/AgentChatView.tsx',
    });
  });

  it('given a folder name should match by path', () => {
    expect(fileMenu(files, 'guide').map((r) => r.name)).toEqual(['chat-agents.md']);
  });

  it('given no match should be empty', () => {
    expect(fileMenu(files, 'qqq')).toEqual([]);
  });
});

describe('mentions', () => {
  it('given chosen files should send only those still in the text', () => {
    expect(mentionsInText('look at @a.ts and @b.ts', ['a.ts', 'b.ts', 'c.ts', 'a.ts'])).toEqual([
      'a.ts',
      'b.ts',
    ]);
  });

  it('given mentions should cut the draft into plain and mention runs', () => {
    expect(mentionRuns('Make @a.ts nice', ['a.ts'])).toEqual([
      { text: 'Make ', mention: false },
      { text: '@a.ts', mention: true },
      { text: ' nice', mention: false },
    ]);
  });
});

describe('the Codex / menu while a turn runs', () => {
  it('should mark the commands Codex refuses during a turn, and only commands', () => {
    const groups = slashMenu(
      [
        { name: 'review', kind: 'command' },
        { name: 'goal', kind: 'command' },
        { name: 'review', kind: 'skill' },
      ],
      [],
      '',
      false,
      CODEX_AFTER_TURN,
    );
    const rows = groups.flatMap((group) => group.rows);
    expect(rows.map((row) => [row.id, row.kind !== 'prompt' && row.waits === true])).toEqual([
      ['command:review', true],
      ['command:goal', false],
      ['skill:review', false],
    ]);
    expect([...CODEX_AFTER_TURN]).toEqual([
      'review',
      'compact',
      'plan',
      'fork',
      'init',
      'resume',
      'new',
    ]);
  });
});
