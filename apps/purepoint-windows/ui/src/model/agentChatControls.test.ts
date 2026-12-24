import { describe, expect, it } from 'vitest';
import type { BackgroundTask, Item, SessionSetting, Snapshot } from '../protocol';
import { inTimeZone } from '../test/timeZone.ts';
import {
  contextBreakdown,
  effortChip,
  headerOverflow,
  limitChip,
  limitChipText,
  limitRows,
  mcpRows,
  modeLabel,
  modelChangeAnnouncement,
  moreMenu,
  nextCycleMode,
  optionSettings,
  resetTime,
  rewindAnnouncement,
  rewindChoices,
  rewindRestoresDraft,
  runningShells,
  sessionRows,
  canForkFromMessage,
  forksFromMessage,
  settingAnnouncement,
  settingControl,
  shellName,
  shellRunningText,
  shellsChipText,
  shellsShortChipText,
  undidText,
  undoAfter,
  undoIsCurrent,
} from './agentChatControls.ts';

const base: Snapshot = {
  schema_version: 1,
  agent_id: 'ag',
  revision: 1,
  thread: { driver: 'claude', native_session_id: 's1' },
  capabilities: {
    streaming: true,
    interrupt: true,
    approvals: true,
    questions: true,
    resume: true,
  },
  items: [],
  requests: [],
};

const running = (snapshot: Snapshot): Snapshot => ({
  ...snapshot,
  turn: { id: 't', status: 'running', acknowledged: true, started_at_ms: 0 },
});

describe('effortChip', () => {
  const efforts = [
    { id: 'low', label: 'Low' },
    { id: 'high', label: 'High', description: 'Deeper' },
  ];

  it('given the capability and efforts should label it with the current effort and model', () => {
    const chip = effortChip({
      ...base,
      capabilities: { ...base.capabilities, set_effort: true },
      session: {
        efforts,
        current_effort: 'high',
        models: [{ id: 'opus', label: 'Opus 5.5' }],
        current_model: 'opus',
      },
    });
    expect(chip).toEqual({
      label: 'High',
      accessibleLabel: 'Effort: High',
      title: 'Effort · Opus 5.5',
      choices: [
        { id: 'low', label: 'Low', selected: false },
        { id: 'high', label: 'High', detail: 'Deeper', selected: true },
      ],
    });
  });

  it('given no current effort or model should say Effort with nothing selected', () => {
    const chip = effortChip({
      ...base,
      capabilities: { ...base.capabilities, set_effort: true },
      session: { efforts },
    });
    expect(chip?.label).toBe('Effort');
    expect(chip?.title).toBe('Effort');
    expect(chip?.choices.every((choice) => !choice.selected)).toBe(true);
  });

  it('given no capability or no efforts (a model without levels) should hide it', () => {
    expect(effortChip({ ...base, session: { efforts } })).toBeNull();
    expect(
      effortChip({ ...base, capabilities: { ...base.capabilities, set_effort: true } }),
    ).toBeNull();
    expect(effortChip(null)).toBeNull();
  });

  it('announces a model change with what happened to the effort', () => {
    expect(modelChangeAnnouncement('Opus 4.6', 'Extra high', 'High')).toBe(
      'Model: Opus 4.6. Effort: High',
    );
    expect(modelChangeAnnouncement('Haiku 4.5', 'High', null)).toBe(
      'Model: Haiku 4.5. Effort unavailable',
    );
    expect(modelChangeAnnouncement('Opus 5.5', 'High', 'High')).toBe('Model: Opus 5.5');
    expect(modelChangeAnnouncement('Opus 5.5', null, null)).toBe('Model: Opus 5.5');
  });
});

