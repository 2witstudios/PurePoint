import { describe, expect, it } from 'vitest';
import { adoptingWorkspace, worktreeContainer } from './workspace.ts';
import {
  computerRows,
  makeMachine,
  makeProject,
  projectRow,
  projectRows,
} from './sidebarFixtures.ts';
import { ONLINE } from './projectGroup.ts';
import type { SidebarNode } from './sidebarItem.ts';
import { buildSidebarTree, projectDrop } from './sidebarOutline.ts';
import {
  SIDEBAR_DEVICE,
  contextMenu,
  sidebarConfirmation,
  type SidebarMenuContext,
  type SidebarMenuEntry,
  worktreeConversionNotice,
} from './sidebarMenu.ts';

// The sidebar's menus and confirmations. (Port of SidebarMenuModelTests.swift; the Mac's
// "This Mac" is "This PC" here.)

/** A machine's project offers hiding on this device and removing from the machine. */
const hideTitle = `Hide on This ${SIDEBAR_DEVICE}…`;
const remoteProjectActions = [hideTitle, 'Remove from Machine…'];

function titles(entries: readonly SidebarMenuEntry[]): string[] {
  return entries.map((entry) => (entry.type === 'action' ? entry.title : '-'));
}

function row(node: SidebarNode | undefined): SidebarNode {
  if (node === undefined) throw new Error('missing row');
  return node;
}

