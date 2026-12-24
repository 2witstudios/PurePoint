import { describe, expect, it } from 'vitest';
import type { MessageDraft, Trigger, TriggerAction, TriggerRepeat, TriggerSpec } from '../protocol';
import {
  eventGroups,
  followsPullRequest,
  KEPT_CHOICE,
  newTriggerForm,
  presetLine,
  promptOptions,
  promptVariables,
  repeatChoices,
  triggerCounts,
  triggerDraft,
  triggerForm,
  type TriggerForm,
  triggersLabel,
  withKind,
} from './agentChatTriggers.ts';

const prompts = [
  { name: 'pr-loop', variables: [] },
  { name: 'fix', variables: ['BUG', 'FILE'] },
];

function trigger(spec: Partial<TriggerSpec>, extra: Partial<Trigger> = {}): Trigger {
  return {
    id: 'tr-1',
    spec: {
      event: 'turn_finished',
      action: { kind: 'send', message: { text: 'Go on.' } },
      repeat: 'every',
      ...spec,
    },
    enabled: true,
    round: 0,
    ...extra,
  };
}

const check: Extract<TriggerAction, { kind: 'run' }> = {
  kind: 'run',
  command: 'cargo test',
  expect_exit: 2,
  timeout_secs: 900,
  on_fail: { text: 'Fix the bug.', prompt: 'fix' },
};

describe('the header count', () => {
  it('should count a paused trigger as paused, not on', () => {
    const paused = trigger({}, { paused: { reason: 'limit', at_ms: 0 } });
    const counts = triggerCounts([trigger({}), trigger({}, { enabled: false }), paused]);
    expect(counts).toEqual({ on: 1, paused: 1 });
    expect(triggersLabel(counts)).toBe('Triggers, 1 on, 1 paused');
    expect(triggersLabel({ on: 0, paused: 0 })).toBe('Triggers, 0 on');
  });
});

describe('Add', () => {
  it('should list pull request events before and after a pull request exists', () => {
    expect(eventGroups(null)).toEqual([
      { title: 'This chat', events: ['turn_finished'] },
      {
        title: 'Pull request',
        events: ['checks_failed', 'checks_passed', 'review', 'conflict', 'closed'],
      },
    ]);
    expect(eventGroups(702)[1]?.title).toBe('Pull request #702');
  });

  it('should count the pull request as followed only while all three events have a trigger that is on', () => {
    const [failed, review, conflict] = (['checks_failed', 'review', 'conflict'] as const).map(
      (event) => trigger({ event }),
    ) as [Trigger, Trigger, Trigger];
    const paused = { ...conflict, paused: { reason: 'github_failures', at_ms: 0 } } as const;
    const off = { ...conflict, enabled: false };
    expect(followsPullRequest([])).toBe(false);
    expect(followsPullRequest([failed, review])).toBe(false);
    expect(followsPullRequest([failed, review, off])).toBe(false);
    expect(followsPullRequest([failed, review, paused])).toBe(false);
    expect(followsPullRequest([failed, review, off, conflict])).toBe(true);
  });
});

