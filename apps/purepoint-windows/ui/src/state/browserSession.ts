// Port of apps/purepoint-macos/purepoint-macos/State/BrowserSession.swift (the session's state and
// actions): one browser pane's live view of a tab of the project's browser.
//
// The browser runs on the project's daemon's machine. The stream itself (open a tab if the pane
// has none, attach, reopen a lost tab on its last page, reconnect) runs in the backend
// (`src-tauri/src/browser/session.rs`, through services/browser.ts); this keeps what the pane
// shows and turns the person's actions into ops on that stream.
//
// Differences from Swift:
// - Frames are acked by the view once it has handled them (`frameDrawn`), not here: the
//   decode happens in the view's canvas. Handled means drawn, superseded by a newer drawn
//   frame, or undecodable; a frame from a closed or reopened tab's stream is never acked.
// - A resize asked for before the backend session exists is kept and sent once it does (the
//   backend then replays it on every reattach, as the Swift session does).
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { BrowserInputEvent, BrowserOp, BrowserTabInfo, Request, Response } from '../protocol';
import {
  BROWSER_FAILED_AFTER,
  BROWSER_NOTICE_MS,
  COPY_SELECTION_EXPRESSION,
  DEFAULT_FRAME_SIZE,
  type BrowserPhase,
  type Size,
  evalText,
  isHumanDriving,
} from '../model/browser';
import {
  type BrowserStream,
  type BrowserStreamEvent,
  type OpenBrowserStream,
  openBrowserStream,
} from '../services/browser';
import { daemonRequest } from '../services/daemon';

/** The frame on screen: a base64 JPEG and the CSS viewport it shows. */
export interface BrowserFrame {
  /** Which attach stream sent it: a new stream (a reconnect, or a replaced tab) numbers frames afresh. */
  readonly stream: number;
  readonly seq: number;
  readonly data: string;
  readonly width: number;
  readonly height: number;
}

export interface BrowserSessionFields {
  readonly phase: BrowserPhase;
  readonly tab: BrowserTabInfo | null;
  readonly frame: BrowserFrame | null;
  /** The CSS viewport the current frame shows, for mapping input coordinates. */
  readonly frameSize: Size;
  /** A transient problem to show over the page. */
  readonly notice: string | null;
  /** The attach stream now live (counted from 1): its frames number afresh. */
  readonly stream: number;
}

