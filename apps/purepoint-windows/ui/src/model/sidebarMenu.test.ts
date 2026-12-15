import { describe, expect, it } from 'vitest';
import { adoptingWorkspace, worktreeContainer } from './workspace.ts';
import { makeMachine, makeProject } from './sidebarFixtures.ts';
import { ONLINE } from './projectGroup.ts';
import type { SidebarNode } from './sidebarItem.ts';
import { buildSidebarTree, projectDrop } from './sidebarOutline.ts';
import {
  SIDEBAR_DEVICE,
  contextMenu,
  machineAccessibilityActions,
  sidebarConfirmation,
  type SidebarMenuEntry,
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
    const groupRow = row(nodes[0]);
    const checkoutRow = row(groupRow.children[0]);
    const worktreeRow = row(groupRow.children[1]);

    // The project row only orders projects, and only when there is more than one.
    expect(titles(contextMenu(groupRow))).toEqual([]);
    expect(
      titles(contextMenu(groupRow, { projectGroupIds: () => [project.projectId, 'other'] })),
    ).toEqual(['Move Up', 'Move Down']);
    expect(titles(contextMenu(checkoutRow))).toEqual([
      'Kill All Agents (1)',
      '-',
      ...remoteProjectActions,
    ]);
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
    expect(contextMenu(row(nodes[1]))).toEqual([]);
    expect(titles(contextMenu(row(nodes[2])))).toEqual([
      'Connect',
      'Connection Log…',
      '-',
      'Remove Machine…',
    ]);

    // `machine.actionError = "ssh failed"`: a new snapshot, so a rebuilt tree.
    const failed = { ...machine, actionError: 'ssh failed' };
    const rebuilt = buildSidebarTree([project], [failed], { [project.projectId]: [single] });
    expect(titles(contextMenu(row(rebuilt[2])))).toEqual([
      'Connect',
      'Dismiss Error',
      'Connection Log…',
      '-',
      'Remove Machine…',
    ]);
    expect(machineAccessibilityActions(failed).map((action) => action.name)).toEqual([
      'Connect',
      'Dismiss Error',
      'Connection Log',
      'Remove Machine',
    ]);

    // A mesh computer leaves with the roster: nothing to remove here (C41).
    const mesh = { ...machine, isMesh: true };
    const meshTree = buildSidebarTree([project], [mesh], { [project.projectId]: [single] });
    expect(titles(contextMenu(row(meshTree[2])))).toEqual(['Connect', 'Connection Log…']);
    expect(machineAccessibilityActions(mesh).map((action) => action.name)).toEqual([
      'Connect',
      'Connection Log',
    ]);
  });

  it('givenDeadAgentsShouldOfferOnlyTheDestructiveRowActions', () => {
    const project = makeProject('/tmp/dead', { worktreeCount: 1, status: 'broken' });
    const nodes = buildSidebarTree([project], [], {});
    expect(titles(contextMenu(row(nodes[0]?.children[0])))).toEqual(remoteProjectActions);
    expect(titles(contextMenu(row(nodes[0]?.children[1])))).toEqual([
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

    // Dropping before the first row moves to the top; past the last project moves to the end.
    expect(drop(c.projectId, null, 0)).toBe(`${c.projectId}>${a.projectId}`);
    expect(drop(a.projectId, null, 3)).toBe(`${a.projectId}>end`);
    expect(drop(a.projectId, null, 2)).toBe(`${a.projectId}>${c.projectId}`);
    // Its own place, below the projects, or inside any row: no move.
    expect(drop(a.projectId, null, 0)).toBeNull();
    expect(drop(a.projectId, null, 1)).toBeNull();
    expect(drop(a.projectId, null, 4)).toBeNull();
    expect(drop(a.projectId, row(roots[4]), 0)).toBeNull();
    expect(drop(a.projectId, row(roots[1]), 0)).toBeNull();
  });

  // Not in the Swift suite: the entries carry descriptors naming their targets (WIN-7.8 wiring).
  it('givenAMenuEntryShouldNameWhatItActsOn', () => {
    const project = makeProject('/tmp/targets', { worktreeCount: 1 });
    const single = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const nodes = buildSidebarTree([project], [], { [project.projectId]: [single] });
    const worktreeRow = row(nodes[0]?.children[1]);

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
      contextMenu(row(nodes[0]), { projectGroupIds: () => [project.projectId, 'other'] }),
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
    const single = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const machine = makeMachine('m');
    const nodes = buildSidebarTree([project], [machine], { [project.projectId]: [single] });
    const machineId = 'm-studio';
    const checkoutRow = {
      ...row(row(nodes[0]).children[0]),
      location: { machineId, name: 'studio', health: ONLINE },
    };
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

  it('given no gate (an SSH machine, or grants not known), should leave every entry as it was', () => {
    const project = makeProject('/tmp/menus-ssh', { worktreeCount: 1 });
    const single = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const nodes = buildSidebarTree([project], [makeMachine('m')], {
      [project.projectId]: [single],
    });
    const checkoutRow = row(row(nodes[0]).children[0]);
    expect(contextMenu(checkoutRow, { meshActionGate: () => null })).toEqual(
      contextMenu(checkoutRow),
    );
  });

  it('given Open at a mesh computer, should ask about cloning on that computer, not the project’s', () => {
    const project = makeProject('/tmp/menus-openat', { worktreeCount: 1, machineId: null });
    const nodes = buildSidebarTree([project], [], {});
    const groupRow = row(nodes[0]);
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
    expect(entries[0]).toMatchObject({ title: 'Open at studio…', isEnabled: false });
  });
});
