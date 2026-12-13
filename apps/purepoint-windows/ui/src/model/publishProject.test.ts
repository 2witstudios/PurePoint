// Publish… on a project with no remote (MESH-PROJ.3, contract C4): the wire fixtures shared with
// the Mac's PublishProjectTests, the form's rules and wording, and where the menu offers it.
import { describe, expect, it } from 'vitest';
import { decodePublishProjectResult } from '../services/daemonConnection.ts';
import { makeMachine, makeProject } from './sidebarFixtures.ts';
import type { ProjectIdentity } from './projectGroup.ts';
import type { MachineSnapshot, ProjectSnapshot, SidebarNode } from './sidebarItem.ts';
import { contextMenu, needsLiveDaemon, type SidebarMenuEntry } from './sidebarMenu.ts';
import { buildSidebarTree } from './sidebarOutline.ts';
import {
  INITIAL_PUBLISH_FORM,
  PublishProjectError,
  canPublish,
  isUnpublished,
  publishErrorMessage,
  publishProjectRequest,
  publishSheetText,
} from './publishProject.ts';

/** The shared fixtures (Hub mesh plan §9 C4); the Mac's tests use the same strings. */
const PUBLISH_REQUEST_FIXTURE =
  '{"type":"publish_project","project_root":"/Users/me/notes","remote_url":"git@github.com:me/notes.git","push":true}';
const PUBLISH_RESULT_FIXTURE =
  '{"type":"publish_project_result","project_root":"/Users/me/notes","identity":{"project_id":"p-abcdefghijklmnop","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"0123456789abcdef0123456789abcdef01234567"},"pushed_branch":"main"}';

const unpublished: ProjectIdentity = {
  projectId: 'l-notesnotesnotesno',
  remoteKey: null,
  remoteUrl: null,
  defaultBranch: null,
  currentBranch: 'main',
  head: '0123456789abcdef0123456789abcdef01234567',
  gitIdentityError: null,
};

const published: ProjectIdentity = {
  ...unpublished,
  projectId: 'p-abcdefghijklmnop',
  remoteKey: 'github.com/me/notes',
};

function checkout(
  root: string,
  identity: ProjectIdentity | null,
  machineId: string | null = null,
): ProjectSnapshot {
  return { ...makeProject(root, { machineId }), identity };
}

function titles(entries: readonly SidebarMenuEntry[]): string[] {
  return entries.map((entry) => (entry.type === 'action' ? entry.title : '-'));
}

function publishEntry(entries: readonly SidebarMenuEntry[]) {
  return entries.find((entry) => entry.type === 'action' && entry.title === 'Publish…');
}

function row(node: SidebarNode | undefined): SidebarNode {
  if (node === undefined) throw new Error('missing row');
  return node;
}

describe('Publish project wire (contract C4)', () => {
  it('given a form with push on, should encode the shared request fixture', () => {
    const form = { remoteUrl: '  git@github.com:me/notes.git ', remoteName: 'origin', push: true };
    expect(JSON.stringify(publishProjectRequest('/Users/me/notes', form, 'main'))).toBe(
      PUBLISH_REQUEST_FIXTURE,
    );
  });

  it('given another remote name, should send it; empty or origin is left to the daemon', () => {
    const form = { remoteUrl: 'u', remoteName: ' upstream ', push: false };
    expect(publishProjectRequest('/r', form, 'main')).toEqual({
      type: 'publish_project',
      project_root: '/r',
      remote_url: 'u',
      remote_name: 'upstream',
      push: false,
    });
    expect(publishProjectRequest('/r', { ...form, remoteName: '' }, 'main')).not.toHaveProperty(
      'remote_name',
    );
  });

  it('given no current branch, should not push even when Push is on', () => {
    expect(
      publishProjectRequest('/r', { ...INITIAL_PUBLISH_FORM, remoteUrl: 'u' }, null).push,
    ).toBe(false);
  });

  it('given the shared result fixture, should decode its identity and pushed branch', () => {
    expect(decodePublishProjectResult(JSON.parse(PUBLISH_RESULT_FIXTURE))).toEqual({
      type: 'publish_project_result',
      project_root: '/Users/me/notes',
      identity: {
        project_id: 'p-abcdefghijklmnop',
        remote_key: 'github.com/me/notes',
        remote_url: 'git@github.com:me/notes.git',
        default_branch: 'main',
        current_branch: 'main',
        head: '0123456789abcdef0123456789abcdef01234567',
      },
      pushed_branch: 'main',
    });
  });

  it('given anything but a result, should decode nothing', () => {
    expect(decodePublishProjectResult({ type: 'ok' })).toBeNull();
    expect(decodePublishProjectResult({ type: 'publish_project_result' })).toBeNull();
    expect(decodePublishProjectResult('nope')).toBeNull();
  });
});

