// The words of a trigger's row and of a new trigger's message, from the tables the Rust and
// Swift tests read too.
import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../crates/pu-core/tests/fixtures/triggers/rows.json?raw';
import startersText from '../../../../../crates/pu-core/tests/fixtures/triggers/starters.json?raw';
import type { Trigger, TriggerEvent } from '../protocol';
import { eventGroups, newTriggerForm, triggerRow } from './agentChatTriggers.ts';

interface RowCase {
  readonly trigger: Trigger;
  readonly now_ms: number;
  readonly title: string;
  readonly status: string | null;
  readonly paused: boolean;
}

const cases = JSON.parse(fixtureText) as RowCase[];

describe('trigger rows (crates/pu-core/tests/fixtures/triggers)', () => {
  it('has cases', () => {
    expect(cases.length).toBeGreaterThan(0);
  });

  it.each(cases)('$title: $status', ({ trigger, now_ms, title, status, paused }) => {
    expect(triggerRow(trigger, now_ms)).toMatchObject({ title, status: status || null, paused });
  });
});

describe('starter messages (crates/pu-core/tests/fixtures/triggers)', () => {
  it('should start each event in Add with its shared message', () => {
    const events = eventGroups(null).flatMap((group): readonly TriggerEvent[] => group.events);
    expect(
      Object.fromEntries(events.map((event) => [event, newTriggerForm(event).message.text])),
    ).toEqual(JSON.parse(startersText));
  });
});