describe('the editor', () => {
  it('should offer only the repeats that fit the event and action', () => {
    const turn = newTriggerForm('turn_finished');
    expect(repeatChoices(turn)).toEqual(['once', 'every', 'until_done']);
    expect(repeatChoices(withKind(turn, 'run'))).toEqual(['once', 'every', 'until_passes']);
    const review = newTriggerForm('review');
    expect(repeatChoices(review)).toEqual(['once', 'every']);
    expect(repeatChoices(withKind(review, 'run'))).toEqual(['once', 'every']);
  });

  it('given a loop, should keep it a loop of the other kind with that kind’s limit', () => {
    const run = withKind(newTriggerForm('turn_finished'), 'run');
    expect(run).toMatchObject({ repeat: 'until_passes', limit: 3 });
    expect(withKind(run, 'send')).toMatchObject({ repeat: 'until_done', limit: 20 });
    expect(withKind({ ...run, repeat: 'once' }, 'send').repeat).toBe('once');
  });

  it('should send a limit only for a loop', () => {
    const form = newTriggerForm('turn_finished');
    expect(triggerDraft({ ...form, limit: 7 }, prompts)).toEqual({
      event: 'turn_finished',
      action: { kind: 'send', message: { text: 'Review your changes, then commit.' } },
      repeat: 'until_done',
      limit: 7,
    });
    expect(triggerDraft({ ...form, repeat: 'once' }, prompts)).not.toHaveProperty('limit');
  });

  it('given a blank message or command, should have nothing to save', () => {
    const form = newTriggerForm('turn_finished');
    expect(triggerDraft({ ...form, message: { ...form.message, text: '  ' } }, prompts)).toBeNull();
    expect(triggerDraft({ ...withKind(form, 'run'), command: ' ' }, prompts)).toBeNull();
  });

  it('given a saved prompt with variables, should need every one', () => {
    const form = newTriggerForm('turn_finished');
    const chosen: TriggerForm = { ...form, message: { ...form.message, choice: 'prompt:fix' } };
    expect(promptVariables(chosen.message, prompts)).toEqual(['BUG', 'FILE']);
    expect(triggerDraft(chosen, prompts)).toBeNull();
    const filled = {
      ...chosen,
      message: { ...chosen.message, variables: { BUG: 'crash', FILE: 'a.rs', OTHER: 'x' } },
    };
    expect(triggerDraft(filled, prompts)?.action).toEqual({
      kind: 'send',
      message: { prompt: 'fix', variables: { BUG: 'crash', FILE: 'a.rs' } },
    });
  });

  it('given a check with no message for a failure, should send the output alone', () => {
    const form = { ...withKind(newTriggerForm('turn_finished'), 'run'), command: ' npm test ' };
    expect(triggerDraft(form, prompts)?.action).toEqual({ kind: 'run', command: 'npm test' });
  });

  it('given a stored trigger, should save back exactly what it does not show', () => {
    const spec: TriggerSpec = {
      event: 'turn_finished',
      action: check,
      repeat: 'until_passes',
      limit: 5,
    };
    expect(triggerDraft(triggerForm(trigger(spec)), prompts)).toEqual(spec);
  });

  it('given a stored copy of a prompt, should keep the copy even once the prompt is gone', () => {
    const message = { text: 'Old words.', prompt: 'pr-loop' };
    const form = triggerForm(trigger({ action: { kind: 'send', message } }));
    expect(form.message.choice).toBe(KEPT_CHOICE);
    expect(promptOptions(form.message, prompts, 'Write a message')).toEqual([
      { value: 'text', title: 'Write a message' },
      { value: KEPT_CHOICE, title: 'pr-loop' },
      { value: 'prompt:fix', title: 'fix' },
    ]);
    expect(triggerDraft(form, [])?.action).toEqual({ kind: 'send', message });
  });

  it('given a typed message, should open it as text', () => {
    expect(triggerForm(trigger({})).message).toMatchObject({ choice: 'text', text: 'Go on.' });
  });

  it('given a failure message typed elsewhere, should list it as a custom message', () => {
    const form = triggerForm(trigger({ action: { ...check, on_fail: { text: 'Fix it.' } } }));
    expect(promptOptions(form.onFail, prompts, 'The output')[1]?.title).toBe('Custom message');
    expect(triggerDraft(form, prompts)?.action).toMatchObject({ on_fail: { text: 'Fix it.' } });
  });
});

describe('a preset’s trigger before it is added', () => {
  it('should show the whole command, what a failure sends, how often and the rounds', () => {
    const line = (on_fail?: MessageDraft) =>
      presetLine({
        event: 'turn_finished',
        action: { kind: 'run', command: 'cargo test -p pu-core', ...(on_fail && { on_fail }) },
        repeat: 'until_passes',
      });
    expect(line()).toEqual({
      title: 'Turn finishes',
      command: 'cargo test -p pu-core',
      detail: 'Until it passes · 3 rounds',
    });
    expect(line({ prompt: 'review' }).detail).toBe(
      'If it fails: review · Until it passes · 3 rounds',
    );
  });

  it('should show the prompt’s name, or the message', () => {
    const send = (message: MessageDraft, repeat: TriggerRepeat, limit?: number) =>
      presetLine({
        event: 'turn_finished',
        action: { kind: 'send', message },
        repeat,
        ...(limit !== undefined && { limit }),
      }).detail;
    expect(send({ prompt: 'pr-loop' }, 'until_done')).toBe('pr-loop · Until it’s done · 20 rounds');
    expect(send({ text: 'Go on.', prompt: 'pr-loop' }, 'until_done', 1)).toBe(
      'pr-loop · Until it’s done · 1 round',
    );
    expect(send({ text: '/simplify' }, 'once')).toBe('/simplify · Once');
  });
});
