// What every live pane's stream shares on the front end: browser tabs (services/browser.ts) and
// simulators (services/sim.ts). The backend holds the stream (`src-tauri/src/viewer/`); this
// opens a session there, receives its events over a Tauri `Channel` in stream order, and writes
// ops on it in the order they were made.
import { Channel, invoke } from '@tauri-apps/api/core';
import { serialSender } from './attach';

/** One pane's stream. */
export interface LiveStream<Op> {
  readonly id: number;
  /**
   * An op on the stream. With `live`, the stream it was made for (counted from 1, one per
   * `live` event; 0 before any): the backend drops it unless that stream is the live one when
   * it is written, so a late ack or keystroke never reaches a replacement stream. Resizes
   * still apply.
   */
  send(op: Op, live?: number): Promise<void>;
  close(): Promise<void>;
}

/** The backend commands of one kind of pane (`browser_open`, `browser_send`, `browser_close`). */
export interface LiveStreamCommands {
  readonly open: string;
  readonly send: string;
  readonly close: string;
}

/** Opens a session with `args` (plus the event channel) and returns its stream. */
// `Event` names what the channel carries for each kind of pane, though it appears once.
// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters
export async function openLiveStream<Event, Op>(
  commands: LiveStreamCommands,
  args: Record<string, unknown>,
  onEvent: (event: Event) => void,
  join?: (waiting: Op, op: Op) => Op | null,
): Promise<LiveStream<Op>> {
  const channel = new Channel<Event>((event) => {
    onEvent(event);
  });
  const id = await invoke<number>(commands.open, { ...args, onEvent: channel });
  // Input reaches the daemon in the order it was sent (key down before up, press before
  // release): concurrent invocations could otherwise arrive in either order (`serialSender`).
  const write = async (op: Op, live: number | undefined): Promise<void> => {
    await invoke(commands.send, { sessionId: id, op, stream: live ?? null });
  };
  const send = join === undefined ? inOrderSender(write) : joiningSender(write, join);
  return {
    id,
    send,
    async close() {
      await invoke(commands.close, { sessionId: id });
    },
  };
}

type Write<Op> = (op: Op, live: number | undefined) => Promise<void>;

function inOrderSender<Op>(write: Write<Op>): LiveStream<Op>['send'] {
  const inOrder = serialSender();
  return (op, live) => inOrder(() => write(op, live));
}

/**
 * Writes ops one at a time, in order; an op made while others wait is joined to the last of
 * them when `join` allows (on a slow link a drag keeps only where the finger is now), so a
 * backlog never builds up behind the link.
 */
export function joiningSender<Op>(
  write: Write<Op>,
  join: (waiting: Op, op: Op) => Op | null,
): LiveStream<Op>['send'] {
  const waiting: { op: Op; live: number | undefined; done: Array<() => void> }[] = [];
  let busy = false;
  const pump = async () => {
    if (busy) return;
    busy = true;
    try {
      for (let next = waiting.shift(); next !== undefined; next = waiting.shift()) {
        try {
          await write(next.op, next.live);
        } catch {
          // A failed write is the stream's to report; later ops still go.
        }
        for (const resolve of next.done) resolve();
      }
    } finally {
      busy = false;
    }
  };
  return (op, live) =>
    new Promise<void>((resolve) => {
      const last = waiting.at(-1);
      const joined = last !== undefined && last.live === live ? join(last.op, op) : null;
      if (last !== undefined && joined !== null) {
        last.op = joined;
        last.done.push(resolve);
      } else {
        waiting.push({ op, live, done: [resolve] });
      }
      void pump();
    });
}
