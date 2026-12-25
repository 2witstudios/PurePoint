// One simulator pane's live view of a simulator on the project's machine (SIM).
//
// The stream itself (attach, reconnect) runs in the backend (`src-tauri/src/sim/`, through
// services/sim.ts) on the loop the browser pane shares; this keeps what the pane shows and
// turns the person's actions into ops on that stream, where they act as the person.
//
// - Frames are acked by the view once it has handled them (`frameDrawn`), as in the browser.
// - Starting a simulator that is off is a one-shot `open` on another connection (`request`):
//   the stream stays attached while it is off and frames resume on it once it is on.
// - A session that ended (the simulator was removed, or failed to attach) starts again with
//   `reopen`, or the pane picks another simulator.
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { Request, Response, SimInfo, SimInputEvent, SimOp, SimSupport } from '../protocol';
import { SIM_FAILED_AFTER, SIM_NOTICE_MS, type SimPhase, savedText } from '../model/sim';
import { type OpenSimStream, type SimStreamEvent, openSimStream } from '../services/sim';
import { daemonRequest } from '../services/daemon';
import { LiveConnection, TimedNotice, errorText } from './liveSession';

/** The frame on screen: a base64 JPEG, its size before turning, and how far to turn it. */
export interface SimFrame {
  /** Which attach stream sent it: a new stream numbers frames afresh. */
  readonly stream: number;
  readonly seq: number;
  readonly data: string;
  readonly width: number;
  readonly height: number;
  readonly rotation: number;
}

export interface SimSessionFields {
  readonly phase: SimPhase;
  readonly sim: SimInfo | null;
  readonly frame: SimFrame | null;
  /** A transient message over the screen (a refused op, a saved screenshot). */
  readonly notice: string | null;
  /** The attach stream now live (counted from 1). */
  readonly stream: number;
}

/** Sends one request to the project's daemon (this PC's, or its mesh machine's). */
export type SimRequest = (request: Request) => Promise<Response>;

