// The palette's Location (MESH-FOUNDATION) and fetch-first worktrees (MESH-PROJ.5, contract C6):
// the shared wire fixtures, which computers are offered and which one it starts on, the flags, and
// what a failed fetch says. Port of apps/purepoint-macos/purepoint-macosTests/LocationPickerTests.swift.
import { describe, expect, it } from 'vitest';
import {
  blockedReason,
  cycleSpawnLocation,
  defaultSpawnLocation,
  fetchFailureMessage,
  fetchFirstFlags,
  newWorktreeFlags,
  launchErrorMessage,
  localBaseChoiceLabel,
  spawnLocations,
  spawnLocationTitle,
  withFetchFirstFlags,
  withProjectLocations,
} from './locationPicker.ts';
import type { ProjectLocationsReport } from '../protocol/generated/ProjectLocationsReport.ts';
import type { CheckoutLocation, ProjectCheckout, ProjectGroup } from './projectGroup.ts';
import type { ProjectSnapshot } from './sidebarItem.ts';
import { decodeWorktreeFetchFailed } from '../services/daemonConnection.ts';

const CREATE_FIXTURE =
  '{"type":"create_worktree","project_root":"/Users/me/notes","name":"feature","base":"main","fetch_base":true}';
const CREATE_LOCAL_FIXTURE =
  '{"type":"create_worktree","project_root":"/Users/me/notes","name":"feature","base":"main","allow_local_base":true}';
const FAILED_FIXTURE =
  '{"type":"worktree_fetch_failed","project_root":"/Users/me/notes","base":"main","reason":"Could not resolve host: github.com","local_tip":"0123456789abcdef0123456789abcdef01234567"}';
const FAILED_NO_TIP_FIXTURE =
  '{"type":"worktree_fetch_failed","project_root":"/Users/me/notes","base":"main","reason":"Could not resolve host: github.com"}';

const CREATE = {
  type: 'create_worktree',
  project_root: '/Users/me/notes',
  name: 'feature',
  base: 'main',
} as const;

function location(
  machineId: string | null,
  name: string,
  health: CheckoutLocation['health'] = { kind: 'online' },
): CheckoutLocation {
  return { machineId, name, health };
}

function checkout(projectId: string, at: CheckoutLocation): ProjectCheckout {
  const projectRoot = projectId.split('|').at(-1) ?? projectId;
  return { project: { projectId, projectRoot } as ProjectSnapshot, location: at };
}

function group(checkouts: readonly ProjectCheckout[]): ProjectGroup {
  return { id: 'p-abcdefghijklmnop', name: 'notes', remoteKey: 'github.com/me/notes', checkouts };
}

const LOCAL = checkout('/Users/me/notes', location(null, 'Windows'));
const STUDIO = checkout('s1|/srv/notes', location('s1', 'studio'));
const ATTIC = checkout(
  'a1|/srv/notes',
  location('a1', 'attic', { kind: 'offline', detail: 'Connection refused' }),
);

describe('C6 wire fixtures', () => {
  it('should encode create_worktree with fetch_base, and the Use local retry with allow_local_base alone', () => {
    expect(
      withFetchFirstFlags(CREATE, fetchFirstFlags('github.com/me/notes', true, false)),
    ).toEqual(JSON.parse(CREATE_FIXTURE));
    expect(withFetchFirstFlags(CREATE, fetchFirstFlags('github.com/me/notes', true, true))).toEqual(
      JSON.parse(CREATE_LOCAL_FIXTURE),
    );
  });

  it('should leave both flags out when they are false', () => {
    const request = withFetchFirstFlags(CREATE, { fetch_base: false, allow_local_base: false });
    expect(request).toEqual(CREATE);
    expect(Object.keys(request)).not.toContain('fetch_base');
    expect(Object.keys(request)).not.toContain('allow_local_base');
  });

  it('should send neither flag to a daemon below protocol 24, which would ignore fetch_base', () => {
    expect(fetchFirstFlags('github.com/me/notes', false, false)).toEqual({});
    expect(fetchFirstFlags('github.com/me/notes', false, true)).toEqual({});
  });

  it('should fetch the base only for a checkout with an identifying remote', () => {
    expect(fetchFirstFlags(null, true, false)).toEqual({});
    expect(fetchFirstFlags(null, true, true)).toEqual({});
    expect(fetchFirstFlags('github.com/me/notes', true, false)).toEqual({ fetch_base: true });
    // Rev 2.1: the local tip overrides the fetch, so the retry leaves fetch_base out.
    expect(fetchFirstFlags('github.com/me/notes', true, true)).toEqual({ allow_local_base: true });
  });

  it('should decode worktree_fetch_failed with and without the local tip', () => {
    expect(decodeWorktreeFetchFailed(JSON.parse(FAILED_FIXTURE))).toEqual({
      type: 'worktree_fetch_failed',
      project_root: '/Users/me/notes',
      base: 'main',
      reason: 'Could not resolve host: github.com',
      local_tip: '0123456789abcdef0123456789abcdef01234567',
    });
    expect(decodeWorktreeFetchFailed(JSON.parse(FAILED_NO_TIP_FIXTURE))?.local_tip).toBeNull();
    expect(
      decodeWorktreeFetchFailed({ type: 'create_worktree_result', worktree_id: 'wt' }),
    ).toBeNull();
  });
});

