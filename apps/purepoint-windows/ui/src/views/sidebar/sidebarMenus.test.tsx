// The sidebar's menus and project drag (WIN-7.8): each row's context menu offers exactly the
// entries `SidebarMenuModel` makes, each entry runs its callback behind the Mac's confirmation,
// and dragging a project row reorders it among its siblings.

import { createEvent, fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { makeAgent, makeMachine, makeProject } from '../../model/sidebarFixtures.ts';
import {
  type ProjectSnapshot,
  type SidebarNode,
  checkoutRowKey,
  machineKey,
  rowKey,
  selection as sidebarSelection,
} from '../../model/sidebarItem.ts';
import { contextMenu } from '../../model/sidebarMenu.ts';
import { type WorkspacesByProject, buildSidebarTree } from '../../model/sidebarOutline.ts';
import { adoptingWorkspace, worktreeContainer } from '../../model/workspace.ts';
import { createSidebarExpansionStore } from '../../state/sidebarExpansionStore.ts';
import {
  SidebarOutlineViewController,
  type SidebarOutlineViewControllerProps,
} from './SidebarOutlineViewController.tsx';
import { PROJECT_DRAG_TYPE, projectDropTarget } from './sidebarOutlineViewControllerProjectDrag.ts';

let counter = 0;
function local(name: string, worktrees = 1): ProjectSnapshot {
  counter += 1;
  return makeProject(`/tmp/menus-${name}-${String(counter)}`, {
    worktreeCount: worktrees,
    machineId: null,
    hasLoadedWorktrees: true,
  });
}

function renderOutline(
  props: Partial<SidebarOutlineViewControllerProps> & { projects: ProjectSnapshot[] },
) {
  return render(
    <SidebarOutlineViewController expansionStore={createSidebarExpansionStore(null)} {...props} />,
  );
}

function row(key: string): HTMLElement {
  const found = screen
    .queryAllByRole('treeitem')
    .find((element) => element.getAttribute('data-row-key') === key);
  if (found === undefined) throw new Error(`no row ${key}`);
  return found;
}

/** The project row (a project with no reported ID is keyed by its `ProjectKey`). */
function projectRowKey(project: ProjectSnapshot): string {
  return rowKey('project', project.projectId);
}

/** The project's main checkout row. */
function checkoutKey(project: ProjectSnapshot): string {
  return checkoutRowKey(project.projectId);
}

function worktreeRowKey(project: ProjectSnapshot, worktreeId: string): string {
  return rowKey('worktree', worktreeId, checkoutKey(project));
}

/** Right-click a row; its menu's items as drawn (`---` separators, `(off)` disabled). */
function openMenu(key: string): string[] {
  fireEvent.contextMenu(row(key), { clientX: 20, clientY: 30 });
  const menu = screen.getByRole('menu');
  return Array.from(menu.querySelectorAll('[role="menuitem"], [role="separator"]'), (node) =>
    node.getAttribute('role') === 'separator'
      ? '---'
      : `${node.textContent}${(node as HTMLButtonElement).disabled ? ' (off)' : ''}`,
  );
}

/** What the model says the menu is, in the same form. */
function modelTitles(node: SidebarNode, context = {}): string[] {
  return contextMenu(node, context).map((entry) =>
    entry.type === 'separator' ? '---' : `${entry.title}${entry.isEnabled ? '' : ' (off)'}`,
  );
}

function choose(title: string): void {
  fireEvent.click(screen.getByRole('menuitem', { name: title }));
}

function confirmDialog(name: string, button: string): void {
  const dialog = screen.getByRole('alertdialog', { name });
  fireEvent.click(within(dialog).getByRole('button', { name: button }));
}

describe('sidebar context menus', () => {
  it('given each kind of row, should offer exactly the model’s entries', () => {
    const first = local('first');
    const second = local('second');
    const machine = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      hiddenProjectCount: 2,
      actionError: 'oops',
    });
    const workspace = adoptingWorkspace('agent-wt-0', worktreeContainer('wt-0'));
    const workspacesByProject: WorkspacesByProject = { [first.projectId]: [workspace] };
    const projectGroupIds = () => [first.projectId, second.projectId];
    renderOutline({
      projects: [first, second],
      machines: [machine],
      workspacesByProject,
      menuContext: { projectGroupIds },
    });
    const nodes = buildSidebarTree([first, second], [machine], workspacesByProject);
    const find = (key: string): SidebarNode => {
      const walk = (list: readonly SidebarNode[]): SidebarNode | null => {
        for (const node of list) {
          if (node.rowKey === key) return node;
          const inner = walk(node.children);
          if (inner !== null) return inner;
        }
        return null;
      };
      const node = walk(nodes);
      if (node === null) throw new Error(key);
      return node;
    };

    // The project row orders projects; its checkout carries the project's own actions.
    const projectKey = projectRowKey(first);
    expect(openMenu(projectKey)).toEqual(modelTitles(find(projectKey), { projectGroupIds }));
    expect(openMenu(projectKey)).toEqual(['Move Up (off)', 'Move Down']);
    const checkout = checkoutKey(first);
    expect(openMenu(checkout)).toEqual(modelTitles(find(checkout)));
    expect(openMenu(checkout)).toEqual(['Kill All Agents (1)', '---', 'Remove Project…']);
    const worktreeKey = worktreeRowKey(first, 'wt-0');
    expect(openMenu(worktreeKey)).toEqual(modelTitles(find(worktreeKey)));
    const workspaceKey = row(worktreeKey).nextElementSibling?.getAttribute('data-row-key') ?? '';
    expect(openMenu(workspaceKey)).toEqual(['Rename…', '---', 'Kill Agent']);
    expect(openMenu(machineKey(machine.id))).toEqual(modelTitles(find(machineKey(machine.id))));
    // A section title has no menu.
    fireEvent.contextMenu(row(nodes.find((node) => node.kind === 'sectionHeader')?.rowKey ?? ''));
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('given a workspace row, should rename and kill from its menu', () => {
    const project = local('ws');
    const workspace = adoptingWorkspace('agent-wt-0', worktreeContainer('wt-0'));
    const onRenameAgent = vi.fn();
    const onKillWorkspace = vi.fn();
    renderOutline({
      projects: [project],
      workspacesByProject: { [project.projectId]: [workspace] },
      onRenameAgent,
      onKillWorkspace,
    });
    const key = rowKey('workspace', workspace.id, worktreeRowKey(project, 'wt-0'));
    const workspaceRow = screen
      .getAllByRole('treeitem')
      .find((element) => element.dataset.kind === 'workspace');
    const workspaceKey = workspaceRow?.dataset.rowKey ?? key;

    openMenu(workspaceKey);
    choose('Rename…');
    expect(screen.queryByRole('menu')).toBeNull();
    const field = screen.getByRole('textbox', { name: 'Rename' });
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: 'Renamed' } });
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(onRenameAgent).toHaveBeenCalledWith(project.projectId, 'agent-wt-0', 'Renamed');

    openMenu(workspaceKey);
    choose('Kill Agent');
    expect(onKillWorkspace).toHaveBeenCalledWith(project.projectId, workspace.id);
  });

  it('given a worktree and a project, should ask before each destructive entry', () => {
    const first = local('dest');
    const second = local('other');
    const callbacks = {
      onKillWorktreeAgents: vi.fn(),
      onDeleteWorktree: vi.fn(),
      onKillAllProjectAgents: vi.fn(),
      onRemoveProject: vi.fn(),
      onStepProjectGroup: vi.fn(),
    };
    renderOutline({
      projects: [first, second],
      menuContext: { projectGroupIds: () => [first.projectId, second.projectId] },
      ...callbacks,
    });
    const worktreeKey = worktreeRowKey(first, 'wt-0');

    openMenu(worktreeKey);
    choose('Kill All Agents (1)');
    expect(callbacks.onKillWorktreeAgents).not.toHaveBeenCalled();
    confirmDialog('Kill All Agents in branch-0?', 'Kill All');
    expect(callbacks.onKillWorktreeAgents).toHaveBeenCalledWith(first.projectId, 'wt-0');

    openMenu(worktreeKey);
    choose('Remove Locally Only…');
    confirmDialog('Remove branch-0 locally only?', 'Remove Locally Only');
    expect(callbacks.onDeleteWorktree).toHaveBeenCalledWith(first.projectId, 'wt-0', true);

    openMenu(worktreeKey);
    choose('Remove Locally and From GitHub…');
    confirmDialog('Remove branch-0 locally and from GitHub?', 'Remove Locally and From GitHub');
    expect(callbacks.onDeleteWorktree).toHaveBeenCalledWith(first.projectId, 'wt-0', false);

    openMenu(checkoutKey(first));
    choose('Kill All Agents (1)');
    confirmDialog(`Kill All Agents in ${first.projectRoot.split('/').pop() ?? ''}?`, 'Kill All');
    expect(callbacks.onKillAllProjectAgents).toHaveBeenCalledWith(first.projectId);

    // Move Up and Down move the whole project, by its ID.
    openMenu(projectRowKey(first));
    choose('Move Down');
    const shown = [first.projectId, second.projectId];
    expect(callbacks.onStepProjectGroup).toHaveBeenCalledWith(first.projectId, 1, shown);
    openMenu(projectRowKey(second));
    choose('Move Up');
    expect(callbacks.onStepProjectGroup).toHaveBeenLastCalledWith(second.projectId, -1, shown);

    openMenu(checkoutKey(first));
    choose('Remove Project…');
    confirmDialog(`Remove ${first.projectRoot.split('/').pop() ?? ''}?`, 'Remove');
    expect(callbacks.onRemoveProject).toHaveBeenCalledWith(first.projectId);
  });

  it('given a remote project and its machine, should hide, retry and run the machine entries', () => {
    const remote = {
      ...makeProject('/srv/app', { worktreeCount: 0, hasLoadedWorktrees: true }),
      layoutError: 'Could not save.',
    };
    const machine = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      hiddenProjectCount: 1,
      actionError: 'Failed',
      hasLoadedProjects: true,
      projects: [remote],
    });
    const callbacks = {
      onHideProject: vi.fn(),
      onRetryLayout: vi.fn(),
      onRemoveProject: vi.fn(),
      onDisconnectMachine: vi.fn(),
      onConnectMachine: vi.fn(),
      onShowHiddenProjects: vi.fn(),
      onDismissMachineError: vi.fn(),
      onShowConnectionLog: vi.fn(),
      onRemoveMachine: vi.fn(),
    };
    const view = renderOutline({
      projects: [],
      machines: [machine],
      menuContext: {
        machineName: () => 'studio',
      },
      ...callbacks,
    });
    const remoteKey = checkoutKey(remote);

    expect(openMenu(remoteKey)).toEqual([
      'Retry Layout',
      'Hide on This PC…',
      'Remove from studio…',
    ]);
    choose('Retry Layout');
    expect(callbacks.onRetryLayout).toHaveBeenCalledWith(remote.projectId);
    openMenu(remoteKey);
    choose('Hide on This PC…');
    confirmDialog('Hide app?', 'Hide');
    expect(callbacks.onHideProject).toHaveBeenCalledWith(remote.projectId);

    const key = machineKey(machine.id);
    openMenu(key);
    choose('Show Hidden Projects (1)');
    expect(callbacks.onShowHiddenProjects).toHaveBeenCalledWith(machine.id);
    openMenu(key);
    choose('Dismiss Error');
    expect(callbacks.onDismissMachineError).toHaveBeenCalledWith(machine.id);
    openMenu(key);
    choose('Connection Log…');
    expect(callbacks.onShowConnectionLog).toHaveBeenCalledWith(machine.id);
    // Disconnect keeps the checkouts and their tabs, so it does not ask.
    openMenu(key);
    choose('Disconnect');
    expect(callbacks.onDisconnectMachine).toHaveBeenCalledWith(machine.id);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    openMenu(key);
    choose('Remove Machine…');
    confirmDialog('Remove studio?', 'Remove');
    expect(callbacks.onRemoveMachine).toHaveBeenCalledWith(machine.id);

    view.rerender(
      <SidebarOutlineViewController
        expansionStore={createSidebarExpansionStore(null)}
        projects={[]}
        machines={[{ ...machine, state: { kind: 'disconnected' } }]}
        {...callbacks}
      />,
    );
    openMenu(key);
    choose('Connect');
    expect(callbacks.onConnectMachine).toHaveBeenCalledWith(machine.id);
  });

  it('given the menu key or Shift+F10, should open the selected row’s menu; Escape closes it', () => {
    const project = local('keys');
    renderOutline({
      projects: [project],
      selection: sidebarSelection.project(project.projectId),
    });
    const tree = screen.getByRole('tree');
    fireEvent.keyDown(tree, { key: 'F10', shiftKey: true });
    const menu = screen.getByRole('menu');
    expect(screen.getAllByRole('menuitem')[0]).toHaveFocus();
    fireEvent.keyDown(menu, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(tree).toHaveFocus();
    fireEvent.keyDown(tree, { key: 'ContextMenu' });
    expect(screen.getByRole('menu')).toBeInTheDocument();
    // A press elsewhere closes it.
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole('menu')).toBeNull();
  });
});

