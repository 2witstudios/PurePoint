// Front end of the browser pane sessions: `src-tauri/src/browser/`, the stream half of
// State/BrowserSession.swift. Each browser pane opens one session, which holds its own
// `browser_attach` stream to the project's daemon (this PC's, or a mesh machine's, reached as
// its terminals are). Every message is a JSON {@link BrowserStreamEvent}, in stream order;
// frames carry the daemon's base64 JPEG unchanged.
import type { BrowserOp, BrowserTabInfo } from '../protocol';
import { type LiveStream, openLiveStream } from './liveStream';

/** What the backend reports (`session::BrowserEvent`). */
export type BrowserStreamEvent =
  /** The tab the session shows, or its new state. */
  | { type: 'tab'; tab: BrowserTabInfo }
  /** Attached; frames follow. */
  | { type: 'live' }
  /** A frame: `data` is a base64 JPEG of the CSS viewport `width` x `height`. Ack `seq` once handled (drawn, superseded or undecodable). */
  | { type: 'frame'; seq: number; data: string; width: number; height: number }
  /** The answer to an `eval` sent on the stream. */
  | { type: 'eval_result'; value: unknown }
  /** A transient problem to show over the page. */
  | { type: 'notice'; code: string; message: string }
  /** The connection failed; the session tries again after `delayMs`. */
  | { type: 'retrying'; attempt: number; delayMs: number; message: string }
  /** The tab closed. The session has ended. */
  | { type: 'closed' }
  /** A refusal only the person can fix. The session has ended. */
  | { type: 'failed'; code: string; message: string };

export interface BrowserOpenOptions {
  /** The daemon's tab, `null` to open one (on `url`). */
  tabId: string | null;
  url: string | null;
  /** A remote machine's daemon instead of the local one. */
  machineId?: string | null;
}

/** One pane's stream (see `LiveStream.send` for `live`). */
export type BrowserStream = LiveStream<BrowserOp>;

/** Opens a stream; injectable so the session logic tests without Tauri. */
export type OpenBrowserStream = (
  projectRoot: string,
  options: BrowserOpenOptions,
  onEvent: (event: BrowserStreamEvent) => void,
) => Promise<BrowserStream>;

/** Open a browser session on `projectRoot`'s browser (`browser_open`). */
export const openBrowserStream: OpenBrowserStream = (projectRoot, options, onEvent) =>
  openLiveStream(
    { open: 'browser_open', send: 'browser_send', close: 'browser_close' },
    {
      projectRoot,
      tabId: options.tabId,
      url: options.url,
      machineId: options.machineId ?? null,
    },
    onEvent,
  );
