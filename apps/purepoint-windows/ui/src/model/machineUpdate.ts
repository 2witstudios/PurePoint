// What a machine's page says about updating it (MESH-ADMIN): the confirmation's message, and one
// line while the update runs and once it is over. The words and cases are shared with the Apple apps
// (docs/reference/fixtures/machine-update/page.json).
import type { UpdateState } from '../protocol';
import type { DaemonRefusal } from './meshMachines.ts';

/** The words, from the fixture's `words`. */
export const UPDATE_WORDS = {
  downloading: 'Downloading…',
  installing: 'Installing…',
  restarting: 'Restarting…',
  done: 'Updated to <version>',
  current: 'Already up to date',
  failed: "Couldn't update. <reason>",
  again: 'Try Again',
  starting: 'Starting the update…',
  started: "Update started. The version on <name> can't report progress.",
  silent: "<name> hasn't answered for 3 minutes, so whether it updated isn't known.",
  installs: '<name> installs the latest release, then restarts PurePoint.',
  agentOne: '1 agent will stop. You can resume it afterwards.',
  agentMany: '<count> agents will stop. You can resume them afterwards.',
  terminalOne: '1 terminal will close.',
  terminalMany: '<count> terminals will close.',
  unknownRuns: 'Agents and terminals running there will stop.',
  unsavedFileOne:
    'A file open in PurePoint on <name> has unsaved changes. Save it there, then try again.',
  unsavedFileMany:
    '<count> files open in PurePoint on <name> have unsaved changes. Save them there, then try again.',
  unsavedKey:
    "PurePoint on <name> shows a recovery key that hasn't been saved. Save it there, then try again.",
} as const;

/** How long a machine may stay silent, longer than a restart takes, before its page says so. */
export const UPDATE_SILENT_SECONDS = 180;
/** How long a result stays on the page. */
const RESULT_SECONDS = 24 * 60 * 60;

/** What an update ends on a machine: sessions that can be resumed, and ones that can't. */
export interface RunningThere {
  readonly agents: number;
  readonly terminals: number;
}

function counted(count: number, one: string, many: string): readonly string[] {
  if (count === 0) return [];
  return [count === 1 ? one : many.replaceAll('<count>', String(count))];
}

/** The confirmation's message; `running` is null when the machine doesn't say. */
export function updateConfirmMessage(name: string, running: RunningThere | null): string {
  const stops =
    running === null
      ? [UPDATE_WORDS.unknownRuns]
      : [
          ...counted(running.agents, UPDATE_WORDS.agentOne, UPDATE_WORDS.agentMany),
          ...counted(running.terminals, UPDATE_WORDS.terminalOne, UPDATE_WORDS.terminalMany),
        ];
  return [UPDATE_WORDS.installs.replaceAll('<name>', name), ...stops].join(' ');
}

/**
 * Why PurePoint on `name`, this PC, can't be replaced now; null when nothing would be lost. Another
 * machine shows it, so it says how many files and never which.
 */
export function unsavedWorkMessage(name: string, files: number, key: boolean): string | null {
  const parts = [
    ...(key ? [UPDATE_WORDS.unsavedKey] : []),
    ...counted(files, UPDATE_WORDS.unsavedFileOne, UPDATE_WORDS.unsavedFileMany),
  ];
  return parts.length === 0 ? null : parts.join(' ').replaceAll('<name>', name);
}

/** What this PC knows of a machine's last update. */
export type KnownUpdate =
  /** The request is on its way. */
  | { readonly kind: 'asking' }
  /** The machine's own record; `silentSeconds` since it last answered while the update ran. */
  | { readonly kind: 'record'; readonly update: UpdateState; readonly silentSeconds: number }
  /** Started on a version too old to report progress; `from` is that version. */
  | { readonly kind: 'started'; readonly from: string | null }
  | { readonly kind: 'refused'; readonly refusal: DaemonRefusal; readonly from: string | null };

export function isUpdateRunning({ phase }: UpdateState): boolean {
  return phase !== 'done' && phase !== 'failed';
}

export interface UpdateLine {
  readonly line: string;
  /** The update is running, so another isn't offered. */
  readonly busy: boolean;
  readonly tryAgain: boolean;
}

const running = (line: string): UpdateLine => ({ line, busy: true, tryAgain: false });
const over = (line: string): UpdateLine => ({ line, busy: false, tryAgain: false });
const failed = (reason: string | null): UpdateLine => ({
  line:
    reason === null
      ? UPDATE_WORDS.failed.replaceAll('<reason>', '').trim()
      : UPDATE_WORDS.failed.replaceAll('<reason>', () => reason),
  busy: false,
  tryAgain: true,
});
const updatedTo = (version: string) => over(UPDATE_WORDS.done.replaceAll('<version>', version));

/**
 * The line on the page of the machine `name`, which runs `daemonVersion` now (null: not known);
 * null when there is nothing to say. `refusalText` says a refusal as the rest of the page does.
 */
export function updateLine(
  known: KnownUpdate | undefined,
  name: string,
  daemonVersion: string | null,
  nowSeconds: number,
  refusalText: (refusal: DaemonRefusal) => string,
): UpdateLine | null {
  if (known === undefined) return null;
  /** It got to another version since: a failure is no longer news. */
  const movedOn = (from: string | null) =>
    from !== null && daemonVersion !== null && daemonVersion !== from;
  switch (known.kind) {
    case 'asking':
      return running(UPDATE_WORDS.starting);
    case 'refused':
      return movedOn(known.from) ? null : failed(refusalText(known.refusal));
    case 'started':
      return daemonVersion !== null && movedOn(known.from)
        ? updatedTo(daemonVersion)
        : over(UPDATE_WORDS.started.replaceAll('<name>', name));
    case 'record': {
      const { update } = known;
      if (isUpdateRunning(update)) {
        return known.silentSeconds >= UPDATE_SILENT_SECONDS
          ? { ...over(UPDATE_WORDS.silent.replaceAll('<name>', name)), tryAgain: true }
          : running(UPDATE_WORDS[update.phase as 'downloading' | 'installing' | 'restarting']);
      }
      if (nowSeconds - update.updated_at > RESULT_SECONDS) return null;
      if (update.phase === 'failed') {
        return movedOn(update.from_version) ? null : failed(update.message);
      }
      return update.to_version === null || update.to_version === update.from_version
        ? over(UPDATE_WORDS.current)
        : updatedTo(update.to_version);
    }
  }
}
