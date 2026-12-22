import { beforeEach, describe, expect, it } from 'vitest';
import { removeSshMachineStorage } from './sshMachineStorageRemoval.ts';

const SSH = '6f9619ff-8b86-4d01-b42d-00cf4fc964ff';
const MESH = 'm-abcdefghijklmnop';

function stored(key: string): unknown {
  const raw = localStorage.getItem(key);
  return raw === null ? null : (JSON.parse(raw) as unknown);
}

function store(key: string, value: unknown): void {
  localStorage.setItem(key, JSON.stringify(value));
}

describe('removeSshMachineStorage', () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it('given what SSH and mesh machines saved, should delete only what names an SSH machine', () => {
    store('PurePointDisconnectedMachines', [SSH, MESH]);
    store(`PurePointHiddenRemoteProjects.${SSH}`, ['/a']);
    store(`PurePointHiddenRemoteProjects.${MESH}`, ['/b']);
    store('purepoint.machineCheckouts', {
      version: 1,
      machines: { [SSH]: { checkouts: [] }, [MESH]: { checkouts: [] } },
    });
    const kept = [
      `computer:${MESH}`,
      `checkout:machine%3A${MESH}%3A%2Fa/worktree:wt-0`,
      'machine:local/project:%2Fa',
      // A folder named like an ID is not a machine.
      `checkout:%2Fsrc%2F${SSH}`,
    ];
    const rows = [
      `computer:${SSH}`,
      `checkout:machine%3A${SSH}%3A%2Fa/worktree:wt-0`,
      `machine:${SSH}/project:%2Fa`,
      ...kept,
    ];
    store('purepoint.sidebarExpansion.v1', rows);
    store('purepoint.sidebarExpansion.v1.machineFirst', rows);
    store('purepoint.sidebarExpansion.v1.migrated', [
      `project:p-a\u001fmachine:${MESH}/project:%2Fa`,
      `project:p-a\u001fmachine:${SSH}/project:%2Fa`,
    ]);
    store('purepoint.worktreeSelection.v1', {
      projectId: `machine:${SSH}:/a`,
      worktreeId: 'wt-0',
    });
    store('purepoint.workspaceSelection.v1', { activeWorkspaceId: 'ws-1' });
    store('PurePointOpenProjects', ['/local']);

    removeSshMachineStorage(localStorage);
    removeSshMachineStorage(localStorage);

    expect(stored('PurePointDisconnectedMachines')).toEqual([MESH]);
    expect(stored(`PurePointHiddenRemoteProjects.${SSH}`)).toBeNull();
    expect(stored(`PurePointHiddenRemoteProjects.${MESH}`)).toEqual(['/b']);
    expect(stored('purepoint.machineCheckouts')).toEqual({
      version: 1,
      machines: { [MESH]: { checkouts: [] } },
    });
    expect(stored('purepoint.sidebarExpansion.v1')).toEqual(kept);
    expect(stored('purepoint.sidebarExpansion.v1.machineFirst')).toEqual(kept);
    expect(stored('purepoint.sidebarExpansion.v1.migrated')).toEqual([
      `project:p-a\u001fmachine:${MESH}/project:%2Fa`,
    ]);
    expect(stored('purepoint.worktreeSelection.v1')).toBeNull();
    expect(stored('purepoint.workspaceSelection.v1')).toEqual({ activeWorkspaceId: 'ws-1' });
    expect(stored('PurePointOpenProjects')).toEqual(['/local']);
  });

  it('given a workspace selected on an SSH machine, should forget the selection', () => {
    store('purepoint.workspaceSelection.v1', { activeWorkspaceId: `machine:${SSH}:/a:root` });
    removeSshMachineStorage(localStorage);
    expect(stored('purepoint.workspaceSelection.v1')).toBeNull();
  });

  it('given values it cannot read, or no storage, should leave them and not throw', () => {
    localStorage.setItem('PurePointDisconnectedMachines', '{not json');
    store('purepoint.machineCheckouts', []);
    removeSshMachineStorage(localStorage);
    removeSshMachineStorage(null);
    expect(localStorage.getItem('PurePointDisconnectedMachines')).toBe('{not json');
    expect(stored('purepoint.machineCheckouts')).toEqual([]);
  });
});
