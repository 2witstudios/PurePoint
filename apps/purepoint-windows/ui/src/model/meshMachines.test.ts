import { describe, expect, it } from 'vitest';
import type { Response } from '../protocol';
import type { Machine } from './machine.ts';
import { applyMeshStream } from './meshDeviceCatalog';
import {
  actionErrorMessage,
  isMemberId,
  meshMachinesFrom,
  meshOfflineState,
  meshRosterFrom,
  meshStreamChangesRoster,
  mergeMachineLists,
  meshRefusalMessage,
  refusalMessage,
  rosterName,
  sshMachinesMergedIntoMesh,
} from './meshMachines.ts';
import { meshSnapshot } from '../test/meshSnapshot.ts';

function meshResult(): Response {
  return {
    type: 'mesh_result',
    mesh: {
      mesh_id: 'x-mesh',
      name: 'Home',
      member_id: 'm-this',
      admin: true,
      policy_version: 3,
      cert_expires_at: 100,
      root_fingerprint: 'aa',
    },
    policy: {
      mesh_id: 'x-mesh',
      name: 'Home',
      version: 3,
      issued_at: 1,
      admin_epoch: 1,
      hub: null,
      members: [
        { id: 'm-this', kind: 'computer', name: 'laptop', cert_serial: '1', admin: true },
        { id: 'm-studio', kind: 'computer', name: 'studio', cert_serial: '2', admin: false },
        {
          id: 'm-gone',
          kind: 'computer',
          name: 'old',
          cert_serial: '3',
          admin: false,
          cert_not_after: 9,
        },
        { id: 'd-phone', kind: 'device', name: 'phone', cert_serial: '4', admin: false },
      ],
      revoked: [{ id: 'm-gone', cert_serial: null, at: 2, reason: 'lost' }],
      grants: [],
    },
  };
}

describe('mesh computers as machines (C41)', () => {
  it('given a mesh with no policy yet, should keep this computer with no other members', () => {
    const result = meshResult();
    if (result.type !== 'mesh_result') throw new Error('mesh_result');
    // The daemon sends `policy: null` before its first policy apply.
    const roster = meshRosterFrom({ ...result, policy: null } as unknown as Response);
    expect(roster?.thisMember).toBe('m-this');
    expect(roster?.members).toEqual([]);
    expect(roster?.policyVersion).toBe(3);
    expect(meshMachinesFrom(roster)).toEqual([]);
  });

  it('given unbound machine sockets and a policy version, should keep both', () => {
    const result = meshResult();
    if (result.type !== 'mesh_result') throw new Error('mesh_result');
    const roster = meshRosterFrom({
      ...result,
      unbound_machine_sockets: [{ member_id: 'm-studio', error: 'access denied' }],
    });
    expect(roster?.policyVersion).toBe(3);
    expect(roster?.unboundSockets).toEqual([{ memberId: 'm-studio', error: 'access denied' }]);
  });

  it('given a roster, should list every computer but this one, not revoked, as a mesh machine', () => {
    const roster = meshRosterFrom(meshResult());
    expect(roster?.thisMember).toBe('m-this');
    expect(roster?.members.find((member) => member.id === 'm-gone')?.cert_not_after).toBe(9);
    expect(meshMachinesFrom(roster)).toEqual([
      { id: 'm-studio', name: 'studio', sshHost: '', kind: 'mesh' },
    ]);
  });

  it('given no mesh or another reply, should list none', () => {
    expect(meshRosterFrom({ type: 'mesh_result', mesh: null })).toBeNull();
    expect(meshRosterFrom({ type: 'error', code: 'X', message: 'x' })).toBeNull();
    expect(meshMachinesFrom(null)).toEqual([]);
  });

  it('given registered and mesh machines, should list the registered first, each id once', () => {
    const ssh: Machine = { id: '6f1c2b3a-1111-4222-8333-944455556666', name: 'box', sshHost: 'b' };
    const mesh: Machine = { id: 'm-studio', name: 'studio', sshHost: '', kind: 'mesh' };
    expect(mergeMachineLists([ssh], [mesh, mesh])).toEqual([ssh, mesh]);
  });

  it('given member IDs and UUIDs, should tell them apart', () => {
    expect(isMemberId('m-abcdefghijklmnop')).toBe(true);
    expect(isMemberId('6f1c2b3a-1111-4222-8333-944455556666')).toBe(false);
    expect(isMemberId('d-phone')).toBe(false);
  });
});

describe('one computer, two ways in (R14)', () => {
  it('given an SSH machine the registry names as a listed mesh computer, should merge it into that one', () => {
    const merged = sshMachinesMergedIntoMesh([
      { id: 'ssh-1', memberId: 'M-STUDIO' },
      { id: 'ssh-2', memberId: 'm-elsewhere' },
      { id: 'ssh-3', memberId: null },
      { id: 'ssh-4' },
      { id: 'm-studio', kind: 'mesh' },
    ]);
    expect([...merged]).toEqual(['ssh-1']);
  });

  it('given no listed mesh computer, should merge nothing', () => {
    expect(sshMachinesMergedIntoMesh([{ id: 'ssh-1', memberId: 'm-studio' }]).size).toBe(0);
  });
});