describe('options', () => {
  const choice = (n: number): SessionSetting => ({
    id: 'style',
    label: 'Output style',
    kind: 'choice',
    choices: Array.from({ length: n }, (_, i) => ({ id: `c${String(i)}`, label: `C${String(i)}` })),
    current: 'c0',
    applies: 'next_turn',
  });

  it('given up to four choices should draw segments, more a menu, and a toggle a switch', () => {
    expect(settingControl(choice(4)).kind).toBe('segmented');
    expect(settingControl(choice(5)).kind).toBe('menu');
    expect(
      settingControl({
        id: 'fast',
        label: 'Fast mode',
        kind: 'toggle',
        current: 'true',
        applies: 'next_turn',
      }),
    ).toEqual({ kind: 'switch', on: true });
    expect(
      settingControl({ id: 'fast', label: 'Fast mode', kind: 'toggle', applies: 'next_turn' }),
    ).toEqual({ kind: 'switch', on: false });
  });

  it('lists only settings with something to choose', () => {
    const toggle: SessionSetting = {
      id: 'f',
      label: 'Fast mode',
      kind: 'toggle',
      applies: 'immediately',
    };
    expect(
      optionSettings({ ...base, session: { settings: [choice(0), choice(2), toggle] } }),
    ).toEqual([choice(2), toggle]);
    expect(optionSettings(null)).toEqual([]);
  });

  it('announces each change as row and value', () => {
    expect(settingAnnouncement(choice(3), 'c2')).toBe('Output style: C2');
    expect(settingAnnouncement(choice(3), 'zz')).toBe('Output style: zz');
    const toggle: SessionSetting = {
      id: 'f',
      label: 'Fast mode',
      kind: 'toggle',
      applies: 'next_turn',
    };
    expect(settingAnnouncement(toggle, 'true')).toBe('Fast mode: On');
    expect(settingAnnouncement(toggle, 'false')).toBe('Fast mode: Off');
  });
});

describe('mode cycle', () => {
  const modes = [
    { id: 'default', label: 'Ask first' },
    { id: 'acceptEdits', label: 'Accept edits' },
    { id: 'plan', label: 'Plan' },
  ];

  it('steps to the next mode in the agent’s order and wraps', () => {
    const cycle = ['default', 'acceptEdits', 'plan'];
    expect(nextCycleMode({ modes, mode_cycle: cycle, current_mode: 'default' })).toBe(
      'acceptEdits',
    );
    expect(nextCycleMode({ modes, mode_cycle: cycle, current_mode: 'plan' })).toBe('default');
  });

  it('given a mode outside the cycle should start it; given no cycle nothing', () => {
    expect(nextCycleMode({ mode_cycle: ['default', 'plan'], current_mode: 'bypass' })).toBe(
      'default',
    );
    expect(nextCycleMode({ mode_cycle: ['default', 'plan'] })).toBe('default');
    expect(nextCycleMode({ mode_cycle: ['plan'], current_mode: 'plan' })).toBeNull();
    expect(nextCycleMode({ current_mode: 'plan' })).toBeNull();
    expect(nextCycleMode(undefined)).toBeNull();
  });

  it('labels a mode by the agent’s name for it', () => {
    expect(modeLabel({ modes }, 'plan')).toBe('Plan');
    expect(modeLabel({ modes }, 'auto')).toBe('auto');
  });
});

describe('limits', () => {
  it('given a warning window should show the most used one in the chip', () => {
    expect(
      limitChip({
        rate_limits: [
          { id: 'five_hour', label: '5-hour limit', status: 'warning', utilization: 0.86 },
          { id: 'weekly', label: 'Weekly limit', status: 'ok', utilization: 0.5 },
        ],
      }),
    ).toEqual({
      label: 'Limit 86%',
      accessibleLabel: 'Usage limit 86 percent used. Show limits',
      percent: 86,
    });
    expect(
      limitChip({ rate_limits: [{ id: 'w', label: 'Weekly limit', status: 'limited' }] }),
    ).toEqual({
      label: 'Limit',
      accessibleLabel: 'Usage limit reached. Show limits',
      percent: null,
    });
  });

  it('given a Codex window at 80% or more should warn though the agent says ok', () => {
    expect(
      limitChip({
        rate_limits: [
          { id: 'primary', label: '5-hour limit', status: 'ok', utilization: 0.82 },
          { id: 'secondary', label: 'Weekly limit', status: 'ok', utilization: 0.4 },
        ],
      })?.label,
    ).toBe('Limit 82%');
    expect(
      limitChip({
        rate_limits: [{ id: 'primary', label: '5-hour', status: 'ok', utilization: 0.79 }],
      }),
    ).toBeNull();
    expect(
      limitRows([{ id: 'p', label: '5-hour', status: 'ok', utilization: 0.8 }], 0)[0]?.warning,
    ).toBe(true);
  });

  it('given every window ok or none should show no chip', () => {
    expect(
      limitChip({ rate_limits: [{ id: 'w', label: 'Weekly', status: 'ok', utilization: 0.5 }] }),
    ).toBeNull();
    expect(limitChip(undefined)).toBeNull();
  });

  inTimeZone('America/New_York', () => {
    const now = Date.UTC(2026, 11, 7, 15, 0); // Mon 10:00 AM
    it('says when a window resets: today, this week, or the date', () => {
      expect(resetTime(Date.UTC(2026, 11, 7, 21, 0), now)).toBe('4:00 PM');
      expect(resetTime(Date.UTC(2026, 11, 10, 14, 0), now)).toBe('Thu 9:00 AM');
      expect(resetTime(Date.UTC(2026, 11, 21, 3, 46), now)).toBe('Dec 20, 10:46 PM');
    });

    it('rows each window with its share, warning and reset time', () => {
      expect(
        limitRows(
          [
            {
              id: 'five_hour',
              label: '5-hour limit',
              status: 'warning',
              utilization: 0.861,
              resets_at_ms: Date.UTC(2026, 11, 7, 21, 0),
            },
            { id: 'weekly', label: 'Weekly limit', status: 'ok', resets_at_ms: now - 1 },
          ],
          now,
        ),
      ).toEqual([
        {
          id: 'five_hour',
          label: '5-hour limit',
          percent: 86,
          warning: true,
          reset: 'Resets 4:00 PM',
        },
        { id: 'weekly', label: 'Weekly limit', percent: null, warning: false, reset: null },
      ]);
    });
  });
});

