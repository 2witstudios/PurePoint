// Streamed daemon requests through the backend (`src-tauri/src/daemon/stream.rs`): a C5
// `clone_project` answers with `clone_progress` frames and then one terminal reply. The backend
// relays every reply over a Tauri channel until the terminal one, which `daemon_request` and
// `machine_request` cannot do because they return only the first reply.
import { Channel, invoke } from '@tauri-apps/api/core';

import type { DaemonStreamRequester } from './daemonConnection.ts';

/** How long to wait, after the backend finished, for a terminal frame still in flight. */
const LAST_FRAME_GRACE_MS = 2000;

/** Thrown when the stream ended without a frame that `onFrame` accepted as its last. */
export class DaemonStreamEnded extends Error {
  constructor() {
    super('The daemon stopped answering before the clone finished.');
    this.name = 'DaemonStreamEnded';
  }
}

/**
 * A {@link DaemonStreamRequester} for the local daemon (`machineId` null) or a machine's daemon,
 * through the backend. Resolves once `onFrame` accepts a frame as the last; rejects with the
 * backend's error, or with {@link DaemonStreamEnded} when the stream ends first.
 */
export function backendStreamRequester(machineId: string | null): DaemonStreamRequester {
  return {
    stream(request, onFrame) {
      return new Promise<void>((resolve, reject) => {
        let done = false;
        const channel = new Channel<unknown>((frame) => {
          if (done) return;
          if (onFrame(frame)) {
            done = true;
            resolve();
          }
        });
        const args =
          machineId === null
            ? { json: request, onFrame: channel }
            : { machineId, json: request, onFrame: channel };
        invoke<null>(machineId === null ? 'daemon_stream_request' : 'machine_stream_request', args)
          .then(() => {
            // Channel frames and the command's own reply travel separately: give the last
            // frame a moment to arrive before calling the stream short.
            setTimeout(() => {
              if (!done) {
                done = true;
                reject(new DaemonStreamEnded());
              }
            }, LAST_FRAME_GRACE_MS);
          })
          .catch((error: unknown) => {
            if (!done) {
              done = true;
              reject(error instanceof Error ? error : new Error(backendMessage(error)));
            }
          });
      });
    },
  };
}

/** The backend's error payload (`DaemonError`), as text. */
function backendMessage(error: unknown): string {
  if (typeof error === 'string') return error;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    const message = error.message;
    if (typeof message === 'string') return message;
  }
  return 'The daemon request failed.';
}
