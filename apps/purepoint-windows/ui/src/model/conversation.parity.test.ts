import { describe, expect, it } from 'vitest';
import type { Activity, RateLimitWindow, Snapshot } from '../protocol';
import {
  applyConversationEvent,
  mergeSessionInfo,
  mostConstrained,
  rateLimitStatus,
} from './conversation.ts';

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

const retrying: Activity = {
  kind: 'retrying',
  message: 'Overloaded; retrying',
  attempt: 2,
  max_attempts: 10,
  since_ms: 2,
};

function window(
  id: string,
  status: RateLimitWindow['status'],
  utilization?: number,
): RateLimitWindow {
  return { id, label: id, status, ...(utilization === undefined ? {} : { utilization }) };
}

describe('rateLimitStatus', () => {
  it('derives a status from utilization alone', () => {
    expect(rateLimitStatus(undefined, undefined)).toBe('ok');
    expect(rateLimitStatus(undefined, 0.79)).toBe('ok');
    expect(rateLimitStatus(undefined, 0.8)).toBe('warning');
    expect(rateLimitStatus(undefined, 1)).toBe('limited');
  });

  it('keeps a reported status unless ok contradicts the number', () => {
    expect(rateLimitStatus('limited', 0.1)).toBe('limited');
    expect(rateLimitStatus('ok', 0.92)).toBe('warning');
  });
});

describe('mostConstrained', () => {
  it('ranks status before use', () => {
    const weekly = { ...window('weekly', 'warning', 0.85), resets_at_ms: 9_000 };
    expect(mostConstrained([window('five_hour', 'ok', 0.95), weekly])).toEqual({
      status: 'warning',
      utilization: 0.85,
      resets_at_ms: 9_000,
    });
    expect(mostConstrained([])).toBeUndefined();
  });
});

describe('mergeSessionInfo for CLI parity', () => {
  it('mirrors the most constrained window into rate_limit unless one is given', () => {
    const merged = mergeSessionInfo(undefined, {
      rate_limits: [window('primary', 'ok', 0.2), window('secondary', 'limited', 1)],
    });
    expect(merged.rate_limits).toHaveLength(2);
    expect(merged.rate_limit?.status).toBe('limited');
    const explicit = mergeSessionInfo(undefined, {
      rate_limit: { status: 'ok' },
      rate_limits: [window('primary', 'limited', 1)],
    });
    expect(explicit.rate_limit).toEqual({ status: 'ok' });
  });

  it('clears an effort the new effort list does not offer (EFF-D)', () => {
    const session = mergeSessionInfo(undefined, {
      efforts: [
        { id: 'low', label: 'Low' },
        { id: 'high', label: 'High' },
      ],
      current_effort: 'high',
    });
    const dropped = mergeSessionInfo(session, { efforts: [{ id: 'low', label: 'Low' }] });
    expect(dropped.current_effort).toBeUndefined();
    const kept = mergeSessionInfo(session, {
      efforts: [
        { id: 'high', label: 'High' },
        { id: 'max', label: 'Max' },
      ],
    });
    expect(kept.current_effort).toBe('high');
    const replaced = mergeSessionInfo(session, {
      efforts: [{ id: 'medium', label: 'Medium' }],
      current_effort: 'medium',
    });
    expect(replaced.current_effort).toBe('medium');
  });

  it('replaces settings, the mode cycle, rewind options and background tasks', () => {
    const merged = mergeSessionInfo(undefined, {
      settings: [
        {
          id: 'fast_mode',
          label: 'Fast mode',
          kind: 'toggle',
          current: 'false',
          applies: 'immediately',
        },
      ],
      mode_cycle: ['default', 'plan'],
      rewind_options: [
        {
          id: 'files',
          label: 'Restore files',
          description: 'The conversation is kept.',
          restores_files: true,
          rewinds_conversation: false,
        },
      ],
      background_tasks: [{ id: 'b1', kind: 'shell', description: 'dev server', status: 'running' }],
    });
    expect(merged.settings?.[0]?.id).toBe('fast_mode');
    expect(merged.mode_cycle).toEqual(['default', 'plan']);
    expect(merged.rewind_options?.[0]?.restores_files).toBe(true);
    expect(mergeSessionInfo(merged, { background_tasks: [] }).background_tasks).toBeUndefined();
  });
});

describe('activity', () => {
  it('shows an activity until it is cleared, and every turn end clears it', () => {
    const shown = applyConversationEvent(base, { type: 'activity', activity: retrying });
    expect(shown.session?.activity).toEqual(retrying);
    const cleared = applyConversationEvent(shown, { type: 'activity' });
    expect(cleared.session?.activity).toBeUndefined();
    expect(applyConversationEvent(cleared, { type: 'activity' })).toBe(cleared);

    const started = applyConversationEvent(shown, { type: 'turn_started', turn_id: 't1' });
    const ended = applyConversationEvent(started, {
      type: 'turn_ended',
      turn_id: 't1',
      status: 'failed',
      error: 'overloaded',
    });
    expect(ended.session?.activity).toBeUndefined();
  });
});

describe('streamed text into the new item types', () => {
  it('appends to plan proposals and hook output, and not to turn diffs', () => {
    let snapshot = base;
    for (const item of [
      { id: 'plan', status: 'running', type: 'plan_proposal', text: '1. ' },
      {
        id: 'hook',
        status: 'running',
        type: 'hook',
        event: 'PreToolUse',
        name: 'lint',
        output: '',
      },
      { id: 'diff', status: 'running', type: 'turn_diff', changes: [] },
    ] as const) {
      snapshot = applyConversationEvent(snapshot, { type: 'item', item: { ...item } as never });
    }
    for (const id of ['plan', 'hook', 'diff']) {
      snapshot = applyConversationEvent(snapshot, {
        type: 'text_delta',
        item_id: id,
        text: 'step',
      });
    }
    const [plan, hook, diff] = snapshot.items;
    expect(plan).toMatchObject({ text: '1. step' });
    expect(hook).toMatchObject({ output: 'step' });
    expect(diff).toMatchObject({ changes: [] });
  });
});

describe('items_removed', () => {
  it('drops the items, their nested children and the requests they raised', () => {
    let snapshot = base;
    for (const item of [
      { id: 'u1', status: 'completed', type: 'user_message', text: 'a' },
      { id: 'u2', status: 'completed', type: 'user_message', text: 'b' },
      {
        id: 'tool',
        status: 'completed',
        type: 'notice',
        level: 'info',
        text: 't',
        parent_item_id: 'u2',
      },
      {
        id: 'nested',
        status: 'completed',
        type: 'notice',
        level: 'info',
        text: 'n',
        parent_item_id: 'tool',
      },
    ] as const) {
      snapshot = applyConversationEvent(snapshot, { type: 'item', item: { ...item } as never });
    }
    snapshot = applyConversationEvent(snapshot, {
      type: 'request',
      request: { id: 'r1', item_id: 'tool', kind: 'command', title: 'Run', status: 'pending' },
    });

    const removed = applyConversationEvent(snapshot, {
      type: 'items_removed',
      item_ids: ['u2', 'never-seen'],
    });

    expect(removed.items.map((item) => item.id)).toEqual(['u1']);
    expect(removed.requests).toEqual([]);
    expect(applyConversationEvent(removed, { type: 'items_removed', item_ids: ['u2'] })).toBe(
      removed,
    );
  });
});
