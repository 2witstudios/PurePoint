// A machine's name and Rename…'s check (MESH-NAME), against the shared fixture's `nameCases`,
// which the macOS Swift tests (MeshGrantsFixtureTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/mesh-grants/grants.json?raw';
import { MESH_ADMIN_TEXTS, meshAdminText } from './meshGrants.ts';
import type { MeshRoster } from './meshMachines.ts';
import { THIS_PC, localMachineName, meshNameProblem } from './meshName.ts';

const fixture = JSON.parse(fixtureText) as {
  nameCases: {
    member: string;
    roster: { id: string; name: string }[];
    cases: { name: string; expect: keyof typeof MESH_ADMIN_TEXTS | null; holder?: string }[];
  };
};

function roster(thisMember: string, names: Record<string, string>): MeshRoster {
  return {
    thisMember,
    members: Object.entries(names).map(([id, name]) => ({
      id,
      kind: 'computer',
      name,
      admin: false,
    })),
    revoked: new Set(),
    policyVersion: 2,
    unboundSockets: [],
    grants: [],
    devices: null,
    meshName: 'Home',
    listening: [],
    hub: null,
    conflict: null,
    rivalAdmins: [],
    addedAdmins: false,
    admins: [],
    letIn: [],
    known: null,
    tried: new Set(),
    askWhose: false,
    founding: false,
    rootKey: false,
  };
}

describe('meshNameProblem (docs/reference/fixtures/mesh-grants nameCases)', () => {
  const { member, roster: members, cases } = fixture.nameCases;
  for (const testCase of cases) {
    it(`given ${JSON.stringify(testCase.name)}, should answer ${testCase.expect ?? 'null'}`, () => {
      const text = testCase.expect === null ? null : (MESH_ADMIN_TEXTS[testCase.expect] as string);
      const expected =
        text === null || testCase.holder === undefined
          ? text
          : meshAdminText(text, testCase.holder);
      expect(meshNameProblem(testCase.name, member, members)).toBe(expected);
    });
  }
});

describe('localMachineName', () => {
  it('given a mesh, should be this PC’s roster name, whatever the host name', () => {
    const inMesh = roster('m-pc', { 'm-mac': 'studio', 'm-pc': 'desk' });
    expect(localMachineName(inMesh, 'DESKTOP-OPRO3MQ')).toBe('desk');
  });

  it('given no mesh, should be the host name, else This PC', () => {
    expect(localMachineName(null, 'DESKTOP-OPRO3MQ')).toBe('DESKTOP-OPRO3MQ');
    expect(localMachineName(null, null)).toBe(THIS_PC);
    expect(localMachineName(null, '  ')).toBe(THIS_PC);
  });
});
