import { describe, expect, it, vi } from 'vitest';

const invoke = vi.fn<(command: string, args?: unknown) => Promise<void>>(() => Promise.resolve());
let ask: ((event: { payload: number }) => void) | null = null;
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: (event: string, handler: (event: { payload: number }) => void) => {
    expect(event).toBe('unsaved-work-asked');
    ask = handler;
    return Promise.resolve(() => undefined);
  },
}));

const { answerUnsavedWork } = await import('./unsavedWork.ts');

describe('answerUnsavedWork', () => {
  it('answers each question with what is unsaved at that moment', async () => {
    let unsaved: string | null = null;
    await answerUnsavedWork(() => unsaved);
    ask?.({ payload: 1 });
    expect(invoke).toHaveBeenLastCalledWith('unsaved_work_answer', { number: 1, message: null });
    unsaved = 'A file has unsaved changes.';
    ask?.({ payload: 2 });
    expect(invoke).toHaveBeenLastCalledWith('unsaved_work_answer', { number: 2, message: unsaved });
  });
});
