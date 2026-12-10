// Upstream divergence per checkout (MESH-DIVERGE, contract C16): the shared wire fixtures, the
// row's note, tooltip and accessibility label, and when "Up to date" shows. Port of
// apps/purepoint-macos/purepoint-macosTests/CheckoutDivergenceTests.swift.
import { describe, expect, it } from 'vitest';
import {
  divergenceNote,
  divergenceSummary,
  formatFetchedAt,
  sharedBranches,
  type UpstreamStatus,
} from './checkoutDivergence.ts';
import { identitiesByRoot, type ProjectIdentity } from './projectGroup.ts';
import { makeMachine, makeProject } from './sidebarFixtures.ts';
import type { MachineSnapshot, ProjectSnapshot } from './sidebarItem.ts';
import { buildSidebarTree, sidebarRowPresentation } from './sidebarOutline.ts';

/** C16 fixture: two roots, one ahead 2 and behind 3 of `origin/main`, one with no upstream. */
const PUSH_FIXTURE = `{"type":"projects_changed","projects":["/a","/b"],"identities":[
  {"project_root":"/a","project_id":"p-abcdefghijklmnop","remote_key":"github.com/o/r","current_branch":"main",
   "head":"0123","upstream":{"upstream_ref":"origin/main","ahead":2,"behind":3,"fetched_at_ms":1765238400000}},
  {"project_root":"/b","project_id":"p-abcdefghijklmnop","remote_key":"github.com/o/r","current_branch":"main",
   "head":"0123"}]}`;

/** C16 fixture: an upstream with a negative count reads as no upstream, and the identity stays. */
const MALFORMED_FIXTURE = `{"type":"projects_changed","projects":["/a"],"identities":[
  {"project_root":"/a","project_id":"p-abcdefghijklmnop","current_branch":"main",
   "upstream":{"upstream_ref":"origin/main","ahead":-1,"behind":0}}]}`;

const FETCHED_AT = 1_765_238_400_000;

interface PushFixture {
  readonly identities: readonly ({ readonly project_root: string } & Record<string, unknown>)[];
}

function pushed(json: string): Map<string, ProjectIdentity | null> {
  return identitiesByRoot((JSON.parse(json) as PushFixture).identities);
}

function identity(
  upstream: UpstreamStatus | undefined,
  branch: string | null = 'main',
): ProjectIdentity {
  return {
    projectId: 'p-abcdefghijklmnop',
    remoteKey: 'github.com/o/r',
    remoteUrl: null,
    defaultBranch: null,
    currentBranch: branch,
    head: '0123',
    gitIdentityError: null,
    ...(upstream === undefined ? {} : { upstream }),
  };
}

function upstream(
  ahead: number,
  behind: number,
  fetchedAtMs: number | null = FETCHED_AT,
  gone = false,
): UpstreamStatus {
  return { upstreamRef: 'origin/main', ahead, behind, fetchedAtMs, gone };
}

function local(root: string, id: ProjectIdentity): ProjectSnapshot {
  return { ...makeProject(root, { machineId: null }), identity: id };
}

function studio(root: string, id: ProjectIdentity): MachineSnapshot {
  const machine = makeMachine('studio', {
    state: { kind: 'connected', daemon: { kind: 'running' } },
    statusText: 'Connected',
  });
  const project = { ...makeProject(root, { machineId: machine.id }), identity: id };
  return { ...machine, projects: [project] };
}

/** The main checkout rows of the one project, Local first. */
function checkoutRows(project: ProjectSnapshot, machine?: MachineSnapshot) {
  const [group] = buildSidebarTree([project], machine === undefined ? [] : [machine], {});
  if (group === undefined) throw new Error('missing project');
  return group.children
    .filter((node) => node.kind === 'project')
    .map((node) => sidebarRowPresentation(node, true));
}

