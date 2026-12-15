// The shared mesh-errors table (docs/reference/fixtures/mesh-errors, C43), which the macOS/iPad
// Swift tests (MeshErrorsFixtureTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/mesh-errors/errors.json?raw';
import {
  MESH_ERRORS,
  type MeshErrorDetail,
  meshErrorLine,
  presentMeshError,
} from './meshErrors.ts';

const fixture = JSON.parse(fixtureText) as {
  codes: unknown[];
  cases: {
    name: string;
    code: string;
    computerName: string | null;
    detail: MeshErrorDetail | null;
    expect: ({ line: string | null } & Record<string, unknown>) | null;
  }[];
};

describe('mesh errors (docs/reference/fixtures/mesh-errors)', () => {
  it('given the shared table, should hold exactly its rows', () => {
    expect(MESH_ERRORS).toEqual(fixture.codes);
  });

  it('has cases', () => {
    expect(fixture.cases.length).toBeGreaterThan(0);
  });

  for (const fixtureCase of fixture.cases) {
    it(fixtureCase.name, () => {
      const { code, computerName, detail } = fixtureCase;
      const { line = null, ...shown } = fixtureCase.expect ?? {};
      expect(presentMeshError(code, computerName, detail)).toEqual(
        fixtureCase.expect === null ? null : shown,
      );
      expect(meshErrorLine(code, computerName, detail)).toBe(line);
    });
  }
});
