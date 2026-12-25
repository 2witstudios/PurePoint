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
): Promise<LiveStream<Op>> {
  const channel = new Channel<Event>((event) => {
    onEvent(event);
  });
  const id = await invoke<number>(commands.open, { ...args, onEvent: channel });
  // Input reaches the daemon in the order it was sent (key down before up, press before
  // release): concurrent invocations could otherwise arrive in either order (`serialSender`).
  const inOrder = serialSender();
  return {
    id,
    async send(op, live) {
      await inOrder(() => invoke(commands.send, { sessionId: id, op, stream: live ?? null }));
    },
    async close() {
      await invoke(commands.close, { sessionId: id });
    },
  };
}
