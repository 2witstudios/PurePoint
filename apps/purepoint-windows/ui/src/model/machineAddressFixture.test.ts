// The shared machine-address table (docs/reference/fixtures/machine-address, C28, MESH-ISSUE.31),
// which pu-core's machine_address tests and the macOS/iPad/iPhone Swift tests (MeshModelsTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/machine-address/addresses.json?raw';
import {
  type MachinePlaces,
  type MeshRosterMember,
  type SshMachinePlace,
  machineFlagConflict,
  machineTargetNote,
  meshMemberNameProblem,
  parseMachineAddress,
  resolveMachine,
} from './machineAddress.ts';

interface FixturePlace {
  me: string | null;
  roster: MeshRosterMember[] | null;
  ssh: SshMachinePlace[];
}

const fixture = JSON.parse(fixtureText) as {
  parse: {
    accept: { arg: string; machine: string; id: string; kind: string }[];
    reject: { arg: string; why: string }[];
  };
  resolve: {
    places: Record<string, FixturePlace>;
    cases: {
      name: string;
      places: string;
      machine: string;
      expect: Record<string, unknown> & { contains?: string[]; excludes?: string[] };
    }[];
  };
  flag: { flag: string; address: string; ok: boolean }[];
};

const places = (place: FixturePlace): MachinePlaces => ({
  mesh: place.me === null ? null : { me: place.me, roster: place.roster ?? [] },
  ssh: place.ssh,
});

describe('machine addresses (docs/reference/fixtures/machine-address)', () => {
  it('has cases', () => {
    expect(fixture.parse.accept.length).toBeGreaterThan(0);
    expect(fixture.parse.reject.length).toBeGreaterThan(0);
    expect(fixture.resolve.cases.length).toBeGreaterThan(0);
    expect(fixture.flag.length).toBeGreaterThan(0);
  });

  for (const row of fixture.parse.accept) {
    it(`given ${row.arg}, should be an address`, () => {
      expect(parseMachineAddress(row.arg)).toEqual({
        machine: row.machine,
        id: row.id,
        kind: row.kind,
      });
    });
  }

  for (const row of fixture.parse.reject) {
    it(`given ${row.arg} (${row.why}), should not be an address`, () => {
      expect(parseMachineAddress(row.arg)).toBeNull();
    });
  }

  for (const row of fixture.resolve.cases) {
    it(row.name, () => {
      const place = fixture.resolve.places[row.places];
      if (place === undefined) throw new Error(`no place ${row.places}`);
      const result = resolveMachine(row.machine, places(place));
      const { contains = [], excludes = [], error, ...target } = row.expect;
      if (error !== undefined) {
        expect('error' in result && result.error).toBe(error);
        const message = 'message' in result ? result.message : '';
        for (const part of contains) expect(message).toContain(part);
        for (const part of excludes) expect(message).not.toContain(part);
      } else {
        expect(result).toEqual(target);
      }
    });
  }

  for (const row of fixture.flag) {
    it(`given --machine ${row.flag} beside ${row.address}, should be ${row.ok ? 'allowed' : 'refused'}`, () => {
      const address = parseMachineAddress(row.address);
      if (address === null) throw new Error(`${row.address} is not an address`);
      expect(machineFlagConflict(row.flag, address) === null).toBe(row.ok);
    });
  }
});

describe('what the table leaves to each client', () => {
  const mesh: MachinePlaces = {
    mesh: {
      me: 'm-me',
      roster: [
        { id: 'm-me', kind: 'computer', name: 'laptop' },
        { id: 'm-studio', kind: 'computer', name: 'studio' },
      ],
    },
    ssh: [{ name: 'studio' }],
  };

  it('given a mesh computer that shadows an SSH machine, should say so once', () => {
    const target = resolveMachine('studio', mesh);
    expect('target' in target && machineTargetNote(target)).toBe(
      'note: studio is both a mesh computer (m-studio) and an SSH machine that is another computer; using the mesh computer',
    );
  });

  it('given an unknown name, should name every place it looked, as the CLI does', () => {
    expect(resolveMachine('nowhere', mesh)).toEqual({
      error: 'UNKNOWN_MACHINE',
      message:
        'no computer is called "nowhere": looked in the mesh roster (laptop, studio) and the SSH machines (studio); `local` means this computer',
    });
  });

  it('given non-ASCII ID characters or a control in the machine, should not be an address', () => {
    expect(parseMachineAddress('mini:ag-é')).toBeNull();
    expect(parseMachineAddress('mini\u0007:ag-x')).toBeNull();
  });

  it('given roster names, should apply the CLI rule', () => {
    const cases: [string, string | null][] = [
      ['iphone', null],
      ['Jono-iPhone', null],
      ['', 'empty'],
      ['  ', 'empty'],
      ['ph\u0007one', 'empty'],
      ['local', 'reserved'],
      ['LOCAL', 'reserved'],
      [' Local ', 'reserved'],
      ['my:phone', 'colon'],
      ['my phone', 'whitespace'],
      ['my phone', 'whitespace'],
    ];
    for (const [name, problem] of cases)
      expect(meshMemberNameProblem(name), JSON.stringify(name)).toBe(problem);
  });
});
