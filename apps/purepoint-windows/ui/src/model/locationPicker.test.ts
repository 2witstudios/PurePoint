// The location picker and fetch-first worktrees (MESH-PROJ.5, contract C6): the shared wire
// fixtures, which locations are offered and which one the picker starts on, the flags, and what a
// failed fetch says. Port of apps/purepoint-macos/purepoint-macosTests/LocationPickerTests.swift.
import { describe, expect, it } from 'vitest';
import {
  defaultLocation,
  fetchFailureMessage,
  fetchFirstFlags,
  lastLocationKey,
  newWorktreeFlags,
  launchErrorMessage,
  locationOptions,
  showsLocationPicker,
  localBaseChoiceLabel,
  withFetchFirstFlags,
  withProjectLocations,
} from './locationPicker.ts';
import type { ProjectLocationsReport } from '../protocol/generated/ProjectLocationsReport.ts';
import type { CheckoutLocation, ProjectCheckout, ProjectGroup } from './projectGroup.ts';
import type { ProjectSnapshot } from './sidebarItem.ts';
import { decodeWorktreeFetchFailed } from '../services/daemonConnection.ts';
import { createLastLocationStore } from '../state/lastLocationStore.ts';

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

const SPEAKS_24 = () => true;

describe('location options', () => {
  it('should offer one location per checkout, Local first, then computers by name', () => {
    const options = locationOptions(group([STUDIO, ATTIC, LOCAL]), SPEAKS_24);
    expect(options.map((option) => option.label)).toEqual(['Windows', 'attic', 'studio']);
    expect(options.map((option) => option.locationKey)).toEqual(['local', 'a1', 's1']);
    expect(options.map((option) => option.key)).toEqual(options.map((option) => option.checkoutId));
  });

  it('should show an unreachable location disabled, with its reason', () => {
    const attic = locationOptions(group([LOCAL, ATTIC]), SPEAKS_24).find(
      (option) => option.locationKey === 'a1',
    );
    expect(attic).toMatchObject({
      isEnabled: false,
      reason: 'attic is offline: Connection refused',
    });
  });

  it('should label a location below protocol 24 with a remote as base is local', () => {
    const withRemote = (at: ProjectCheckout): ProjectCheckout => ({
      ...at,
      project: { ...at.project, identity: { remoteKey: 'github.com/me/notes' } } as ProjectSnapshot,
    });
    const speaks = (machineId: string | null) => machineId === null;
    const options = locationOptions(group([withRemote(LOCAL), withRemote(STUDIO)]), speaks);
    expect(options.map((option) => [option.locationKey, option.baseIsLocal])).toEqual([
      ['local', false],
      ['s1', true],
    ]);
    // Without a remote nothing would be fetched anyway, so the label stays off.
    expect(locationOptions(group([LOCAL, STUDIO]), speaks).some((o) => o.baseIsLocal)).toBe(false);
  });

  it('should show the picker only when the project has more than one checkout', () => {
    expect(showsLocationPicker(group([LOCAL]))).toBe(false);
    expect(showsLocationPicker(group([LOCAL, STUDIO]))).toBe(true);
  });
});

describe('two clones on one computer', () => {
  const FIRST = checkout('/Users/me/notes', location(null, 'Windows'));
  const SECOND = checkout('/Users/me/notes-2', location(null, 'Windows'));

  it('should offer each by its checkout, with its folder, so the second can be chosen', () => {
    const options = locationOptions(group([FIRST, SECOND, STUDIO]), SPEAKS_24);
    expect(options.map((option) => option.key)).toEqual([
      '/Users/me/notes',
      '/Users/me/notes-2',
      's1|/srv/notes',
    ]);
    expect(options.map((option) => option.root)).toEqual([
      '/Users/me/notes',
      '/Users/me/notes-2',
      null,
    ]);
    expect(options.map((option) => option.locationKey)).toEqual(['local', 'local', 's1']);
  });

  it("should start on the pinned clone at the stored location, else that location's first", () => {
    const options = locationOptions(group([FIRST, SECOND]), SPEAKS_24);
    expect(defaultLocation(options, 'local', SECOND.project.projectId)?.key).toBe(
      '/Users/me/notes-2',
    );
    expect(defaultLocation(options, 'local', null)?.key).toBe('/Users/me/notes');
  });
});

describe('the picker default', () => {
  const options = locationOptions(group([LOCAL, STUDIO, ATTIC]), SPEAKS_24);

  it('should start on the location last chosen in the project', () => {
    expect(defaultLocation(options, 's1', LOCAL.project.projectId)?.locationKey).toBe('s1');
  });

  it('should fall back to the pinned checkout when the stored location is gone or unreachable', () => {
    expect(defaultLocation(options, 'gone', STUDIO.project.projectId)?.locationKey).toBe('s1');
    expect(defaultLocation(options, 'a1', STUDIO.project.projectId)?.locationKey).toBe('s1');
  });

  it('should fall back to the first reachable location without a stored or pinned one', () => {
    expect(defaultLocation(options, null, null)?.locationKey).toBe('local');
    expect(defaultLocation(options, null, ATTIC.project.projectId)?.locationKey).toBe('local');
  });

  it('should have no default when no location is reachable', () => {
    expect(defaultLocation(locationOptions(group([ATTIC]), SPEAKS_24), null, null)).toBeNull();
  });

  it('should keep the choice per project ID under lastLocation.<project_id>', () => {
    const map = new Map<string, string>();
    const storage = {
      getItem: (key: string) => map.get(key) ?? null,
      setItem: (key: string, value: string) => {
        map.set(key, value);
      },
    } as unknown as Storage;
    const store = createLastLocationStore(storage);
    store.set('p-abcdefghijklmnop', 's1');
    store.set('p-other', 'local');
    expect(map.get('lastLocation.p-abcdefghijklmnop')).toBe('s1');
    expect(lastLocationKey('p-other')).toBe('lastLocation.p-other');
    expect(createLastLocationStore(storage).get('p-abcdefghijklmnop')).toBe('s1');
    expect(createLastLocationStore(storage).get('p-other')).toBe('local');
    expect(createLastLocationStore(storage).get('p-unknown')).toBeNull();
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
  const options = locationOptions(group([LOCAL, STUDIO, ATTIC_MESH, LAB, MAC]), SPEAKS_24);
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

  it("should disable a location by its C31 state, leaving one the report doesn't name as it was", () => {
    const applied = withProjectLocations(options, report, false);
    expect(applied.map((option) => [option.label, option.isEnabled, option.reason])).toEqual([
      ['Windows', true, null],
      ['attic', false, "Can't reach attic"],
      ['lab', true, null],
      ['mac', true, null],
      ['studio', true, null],
    ]);
  });

  it("should disable, for an agent only, a computer whose policy doesn't grant spawn", () => {
    const lab = withProjectLocations(options, report, true).find((o) => o.label === 'lab');
    expect(lab?.isEnabled).toBe(false);
    expect(lab?.reason).toBe("This computer isn't allowed to start agents on lab");
  });

  it('should warn, and still offer, a checkout in a folder macOS protects', () => {
    const applied = withProjectLocations(options, report, true);
    const mac = applied.find((o) => o.label === 'mac');
    expect(mac?.isEnabled).toBe(true);
    expect(mac?.warning).toContain('a folder macOS protects');
    expect(applied.filter((o) => o.warning !== null).map((o) => o.label)).toEqual(['mac']);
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
