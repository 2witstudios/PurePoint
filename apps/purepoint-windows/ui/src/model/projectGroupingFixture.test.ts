// The shared project grouping table (MESH-ISSUE.17): the same cases the macOS, iPhone and bridge
// tests load, so the three groupings cannot drift apart again.
import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/project-grouping/grouping.json?raw';
import type { ProjectGitIdentity } from '../protocol';
import { makeProject } from './sidebarFixtures.ts';
import { fetchFirstFlags } from './locationPicker.ts';
import { upstreamFromWire } from './upstreamStatus.ts';
import { speaksProjectPlacement } from './openAtComputer.ts';
import {
  ONLINE,
  branchTitle,
  groupIsLocalOnly,
  groupProjects,
  identityFromWire,
  mergedIdentity,
  type ProjectCheckout,
  type ProjectIdentity,
} from './projectGroup.ts';

interface FixtureCase {
  readonly name: string;
  readonly computers: readonly { id: string; name: string; protocol: number | null }[];
  readonly checkouts: readonly {
    computer: string;
    root: string;
    reports: readonly (ProjectGitIdentity | null)[];
  }[];
  readonly expect: readonly {
    key: string | null;
    title: string;
    remoteKey: string | null;
    noRemote: boolean;
    checkouts: readonly {
      computer: string;
      root: string;
      branchTitle: string | null;
      gitIdentityError: string | null;
      fetchesBase: boolean;
      upstreamRef: string | null;
    }[];
  }[];
}

interface UpstreamCase {
  readonly name: string;
  readonly wire: unknown;
  readonly decoded: unknown;
}

const { cases, upstream: upstreamCases } = JSON.parse(fixtureText) as {
  cases: FixtureCase[];
  upstream: UpstreamCase[];
};

function required<T>(value: T | undefined | null, what: string): T {
  if (value === undefined || value === null) throw new Error(`fixture: no ${what}`);
  return value;
}

/** Each report in turn, as a checkout's `applyIdentity` takes them. */
function heldIdentity(reports: readonly (ProjectGitIdentity | null)[]): ProjectIdentity | null {
  return reports.reduce<ProjectIdentity | null>(
    (held, report) => mergedIdentity(held, identityFromWire(report ?? {})),
    null,
  );
}

describe('project grouping fixture (docs/reference/fixtures/project-grouping)', () => {
  it('has cases', () => {
    expect(cases.length).toBeGreaterThan(0);
  });

  for (const fixture of cases) {
    it(fixture.name, () => {
      const computers = new Map(fixture.computers.map((computer) => [computer.id, computer]));
      const checkouts: ProjectCheckout[] = fixture.checkouts.map((checkout) => {
        const computer = required(computers.get(checkout.computer), checkout.computer);
        return {
          project: {
            ...makeProject(checkout.root, { machineId: computer.id }),
            identity: heldIdentity(checkout.reports),
          },
          location: { machineId: computer.id, name: computer.name, health: ONLINE },
        };
      });
      const actual = groupProjects(checkouts).map((group) => ({
        key:
          group.checkouts.length === 1 && group.id === group.checkouts[0]?.project.projectId
            ? null
            : group.id,
        title: group.name,
        remoteKey: group.remoteKey,
        noRemote: groupIsLocalOnly(group),
        checkouts: group.checkouts.map(({ project, location }) => ({
          computer: location.machineId,
          root: project.projectRoot,
          branchTitle: branchTitle(project.identity),
          gitIdentityError: project.identity?.gitIdentityError ?? null,
          fetchesBase:
            fetchFirstFlags(
              project.identity?.remoteKey ?? null,
              speaksProjectPlacement(computers.get(location.machineId ?? '')?.protocol),
              false,
            ).fetch_base === true,
          upstreamRef: project.identity?.upstream?.upstreamRef ?? null,
        })),
      }));
      expect(actual).toEqual(fixture.expect);
    });
  }
});

describe('upstream fixture (C16, docs/reference/fixtures/project-grouping)', () => {
  it('has cases', () => {
    expect(upstreamCases.length).toBeGreaterThan(0);
  });

  for (const fixture of upstreamCases) {
    it(fixture.name, () => {
      expect(upstreamFromWire(fixture.wire)).toEqual(fixture.decoded);
    });
  }
});
