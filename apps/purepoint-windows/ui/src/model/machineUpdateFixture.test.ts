// The words and cases shared with the Apple apps (docs/reference/fixtures/machine-update).
import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/machine-update/words.json?raw';
import type { UpdateState } from '../protocol';
import {
  type KnownUpdate,
  UPDATE_WORDS,
  updateConfirmMessage,
  updateLine,
} from './machineUpdate.ts';

interface Expected {
  readonly line: string | null;
  readonly busy: boolean;
  readonly tryAgain: boolean;
}
const fixture = JSON.parse(fixtureText) as {
  words: Record<string, string>;
  confirm: { name: string; agents: number | null; terminals: number | null; expect: string }[];
  now: number;
  lines: {
    name: string;
    update: UpdateState;
    daemonVersion: string | null;
    silentSeconds: number;
    expect: Expected;
  }[];
  refused: { reason: string; from: string; daemonVersion: string; expect: Expected }[];
  started: { from: string; daemonVersion: string | null; expect: Expected }[];
};

function shown(known: KnownUpdate, daemonVersion: string | null): Expected {
  const line = updateLine(known, 'studio', daemonVersion, fixture.now, ({ message }) => message);
  return line ?? { line: null, busy: false, tryAgain: false };
}

describe('updating a machine, as every app says it', () => {
  it('should use the shared words', () => {
    expect(UPDATE_WORDS).toEqual(fixture.words);
  });

  it.each(fixture.confirm)(
    'given $agents agents and $terminals terminals, should say what stops',
    ({ name, agents, terminals, expect: message }) => {
      const running =
        agents === null || terminals === null
          ? null
          : { running_ai_agents: agents, running_terminals: terminals };
      expect(updateConfirmMessage(name, running)).toBe(message);
    },
  );

  it.each(fixture.lines)('$name', ({ update, daemonVersion, silentSeconds, expect: line }) => {
    expect(shown({ kind: 'record', update, silentSeconds }, daemonVersion)).toEqual(line);
  });

  it.each(fixture.refused)(
    'given a refusal with $daemonVersion running, should say so',
    ({ reason, from, daemonVersion, expect: line }) => {
      const refusal = { code: 'UPDATE_UNSUPPORTED', message: reason };
      expect(shown({ kind: 'refused', refusal, from }, daemonVersion)).toEqual(line);
    },
  );

  it.each(fixture.started)(
    'given an update a $from machine cannot report, with $daemonVersion running',
    ({ from, daemonVersion, expect: line }) => {
      expect(shown({ kind: 'started', from }, daemonVersion)).toEqual(line);
    },
  );
});
