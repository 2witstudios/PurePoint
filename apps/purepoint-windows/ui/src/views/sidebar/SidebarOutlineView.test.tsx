// SidebarOutlineView's mesh wiring: Grant… on a machine's `not_granted` refusal (Rev 2.8.4 ruling
// 17), offered on an admin, confirmed, then sent through this computer's daemon.
import { EMPTY_PROJECT_SETTINGS } from '../../model/projectSettings.ts';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { createStore } from 'zustand/vanilla';
import { machineKey } from '../../model/sidebarItem.ts';
import type { MeshRoster } from '../../model/meshMachines.ts';
import type { MeshFollowState, MeshFollower } from '../../services/meshStream.ts';
import type { MachineState } from '../../state/appState.ts';
import { createSidebarExpansionStore } from '../../state/sidebarExpansionStore.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { SidebarOutlineView } from './SidebarOutlineView.tsx';

const REFUSAL = {
  code: 'not_granted',
  message: 'not granted',
  detail: { op: 'inventory', member_id: 'm-studio' },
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
    grants: [],
  };
}

function studio(): MachineState {
  const machine = {
    machine: { id: 'm-studio', name: 'Studio', sshHost: '', kind: 'mesh' },
    projects: [],
    actionError: 'Not allowed on Studio. inventory needs a grant from an admin.',
    actionRefusal: REFUSAL,
    snapshot: () => ({
      id: 'm-studio',
      name: 'Studio',
      sshHost: '',
      isMesh: true,
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: 'Connected',
      actionError: machine.actionError,
      isStartingDaemon: false,
      hiddenProjectCount: 0,
      hiddenCountRevision: 0,
      hasLoadedProjects: true,
      projects: [],
      home: null,
    }),
  };
  return machine as unknown as MachineState;
}

function renderView(admin: boolean) {
  const app = makeTestApp();
  const machine = studio();
  app.store.setState({ machines: [machine] });
  const adminRequests = vi.fn(() => Promise.resolve(null));
  const mesh = {
    store: createStore<MeshFollowState>()(() => ({
      roster: roster(admin),
      loaded: true,
      entries: new Map(),
      live: true,
      grants: new Map(),
      pending: null,
      sessions: null,
      projectSettings: EMPTY_PROJECT_SETTINGS,
    })),
    adminRequests,
  } as unknown as Pick<MeshFollower, 'store' | 'adminRequests'>;
  render(
    <AppStateContext.Provider value={app}>
      <SidebarOutlineView
        selection={null}
        onSelectionChange={vi.fn()}
        expansionStore={createSidebarExpansionStore(null)}
        mesh={mesh}
      />
    </AppStateContext.Provider>,
  );
  fireEvent.contextMenu(
    screen
      .getAllByRole('treeitem')
      .find((row) => row.getAttribute('data-row-key') === machineKey('m-studio')) as HTMLElement,
    { clientX: 10, clientY: 10 },
  );
  return { machine, adminRequests };
}

describe('SidebarOutlineView Grant… on a refusal (ruling 17)', () => {
  it('given an admin and a not_granted refusal, should confirm the drafted grant, then send it', async () => {
    const { machine, adminRequests } = renderView(true);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Grant…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Allow inventory on Studio?' });
    expect(asked).toHaveTextContent(
      'This signs a new mesh policy that lets this computer run inventory on Studio.',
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
            ops: ['inventory'],
            projects: null,
            expires_at: null,
          },
          admin: null,
        },
      ]);
    });
    await waitFor(() => {
      expect(machine.actionError).toBeNull();
    });
  });

  it('given a computer that is not an admin, should not offer Grant…', () => {
    renderView(false);
    expect(screen.queryByRole('menuitem', { name: 'Grant…' })).toBeNull();
    expect(screen.getByRole('menuitem', { name: 'Dismiss Error' })).toBeVisible();
  });
});