describe('SidebarMenuModelTests', () => {
  // MARK: - Menus

  it('givenEachRowTypeShouldOfferTheMacContextMenu', () => {
    const project = makeProject('/tmp/menus', { worktreeCount: 1 });
    const single = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const machine = makeMachine('m');
    const nodes = buildSidebarTree([project], [machine], { [project.projectId]: [single] });
    const groupRow = row(projectRows(nodes)[0]);
    const worktreeRow = row(groupRow.children[0]);

    // The project row is its main checkout, and orders projects when there is more than one.
    expect(titles(contextMenu(groupRow))).toEqual([
      'Kill All Agents (1)',
      '-',
      ...remoteProjectActions,
    ]);
    expect(
      titles(contextMenu(groupRow, { projectGroupIds: () => [project.projectId, 'other'] })),
    ).toEqual(['Kill All Agents (1)', '-', ...remoteProjectActions, '-', 'Move Up', 'Move Down']);
    expect(titles(contextMenu(worktreeRow))).toEqual([
      'Kill All Agents (1)',
      '-',
      'Remove Locally Only…',
      'Remove Locally and From GitHub…',
    ]);
    expect(titles(contextMenu(row(worktreeRow.children[0])))).toEqual([
      'Rename…',
      '-',
      'Kill Agent',
    ]);
    // The computer leads, by name; disconnected, it offers to connect.
    expect(nodes.map((node) => node.kind)).toEqual([
      'section',
      'computer',
      'section',
      'projectGroup',
    ]);
    expect(titles(contextMenu(row(computerRows(nodes)[0])))).toEqual(['Connect m']);
  });

  describe('a machine row in a mesh', () => {
    const connected = { kind: 'connected', daemon: { kind: 'running' } } as const;
    const machineRow = (overrides: Parameters<typeof makeMachine>[1]) =>
      row(computerRows(buildSidebarTree([], [makeMachine('studio', overrides)], {}))[0]);
    const inMesh = (byAdmin: boolean): SidebarMenuContext => ({
      meshMember: (machineId) => ({ id: machineId ?? 'm-this', name: 'studio', byAdmin }),
    });

    it('given an admin, should offer Rename… and, apart and destructive, Remove from mesh…', () => {
      const node = machineRow({ state: connected });
      const memberId = node.location?.machineId;
      expect(contextMenu(node, inMesh(true))).toEqual([
        {
          type: 'action',
          title: 'Rename…',
          action: { kind: 'renameMachine', memberId, name: 'studio' },
          isEnabled: true,
        },
        { type: 'separator' },
        {
          type: 'action',
          title: 'Remove from mesh…',
          action: { kind: 'removeMachine', memberId, name: 'studio' },
          isEnabled: true,
          isDestructive: true,
        },
      ]);
    });

    it('given it is offline or disconnected, should offer both, after Connect', () => {
      const offline = contextMenu(
        machineRow({ state: { kind: 'offline', reason: 'no route' } }),
        inMesh(true),
      );
      expect(titles(offline)).toEqual(['Rename…', '-', 'Remove from mesh…']);
      const disconnected = contextMenu(
        machineRow({ state: { kind: 'disconnected' } }),
        inMesh(true),
      );
      expect(titles(disconnected)).toEqual([
        'Connect studio',
        '-',
        'Rename…',
        '-',
        'Remove from mesh…',
      ]);
      for (const entry of [...offline, ...disconnected]) {
        if (entry.type === 'action') expect(entry.isEnabled).toBe(true);
      }
    });

    it('given this PC is not an admin, should disable both and say why', () => {
      const entries = contextMenu(machineRow({ state: connected }), inMesh(false)).filter(
        (entry) => entry.type === 'action',
      );
      expect(entries.map((entry) => entry.title)).toEqual(['Rename…', 'Remove from mesh…']);
      for (const entry of entries) {
        expect(entry.isEnabled).toBe(false);
        expect(entry.tooltip).toBe(
          'Only a mesh admin can rename or remove machines. You can make this PC an admin in Settings › Machines & devices.',
        );
      }
    });

    it('given this PC, should offer only Rename…', () => {
      const entries = contextMenu(machineRow({ isLocal: true, state: connected }), inMesh(true));
      expect(titles(entries)).toEqual(['Rename…']);
    });

    it('given no mesh, should offer neither', () => {
      const none: SidebarMenuContext = { meshMember: () => null };
      expect(contextMenu(machineRow({ state: connected }), none)).toEqual([]);
      expect(contextMenu(machineRow({ isLocal: true, state: connected }), none)).toEqual([]);
    });
  });

  it('givenDeadAgentsShouldOfferOnlyTheDestructiveRowActions', () => {
    const project = makeProject('/tmp/dead', { worktreeCount: 1, status: 'broken' });
    const nodes = buildSidebarTree([project], [], {});
    expect(titles(contextMenu(row(nodes[1])))).toEqual(remoteProjectActions);
    expect(titles(contextMenu(row(nodes[1]?.children[0])))).toEqual([
      'Remove Locally Only…',
      'Remove Locally and From GitHub…',
    ]);
  });

  it('givenAProjectDropShouldMoveItOnlyAmongTheProjects', () => {
    const a = makeProject('/tmp/a');
    const b = makeProject('/tmp/b');
    const c = makeProject('/tmp/c');
    const machine = makeMachine('m');
    const roots = buildSidebarTree([a, b, c], [machine], {});
    // Projects without a project ID are grouped by their legacy key.
    const drop = (id: string, parent: SidebarNode | null, index: number) => {
      const result = projectDrop(id, parent, index, roots);
      return result === null ? null : `${result.groupId}>${result.before ?? 'end'}`;
    };

    // Machines, the machine row and Projects lead; dropping before the first project moves to the
    // top, past the last to the end.
    expect(drop(c.projectId, null, 3)).toBe(`${c.projectId}>${a.projectId}`);
    expect(drop(a.projectId, null, 6)).toBe(`${a.projectId}>end`);
    expect(drop(a.projectId, null, 5)).toBe(`${a.projectId}>${c.projectId}`);
    // Above the Projects heading, its own place, below the projects, or inside any row: no move.
    expect(drop(c.projectId, null, 2)).toBeNull();
    expect(drop(c.projectId, null, 0)).toBeNull();
    expect(drop(a.projectId, null, 3)).toBeNull();
    expect(drop(a.projectId, null, 4)).toBeNull();
    expect(drop(a.projectId, null, 7)).toBeNull();
    expect(drop(a.projectId, row(roots[4]), 0)).toBeNull();
    expect(drop(a.projectId, row(roots[3]), 0)).toBeNull();
  });

  // Not in the Swift suite: the entries carry descriptors naming their targets (WIN-7.8 wiring).
  it('givenAMenuEntryShouldNameWhatItActsOn', () => {
    const project = makeProject('/tmp/targets', { worktreeCount: 1 });
    const single = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const nodes = buildSidebarTree([project], [], { [project.projectId]: [single] });
    const worktreeRow = row(nodes[1]?.children[0]);

    expect(contextMenu(row(worktreeRow.children[0]))[2]).toEqual({
      type: 'action',
      title: 'Kill Agent',
      action: { kind: 'killWorkspace', workspaceId: single.id, agentIds: ['agent-0'] },
      isEnabled: true,
    });
    expect(contextMenu(worktreeRow)[2]).toMatchObject({
      action: {
        kind: 'deleteWorktree',
        projectId: project.projectId,
        worktreeId: 'wt-0',
        localOnly: true,
      },
    });
    expect(
      contextMenu(row(nodes[1]), { projectGroupIds: () => [project.projectId, 'other'] }),
    ).toContainEqual({
      type: 'action',
      title: 'Move Up',
      action: { kind: 'moveProjectUp', groupId: project.projectId },
      isEnabled: false,
    });
  });

  // MARK: - Confirmations

  it('givenDestructiveActionsShouldAskWithTheMacWording', () => {
    const project = makeProject('/tmp/confirm', { worktreeCount: 1 });
    const worktree = project.worktrees[0];
    if (worktree === undefined) throw new Error('no worktree');

    expect(sidebarConfirmation.deleteWorktree(worktree, true)).toEqual({
      title: 'Remove branch-0 locally only?',
      message:
        'This will stop 1 running agent. The worktree directory and local branch will be deleted. Unsaved changes and local-only commits may be lost. The GitHub branch will be kept.',
      confirmTitle: 'Remove Locally Only',
    });
    expect(sidebarConfirmation.deleteWorktree(worktree, false).confirmTitle).toBe(
      'Remove Locally and From GitHub',
    );
    expect(sidebarConfirmation.killWorktreeAgents(worktree).confirmTitle).toBe('Kill All');
    expect(sidebarConfirmation.closeWorkspace(3).message).toBe(
      'This will kill 3 agents across its panes.',
    );
    // Hiding changes nothing on the machine.
    expect(
      sidebarConfirmation
        .hideProject(project)
        .message.endsWith('Nothing on the remote machine is changed.'),
    ).toBe(true);
    // Removing does, for every device, but keeps the files and suspends running agents.
    expect(sidebarConfirmation.removeProject(project)).toEqual({
      title: 'Remove confirm from Machine?',
      message:
        'It disappears from PurePoint on Machine and every device connected to it.' +
        ' Its 1 running agent is suspended and can be resumed once the project is added again.' +
        ' Sessions that cannot be resumed are stopped. The checkout, Git data and .pu/ are kept.',
      confirmTitle: 'Remove',
    });
  });
});