export interface BrowserSessionOptions {
  readonly projectRoot: string;
  /** A remote project's machine, whose daemon runs its browser. */
  readonly machineId: string | null;
  readonly tabId: string | null;
  readonly url: string | null;
  /** The pane shows another tab or page: record it so it reattaches after a relaunch. */
  readonly onTabChange?: (tabId: string, url: string | null) => void;
  readonly open?: OpenBrowserStream;
  /** Sends a plain request to this computer's daemon (the sign-in window is local only). */
  readonly request?: (request: Request) => Promise<Response>;
  /** Puts Copy's text on the clipboard. */
  readonly copy?: (text: string) => void;
  readonly setTimer?: (run: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

type Viewport = { width: number; height: number; scale: number };

export class BrowserSession {
  readonly store: StoreApi<BrowserSessionFields>;
  readonly projectRoot: string;
  private onTabChange: (tabId: string, url: string | null) => void;
  private readonly options: BrowserSessionOptions;
  private readonly open: OpenBrowserStream;
  private tabId: string | null;
  private lastUrl: string | null;
  private stream: BrowserStream | null = null;
  /**
   * Streams gone live on the current backend session (one per `live` event), which is how
   * the backend numbers them. Unlike the store's `stream`, it restarts with each session.
   */
  private sessionLive = 0;
  /** Bumped per start and stop, so a superseded stream's late events are dropped. */
  private generation = 0;
  private started = false;
  private viewport: Viewport | null = null;
  private pendingCopy = false;
  private noticeTimer: unknown = null;

  constructor(options: BrowserSessionOptions) {
    this.options = options;
    this.projectRoot = options.projectRoot;
    this.open = options.open ?? openBrowserStream;
    this.onTabChange = options.onTabChange ?? (() => undefined);
    this.tabId = options.tabId;
    this.lastUrl = options.url;
    this.store = createStore<BrowserSessionFields>()(() => ({
      phase: { kind: 'connecting' },
      tab: null,
      frame: null,
      frameSize: DEFAULT_FRAME_SIZE,
      notice: null,
      stream: 0,
    }));
  }

  /** Who records the tab and page the pane shows (the view keeps it current). */
  setOnTabChange(onTabChange: (tabId: string, url: string | null) => void): void {
    this.onTabChange = onTabChange;
  }

  get state(): BrowserSessionFields {
    return this.store.getState();
  }

  get isHumanDriving(): boolean {
    return isHumanDriving(this.state.tab);
  }

  start(): void {
    if (this.started) return;
    this.started = true;
    const generation = ++this.generation;
    this.sessionLive = 0;
    this.store.setState({ phase: { kind: 'connecting' } });
    const current = (): boolean => generation === this.generation;
    this.open(
      this.projectRoot,
      { tabId: this.tabId, url: this.lastUrl, machineId: this.options.machineId },
      (event) => {
        if (current()) this.handle(event);
      },
    ).then(
      (stream) => {
        if (!current()) {
          void stream.close();
          return;
        }
        this.stream = stream;
        if (this.viewport !== null) this.sendResize(this.viewport);
      },
      (error: unknown) => {
        if (!current()) return;
        this.started = false;
        this.store.setState({ phase: { kind: 'failed', message: errorText(error) } });
      },
    );
  }

  stop(): void {
    this.generation += 1;
    this.started = false;
    const stream = this.stream;
    this.stream = null;
    void stream?.close().catch(() => undefined);
    this.clearNotice();
  }

  /** Opens a fresh tab on the last page, after the tab closed or the session failed. */
  reopen(): void {
    this.stop();
    this.tabId = null;
    this.store.setState({ frame: null });
    this.start();
  }

  // MARK: - Actions

  /**
   * Opens this page in a visible browser window on this computer, to sign in with Google, a
   * passkey or a password manager (Swift `BrowserSession.signIn`). The pane follows the
   * window's tab and returns to the headless browser when the window closes.
   */
  signIn(): void {
    const url = this.state.tab?.url ?? this.lastUrl;
    this.signInRequest({ action: 'sign_in', url: url ?? null }, true);
  }

  /** Closes the sign-in window; the pane reopens the page headless. */
  finishSignIn(): void {
    this.signInRequest({ action: 'sign_in', done: true }, false);
  }

  private signInRequest(op: BrowserOp, follow: boolean): void {
    const request = this.options.request ?? daemonRequest;
    request({ type: 'browser', project_root: this.projectRoot, op }).then(
      (reply) => {
        if (reply.type === 'browser_tab' && follow) {
          // The old tab closed with the headless browser: follow the window's tab.
          this.stop();
          this.tabId = reply.tab.tab_id;
          this.start();
        } else if (reply.type === 'error') {
          this.showNotice(reply.message);
        }
      },
      (error: unknown) => {
        this.showNotice(errorText(error));
      },
    );
  }

  navigate(address: string): void {
    const url = address.trim();
    if (url === '') return;
    this.send({ action: 'navigate', url });
  }

  goBack(): void {
    this.send({ action: 'history', direction: 'back' });
  }

  goForward(): void {
    this.send({ action: 'history', direction: 'forward' });
  }

  reload(): void {
    this.send({ action: 'history', direction: 'reload' });
  }

  /** Take the tab from agents, or hand it back to them. */
  setHumanDriving(human: boolean): void {
    this.send({ action: 'control', driver: human ? 'human' : 'agent' });
  }

  input(event: BrowserInputEvent): void {
    this.send({ action: 'input', event });
  }

  /** Copy the page's selected text to the clipboard. */
  copySelection(): void {
    this.pendingCopy = true;
    this.send({ action: 'eval', expression: COPY_SELECTION_EXPRESSION });
  }

  /** The pane's size in CSS pixels and its pixel density; the page's viewport follows it. */
  resize(width: number, height: number, scale: number): void {
    if (width <= 0 || height <= 0) return;
    const last = this.viewport;
    if (last !== null && last.width === width && last.height === height && last.scale === scale) {
      return;
    }
    this.viewport = { width, height, scale };
    if (this.stream !== null) this.sendResize(this.viewport);
  }

  /** The view drew frame `seq`: the daemon may send the next (it keeps at most two ahead). */
  frameDrawn(seq: number): void {
    this.send({ action: 'frame_ack', seq });
  }

  private sendResize(viewport: Viewport): void {
    this.send({ action: 'resize', ...viewport });
  }

  /**
   * Sends `op` bound to the backend session's latest stream (see `BrowserStream.send`),
   * live or not: an op made while reconnecting (an ack of an old frame, say) then names
   * the stream that ended, and the backend drops it once a newer one is live. Before
   * any stream it names 0, which no stream has.
   */
  private send(op: BrowserOp): void {
    void this.stream?.send(op, this.sessionLive).catch(() => undefined);
  }

  // MARK: - Stream events

  /** One event from the backend session. Exposed for tests. */
  handle(event: BrowserStreamEvent): void {
    switch (event.type) {
      case 'tab':
        this.adopt(event.tab);
        return;
      case 'live':
        this.sessionLive += 1;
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
          },
          frameSize: { width: event.width, height: event.height },
        });
        return;
      case 'eval_result': {
        const text = evalText(event.value);
        if (this.pendingCopy && text !== null) this.options.copy?.(text);
        this.pendingCopy = false;
        return;
      }
      case 'notice':
        this.showNotice(event.message);
        return;
      case 'retrying':
        // The backend keeps trying; after three misses the pane says so (and offers Try Again).
        this.store.setState({
          phase:
            event.attempt > BROWSER_FAILED_AFTER
              ? { kind: 'failed', message: event.message }
              : { kind: 'connecting' },
        });
        return;
      case 'closed':
        this.ended();
        if (this.state.tab?.sign_in === true) {
          // The sign-in window closed: show the page again in the headless browser, which
          // now has what the person signed in to.
          this.reopen();
          return;
        }
        this.store.setState({ phase: { kind: 'closed' }, frame: null });
        return;
      case 'failed':
        this.ended();
        this.store.setState({ phase: { kind: 'failed', message: event.message } });
        return;
    }
  }

  /** The backend session ended on its own: release it (the tab, if any, stays open). */
  private ended(): void {
    // A stream still opening is closed when it arrives, like one superseded by `stop`.
    this.generation += 1;
    this.started = false;
    const stream = this.stream;
    this.stream = null;
    void stream?.close().catch(() => undefined);
  }

  private adopt(tab: BrowserTabInfo): void {
    const before = this.state.tab;
    const changed = before?.tab_id !== tab.tab_id || before.url !== tab.url;
    this.store.setState({ tab });
    this.tabId = tab.tab_id;
    if (tab.url !== 'about:blank') this.lastUrl = tab.url;
    if (changed) this.onTabChange(tab.tab_id, this.lastUrl);
  }

  private showNotice(text: string): void {
    this.clearNotice();
    this.store.setState({ notice: text });
    const setTimer = this.options.setTimer ?? ((run, ms) => setTimeout(run, ms));
    this.noticeTimer = setTimer(() => {
      this.noticeTimer = null;
      this.store.setState({ notice: null });
    }, BROWSER_NOTICE_MS);
  }

  private clearNotice(): void {
    if (this.noticeTimer === null) return;
    const clearTimer =
      this.options.clearTimer ??
      ((handle) => {
        clearTimeout(handle as ReturnType<typeof setTimeout>);
      });
    clearTimer(this.noticeTimer);
    this.noticeTimer = null;
  }
}

function errorText(error: unknown): string {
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
