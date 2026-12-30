import { describe, expect, it } from 'vitest';
import type { RuntimeRequest, Snapshot } from '../protocol';
import {
  type ChatStatus,
  accountPlan,
  agentDisplayName,
  agentLoginCommand,
  approvalCard,
  chatBanners,
  chatCost,
  chatStatus,
  compactingSince,
  compactionDivider,
  compactionDividerLabel,
  compactionLiveDetail,
  compactionLiveTitle,
  contextLine,
  currentModeLabel,
  currentModelLabel,
  headerText,
  headerTier,
  mcpSummary,
  planSteps,
  queuedChipText,
  showsSecondaryChips,
  statusLabel,
  usageSummary,
} from './agentChatSession.ts';

const base: Snapshot = {
  schema_version: 1,
  agent_id: 'ag',
  revision: 1,
  thread: { driver: 'claude', model: 'claude-opus-5-5' },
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

describe('names', () => {
  it('given an agent type should use its product name, else the configured name', () => {
    expect(agentDisplayName('claude', 'ag-1')).toBe('Claude');
    expect(agentDisplayName('codex', '')).toBe('Codex');
    expect(agentDisplayName('opencode', '')).toBe('OpenCode');
    expect(agentDisplayName('gemini', 'River')).toBe('Gemini CLI');
    expect(agentDisplayName('aider', 'My Aider')).toBe('My Aider');
    expect(agentDisplayName('aider', '')).toBe('Aider');
    expect(agentDisplayName('constructor', '')).toBe('Constructor');
  });

  it('given a known agent should name its own login command', () => {
    expect(agentLoginCommand('codex')).toBe('codex login');
    expect(agentLoginCommand('antigravity')).toBe('agy acp --login');
    expect(agentLoginCommand('pi')).toBeNull();
    expect(agentLoginCommand('custom')).toBeNull();
  });
});

describe('headerText', () => {
  it('given a new chat should say "New chat · Claude" over the project and branch', () => {
    expect(
      headerText({
        agent: 'Claude',
        title: undefined,
        project: 'purepoint',
        branch: 'pu/x',
        welcome: true,
      }),
    ).toEqual({ title: 'New chat · Claude', subtitle: 'purepoint · pu/x' });
  });

  it('given a conversation should show its title, or the agent, over agent · project · branch', () => {
    expect(
      headerText({
        agent: 'Claude',
        title: 'Fix stale daemon',
        project: 'purepoint',
        branch: null,
        welcome: false,
      }),
    ).toEqual({ title: 'Fix stale daemon', subtitle: 'Claude · purepoint' });
    expect(
      headerText({ agent: 'Codex', title: '  ', project: 'p', branch: 'b', welcome: false }).title,
    ).toBe('Codex');
  });
});

describe('chatStatus', () => {
  it('given no turn or a finished one should be Ready', () => {
    expect(chatStatus(null, 0).label).toBe('Ready');
    expect(
      chatStatus(
        { ...base, turn: { id: 't', status: 'completed', acknowledged: true, started_at_ms: 0 } },
        9,
      ).label,
    ).toBe('Ready');
  });

  it('given a running turn should tick Working from its start', () => {
    expect(
      chatStatus(
        {
          ...base,
          turn: { id: 't', status: 'running', acknowledged: false, started_at_ms: 1_000 },
        },
        49_500,
      ),
    ).toEqual({
      kind: 'working',
      label: 'Working · 0:48',
      accessibleLabel: 'Status: Working',
      spinner: false,
      clock: '0:48',
    });
  });

  it('given a review this client started should read Reviewing while the turn runs', () => {
    const running = {
      ...base,
      turn: { id: 't', status: 'running' as const, acknowledged: true, started_at_ms: 1_000 },
    };
    expect(chatStatus(running, 49_500, true)).toEqual({
      kind: 'working',
      label: 'Reviewing · 0:48',
      accessibleLabel: 'Status: Reviewing',
      spinner: false,
      clock: '0:48',
    });
    expect(chatStatus({ ...base }, 49_500, true).label).toBe('Ready');
  });

  const paused = (activity: NonNullable<NonNullable<Snapshot['session']>['activity']>) =>
    chatStatus(
      {
        ...base,
        turn: { id: 't', status: 'running', acknowledged: true, started_at_ms: 0 },
        session: { activity },
      },
      10_000,
    );

  it('given a retry should show the attempt and the time since it began, in amber', () => {
    expect(
      paused({
        kind: 'retrying',
        message: 'api_retry',
        attempt: 2,
        max_attempts: 5,
        since_ms: 2_000,
      }),
    ).toEqual({
      kind: 'warning',
      label: 'Retrying 2/5 · 0:08',
      accessibleLabel: 'Status: Retrying, attempt 2 of 5',
      spinner: true,
      clock: '0:08',
    });
    expect(paused({ kind: 'retrying', message: 'x', since_ms: 9_000 }).label).toBe(
      'Retrying · 0:01',
    );
    expect(paused({ kind: 'retrying', message: 'x', attempt: 3, since_ms: 9_000 })).toMatchObject({
      label: 'Retrying 3 · 0:01',
      accessibleLabel: 'Status: Retrying, attempt 3',
    });
  });

  it('given an overload should count down to the next attempt', () => {
    const status = paused({
      kind: 'overloaded',
      message: '529',
      next_retry_at_ms: 17_500,
      since_ms: 9_000,
    });
    expect(status.label).toBe('Overloaded · retry in 8s');
    expect(status.accessibleLabel).toBe('Status: Overloaded, retrying');
    expect(paused({ kind: 'overloaded', message: '529', since_ms: 0 }).label).toBe('Overloaded');
  });

  it('given compaction, a rate limit or an error should say so', () => {
    expect(paused({ kind: 'compacting', message: '', since_ms: -11_000 })).toEqual({
      kind: 'compacting',
      label: 'Compacting · 0:21',
      accessibleLabel: 'Status: Compacting',
      spinner: true,
      clock: '0:21',
    });
    expect(
      paused({ kind: 'rate_limited', message: '', next_retry_at_ms: 13_000, since_ms: 0 }).label,
    ).toBe('Rate limited · retry in 3s');
    expect(paused({ kind: 'rate_limited', message: '', since_ms: 0 }).label).toBe('Rate limited');
    expect(paused({ kind: 'error', message: 'boom', since_ms: 0 })).toMatchObject({
      kind: 'failed',
      label: 'Error',
    });
  });

  it('given a pending request should wait for the person, ahead of any pause', () => {
    const waiting = chatStatus(
      {
        ...base,
        turn: { id: 't', status: 'running', acknowledged: true, started_at_ms: 0 },
        session: { activity: { kind: 'compacting', message: '', since_ms: 0 } },
        requests: [{ id: 'r', kind: 'command', title: 'Run', options: [], status: 'pending' }],
      },
      0,
    );
    expect(waiting).toEqual({
      kind: 'waiting',
      label: 'Waiting for you',
      accessibleLabel: 'Status: Waiting for you',
      spinner: false,
    });
  });

  it('given a failed turn should say Failed', () => {
    expect(
      chatStatus(
        { ...base, turn: { id: 't', status: 'failed', acknowledged: true, started_at_ms: 0 } },
        0,
      ),
    ).toMatchObject({ kind: 'failed', label: 'Failed', accessibleLabel: 'Status: Failed' });
  });

  it('given another kind of pause should keep Working', () => {
    expect(paused({ kind: 'other', message: '', since_ms: 0 }).label).toBe('Working · 0:10');
  });
});

describe('usage', () => {
  const usage = (extra: Partial<NonNullable<NonNullable<Snapshot['session']>['usage']>> = {}) => ({
    context_used: 76_000,
    context_window: 200_000,
    total: {
      input_tokens: 48_200,
      output_tokens: 6_100,
      cache_read_tokens: 21_600,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
    },
    cost: { amount: 0.42, currency: 'USD' },
    ...extra,
  });

  it('given usage with a window and cost should fill the ring, label and rows', () => {
    const snapshot = {
      ...base,
      capabilities: { ...base.capabilities, cost: true },
      session: { usage: usage() },
    };
    expect(usageSummary(snapshot)).toEqual({
      used: 76_000,
      window: 200_000,
      percent: 38,
      badge: '38%',
      label: 'Context used: 38 percent of 200k tokens',
      headline: '76k of 200k',
      compactAt: null,
      caption: 'context used',
      rows: [
        { label: 'Input', value: '48.2k' },
        { label: 'Cached', value: '21.6k' },
        { label: 'Output', value: '6.1k' },
        { label: 'Cost this chat', value: '$0.42' },
      ],
    });
    expect(chatCost(snapshot)).toBe('$0.42');
  });

  it('given reasoning tokens counted apart should add a Reasoning row after Output', () => {
    const summary = usageSummary({
      ...base,
      session: {
        usage: usage({
          total: {
            input_tokens: 91_400,
            output_tokens: 7_900,
            cache_read_tokens: 58_000,
            cache_write_tokens: 0,
            reasoning_tokens: 4_200,
          },
        }),
      },
    });
    expect(summary?.rows.map((row) => `${row.label} ${row.value}`)).toEqual([
      'Input 91.4k',
      'Cached 58k',
      'Output 7.9k',
      'Reasoning 4.2k',
    ]);
  });

  it('given no cost capability should show no cost anywhere', () => {
    const snapshot = { ...base, session: { usage: usage() } };
    expect(chatCost(snapshot)).toBeNull();
    expect(usageSummary(snapshot)?.rows.map((r) => r.label)).not.toContain('Cost this chat');
  });

  it('given usage before the window should show the token count without a ring', () => {
    const summary = usageSummary({ ...base, session: { usage: { context_used: 48_200 } } });
    expect(summary).toMatchObject({ percent: null, badge: '48.2k', headline: '48.2k', rows: [] });
  });

  it('given no usage should show nothing', () => {
    expect(usageSummary(base)).toBeNull();
  });
});

describe('popover rows', () => {
  it('given models and modes should label the current ones as the agent names them', () => {
    const snapshot: Snapshot = {
      ...base,
      session: {
        models: [{ id: 'opus', label: 'Opus 5.5' }],
        current_model: 'opus',
        modes: [{ id: 'default', label: 'Ask first' }],
        current_mode: 'default',
      },
    };
    expect(currentModelLabel(snapshot)).toBe('Opus 5.5');
    expect(currentModeLabel(snapshot)).toBe('Ask first');
    expect(currentModelLabel(base)).toBe('claude-opus-5-5');
    expect(currentModeLabel(base)).toBeNull();
  });

  it('given MCP servers should count the connected ones', () => {
    const servers = (statuses: ('connected' | 'failed')[]) => ({
      ...base,
      session: { mcp_servers: statuses.map((status, i) => ({ name: String(i), status })) },
    });
    expect(mcpSummary(servers(['connected', 'connected', 'connected']))).toEqual({
      text: '3 connected',
      health: 'all',
    });
    expect(mcpSummary(servers(['connected', 'connected', 'failed']))?.text).toBe(
      '2 of 3 connected',
    );
    expect(mcpSummary(base)).toBeNull();
  });

  it('given an account should show its plan and never its email', () => {
    expect(
      accountPlan({ ...base, session: { account: { label: 'a@b.c', plan: 'Max plan' } } }),
    ).toBe('Max plan');
    expect(accountPlan({ ...base, session: { account: { label: 'a@b.c' } } })).toBeNull();
  });
});

describe('chatBanners', () => {
  const failed = (
    failure: 'usage_limit' | 'auth' | 'other' | undefined,
    retry?: number,
  ): Snapshot => ({
    ...base,
    turn: {
      id: 't',
      status: 'failed',
      acknowledged: true,
      started_at_ms: 0,
      ...(failure === undefined ? {} : { failure }),
      ...(retry === undefined ? {} : { retry_at_ms: retry }),
    },
  });

  it('given a usage-limit failure should show the banner with the reset time while ahead', () => {
    expect(chatBanners(failed('usage_limit', 5_000), null, 1_000)).toEqual([
      { kind: 'usageLimit', resetsAtMs: 5_000 },
    ]);
    expect(chatBanners(failed('usage_limit', 500), null, 1_000)).toEqual([
      { kind: 'usageLimit', resetsAtMs: null },
    ]);
  });

  it('given a reached rate limit should show the usage banner', () => {
    expect(
      chatBanners(
        { ...base, session: { rate_limit: { status: 'limited', resets_at_ms: 9_000 } } },
        null,
        1_000,
      ),
    ).toEqual([{ kind: 'usageLimit', resetsAtMs: 9_000 }]);
  });

  it('given an auth failure or a signed-out agent should show the sign-in banner', () => {
    expect(chatBanners(failed('auth'), null, 0)).toEqual([{ kind: 'signIn' }]);
    const health = {
      agent: 'claude',
      installed: true,
      signed_in: false,
      chat: 'supported' as const,
    };
    expect(chatBanners(base, health, 0)).toEqual([{ kind: 'signIn' }]);
  });

  it('given any other failure should show lost connection', () => {
    expect(chatBanners(failed('other'), null, 0)).toEqual([{ kind: 'lostConnection' }]);
    expect(chatBanners(failed(undefined), null, 0)).toEqual([{ kind: 'lostConnection' }]);
  });

  it('given the agent’s own error and no error notice should show that message (OpenCode provider errors)', () => {
    const provider = (items: Snapshot['items']): Snapshot => {
      const snapshot = failed('other');
      if (snapshot.turn === undefined) throw new Error('no turn');
      return {
        ...snapshot,
        turn: { ...snapshot.turn, error: "This model's maximum context length is 100 tokens." },
        items,
      };
    };
    expect(chatBanners(provider([]), null, 0)).toEqual([
      { kind: 'turnError', message: "This model's maximum context length is 100 tokens." },
    ]);
    // Claude reports the same failure as an error notice in the turn: no second copy.
    expect(
      chatBanners(
        provider([
          { id: 'n', turn_id: 't', status: 'completed', type: 'notice', level: 'error', text: 'x' },
        ]),
        null,
        0,
      ),
    ).toEqual([{ kind: 'lostConnection' }]);
  });

  it('given the condition clears should drop the banner', () => {
    const done: Snapshot = {
      ...base,
      turn: { id: 't2', status: 'completed', acknowledged: true, started_at_ms: 0 },
    };
    const health = {
      agent: 'claude',
      installed: true,
      signed_in: false,
      chat: 'supported' as const,
    };
    expect(chatBanners(done, health, 0)).toEqual([]);
    expect(chatBanners(base, null, 0)).toEqual([]);
  });
});

describe('approvalCard', () => {
  const request = (extra: Partial<RuntimeRequest>): RuntimeRequest => ({
    id: 'r',
    kind: 'command',
    title: 'Bash',
    status: 'pending',
    ...extra,
  });

  it('given a command approval should offer Allow, the always-allow label and Deny at the right', () => {
    const card = approvalCard(
      request({
        detail: 'cargo test',
        options: [
          { id: 'deny', label: 'No', kind: 'deny' },
          { id: 'always', label: 'Always allow cargo test', kind: 'allow_always' },
          { id: 'once', label: 'Yes', kind: 'allow_once' },
        ],
      }),
    );
    expect(card.title).toBe('Run this command?');
    expect(card.buttons.map((b) => [b.label, b.role])).toEqual([
      ['Allow', 'primary'],
      ['Always allow cargo test', 'secondary'],
      ['Deny', 'deny'],
    ]);
  });

  it('given Codex\'s "Deny" and "Deny and stop" should offer one Deny, which only denies', () => {
    const deny = { id: 'decline', label: 'Deny', kind: 'deny' } as const;
    const stop = { id: 'cancel', label: 'Deny and stop', kind: 'cancel' } as const;
    const once = { id: 'accept', label: 'Allow once', kind: 'allow_once' } as const;
    const offered = (options: NonNullable<RuntimeRequest['options']>) =>
      approvalCard(request({ options })).buttons.map((b) => [b.option.id, b.label]);
    for (const options of [
      [once, deny, stop],
      [stop, once, deny],
    ]) {
      expect(offered(options)).toEqual([
        ['accept', 'Allow'],
        ['decline', 'Deny'],
      ]);
    }
    // The only way to say no is always there.
    expect(offered([once, stop])).toEqual([
      ['accept', 'Allow'],
      ['cancel', 'Deny'],
    ]);
  });

  it('given a question that only the person can answer should show its own answers', () => {
    const card = approvalCard(
      request({
        id: 'person:rq-1',
        kind: 'tool',
        title: 'Send “Offer” to Ana',
        detail: 'App: Mail\nMachine: studio\nAsked by: hand',
        options: [
          { id: 'once', label: 'Allow once', kind: 'allow_once' },
          { id: 'job', label: 'Allow for this job', kind: 'allow_session' },
          { id: 'no', label: "Don't allow", kind: 'deny' },
        ],
      }),
    );
    expect(card.title).toBe('Send “Offer” to Ana?');
    expect(card.buttons.map((b) => [b.label, b.role])).toEqual([
      ['Allow once', 'primary'],
      ['Allow for this job', 'secondary'],
      ["Don't allow", 'deny'],
    ]);
  });

  it('given a question that can be answered for good should show Always and Never too', () => {
    const card = approvalCard(
      request({
        id: 'person:rq-2',
        kind: 'tool',
        title: 'Press “Send” in Mail',
        detail: 'App: Mail',
        options: [
          { id: 'once', label: 'Allow once', kind: 'allow_once' },
          { id: 'job', label: 'Allow for this job', kind: 'allow_session' },
          { id: 'always', label: 'Always', kind: 'allow_always' },
          { id: 'no', label: "Don't allow", kind: 'deny' },
          { id: 'never', label: 'Never', kind: 'deny' },
        ],
      }),
    );
    expect(card.buttons.map((b) => [b.option.id, b.label, b.role])).toEqual([
      ['once', 'Allow once', 'primary'],
      ['job', 'Allow for this job', 'secondary'],
      ['always', 'Always', 'secondary'],
      ['no', "Don't allow", 'deny'],
      ['never', 'Never', 'deny'],
    ]);
  });

  it('given an edit approval should offer Apply, Apply all edits this session and Deny', () => {
    const card = approvalCard(
      request({
        kind: 'file_change',
        options: [
          { id: 'once', label: 'Yes', kind: 'allow_once' },
          { id: 'session', label: 'Yes, for the session', kind: 'allow_session' },
          { id: 'no', label: 'No', kind: 'deny' },
        ],
      }),
    );
    expect(card.title).toBe('Edit');
    expect(card.buttons.map((b) => b.label)).toEqual([
      'Apply',
      'Apply all edits this session',
      'Deny',
    ]);
  });

  it('given another tool should ask "{Tool}?" with one primary', () => {
    const card = approvalCard(
      request({
        kind: 'tool',
        title: 'WebFetch',
        options: [
          { id: 'a', label: 'Allow for this site', kind: 'allow_always' },
          { id: 'd', label: 'Reject', kind: 'deny' },
        ],
      }),
    );
    expect(card.title).toBe('WebFetch?');
    expect(card.buttons.filter((b) => b.role === 'primary')).toHaveLength(1);
    expect(card.buttons.map((b) => b.label)).toEqual(['Allow for this site', 'Deny']);
  });

  it('given a request reason should carry it, trimmed, as the card reason', () => {
    const card = approvalCard(
      request({
        detail: 'rm -rf "$(mktemp -d)"',
        reason: '  Dangerous rm operation on statically-unresolvable target ',
      }),
    );
    expect(card.title).toBe('Run this command?');
    expect(card.reason).toBe('Dangerous rm operation on statically-unresolvable target');
  });

  it('given a plain title containing " — " should show it whole and find no reason in it', () => {
    const card = approvalCard(request({ kind: 'tool', title: 'Write — draft notes' }));
    expect(card.title).toBe('Write — draft notes?');
    expect(card.reason).toBeNull();
  });

  it('given an empty or whitespace reason should have no reason', () => {
    expect(approvalCard(request({ reason: '' })).reason).toBeNull();
    expect(approvalCard(request({ reason: ' \n ' })).reason).toBeNull();
    expect(approvalCard(request({ kind: 'tool', title: 'WebFetch' })).reason).toBeNull();
  });

  it('given a question with a reason should show no reason', () => {
    const card = approvalCard(
      request({
        kind: 'question',
        title: 'Question',
        reason: 'Because',
        questions: [
          {
            id: 'q',
            question: 'Which?',
            options: [{ label: 'A' }],
            multi_select: false,
            allow_custom: false,
          },
        ],
      }),
    );
    expect(card.title).toBe('Which?');
    expect(card.reason).toBeNull();
  });

  it('given a plan should offer Start building and Keep planning', () => {
    const card = approvalCard(
      request({
        kind: 'plan',
        options: [
          { id: 'y', label: 'Yes', kind: 'allow_once' },
          { id: 'n', label: 'No', kind: 'deny' },
        ],
      }),
    );
    expect(card.title).toBe('Plan');
    expect(card.buttons.map((b) => b.label)).toEqual(['Start building', 'Keep planning']);
  });

  it('given a question should title the card with the question', () => {
    const card = approvalCard(
      request({
        kind: 'question',
        questions: [
          {
            id: 'q',
            question: 'Which apps first?',
            options: [],
            multi_select: false,
            allow_custom: true,
          },
        ],
      }),
    );
    expect(card).toMatchObject({ kind: 'question', title: 'Which apps first?', buttons: [] });
  });
});

describe('planSteps', () => {
  it('given a numbered or bulleted plan should list its steps', () => {
    expect(
      planSteps('Plan:\n1. Split the view\n2. Group tool calls\n   per burst\n- Ship'),
    ).toEqual(['Split the view', 'Group tool calls per burst', 'Ship']);
    expect(planSteps('Just a paragraph.')).toBeNull();
  });
});

describe('queuedChipText', () => {
  it('given a queued message should quote it on one line', () => {
    expect(queuedChipText('Also update\nthe Linux guide ')).toBe('“Also update the Linux guide”');
  });
});

describe('headerTier', () => {
  it('given pane widths should pick each tier at its breakpoint', () => {
    expect(headerTier(900)).toBe('full');
    expect(headerTier(600)).toBe('full');
    expect(headerTier(599.5)).toBe('compact');
    expect(headerTier(440)).toBe('compact');
    expect(headerTier(439)).toBe('tight');
    expect(headerTier(320)).toBe('tight');
    expect(headerTier(319)).toBe('minimal');
    expect(headerTier(0)).toBe('minimal');
  });

  it('given each tier should keep cost, plan and shells in the row only to the compact width', () => {
    expect(showsSecondaryChips('full')).toBe(true);
    expect(showsSecondaryChips('compact')).toBe(true);
    expect(showsSecondaryChips('tight')).toBe(false);
    expect(showsSecondaryChips('minimal')).toBe(false);
  });
});

describe('statusLabel', () => {
  const running = (startedAt: number) =>
    chatStatus(
      {
        ...base,
        turn: { id: 't', status: 'running', acknowledged: true, started_at_ms: startedAt },
      },
      72_000,
    );
  const paused = (activity: NonNullable<NonNullable<Snapshot['session']>['activity']>) =>
    chatStatus(
      {
        ...base,
        turn: { id: 't', status: 'running', acknowledged: true, started_at_ms: 0 },
        session: { activity },
      },
      21_000,
    );

  it('given each tier the status should drop its word before its timer', () => {
    const working = running(0);
    expect(statusLabel(working, 'full')).toBe('Working · 1:12');
    expect(statusLabel(working, 'compact')).toBe('1:12');
    expect(statusLabel(working, 'tight')).toBeNull();
    expect(statusLabel(working, 'minimal')).toBeNull();
    const ready = chatStatus(null, 0);
    expect(statusLabel(ready, 'full')).toBe('Ready');
    expect(statusLabel(ready, 'compact')).toBeNull();
    const waiting: ChatStatus = {
      kind: 'waiting',
      label: 'Waiting for you',
      accessibleLabel: 'Status: Waiting for you',
      spinner: false,
    };
    expect(statusLabel(waiting, 'compact')).toBeNull();
    const retrying = paused({
      kind: 'retrying',
      message: '',
      attempt: 2,
      max_attempts: 5,
      since_ms: 13_000,
    });
    expect(statusLabel(retrying, 'compact')).toBe('0:08');
    const reviewing = chatStatus(
      { ...base, turn: { id: 't', status: 'running', acknowledged: true, started_at_ms: 0 } },
      72_000,
      true,
    );
    expect(statusLabel(reviewing, 'compact')).toBe('1:12');
    expect(statusLabel(paused({ kind: 'overloaded', message: '', since_ms: 0 }), 'compact')).toBe(
      null,
    );
  });

  it('given a compaction the status should keep its word to the tight width', () => {
    const compacting = paused({ kind: 'compacting', message: '', since_ms: 0 });
    expect(statusLabel(compacting, 'full')).toBe('Compacting · 0:21');
    expect(statusLabel(compacting, 'compact')).toBe('Compacting · 0:21');
    expect(statusLabel(compacting, 'tight')).toBe('Compacting');
    expect(statusLabel(compacting, 'minimal')).toBeNull();
    expect(compacting.accessibleLabel).toBe('Status: Compacting');
  });
});

describe('contextLine', () => {
  const line = (
    used: number,
    {
      window = 200_000,
      compactAt = 167_000,
      compacting = false,
    }: { window?: number | null; compactAt?: number | null; compacting?: boolean } = {},
  ) =>
    contextLine(
      {
        context_used: used,
        ...(window === null ? {} : { context_window: window }),
        ...(compactAt === null ? {} : { compact_at: compactAt }),
      },
      compacting,
    );

  it('given low, mid and near-compaction usage should fill and colour against the mark', () => {
    const low = line(24_000);
    expect(low?.fraction).toBeCloseTo(0.12, 4);
    expect(low?.mark).toBeCloseTo(0.835, 4);
    expect(low?.tone).toBe('room');
    expect(line(110_000)?.tone).toBe('room');
    expect(line(125_250)?.tone).toBe('near');
    expect(line(158_000)?.tone).toBe('near');
    expect(line(158_650)?.tone).toBe('critical');
    expect(line(199_000)?.tone).toBe('critical');
    expect(line(400_000)?.fraction).toBe(1);
  });

  it('given no reported compaction point should show no mark and a neutral fill', () => {
    const codex = line(160_000, { window: 258_400, compactAt: null });
    expect(codex?.mark).toBeNull();
    expect(codex?.tone).toBe('neutral');
    expect(codex?.helpText).toBe('160k of 258k');
    expect(codex?.accessibleLabel).toBe('Context used: 62 percent of 258k tokens.');
    expect(line(10, { compactAt: 300_000 })?.mark).toBeNull();
    expect(line(10, { compactAt: 0 })?.mark).toBeNull();
  });

  it('given no window should keep the plain border', () => {
    expect(line(50_000, { window: null })).toBeNull();
    expect(line(50_000, { window: 0 })).toBeNull();
    expect(contextLine(undefined)).toBeNull();
  });

  it('given a compaction should turn the fill to the accent', () => {
    expect(line(165_000, { compacting: true })?.tone).toBe('compacting');
  });

  it('given a mark should say how far it is in the help and to screen readers', () => {
    const mid = line(110_000);
    expect(mid?.helpText).toBe('110k of 200k · compacts at 167k (57k left)');
    expect(mid?.accessibleLabel).toBe('Context used: 55 percent of 200k tokens. Compacts at 167k.');
    expect(line(170_000)?.helpText).toBe('170k of 200k · compacts at 167k (0 left)');
  });

  it('given the compaction point should name it in the usage caption', () => {
    const summary = (compact_at?: number) =>
      usageSummary({
        ...base,
        session: {
          usage: {
            context_used: 110_000,
            context_window: 200_000,
            ...(compact_at === undefined ? {} : { compact_at }),
          },
        },
      });
    expect(summary(167_000)?.caption).toBe('context used · compacts at 167k');
    expect(summary(167_000)?.compactAt).toBe(167_000);
    expect(summary()?.caption).toBe('context used');
  });
});

describe('compaction text', () => {
  it('given the agent’s stats should say what the compaction did', () => {
    const stats = {
      trigger: 'auto' as const,
      tokens_before: 165_200,
      tokens_after: 13_600,
      duration_ms: 24_000,
    };
    expect(compactionDivider(stats)).toBe('Compacted automatically · 165k → 13.6k tokens · 0:24');
    expect(compactionDividerLabel(stats)).toBe(
      'Compacted automatically, 165k to 13.6k tokens, 0:24',
    );
    expect(
      compactionDivider({
        trigger: 'manual',
        tokens_before: 38_596,
        tokens_after: 13_557,
        duration_ms: 5_339,
      }),
    ).toBe('Compacted · 38.6k → 13.6k tokens · 0:05');
    expect(compactionDivider({ trigger: 'manual' })).toBe('Compacted');
    expect(compactionDivider({ duration_ms: 4_400 })).toBe('Compacted · 0:04');
  });

  it('given no stats should keep the divider’s words', () => {
    expect(compactionDivider(undefined)).toBe('Earlier messages summarized');
    expect(compactionDivider({})).toBe('Earlier messages summarized');
    expect(compactionDividerLabel(undefined)).toBe('Earlier messages summarized');
  });

  it('given a compacting activity should show the live row with its time', () => {
    expect(compactingSince({ kind: 'compacting', message: '', since_ms: 1000 })).toBe(1000);
    expect(compactingSince({ kind: 'retrying', message: '', since_ms: 1000 })).toBeNull();
    expect(compactingSince(undefined)).toBeNull();
    expect(compactionLiveTitle(21)).toBe('Compacting the conversation · 0:21');
    expect(compactionLiveDetail('Claude', 165_000)).toBe(
      "Claude is summarizing earlier messages (165k tokens) to free its context. It carries on when it's done.",
    );
    expect(compactionLiveDetail('Codex', undefined)).toBe(
      "Codex is summarizing earlier messages to free its context. It carries on when it's done.",
    );
    expect(compactionLiveDetail('Codex', 0)).toBe(
      "Codex is summarizing earlier messages to free its context. It carries on when it's done.",
    );
  });
});
