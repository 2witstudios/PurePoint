// The shared mesh-devices table (docs/reference/fixtures/mesh-devices, C44), which the
// macOS/iPad Swift tests (MeshDeviceCatalogFixtureTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/mesh-devices/devices.json?raw';
import {
  applyMeshStream,
  buildMeshDeviceCatalog,
  type MeshDeviceInputs,
  type MeshMemberEntry,
  type MeshStreamMessage,
} from './meshDeviceCatalog.ts';

type FixtureCase = Omit<MeshDeviceInputs, 'entries'> & {
  readonly name: string;
  readonly stream: readonly MeshStreamMessage[];
  readonly expect: unknown;
};

const { cases } = JSON.parse(fixtureText) as { cases: FixtureCase[] };

describe('mesh devices (docs/reference/fixtures/mesh-devices)', () => {
  it('has cases', () => {
    expect(cases.length).toBeGreaterThan(0);
  });

  for (const fixtureCase of cases) {
    it(fixtureCase.name, () => {
      const entries = fixtureCase.stream.reduce<ReadonlyMap<string, MeshMemberEntry>>(
        applyMeshStream,
        new Map(),
      );
      expect(buildMeshDeviceCatalog({ ...fixtureCase, entries })).toEqual(fixtureCase.expect);
    });
  }

  it('given an event, should leave the earlier entries untouched', () => {
    const before = new Map([['m-a', { member_id: 'm-a', state: 'ok', since: 1 }]]);
    const after = applyMeshStream(before, {
      type: 'event',
      member_id: 'm-b',
      state: 'linking',
      since: 2,
    });
    expect(before.size).toBe(1);
    expect([...after.keys()]).toEqual(['m-a', 'm-b']);
    expect(after.get('m-b')).toEqual({ member_id: 'm-b', state: 'linking', since: 2 });
  });
});
