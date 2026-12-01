// Front end of the browser pane sessions: `src-tauri/src/browser/`, the stream half of
// State/BrowserSession.swift. Each browser pane opens one session, which holds its own
// `browser_attach` stream to the project's daemon (this PC's, or a machine's over the same ssh
// relay as its terminals). Every message is a JSON {@link BrowserStreamEvent}, in stream order;
// frames carry the daemon's base64 JPEG unchanged.
import { Channel, invoke } from '@tauri-apps/api/core';
import type { BrowserOp, BrowserTabInfo } from '../protocol';
import { serialSender } from './attach';

export type BrowserSessionId = number;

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

/** One pane's stream. */
export interface BrowserStream {
  readonly id: BrowserSessionId;
  /**
   * An op on the stream's tab (leave `tab_id` out). With `live`, the stream it was made
   * for (counted from 1, one per `live` event; 0 before any): the backend drops it unless
   * that stream is the live one when it is written, so a late ack or keystroke never
   * reaches a replacement stream. Resizes still apply.
   */
  send(op: BrowserOp, live?: number): Promise<void>;
  close(): Promise<void>;
}

/** Opens a stream; injectable so the session logic tests without Tauri. */
export type OpenBrowserStream = (
  projectRoot: string,
  options: BrowserOpenOptions,
  onEvent: (event: BrowserStreamEvent) => void,
) => Promise<BrowserStream>;

/** Open a browser session on `projectRoot`'s browser (`browser_open`). */
export const openBrowserStream: OpenBrowserStream = async (projectRoot, options, onEvent) => {
  const channel = new Channel<BrowserStreamEvent>((event) => {
    onEvent(event);
  });
  const id = await invoke<BrowserSessionId>('browser_open', {
    projectRoot,
    tabId: options.tabId,
    url: options.url,
    onEvent: channel,
    machineId: options.machineId ?? null,
  });
  // Input reaches the page in the order it was sent (key down before up, press before release):
  // concurrent invocations could otherwise arrive in either order (see `serialSender`).
  const inOrder = serialSender();
  return {
    id,
    async send(op, live) {
      await inOrder(() => invoke('browser_send', { sessionId: id, op, stream: live ?? null }));
    },
    async close() {
      await invoke('browser_close', { sessionId: id });
    },
  };
};
