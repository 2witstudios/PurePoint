import { afterEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn<(command: string) => Promise<unknown>>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string) => invoke(command),
}));

const { hostNameStore, loadHostName, resetHostName } = await import('./hostName.ts');

const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

afterEach(() => {
  resetHostName();
  invoke.mockReset();
});

describe('loadHostName', () => {
  it('given the backend names this PC, should keep the name and ask once', async () => {
    invoke.mockResolvedValue('DESKTOP-OPRO3MQ');
    loadHostName();
    loadHostName();
    await settled();
    expect(hostNameStore.getState().hostName).toBe('DESKTOP-OPRO3MQ');
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('host_name');
  });

  it('given an answer that is not a name, or a failure, should leave it unknown', async () => {
    invoke.mockResolvedValue({ type: 'ok' });
    loadHostName();
    await settled();
    expect(hostNameStore.getState().hostName).toBeNull();
    resetHostName();
    invoke.mockRejectedValue(new Error('no backend'));
    loadHostName();
    await settled();
    expect(hostNameStore.getState().hostName).toBeNull();
  });
});