describe('contextBreakdown', () => {
  it('adds free space up to the window and names each part', () => {
    const model = contextBreakdown({
      type: 'context_breakdown',
      categories: [
        { name: 'System prompt', tokens: 3_100 },
        { name: 'Autocompact buffer', tokens: 33_000 },
        { name: 'Messages', tokens: 47_600 },
        { name: 'Empty', tokens: 0 },
      ],
      total: 83_700,
      window: 200_000,
    });
    expect(model.segments.map((s) => [s.name, s.style, s.tone])).toEqual([
      ['System prompt', 'filled', 0],
      ['Autocompact buffer', 'buffer', 0],
      ['Messages', 'filled', 1],
      ['Free space', 'free', 0],
    ]);
    expect(model.segments[3]?.tokens).toBe(116_300);
    expect(model.segments[0]?.share).toBeCloseTo(1.55);
    expect(model.accessibleLabel).toBe(
      'Context: System prompt 3.1k, Autocompact buffer 33k, Messages 47.6k, free 116k',
    );
  });

  it('given the agent’s own free space or no window should not add one', () => {
    const own = contextBreakdown({
      type: 'context_breakdown',
      categories: [
        { name: 'Messages', tokens: 50 },
        { name: 'Free space', tokens: 150 },
      ],
      total: 50,
      window: 200,
    });
    expect(own.segments.map((s) => s.style)).toEqual(['filled', 'free']);
    const bare = contextBreakdown({
      type: 'context_breakdown',
      categories: [{ name: 'Messages', tokens: 50 }],
      total: 50,
    });
    expect(bare.segments).toHaveLength(1);
    expect(bare.segments[0]?.share).toBe(100);
  });
});

describe('mcpRows', () => {
  const servers = [
    { name: 'pagespace', status: 'connected' as const },
    { name: 'github', status: 'needs_auth' as const },
    { name: 'sentry', status: 'failed' as const },
    { name: 'slow', status: 'pending' as const },
    { name: 'off', status: 'disabled' as const },
    { name: 'odd', status: 'other' as const },
  ];

  it('given mcp actions should offer Sign in and Reconnect where they help', () => {
    const rows = mcpRows(servers, true);
    expect(rows.map((row) => [row.status, row.action?.accessibleLabel ?? null])).toEqual([
      ['Connected', null],
      ['Needs sign-in', 'Sign in to github'],
      ['Failed', 'Reconnect sentry'],
      ['Connecting…', null],
      ['Disabled', null],
      ['Other', null],
    ]);
  });

  it('given no mcp actions should show status only', () => {
    expect(mcpRows(servers, false).every((row) => row.action === null)).toBe(true);
  });
});

