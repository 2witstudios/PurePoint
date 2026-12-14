import { describe, expect, it } from 'vitest';
import type { Event, Item, Question, RuntimeRequest, Snapshot } from '../protocol';
import {
  applyConversationEvent,
  collectAnswers,
  diffCounts,
  pickChoice,
  questionAnswer,
  questionCounter,
  questionKeyAction,
  questionKeyLabel,
  questionShortcut,
  questionSteps,
  pagerAcceptsTap,
  pagerAdvance,
  pagerCancelAdvance,
  pagerGo,
  pagerPicked,
  startPager,
  advancesOnPick,
  agentHealthSummary,
  isConversationStarting,
  opensAgentsAsChat,
  setOpensAgentsAsChat,
  spawnMode,
  turnFailureText,
} from './conversation.ts';
// The one stream every client is tested against. The daemon's own tests build it from recorded
// agent sessions and fail if this file is out of date (crates/pu-core/src/conversation/replay.rs);
// the macOS app's ConversationModelTests replays the same file.
import stream from '../../../../../crates/pu-core/tests/fixtures/conversation/shared-stream.json';

const recorded = stream as unknown as {
  initial: Snapshot;
  updates: { revision: number; now_ms: number; event: Event }[];
  final: Snapshot;
};

const base: Snapshot = {
  schema_version: 1,
  agent_id: 'ag-1',
  revision: 0,
  thread: { driver: 'claude' },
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

const pending: RuntimeRequest = {
  id: 'r1',
  kind: 'command',
  title: 'Run a command',
  status: 'pending',
};

describe('applyConversationEvent', () => {
  it('keeps the provider goal across unrelated updates and clears it when confirmed', () => {
    const active = applyConversationEvent(base, {
      type: 'session_info',
      session: { goal: { current: { objective: 'Verify history', status: 'active' } } },
    });
    const renamed = applyConversationEvent(active, {
      type: 'session_info',
      session: { title: 'Native session' },
    });
    expect(renamed.session?.goal?.current?.objective).toBe('Verify history');
    const cleared = applyConversationEvent(renamed, {
      type: 'session_info',
      session: { goal: {} },
    });
    expect(cleared.session?.goal).toEqual({});
    expect(cleared.session?.title).toBe('Native session');
  });

  it('given every update of the shared stream should arrive at the snapshot the daemon holds', () => {
    let snapshot = recorded.initial;
    for (const update of recorded.updates) {
      snapshot = {
        ...applyConversationEvent(snapshot, update.event, update.now_ms),
        revision: update.revision,
      };
    }

    // Applied at the daemon's times, even the times match.
    expect(snapshot).toEqual(recorded.final);
    expect(recorded.updates.map((u) => u.event.type)).toEqual(
      expect.arrayContaining([
        'turn_acknowledged',
        'capabilities',
        'request',
        'text_delta',
        'session_info',
        'queued',
        'unqueued',
      ]),
    );
    expect(snapshot.items.map((item) => item.type)).toEqual(
      expect.arrayContaining(['web_search', 'compaction', 'subagent', 'file_change']),
    );
    expect(snapshot.items.find((item) => item.parent_item_id !== undefined)?.parent_item_id).toBe(
      'v17:agent',
    );
    expect(snapshot.turn?.usage?.total?.output_tokens).toBe(400);
    expect(snapshot.session?.usage?.compact_at).toBe(167_000);
    const compaction = snapshot.items.find((item) => item.type === 'compaction');
    expect(compaction?.type === 'compaction' ? compaction.stats : undefined).toEqual({
      trigger: 'auto',
      tokens_before: 165_200,
      tokens_after: 13_600,
      duration_ms: 24_000,
    });
    expect(snapshot.queued).toEqual([
      { id: 'q2', text: 'then run the linter', state: 'handed_over' },
    ]);
    expect(snapshot.session?.rate_limit?.utilization).toBe(0.93);
  });

  it('given a protocol 16 snapshot should fold new events onto it', () => {
    // `base` is what a protocol 16 daemon sent: no session, queue or newer capabilities.
    const v16 = base;
    expect(v16.session).toBeUndefined();
    expect(v16.queued).toBeUndefined();

    const next = applyConversationEvent(v16, {
      type: 'queued',
      message: { id: 'q1', text: 'next', state: 'held' },
    });

    expect(next.queued).toEqual([{ id: 'q1', text: 'next', state: 'held' }]);
    expect(next.capabilities.steer).toBeUndefined();
  });

  it('given a partial session update should change only the fields it names', () => {
    const first = applyConversationEvent(base, {
      type: 'session_info',
      session: {
        title: 'Fix the parser',
        current_model: 'opus',
        models: [{ id: 'opus', label: 'Opus' }],
      },
    });

    const second = applyConversationEvent(first, {
      type: 'session_info',
      session: { current_model: 'sonnet' },
    });

    expect(second.session).toEqual({
      title: 'Fix the parser',
      current_model: 'sonnet',
      models: [{ id: 'opus', label: 'Opus' }],
    });
    expect(applyConversationEvent(base, { type: 'session_info', session: {} }).session).toBe(
      undefined,
    );
  });

  it('given queued messages should keep their order, replace by id and drop unqueued ones', () => {
    let snapshot = base;
    for (const event of [
      { type: 'queued', message: { id: 'q1', text: 'one', state: 'held' } },
      { type: 'queued', message: { id: 'q2', text: 'two', state: 'held' } },
      { type: 'queued', message: { id: 'q1', text: 'one, edited', state: 'handed_over' } },
      { type: 'unqueued', id: 'q2' },
    ] as Event[]) {
      snapshot = applyConversationEvent(snapshot, event);
    }

    expect(snapshot.queued).toEqual([{ id: 'q1', text: 'one, edited', state: 'handed_over' }]);
    const unknown = applyConversationEvent(snapshot, { type: 'unqueued', id: 'q9' });
    expect(unknown).toBe(snapshot);
    expect(applyConversationEvent(snapshot, { type: 'unqueued', id: 'q1' }).queued).toBeUndefined();
  });

  it('given an item without times should stamp first sight and the end of running', () => {
    const message = (text: string, status: Item['status']): Event => ({
      type: 'item',
      item: { id: 'm1', status, type: 'assistant_message', text },
    });

    let snapshot = applyConversationEvent(base, message('he', 'running'), 10);
    snapshot = applyConversationEvent(snapshot, message('hel', 'running'), 20);
    expect(snapshot.items[0]).toMatchObject({ started_at_ms: 10 });
    expect(snapshot.items[0]).not.toHaveProperty('ended_at_ms');
    snapshot = applyConversationEvent(snapshot, message('hello', 'completed'), 30);
    snapshot = applyConversationEvent(snapshot, message('hello!', 'completed'), 40);

    expect(snapshot.items[0]).toMatchObject({ started_at_ms: 10, ended_at_ms: 30 });
  });

  it('given a turn that ends should stamp the items it closes and keep its usage', () => {
    let snapshot = applyConversationEvent(base, { type: 'turn_started', turn_id: 't1' }, 1);
    snapshot = applyConversationEvent(
      snapshot,
      { type: 'item', item: { id: 'r1', status: 'running', type: 'reasoning', text: '' } },
      2,
    );

    snapshot = applyConversationEvent(
      snapshot,
      {
        type: 'turn_ended',
        turn_id: 't1',
        status: 'completed',
        usage: {
          total: {
            input_tokens: 1,
            output_tokens: 2,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
          },
          context_used: 3,
          cost: { amount: 0.5, currency: 'USD' },
        },
      },
      9,
    );

    expect(snapshot.items[0]).toMatchObject({ status: 'completed', ended_at_ms: 9 });
    expect(snapshot.turn).toMatchObject({
      ended_at_ms: 9,
      usage: { total: { output_tokens: 2 }, cost: { currency: 'USD' } },
    });
  });

  it('given a turn that starts should be starting until the agent takes the message', () => {
    const started = applyConversationEvent(base, { type: 'turn_started', turn_id: 't1' });
    expect(isConversationStarting(started)).toBe(true);

    const taken = applyConversationEvent(started, { type: 'turn_acknowledged', turn_id: 't1' });

    expect(isConversationStarting(taken)).toBe(false);
    expect(taken.turn?.status).toBe('running');
  });

  it('given an event type added after this client should change nothing', () => {
    const before = applyConversationEvent(base, { type: 'turn_started', turn_id: 't1' });
    const unknown = { type: 'something_new', detail: 1 } as unknown as Event;

    const after = applyConversationEvent(before, unknown);

    expect(after).toBe(before);
  });

  it('given text for an item type added after this client should keep the item as it was', () => {
    const hologram = { id: 'h1', status: 'running', type: 'hologram' } as unknown as Item;
    const withItem = applyConversationEvent(base, { type: 'item', item: hologram });

    const after = applyConversationEvent(withItem, {
      type: 'text_delta',
      item_id: 'h1',
      text: 'more',
    });

    expect(after.items).toEqual(withItem.items);
    expect(after.items[0]).toMatchObject(hologram);
  });

  it('given an acknowledgement for another turn should change nothing', () => {
    const started = applyConversationEvent(base, { type: 'turn_started', turn_id: 't1' });

    expect(applyConversationEvent(started, { type: 'turn_acknowledged', turn_id: 't0' })).toBe(
      started,
    );
  });

  it('given a turn refused for a usage limit should keep why and when it resets', () => {
    const started = applyConversationEvent(base, { type: 'turn_started', turn_id: 't1' });

    const ended = applyConversationEvent(started, {
      type: 'turn_ended',
      turn_id: 't1',
      status: 'failed',
      error: 'limit reached',
      failure: 'usage_limit',
      retry_at_ms: 2_000,
    });

    expect(ended.turn).toMatchObject({ failure: 'usage_limit', retry_at_ms: 2_000 });
  });

  it('given capabilities the agent reports later should replace the ones assumed', () => {
    const next = applyConversationEvent(base, {
      type: 'capabilities',
      capabilities: { ...base.capabilities, interrupt: false },
    });

    expect(next.capabilities.interrupt).toBe(false);
  });

  it('given an item whose id is already present should replace it, not add a second', () => {
    const running = applyConversationEvent(base, {
      type: 'item',
      item: { id: 'c1', status: 'running', type: 'command', command: 'ls', output: '' },
    });

    const done = applyConversationEvent(running, {
      type: 'item',
      item: { id: 'c1', status: 'completed', type: 'command', command: 'ls', output: 'a.txt' },
    });

    expect(done.items).toHaveLength(1);
    expect(done.items[0]).toMatchObject({ status: 'completed', output: 'a.txt' });
  });

  it('given a delta for a command should append to its output', () => {
    const running = applyConversationEvent(base, {
      type: 'item',
      item: { id: 'c1', status: 'running', type: 'command', command: 'ls', output: 'a' },
    });

    const next = applyConversationEvent(running, { type: 'text_delta', item_id: 'c1', text: 'b' });

    expect(next.items[0]).toMatchObject({ output: 'ab' });
  });

  it('given a turn that ends should close running items and clear pending requests', () => {
    let snapshot = applyConversationEvent(base, { type: 'turn_started', turn_id: 't1' });
    snapshot = applyConversationEvent(snapshot, {
      type: 'item',
      item: { id: 'm1', status: 'running', type: 'assistant_message', text: 'partial' },
    });
    snapshot = applyConversationEvent(snapshot, { type: 'request', request: pending });

    const ended = applyConversationEvent(snapshot, {
      type: 'turn_ended',
      turn_id: 't1',
      status: 'interrupted',
    });

    expect(ended.turn?.status).toBe('interrupted');
    expect(ended.items[0]?.status).toBe('cancelled');
    expect(ended.requests).toEqual([]);
  });

  it('given a newer copy of a pending request should replace it where it stands', () => {
    let snapshot = applyConversationEvent(base, { type: 'request', request: pending });
    snapshot = applyConversationEvent(snapshot, {
      type: 'request',
      request: { ...pending, id: 'r2' },
    });

    const updated = applyConversationEvent(snapshot, {
      type: 'request',
      request: { ...pending, title: 'Run this command' },
    });

    expect(updated.requests.map((request) => request.id)).toEqual(['r1', 'r2']);
    expect(updated.requests[0]?.title).toBe('Run this command');
  });

  it('given a request that is no longer pending should stop showing it', () => {
    const waiting = applyConversationEvent(base, { type: 'request', request: pending });

    const resolved = applyConversationEvent(waiting, {
      type: 'request',
      request: { ...pending, status: 'resolved' },
    });

    expect(resolved.requests).toEqual([]);
  });
});

describe('collectAnswers', () => {
  const question: RuntimeRequest = {
    id: 'r2',
    kind: 'question',
    title: 'Question',
    status: 'pending',
    questions: [
      {
        id: 'q0',
        question: 'Which?',
        options: [{ label: 'A' }, { label: 'B' }],
        multi_select: true,
        allow_custom: true,
      },
      { id: 'q1', question: 'Why?', options: [], multi_select: false, allow_custom: true },
    ],
  };

  it('given picks out of order and typed text should list picks in the agent’s order then the text', () => {
    const answers = collectAnswers(question, { q0: ['B', 'A'] }, { q0: ' other ', q1: '' });

    expect(answers).toEqual({ q0: ['A', 'B', 'other'] });
  });

  it('given typed text on a single-choice question should send the text instead of the pick', () => {
    const single: RuntimeRequest = {
      ...question,
      questions: [
        {
          id: 'q0',
          question: 'Which?',
          options: [{ label: 'A' }, { label: 'B' }],
          multi_select: false,
          allow_custom: true,
        },
      ],
    };

    expect(collectAnswers(single, { q0: ['A'] }, { q0: ' iPhone ' })).toEqual({ q0: ['iPhone'] });
  });
});

describe('questionAnswer', () => {
  const closed: Question = {
    id: 'q',
    question: 'Which?',
    options: [{ label: 'A' }, { label: 'B' }],
    multi_select: true,
    allow_custom: false,
  };

  it('given typed text where the agent takes no custom answer should ignore it', () => {
    expect(questionAnswer(closed, [], 'C')).toEqual([]);
  });

  it('given a question without options should take the typed text', () => {
    expect(questionAnswer({ ...closed, options: [] }, [], ' why ')).toEqual(['why']);
  });
});

describe('pickChoice', () => {
  const radio: Question = {
    id: 'q',
    question: '?',
    options: [{ label: 'A' }, { label: 'B' }],
    multi_select: false,
    allow_custom: false,
  };
  const check: Question = { ...radio, multi_select: true };

  it('given a single-choice question should replace the pick', () => {
    expect(pickChoice(radio, ['A'], 'B')).toEqual(['B']);
    expect(pickChoice(radio, ['A'], 'A')).toEqual(['A']);
  });

  it('given a multi-select question should toggle the pick', () => {
    expect(pickChoice(check, ['A'], 'A')).toEqual([]);
    expect(pickChoice(check, ['A'], 'B')).toEqual(['A', 'B']);
  });
});

describe('question pages', () => {
  const page = (id: string, multi = false): Question => ({
    id,
    question: `${id}?`,
    options: [{ label: 'A' }, { label: 'B' }],
    multi_select: multi,
    allow_custom: false,
  });
  const first = page('a');
  const last = page('b');
  const multi = page('c', true);
  const questions = [first, last, multi];

  it('given the second page with the first answered should mark answered, current and open steps', () => {
    expect(questionSteps(questions, 1, { a: ['A'], c: [] }, {})).toEqual([
      'answered',
      'current',
      'open',
    ]);
  });

  it('given several questions should count the page, and given one should show no counter', () => {
    expect(questionCounter(1, 3)).toBe('2 of 3');
    expect(questionCounter(0, 1)).toBeNull();
  });

  it('given a single-choice pick before the last page should move on, and otherwise stay', () => {
    expect(advancesOnPick(first, 0, 3)).toBe(true);
    expect(advancesOnPick(last, 1, 2)).toBe(false);
    expect(advancesOnPick(multi, 0, 3)).toBe(false);
  });

  it('given a number key should pick the matching option, and ignore keys past the list', () => {
    expect(questionShortcut('1', 2)).toBe(0);
    expect(questionShortcut('2', 2)).toBe(1);
    expect(questionShortcut('3', 2)).toBeNull();
    expect(questionShortcut('0', 9)).toBeNull();
    expect(questionShortcut('a', 9)).toBeNull();
  });
});

describe('questionKeyAction', () => {
  const at = {
    modified: false,
    composing: false,
    inField: false,
    enabled: true,
    canGoOn: true,
    page: 1,
    optionCount: 3,
  };

  it('given a number key should pick, Enter should go on and Escape should go back', () => {
    expect(questionKeyAction({ ...at, key: '2' })).toEqual({ kind: 'pick', index: 1 });
    expect(questionKeyAction({ ...at, key: 'Enter' })).toEqual({ kind: 'go-on' });
    expect(questionKeyAction({ ...at, key: 'Escape' })).toEqual({ kind: 'back' });
  });

  it('given a held Ctrl, Meta or Alt should leave the key to the app', () => {
    expect(questionKeyAction({ ...at, key: '1', modified: true })).toBeNull();
    expect(questionKeyAction({ ...at, key: 'Enter', modified: true })).toBeNull();
  });

  it('given typing in the text field should take only Enter, and not while composing', () => {
    const typing = { ...at, inField: true };
    expect(questionKeyAction({ ...typing, key: '1' })).toBeNull();
    expect(questionKeyAction({ ...typing, key: 'Escape' })).toBeNull();
    expect(questionKeyAction({ ...typing, key: 'Enter' })).toEqual({ kind: 'go-on' });
    expect(questionKeyAction({ ...typing, key: 'Enter', composing: true })).toBeNull();
  });

  it('given a card that is sending should ignore every key', () => {
    expect(questionKeyAction({ ...at, key: 'Escape', enabled: false })).toBeNull();
    expect(questionKeyAction({ ...at, key: '1', enabled: false })).toBeNull();
  });

  it('given the first page or an unanswered page should neither go back nor on', () => {
    expect(questionKeyAction({ ...at, key: 'Escape', page: 0 })).toBeNull();
    expect(questionKeyAction({ ...at, key: 'Enter', canGoOn: false })).toBeNull();
  });
});

describe('questionKeyLabel', () => {
  it('given the first nine options should number them, and given more should leave them blank', () => {
    expect(questionKeyLabel(0)).toBe('1');
    expect(questionKeyLabel(8)).toBe('9');
    expect(questionKeyLabel(9)).toBeNull();
  });
});

describe('question pager', () => {
  const radio: Question = {
    id: 'q',
    question: '?',
    options: [{ label: 'A' }],
    multi_select: false,
    allow_custom: true,
  };

  it('given a single-choice pick should move on once the delay passes', () => {
    const picked = pagerPicked(startPager(), radio, 3);
    expect(pagerAdvance(picked, 3, 1000).page).toBe(1);
  });

  it('given Back or Escape before the delay passes should cancel the move', () => {
    const onSecond = pagerGo(startPager(), 1, 3);
    const picked = pagerPicked(onSecond, radio, 3);
    const back = pagerGo(picked, 0, 3);
    expect(pagerAdvance(back, 3, 200).page).toBe(0);
  });

  it('given typing into Something else before the delay passes should stay on the page', () => {
    const typing = pagerCancelAdvance(pagerPicked(startPager(), radio, 3));
    expect(pagerAdvance(typing, 3, 200).page).toBe(0);
  });

  it('given a single-choice pick on the last page should neither move nor send', () => {
    const last = pagerGo(startPager(), 2, 3);
    expect(pagerAdvance(pagerPicked(last, radio, 3), 3, 1000).page).toBe(2);
  });

  it('given a click just after a pick moved the card on should ignore it as a double-click', () => {
    const advanced = pagerAdvance(pagerPicked(startPager(), radio, 3), 3, 1000);
    expect(pagerAcceptsTap(advanced, 1100)).toBe(false);
    expect(pagerAcceptsTap(advanced, 1300)).toBe(true);
  });

  it('given Next or Back should take the next click at once', () => {
    expect(pagerAcceptsTap(pagerGo(startPager(), 1, 3), 0)).toBe(true);
    expect(pagerAcceptsTap(startPager(), 0)).toBe(true);
  });
});

describe('diffCounts', () => {
  it('given a diff should count its added and removed lines', () => {
    expect(diffCounts('-old\n+new\n+more\n same\n')).toEqual({ added: 2, removed: 1 });
  });
});

describe('spawnMode', () => {
  test('given a missing preference should leave the choice to the daemon', () => {
    const storage = { getItem: () => null };
    expect(spawnMode(opensAgentsAsChat(storage))).toBeNull();
  });

  test('given a stored opt-out should explicitly request terminal mode', () => {
    const settings = new Map<string, string>();
    const storage = {
      getItem: (key: string) => settings.get(key) ?? null,
      setItem: (key: string, value: string) => settings.set(key, value),
    };
    setOpensAgentsAsChat(false, storage);
    expect(spawnMode(opensAgentsAsChat(storage))).toBe('terminal');
    setOpensAgentsAsChat(true, storage);
    expect(spawnMode(opensAgentsAsChat(storage))).toBeNull();
  });
});

describe('turnFailureText', () => {
  const failed = { id: 't1', acknowledged: true, started_at_ms: 0, status: 'failed' as const };

  it('given a usage limit with a reset time should say which agent and that it resets', () => {
    const text = turnFailureText(
      { ...failed, error: 'limit reached', failure: 'usage_limit', retry_at_ms: 10_000 },
      'claude',
      5_000,
    );

    expect(text).toContain('Claude Code has reached its usage limit. It resets');
    expect(text).toContain('limit reached');
  });

  it('given a reset time already past should not promise a reset', () => {
    const text = turnFailureText(
      { ...failed, failure: 'usage_limit', retry_at_ms: 1_000 },
      'codex',
      5_000,
    );

    expect(text).toBe('Codex has reached its usage limit. The turn failed.');
  });

  it('given a sign-in failure should say to sign in and send again', () => {
    expect(turnFailureText({ ...failed, error: '401', failure: 'auth' }, 'codex')).toBe(
      'Codex is not signed in. Sign in from a terminal, then send the message again. 401',
    );
  });

  it('given any other failure should give the agent’s own words', () => {
    expect(turnFailureText({ ...failed, error: 'boom', failure: 'other' }, 'claude')).toBe('boom');
  });

  it('given a turn that did not fail should say nothing', () => {
    expect(turnFailureText({ ...failed, status: 'interrupted' }, 'claude')).toBeNull();
    expect(turnFailureText(undefined, 'claude')).toBeNull();
  });
});

describe('agentHealthSummary', () => {
  it('given an agent that is not installed should say only that', () => {
    expect(
      agentHealthSummary({
        agent: 'codex',
        installed: false,
        chat: 'unknown',
        chat_fallback_reason: 'agent program not found',
      }),
    ).toBe('Not installed');
  });

  it('given a signed-in agent that can chat should say so', () => {
    expect(
      agentHealthSummary({
        agent: 'claude',
        installed: true,
        version: '2.1.333',
        signed_in: true,
        chat: 'supported',
      }),
    ).toBe('Version 2.1.333 · signed in · opens as a chat');
  });

  it('shows a launch flag that makes the default open in a terminal', () => {
    expect(
      agentHealthSummary({
        agent: 'codex',
        installed: true,
        chat: 'supported',
        chat_fallback_reason: "launch flag --profile isn't supported in chat",
      }),
    ).toBe("Installed · opens in a terminal (launch flag --profile isn't supported in chat)");
  });

  it('given a program too old for chats should say it opens in a terminal', () => {
    expect(
      agentHealthSummary({
        agent: 'claude',
        installed: true,
        version: '0.2.9',
        chat: 'unsupported',
      }),
    ).toBe('Version 0.2.9 · too old to open as a chat, so it opens in a terminal');
  });
});