describe('the mesh stream and the roster', () => {
  it('given a snapshot or an event for an unlisted member, should read the roster again', () => {
    const listed = new Set(['m-studio']);
    expect(meshStreamChangesRoster(meshSnapshot({ members: [] }), listed)).toBe(true);
    expect(
      meshStreamChangesRoster({ type: 'event', member_id: 'm-new', state: 'ok', since: 1 }, listed),
    ).toBe(true);
    expect(
      meshStreamChangesRoster(
        { type: 'event', member_id: 'm-studio', state: 'ok', since: 1 },
        listed,
      ),
    ).toBe(false);
  });

  it('given the pending device joins, should leave the roster and the entries alone', () => {
    const listed = new Set(['m-studio']);
    expect(meshStreamChangesRoster({ type: 'pending', pending: [] }, listed)).toBe(false);
    const before = new Map([['m-studio', { member_id: 'm-studio', state: 'ok', since: 1 }]]);
    expect(applyMeshStream(before, { type: 'pending', pending: [] })).toBe(before);
  });
});

describe('refusals (C43)', () => {
  it('given an offline verdict, should report its title as the label and its message', () => {
    expect(
      meshOfflineState(
        {
          verdict: 'offline',
          title: 'studio answered with the wrong identity',
          message: 'The computer that answered is not studio.',
          retry: 'policy_apply',
        },
        { kind: 'refused', code: 'PEER_IDENTITY' },
      ),
    ).toEqual({
      kind: 'offline',
      reason: 'The computer that answered is not studio.',
      meshCode: 'PEER_IDENTITY',
      label: 'studio answered with the wrong identity',
      summary: 'The computer that answered is not studio.',
    });
  });

  it('given a strike verdict with no title, should go offline without a label or code', () => {
    expect(
      meshOfflineState(
        {
          verdict: 'offline',
          title: null,
          message: 'studio did not answer through the mesh.',
          retry: 'reconnect',
        },
        { kind: 'no_answer' },
      ),
    ).toEqual({
      kind: 'offline',
      reason: 'studio did not answer through the mesh.',
      summary: 'studio did not answer through the mesh.',
    });
  });

  it('given a Devices-only refusal, should leave the daemon message to the caller', () => {
    expect(refusalMessage({ code: 'NOT_THE_HUB', message: 'stale hub' }, 'attic')).toBe(
      'stale hub',
    );
    expect(meshRefusalMessage({ code: 'NOT_THE_HUB', message: 'stale hub' }, 'attic')).toBeNull();
  });

  it('given not_granted that no grant can allow, should say so with no hint and no admin', () => {
    expect(
      refusalMessage(
        {
          code: 'not_granted',
          message: 'denied',
          detail: {
            op: 'input',
            member_id: 'm-studio',
            grant_hint: 'pu mesh grant',
            grantable: false,
          },
        },
        'studio',
      ),
    ).toBe('Not allowed on studio. No grant allows input on studio.');
  });

  it('given a refusal naming a listed member, should use its roster name over the machine asked', () => {
    const roster = meshRosterFrom(meshResult());
    expect(
      refusalMessage(
        { code: 'PEER_UNREACHABLE', message: 'x', detail: { member_id: 'm-studio' } },
        'laptop-ssh',
        roster,
      ),
    ).toBe("Can't reach studio. No route to studio answered. Retry.");
    // An unlisted member falls back to the machine's name.
    expect(
      refusalMessage(
        { code: 'PEER_UNREACHABLE', message: 'x', detail: { member_id: 'm-nobody' } },
        'attic',
        roster,
      ),
    ).toBe("Can't reach attic. No route to attic answered. Retry.");
    expect(rosterName(roster, 'M-STUDIO')).toBe('studio');
  });

  it('given not_granted with a grant hint, should name the op and offer the hint', () => {
    const message = actionErrorMessage(
      {
        code: 'not_granted',
        message: 'denied',
        detail: {
          op: 'projects',
          member_id: 'm-studio',
          grant_hint: 'pu mesh grant --from m-this --to m-studio --ops projects',
        },
      },
      'studio',
      'Could not list projects on studio',
    );
    expect(message).toBe(
      'Not allowed on studio. projects needs a grant from an admin. An admin can run: pu mesh grant --from m-this --to m-studio --ops projects',
    );
  });

  it('given not_granted without a hint, should ask for an admin', () => {
    expect(refusalMessage({ code: 'not_granted', message: 'denied' }, 'studio')).toBe(
      'Not allowed on studio. This action needs a grant from an admin. Ask an admin.',
    );
  });

  it('given any other error, should keep the daemon message', () => {
    expect(actionErrorMessage({ code: 'IO', message: 'disk' }, 'studio', 'Could not list')).toBe(
      'Could not list: disk',
    );
    expect(refusalMessage({ code: 'IO', message: 'disk' }, 'studio')).toBe('disk');
  });
});