describe('spawn locations', () => {
  it('should offer one location per computer, this one first, then by name', () => {
    const options = spawnLocations(group([STUDIO, ATTIC, LOCAL]), []);
    expect(options.map((option) => option.name)).toEqual(['Windows', 'attic', 'studio']);
    expect(options.map((option) => option.id)).toEqual(['local', 'a1', 's1']);
    expect(options.map((option) => option.checkoutId)).toEqual([
      '/Users/me/notes',
      'a1|/srv/notes',
      's1|/srv/notes',
    ]);
  });

  it('should show an unreachable computer disabled, with its reason', () => {
    const attic = spawnLocations(group([LOCAL, ATTIC]), []).find((option) => option.id === 'a1');
    expect(attic?.reason).toBe('attic is offline: Connection refused');
    expect(attic === undefined ? '' : spawnLocationTitle(attic)).toBe(
      'attic — attic is offline: Connection refused',
    );
  });

  it('should offer a computer that can clone the project, marked as cloning first', () => {
    const options = spawnLocations(group([LOCAL]), [{ machineId: 'l1', name: 'lab' }]);
    expect(options.map((option) => [option.id, option.checkoutId])).toEqual([
      ['local', '/Users/me/notes'],
      ['l1', null],
    ]);
    const lab = options[1];
    expect(lab === undefined ? '' : spawnLocationTitle(lab)).toBe('lab (clones first)');
  });

  it('should offer the clone the palette opened from when one computer holds two', () => {
    const FIRST = checkout('/Users/me/notes', location(null, 'Windows'));
    const SECOND = checkout('/Users/me/notes-2', location(null, 'Windows'));
    expect(spawnLocations(group([FIRST, SECOND]), []).map((o) => o.checkoutId)).toEqual([
      '/Users/me/notes',
    ]);
    expect(
      spawnLocations(group([FIRST, SECOND]), [], SECOND.project.projectId).map((o) => o.checkoutId),
    ).toEqual(['/Users/me/notes-2']);
  });
});

describe('the Location default', () => {
  const options = spawnLocations(group([LOCAL, STUDIO, ATTIC]), []);

  it('should start on the computer of the checkout it opened from', () => {
    expect(defaultSpawnLocation(options, STUDIO.project.projectId, 'local')).toBe('s1');
  });

  it('should fall back to the stored computer, then the first that can be used', () => {
    expect(defaultSpawnLocation(options, null, 's1')).toBe('s1');
    expect(defaultSpawnLocation(options, null, 'a1')).toBe('local');
  });

  it('should stay on the computer it opened from while that computer cannot be used', () => {
    expect(defaultSpawnLocation(options, ATTIC.project.projectId, 's1')).toBe('a1');
    expect(
      blockedReason({
        projectId: 'p',
        options,
        selectedId: 'a1',
        openedFromId: null,
        fillsTab: false,
      }),
    ).toBe('attic is offline: Connection refused');
    expect(
      blockedReason({
        projectId: 'p',
        options,
        selectedId: 's1',
        openedFromId: null,
        fillsTab: false,
      }),
    ).toBeNull();
  });

  it('should keep the clone it opened from, not another clone there, while it cannot be used', () => {
    const DOWN = checkout('/srv/a', location('s1', 'studio', { kind: 'offline', detail: 'down' }));
    const UP = checkout('/srv/b', location('s1', 'studio'));
    for (const checkouts of [
      [DOWN, UP],
      [UP, DOWN],
    ]) {
      expect(
        spawnLocations(group(checkouts), [], DOWN.project.projectId).map((o) => o.checkoutId),
      ).toEqual([DOWN.project.projectId]);
    }
  });

  it('should have no default when no computer can be used', () => {
    expect(defaultSpawnLocation(spawnLocations(group([ATTIC]), []), null, null)).toBeNull();
  });

  it('should step through the computers that can be used with Ctrl+Tab, wrapping', () => {
    expect(cycleSpawnLocation(options, 'local', 1)).toBe('s1');
    expect(cycleSpawnLocation(options, 's1', 1)).toBe('local');
    expect(cycleSpawnLocation(options, 'local', -1)).toBe('s1');
  });
});

