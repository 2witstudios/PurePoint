// What every live pane's session shares: browser tabs (state/browserSession.ts) and simulators
// (state/simSession.ts). The backend holds the stream itself (open, attach, reconnect); a
// session keeps one backend session open per pane and binds the ops it sends to the stream
// they were made for.

import type { LiveStream } from '../services/liveStream';

/**
 * One pane's backend session: started, replaced and stopped, so that a superseded session's
 * late events are dropped and its stream is closed when it finally opens.
 */
export class LiveConnection<Op, Event> {
  private stream: LiveStream<Op> | null = null;
  /**
   * Streams gone live on the current backend session (one per `live` event), which is how the
   * backend numbers them. Restarts with each session.
   */
  private live = 0;
  /** Bumped per start and stop, so a superseded session's late events are dropped. */
  private generation = 0;
  private started = false;
  /** The size the pane asked for: sent once the session exists (the backend replays it). */
  private size: Op | null = null;

  constructor(
    private readonly open: (onEvent: (event: Event) => void) => Promise<LiveStream<Op>>,
    private readonly handlers: {
      readonly event: (event: Event) => void;
      /** The session could not be opened at all. */
      readonly failed: (message: string) => void;
    },
  ) {}

  /** Opens a backend session; false when one is already open. */
  start(): boolean {
    if (this.started) return false;
    this.started = true;
    const generation = ++this.generation;
    this.live = 0;
    const current = (): boolean => generation === this.generation;
    this.open((event) => {
      if (current()) this.handlers.event(event);
    }).then(
      (stream) => {
        if (!current()) {
          void stream.close().catch(() => undefined);
          return;
        }
        this.stream = stream;
        if (this.size !== null) this.send(this.size);
      },
      (error: unknown) => {
        if (!current()) return;
        this.started = false;
        this.handlers.failed(errorText(error));
      },
    );
    return true;
  }

  /** Closes the backend session (a stream still opening is closed when it arrives). */
  stop(): void {
    this.generation += 1;
    this.started = false;
    const stream = this.stream;
    this.stream = null;
    void stream?.close().catch(() => undefined);
  }

  /** A `live` event: the backend's next stream is up. */
  wentLive(): void {
    this.live += 1;
  }

  /**
   * Sends `op` bound to the backend session's latest stream, live or not: an op made while
   * reconnecting then names the stream that ended, and the backend drops it once a newer one
   * is live. Before any stream it names 0, which no stream has.
   */
  send(op: Op): void {
    void this.stream?.send(op, this.live).catch(() => undefined);
  }

  /** The size the pane asks for: sent now if the session exists, else once it does. */
  resize(op: Op): void {
    this.size = op;
    if (this.stream !== null) this.send(op);
  }
}

/** A message shown over a pane for a few seconds. */
export class TimedNotice<T = string> {
  private timer: unknown = null;

  constructor(
    private readonly set: (notice: T | null) => void,
    private readonly ms: number,
    private readonly timers: {
      readonly setTimer?: (run: () => void, ms: number) => unknown;
      readonly clearTimer?: (handle: unknown) => void;
    } = {},
  ) {}

  /** Shows `notice` for the usual time, or `ms`. */
  show(notice: T, ms: number = this.ms): void {
    this.clear();
    this.set(notice);
    const setTimer = this.timers.setTimer ?? ((run, wait) => setTimeout(run, wait));
    this.timer = setTimer(() => {
      this.timer = null;
      this.set(null);
    }, ms);
  }

  /** Takes it down now. */
  hide(): void {
    this.clear();
    this.set(null);
  }

  /** Stops the timer (the notice stays until replaced). */
  clear(): void {
    if (this.timer === null) return;
    const clearTimer =
      this.timers.clearTimer ??
      ((handle) => {
        clearTimeout(handle as ReturnType<typeof setTimeout>);
      });
    clearTimer(this.timer);
    this.timer = null;
  }
}

export function errorText(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (
    typeof error === 'object' &&
    error !== null &&
    'message' in error &&
    typeof error.message === 'string'
  ) {
    return error.message;
  }
  return String(error);
}
