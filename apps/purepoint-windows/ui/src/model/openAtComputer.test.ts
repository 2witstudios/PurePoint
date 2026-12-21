// Open at <computer>… (MESH-PROJ.4, contract C5): the wire fixtures shared with the Mac's
// OpenAtComputerTests, which computers the menu offers, the phase text, the error wording and the
// dialog's state machine.
import { describe, expect, it } from 'vitest';
import { decodeCloneFrame, decodeSuggestedCloneDir } from '../services/daemonConnection.ts';
import { makeProject } from './sidebarFixtures.ts';
import { ONLINE, type ProjectGroup, type ProjectIdentity } from './projectGroup.ts';
import type { SidebarNode } from './sidebarItem.ts';
import { contextMenu, type SidebarMenuEntry } from './sidebarMenu.ts';
import { buildSidebarTree } from './sidebarOutline.ts';
import {
  INITIAL_OPEN_AT_STATE,
  type OpenAtCandidate,
  type OpenAtState,
  canOpen,
  cancelCloneRequest,
  cloneErrorMessage,
  clonePhaseText,
  cloneProjectRequest,
  cloneRemoteUrl,
  openAtReducer,
  openAtTargets,
  openAtTitle,
  PROJECT_PLACEMENT_PROTOCOL,
  speaksProjectPlacement,
  suggestCloneDirRequest,
} from './openAtComputer.ts';

/** The shared fixtures (Hub mesh plan §9 C5); the Mac's tests use the same strings. */
const SUGGEST_REQUEST_FIXTURE =
  '{"type":"suggest_clone_dir","remote_url":"git@github.com:me/notes.git"}';
const SUGGESTED_FIXTURE = '{"type":"suggested_clone_dir","path":"/Users/me/code/notes"}';
const CLONE_REQUEST_FIXTURE =
  '{"type":"clone_project","request_id":"r-1","remote_url":"git@github.com:me/notes.git","dest_dir":"/Users/me/code/notes"}';
const PROGRESS_FIXTURE =
  '{"type":"clone_progress","request_id":"r-1","phase":"receiving","percent":42}';
const PROGRESS_NO_PERCENT_FIXTURE =
  '{"type":"clone_progress","request_id":"r-1","phase":"connecting"}';
const RESULT_FIXTURE =
  '{"type":"clone_project_result","request_id":"r-1","project_root":"/Users/me/code/notes","identity":{"project_id":"p-abcdefghijklmnop","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"0123456789abcdef0123456789abcdef01234567"}}';
const CANCEL_FIXTURE = '{"type":"cancel_clone","request_id":"r-1"}';

const REMOTE = 'git@github.com:me/notes.git';

const published: ProjectIdentity = {
  projectId: 'p-abcdefghijklmnop',
  remoteKey: 'github.com/me/notes',
  remoteUrl: REMOTE,
  defaultBranch: 'main',
  currentBranch: 'main',
  head: '0123456789abcdef0123456789abcdef01234567',
  gitIdentityError: null,
};

const unpublished: ProjectIdentity = {
  ...published,
  projectId: 'l-notesnotesnotesno',
  remoteKey: null,
  remoteUrl: null,
};

/** A project with one checkout on `machineId` (null: this PC). */
function group(identity: ProjectIdentity, machineId: string | null = 'studio-id'): ProjectGroup {
  return {
    id: identity.projectId ?? 'key',
    name: 'notes',
    remoteKey: identity.remoteKey,
    checkouts: [
      {
        project: { ...makeProject('/srv/notes', { machineId }), identity },
        location: { machineId, name: machineId ?? 'Windows', health: ONLINE },
      },
    ],
  };
}

const candidates: OpenAtCandidate[] = [
  { machineId: null, name: 'Windows', isRunning: true, protocol: PROJECT_PLACEMENT_PROTOCOL },
  { machineId: 'studio-id', name: 'studio', isRunning: true, protocol: PROJECT_PLACEMENT_PROTOCOL },
  {
    machineId: 'laptop-id',
    name: 'laptop',
    isRunning: false,
    protocol: PROJECT_PLACEMENT_PROTOCOL,
  },
  { machineId: 'build-id', name: 'build', isRunning: true, protocol: PROJECT_PLACEMENT_PROTOCOL },
];

