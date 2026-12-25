// One simulator pane's live view of a simulator on the project's machine (SIM), the Windows
// port of apps/shared/Simulator/SimSession.swift.
//
// The stream itself (attach, reconnect) runs in the backend (`src-tauri/src/sim/`, through
// services/sim.ts) on the loop the browser pane shares; this keeps what the pane shows and
// turns the person's actions into ops on that stream, where they act as the person.
//
// - Frames are acked by the view once it has handled them (`frameDrawn`), as in the browser.
//   One that arrives before the state saying the simulator is on is kept: a still screen may
//   send no other, and the cover hides it until then.
// - Starting or shutting one down is a one-shot request on another connection (`request`):
//   the stream stays attached while it is off and frames resume on it once it is on.
// - A viewer that may only watch sends nothing but frame acks (the daemon refuses even its
//   size); a `not_granted` refusal makes the pane watch-only, and says so only when the person
//   did something.
// - Control: input takes it, and the header says "You're driving" once the state confirms it
//   was this pane's person; "A person is driving" when another pane's took it.
import { createStore, type StoreApi } from 'zustand/vanilla';
import type {
  Request,
  Response,
  SimApp,
  SimElement,
  SimInfo,
  SimInputEvent,
  SimOp,
  SimOrientation,
  SimPlatform,
  SimSupport,
  SimTextSize,
} from '../protocol';
import {
  LOCATION_HELP,
  SIM_FAILED_AFTER,
  SIM_NOTICE_MS,
  SIM_PASTE_MAX_BYTES,
  type SimPhase,
  linkToOpen,
  locationFrom,
  pickChatText,
} from '../model/sim';
import {
  type OpenSimStream,
  type SimStreamEvent,
  forgetDrop,
  openSimStream,
} from '../services/sim';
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

/** What the pane says over the picture for a moment. */
export type SimNotice =
  | { readonly kind: 'text'; readonly text: string }
  /** A screenshot or recording saved on the simulator's machine. */
  | { readonly kind: 'saved'; readonly path: string; readonly recording: boolean };

/** How long a saved file's notice stays (it has a button). */
export const SIM_SAVED_NOTICE_MS = 8000;

/** The errors that refuse an install itself: an app it cannot read, a path it cannot use. */
const INSTALL_REFUSALS: readonly string[] = ['SIM_BAD_APP', 'SIM_BAD_PATH'];

/** Select Element, step by step (Swift `SimSelection`). The simulator is only read. */
export type SimSelection =
  | { readonly kind: 'off' }
  /** The next click picks. */
  | { readonly kind: 'aiming' }
  | { readonly kind: 'asking' }
  | { readonly kind: 'picked'; readonly element: SimElement; readonly path: string };

/** A chat a picked element can go to: one in the pane's workspace (Swift `SimChat`). */
export interface SimChat {
  readonly name: string;
  /** The chat's agent runs on the simulator's machine, so the picture's path means something. */
  readonly sharesFiles: boolean;
  /** Puts text in its message box, after what is typed there. Never sends. */
  readonly add: (text: string) => void;
}

export interface SimSessionFields {
  readonly phase: SimPhase;
  readonly sim: SimInfo | null;
  readonly frame: SimFrame | null;
  readonly notice: SimNotice | null;
  /** The attach stream now live (counted from 1). */
  readonly stream: number;
  /** This pane's person took control (another pane's may have). */
  readonly drivingHere: boolean;
  /** The daemon refused an op because this computer may only watch. */
  readonly refused: boolean;
  /** A start or shut-down request is under way. */
  readonly asking: boolean;
  readonly selection: SimSelection;
}

/** Sends one request to the project's daemon (this PC's, or its mesh machine's). */
export type SimRequest = (request: Request) => Promise<Response>;

