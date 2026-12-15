import { describe, expect, it } from 'vitest';
import type { MeshComputerRow } from './meshDeviceCatalog.ts';
import {
  meshAgo,
  meshLabel,
  meshMembership,
  meshRowDetails,
  meshRowProblem,
  meshRowState,
  meshRowTried,
} from './meshDeviceText.ts';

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
    sshHost: null,
    ...fields,
  };
}

describe('MeshDeviceText (C44)', () => {
  it('given a member, should label it <name>:<id> (C30)', () => {
    expect(meshLabel('studio', 'm-studio')).toBe('studio:m-studio');
  });

  it('given each state, should say it in a few words', () => {
    expect(meshRowState(row({ source: 'this', state: 'self' }))).toBe('This computer');
    expect(meshRowState(row({ state: null, checking: true }))).toBe('Checking…');
    expect(meshRowState(row({ source: 'ssh', state: null }))).toBeNull();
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

  it('given a probe, should show route, round trip, versions and last seen when not ok', () => {
    expect(
      meshRowDetails(
        row({
          route: 'direct',
          address: '10.0.0.5:7443',
          rttMs: 12,
          daemonVersion: '0.9.1',
          policyVersion: 4,
          lastSeen: 100,
        }),
        200,
      ),
    ).toEqual(['Direct · 10.0.0.5:7443', '12 ms', 'PurePoint 0.9.1', 'Policy 4']);
    expect(meshRowDetails(row({ route: 'hub', state: 'unreachable', lastSeen: 100 }), 400)).toEqual(
      ['Through the hub', 'Last seen 5 min ago'],
    );
  });

  it('given skipped routes, should say why each was skipped', () => {
    expect(meshRowTried(row())).toBeNull();
    expect(
      meshRowTried(
        row({
          tried: [
            { candidate: '10.0.0.9:7443', skipped: 'rule', route: null },
            { candidate: 'hub', skipped: 'timeout', route: null },
          ],
        }),
      ),
    ).toBe('Tried 10.0.0.9:7443 (not allowed by a rule), hub (timed out)');
  });

  it('given a reason a newer daemon adds, should show the route generically rather than drop it', () => {
    expect(
      meshRowTried(
        row({
          tried: [
            { candidate: '10.0.0.9:7443', skipped: 'version', route: 'direct' },
            { candidate: '203.0.113.5:7743', skipped: 'unreachable', route: 'hub' },
            { candidate: '10.0.0.10:7443', skipped: 'constructor', route: null },
          ],
        }),
      ),
    ).toBe(
      'Tried 10.0.0.9:7443 (no common protocol), 203.0.113.5:7743 through the hub (unreachable), 10.0.0.10:7443 (skipped)',
    );
  });

  it('given admin and a certificate, should say both', () => {
    const day = (unix: number) => `day ${String(unix)}`;
    expect(meshMembership(false, null, 0, day)).toBeNull();
    expect(meshMembership(true, 500, 100, day)).toBe('Admin · Certificate until day 500');
    expect(meshMembership(false, 50, 100, day)).toBe('Certificate expired day 50');
  });

  it('given seconds, should say how long ago', () => {
    expect(meshAgo(100, 130)).toBe('just now');
    expect(meshAgo(0, 7200)).toBe('2 h ago');
    expect(meshAgo(0, 3 * 86_400)).toBe('3 d ago');
    expect(meshAgo(500, 100)).toBe('just now');
  });
});
