// The shared C46 device-join table (docs/reference/fixtures/mesh-device-join), which the macOS
// Swift tests (MeshDeviceJoinFixtureTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/mesh-device-join/join.json?raw';
import type { PendingMember, Response } from '../protocol';
import type { MeshPreset } from './meshGrants.ts';
import { meshRosterFrom } from './meshMachines.ts';
import {
  MESH_DEVICE_JOIN_TEXTS,
  approveRequest,
  deviceAccessFrom,
  deviceAccessWarning,
  deviceFingerprint,
  sessionLines,
  sessionsFromFrame,
  deviceJoinText,
  inviteFrom,
  isPendingFrame,
  joiningFromFrame,
  localTime,
  pendingFromFrame,
  pendingRows,
  refuseRequest,
} from './meshDeviceJoin.ts';
import { meshSnapshot } from '../test/meshSnapshot.ts';

const fixture = JSON.parse(fixtureText) as {
  fingerprintCases: { memberId: string; expect: string }[];
  names: Record<string, string>;
  thisMember: string;
  pendingCases: {
    name: string;
    pending: PendingMember;
    expect: { memberId: string; name: string; fingerprint: string; via: string | null };
  }[];
  approveCases: { name: string; member: string; preset: string; to: string; expect: unknown }[];
  accessCases: { name: string; devices: unknown; expect: string | null }[];
  sessionCases: {
    name: string;
    member: string;
    sessions: unknown[];
    expect: { session: string; since: number; text: string }[];
  }[];
  joiningCases: { name: string; frame: unknown; expect: Record<string, unknown> | null }[];
  texts: Record<string, string>;
};