export interface SimSessionOptions {
  readonly projectRoot: string;
  /** A remote project's machine, whose daemon runs its simulators. */
  readonly machineId: string | null;
  readonly simId: string;
  /** The simulator's name changed (or is first known): record it so the tab keeps its title. */
  readonly onSim?: (sim: SimInfo) => void;
  /** Whether this person may do more than watch, as far as the app knows. */
  readonly mayDrive?: boolean;
  readonly open?: OpenSimStream;
  readonly request?: SimRequest;
  /** Deletes a dropped app's copy once it was installed or refused. */
  readonly forgetDrop?: (path: string) => unknown;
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

/**
 * Turns a simulator on without waiting (the pane's stream shows the progress): `sim` by id, or
 * PurePoint's own on `platform`, made on first use.
 */
export async function openSim(
  request: SimRequest,
  projectRoot: string,
  target: { readonly sim: string } | { readonly platform: SimPlatform },
): Promise<SimInfo> {
  const reply = await request({
    type: 'sim',
    project_root: projectRoot,
    op: { action: 'open', ...target, wait: false },
  });
  if (reply.type === 'sim') return reply.sim;
  if (reply.type === 'error') throw new Error(reply.message);
  throw new Error('Unexpected reply from the daemon');
}

/** Turns a simulator off. */
export async function shutDownSim(
  request: SimRequest,
  projectRoot: string,
  simId: string,
): Promise<void> {
  const reply = await request({
    type: 'sim',
    project_root: projectRoot,
    op: { action: 'shutdown', sim_id: simId },
  });
  if (reply.type === 'error') throw new Error(reply.message);
}

export class SimSession {
  readonly store: StoreApi<SimSessionFields>;
  readonly projectRoot: string;
  readonly simId: string;
  private onSim: (sim: SimInfo) => void;
  private readonly request: SimRequest;
  private readonly connection: LiveConnection<SimOp, SimStreamEvent>;
  private readonly notices: TimedNotice<SimNotice>;
  private mayDrive: boolean;
  /** The person did something here, so a refusal is worth a notice. */
  private acted = false;
  /** Input went out that takes control; the state that says so has not come back. */
  private tookControl = false;
  private knownName: string | null = null;
  private drawnSize: { width: number; height: number } | null = null;
  private readonly forget: (path: string) => unknown;
  /**
   * Installs sent and not yet answered, and the dropped copies they read. Only an install is
   * answered with `sim_apps` (C6 v3); an `ok` or an error may answer anything sent meanwhile,
   * so it ends nothing. Installs run beside each other and answer in either order, so each
   * `sim_apps` takes one off, and the copies go only when none is left (or the stream ends).
   */
  private installing: { name: string; copies: string[]; unanswered: number } | null = null;
  /** The newest pick; an older one's answer is dropped. */
  private picks = 0;
  /** Between start() and stop(): a drop saved after the pane closed is only deleted. */
  private running = false;

