// What a machine's page says about updating it (MESH-ADMIN): the confirmation's message, and one
// line while the update runs and once it is over. The words and cases are shared with the Apple apps
// (docs/reference/fixtures/machine-update/words.json).
import type { InventoryCounts, UpdateState } from '../protocol';
import type { DaemonRefusal } from './meshMachines.ts';

/** The words, from the fixture's `words`. */
export const UPDATE_WORDS = {
  confirm: '<name> installs the latest release, then restarts.',
  agentsNone: 'No agents or terminals are running there.',
  agentsOne: '1 agent stops, and can be resumed afterwards.',
  agentsMany: '<count> agents stop, and can be resumed afterwards.',
  terminalsOne: '1 terminal ends, with whatever runs in it.',
  terminalsMany: '<count> terminals end, with whatever runs in them.',
  unknown:
    'Its agents stop, and can be resumed afterwards. Its terminals end, with whatever runs in them.',
  downloading: 'Downloading…',
  installing: 'Installing…',
  restarting: 'Restarting…',
  done: 'Updated to <version>',
  current: 'Already up to date',
  failed: "Couldn't update. <reason>",
  failedPlain: "Couldn't update.",
  lost: "<name> hasn't answered since the update started.",
  started: "Update started. The version on <name> can't report progress.",
  tryAgain: 'Try Again',
} as const;

/** How long a machine may stay silent before its update counts as failed. */
export const UPDATE_LOST_SECONDS = 600;
/** How long a result stays on the page. */
const RESULT_SECONDS = 24 * 60 * 60;

/** What runs on a machine, from its inventory's summary; null when it could not be read. */
export type RunningThere = Pick<InventoryCounts, 'running_ai_agents' | 'running_terminals'>;

/** The confirmation's message: what the update does to what runs there. */
export function updateConfirmMessage(name: string, running: RunningThere | null): string {
  const counted = (count: number, one: string, many: string) =>
    count === 0 ? [] : [count === 1 ? one : many.replaceAll('<count>', String(count))];
  const stops =
    running === null
      ? [UPDATE_WORDS.unknown]
      : [
          ...counted(running.running_ai_agents, UPDATE_WORDS.agentsOne, UPDATE_WORDS.agentsMany),
          ...counted(
            running.running_terminals,
            UPDATE_WORDS.terminalsOne,
            UPDATE_WORDS.terminalsMany,
          ),
        ];
  return [
    UPDATE_WORDS.confirm.replaceAll('<name>', name),
    ...(stops.length === 0 ? [UPDATE_WORDS.agentsNone] : stops),
  ].join(' ');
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
      ? UPDATE_WORDS.failedPlain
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
      return running(UPDATE_WORDS.downloading);
    case 'refused':
      return movedOn(known.from) ? null : failed(refusalText(known.refusal));
    case 'started':
      return daemonVersion !== null && movedOn(known.from)
        ? updatedTo(daemonVersion)
        : over(UPDATE_WORDS.started.replaceAll('<name>', name));
    case 'record': {
      const { update } = known;
      if (isUpdateRunning(update)) {
        return known.silentSeconds >= UPDATE_LOST_SECONDS
          ? failed(UPDATE_WORDS.lost.replaceAll('<name>', name))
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
