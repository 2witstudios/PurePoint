// Front end of the simulator pane sessions: `src-tauri/src/sim/`. Each simulator pane opens one
// session, which holds its own `sim_attach` stream to the project's daemon (this PC's, or a mesh
// machine's, reached as its terminals are). Every message is a JSON {@link SimStreamEvent}, in
// stream order; frames carry the daemon's base64 JPEG unchanged.
import { invoke } from '@tauri-apps/api/core';
import type { SimApp, SimClosedReason, SimInfo, SimOp } from '../protocol';
import { joinSimOps } from '../model/sim';
import { type LiveStream, openLiveStream } from './liveStream';

/** What the backend reports (`session::SimEvent`). */
export type SimStreamEvent =
  /** The simulator the session shows, or its new state. */
  | { type: 'sim'; sim: SimInfo }
  /** Attached; frames follow while the simulator is on. */
  | { type: 'live' }
  /**
   * A frame: `data` is a base64 JPEG, `width` x `height` pixels before turning; turn it
   * `rotation` degrees clockwise to show it upright. Ack `seq` once handled.
   */
  | { type: 'frame'; seq: number; data: string; width: number; height: number; rotation: number }
  /** A screenshot or recording saved on the simulator's machine. */
  | { type: 'saved'; what: 'screenshot' | 'recording'; path: string }
  /** The apps an `install` on the stream answered. */
  | { type: 'apps'; apps: SimApp[] }
  /** An op on the stream was done, with nothing more to tell. */
  | { type: 'done' }
  /** A transient problem to show over the screen (a refused op). */
  | { type: 'notice'; code: string; message: string }
  /** The connection failed; the session tries again after `delayMs`. */
  | { type: 'retrying'; attempt: number; delayMs: number; message: string }
  /** The stream is over: the simulator is gone, or another project's agent has it. */
  | { type: 'closed'; reason: SimClosedReason; message: string }
  /** A refusal only the person can fix. The session has ended. */
  | { type: 'failed'; code: string; message: string };

export interface SimOpenOptions {
  readonly simId: string;
  /** A remote machine's daemon instead of the local one. */
  readonly machineId?: string | null;
}

/** One pane's stream (see `LiveStream.send` for `live`). */
export type SimStream = LiveStream<SimOp>;

/** Opens a stream; injectable so the session logic tests without Tauri. */
export type OpenSimStream = (
  projectRoot: string,
  options: SimOpenOptions,
  onEvent: (event: SimStreamEvent) => void,
) => Promise<SimStream>;

/** Open a session on a simulator of `projectRoot`'s machine (`sim_open`). */
export const openSimStream: OpenSimStream = (projectRoot, options, onEvent) =>
  openLiveStream(
    { open: 'sim_open', send: 'sim_send', close: 'sim_close' },
    { projectRoot, simId: options.simId, machineId: options.machineId ?? null },
    onEvent,
    joinSimOps,
  );

/**
 * Copies a file dropped on a pane to this computer's temp folder (`sim_save_drop`) and returns
 * its path there, for `install`: the page has the file's bytes but not its path (C6).
 */
export async function saveDrop(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  return invoke<string>('sim_save_drop', bytes, {
    headers: { 'x-file-name': encodeURIComponent(file.name) },
  });
}

/** Deletes a dropped file's copy once it was installed or refused; best effort. */
export function forgetDrop(path: string): Promise<boolean> {
  return invoke<boolean>('sim_forget_drop', { path }).catch(() => false);
}