  constructor(options: SimSessionOptions) {
    this.projectRoot = options.projectRoot;
    this.simId = options.simId;
    this.onSim = options.onSim ?? (() => undefined);
    this.mayDrive = options.mayDrive ?? true;
    this.request = options.request ?? daemonRequest;
    this.forget = options.forgetDrop ?? forgetDrop;
    const open = options.open ?? openSimStream;
    this.store = createStore<SimSessionFields>()(() => ({
      phase: { kind: 'connecting' },
      sim: null,
      frame: null,
      notice: null,
      stream: 0,
      drivingHere: false,
      refused: false,
      asking: false,
      selection: { kind: 'off' },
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
    this.notices = new TimedNotice<SimNotice>(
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

  get isOn(): boolean {
    return this.state.sim?.power === 'on';
  }

  /** Who records the simulator's name (the view keeps it current). */
  setOnSim(onSim: (sim: SimInfo) => void): void {
    this.onSim = onSim;
  }

  /** Whether this person may do more than watch; on gaining it, the pane's size goes out. */
  setMayDrive(may: boolean): void {
    const gained = may && !this.mayDrive;
    this.mayDrive = may;
    if (!gained) return;
    this.store.setState({ refused: false });
    if (this.drawnSize !== null) this.connection.resize(this.resizeOp(this.drawnSize));
  }

  start(): void {
    this.running = true;
    if (!this.connection.start()) return;
    this.store.setState({ phase: { kind: 'connecting' } });
  }

  stop(): void {
    this.running = false;
    this.connection.stop();
    this.notices.clear();
    this.interrupted();
    this.stopSelecting();
  }

  /** Attaches again after the stream ended or failed. */
  tryAgain(): void {
    this.stop();
    this.start();
  }

  /** Attaches again if the stream has ended (an agent showed it again); a live one stays. */
  revive(): void {
    const phase = this.state.phase.kind;
    if (phase === 'closed' || phase === 'failed') this.tryAgain();
  }

  // MARK: - Actions

  /** Boots it (it is off, or stopped with a problem); a stream that ended attaches again. */
  turnOn(): void {
    if (this.watching) return;
    this.ask(
      () => openSim(this.request, this.projectRoot, { sim: this.simId }),
      (sim) => {
        this.adopt(sim);
        const phase = this.state.phase.kind;
        if (phase === 'closed' || phase === 'failed') this.tryAgain();
      },
    );
  }

  /** The person's touch, scroll, key or button: it takes control from an agent first. */
  input(event: SimInputEvent): void {
    if (!this.isOn) return;
    this.takeControl();
    this.send({ action: 'input', event });
  }

  /** Types `text` as committed text, unless it is too much for one paste. */
  paste(text: string): void {
    if (text === '') return;
    if (new TextEncoder().encode(text).length > SIM_PASTE_MAX_BYTES) {
      this.say('That’s too much text to paste at once.');
      return;
    }
    this.input({ kind: 'text', text });
  }

  /** Take it from agents, or hand it back to them. */
  setHumanDriving(human: boolean): void {
    if (human) {
      this.takeControl();
    } else {
      this.tookControl = false;
      this.store.setState({ drivingHere: false });
    }
    this.send({ action: 'control', driver: human ? 'human' : 'agent' });
  }

  /** A quarter turn clockwise, or to `orientation`. */
  rotate(orientation?: SimOrientation): void {
    this.send(orientation === undefined ? { action: 'rotate' } : { action: 'rotate', orientation });
  }

  /**
   * Installs a dropped app from `path` on this computer, then opens it when the install says
   * which app it was (SIM-35, C6 v2); one it cannot name is only installed. Only `sim_apps`
   * ends an install (C6 v3). On the pane's stream, as everything the person does there.
   */
  installAndLaunch(path: string, name: string): void {
    // The pane closed while the drop was being saved: nobody is there to install it for.
    if (!this.running) {
      this.forget(path);
      return;
    }
    if (!this.isOn || !this.begun) {
      this.forget(path);
      this.say('Start the simulator first, then drop the app again.');
      return;
    }
    if (this.watching) {
      this.forget(path);
      return;
    }
    // A second drop is never blocked: it installs too.
    this.installing = {
      name,
      copies: [...(this.installing?.copies ?? []), path],
      unanswered: (this.installing?.unanswered ?? 0) + 1,
    };
    this.notices.show({ kind: 'text', text: `Installing ${name}\u2026` }, 600_000);
    this.send({ action: 'install', path });
  }

  /** An install answered with the apps it installed, none when it could not tell (C6 v3). */
  private installed(apps: readonly SimApp[]): void {
    const installing = this.answered();
    const only = apps.length === 1 ? apps[0] : undefined;
    // Named as the Mac names it: the first app it says, else the file.
    this.say(`Installed ${apps[0]?.name ?? installing?.name ?? 'the app'}.`);
    if (only !== undefined) this.send({ action: 'launch', app_id: only.app_id });
  }

  /**
   * One install has answered, with apps or refused: one fewer to wait for, and with none left
   * every copy goes. Returns what was being installed.
   */
  private answered(): { name: string } | null {
    const installing = this.installing;
    if (installing !== null && installing.unanswered > 1) {
      this.installing = { ...installing, unanswered: installing.unanswered - 1 };
    } else {
      this.installing = null;
      for (const copy of installing?.copies ?? []) this.forget(copy);
    }
    return installing;
  }

  /** The stream ended: an install's answer is lost with it, so its notice goes too. */
  private interrupted(): void {
    const installing = this.installing;
    this.installing = null;
    if (installing === null) return;
    for (const copy of installing.copies) this.forget(copy);
    this.notices.hide();
  }

  /** Says `text` over the screen for a moment. */
  tell(text: string): void {
    this.say(text);
  }

  /** Whether the stream has begun: live, with the simulator's state. */
  private get begun(): boolean {
    return this.state.phase.kind === 'live' && this.state.sim !== null;
  }

  /** A quarter turn against the clock (Ctrl+Left): the daemon picks the orientation (C7). */
  rotateLeft(): void {
    this.send({ action: 'rotate', left: true });
  }

  /** Opens what a person typed: a web page or an app's deep link (Open Link, SIM-32). */
  openLink(typed: string): void {
    const link = linkToOpen(typed);
    if (link !== null) this.send({ action: 'open_url', url: link });
  }

  /** Sets the simulator's location from what a person typed (SIM-34). */
  setLocation(typed: string): void {
    const at = locationFrom(typed);
    if (at === null) {
      this.say(LOCATION_HELP);
      return;
    }
    this.send({ action: 'location', at });
  }

  clearLocation(): void {
    this.send({ action: 'location', at: null });
  }

  setTextSize(size: SimTextSize): void {
    this.send({ action: 'text_size', size });
  }

  // MARK: Selecting (SIM-31)

  /** Select Element: the next click picks. Only while it is on, with a picture, for a driver. */
  startSelecting(): void {
    if (!this.isOn || this.state.frame === null || this.watching) return;
    this.store.setState({ selection: { kind: 'aiming' } });
  }

  stopSelecting(): void {
    this.picks += 1;
    if (this.state.selection.kind !== 'off') this.store.setState({ selection: { kind: 'off' } });
  }

  /**
   * Asks what is at `point`, a fraction of the upright screen. Beside the stream, so the answer
   * is surely this pick's: no touch is sent and whoever drives goes on driving.
   */
  async select(point: { readonly x: number; readonly y: number }): Promise<void> {
    if (this.state.selection.kind === 'off') return;
    this.picks += 1;
    const pick = this.picks;
    this.store.setState({ selection: { kind: 'asking' } });
    let failure: string | null = null;
    let picked: SimSelection = { kind: 'aiming' };
    try {
      const reply = await this.request({
        type: 'sim',
        project_root: this.projectRoot,
        op: { action: 'pick', sim_id: this.simId, x: point.x, y: point.y },
      });
      if (reply.type === 'sim_picked') {
        picked = { kind: 'picked', element: reply.element, path: reply.path };
      } else if (reply.type === 'error') {
        failure =
          reply.code === 'SIM_NOT_FOUND' ? 'There is nothing to select there.' : reply.message;
      } else {
        failure = 'Unexpected reply from the daemon';
      }
    } catch (error: unknown) {
      failure = errorText(error);
    }
    if (pick !== this.picks) return;
    this.store.setState({ selection: picked });
    if (failure !== null) this.say(failure);
  }

  /** Puts what is selected in `chat`'s message box (C5), and says so. */
  addSelection(chat: SimChat | null): void {
    const selection = this.state.selection;
    if (selection.kind !== 'picked') return;
    if (chat === null) {
      this.say('There is no chat in this workspace. Open one here, then add this again.');
      return;
    }
    const name = this.state.sim?.name ?? this.knownName ?? 'Simulator';
    chat.add(pickChatText(name, selection.element, chat.sharesFiles ? selection.path : null));
    this.stopSelecting();
    this.say(`Added to ${chat.name}\u2019s message box.`);
  }

  /** Opens a web address or an app's deep link on it (Open Link, SIM-32). */
  openUrl(url: string): void {
    this.send({ action: 'open_url', url });
  }

  toggleAppearance(): void {
    const appearance = this.state.sim?.appearance ?? null;
    if (appearance === null) return;
    this.send({ action: 'appearance', appearance: appearance === 'dark' ? 'light' : 'dark' });
  }

  screenshot(): void {
    this.send({ action: 'screenshot' });
  }

  setRecording(on: boolean): void {
    this.send({ action: 'record', on });
  }

  /** How large the pane draws the screen, in physical pixels; frames come no larger. */
  resize(width: number, height: number): void {
    if (width <= 0 || height <= 0) return;
    const last = this.drawnSize;
    if (last !== null && last.width === width && last.height === height) return;
    this.drawnSize = { width, height };
    // A viewer that only watches sends nothing but acks: the daemon refuses even its size.
    if (this.watching) return;
    this.connection.resize(this.resizeOp(this.drawnSize));
  }

  /** The view drew frame `seq`: the daemon may send the next (it keeps at most two ahead). */
  frameDrawn(seq: number): void {
    this.connection.send({ action: 'frame_ack', seq });
  }

  hideNotice(): void {
    this.notices.hide();
  }

  private resizeOp(size: { width: number; height: number }): SimOp {
    return { action: 'resize', width: size.width, height: size.height };
  }

  private takeControl(): void {
    if (this.state.sim?.driver === 'human') this.store.setState({ drivingHere: true });
    else this.tookControl = true;
  }

  /** Whether this viewer may only watch: then it sends nothing but frame acks. */
  private get watching(): boolean {
    return !this.mayDrive || this.state.refused;
  }

  private send(op: SimOp): void {
    // The daemon refuses a watcher everything but acks, and the refusal would be news to a
    // person who did nothing.
    if (this.watching) return;
    this.acted = true;
    this.connection.send(op);
  }

  /** A request outside the stream; its failure is said over the screen. */
  private ask<T>(run: () => Promise<T>, then: (value: T) => void): void {
    this.store.setState({ asking: true });
    run().then(
      (value) => {
        this.store.setState({ asking: false });
        then(value);
      },
      (error: unknown) => {
        this.store.setState({ asking: false });
        this.say(errorText(error));
      },
    );
  }

  private say(text: string): void {
    this.notices.show({ kind: 'text', text });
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
        this.notices.show(
          { kind: 'saved', path: event.path, recording: event.what === 'recording' },
          SIM_SAVED_NOTICE_MS,
        );
        return;
      case 'apps':
        this.installed(event.apps);
        return;
      case 'notice':
        this.tookControl = false;
        // Only an install is refused for its app or its path on this stream (launch goes with
        // an id the daemon named): one fewer to wait for. Any other error may be another op's.
        if (this.installing !== null && INSTALL_REFUSALS.includes(event.code)) this.answered();
        if (event.code === 'not_granted') this.store.setState({ refused: true });
        if (event.code !== 'not_granted' || this.acted) this.say(event.message);
        return;
      case 'retrying':
        // Control is the stream's: the daemon gives it back when the connection drops.
        this.tookControl = false;
        this.interrupted();
        this.stopSelecting();
        this.store.setState({
          drivingHere: false,
          phase:
            event.attempt > SIM_FAILED_AFTER
              ? { kind: 'failed', code: null, message: event.message }
              : { kind: 'connecting' },
        });
        return;
      case 'closed':
        this.connection.stop();
        this.tookControl = false;
        this.interrupted();
        this.stopSelecting();
        this.store.setState({
          phase: { kind: 'closed', message: event.message },
          sim: null,
          frame: null,
          drivingHere: false,
        });
        return;
      case 'failed':
        this.connection.stop();
        this.tookControl = false;
        this.interrupted();
        this.stopSelecting();
        this.store.setState({
          phase: { kind: 'failed', code: event.code, message: event.message },
          frame: null,
          drivingHere: false,
        });
        return;
    }
  }

  private adopt(sim: SimInfo): void {
    if (sim.sim_id !== this.simId) return;
    const renamed = sim.name !== this.knownName;
    this.knownName = sim.name;
    let drivingHere = this.state.drivingHere;
    if (sim.driver === 'human') {
      if (this.tookControl) {
        drivingHere = true;
        this.tookControl = false;
      }
    } else {
      drivingHere = false;
    }
    // Off or turning off: the last picture is stale. A frame that came while it was starting
    // is kept (a still screen may send no other), under the cover until the state says on.
    const stale = sim.power === 'off' || sim.power === 'shutting_down';
    const frame = stale ? null : this.state.frame;
    const turned = sim.screen?.orientation !== this.state.sim?.screen?.orientation;
    this.store.setState({ sim, frame, drivingHere });
    if (sim.power !== 'on') this.stopSelecting();
    else if (turned && this.state.selection.kind !== 'off') {
      // What was outlined is elsewhere now.
      this.picks += 1;
      this.store.setState({ selection: { kind: 'aiming' } });
    }
    if (renamed) this.onSim(sim);
  }
}
