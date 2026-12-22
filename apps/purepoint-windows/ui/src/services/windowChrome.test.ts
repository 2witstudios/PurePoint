import { beforeEach, describe, expect, it, vi } from 'vitest';
import { onCloseHeld, quitWindow } from './windowChrome.ts';

type CloseHandler = (event: { preventDefault: () => void }) => void;

const current = vi.hoisted(() => ({
  onCloseRequested: vi.fn<(handler: CloseHandler) => Promise<() => void>>(),
  destroy: vi.fn(() => Promise.resolve()),
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => current }));

beforeEach(() => {
  vi.clearAllMocks();
});

describe('holding the window open', () => {
  it('given a close, should stop it and call the handler; quitting closes for good', async () => {
    current.onCloseRequested.mockResolvedValue(() => undefined);
    const handler = vi.fn();
    await onCloseHeld(handler);
    const preventDefault = vi.fn();
    current.onCloseRequested.mock.calls[0]?.[0]({ preventDefault });
    expect(preventDefault).toHaveBeenCalledOnce();
    expect(handler).toHaveBeenCalledOnce();
    expect(current.destroy).not.toHaveBeenCalled();
    quitWindow();
    expect(current.destroy).toHaveBeenCalledOnce();
  });
});