function titles(entries: readonly SidebarMenuEntry[]): string[] {
  return entries.map((entry) => (entry.type === 'action' ? entry.title : '-'));
}

describe('Open at wire (contract C5)', () => {
  it('should encode each request as the shared fixture', () => {
    expect(JSON.stringify(suggestCloneDirRequest(REMOTE))).toBe(SUGGEST_REQUEST_FIXTURE);
    expect(JSON.stringify(cloneProjectRequest('r-1', REMOTE, ' /Users/me/code/notes '))).toBe(
      CLONE_REQUEST_FIXTURE,
    );
    expect(JSON.stringify(cancelCloneRequest('r-1'))).toBe(CANCEL_FIXTURE);
  });

  it('should decode the suggested folder', () => {
    expect(decodeSuggestedCloneDir(JSON.parse(SUGGESTED_FIXTURE))).toEqual({
      type: 'suggested_clone_dir',
      path: '/Users/me/code/notes',
    });
    expect(decodeSuggestedCloneDir({ type: 'ok' })).toBeNull();
  });

  it('should decode progress, with and without a percent', () => {
    expect(decodeCloneFrame(JSON.parse(PROGRESS_FIXTURE))).toEqual({
      type: 'clone_progress',
      request_id: 'r-1',
      phase: 'receiving',
      percent: 42,
    });
    expect(decodeCloneFrame(JSON.parse(PROGRESS_NO_PERCENT_FIXTURE))).toEqual({
      type: 'clone_progress',
      request_id: 'r-1',
      phase: 'connecting',
      percent: null,
    });
  });

  it('should decode the result with its identity', () => {
    expect(decodeCloneFrame(JSON.parse(RESULT_FIXTURE))).toEqual({
      type: 'clone_project_result',
      request_id: 'r-1',
      project_root: '/Users/me/code/notes',
      identity: {
        project_id: 'p-abcdefghijklmnop',
        remote_key: 'github.com/me/notes',
        remote_url: REMOTE,
        default_branch: 'main',
        current_branch: 'main',
        head: '0123456789abcdef0123456789abcdef01234567',
      },
    });
  });

  it('should decode a refusal, and nothing it does not know', () => {
    expect(decodeCloneFrame({ type: 'error', code: 'AUTH_FAILED', message: 'denied' })).toEqual({
      type: 'error',
      code: 'AUTH_FAILED',
      message: 'denied',
    });
    expect(decodeCloneFrame({ type: 'clone_progress', request_id: 'r-1', phase: 'later' })).toBe(
      null,
    );
    expect(decodeCloneFrame({ type: 'ok' })).toBeNull();
  });
});

