// Command wiring of the local chat credential (WIN-9.7); the Credential Manager store is tested
// in Rust (`secrets::chat`), including one live round trip under a test-only service name.
import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: unknown) => invoke(command, args),
}));

const { credentialManagerSecrets } = await import('./chatSecret');

describe('chat secret', () => {
  beforeEach(() => {
    invoke.mockReset();
  });

  it('given the chat store should only ask by endpoint, never read or write the secret', async () => {
    invoke.mockResolvedValueOnce(true);
    expect(await credentialManagerSecrets.has('ws://127.0.0.1:1/v1')).toBe(true);
    expect(Object.keys(credentialManagerSecrets)).toEqual(['has']);
    expect(invoke).toHaveBeenLastCalledWith('pointguard_chat_secret_has', {
      endpoint: 'ws://127.0.0.1:1/v1',
    });
  });
});
