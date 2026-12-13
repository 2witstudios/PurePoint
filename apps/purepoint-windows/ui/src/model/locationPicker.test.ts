// The location picker and fetch-first worktrees (MESH-PROJ.5, contract C6): the shared wire
// fixtures, which locations are offered and which one the picker starts on, the flags, and what a
// failed fetch says. Port of apps/purepoint-macos/purepoint-macosTests/LocationPickerTests.swift.
import { describe, expect, it } from 'vitest';
import {
  defaultLocation,
  fetchFailureMessage,
  fetchFirstFlags,
  lastLocationKey,
  locationOptions,
  showsLocationPicker,
  localBaseChoiceLabel,
  withFetchFirstFlags,
} from './locationPicker.ts';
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
