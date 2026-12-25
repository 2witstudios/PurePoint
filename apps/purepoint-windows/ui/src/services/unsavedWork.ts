// The window's half of not updating this PC over unsaved work (MESH-ADMIN): before an update another
// machine asked for is downloaded, and again just before it is installed, the backend
// (`src-tauri/src/remote_update.rs`) asks what would be lost. The answer is the sentence that the
// other machine shows, or null when nothing would.
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

/** The backend's question; the payload is its number, which the answer repeats. */
export const UNSAVED_WORK_EVENT = 'unsaved-work-asked';

/** Answers each question with what `unsaved` says at that moment. */
export function answerUnsavedWork(unsaved: () => string | null): Promise<UnlistenFn> {
  return listen<number>(UNSAVED_WORK_EVENT, ({ payload: number }) => {
    invoke('unsaved_work_answer', { number, message: unsaved() }).catch((error: unknown) => {
      console.error('PurePoint: answering what is unsaved failed', error);
    });
  });
}
