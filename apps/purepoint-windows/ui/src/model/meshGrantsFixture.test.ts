// The shared mesh-grants table (docs/reference/fixtures/mesh-grants, C42–C44), which the macOS
// Swift tests (MeshGrantsFixtureTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/mesh-grants/grants.json?raw';
import {
  MESH_ACTIONS,
  MESH_ADMIN_TEXTS,
  MESH_GROUP_OPS,
  MESH_IMPLIED,
  MESH_OPERATIONS,
  MESH_PRESETS,
  type MeshEffectiveGrants,
  type MeshPolicyGrant,
  type MeshPreset,
  meshActionGate,
  meshEffectiveGrantsFrom,
  meshGrantDraft,
  meshMemberGrants,
} from './meshGrants.ts';
import { setAccessRequests } from './machinesPage.ts';

const fixture = JSON.parse(fixtureText) as {
  presets: Record<string, string[]>;
  groupOps: string[];
  implied: Record<string, string[]>;
  operations: string[];
  actions: unknown[];
  cases: {
    name: string;
    computerName: string | null;
    project: string | null;
    grants: MeshEffectiveGrants | null;
    expect: Record<string, { title: string; message: string } | null>;
  }[];
  grantCases: {
    name: string;
    preset: MeshPreset;
    from: string;
    to: string;
    projects: string[] | null;
    expect: unknown[];
  }[];
  policy: { grants: MeshPolicyGrant[] };
  names: Record<string, string>;
  memberGrantCases: { name: string; member: string; expect: unknown[] }[];
  grantDraftCases: {
    name: string;
    code: string;
    detail: unknown;
    thisMember: string | null;
    expect: unknown;
  }[];
  texts: unknown;
};

describe('mesh grants (docs/reference/fixtures/mesh-grants)', () => {
  it("given the shared presets, should be pu_core's", () => {
    expect(MESH_PRESETS).toEqual(fixture.presets);
    expect(MESH_GROUP_OPS).toEqual(fixture.groupOps);
    expect(MESH_IMPLIED).toEqual(fixture.implied);
    expect([...MESH_OPERATIONS].sort()).toEqual(fixture.operations);
  });

  it('given the shared action table, should hold exactly its rows', () => {
    expect(MESH_ACTIONS).toEqual(fixture.actions);
  });

  it('given the shared texts, should use the same words', () => {
    expect(fixture.texts).toMatchObject(MESH_ADMIN_TEXTS);
  });

  describe('greying', () => {
    for (const greyCase of fixture.cases) {
      it(greyCase.name, () => {
        const actual = Object.fromEntries(
          MESH_ACTIONS.map((action) => [
            action.id,
            meshActionGate(greyCase.grants, action.id, greyCase.computerName, greyCase.project),
          ]),
        );
        expect(actual).toEqual(greyCase.expect);
      });
    }
  });

  describe('grant requests', () => {
    // This app grants on whole machines only; the cases limited to projects are the CLI's.
    for (const grantCase of fixture.grantCases.filter(({ projects }) => projects === null)) {
      it(grantCase.name, () => {
        expect(
          setAccessRequests([], grantCase.from, MESH_PRESETS[grantCase.preset], [grantCase.to]),
        ).toEqual(grantCase.expect);
      });
    }
  });

  describe("a member's grants", () => {
    for (const memberCase of fixture.memberGrantCases) {
      it(memberCase.name, () => {
        expect(meshMemberGrants(fixture.policy.grants, memberCase.member, fixture.names)).toEqual(
          memberCase.expect,
        );
      });
    }
  });

  describe('Grant… on a refusal (ruling 17)', () => {
    for (const draftCase of fixture.grantDraftCases) {
      it(draftCase.name, () => {
        expect(meshGrantDraft(draftCase.code, draftCase.detail, draftCase.thisMember)).toEqual(
          draftCase.expect,
        );
      });
    }
  });

  it('given an effective-grants reply, should read it; any other reply is unknown (nothing greyed)', () => {
    expect(
      meshEffectiveGrantsFrom({
        type: 'mesh_effective_grants_result',
        member_id: 'm-studio',
        ops: [{ op: 'spawn', projects: ['p-aaaaaaaaaaaaaaaa'] }, { op: 'kill' }],
      }),
    ).toEqual({
      all: false,
      ops: [{ op: 'spawn', projects: ['p-aaaaaaaaaaaaaaaa'] }, { op: 'kill' }],
    });
    expect(
      meshEffectiveGrantsFrom({
        type: 'mesh_effective_grants_result',
        member_id: 'm-studio',
        all: true,
        ops: [],
      }),
    ).toEqual({ all: true, ops: [] });
    expect(
      meshEffectiveGrantsFrom({ type: 'error', code: 'PARSE_ERROR', message: 'unknown variant' }),
    ).toBeNull();
  });
});
