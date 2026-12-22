// The composer attachment's byte helpers (moved out of the PiChatDomain cases, WIN-9.4).
import { describe, expect, it } from 'vitest';
import { base64Bytes, bytesToBase64, prefixCharacters } from './composerAttachment.ts';

describe('composer attachment bytes', () => {
  it('given base64 should count decoded bytes', () => {
    expect(base64Bytes(bytesToBase64(new Uint8Array(10)))).toBe(10);
    expect(base64Bytes('')).toBe(0);
  });

  it('given a long text should cut it by characters, not code units', () => {
    expect(prefixCharacters('👍🏽👍🏽', 1)).toBe('👍🏽');
  });
});
