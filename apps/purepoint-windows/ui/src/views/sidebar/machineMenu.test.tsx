// Rename… and Remove from mesh… on a machine's row, down to what this PC's daemon is asked: the
// dialogs are the ones of Settings › Machines & devices (MemberAdminSheet).
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { MachineConnectionState } from '../../model/sidebarItem.ts';
import type { Response } from '../../protocol';
import type { MachineState } from '../../state/appState.ts';
import { meshFollower, rosterReply } from '../../test/meshDaemon.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { useMachineSheets } from './machineSheets.ts';
import { SidebarView } from './SidebarView.tsx';

function studio(state: MachineConnectionState): MachineState {
  return {
    machine: { id: 'm-studio', name: 'studio' },
    projects: [],
    snapshot: () => ({
      id: 'm-studio',
      name: 'studio',
      state,
      statusText: '',
      actionError: null,
      hiddenProjectCount: 0,
      hiddenCountRevision: 0,
      hasLoadedProjects: true,
      projects: [],
    }),
  } as unknown as MachineState;
}

const ok = { type: 'ok' } as Response;
const refused = (code: string, message: string) => ({ type: 'error', code, message }) as Response;

async function renderSidebar(
  mesh: ReturnType<typeof meshFollower>,
  state: MachineConnectionState = { kind: 'offline', reason: 'no route' },
) {
  const app = makeTestApp(null, mesh.follower);
  app.store.setState({ machines: [studio(state)] });
  await mesh.follower.refreshRoster();
  render(
    <AppStateContext.Provider value={app}>
      <SidebarView selection={null} onSelectionChange={() => undefined} />
    </AppStateContext.Provider>,
  );
  return app;
}

function openMenu(name: string): HTMLElement {
  fireEvent.contextMenu(screen.getByTestId(`sidebar-row-computer-${name}`));
  return screen.getByRole('menu');
}

function choose(name: string, item: string): void {
  fireEvent.click(within(openMenu(name)).getByRole('menuitem', { name: item }));
}

afterEach(() => {
  act(() => {
    useMachineSheets.getState().openMember(null);
  });
});

describe('a machine row’s Rename… and Remove from mesh…', () => {
  it('given an offline machine, should rename it, and show a refusal in the dialog', async () => {
    const mesh = meshFollower(rosterReply(), (request) =>
      Promise.resolve(
        request.type === 'mesh_rename' && request.name === 'attic2'
          ? refused('MESH', 'the name is taken by attic2')
          : ok,
      ),
    );
    await renderSidebar(mesh);
    choose('studio', 'Rename…');
    const dialog = screen.getByRole('dialog', { name: 'Rename studio' });
    const rename = (name: string) => {
      fireEvent.change(within(dialog).getByRole('textbox'), { target: { value: name } });
      fireEvent.click(within(dialog).getByRole('button', { name: 'Rename' }));
    };
    rename('attic2');
    expect(await within(dialog).findByText(/taken by attic2/)).toBeVisible();
    rename('studio-pc');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(mesh.request).toHaveBeenLastCalledWith({
      type: 'mesh_rename',
      member: 'm-studio',
      name: 'studio-pc',
    });
  });

  it('given this PC, should offer only Rename…, and show its new name at once', async () => {
    let name = 'laptop';
    const mesh = meshFollower(rosterReply(), (request) => {
      if (request.type === 'mesh_rename') name = request.name;
      return Promise.resolve(ok);
    });
    mesh.status.mockImplementation(() =>
      Promise.resolve(
        JSON.parse(JSON.stringify(rosterReply()).replace('"laptop"', `"${name}"`)) as Response,
      ),
    );
    await renderSidebar(mesh);
    const items = within(openMenu('laptop')).getAllByRole('menuitem');
    expect(items.map((item) => item.textContent)).toEqual(['Rename…']);
    fireEvent.click(items[0] as HTMLElement);
    fireEvent.change(screen.getByRole('textbox'), { target: { value: 'desk' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    expect(await screen.findByTestId('sidebar-row-computer-desk')).toBeInTheDocument();
  });

  it('given an admin machine, should ask, then ask for the recovery key to remove it', async () => {
    const mesh = meshFollower(rosterReply(), (request) =>
      Promise.resolve(
        request.type === 'mesh_revoke' && request.recovery_key == null
          ? refused('RECOVERY_KEY_NEEDED', 'needs the recovery key')
          : ok,
      ),
    );
    await renderSidebar(mesh, { kind: 'disconnected' });
    choose('studio', 'Remove from mesh…');
    const asked = screen.getByRole('alertdialog', { name: 'Remove studio from the mesh?' });
    expect(mesh.request).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole('button', { name: 'Remove' }));
    const paper = await screen.findByRole('dialog', {
      name: 'Enter the recovery key to remove studio',
    });
    fireEvent.change(within(paper).getByLabelText('Recovery key'), { target: { value: 'paper' } });
    fireEvent.click(within(paper).getByRole('button', { name: 'Remove' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenLastCalledWith({
        type: 'mesh_revoke',
        member: 'm-studio',
        recovery_key: 'paper',
      });
    });
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('given a removal that fails, should say so', async () => {
    const mesh = meshFollower(rosterReply(), () =>
      Promise.resolve(refused('MESH', 'could not sign the policy')),
    );
    const app = await renderSidebar(mesh);
    choose('studio', 'Remove from mesh…');
    fireEvent.click(screen.getByRole('button', { name: 'Remove' }));
    await waitFor(() => {
      expect(app.store.getState().toast).toBe('could not sign the policy');
    });
  });

  it('given this PC is not an admin, should disable both, say why, and still close on Escape', async () => {
    await renderSidebar(meshFollower(rosterReply({ admin: false })));
    const menu = openMenu('studio');
    for (const item of within(menu).getAllByRole('menuitem')) {
      expect(item).toBeDisabled();
      expect(item).toHaveAccessibleDescription(
        /^Only a mesh admin can rename or remove machines\./,
      );
    }
    expect(menu).toHaveFocus();
    fireEvent.keyDown(menu, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('given no mesh, should open no menu', async () => {
    await renderSidebar(meshFollower());
    fireEvent.contextMenu(screen.getByTestId('sidebar-row-computer-studio'));
    expect(screen.queryByRole('menu')).toBeNull();
  });
});
