// What Settings › Machines & devices says, against the table the Apple apps read too
// (docs/reference/fixtures/machines-page).

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/machines-page/page.json?raw';
import type { MeshAdmin, Request } from '../protocol';
import { rosterReply } from '../test/meshDaemon.ts';
import { adminChoices, adminsForKey, choiceText, droppedUnasked } from './meshAdmins.ts';
import type { MeshComputerRow } from './meshDeviceCatalog.ts';
import { meshRosterFrom } from './meshMachines.ts';
import { MESH_PRESETS, type MeshPolicyGrant, type MeshPreset } from './meshGrants.ts';
import {
  PAGE_WORDS,
  capabilities,
  type Capability,
  deviceAccess,
  deviceLine,
  isOlderVersion,
  updateNotAllowed,
  joinCodeFrom,
  machineLine,
  machineStatus,
  reachableAddresses,
  pageWords,
  setAccessRequests,
} from './machinesPage.ts';

interface FixtureGrant {
  readonly from: string;
  readonly to: string;
  readonly preset?: MeshPreset;
  readonly ops?: readonly string[];
  readonly projects: string[] | null;
  readonly expires_at: number | null;
}

const fixture = JSON.parse(fixtureText) as {
  now: number;
  machines: {
    name: string;
    row: Pick<MeshComputerRow, 'state' | 'route' | 'rttMs' | 'lastSeen'>;
    /** With `needsUpdate`: the daemon's `added_admins`. */
    addedAdmins?: boolean;
    disconnected: boolean;
    expect: { line: string; tone: string };
  }[];
  devices: {
    name: string;
    member?: string;
    grants: FixtureGrant[];
    active: boolean;
    expect: { level: string; targets: string[]; line: string; keeps?: string[] };
  }[];
  capabilities: Record<MeshPreset, Capability[]>;
  changes: {
    name: string;
    grants: FixtureGrant[];
    preset: MeshPreset | null;
    targets: string[];
    expect: { add: string[]; remove: number[] };
  }[];
  versions: { version: string | null; mine: string; older: boolean }[];
  updateNotAllowed: {
    version: string | null;
    mine: string;
    allowed: boolean | null;
    shown: boolean;
  }[];
  networks: { address: string; network: string }[];
  joinCodes: { pasted: string; code: string }[];
  stays: {
    name: string;
    here: string;
    members: Record<string, string>;
    admins: MeshAdmin[];
    rivals: MeshAdmin[];
    expect: { id: string; name: string; ticked: boolean; note: string; warning: string | null }[];
  }[];
  words: Record<string, string>;
};

const policyGrant = ({ preset, ops = [], ...grant }: FixtureGrant): MeshPolicyGrant => ({
  ...grant,
  ops: [...(preset === undefined ? ops : MESH_PRESETS[preset])],
});

describe('Machines & devices (docs/reference/fixtures/machines-page)', () => {
  it.each(fixture.machines)(
    'a machine: $name',
    ({ row: fields, addedAdmins, disconnected, expect: want }) => {
      const row: MeshComputerRow = {
        id: 'm-b',
        memberId: 'm-b',
        name: 'studio',
        source: 'mesh',
        admin: false,
        certNotAfter: null,
        checking: fields.state === null,
        address: null,
        since: null,
        daemonVersion: null,
        policyVersion: null,
        tried: [],
        error: null,
        offline: !['ok', 'self', 'not_listed', 'not_granted', 'error', null].includes(fields.state),
        ...fields,
        ...(addedAdmins === true ? { missesChanges: true as const } : {}),
      };
      expect(machineLine(row, disconnected, fixture.now)).toBe(
        want.line.replace('<this>', 'This PC'),
      );
      expect(machineStatus(row, disconnected).tone).toBe(want.tone);
    },
  );

  it.each(fixture.devices)(
    'a phone: $name',
    ({ member = 'd-phone', grants, active, expect: { keeps = [], ...want } }) => {
      const access = deviceAccess(grants.map(policyGrant), member, fixture.now);
      expect({
        level: access.level,
        targets: access.targets,
        line: deviceLine(access, active),
      }).toEqual(want);
      expect([...access.ops]).toEqual(expect.arrayContaining(keeps));
    },
  );

  it('what each preset allows', () => {
    for (const preset of Object.keys(MESH_PRESETS) as MeshPreset[]) {
      expect(capabilities(new Set(MESH_PRESETS[preset]))).toEqual(fixture.capabilities[preset]);
    }
  });

  it.each(fixture.changes)('a change: $name', ({ grants, preset, targets, expect: want }) => {
    const held = grants.map(policyGrant);
    const ops = preset === null ? [] : [...MESH_PRESETS[preset]];
    const expected: Request[] = [
      ...want.add.map((to): Request => ({
        type: 'mesh_grant',
        grant: { from: 'd-phone', to, ops, projects: null, expires_at: null },
      })),
      ...want.remove.map((index): Request => {
        const exact = held[index] as Extract<Request, { type: 'mesh_grant' }>['grant'];
        return { type: 'mesh_ungrant', from: 'd-phone', to: exact.to, exact };
      }),
    ];
    expect(setAccessRequests(held, 'd-phone', ops, targets)).toEqual(expected);
  });

  it.each(fixture.stays)(
    'who stays an admin: $name',
    ({ here, members, admins, rivals, expect: want }) => {
      const roster = meshRosterFrom(
        rosterReply({
          admins,
          members: Object.entries(members).map(([id, name]) => ({ id, name, kind: 'computer' })),
          status: {
            policy_conflict: {
              signer: 'm-x',
              version: 5,
              recovery: true,
              message: '',
              admins: rivals,
            },
          },
        }),
      );
      expect(roster?.thisMember).toBe(here);
      const choices = adminChoices(adminsForKey(roster), roster, null);
      const dropped = droppedUnasked(choices);
      expect(
        choices.map((choice) => ({
          id: choice.id,
          name: choice.name,
          ticked: !dropped.includes(choice.id),
          ...choiceText(choice, false),
        })),
      ).toEqual(
        want.map((row) => ({ ...row, name: pageWords(row.name), note: pageWords(row.note) })),
      );
    },
  );

  it("the page's words", () => {
    expect(PAGE_WORDS).toEqual(fixture.words);
  });

  it('versions, networks and pasted codes', () => {
    for (const { version, mine, older } of fixture.versions) {
      expect(isOlderVersion(version, mine), `${String(version)} < ${mine}`).toBe(older);
    }
    for (const { version, mine, allowed, shown } of fixture.updateNotAllowed) {
      expect(updateNotAllowed('studio', version, mine, allowed)).toBe(
        shown ? "This PC isn't allowed to update studio." : null,
      );
    }
    expect(reachableAddresses(fixture.networks.map(({ address }) => address))).toEqual(
      fixture.networks,
    );
    for (const { pasted, code } of fixture.joinCodes) expect(joinCodeFrom(pasted)).toBe(code);
  });
});
