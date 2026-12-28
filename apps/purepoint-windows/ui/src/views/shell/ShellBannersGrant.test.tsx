// A refusal toast's Grant… (Rev 2.8.4 ruling 17): on an admin, the toast showing a not_granted
// refusal offers the grant that allows it, confirmed before it is signed. macOS:
// MeshGrantsMenuTests.givenARefusalOnAnAdminShouldOfferItsGrantOnTheToastAndConfirmFirst.
import { EMPTY_PROJECT_SETTINGS } from '../../model/projectSettings.ts';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createStore } from 'zustand/vanilla';
import { actionErrorMessage, type MeshRoster } from '../../model/meshMachines.ts';
import { resetMeshRefusalsForTesting } from '../../model/meshRefusals.ts';
import type { MeshFollowState, MeshFollower } from '../../services/meshStream.ts';
import { AppStateContext } from './appContext.ts';
import { createInstallerBannerStore, ShellBanners } from './ShellBanners.tsx';
import { makeTestApp } from './testApp.ts';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const REFUSAL = {
  code: 'not_granted',
  message: 'not granted',
  detail: { op: 'input', member_id: 'm-studio', project_id: 'p-aaaaaaaaaaaaaaaa' },
};

function roster(admin: boolean): MeshRoster {
  return {
    thisMember: 'm-me',
    members: [
      { id: 'm-me', kind: 'computer', name: 'laptop', admin },
      { id: 'm-studio', kind: 'computer', name: 'Studio', admin: false },
    ],
    revoked: new Set(),
    policyVersion: 1,
    unboundSockets: [],
    devices: null,
    meshName: 'Home',
    listening: [],
    hub: null,
    conflict: null,
    rivalAdmins: [],
    addedAdmins: false,
    admins: [],
    letIn: [],
    known: null,
    tried: new Set(),
    askWhose: false,
    founding: false,
    rootKey: false,
    grants: [],
  };
}

function renderBanners(admin: boolean, refused: { code: string; message: string } | null = null) {
  const app = makeTestApp();
  const adminRequests = vi.fn(() => Promise.resolve(refused));
  const mesh = {
    store: createStore<MeshFollowState>()(() => ({
      roster: roster(admin),
      loaded: true,
      entries: new Map(),
      live: true,
      grants: new Map(),
      pending: null,
      joining: null,
      recoveryKey: null,
      sessions: null,
      projectSettings: EMPTY_PROJECT_SETTINGS,
    })),
    adminRequests,
  } as unknown as Pick<MeshFollower, 'store' | 'adminRequests'>;
  render(
    <AppStateContext.Provider value={app}>
      <ShellBanners installerStore={createInstallerBannerStore()} mesh={mesh} />
    </AppStateContext.Provider>,
  );
  act(() => {
    app.showError(actionErrorMessage(REFUSAL, 'Studio', "Couldn't send input", roster(admin)));
  });
  return { app, adminRequests };
}

describe('ShellBanners Grant… on a refusal (ruling 17)', () => {
  beforeEach(() => {
    resetMeshRefusalsForTesting();
  });

  it('given an admin, should confirm the drafted grant, then sign it', async () => {
    const { adminRequests } = renderBanners(true);
    fireEvent.click(screen.getByRole('button', { name: 'Grant…' }));
    expect(screen.queryByRole('status')).toBeNull();
    const asked = screen.getByRole('alertdialog', { name: 'Allow input on Studio?' });
    expect(asked).toHaveTextContent(
      'This signs a new mesh policy that lets this machine run input on Studio in p-aaaaaaaaaaaaaaaa.',
    );
    expect(adminRequests).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole('button', { name: 'Grant' }));
    await waitFor(() => {
      expect(adminRequests).toHaveBeenCalledWith([
        {
          type: 'mesh_grant',
          grant: {
            from: 'm-me',
            to: 'm-studio',
            ops: ['input'],
            projects: ['p-aaaaaaaaaaaaaaaa'],
            expires_at: null,
          },
        },
      ]);
    });
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('given the grant refused, should say why', async () => {
    renderBanners(true, { code: 'NOT_ADMIN', message: 'not an admin' });
    fireEvent.click(screen.getByRole('button', { name: 'Grant…' }));
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Grant' }));
    await waitFor(() => {
      expect(screen.getByRole('status')).toHaveTextContent('not an admin');
    });
  });

  it('given a computer that is not an admin, or another message, should not offer Grant…', () => {
    const { app } = renderBanners(false);
    expect(screen.getByRole('status')).toHaveTextContent('Not allowed on Studio');
    expect(screen.queryByRole('button', { name: 'Grant…' })).toBeNull();
    act(() => {
      app.showError('Worktree already exists');
    });
    expect(screen.queryByRole('button', { name: 'Grant…' })).toBeNull();
  });
});