export interface SimSessionOptions {
  readonly projectRoot: string;
  /** A remote project's machine, whose daemon runs its simulators. */
  readonly machineId: string | null;
  readonly simId: string;
  /** The simulator's name or state changed: record it so the tab keeps its title. */
  readonly onSim?: (sim: SimInfo) => void;
  readonly open?: OpenSimStream;
  readonly request?: SimRequest;
  readonly setTimer?: (run: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

/** What `sim {list}` answered. */
export interface SimListing {
  readonly sims: readonly SimInfo[];
  readonly support: readonly SimSupport[];
}

/** Lists the simulators of `projectRoot`'s machine; throws the daemon's message on refusal. */
export async function listSims(request: SimRequest, projectRoot: string): Promise<SimListing> {
  const reply = await request({ type: 'sim', project_root: projectRoot, op: { action: 'list' } });
  if (reply.type === 'sim_list') return { sims: reply.sims, support: reply.support };
  if (reply.type === 'error') throw new Error(reply.message);
  throw new Error('Unexpected reply from the daemon');
}

/** Boots `simId` without waiting (the pane's stream shows the progress). */
export async function openSim(
  request: SimRequest,
  projectRoot: string,
  simId: string,
): Promise<SimInfo> {
  const reply = await request({
    type: 'sim',
    project_root: projectRoot,
    op: { action: 'open', sim: simId, wait: false },
  });
  if (reply.type === 'sim') return reply.sim;
  if (reply.type === 'error') throw new Error(reply.message);
  throw new Error('Unexpected reply from the daemon');
}

export class SimSession {
  readonly store: StoreApi<SimSessionFields>;
  readonly projectRoot: string;
  readonly simId: string;
  private onSim: (sim: SimInfo) => void;
  private readonly request: SimRequest;
  private readonly connection: LiveConnection<SimOp, SimStreamEvent>;
  private readonly notice: TimedNotice;
  private readonly local: boolean;
  private lastSize: { width: number; height: number } | null = null;

  constructor(options: SimSessionOptions) {
    this.projectRoot = options.projectRoot;
    this.simId = options.simId;
    this.local = options.machineId === null;
    this.onSim = options.onSim ?? (() => undefined);
    this.request = options.request ?? daemonRequest;
    const open = options.open ?? openSimStream;
    this.store = createStore<SimSessionFields>()(() => ({
      phase: { kind: 'connecting' },
      sim: null,
      frame: null,
      notice: null,
      stream: 0,
    }));
    this.connection = new LiveConnection(
      (onEvent) =>
        open(this.projectRoot, { simId: this.simId, machineId: options.machineId }, onEvent),
      {
        event: (event) => {
          this.handle(event);
        },
        failed: (message) => {
          this.store.setState({ phase: { kind: 'failed', code: null, message } });
        },
      },
    );
    this.notice = new TimedNotice(
      (notice) => {
        this.store.setState({ notice });
      },
      SIM_NOTICE_MS,
      {
        ...(options.setTimer === undefined ? {} : { setTimer: options.setTimer }),
        ...(options.clearTimer === undefined ? {} : { clearTimer: options.clearTimer }),
      },
    );
  }

  get state(): SimSessionFields {
    return this.store.getState();
  }

  /** Who records the simulator's name (the view keeps it current). */
  setOnSim(onSim: (sim: SimInfo) => void): void {
    this.onSim = onSim;
  }

  start(): void {
    if (!this.connection.start()) return;
    this.store.setState({ phase: { kind: 'connecting' } });
  }

  stop(): void {
    this.connection.stop();
    this.notice.clear();
  }

  /** Attaches again after the stream ended or failed. */
  reopen(): void {
    this.stop();
    this.store.setState({ frame: null });
    this.start();
  }

  // MARK: - Actions

  /** Boots it (it is off, or stopped with a problem); a stream that ended attaches again. */
  boot(): void {
    openSim(this.request, this.projectRoot, this.simId).then(
      (sim) => {
        this.adopt(sim);
        const phase = this.state.phase.kind;
        if (phase === 'closed' || phase === 'failed') this.reopen();
      },
      (error: unknown) => {
        this.showNotice(errorText(error));
      },
    );
  }

  /** Turns it off. The stream stays and says so. */
  shutDown(): void {
    this.oneShot({ action: 'shutdown', sim_id: this.simId });
  }

  /** The person's touch, scroll, key, text or button: it takes control from an agent first. */
  input(event: SimInputEvent): void {
    this.send({ action: 'input', event });
  }

  /** Take it from agents, or hand it back to them. */
  setHumanDriving(human: boolean): void {
    this.send({ action: 'control', driver: human ? 'human' : 'agent' });
  }

  rotate(): void {
    this.send({ action: 'rotate' });
  }

  setAppearance(appearance: 'light' | 'dark'): void {
    this.send({ action: 'appearance', appearance });
  }

  screenshot(): void {
    this.send({ action: 'screenshot' });
  }

  record(on: boolean): void {
    this.send({ action: 'record', on });
  }

  /** The size the pane draws the upright screen at, in physical pixels. */
  resize(width: number, height: number): void {
    if (width <= 0 || height <= 0) return;
    const last = this.lastSize;
    if (last !== null && last.width === width && last.height === height) return;
    this.lastSize = { width, height };
    this.connection.resize({ action: 'resize', width, height });
  }

  /** The view drew frame `seq`: the daemon may send the next (it keeps at most two ahead). */
  frameDrawn(seq: number): void {
    this.send({ action: 'frame_ack', seq });
  }

  private send(op: SimOp): void {
    this.connection.send(op);
  }

  /** An op on its own connection, for when the stream may be down (shut down). */
  private oneShot(op: SimOp): void {
    this.request({ type: 'sim', project_root: this.projectRoot, op }).then(
      (reply) => {
        if (reply.type === 'error') this.showNotice(reply.message);
        else if (reply.type === 'sim') this.adopt(reply.sim);
      },
      (error: unknown) => {
        this.showNotice(errorText(error));
      },
    );
  }

  // MARK: - Stream events

  /** One event from the backend session. Exposed for tests. */
  handle(event: SimStreamEvent): void {
    switch (event.type) {
      case 'sim':
        this.adopt(event.sim);
        return;
      case 'live':
        this.connection.wentLive();
        this.store.setState({ phase: { kind: 'live' }, stream: this.state.stream + 1 });
        return;
      case 'frame':
        this.store.setState({
          frame: {
            stream: this.state.stream,
            seq: event.seq,
            data: event.data,
            width: event.width,
            height: event.height,
            rotation: event.rotation,
          },
        });
        return;
      case 'saved':
        this.showNotice(savedText(event.what, event.path, this.local));
        return;
      case 'notice':
        this.showNotice(event.message);
        return;
      case 'retrying':
        this.store.setState({
          phase:
            event.attempt > SIM_FAILED_AFTER
              ? { kind: 'failed', code: null, message: event.message }
              : { kind: 'connecting' },
        });
        return;
      case 'closed':
        this.connection.stop();
        this.store.setState({ phase: { kind: 'closed', message: event.message }, frame: null });
        return;
      case 'failed':
        this.connection.stop();
        this.store.setState({
          phase: { kind: 'failed', code: event.code, message: event.message },
          frame: null,
        });
        return;
    }
  }

  private adopt(sim: SimInfo): void {
    const before = this.state.sim;
    // Off: the last picture is stale.
    const frame = sim.power === 'on' ? this.state.frame : null;
    this.store.setState({ sim, frame });
    if (before?.name !== sim.name) this.onSim(sim);
  }

  private showNotice(text: string): void {
    this.notice.show(text);
  }
}
