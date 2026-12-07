import { describe, expect, it } from 'vitest';
import type { RuntimeRequest, Snapshot } from '../protocol';
import {
  accountPlan,
  agentDisplayName,
  agentLoginCommand,
  approvalCard,
  chatBanners,
  chatCost,
  chatStatus,
  currentModeLabel,
  currentModelLabel,
  headerText,
  mcpSummary,
  planSteps,
  queuedChipText,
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
  it('given an agent type should use its short display name, else the configured name', () => {
    expect(agentDisplayName('claude', 'ag-1')).toBe('Claude');
    expect(agentDisplayName('codex', '')).toBe('Codex');
    expect(agentDisplayName('opencode', '')).toBe('OpenCode');
    expect(agentDisplayName('gemini', 'Gem')).toBe('Gem');
    expect(agentDisplayName('gemini', '')).toBe('Gemini');
  });

  it('given a known agent should name its own login command', () => {
    expect(agentLoginCommand('codex')).toBe('codex login');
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

  it('given a safety-check reason in the title should carry it as the card reason', () => {
    const card = approvalCard(
      request({
        title: 'Bash — Dangerous rm operation on statically-unresolvable target',
        detail: 'rm -rf "$(mktemp -d)"',
      }),
    );
    expect(card.title).toBe('Run this command?');
    expect(card.reason).toBe('Dangerous rm operation on statically-unresolvable target');
  });

  it('given a tool title with a reason should ask about the tool and carry the reason apart', () => {
    const card = approvalCard(
      request({ kind: 'tool', title: 'Write — Path is outside the working directory' }),
    );
    expect(card.title).toBe('Write?');
    expect(card.reason).toBe('Path is outside the working directory');
  });

  it('given a structured reason should use it and keep the title whole', () => {
    const card = approvalCard({
      ...request({ kind: 'tool', title: 'Write — draft' }),
      reason: '  Path is outside the working directory ',
    });
    expect(card.title).toBe('Write — draft?');
    expect(card.reason).toBe('Path is outside the working directory');
  });

  it('given an empty structured reason should have no reason and not split the title', () => {
    const card = approvalCard({ ...request({ title: 'Bash — x' }), reason: ' ' });
    expect(card.reason).toBeNull();
  });

  it('given a title without a reason should have no reason', () => {
    expect(approvalCard(request({ title: 'Bash' })).reason).toBeNull();
    expect(approvalCard(request({ title: 'Bash — ' })).reason).toBeNull();
    expect(approvalCard(request({ kind: 'tool', title: 'WebFetch' })).reason).toBeNull();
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