describe('C16 wire', () => {
  it('given an identity push with upstream, should decode it', () => {
    const identities = pushed(PUSH_FIXTURE);
    expect(identities.get('/a')?.upstream).toEqual(upstream(2, 3));
    // An older daemon, or a checkout with no upstream, omits the field.
    expect(identities.get('/b')?.upstream).toBeUndefined();
    expect(identities.get('/b')?.currentBranch).toBe('main');
  });

  it('given a malformed upstream, should read it as absent and keep the identity', () => {
    const decoded = pushed(MALFORMED_FIXTURE).get('/a');
    expect(decoded?.upstream).toBeUndefined();
    expect(decoded?.projectId).toBe('p-abcdefghijklmnop');
  });
});

describe('C16 checkout row', () => {
  it('given a checkout ahead or behind, should show arrows with the ref and as of', () => {
    const [row] = checkoutRows(local('/a', identity(upstream(2, 3))));
    const asOf = formatFetchedAt(FETCHED_AT);
    expect(row?.notes).toContainEqual({ text: '↑2 ↓3', tone: 'quiet' });
    expect(row?.tooltip).toBe('/a\n2 ahead, 3 behind origin/main, as of ' + asOf);
    expect(row?.accessibilityLabel).toContain(', 2 ahead, 3 behind origin/main, as of ' + asOf);
  });

  it('given a gone upstream, should say so quietly and name the ref in the tooltip', () => {
    const [row] = checkoutRows(local('/a', identity(upstream(0, 0, FETCHED_AT, true))));
    const asOf = formatFetchedAt(FETCHED_AT);
    expect(row?.notes).toContainEqual({ text: 'upstream gone', tone: 'quiet' });
    expect(row?.tooltip).toBe('/a\nUpstream origin/main is gone, as of ' + asOf);
    expect(row?.accessibilityLabel).toContain(', Upstream origin/main is gone, as of ' + asOf);
  });

  it('given only one count non-zero, should still show both arrows', () => {
    expect(divergenceNote(upstream(0, 4), false)).toBe('↑0 ↓4');
    expect(divergenceNote(upstream(1, 0), false)).toBe('↑1 ↓0');
  });

  it('given a lone checkout up to date, should show nothing', () => {
    const [row] = checkoutRows(local('/a', identity(upstream(0, 0))));
    expect(row?.notes).toEqual([]);
    expect(row?.tooltip).toBe('/a');
    expect(row?.accessibilityLabel).not.toContain('origin/main');
  });

  it("given the same branch at two locations, should always show each row's state", () => {
    const rows = checkoutRows(
      local('/a', identity(upstream(0, 0))),
      studio('/srv/a', identity(upstream(0, 5))),
    );
    expect(rows).toHaveLength(2);
    expect(rows[0]?.notes).toContainEqual({ text: 'Up to date', tone: 'quiet' });
    expect(rows[0]?.accessibilityLabel).toContain('Up to date with origin/main, as of ');
    expect(rows[1]?.notes).toContainEqual({ text: '↑0 ↓5', tone: 'quiet' });
  });

  it('given different branches at two locations, should not show up to date', () => {
    const rows = checkoutRows(
      local('/a', identity(upstream(0, 0, null))),
      studio('/srv/a', identity(upstream(0, 0, null), 'feature/x')),
    );
    expect(rows.every((row) => row.notes.length === 0)).toBe(true);
  });

  it('given a daemon without upstream, should show nothing even when the branch is shared', () => {
    const rows = checkoutRows(
      local('/a', identity(undefined)),
      studio('/srv/a', identity(undefined)),
    );
    expect(
      rows.every((row) => row.notes.length === 0 && !row.accessibilityLabel.includes('ahead')),
    ).toBe(true);
  });

  it('given a repository that never fetched, should say not fetched yet', () => {
    expect(divergenceSummary(upstream(1, 0, null))).toBe(
      '1 ahead, 0 behind origin/main, not fetched yet',
    );
  });

  it('given detached heads, should not count as a shared branch', () => {
    const detached = identity(undefined, null);
    expect(sharedBranches([detached, detached, null]).size).toBe(0);
    expect([...sharedBranches([identity(undefined), identity(undefined)])]).toEqual(['main']);
  });
});