describe('mesh grant greying in the menus (C43 "Before acting")', () => {
  const gate = { title: 'Not allowed on studio', message: 'kill needs a grant from an admin.' };

  it('given a mesh computer whose grants lack an op, should disable its entries and say why', () => {
    const project = makeProject('/tmp/menus-mesh', { worktreeCount: 1 });
    const machineId = 'm-studio';
    const checkoutRow = projectRow(project, { machineId, name: 'studio', health: ONLINE });
    const asked: [string, string, string | null][] = [];
    const entries = contextMenu(checkoutRow, {
      meshActionGate: (id, action, projectKey) => {
        asked.push([id, action, projectKey]);
        return action === 'killAgent' ? gate : null;
      },
    });
    const kill = entries.find((entry) => entry.type === 'action' && entry.title.startsWith('Kill'));
    expect(kill).toMatchObject({
      isEnabled: false,
      tooltip: 'Not allowed on studio. kill needs a grant from an admin.',
    });
    const remove = entries.find(
      (entry) => entry.type === 'action' && entry.title.startsWith('Remove from'),
    );
    expect(remove).toMatchObject({ isEnabled: true });
    expect(remove).not.toHaveProperty('tooltip');
    expect(asked).toContainEqual([machineId, 'killAgent', project.projectId]);
    expect(asked).toContainEqual([machineId, 'removeProject', project.projectId]);
    // Hiding is this device's choice: never asked.
    expect(asked.map(([, action]) => action)).not.toContain('hideProject');
  });

  it('given no gate (grants not known), should leave every entry as it was', () => {
    const project = makeProject('/tmp/menus-no-gate', { worktreeCount: 1 });
    const single = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const nodes = buildSidebarTree([project], [makeMachine('m')], {
      [project.projectId]: [single],
    });
    const checkoutRow = row(projectRows(nodes)[0]);
    expect(contextMenu(checkoutRow, { meshActionGate: () => null })).toEqual(
      contextMenu(checkoutRow),
    );
  });

  it('given Open at a mesh computer, should ask about cloning on that computer, not the project’s', () => {
    const project = makeProject('/tmp/menus-openat', { worktreeCount: 1, machineId: null });
    const nodes = buildSidebarTree([project], [], {});
    const groupRow = row(nodes[1]);
    const asked: [string, string, string | null][] = [];
    const entries = contextMenu(groupRow, {
      openAtTargets: () => [{ machineId: 'm-studio', name: 'studio' }],
      meshActionGate: (id, action, projectKey) => {
        asked.push([id, action, projectKey]);
        return {
          title: 'Not allowed on studio',
          message: 'clone_project needs a grant from an admin.',
        };
      },
    });
    expect(asked).toEqual([['m-studio', 'cloneProject', null]]);
    expect(
      entries.find((entry) => entry.type === 'action' && entry.title.startsWith('Open at')),
    ).toMatchObject({ title: 'Open at studio…', isEnabled: false });
  });
});

