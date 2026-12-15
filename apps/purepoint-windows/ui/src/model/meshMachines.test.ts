import { describe, expect, it } from 'vitest';
import type { Response } from '../protocol';
import type { Machine } from './machine.ts';
import {
  actionErrorMessage,
  isMemberId,
  isOnlineRefusal,
  meshMachinesFrom,
  meshOfflineState,
  meshRosterFrom,
  meshStreamChangesRoster,
  mergeMachineLists,
  refusalMessage,
  sshMachinesMergedIntoMesh,
} from './meshMachines.ts';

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
  it('given an SSH machine whose daemon is a listed mesh computer, should merge it into that one', () => {
    const merged = sshMachinesMergedIntoMesh([
      { id: 'ssh-1', daemonMachineId: 'M-STUDIO' },
      { id: 'ssh-2', daemonMachineId: 'm-elsewhere' },
      { id: 'ssh-3', daemonMachineId: null },
      { id: 'm-studio', kind: 'mesh', daemonMachineId: null },
    ]);
    expect([...merged]).toEqual(['ssh-1']);
  });

  it('given no listed mesh computer, should merge nothing', () => {
    expect(sshMachinesMergedIntoMesh([{ id: 'ssh-1', daemonMachineId: 'm-studio' }]).size).toBe(0);
  });
});

describe('the mesh stream and the roster', () => {
  it('given a snapshot or an event for an unlisted member, should read the roster again', () => {
    const listed = new Set(['m-studio']);
    expect(meshStreamChangesRoster({ type: 'snapshot', members: [] }, listed)).toBe(true);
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
});

describe('refusals (C43)', () => {
  it('given a mesh code, should go offline with the table title and message', () => {
    expect(meshOfflineState('PEER_IDENTITY', 'x', 'studio')).toEqual({
      kind: 'offline',
      reason: 'x',
      meshCode: 'PEER_IDENTITY',
      label: 'studio answered with the wrong identity',
      summary: expect.any(String) as string,
    });
  });

  it('given no code (nothing serves the socket), should go offline without a label', () => {
    expect(meshOfflineState(undefined, 'gone', 'studio')).toEqual({
      kind: 'offline',
      reason: 'gone',
      summary: "This computer's daemon has no route to studio now.",
    });
  });

  it('given codes the table keeps online, should say so', () => {
    expect(isOnlineRefusal('HUB_UNREACHABLE')).toBe(true);
    expect(isOnlineRefusal('NOT_THE_HUB')).toBe(true);
    expect(isOnlineRefusal('REVOKED')).toBe(false);
    expect(isOnlineRefusal('INTERNAL')).toBe(false);
    expect(isOnlineRefusal(undefined)).toBe(false);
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