describe('Open at in the sidebar menus', () => {
  it('should offer only connected computers with a running daemon and no checkout of it', () => {
    expect(openAtTargets(group(published), candidates)).toEqual([
      { machineId: null, name: 'Windows' },
      { machineId: 'build-id', name: 'build' },
    ]);
    // A project checked out on this PC is not offered there.
    expect(openAtTargets(group(published, null), candidates).map((t) => t.name)).toEqual([
      'studio',
      'build',
    ]);
  });

  it('should offer only daemons at the project-placement protocol or later (C5 Rev 2.1)', () => {
    const versions: OpenAtCandidate[] = [
      { machineId: null, name: 'Windows', isRunning: true, protocol: PROJECT_PLACEMENT_PROTOCOL },
      {
        machineId: 'old-id',
        name: 'old',
        isRunning: true,
        protocol: PROJECT_PLACEMENT_PROTOCOL - 1,
      },
      { machineId: 'new-id', name: 'new', isRunning: true, protocol: PROJECT_PLACEMENT_PROTOCOL },
      { machineId: 'unknown-id', name: 'unknown', isRunning: true, protocol: null },
    ];
    expect(openAtTargets(group(published), versions).map((t) => t.name)).toEqual([
      'Windows',
      'new',
    ]);
    // This PC follows its own daemon's version.
    const localOld = versions.map((candidate) =>
      candidate.machineId === null
        ? { ...candidate, protocol: PROJECT_PLACEMENT_PROTOCOL - 1 }
        : candidate,
    );
    expect(openAtTargets(group(published, 'studio-id'), localOld).map((t) => t.name)).toEqual([
      'new',
    ]);
    expect(speaksProjectPlacement(PROJECT_PLACEMENT_PROTOCOL - 1)).toBe(false);
    expect(speaksProjectPlacement(PROJECT_PLACEMENT_PROTOCOL)).toBe(true);
    expect(speaksProjectPlacement(null)).toBe(false);
  });

  it('should offer nothing for a project with no remote to clone', () => {
    expect(cloneRemoteUrl(group(unpublished))).toBeNull();
    expect(openAtTargets(group(unpublished), candidates)).toEqual([]);
    // A remote key with no URL reported is nothing to clone either.
    expect(openAtTargets(group({ ...published, remoteUrl: null }), candidates)).toEqual([]);
  });

  it('should put one Open at entry per computer on the project row, before Move Up/Down', () => {
    const notes = { ...makeProject('/srv/notes', { machineId: 'studio-id' }), identity: published };
    const [, row] = buildSidebarTree([notes], [], {});
    if (row === undefined) throw new Error('missing row');
    const entries = contextMenu(row, {
      openAtTargets: (projectGroup) => openAtTargets(projectGroup, candidates),
      projectGroupIds: () => [published.projectId ?? '', 'p-other'],
    });
    // The tree's projects are this PC's checkouts, so this PC is not offered.
    expect(titles(entries)).toEqual([
      'Remove Project…',
      '-',
      'Open at studio…',
      'Open at build…',
      '-',
      'Move Up',
      'Move Down',
    ]);
    expect(entries[3]).toEqual({
      type: 'action',
      title: 'Open at build…',
      action: { kind: 'openAtComputer', groupId: published.projectId, machineId: 'build-id' },
      isEnabled: true,
    });
  });

  it('should offer no Open at when the context names no computer', () => {
    const notes = { ...makeProject('/srv/notes', { machineId: 'studio-id' }), identity: published };
    const [, row] = buildSidebarTree([notes], [], {});
    expect(titles(contextMenu(row as SidebarNode, { openAtTargets: () => [] }))).toEqual([
      'Remove Project…',
    ]);
  });
});