describe('moreMenu and sessions', () => {
  it('lists only what the agent supports, Review only with the picker', () => {
    const all = {
      ...base.capabilities,
      list_sessions: true,
      fork: true,
      rename: true,
      review_targets: true,
      stats: true,
      saved_permissions: true,
    };
    expect(moreMenu(all, { openChat: true }).map((item) => item.label)).toEqual([
      'Sessions…',
      'Fork this chat',
      'Rename…',
      'Stats',
      'Saved permissions',
    ]);
    expect(moreMenu(all, { review: true }).map((item) => item.id)).toContain('review');
    expect(moreMenu(all).map((item) => item.id)).not.toContain('fork');
    expect(moreMenu(base.capabilities)).toEqual([]);
    expect(moreMenu(undefined)).toEqual([]);
  });

  it('marks this chat’s session Current and calls unnamed ones Untitled', () => {
    expect(
      sessionRows(
        [
          { id: 's1', cwd: '/w', label: 'Fix daemon' },
          { id: 's2', cwd: '/w', label: '  ' },
        ],
        's1',
      ),
    ).toEqual([
      { id: 's1', title: 'Fix daemon', current: true, age: null },
      { id: 's2', title: 'Untitled', current: false, age: null },
    ]);
  });

  it('given session times should list the newest first with its age, undated ones after', () => {
    const now = Date.UTC(2026, 11, 7, 12);
    const rows = sessionRows(
      [
        { id: 'old', cwd: '/w', label: 'Old', updated_at_ms: now - 3 * 86_400_000 },
        { id: 'none', cwd: '/w', label: 'No time' },
        { id: 'new', cwd: '/w', label: 'New', updated_at_ms: now - 40 * 60_000 },
        { id: 'made', cwd: '/w', label: 'Created only', created_at_ms: now - 2 * 3_600_000 },
        { id: 'none2', cwd: '/w', label: 'No time either' },
      ],
      'old',
      now,
    );
    expect(rows.map((row) => [row.id, row.age])).toEqual([
      ['new', '40 min ago'],
      ['made', '2 h ago'],
      ['old', '3 days ago'],
      ['none', null],
      ['none2', null],
    ]);
  });
});

describe('background shells', () => {
  const task = (extra: Partial<BackgroundTask>): BackgroundTask => ({
    id: 'b1',
    kind: 'shell',
    description: 'watch tests',
    status: 'running',
    ...extra,
  });

  it('lists running shells only', () => {
    const tasks = [
      task({ id: 'a' }),
      task({ id: 'b', status: 'completed' }),
      task({ id: 'c', kind: 'agent' }),
    ];
    expect(
      runningShells({
        ...base,
        capabilities: { ...base.capabilities, background_tasks: true },
        session: { background_tasks: tasks },
      }).map((t) => t.id),
    ).toEqual(['a']);
    expect(runningShells({ ...base, session: { background_tasks: tasks } })).toHaveLength(1);
    expect(runningShells(null)).toEqual([]);
  });

  it('labels the chip and each row', () => {
    expect(shellsChipText(1)).toEqual({
      label: '1 shell',
      accessibleLabel: '1 background shell running',
    });
    expect(shellsChipText(2).label).toBe('2 shells');
    expect(shellName(task({ command: 'cargo watch' }))).toBe('cargo watch');
    expect(shellName(task({ command: '' }))).toBe('watch tests');
    expect(shellRunningText(task({}), 0)).toBe('Running');
    expect(shellRunningText(task({ started_at_ms: 0 }), 5_000)).toBe('Running · 1 min');
    expect(shellRunningText(task({ started_at_ms: 0 }), 12 * 60_000)).toBe('Running · 12 min');
    expect(shellRunningText(task({ started_at_ms: 0 }), 65 * 60_000)).toBe('Running · 1 h 5 min');
    expect(shellRunningText(task({ started_at_ms: 0 }), 120 * 60_000)).toBe('Running · 2 h');
  });
});

