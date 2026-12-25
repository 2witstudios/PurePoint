// Port of apps/purepoint-macos/purepoint-macos/State/BrowserSession.swift (the session's state and
// actions): one browser pane's live view of a project's tab.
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
  type BrowserStreamEvent,
  type OpenBrowserStream,
  openBrowserStream,
} from '../services/browser';
import { daemonRequest } from '../services/daemon';
import { LiveConnection, TimedNotice, errorText } from './liveSession';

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
  private readonly connection: LiveConnection<BrowserOp, BrowserStreamEvent>;
  private readonly notice: TimedNotice;
  private viewport: Viewport | null = null;
  private pendingCopy = false;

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
    this.connection = new LiveConnection(
      (onEvent) =>
        this.open(
          this.projectRoot,
          { tabId: this.tabId, url: this.lastUrl, machineId: this.options.machineId },
          onEvent,
        ),
      {
        event: (event) => {
          this.handle(event);
        },
        failed: (message) => {
          this.store.setState({ phase: { kind: 'failed', message } });
        },
      },
    );
    this.notice = new TimedNotice(
      (notice) => {
        this.store.setState({ notice });
      },
      BROWSER_NOTICE_MS,
      {
        ...(options.setTimer === undefined ? {} : { setTimer: options.setTimer }),
        ...(options.clearTimer === undefined ? {} : { clearTimer: options.clearTimer }),
      },
    );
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
    if (!this.connection.start()) return;
    this.store.setState({ phase: { kind: 'connecting' } });
  }

  stop(): void {
    this.connection.stop();
    this.notice.clear();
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
   * Moves this tab to a visible browser window on this machine, to sign in with Google, a
   * passkey or a password manager (Swift `BrowserSession.signIn`). It keeps its id, so the
   * pane's stream carries on and shows it again when the window closes. `url` is where to
   * start: the tab's `sign_in_needed.url`, else its own page.
   */
  signIn(url: string | null = this.state.tab?.sign_in_needed?.url ?? null): void {
    this.signInRequest({ action: 'sign_in', tab_id: this.tabId, url });
  }

  /** Closes the sign-in window; every tab comes back in the pane that showed it. */
  finishSignIn(): void {
    this.signInRequest({ action: 'sign_in', done: true });
  }

  private signInRequest(op: BrowserOp): void {
    const request = this.options.request ?? daemonRequest;
    request({ type: 'browser', project_root: this.projectRoot, op }).then(
      (reply) => {
        if (reply.type === 'error') this.showNotice(reply.message);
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
    this.connection.resize({ action: 'resize', ...this.viewport });
  }

  /** The view drew frame `seq`: the daemon may send the next (it keeps at most two ahead). */
  frameDrawn(seq: number): void {
    this.send({ action: 'frame_ack', seq });
  }

  private send(op: BrowserOp): void {
    this.connection.send(op);
  }

  // MARK: - Stream events

  /** One event from the backend session. Exposed for tests. */
  handle(event: BrowserStreamEvent): void {
    switch (event.type) {
      case 'tab':
        this.adopt(event.tab);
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
    this.connection.stop();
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
    this.notice.show(text);
  }
}