describe('mesh device join fixture (C46, rulings 28 and 31)', () => {
  it('given a member ID, should show the 8 characters the phone shows', () => {
    expect(fixture.fingerprintCases.length).toBeGreaterThan(0);
    for (const test of fixture.fingerprintCases) {
      expect(deviceFingerprint(test.memberId), test.memberId).toBe(test.expect);
    }
  });

  it('given a pending join, should list its name, fingerprint and the computer holding it', () => {
    for (const test of fixture.pendingCases) {
      const [row] = pendingRows([test.pending], fixture.thisMember, fixture.names);
      expect(
        {
          memberId: row?.memberId,
          name: row?.name,
          fingerprint: row?.fingerprint,
          via: row?.via,
        },
        test.name,
      ).toEqual(test.expect);
      expect(row?.at).toBe(test.pending.at);
      expect(row?.expiresAt).toBe(test.pending.expires_at);
    }
  });

  it('given an approval, should send a device its preset on its target, and a machine neither', () => {
    for (const test of fixture.approveCases) {
      expect(approveRequest(test.member, test.preset as MeshPreset, test.to), test.name).toEqual(
        test.expect,
      );
    }
  });

  it('given a machine that left as an admin, should say approving makes it one again', () => {
    const [test] = fixture.pendingCases;
    const row = (returning?: PendingMember['returning']) =>
      pendingRows(
        [
          {
            ...(test?.pending as PendingMember),
            ...(returning === undefined ? {} : { returning }),
          },
        ],
        null,
        {},
      )[0]?.returningAdmin;
    expect([row('admin'), row('member'), row()]).toEqual([true, false, false]);
  });

  it('given a refusal, should send the member', () => {
    expect(refuseRequest('d-abcdefgh23456712')).toEqual({
      type: 'mesh_refuse',
      member: 'd-abcdefgh23456712',
    });
  });

  it('given whether this computer takes phones, should say why not like macOS (C45, ruling 26)', () => {
    expect(fixture.accessCases.length).toBeGreaterThan(0);
    for (const test of fixture.accessCases) {
      const roster = meshRosterFrom({
        type: 'mesh_result',
        mesh: { member_id: 'm-desk' },
        ...(test.devices === null ? {} : { devices: test.devices }),
      } as unknown as Response);
      expect(deviceAccessWarning(roster?.devices ?? null), test.name).toBe(test.expect);
    }
    // A devices value this build can't read is left out, not the roster.
    expect(deviceAccessFrom({ offered: 'maybe' })).toBeNull();
  });

  it("given this computer's sessions, should list each phone's like macOS (C45, ruling 33)", () => {
    expect(fixture.sessionCases.length).toBeGreaterThan(0);
    for (const test of fixture.sessionCases) {
      const sessions =
        sessionsFromFrame({ type: 'device_sessions', sessions: test.sessions }) ?? [];
      expect(sessionLines(sessions, test.member), test.name).toEqual(test.expect);
    }
    // Only a snapshot's `device_sessions`, always sent, or a `device_sessions` frame carries them.
    expect(sessionsFromFrame(meshSnapshot())).toEqual([]);
    expect(sessionsFromFrame({ type: 'pending', pending: [] })).toBeUndefined();
    expect(
      sessionsFromFrame({
        ...meshSnapshot(),
        device_sessions: [
          { session: 's', member_id: 'd', since: 1, via_hub: true },
          // Ruling 33 addendum: `via_hub` is a bool, always sent; anything else is not read.
          { session: 'named', member_id: 'd', since: 1, via_hub: 'hub:443' },
          { session: 'absent', member_id: 'd', since: 1 },
          { x: 1 },
        ],
      }),
    ).toEqual([{ session: 's', memberId: 'd', since: 1, address: '', viaHub: true }]);
  });

  it('given the shared texts, should use the same words', () => {
    expect(fixture.texts).toMatchObject(MESH_DEVICE_JOIN_TEXTS);
    expect(
      deviceJoinText(MESH_DEVICE_JOIN_TEXTS.approveCompare, {
        fingerprint: 'd-abcdef',
        time: '09:05',
      }),
    ).toBe('Check that the phone shows d-abcdef before you approve. Invite used at 09:05.');
  });

  it('given the invite reply, should read it and nothing else', () => {
    expect(inviteFrom({ type: 'mesh_invite_result', payload: '{"x":1}', expires_at: 7 })).toEqual({
      payload: '{"x":1}',
      expiresAt: 7,
    });
    expect(inviteFrom({ type: 'ok' })).toBeNull();
  });

  it('given stream frames, should read the joins from a snapshot or a pending frame only', () => {
    const pending: PendingMember[] = [
      {
        member_id: 'd-a',
        kind: 'device',
        fingerprint: 'd-a',
        name: 'A',
        at: 1,
        expires_at: 2,
        via: 'm-x',
      },
    ];
    expect(pendingFromFrame(meshSnapshot({ members: [], pending }))).toEqual(pending);
    expect(pendingFromFrame({ type: 'pending', pending: [] })).toEqual([]);
    // A snapshot always carries them: an empty list is no joins.
    expect(pendingFromFrame(meshSnapshot())).toEqual([]);
    expect(pendingFromFrame({ type: 'event', member_id: 'm-a', pending })).toBeUndefined();
    expect(pendingFromFrame(null)).toBeUndefined();
    // A malformed entry is skipped, not the list.
    expect(
      pendingFromFrame({ type: 'pending', pending: [{ member_id: 'd-b' }, ...pending] }),
    ).toEqual(pending);
    // An older daemon sends no fingerprint: it is worked out from the member ID.
    expect(
      pendingFromFrame({
        type: 'pending',
        pending: [{ member_id: 'd-kzvwo7abcdefghij', name: 'A', at: 1, expires_at: 2, via: 'm-x' }],
      })?.map((device) => device.fingerprint),
    ).toEqual(['d-kzvwo7']);
    expect(isPendingFrame({ type: 'pending', pending })).toBe(true);
    expect(isPendingFrame(meshSnapshot({ members: [], pending }))).toBe(false);
  });

  it("given this machine's own join, should read it from its frame or a snapshot (V8)", () => {
    expect(fixture.joiningCases.length).toBeGreaterThan(0);
    for (const test of fixture.joiningCases) {
      expect(joiningFromFrame(test.frame), test.name).toEqual(test.expect);
    }
    expect(joiningFromFrame({ type: 'pending', pending: [] })).toBeUndefined();
  });

  it('given Unix seconds, should say the local time as HH:MM', () => {
    const date = new Date(2030, 0, 2, 9, 5, 30);
    expect(localTime(date.getTime() / 1000)).toBe('09:05');
  });
});