describe('Convert… for a project whose worktree manifest predates the current format', () => {
  const studio = { machineName: () => 'studio' };

  function checkout(project: ReturnType<typeof makeProject>): SidebarNode {
    return row(buildSidebarTree([project], [], {})[1]);
  }

  it('given a project needing migration, should offer Convert… first, and only then', () => {
    const project = makeProject('/tmp/convert', { machineId: null, hasLoadedWorktrees: true });
    expect(titles(contextMenu(checkout(project)))).not.toContain('Convert…');
    const legacy = { ...project, worktreeMigrationRequired: true };
    expect(titles(contextMenu(checkout(legacy)))).toEqual(['Convert…', '-', 'Remove Project…']);
  });

  it('given a mesh computer, should gate Convert… on the projects grant', () => {
    const project = { ...makeProject('/srv/convert'), worktreeMigrationRequired: true };
    const remote = projectRow(project, { machineId: 'm-studio', name: 'studio', health: ONLINE });
    const entries = contextMenu(remote, {
      meshActionGate: (_id, action) =>
        action === 'addProject' ? { title: 'Not allowed on studio', message: 'No.' } : null,
    });
    expect(entries[0]).toMatchObject({
      title: 'Convert…',
      isEnabled: false,
      tooltip: 'Not allowed on studio. No.',
    });
  });

  it('should say how many worktrees convert, where, and where the backup is', () => {
    const local = makeProject('/tmp/app', { machineId: null });
    const remote = makeProject('/srv/app');
    const backup = '/tmp/app/.pu/manifest.v1.json';
    expect(
      sidebarConfirmation.convertWorktrees(remote, { worktreeCount: 2, backup }, studio),
    ).toEqual({
      title: 'Convert worktrees for app?',
      message:
        'PurePoint will convert 2 worktrees on studio to the current format. ' +
        `The original manifest is kept as a backup at ${backup}.`,
      confirmTitle: 'Convert',
    });
    expect(sidebarConfirmation.convertWorktrees(local, { worktreeCount: 1, backup }).message).toBe(
      `PurePoint will convert 1 worktree on this ${SIDEBAR_DEVICE} to the current format. ` +
        `The original manifest is kept as a backup at ${backup}.`,
    );
    expect(
      sidebarConfirmation.convertWorktrees(remote, { worktreeCount: 0, backup: null }, studio)
        .message,
    ).toBe("PurePoint will convert this project's manifest on studio to the current format.");
  });

  it('should tell the user to relaunch only when agents were waiting to be recovered', () => {
    const local = makeProject('/tmp/app', { machineId: null });
    const remote = makeProject('/srv/app');
    expect(worktreeConversionNotice(local, false)).toBeNull();
    expect(worktreeConversionNotice(local, true)).toBe(
      'app converted. Some agents in this project were waiting to be recovered. ' +
        'Relaunch PurePoint once to recover them.',
    );
    expect(worktreeConversionNotice(remote, true, studio)).toBe(
      'app converted. Some agents in this project were waiting to be recovered. ' +
        'Relaunch PurePoint on studio once to recover them.',
    );
  });
});