describe('a failed fetch', () => {
  const failure = decodeWorktreeFetchFailed(JSON.parse(FAILED_FIXTURE));
  const noTip = decodeWorktreeFetchFailed(JSON.parse(FAILED_NO_TIP_FIXTURE));

  it('should say which base could not be fetched on which computer, and why', () => {
    if (failure === null) throw new Error('fixture did not decode');
    expect(fetchFailureMessage(failure, 'studio')).toBe(
      "Couldn't fetch main from the remote on studio. Could not resolve host: github.com",
    );
  });

  it('should offer the local tip by its short SHA only when the daemon reported one', () => {
    if (failure === null || noTip === null) throw new Error('fixture did not decode');
    expect(localBaseChoiceLabel(failure)).toBe('Use local main at 0123456');
    expect(localBaseChoiceLabel(noTip)).toBeNull();
  });
});

describe('the ProjectLocations report (MESH-PLACE)', () => {
  const ATTIC_MESH = checkout('m-attic|/srv/notes', location('m-attic', 'attic'));
  const LAB = checkout('m-lab|/srv/notes', location('m-lab', 'lab'));
  const MAC = checkout('m-mac|/Users/me/Desktop/notes', location('m-mac', 'mac'));
  const options = spawnLocations(group([LOCAL, STUDIO, ATTIC_MESH, LAB, MAC]), []);
  const row = (key: string, state: string, canSpawn: boolean, tcc = false) => ({
    key,
    name: key,
    state,
    checkout: '/srv/notes',
    can_spawn: canSpawn,
    tcc_protected: tcc,
  });
  const report: ProjectLocationsReport = {
    project_root: '/Users/me/notes',
    project_id: 'p-abcdefghijklmnop',
    default_location: 'local',
    locations: [
      row('local', 'self', true),
      { key: 'm-attic', name: 'attic', state: 'unreachable', checkout: null, can_spawn: true },
      row('m-lab', 'ok', false),
      row('m-mac', 'ok', true, true),
    ],
  };

  it("should disable a computer by its C31 state or spawn grant, leaving one the report doesn't name", () => {
    const applied = withProjectLocations(options, report);
    expect(applied.map((option) => [option.name, option.reason])).toEqual([
      ['Windows', null],
      ['attic', "Can't reach attic"],
      ['lab', "This machine isn't allowed to start agents on lab"],
      ['mac', null],
      ['studio', null],
    ]);
  });

  it('should warn, and still offer, a checkout in a folder macOS protects', () => {
    const applied = withProjectLocations(options, report);
    const mac = applied.find((o) => o.name === 'mac');
    expect(mac?.reason).toBeNull();
    expect(mac?.warning).toContain('a folder macOS protects');
    expect(applied.filter((o) => o.warning !== null).map((o) => o.name)).toEqual(['mac']);
  });
});

describe('a refused launch (MESH-BRIDGE codes)', () => {
  it('should say each launch code readably, and keep any other message as the daemon sent it', () => {
    expect(launchErrorMessage('SOURCE_UNAVAILABLE', 'raw', 'studio')).toContain(
      "studio couldn't get the starting commit",
    );
    expect(launchErrorMessage('PROJECT_NOT_REGISTERED', 'raw', 'studio')).toContain(
      "studio doesn't have this project open",
    );
    expect(launchErrorMessage('OP_IN_PROGRESS', 'raw', 'studio')).toContain('still working');
    expect(launchErrorMessage('OP_UNKNOWN', 'raw', 'studio')).toContain('may or may not');
    expect(launchErrorMessage('OP_CONFLICT', 'raw', 'studio')).toContain('different request');
    expect(launchErrorMessage('INTERNAL', 'disk full', 'studio')).toBe('disk full');
    expect(launchErrorMessage(undefined, 'disk full', 'studio')).toBe('disk full');
  });
});

describe('a new worktree on a mesh computer (MESH-BRIDGE R2)', () => {
  it('should send the pinned commit alone, and the C6 flags where nothing is pinned', () => {
    const sha = '0123456789abcdef0123456789abcdef01234567';
    expect(withFetchFirstFlags(CREATE, newWorktreeFlags(sha, { fetch_base: true }))).toEqual({
      ...CREATE,
      base_commit: sha,
    });
    expect(withFetchFirstFlags(CREATE, newWorktreeFlags(null, { fetch_base: true }))).toEqual(
      JSON.parse(CREATE_FIXTURE),
    );
  });
});
