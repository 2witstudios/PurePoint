// The words and cases shared with the Apple apps (docs/reference/fixtures/machine-update).
import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/machine-update/page.json?raw';
import type { UpdatePhase } from '../protocol';
import {
  type KnownUpdate,
  type RunningThere,
  UPDATE_SILENT_SECONDS,
  UPDATE_WORDS,
  unsavedWorkMessage,
  updateConfirmMessage,
  updateLine,
} from './machineUpdate.ts';

const fixture = JSON.parse(fixtureText) as {
  now: number;
  words: Record<string, string>;
  unsaved: { files: number; key: boolean; text: string | null }[];
  confirm: { running: RunningThere | null; text: string }[];
  shows: {
    name: string;
    phase: UpdatePhase;
    from: string;
    to: string | null;
    message: string | null;
    updated_at: number;
    expect: { text: string; running: boolean; again: boolean } | null;
  }[];
};

function shown(known: KnownUpdate, daemonVersion: string | null) {
  const line = updateLine(known, 'studio', daemonVersion, fixture.now, ({ message }) => message);
  return line && { text: line.line, running: line.busy, again: line.tryAgain };
}

const record = (phase: UpdatePhase, silentSeconds = 0): KnownUpdate => ({
  kind: 'record',
  silentSeconds,
  update: {
    id: 'up-1',
    phase,
    from_version: '0.20.0',
    to_version: null,
    message: phase === 'failed' ? 'The download stopped.' : null,
    started_at: fixture.now,
    updated_at: fixture.now,
  },
});

describe('updating a machine, as every app says it', () => {
  it('should use the shared words', () => {
    expect(UPDATE_WORDS).toEqual(fixture.words);
  });

  it.each(fixture.confirm)('given $running running, should say what stops', ({ running, text }) => {
    expect(updateConfirmMessage('studio', running)).toBe(text);
  });

  it.each(fixture.unsaved)(
    'given $files unsaved files and a key: $key, should say why it was not installed',
    ({ files, key, text }) => {
      expect(unsavedWorkMessage('studio', files, key)).toBe(text);
    },
  );

  it.each(fixture.shows)('$name', ({ phase, from, to, message, updated_at, expect: line }) => {
    const update = {
      id: 'up-1',
      phase,
      from_version: from,
      to_version: to,
      message,
      started_at: updated_at,
      updated_at,
    };
    expect(shown({ kind: 'record', update, silentSeconds: 0 }, from)).toEqual(line);
  });
});

describe('what only the asking PC knows', () => {
  it('given a request on its way, should say it is starting', () => {
    expect(shown({ kind: 'asking' }, '0.20.0')).toMatchObject({
      text: UPDATE_WORDS.starting,
      running: true,
    });
  });

  it('given a machine silent for longer than a restart takes, should say so', () => {
    expect(shown(record('restarting', UPDATE_SILENT_SECONDS - 1), null)?.running).toBe(true);
    expect(shown(record('restarting', UPDATE_SILENT_SECONDS), null)).toEqual({
      text: "studio hasn't answered for 3 minutes, so whether it updated isn't known.",
      running: false,
      again: true,
    });
  });

  it('given a refusal, should say why until the machine runs another version', () => {
    const refusal = { code: 'UPDATE_UNSUPPORTED', message: 'Open PurePoint there.' };
    const refused: KnownUpdate = { kind: 'refused', refusal, from: '0.20.0' };
    expect(shown(refused, '0.20.0')).toEqual({
      text: "Couldn't update. Open PurePoint there.",
      running: false,
      again: true,
    });
    expect(shown(refused, '0.21.0')).toBeNull();
    expect(shown(record('failed'), '0.21.0')).toBeNull();
  });

  it('given a machine too old to report, should say so until it runs another version', () => {
    const started: KnownUpdate = { kind: 'started', from: '0.19.0' };
    expect(shown(started, null)?.text).toBe(
      "Update started. The version on studio can't report progress.",
    );
    expect(shown(started, '0.20.0')?.text).toBe('Updated to 0.20.0');
  });
});
