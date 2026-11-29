import { describe, expect, it } from 'vitest';
import type { Event, RuntimeRequest, Snapshot } from '../protocol';
import {
  applyConversationEvent,
  collectAnswers,
  diffCounts,
  spawnModeFor,
} from './conversation.ts';
import stream from './conversationStream.fixture.json';

// A real session: an OpenCode agent driven by the daemon, captured with
// `pu read <agent> --follow --json`, and the daemon's own final snapshot.
const recorded = stream as unknown as {
  initial: Snapshot;
  updates: { revision: number; event: Event }[];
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
  it('given every update of a recorded session should arrive at the snapshot the daemon holds', () => {
    let snapshot = recorded.initial;
    for (const update of recorded.updates) {
      snapshot = { ...applyConversationEvent(snapshot, update.event), revision: update.revision };
    }

    // The turn's start time is stamped by whoever applies the event.
    const strip = (s: Snapshot) => ({
      ...s,
      turn: { ...s.turn, started_at_ms: 0, ended_at_ms: 0 },
    });
    expect(strip(snapshot)).toEqual(strip(recorded.final));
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
});

describe('diffCounts', () => {
  it('given a diff should count its added and removed lines', () => {
    expect(diffCounts('-old\n+new\n+more\n same\n')).toEqual({ added: 2, removed: 1 });
  });
});

describe('spawnModeFor', () => {
  it('given an agent type with a chat driver should ask for chat', () => {
    expect(spawnModeFor('claude', null, true)).toBe('chat');
  });

  it('given a terminal command, an unknown agent type or the preference off should not', () => {
    expect(spawnModeFor('claude', 'npm test', true)).toBeNull();
    expect(spawnModeFor('terminal', null, true)).toBeNull();
    expect(spawnModeFor('claude', null, false)).toBeNull();
  });
});