describe('Open at dialog', () => {
  it('should title the dialog and say each phase', () => {
    expect(openAtTitle('notes', 'studio')).toBe('Open notes at studio');
    expect(clonePhaseText('connecting')).toBe('Connecting…');
    expect(clonePhaseText('receiving')).toBe('Receiving objects…');
    expect(clonePhaseText('resolving')).toBe('Resolving deltas…');
    expect(clonePhaseText('checkout')).toBe('Checking out…');
  });

  it('should say why for each refusal, and nothing for a cancelled clone', () => {
    expect(cloneErrorMessage('AUTH_FAILED', 'denied', 'studio')).toBe(
      "studio couldn't sign in to the remote. Check its git credentials. denied",
    );
    expect(cloneErrorMessage('HOST_KEY', 'unknown host', 'studio')).toBe(
      "studio doesn't trust the remote's host key yet. unknown host",
    );
    expect(cloneErrorMessage('DEST_EXISTS', 'exists', 'studio')).toBe(
      "That folder already exists and isn't empty. Choose another folder.",
    );
    expect(cloneErrorMessage('NO_SPACE', 'full', 'studio')).toBe(
      'studio is out of disk space. full',
    );
    expect(cloneErrorMessage('NETWORK', 'timed out', 'studio')).toBe(
      "studio couldn't reach the remote, or it isn't a git repository. timed out",
    );
    expect(cloneErrorMessage('INVALID_REMOTE', 'unsupported URL', 'studio')).toBe(
      "studio can't clone that remote URL. unsupported URL",
    );
    expect(cloneErrorMessage('INVALID_ARGUMENT', 'dest_dir must be absolute', 'studio')).toBe(
      "studio couldn't start the clone. Check the folder. dest_dir must be absolute",
    );
    expect(cloneErrorMessage('CANCELLED', 'cancelled', 'studio')).toBeNull();
    expect(
      cloneErrorMessage(
        'PARSE_ERROR',
        'unknown variant `clone_project`, expected one of',
        'studio',
      ),
    ).toBe("studio's daemon can't open projects yet. Update PurePoint there.");
    expect(
      cloneErrorMessage('PARSE_ERROR', 'unknown variant `suggest_clone_dir`, expected', 'studio'),
    ).toBe("studio's daemon can't open projects yet. Update PurePoint there.");
    expect(cloneErrorMessage('PARSE_ERROR', 'bad json', 'studio')).toBe('bad json');
    expect(cloneErrorMessage('SOMETHING', 'it broke', 'studio')).toBe('it broke');
  });

  it('should fill the folder from the suggestion only while it is empty, and need one to open', () => {
    let state: OpenAtState = INITIAL_OPEN_AT_STATE;
    expect(canOpen(state)).toBe(false);
    state = openAtReducer(state, { kind: 'suggested', path: '/Users/me/code/notes' });
    expect(state).toEqual({ kind: 'editing', destDir: '/Users/me/code/notes', error: null });
    expect(canOpen(state)).toBe(true);
    state = openAtReducer(state, { kind: 'destChanged', destDir: '/elsewhere' });
    state = openAtReducer(state, { kind: 'suggested', path: '/late' });
    expect(state).toMatchObject({ destDir: '/elsewhere' });
    expect(canOpen(openAtReducer(state, { kind: 'destChanged', destDir: '  ' }))).toBe(false);
  });

  it('should show progress while cloning and return to the form on a failure', () => {
    let state = openAtReducer(
      { kind: 'editing', destDir: '/d', error: null },
      { kind: 'started', requestId: 'r-1' },
    );
    expect(state).toEqual({ kind: 'cloning', destDir: '/d', requestId: 'r-1', progress: null });
    expect(canOpen(state)).toBe(false);
    state = openAtReducer(state, { kind: 'progress', phase: 'receiving', percent: 42 });
    expect(state).toMatchObject({ progress: { phase: 'receiving', percent: 42 } });
    state = openAtReducer(state, { kind: 'failed', message: 'nope' });
    expect(state).toEqual({ kind: 'editing', destDir: '/d', error: 'nope' });
    expect(openAtReducer(state, { kind: 'started', requestId: 'r-2' })).toMatchObject({
      kind: 'cloning',
      requestId: 'r-2',
    });
  });

  it('should keep cancelling until the clone ends, then close on CANCELLED or its result', () => {
    const cloning: OpenAtState = {
      kind: 'cloning',
      destDir: '/d',
      requestId: 'r-1',
      progress: null,
    };
    expect(openAtReducer(cloning, { kind: 'finished' })).toEqual({ kind: 'closed' });
    expect(openAtReducer(cloning, { kind: 'failed', message: null })).toEqual({ kind: 'closed' });
    const cancelling = openAtReducer(cloning, { kind: 'cancelRequested' });
    expect(cancelling).toEqual({ kind: 'cancelling', destDir: '/d', requestId: 'r-1' });
    // The daemon's Ok to cancel_clone changes nothing: late progress keeps it cancelling.
    expect(openAtReducer(cancelling, { kind: 'progress', phase: 'checkout', percent: null })).toBe(
      cancelling,
    );
    // Cancel sent, then the clone finished anyway: its result closes the dialog as a success.
    expect(openAtReducer(cancelling, { kind: 'finished' })).toEqual({ kind: 'closed' });
    // CANCELLED closes silently.
    expect(openAtReducer(cancelling, { kind: 'failed', message: null })).toEqual({
      kind: 'closed',
    });
    // The clone's own failure (CANCELLED or not) after a cancel closes too.
    expect(openAtReducer(cancelling, { kind: 'failed', message: 'late' })).toEqual({
      kind: 'closed',
    });
    expect(openAtReducer(INITIAL_OPEN_AT_STATE, { kind: 'cancelRequested' })).toEqual({
      kind: 'closed',
    });
  });
});