describe('rewind', () => {
  const files = {
    id: 'files',
    label: 'Restore files',
    description: 'Files back.',
    restores_files: true,
    rewinds_conversation: false,
  };
  const conversation = {
    id: 'conversation',
    label: 'Rewind conversation',
    description: 'Forget.',
    restores_files: false,
    rewinds_conversation: true,
  };
  const options = [files, conversation];
  const message = (rewind?: string[]): Extract<Item, { type: 'user_message' }> => ({
    id: 'u1',
    status: 'completed',
    type: 'user_message',
    text: 'hi',
    ...(rewind === undefined ? {} : { rewind }),
  });
  const withRewind: Snapshot = {
    ...base,
    capabilities: { ...base.capabilities, rewind: true },
    session: { rewind_options: options },
  };

  it('lists the session’s options the message names, in the session’s order', () => {
    expect(
      rewindChoices(withRewind, message(['conversation', 'files']), 'Claude').map(
        (c) => c.option.id,
      ),
    ).toEqual(['files', 'conversation']);
    expect(rewindChoices(withRewind, message(['conversation']), 'Claude')[0]).toEqual({
      option: options[1],
      disabled: false,
      description: 'Forget.',
    });
  });

  it('given no capability or no ids on the message should offer nothing', () => {
    expect(rewindChoices(withRewind, message(), 'Claude')).toEqual([]);
    expect(rewindChoices(withRewind, message([]), 'Claude')).toEqual([]);
    expect(
      rewindChoices(
        { ...withRewind, capabilities: base.capabilities },
        message(['files']),
        'Claude',
      ),
    ).toEqual([]);
  });

  it('given a running turn should wait, for an agent that can redo too (OpenCode)', () => {
    const undo = {
      id: 'undo',
      label: 'Undo to here',
      description: 'Removes this message and everything after it.',
      restores_files: true,
      rewinds_conversation: true,
    };
    const idleOpencode: Snapshot = {
      ...withRewind,
      thread: { driver: 'acp' },
      capabilities: { ...withRewind.capabilities, redo: true },
      session: { rewind_options: [undo] },
    };
    expect(rewindChoices(running(idleOpencode), message(['undo']), 'OpenCode')[0]).toEqual({
      option: undo,
      disabled: true,
      description: 'Available when OpenCode finishes the turn.',
    });
    expect(rewindChoices(idleOpencode, message(['undo']), 'OpenCode')[0]?.disabled).toBe(false);
    // Every harness waits for the turn (decision 9), Claude included.
    expect(
      rewindChoices(running(withRewind), message(['files', 'conversation']), 'Claude').map(
        (choice) => [choice.disabled, choice.description],
      ),
    ).toEqual([
      [true, 'Available when Claude finishes the turn.'],
      [true, 'Available when Claude finishes the turn.'],
    ]);
  });

  const items: Item[] = [
    { id: 'u0', status: 'completed', type: 'user_message', text: '' },
    { id: 'a0', status: 'completed', type: 'assistant_message', text: '' },
    { id: 'u1', status: 'completed', type: 'user_message', text: '' },
    { id: 'c1', status: 'completed', type: 'command', command: 'ls', output: '' },
    {
      id: 's1',
      status: 'completed',
      type: 'assistant_message',
      text: '',
      parent_item_id: 'c1',
    },
    { id: 'a1', status: 'completed', type: 'assistant_message', text: '' },
  ];

  it('given redo should count the top-level messages undone and stay until a new turn', () => {
    const redoable: Snapshot = {
      ...withRewind,
      capabilities: { ...withRewind.capabilities, redo: true },
      turn: { id: 't1', status: 'completed', acknowledged: true, started_at_ms: 0 },
      items,
    };
    const undo = undoAfter(redoable, 'u1', conversation);
    expect(undo).toEqual({ count: 2, turnId: 't1' });
    expect(undoAfter(redoable, 'u0', conversation)?.count).toBe(4);
    expect(undoAfter(redoable, 'zz', conversation)).toBeNull();
    expect(undoAfter(redoable, 'u1', files)).toBeNull();
    expect(undoAfter(withRewind, 'u1', conversation)).toBeNull();
    expect(undoIsCurrent(undo, redoable)).toBe(true);
    expect(
      undoIsCurrent(undo, {
        ...redoable,
        turn: { id: 't2', status: 'running', acknowledged: true, started_at_ms: 1 },
      }),
    ).toBe(false);
    expect(undoIsCurrent(null, redoable)).toBe(false);
  });

  it('announces what each kind of rewind did', () => {
    expect(rewindAnnouncement(conversation, null)).toBe(
      'Conversation rewound. Message is back in the composer',
    );
    expect(rewindRestoresDraft(conversation)).toBe(true);
    expect(rewindAnnouncement(files, null)).toBe('Restored files to before this message');
    // Claude's "Restore files and conversation" (decision 10): files back, message to the composer.
    const both = { ...files, rewinds_conversation: true };
    expect(rewindRestoresDraft(both)).toBe(true);
    expect(rewindAnnouncement(both, null)).toBe(
      'Restored files and rewound the conversation. Message is back in the composer',
    );
    // OpenCode's undo can be redone and stages the prompt itself.
    expect(rewindRestoresDraft(both, true)).toBe(false);
    expect(rewindAnnouncement(both, null, true)).toBe('Rewound to before this message');
    expect(rewindAnnouncement(both, { count: 3, turnId: 't' })).toBe('Undid 3 messages');
    expect(undidText(1)).toBe('Undid 1 message');
  });
});

