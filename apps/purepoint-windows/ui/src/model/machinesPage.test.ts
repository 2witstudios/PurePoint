import { describe, expect, it } from 'vitest';
import type { MeshComputerRow } from './meshDeviceCatalog.ts';
import { MESH_PRESETS, type MeshPolicyGrant } from './meshGrants.ts';
import {
  accessInForce,
  capabilities,
  countLine,
  customizeGroups,
  deviceAccess,
  dialledAddresses,
  isOlderVersion,
  joinCodeFrom,
  machineHelp,
  machineLine,
  machineStatus,
  policyLine,
  reachableAddresses,
  setAccessRequests,
} from './machinesPage.ts';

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
    route: 'direct',
    address: '10.0.0.5:1',
    rttMs: 10,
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

function grant(ops: readonly string[], fields: Partial<MeshPolicyGrant> = {}): MeshPolicyGrant {
  return { from: 'd-1', to: '*computers', ops, projects: null, expires_at: null, ...fields };
}

describe("a machine's words", () => {
  it('should fit its line in a few words', () => {
    expect(machineLine(row(), false, 0)).toBe('Connected · 10 ms');
    expect(machineLine(row({ route: 'hub' }), false, 0)).toBe('Connected · through the hub');
    expect(
      machineLine(row({ state: 'timeout', offline: true, lastSeen: 0 }), false, 5 * 3600),
    ).toBe("Can't reach · last seen 5 h ago");
    expect(machineLine(row({ state: null, checking: true }), false, 0)).toBe('Checking…');
    expect(machineLine(row(), true, 0)).toBe('Disconnected');
  });

  it('should help only when something is wrong', () => {
    expect(machineHelp(row())).toBeNull();
    expect(machineHelp(row({ state: null }))).toBeNull();
    expect(machineHelp(row({ state: 'timeout' }))?.steps).toHaveLength(2);
    const busy = row({ state: 'error', error: { code: 'PEER_BUSY', message: 'busy' } });
    expect(machineHelp(busy)?.title).toBe('studio is busy.');
    expect(machineStatus(busy, false).tone).toBe('error');
  });

  it('should say what to do about a machine that answered and refused', () => {
    const steps = (state: MeshComputerRow['state']) => machineHelp(row({ state }))?.steps;
    expect(steps('version')).toEqual(['Update PurePoint on that machine.']);
    expect(steps('identity')).toEqual([
      'If PurePoint was set up again on studio, remove it from the mesh and add it with a new code.',
    ]);
    expect(steps('expired')).toHaveLength(2);
    expect(steps('revoked')).toEqual([
      'Leave the mesh on the removed machine, then add it again with a new code.',
    ]);
    expect(steps('not_granted')).toEqual([]);
  });

  it('should list the address in use, then those skipped, one a row', () => {
    const tried = [
      { candidate: '192.168.1.7:1', skipped: 'unreachable', route: 'direct' as const },
    ];
    expect(dialledAddresses(row({ tried }))).toEqual([
      { address: '10.0.0.5:1', result: 'direct · 10 ms', ok: true },
      { address: '192.168.1.7:1', result: 'unreachable', ok: false },
    ]);
    expect(dialledAddresses(row({ tried, state: 'timeout' }))).toHaveLength(1);
  });

  it('should compare versions by number, and say nothing of one it cannot read', () => {
    expect(isOlderVersion('0.9.9', '0.18.0')).toBe(true);
    expect(isOlderVersion('0.18.0', '0.18.0')).toBe(false);
    expect(isOlderVersion('0.19.0', '0.18.0')).toBe(false);
    expect(isOlderVersion(null, '0.18.0')).toBe(false);
    expect(isOlderVersion('0.9.9', '—')).toBe(false);
  });

  it('should say whether its policy is current', () => {
    expect(policyLine(8, 8)).toBe('Version 8 · up to date');
    expect(policyLine(7, 8)).toContain('version 8 is on its way');
    expect(policyLine(9, 8)).toContain('newer');
  });

  it('should name the network of each address', () => {
    const networks = Object.fromEntries(
      reachableAddresses([
        '100.70.12.4:1',
        '100.200.0.1:1',
        '192.168.1.20:1',
        '172.20.0.1:1',
        '[fd7a:115c:a1e0::1]:1',
        '[fe80::1]:1',
        '0.0.0.0:1',
        '127.0.0.1:1',
      ]).map(({ network, address }) => [address, network]),
    );
    expect(networks).toEqual({
      '100.70.12.4:1': 'Tailscale',
      '100.200.0.1:1': 'Address',
      '192.168.1.20:1': 'Local network',
      '172.20.0.1:1': 'Local network',
      '[fd7a:115c:a1e0::1]:1': 'Tailscale',
      '[fe80::1]:1': 'Local network',
      '0.0.0.0:1': 'Every network',
      '127.0.0.1:1': 'This machine only',
    });
  });

  it('should count what the page lists', () => {
    expect(countLine(1, 0)).toBe('1 machine');
    expect(countLine(4, 1)).toBe('4 machines · 1 phone or tablet');
    expect(countLine(4, 2)).toBe('4 machines · 2 phones and tablets');
  });
});