describe('project drag', () => {
  function dataTransfer(): DataTransfer {
    const data = new Map<string, string>();
    return {
      get types() {
        return [...data.keys()];
      },
      setData: (type: string, value: string) => {
        data.set(type, value);
      },
      getData: (type: string) => data.get(type) ?? '',
      dropEffect: 'none',
      effectAllowed: 'all',
    } as unknown as DataTransfer;
  }

  it('given a project dropped on another, should move it there among its siblings', () => {
    const a = local('a', 0);
    const b = local('b', 0);
    const c = local('c', 0);
    const onDropProjectGroup = vi.fn();
    renderOutline({ projects: [a, b, c], onDropProjectGroup });
    const transfer = dataTransfer();
    fireEvent.dragStart(row(projectRowKey(c)), { dataTransfer: transfer });
    expect(transfer.getData(PROJECT_DRAG_TYPE)).toBe(c.projectId);
    // jsdom has no DragEvent, so the pointer's height is set on the event by hand: above the
    // (0×0) row is its top half.
    const at = (type: 'dragOver' | 'drop', element: HTMLElement) => {
      const event = createEvent[type](element, { dataTransfer: transfer });
      Object.defineProperty(event, 'clientY', { value: -10 });
      fireEvent(element, event);
    };
    at('dragOver', row(projectRowKey(a)));
    expect(row(projectRowKey(a))).toHaveAttribute('data-drop-position', 'before');
    at('drop', row(projectRowKey(a)));
    expect(onDropProjectGroup).toHaveBeenCalledWith(c.projectId, a.projectId);
    expect(row(projectRowKey(a))).not.toHaveAttribute('data-drop-position');
  });

  it('given drop targets, should land before, after, inside and never past the projects', () => {
    const a = local('ta', 1);
    const b = local('tb', 0);
    const remote = makeProject('/srv/x', { worktreeCount: 0 });
    const machine = makeMachine('m', { projects: [remote] });
    const roots = buildSidebarTree([a, b], [machine], {});
    const [nodeA, nodeB, nodeRemote, header, machineNode] = roots;
    if (!nodeA || !nodeB || !nodeRemote || !header || !machineNode) throw new Error('tree');
    // A remote checkout is a project like any other: projects are not split by computer.
    expect(projectDropTarget(a.projectId, nodeB, 'after', roots)?.drop).toEqual({
      groupId: a.projectId,
      before: remote.projectId,
    });
    expect(projectDropTarget(b.projectId, nodeA, 'before', roots)?.drop).toEqual({
      groupId: b.projectId,
      before: a.projectId,
    });
    // A row inside a project stands for "before that project".
    const worktree = nodeA.children[1];
    if (!worktree) throw new Error('worktree');
    expect(projectDropTarget(b.projectId, worktree, 'after', roots)).toMatchObject({
      rowKey: nodeA.rowKey,
      position: 'before',
      drop: { groupId: b.projectId, before: a.projectId },
    });
    // The Computers title is the end of the projects.
    expect(projectDropTarget(a.projectId, header, 'before', roots)?.drop).toEqual({
      groupId: a.projectId,
      before: null,
    });
    // Where it already is, or a computer row: no drop.
    expect(projectDropTarget(a.projectId, nodeA, 'before', roots)).toBeNull();
    expect(projectDropTarget(a.projectId, machineNode, 'before', roots)).toBeNull();
  });

  it('given an agent row, should not be draggable; a project row is', () => {
    const project = { ...local('drag'), rootAgents: [makeAgent('root')] };
    renderOutline({ projects: [project] });
    expect(row(projectRowKey(project))).toHaveAttribute('draggable', 'true');
    expect(row(checkoutKey(project))).not.toHaveAttribute('draggable');
    expect(row(worktreeRowKey(project, 'wt-0'))).not.toHaveAttribute('draggable');
  });
});

describe('Grant… on a refusal (ruling 17)', () => {
  it('given a machine error an admin can grant past, should offer Grant… and run its callback', () => {
    const machine = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      actionError: 'Not allowed on studio. inventory needs a grant from an admin.',
    });
    const onGrantRefusal = vi.fn();
    renderOutline({
      projects: [],
      machines: [machine],
      menuContext: { meshGrantOffer: (machineId) => machineId === machine.id },
      onGrantRefusal,
    });
    const items = openMenu(machineKey(machine.id));
    expect(items.indexOf('Grant…')).toBe(items.indexOf('Dismiss Error') - 1);
    choose('Grant…');
    expect(onGrantRefusal).toHaveBeenCalledWith(machine.id);
  });

  it('given no grant to offer, should not show Grant…', () => {
    const machine = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      actionError: 'Failed',
    });
    renderOutline({
      projects: [],
      machines: [machine],
      menuContext: { meshGrantOffer: () => false },
    });
    expect(openMenu(machineKey(machine.id))).not.toContain('Grant…');
  });
});
