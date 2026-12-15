// The shared probe table (docs/reference/fixtures/mesh-errors, its `probe` block), which the macOS
// Swift tests and the src-tauri tests (the outcome of each case) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/mesh-errors/errors.json?raw';
import type { MeshErrorDetail } from './meshErrors.ts';
import {
  MESH_PROBE_TEXTS,
  MESH_STRIKES_BEFORE_OFFLINE,
  type MeshProbeOutcome,
  type MeshProbePrevious,
  meshProbeVerdict,
} from './meshProbe.ts';

interface ProbeCase {
  readonly name: string;
  readonly memberId: string;
  readonly computerName: string;
  readonly previous: MeshProbePrevious;
  readonly strikes: number;
  readonly outcome: { readonly reply?: { readonly detail?: MeshErrorDetail } };
  readonly expect: { readonly outcome: MeshProbeOutcome } & Record<string, unknown>;
}

const fixture = JSON.parse(fixtureText) as {
  probe: {
    texts: Record<string, string>;
    strikesBeforeOffline: number;
    cases: ProbeCase[];
  };
};

describe('mesh probe verdicts (docs/reference/fixtures/mesh-errors, probe)', () => {
  it('given the shared texts and strike count, should hold exactly them', () => {
    expect(MESH_PROBE_TEXTS).toEqual(fixture.probe.texts);
    expect(MESH_STRIKES_BEFORE_OFFLINE).toBe(fixture.probe.strikesBeforeOffline);
  });

  it('has cases', () => {
    expect(fixture.probe.cases.length).toBeGreaterThan(0);
  });

  for (const probeCase of fixture.probe.cases) {
    it(probeCase.name, () => {
      const { outcome: normalized, ...expected } = probeCase.expect;
      // The backend sends a refusal's detail along with its code.
      const detail = probeCase.outcome.reply?.detail;
      const outcome: MeshProbeOutcome =
        normalized.kind === 'refused' && detail !== undefined
          ? { ...normalized, detail }
          : normalized;
      expect(
        meshProbeVerdict(outcome, {
          computerName: probeCase.computerName,
          memberId: probeCase.memberId,
          previous: probeCase.previous,
          strikes: probeCase.strikes,
        }),
      ).toEqual(expected);
    });
  }
});