describe("a device's access", () => {
  it('given a preset on every machine, should name it', () => {
    const access = deviceAccess([grant(MESH_PRESETS.control)], 'd-1', 0);
    expect(access).toMatchObject({ level: 'control', targets: ['*computers'], uniform: true });
  });

  it('given grants another covers, or that have ended, should ignore them', () => {
    const grants = [
      grant(MESH_PRESETS.view),
      grant(MESH_PRESETS.view, { to: 'm-a' }),
      grant(MESH_PRESETS.control),
      grant(MESH_PRESETS.control),
      grant(MESH_PRESETS.manage, { expires_at: 50 }),
    ];
    expect(deviceAccess(grants, 'd-1', 100).level).toBe('control');
  });

  it('given one preset on some machines, should list them', () => {
    const grants = [
      grant(MESH_PRESETS.view, { to: 'm-a' }),
      grant(MESH_PRESETS.view, { to: 'm-b' }),
    ];
    expect(deviceAccess(grants, 'd-1', 0)).toMatchObject({
      level: 'view',
      targets: ['m-a', 'm-b'],
      uniform: true,
    });
  });

  it('given different or limited access, should call it custom', () => {
    const mixed = [
      grant(MESH_PRESETS.view, { to: 'm-a' }),
      grant(MESH_PRESETS.control, { to: 'm-b' }),
    ];
    expect(deviceAccess(mixed, 'd-1', 0)).toMatchObject({ level: 'custom', uniform: false });
    const limited = [grant(MESH_PRESETS.view, { projects: ['p-1'] })];
    expect(deviceAccess(limited, 'd-1', 0)).toMatchObject({ level: 'custom', uniform: false });
    expect(deviceAccess([grant(['read'])], 'd-1', 0)).toMatchObject({
      level: 'custom',
      uniform: true,
    });
    expect(deviceAccess([grant(['read'], { from: 'd-2' })], 'd-1', 0).level).toBe('none');
  });

  it('should say what is still in force, and where', () => {
    const held = (grants: MeshPolicyGrant[], certain?: boolean) =>
      accessInForce('phone', deviceAccess(grants, 'd-1', 0), (id) => id.slice(2), certain);
    // Full access covers the new View beside it.
    expect(held([grant(MESH_PRESETS.manage), grant(MESH_PRESETS.view)])).toBe(
      'phone still has Full access on every machine.',
    );
    expect(held([grant(MESH_PRESETS.manage)], false)).toBe(
      'phone may still have Full access on every machine.',
    );
    const both = ['m-studio', 'm-attic'].map((to) => grant(MESH_PRESETS.view, { to }));
    expect(held(both)).toBe('phone still has View access on studio, attic.');
    expect(held([grant(['fs_read', 'diff'], { to: 'm-studio' })])).toBe(
      'phone still has custom access (read files and changes) on studio.',
    );
    expect(held([grant(['unknown_op'])])).toBe('phone still has custom access on every machine.');
    expect(held([])).toBe('phone has no access now.');
  });

  it('should offer a terminal anywhere only with machine_home', () => {
    const terminal = (ops: readonly string[]) =>
      capabilities(new Set(ops)).find(
        ({ text }) => text === 'Open a terminal anywhere on the machine',
      )?.allowed;
    const without = MESH_PRESETS.manage.filter((op) => op !== 'machine_home');
    expect(terminal(MESH_PRESETS.manage)).toBe(true);
    expect(terminal(without)).toBe(false);
    expect(terminal(MESH_PRESETS.control)).toBe(false);
    expect(terminal(['machine_home'])).toBe(true);
    // Full access without it is not Full access: the page says Custom.
    expect(deviceAccess([grant(without)], 'd-1', 0).level).toBe('custom');
  });

  it('should put what is allowed in plain words', () => {
    const allowed = (ops: readonly string[]) =>
      capabilities(new Set(ops))
        .filter((capability) => capability.allowed)
        .map((capability) => capability.text);
    expect(allowed(MESH_PRESETS.view)).toEqual([
      'See agents, terminals and chats',
      'Read files and changes',
    ]);
    expect(allowed(MESH_PRESETS.control)).toContain('Watch and drive browsers');
    expect(allowed(MESH_PRESETS.control)).not.toContain('Get notifications');
    expect(allowed(MESH_PRESETS.manage)).toHaveLength(capabilities(new Set()).length);
  });

  it('should list every operation once for Customize…, with any it already holds', () => {
    const groups = customizeGroups(new Set(['read', 'mesh_join']));
    const ops = groups.flatMap((group) => group.ops);
    expect(new Set(ops).size).toBe(ops.length);
    expect(groups.at(-1)).toEqual({ name: 'Other', ops: ['mesh_join'] });
    expect(ops).toEqual(expect.arrayContaining([...MESH_PRESETS.manage]));
  });
});

describe('setAccessRequests', () => {
  it('should grant first, then remove everything else it held, equal ones once', () => {
    const old = grant(MESH_PRESETS.view);
    const requests = setAccessRequests(
      [old, old, grant(['read'], { from: 'd-2' })],
      'd-1',
      ['read'],
      ['m-a', 'm-b'],
    );
    expect(requests.map((request) => request.type)).toEqual([
      'mesh_grant',
      'mesh_grant',
      'mesh_ungrant',
    ]);
  });

  it('given what it already has, should send nothing', () => {
    expect(
      setAccessRequests([grant(['read', 'status'])], 'd-1', ['status', 'read'], ['*computers']),
    ).toEqual([]);
  });

  it('given no operations, should only take away', () => {
    expect(
      setAccessRequests([grant(['read'])], 'd-1', [], ['*computers']).map(({ type }) => type),
    ).toEqual(['mesh_ungrant']);
  });
});

describe('joinCodeFrom', () => {
  it('should read the bare code or the whole command, wrapped or not', () => {
    expect(joinCodeFrom(' ABC ')).toBe('ABC');
    expect(joinCodeFrom('pu mesh join ABC\n  DEF')).toBe('ABCDEF');
    expect(joinCodeFrom('')).toBe('');
  });
});