describe('Publish project form', () => {
  it('given a branch, should say it pushes and offer Push <branch>', () => {
    expect(publishSheetText('notes', '/Users/me/notes', 'Windows', 'main')).toEqual({
      title: 'Publish notes',
      subtitle: 'Adds a remote to /Users/me/notes on Windows and pushes the current branch.',
      pushLabel: 'Push main',
    });
    expect(publishSheetText('notes', '/r', 'studio', null)).toEqual({
      title: 'Publish notes',
      subtitle: 'Adds a remote to /r on studio.',
      pushLabel: null,
    });
  });

  it('should need a URL and refuse a second publish while one is in flight', () => {
    expect(canPublish(INITIAL_PUBLISH_FORM, false)).toBe(false);
    expect(canPublish({ ...INITIAL_PUBLISH_FORM, remoteUrl: '   ' }, false)).toBe(false);
    expect(canPublish({ ...INITIAL_PUBLISH_FORM, remoteUrl: 'u' }, false)).toBe(true);
    expect(canPublish({ ...INITIAL_PUBLISH_FORM, remoteUrl: 'u' }, true)).toBe(false);
  });

  it('should word each refusal', () => {
    const context = { remoteName: 'origin', computer: 'studio' };
    expect(publishErrorMessage('INVALID_REMOTE', 'ls-remote failed', context)).toBe(
      "Couldn't reach that remote. ls-remote failed",
    );
    expect(publishErrorMessage('REMOTE_EXISTS', 'exists', context)).toBe(
      'This repository already has a remote named origin. Choose another name.',
    );
    expect(publishErrorMessage('REMOTE_EXISTS', 'exists', { ...context, remoteName: '' })).toBe(
      'This repository already has a remote named origin. Choose another name.',
    );
    expect(publishErrorMessage('PUSH_FAILED', 'rejected', context)).toBe(
      'The push failed. rejected',
    );
    expect(
      publishErrorMessage(
        'PARSE_ERROR',
        'unknown variant `publish_project`, expected one of …',
        context,
      ),
    ).toBe("studio's daemon can't publish projects yet. Update PurePoint there.");
    expect(publishErrorMessage('BUSY', 'try again', context)).toBe('try again');
    expect(new PublishProjectError('PUSH_FAILED', 'x').code).toBe('PUSH_FAILED');
  });
});

describe('Publish… in the sidebar menus', () => {
  it('given a checkout whose daemon reports an identity without a remote, should be unpublished', () => {
    expect(isUnpublished({ identity: unpublished })).toBe(true);
    expect(isUnpublished({ identity: published })).toBe(false);
    // An older daemon reports no identity: nothing to say about its remote.
    expect(isUnpublished({ identity: null })).toBe(false);
  });

  it('given a project with no remote, should offer Publish… on its row and its checkout row', () => {
    const notes = checkout('/Users/me/notes', unpublished);
    const [group] = buildSidebarTree([notes], [], {});
    const groupRow = row(group);
    expect(titles(contextMenu(groupRow))).toEqual(['Publish…']);
    expect(publishEntry(contextMenu(groupRow))).toEqual({
      type: 'action',
      title: 'Publish…',
      action: { kind: 'publishProject', projectId: notes.projectId },
      isEnabled: true,
    });
    expect(
      titles(contextMenu(groupRow, { projectGroupIds: () => ['l-notesnotesnotesno', 'p-x'] })),
    ).toEqual(['Publish…', '-', 'Move Up', 'Move Down']);
    expect(titles(contextMenu(row(groupRow.children[0])))).toEqual([
      'Publish…',
      '-',
      'Remove Project…',
    ]);
  });

  it('given a published project or an older daemon, should not offer Publish…', () => {
    for (const identity of [published, null]) {
      const [group] = buildSidebarTree([checkout('/Users/me/notes', identity)], [], {});
      expect(publishEntry(contextMenu(row(group)))).toBeUndefined();
      expect(publishEntry(contextMenu(row(row(group).children[0])))).toBeUndefined();
    }
  });

  it('given the checkout is on a computer that cannot be reached, should disable Publish…', () => {
    const studio: MachineSnapshot = makeMachine('studio', {
      state: { kind: 'offline', reason: 'Connection refused' },
      hasLoadedProjects: true,
    });
    const notes = checkout('/srv/notes', unpublished, studio.id);
    const [group] = buildSidebarTree([], [{ ...studio, projects: [notes] }], {});
    expect(publishEntry(contextMenu(row(group)))).toMatchObject({ isEnabled: false });
    expect(publishEntry(contextMenu(row(row(group).children[0])))).toMatchObject({
      isEnabled: false,
    });
    expect(needsLiveDaemon({ kind: 'publishProject', projectId: notes.projectId })).toBe(true);
  });
});