describe('canForkFromMessage', () => {
  it('should offer a fork at a message only for Claude, Codex and pi with the fork capability', () => {
    const with_ = (driver: Snapshot['thread']['driver'], fork?: boolean): Snapshot => ({
      ...base,
      thread: { driver },
      capabilities: { ...base.capabilities, ...(fork === undefined ? {} : { fork }) },
    });
    expect(canForkFromMessage(with_('claude', true))).toBe(true);
    expect(canForkFromMessage(with_('codex', true))).toBe(true);
    expect(canForkFromMessage(with_('pi', true))).toBe(true);
    expect(canForkFromMessage(with_('acp', true))).toBe(false);
    expect(canForkFromMessage(with_('claude', false))).toBe(false);
    expect(canForkFromMessage(with_('codex'))).toBe(false);
    expect(canForkFromMessage(null)).toBe(false);
  });
});

describe('forksFromMessage', () => {
  it('should hide Fork from here on the first message unless earlier history was omitted', () => {
    const message = (id: string): Snapshot['items'][number] => ({
      id,
      status: 'completed',
      type: 'user_message',
      text: id,
    });
    const snapshot: Snapshot = {
      ...base,
      thread: { driver: 'claude' },
      capabilities: { ...base.capabilities, fork: true },
      items: [message('u1'), message('u2')],
    };
    expect(forksFromMessage(snapshot, 'u1')).toBe(false);
    expect(forksFromMessage(snapshot, 'u2')).toBe(true);
    expect(forksFromMessage({ ...snapshot, omitted_items: 3 }, 'u1')).toBe(true);
    expect(forksFromMessage({ ...snapshot, thread: { driver: 'acp' } }, 'u2')).toBe(false);
  });
});

describe('header at each width', () => {
  it('given each tier the Limit chip should shorten to its icon', () => {
    const chip = limitChip({
      rate_limits: [{ id: 'five_hour', label: '5-hour', status: 'warning', utilization: 0.87 }],
    });
    if (chip === null) throw new Error('no chip');
    expect(limitChipText(chip, 'full')).toBe('Limit 87%');
    expect(limitChipText(chip, 'compact')).toBe('87%');
    expect(limitChipText(chip, 'tight')).toBe('87%');
    expect(limitChipText(chip, 'minimal')).toBeNull();
    const reached = limitChip({ rate_limits: [{ id: 'w', label: 'Weekly', status: 'limited' }] });
    if (reached === null) throw new Error('no chip');
    expect(limitChipText(reached, 'compact')).toBe('Limit');
  });

  it('given the tight width should move usage, plan and shells into the more menu', () => {
    const options = {
      contextPercent: 35,
      cost: '$47.96',
      plan: { done: 1, total: 2 },
      shellCount: 1,
      triggers: { on: 2, paused: 1 },
    };
    const tight = headerOverflow({ ...options, tier: 'tight' });
    expect(tight.map((item) => item.kind)).toEqual(['usage', 'triggers', 'plan', 'shells']);
    expect(tight.map((item) => item.title)).toEqual([
      'Usage…',
      'Triggers…',
      'Plan',
      'Background shells',
    ]);
    expect(tight.map((item) => item.detail)).toEqual([
      '35% · $47.96',
      '2 on, 1 paused',
      '1 of 2',
      '1',
    ]);
    expect(tight[0]?.accessibleLabel).toBe('Usage…, 35% · $47.96');
    expect(headerOverflow({ ...options, tier: 'minimal', cost: null })[0]?.detail).toBe('35%');
    expect(headerOverflow({ ...options, tier: 'minimal', contextPercent: null })[0]?.detail).toBe(
      '$47.96',
    );
    const empty = headerOverflow({
      tier: 'minimal',
      contextPercent: null,
      cost: null,
      plan: null,
      shellCount: 0,
      triggers: null,
    });
    expect(empty.map((item) => item.detail)).toEqual([null]);
    expect(empty[0]?.accessibleLabel).toBe('Usage…');
    expect(headerOverflow({ ...options, tier: 'compact' })).toEqual([]);
    expect(headerOverflow({ ...options, tier: 'full' })).toEqual([]);
  });

  it('given running shells should shorten the chip to the count', () => {
    expect(shellsChipText(2).label).toBe('2 shells');
    expect(shellsShortChipText(2)).toBe('2');
    expect(shellsShortChipText(0)).toBeNull();
  });
});
