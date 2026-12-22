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
import { meshRowDetails, meshRowProblem, meshRowState, meshRowTried } from './meshDeviceText.ts';

type FixtureCase = Omit<MeshDeviceInputs, 'entries'> & {
  readonly name: string;
  readonly stream: readonly MeshStreamMessage[];
  readonly expect: {
    readonly text: readonly unknown[];
    readonly computers: readonly object[];
  } & Record<string, unknown>;
};

const { cases, textNow } = JSON.parse(fixtureText) as {
  cases: FixtureCase[];
  /** Unix seconds the `text` expectations are read at ("last seen 5 min ago"). */
  textNow: number;
};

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
      const { text, ...expected } = fixtureCase.expect;
      // `sshHost` is the Apple apps' (always null); this app has no SSH machines.
      const computers = expected.computers.map((row) =>
        Object.fromEntries(Object.entries(row).filter(([key]) => key !== 'sshHost')),
      );
      const catalog = { ...expected, computers };
      const built = buildMeshDeviceCatalog({ ...fixtureCase, entries });
      expect(built).toEqual(catalog);
      // What each computer row says (Settings › Devices), from the same table.
      expect(
        built.computers.map((row) => ({
          id: row.id,
          state: meshRowState(row),
          problem: meshRowProblem(row),
          details: meshRowDetails(row, textNow),
          tried: meshRowTried(row),
        })),
      ).toEqual(text);
    });
  }

  it("given an event, should replace that member's whole entry and leave the rest", () => {
    const before = new Map([
      ['m-a', { member_id: 'm-a', state: 'ok', since: 1 }],
      ['m-b', { member_id: 'm-b', state: 'ok', route: 'direct', rtt_ms: 4, since: 1 }],
    ]);
    const after = applyMeshStream(before, {
      type: 'event',
      member_id: 'm-b',
      state: 'unreachable',
      since: 2,
    });
    expect(before.get('m-b')?.rtt_ms).toBe(4);
    expect(after.get('m-a')).toBe(before.get('m-a'));
    // No partial merge: the old route and round trip are gone.
    expect(after.get('m-b')).toEqual({ member_id: 'm-b', state: 'unreachable', since: 2 });
  });
});
