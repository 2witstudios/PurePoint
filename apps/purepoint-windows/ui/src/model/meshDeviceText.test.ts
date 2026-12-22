import { describe, expect, it } from 'vitest';
import type { MeshComputerRow } from './meshDeviceCatalog.ts';
import { meshAgo, meshRowProblem, meshRowState } from './meshDeviceText.ts';

function row(fields: Partial<MeshComputerRow> = {}): MeshComputerRow {
  return {
    id: 'm-studio',
    memberId: 'm-studio',
    name: 'studio',
    source: 'mesh',
    admin: false,
    certNotAfter: null,
    state: 'ok',
    checking: false,
    route: null,
    address: null,
    rttMs: null,
    since: null,
    lastSeen: null,
    daemonVersion: null,
    policyVersion: null,
    tried: [],
    error: null,
    offline: false,
    ...fields,
  };
}

describe('MeshDeviceText (C44)', () => {
  it('given each state, should say it in a few words', () => {
    expect(meshRowState(row({ source: 'this', state: 'self' }))).toBe('This machine');
    expect(meshRowState(row({ state: null, checking: true }))).toBe('Checking…');
    expect(meshRowState(row())).toBe('Connected');
    expect(meshRowState(row({ state: 'unreachable' }))).toBe("Can't reach studio");
    expect(meshRowState(row({ state: 'timeout' }))).toBe('Timed out');
    expect(meshRowState(row({ state: 'revoked' }))).toBe('Removed from the mesh');
    expect(
      meshRowState(row({ state: 'error', error: { code: 'INTERNAL', message: 'boom' } })),
    ).toBe('Error');
  });

  it('given an error, should say what went wrong under the state, never as offline', () => {
    const listed = row({ state: 'error', error: { code: 'PEER_BUSY', message: 'busy' } });
    expect(meshRowState(listed)).toBe('studio is busy');
    expect(meshRowProblem(listed)).toBe('studio is at its limit. Trying again shortly.');
    const unlisted = row({ state: 'error', error: { code: 'INTERNAL', message: 'boom' } });
    expect(meshRowProblem(unlisted)).toBe('boom (INTERNAL)');
    expect(meshRowProblem(row())).toBeNull();
  });

  it("given a refusal in the table, should show the table's title", () => {
    expect(
      meshRowState(row({ state: 'error', error: { code: 'PEER_BUSY', message: 'busy' } })),
    ).toBe('studio is busy');
  });

  it('given seconds, should say how long ago', () => {
    expect(meshAgo(100, 130)).toBe('just now');
    expect(meshAgo(0, 7200)).toBe('2 h ago');
    expect(meshAgo(0, 3 * 86_400)).toBe('3 d ago');
    expect(meshAgo(500, 100)).toBe('just now');
  });
});
