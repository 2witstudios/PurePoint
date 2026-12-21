// Port of apps/purepoint-macos/purepoint-macosTests/SidebarOutlineViewControllerTests.swift
// (WIN-7.2), platform-neutral cases, against the rendered outline; then the Windows outline's own
// behaviour (selection, keyboard, rename, delete, windowing, the footer and the shell).
//
// Swift drives `NSOutlineView.collapseItem`/`expandItem`; here a row is closed or opened through
// its disclosure button, as the user would. `controller.projectNodes` reads become the rows on
// screen, and `isItemExpanded` reads `aria-expanded`.

import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import {
  makeAgent,
  makeMachine,
  makeProject,
  MemoryStorage,
  projectRow,
  sidebarSignalAgent,
} from '../../model/sidebarFixtures.ts';
import {
  type ProjectSnapshot,
  type SidebarNode,
  type SidebarSelection,
  checkoutRowKey,
  rowKey,
  selection as sidebarSelection,
} from '../../model/sidebarItem.ts';
import type { WorkspacesByProject } from '../../model/sidebarOutline.ts';
import {
  adoptingWorkspace,
  agentContent,
  PROJECT_ROOT,
  splitPane,
  worktreeContainer,
} from '../../model/workspace.ts';
import { makeWorktreeModel } from '../../model/workspaceModel.ts';
import { createSidebarExpansionStore } from '../../state/sidebarExpansionStore.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { DetailView } from '../detail/DetailView.tsx';
import { ContentView } from '../shell/ContentView.tsx';
import { makeTestApp } from '../shell/testApp.ts';
import type { MachineState } from '../../state/appState.ts';
import { SidebarFooter } from './SidebarFooter.tsx';
import {
  SIDEBAR_ROW_HEIGHT,
  SidebarOutlineViewController,
  type SidebarOutlineViewControllerProps,
  sidebarKeyCommand,
  visibleRows,
} from './SidebarOutlineViewController.tsx';
import { SidebarView, locationFilterOptions } from './SidebarView.tsx';
import { createSidebarLocationFilterStore } from '../../state/sidebarLocationFilterStore.ts';

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));

// MARK: - Helpers

let rootCounter = 0;
function uniqueRoot(name: string): string {
  rootCounter += 1;
  return `/tmp/sidebar-${name}-${String(rootCounter)}`;
}

/** Swift `makeSidebarProject(root:worktreeCount:)`: a local project with `wt-<i>` worktrees. */
function makeSidebarProject(
  root: string,
  worktreeCount: number,
  extra: Partial<ProjectSnapshot> = {},
): ProjectSnapshot {
  return { ...makeProject(root, { worktreeCount, machineId: null }), ...extra };
}

/** Swift `makeSidebarWorktree(_:branch:)`. */
function makeSidebarWorktree(id: string, branch = `branch-${id}`) {
  return makeWorktreeModel({
    id,
    name: id,
    path: `/tmp/wt-${id}`,
    branch,
    status: 'active',
    agents: [makeAgent(`agent-${id}`)],
  });
}

function worktreeWorkspaces(project: ProjectSnapshot): WorkspacesByProject {
  return {
    [project.projectId]: project.worktrees.flatMap((worktree) =>
      worktree.agents.map((agent) => adoptingWorkspace(agent.id, worktreeContainer(worktree.id))),
    ),
  };
}

/** The project row: projects without a reported project ID are keyed by their `ProjectKey`. */
function projectKey(project: ProjectSnapshot): string {
  return rowKey('project', project.projectId);
}

/** The key its worktree rows hang under: the project's checkout. */
function checkoutKey(project: ProjectSnapshot): string {
  return checkoutRowKey(project.projectId);
}

function worktreeKey(project: ProjectSnapshot, worktreeId: string): string {
  return rowKey('worktree', worktreeId, checkoutKey(project));
}

/** A project's row with its rows under it, as the model builds them. */
function projectNode(project: ProjectSnapshot) {
  return projectRow(project);
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole('treeitem');
}

function rowFor(key: string): HTMLElement | null {
  return rows().find((row) => row.getAttribute('data-row-key') === key) ?? null;
}

function requireRow(key: string): HTMLElement {
  const row = rowFor(key);
  if (row === null) throw new Error(`no row ${key}`);
  return row;
}

function isExpanded(key: string): boolean {
  return requireRow(key).getAttribute('aria-expanded') === 'true';
}

/** Close or open a row through its disclosure button. */
function toggle(key: string): void {
  const row = requireRow(key);
  fireEvent.click(within(row).getByRole('button', { name: /^(Collapse|Expand)$/ }));
}

function tree(): HTMLElement {
  return screen.getByRole('tree');
}

function renderOutline(props: SidebarOutlineViewControllerProps) {
  const view = render(<SidebarOutlineViewController {...props} />);
  return {
    ...view,
    update: (next: Partial<SidebarOutlineViewControllerProps>) => {
      props = { ...props, ...next };
      view.rerender(<SidebarOutlineViewController {...props} />);
    },
  };
}

function memoryStore(storage = new MemoryStorage()) {
  return { storage, store: createSidebarExpansionStore(storage) };
}

// MARK: - SidebarOutlineViewControllerTests

describe('SidebarOutlineViewControllerTests', () => {
  it('givenEmptyProjectShouldHaveNoSidebarChildren', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject('/tmp/empty', 0);
    renderOutline({ projects: [project], expansionStore: store });

    // The project row is its main checkout: nothing under it, nothing to open.
    expect(rows().map((row) => row.getAttribute('data-kind'))).toEqual(['projectGroup']);
    expect(
      within(requireRow(projectKey(project))).queryByRole('button', { name: 'Collapse' }),
    ).toBeNull();
  });

  it('givenProjectWithWorktreesShouldOnlyShowWorktreeChildren', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject('/tmp/project', 2);
    renderOutline({ projects: [project], expansionStore: store });

    const children = rows().filter((row) => row.getAttribute('aria-level') === '2');
    expect(children.map((row) => row.getAttribute('data-row-key'))).toEqual([
      worktreeKey(project, 'wt-0'),
      worktreeKey(project, 'wt-1'),
    ]);
    expect(children.map((row) => row.getAttribute('data-kind'))).toEqual(['worktree', 'worktree']);
  });

  it('givenScrolledSidebarShouldPreserveScrollPositionAcrossUnchangedRebuild', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject('/tmp/project', 30);
    const view = renderOutline({ projects: [project], expansionStore: store });
    const outline = tree();

    outline.scrollTop = 180;
    fireEvent.scroll(outline);
    const startingOffset = outline.scrollTop;
    expect(startingOffset).toBeGreaterThan(0);

    // The same rows from fresh snapshots: an unchanged rebuild.
    view.update({ projects: [makeSidebarProject('/tmp/project', 30)] });

    expect(tree()).toBe(outline);
    expect(tree().scrollTop).toBe(startingOffset);
  });

  // MARK: - Row expansion

  it('givenARowTheUserClosedShouldStayClosedWhenAnUnrelatedRefreshRebuildsTheTree', () => {
    const { store } = memoryStore();
    const closed = makeSidebarProject(uniqueRoot('closed'), 2);
    const unrelated = makeSidebarProject(uniqueRoot('unrelated'), 1);
    const view = renderOutline({ projects: [closed, unrelated], expansionStore: store });
    expect(isExpanded(projectKey(closed))).toBe(true);

    toggle(projectKey(closed));

    // An unrelated refresh: another project's worktree is renamed.
    view.update({
      projects: [closed, { ...unrelated, worktrees: [makeSidebarWorktree('wt-0', 'renamed')] }],
    });

    expect(isExpanded(projectKey(closed))).toBe(false);
    expect(isExpanded(projectKey(unrelated))).toBe(true);
  });

  it('givenARowTheUserClosedShouldKeepItsStateWhenItsParentClosesAndReopens', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject(uniqueRoot('parent'), 2);
    const view = renderOutline({
      projects: [project],
      workspacesByProject: worktreeWorkspaces(project),
      expansionStore: store,
    });

    toggle(worktreeKey(project, 'wt-0'));
    toggle(projectKey(project));

    // Closing the project must not discard what its rows were doing.
    view.update({
      projects: [
        {
          ...project,
          worktrees: [makeSidebarWorktree('wt-0', 'renamed'), makeSidebarWorktree('wt-1')],
        },
      ],
    });
    expect(isExpanded(projectKey(project))).toBe(false);

    toggle(projectKey(project));

    expect(isExpanded(worktreeKey(project, 'wt-0'))).toBe(false);
    expect(isExpanded(worktreeKey(project, 'wt-1'))).toBe(true);
  });

  it('givenANewRowShouldAppearExpandedBesideTheRowsTheUserLeftAlone', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject(uniqueRoot('new-row'), 1);
    const view = renderOutline({
      projects: [project],
      workspacesByProject: worktreeWorkspaces(project),
      expansionStore: store,
    });
    toggle(worktreeKey(project, 'wt-0'));

    const added = {
      ...project,
      worktrees: [...project.worktrees, makeSidebarWorktree('wt-added')],
    };
    view.update({ projects: [added], workspacesByProject: worktreeWorkspaces(added) });

    expect(isExpanded(worktreeKey(project, 'wt-0'))).toBe(false);
    expect(isExpanded(worktreeKey(project, 'wt-added'))).toBe(true);
  });

  it('givenASelectionInsideAClosedRowShouldOpenItsAncestorsAndSelectTheRow', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject(uniqueRoot('select'), 1);
    const workspace = adoptingWorkspace('ag-1', worktreeContainer('wt-0'));
    const workspacesByProject: WorkspacesByProject = { [project.projectId]: [workspace] };
    const view = renderOutline({ projects: [project], workspacesByProject, expansionStore: store });
    toggle(projectKey(project));
    expect(rowFor(rowKey('workspace', workspace.id, worktreeKey(project, 'wt-0')))).toBeNull();

    view.update({ selection: sidebarSelection.workspace(workspace.id) });

    const workspaceRow = requireRow(
      rowKey('workspace', workspace.id, worktreeKey(project, 'wt-0')),
    );
    expect(workspaceRow).toHaveAttribute('aria-selected', 'true');
    expect(tree()).toHaveAttribute('aria-activedescendant', workspaceRow.id);
  });

  it('givenAProjectThatHasNotReadItsSnapshotShouldKeepWhatItRecorded', () => {
    const storage = new MemoryStorage();
    const root = uniqueRoot('unread-snapshot');
    const worktreeRowKey = worktreeKey(makeSidebarProject(root, 0), 'wt-0');
    // A previous launch closed a worktree row under this project.
    createSidebarExpansionStore(storage).getState().setExpanded(worktreeRowKey, false);
    const store = createSidebarExpansionStore(storage);

    // The relaunch order: the project row is here, but its snapshot has not been read, so its
    // worktrees are not in the tree yet.
    const view = renderOutline({ projects: [makeSidebarProject(root, 0)], expansionStore: store });

    // The snapshot lands, and the row the user closed arrives with it. It must still be closed.
    view.update({ projects: [makeSidebarProject(root, 1, { hasLoadedWorktrees: true })] });

    expect([...store.getState().closedRowKeys]).toEqual([worktreeRowKey]);
    expect(isExpanded(worktreeRowKey)).toBe(false);
  });

  it('givenAProjectThatFinishedLoadingItsRowsUnchangedShouldStillPrune', () => {
    const storage = new MemoryStorage();
    const root = uniqueRoot('unchanged');
    const goneKey = worktreeKey(makeSidebarProject(root, 0), 'wt-gone');
    createSidebarExpansionStore(storage).getState().setExpanded(goneKey, false);
    const store = createSidebarExpansionStore(storage);

    // A project with no worktrees at all: reading its snapshot changes no row, so only the
    // readiness flag differs. The prune still has to happen.
    const view = renderOutline({ projects: [makeSidebarProject(root, 0)], expansionStore: store });
    view.update({ projects: [makeSidebarProject(root, 0, { hasLoadedWorktrees: true })] });

    expect(store.getState().closedRowKeys.size).toBe(0);
  });

  it('givenASettledTreeShouldDropRowsThatAreGone', () => {
    const storage = new MemoryStorage();
    const root = uniqueRoot('read');
    const goneKey = worktreeKey(makeSidebarProject(root, 0), 'wt-gone');
    createSidebarExpansionStore(storage).getState().setExpanded(goneKey, false);
    const store = createSidebarExpansionStore(storage);

    // Settled, and the row it recorded is not in the tree: it must not come back closed if that
    // id is ever reused.
    renderOutline({
      projects: [makeSidebarProject(root, 1, { hasLoadedWorktrees: true })],
      expansionStore: store,
    });

    expect(store.getState().closedRowKeys.size).toBe(0);
  });

  it('givenARowClosedBeforeALaunchShouldStayClosedOnTheFirstBuild', () => {
    const storage = new MemoryStorage();
    const root = uniqueRoot('launch');
    const first = renderOutline({
      projects: [makeSidebarProject(root, 1)],
      expansionStore: createSidebarExpansionStore(storage),
    });
    const project = makeSidebarProject(root, 1);
    toggle(projectKey(project));
    first.unmount();

    // The next launch reads what the last one recorded.
    renderOutline({
      projects: [makeSidebarProject(root, 1)],
      expansionStore: createSidebarExpansionStore(storage),
    });

    expect(isExpanded(projectKey(project))).toBe(false);
  });

  it('givenAProjectRootThatSpellsOutAnotherRowsKeyShouldNotShareIt', () => {
    // A folder literally named after a worktree row under another checkout: without an escape
    // both rows would answer to the same key, so closing one would close both.
    const worktreeRow = worktreeKey(makeSidebarProject('/repo', 0), 'wt-abc12345');
    const lookalike = projectNode(makeSidebarProject('/repo/worktree:wt-abc12345', 0)).rowKey;
    expect(lookalike).not.toBe(worktreeRow);
  });

  it('givenTheSameRootOnTwoMachinesShouldGiveEveryRowItsOwnKey', () => {
    const at = (machineId: string) => makeProject('/srv/app', { worktreeCount: 1, machineId });
    const keys = (node: SidebarNode): Set<string> => {
      const all = new Set([node.rowKey]);
      for (const child of node.children) for (const key of keys(child)) all.add(key);
      return all;
    };

    // Two machines hosting a project at the same root: the same rows, two rows each.
    const first = projectNode(at('11111111-1111-4111-8111-111111111111'));
    const second = projectNode(at('22222222-2222-4222-8222-222222222222'));

    const firstKeys = keys(first);
    expect([...keys(second)].some((key) => firstKeys.has(key))).toBe(false);
    expect(firstKeys.size).toBe(2);
  });
});

// MARK: - The Windows outline

describe('SidebarOutlineViewController', () => {
  function fixture() {
    const project = makeSidebarProject(uniqueRoot('fixture'), 2);
    const rootWorkspace = adoptingWorkspace('root-agent', { kind: 'projectRoot' });
    const worktreeWorkspace = adoptingWorkspace('agent-wt-0', worktreeContainer('wt-0'));
    const withRootAgent: ProjectSnapshot = {
      ...project,
      rootAgents: [makeAgent('root-agent')],
      worktrees: [
        makeSidebarWorktree('wt-0', 'pu/branch-0'),
        makeSidebarWorktree('wt-1', 'branch-1'),
      ],
    };
    const workspacesByProject: WorkspacesByProject = {
      [project.projectId]: [rootWorkspace, worktreeWorkspace],
    };
    return { project: withRootAgent, rootWorkspace, worktreeWorkspace, workspacesByProject };
  }

  it('draws one workspace glyph, a neutral unread badge, no icon on local rows, and computer rows', () => {
    const { store } = memoryStore();
    const { project, rootWorkspace, workspacesByProject } = fixture();
    const machine = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: 'Connected',
    });
    renderOutline({
      projects: [project],
      machines: [machine],
      workspacesByProject,
      expansionStore: store,
    });

    const projectRow = requireRow(projectKey(project));
    expect(projectRow.style.height).toBe(`${String(SIDEBAR_ROW_HEIGHT)}px`);
    expect(projectRow.querySelector('[data-symbol="folder"]')).not.toBeNull();
    // The project row is its main checkout: the + control. Projects are universal, so it names
    // no computer.
    expect(within(projectRow).queryByTestId('sidebar-location-badge')).toBeNull();
    expect(within(projectRow).getByRole('button', { name: 'Add' })).toHaveAttribute(
      'tabindex',
      '0',
    );

    const worktreeRow = requireRow(worktreeKey(project, 'wt-0'));
    expect(worktreeRow.querySelector('[data-symbol="arrow.triangle.branch"]')).not.toBeNull();
    expect(within(worktreeRow).getByText('branch-0')).toBeInTheDocument();
    expect(worktreeRow).toHaveAttribute('title', expect.stringMatching(/ › pu\/branch-0$/));
    expect(worktreeRow).toHaveAccessibleName('pu/branch-0');
    toggle(worktreeKey(project, 'wt-0'));
    expect(worktreeRow.getAttribute('aria-label')).toContain('1 agent');

    const workspaceRow = requireRow(rowKey('workspace', rootWorkspace.id, checkoutKey(project)));
    expect(workspaceRow).toHaveAccessibleName('root-agent, Running');
    expect(workspaceRow.querySelectorAll('[data-glyph]')).toHaveLength(1);
    expect(workspaceRow.querySelector('[data-glyph="running"]')).not.toBeNull();
    expect(within(workspaceRow).queryByText('Running')).not.toBeInTheDocument();

    // On this computer, the worktree and the session carry no computer icon.
    expect(within(worktreeRow).queryByTestId('sidebar-location-badge')).toBeNull();
    expect(within(workspaceRow).queryByTestId('sidebar-location-badge')).toBeNull();
    // The computers lead, by name.
    expect(rows()[0]).toHaveAttribute('data-kind', 'computer');
    expect(screen.getByTestId('sidebar-row-computer-studio')).toBeInTheDocument();
  });

  it('moves Needs you to the visible collapsed ancestor and clears it when the signal expires', () => {
    vi.useFakeTimers();
    try {
      const now = 100_000;
      vi.setSystemTime(now);
      const { store } = memoryStore();
      const remote = makeProject('/tmp/agent-project', { worktreeCount: 1 });
      const project = {
        ...remote,
        worktrees: [
          {
            ...makeSidebarWorktree('wt-0'),
            agents: [sidebarSignalAgent('agent-wt-0', 'permission', now)],
          },
        ],
      };
      const machine = makeMachine('studio', {
        state: { kind: 'connected', daemon: { kind: 'running' } },
        projects: [project],
      });
      // Project → worktree: the computer is not a level of the project tree.
      const projectRowKey = projectKey(project);
      const worktreeRowKey = worktreeKey(project, 'wt-0');
      store.getState().record(new Set([projectRowKey, worktreeRowKey]));
      renderOutline({
        projects: [],
        machines: [machine],
        workspacesByProject: worktreeWorkspaces(project),
        expansionStore: store,
      });
      for (const key of [projectRowKey, worktreeRowKey]) {
        expect(screen.getAllByText('Needs you')).toHaveLength(1);
        expect(within(requireRow(key)).getByText('Needs you')).toBeInTheDocument();
        toggle(key);
      }
      expect(screen.queryByText('Needs you')).not.toBeInTheDocument();
      expect(screen.getByText('Permission')).toBeInTheDocument();
      toggle(worktreeRowKey);
      expect(screen.getByText('Needs you')).toBeInTheDocument();
      act(() => {
        vi.advanceTimersByTime(60_000);
      });
      expect(screen.queryByText('Needs you')).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it('flags the project that needs worktree migration until it refreshes', () => {
    const project = makeSidebarProject('/tmp/legacy', 0, { worktreeMigrationRequired: true });
    const view = renderOutline({ projects: [project] });
    const row = requireRow(projectKey(project));
    expect(within(row).getByLabelText('Worktree migration required')).toBeInTheDocument();
    expect(row).toHaveAttribute('title', expect.stringContaining('upgrade instructions'));

    view.update({ projects: [{ ...project, worktreeMigrationRequired: false }] });
    expect(within(row).queryByLabelText('Worktree migration required')).not.toBeInTheDocument();
  });

  it('shows a remote layout error until the project becomes unavailable', () => {
    const layoutError = 'Could not read the layout';
    const project = { ...makeProject('/tmp/remote-project'), layoutError };
    const machine = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      projects: [project],
    });
    const view = renderOutline({
      projects: [],
      machines: [machine],
      expansionStore: memoryStore().store,
    });
    const row = requireRow(projectKey(project));
    expect(within(row).getByLabelText('Layout error')).toBeInTheDocument();
    expect(row).toHaveAttribute('title', expect.stringContaining(layoutError));
    view.update({ machines: [{ ...machine, projects: [{ ...project, isUnavailable: true }] }] });
    expect(within(row).getByText('Unavailable')).toBeInTheDocument();
    expect(within(row).queryByLabelText('Layout error')).not.toBeInTheDocument();
    expect(row).toHaveAccessibleName('remote-project, project, unavailable');
    expect(row).toHaveAttribute('title', expect.stringContaining('unreachable'));
  });

  it('counts panes and tabs on a workspace row', () => {
    const { store } = memoryStore();
    const { project, workspacesByProject, rootWorkspace } = fixture();
    const split = splitPane(rootWorkspace, 0, 'horizontal', agentContent('agent-wt-1')).workspace;
    renderOutline({
      projects: [project],
      workspacesByProject: { ...workspacesByProject, [project.projectId]: [split] },
      expansionStore: store,
    });
    const row = requireRow(rowKey('workspace', split.id, checkoutKey(project)));
    expect(within(row).getByLabelText('Panes').parentElement).toHaveTextContent('2');
    expect(row.getAttribute('aria-label')).toContain(', 2 panes');
  });

  it('reports the selection of a project, a worktree and a workspace', () => {
    const { store } = memoryStore();
    const { project, worktreeWorkspace, workspacesByProject } = fixture();
    const machine = makeMachine('studio');
    const onSelectionChanged = vi.fn();
    const view = renderOutline({
      projects: [project],
      machines: [machine],
      workspacesByProject,
      expansionStore: store,
      onSelectionChanged,
    });

    fireEvent.mouseDown(requireRow(projectKey(project)), { button: 0 });
    expect(onSelectionChanged).toHaveBeenLastCalledWith(
      sidebarSelection.projectGroup(project.projectId, project.projectId),
    );
    fireEvent.mouseDown(requireRow(worktreeKey(project, 'wt-0')), { button: 0 });
    expect(onSelectionChanged).toHaveBeenLastCalledWith(
      sidebarSelection.worktree('wt-0', project.projectId),
    );
    const workspaceKey = rowKey('workspace', worktreeWorkspace.id, worktreeKey(project, 'wt-0'));
    fireEvent.mouseDown(requireRow(workspaceKey), { button: 0 });
    expect(onSelectionChanged).toHaveBeenLastCalledWith(
      sidebarSelection.workspace(worktreeWorkspace.id),
    );

    // A computer's selection is its row.
    view.update({ selection: sidebarSelection.environment(machine.id) });
    expect(screen.getByTestId('sidebar-row-computer-studio')).toHaveAttribute(
      'aria-selected',
      'true',
    );

    // A nav selection clears the outline's.
    view.update({ selection: sidebarSelection.nav('agents') });
    expect(rows().some((row) => row.getAttribute('aria-selected') === 'true')).toBe(false);
  });

  it('reports a Ctrl+click as additive, and names every row with a stable test id', () => {
    const { store } = memoryStore();
    const { project, rootWorkspace, worktreeWorkspace, workspacesByProject } = fixture();
    const onSelectionChanged = vi.fn();
    renderOutline({
      projects: [project],
      workspacesByProject,
      expansionStore: store,
      onSelectionChanged,
    });

    const name = project.projectRoot.split('/').pop() ?? '';
    expect(screen.getByTestId(`sidebar-row-project-${name}`)).toBe(requireRow(projectKey(project)));
    expect(screen.getByTestId('sidebar-row-worktree-wt-0')).toBe(
      requireRow(worktreeKey(project, 'wt-0')),
    );
    const agentRow = screen.getByTestId('sidebar-row-agent-agent-wt-0');
    expect(agentRow).toHaveAttribute('data-agent-id', 'agent-wt-0');

    fireEvent.mouseDown(screen.getByTestId('sidebar-row-agent-root-agent'), { button: 0 });
    expect(onSelectionChanged).toHaveBeenLastCalledWith(
      sidebarSelection.workspace(rootWorkspace.id),
    );
    fireEvent.mouseDown(agentRow, { button: 0, ctrlKey: true });
    expect(onSelectionChanged).toHaveBeenLastCalledWith(
      sidebarSelection.workspace(worktreeWorkspace.id),
      { additive: true },
    );
  });

  it('moves with the arrows, closes and opens with Left and Right', () => {
    const { store } = memoryStore();
    const { project, workspacesByProject } = fixture();
    let selection: SidebarSelection | null = null;
    const view = renderOutline({ projects: [project], workspacesByProject, expansionStore: store });
    const onSelectionChanged = (next: SidebarSelection | null) => {
      selection = next;
      view.update({ selection: next });
    };
    view.update({ onSelectionChanged });

    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    expect(selection).toEqual(sidebarSelection.projectGroup(project.projectId, project.projectId));
    // Then the project's session, then its first worktree.
    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    expect(selection).toEqual(sidebarSelection.worktree('wt-0', project.projectId));

    // Left closes the open worktree, then moves to its parent, the project.
    fireEvent.keyDown(tree(), { key: 'ArrowLeft' });
    expect(isExpanded(worktreeKey(project, 'wt-0'))).toBe(false);
    fireEvent.keyDown(tree(), { key: 'ArrowLeft' });
    expect(selection).toEqual(sidebarSelection.projectGroup(project.projectId, project.projectId));

    // Right opens a closed row.
    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    fireEvent.keyDown(tree(), { key: 'ArrowRight' });
    expect(isExpanded(worktreeKey(project, 'wt-0'))).toBe(true);

    fireEvent.keyDown(tree(), { key: 'ArrowUp' });
    fireEvent.keyDown(tree(), { key: 'ArrowUp' });
    expect(selection).toEqual(sidebarSelection.projectGroup(project.projectId, project.projectId));
  });

  it('selects a closed row when a row that held the selection closes', () => {
    const { store } = memoryStore();
    const { project, worktreeWorkspace, workspacesByProject } = fixture();
    const onSelectionChanged = vi.fn();
    renderOutline({
      projects: [project],
      workspacesByProject,
      selection: sidebarSelection.workspace(worktreeWorkspace.id),
      expansionStore: store,
      onSelectionChanged,
    });
    toggle(worktreeKey(project, 'wt-0'));
    expect(onSelectionChanged).toHaveBeenLastCalledWith(
      sidebarSelection.worktree('wt-0', project.projectId),
    );
  });

  it('steps over rows that cannot be selected (SidebarKeyNavigation)', () => {
    const nodes = [
      projectNode(makeSidebarProject('/a', 0)),
      { kind: 'addProjectPrompt', id: 'p', rowKey: 'p', children: [] } as const,
      projectNode(makeSidebarProject('/b', 0)),
    ];
    const visible = visibleRows(nodes, new Set());
    const last = visible.length - 1;
    const prompt = visible.findIndex((row) => row.node.kind === 'addProjectPrompt');
    expect(sidebarKeyCommand('down', visible, prompt - 1)).toEqual({
      kind: 'select',
      index: prompt + 1,
    });
    expect(sidebarKeyCommand('up', visible, prompt + 1)).toEqual({
      kind: 'select',
      index: prompt - 1,
    });
    expect(sidebarKeyCommand('up', visible, null)).toEqual({ kind: 'select', index: last });
    expect(sidebarKeyCommand('right', visible, null)).toEqual({ kind: 'none' });
  });

  it('runs Enter on a row as its selection', () => {
    const { store } = memoryStore();
    const { project } = fixture();
    const onSelectionChanged = vi.fn();
    renderOutline({
      projects: [project],
      selection: sidebarSelection.project(project.projectId),
      expansionStore: store,
      onSelectionChanged,
    });
    // A checkout's selection is its project's row, which Enter runs.
    fireEvent.keyDown(tree(), { key: 'Enter' });
    expect(onSelectionChanged).toHaveBeenCalledWith(
      sidebarSelection.projectGroup(project.projectId, project.projectId),
    );
  });

  it('renames a workspace inline with F2, renaming its agent', () => {
    const { store } = memoryStore();
    const { project, worktreeWorkspace, workspacesByProject } = fixture();
    const onRenameAgent = vi.fn();
    renderOutline({
      projects: [project],
      workspacesByProject,
      selection: sidebarSelection.workspace(worktreeWorkspace.id),
      expansionStore: store,
      onRenameAgent,
    });

    fireEvent.keyDown(tree(), { key: 'F2' });
    const field = screen.getByRole('textbox', { name: 'Rename' });
    expect(field).toHaveValue('agent-wt-0');
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: '  Magic Price ' } });
    fireEvent.keyDown(field, { key: 'Enter' });

    expect(onRenameAgent).toHaveBeenCalledWith(project.projectId, 'agent-wt-0', 'Magic Price');
    expect(screen.queryByRole('textbox')).toBeNull();
    expect(tree()).toHaveFocus();
  });

  it('leaves the name as it was when a rename is cancelled, emptied or unchanged', () => {
    const { store } = memoryStore();
    const { project, worktreeWorkspace, workspacesByProject } = fixture();
    const onRenameAgent = vi.fn();
    renderOutline({
      projects: [project],
      workspacesByProject,
      selection: sidebarSelection.workspace(worktreeWorkspace.id),
      expansionStore: store,
      onRenameAgent,
    });

    fireEvent.keyDown(tree(), { key: 'F2' });
    fireEvent.change(screen.getByRole('textbox'), { target: { value: 'Other' } });
    fireEvent.keyDown(screen.getByRole('textbox'), { key: 'Escape' });
    fireEvent.keyDown(tree(), { key: 'F2' });
    fireEvent.change(screen.getByRole('textbox'), { target: { value: '   ' } });
    fireEvent.blur(screen.getByRole('textbox'));
    fireEvent.keyDown(tree(), { key: 'F2' });
    fireEvent.keyDown(screen.getByRole('textbox'), { key: 'Enter' });

    expect(onRenameAgent).not.toHaveBeenCalled();
  });

  it('only renames workspace rows', () => {
    const { store } = memoryStore();
    const { project } = fixture();
    renderOutline({
      projects: [project],
      selection: sidebarSelection.project(project.projectId),
      expansionStore: store,
    });
    fireEvent.keyDown(tree(), { key: 'F2' });
    expect(screen.queryByRole('textbox')).toBeNull();
  });

  it('removes a worktree locally only with Delete after its confirmation', () => {
    const { store } = memoryStore();
    const { project } = fixture();
    const onDeleteWorktree = vi.fn();
    renderOutline({
      projects: [project],
      selection: sidebarSelection.worktree('wt-1'),
      expansionStore: store,
      onDeleteWorktree,
    });

    fireEvent.keyDown(tree(), { key: 'Delete' });
    let dialog = screen.getByRole('alertdialog', { name: 'Remove branch-1 locally only?' });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(onDeleteWorktree).not.toHaveBeenCalled();
    expect(screen.queryByRole('alertdialog')).toBeNull();

    fireEvent.keyDown(tree(), { key: 'Delete' });
    dialog = screen.getByRole('alertdialog');
    expect(dialog).toHaveTextContent(
      'This will stop 1 running agent. The worktree directory and local branch will be deleted. Unsaved changes and local-only commits may be lost. The GitHub branch will be kept.',
    );
    fireEvent.click(within(dialog).getByRole('button', { name: 'Remove Locally Only' }));
    expect(onDeleteWorktree).toHaveBeenCalledWith(project.projectId, 'wt-1', true);
  });

  it('removes a project with Delete after its confirmation', () => {
    const { store } = memoryStore();
    const { project } = fixture();
    const onRemoveProject = vi.fn();
    renderOutline({
      projects: [project],
      selection: sidebarSelection.project(project.projectId),
      expansionStore: store,
      onRemoveProject,
    });

    fireEvent.keyDown(tree(), { key: 'Delete' });
    const projectDialog = screen.getByRole('alertdialog', {
      name: `Remove ${project.projectRoot.split('/').pop() ?? ''}?`,
    });
    fireEvent.keyDown(projectDialog, { key: 'Escape' });
    expect(onRemoveProject).not.toHaveBeenCalled();
    fireEvent.keyDown(tree(), { key: 'Delete' });
    fireEvent.click(screen.getByRole('button', { name: 'Remove' }));
    expect(onRemoveProject).toHaveBeenCalledWith(project.projectId);
  });

  it('kills a one-agent workspace with Delete, and asks first for a workspace of several', () => {
    const { store } = memoryStore();
    const { project, worktreeWorkspace, rootWorkspace, workspacesByProject } = fixture();
    const onKillWorkspace = vi.fn();
    const view = renderOutline({
      projects: [project],
      workspacesByProject,
      selection: sidebarSelection.workspace(worktreeWorkspace.id),
      expansionStore: store,
      onKillWorkspace,
    });

    // The menu's Kill Agent, which the Mac runs without asking.
    fireEvent.keyDown(tree(), { key: 'Delete' });
    expect(onKillWorkspace).toHaveBeenCalledWith(project.projectId, worktreeWorkspace.id);

    const split = splitPane(rootWorkspace, 0, 'horizontal', agentContent('other')).workspace;
    view.update({
      workspacesByProject: { [project.projectId]: [split] },
      selection: sidebarSelection.workspace(split.id),
    });
    onKillWorkspace.mockClear();
    fireEvent.keyDown(tree(), { key: 'Delete' });
    expect(onKillWorkspace).not.toHaveBeenCalled();
    const dialog = screen.getByRole('alertdialog', { name: 'Close this workspace?' });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
    expect(onKillWorkspace).toHaveBeenCalledWith(project.projectId, split.id);
  });

  it('routes both scoped plus controls through the clicked project and keeps descendants nested', () => {
    const { store } = memoryStore();
    const first = makeSidebarProject('/tmp/another-project', 2);
    const project = makeSidebarProject('/tmp/nested-project', 3);
    const nested = {
      ...project,
      worktrees: project.worktrees.map((worktree, index) => ({
        ...worktree,
        parentWorktreeId: index === 0 ? null : `wt-${String(index - 1)}`,
      })),
    };
    const nestedWorkspaces = worktreeWorkspaces(nested);
    const workspace = nestedWorkspaces[nested.projectId]?.find(
      (item) => item.container.kind === 'worktree' && item.container.worktreeId === 'wt-2',
    );
    if (workspace === undefined) throw new Error('missing nested workspace');
    const onShowCommandPalette = vi.fn();
    renderOutline({
      projects: [first, nested],
      workspacesByProject: nestedWorkspaces,
      expansionStore: store,
      onShowCommandPalette,
    });

    // The project's own + lives on its row.
    fireEvent.click(within(requireRow(projectKey(project))).getByRole('button', { name: 'Add' }));
    expect(onShowCommandPalette).toHaveBeenLastCalledWith(project.projectId, null, true);

    const child = requireRow(worktreeKey(project, 'wt-2'));
    expect(child).toHaveAttribute('aria-level', '4');
    fireEvent.click(within(child).getByRole('button', { name: 'Add' }));
    expect(onShowCommandPalette).toHaveBeenLastCalledWith(
      project.projectId,
      sidebarSelection.worktree('wt-2', project.projectId),
      true,
    );
    const agent = requireRow(rowKey('workspace', workspace.id, worktreeKey(project, 'wt-2')));
    expect(agent).toHaveAttribute('aria-level', '5');
    fireEvent.click(within(agent).getByRole('button', { name: 'Add' }));
    expect(onShowCommandPalette).toHaveBeenLastCalledWith(
      project.projectId,
      sidebarSelection.workspace(workspace.id),
      true,
    );
    toggle(worktreeKey(project, 'wt-0'));
    expect(rowFor(worktreeKey(project, 'wt-2'))).toBeNull();
    expect(rowFor(worktreeKey(first, 'wt-1'))).not.toBeNull();
  });

  it('draws only the rows in view, and follows the scroll', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject('/tmp/big', 500);
    renderOutline({ projects: [project], expansionStore: store });

    // The Projects heading, the project row and the 500 worktrees.
    expect(tree()).toHaveAttribute('data-row-count', '502');
    expect(rows().length).toBeLessThan(100);
    expect(rowFor(worktreeKey(project, 'wt-400'))).toBeNull();

    act(() => {
      tree().scrollTop = 400 * SIDEBAR_ROW_HEIGHT;
      fireEvent.scroll(tree());
    });
    expect(rowFor(worktreeKey(project, 'wt-400'))).not.toBeNull();
    expect(rowFor(projectKey(project))).toBeNull();
  });

  it('brings a row selected from elsewhere into view', () => {
    const { store } = memoryStore();
    const project = makeSidebarProject('/tmp/reveal', 500);
    const view = renderOutline({ projects: [project], expansionStore: store });
    Object.defineProperty(tree(), 'clientHeight', { configurable: true, value: 240 });

    view.update({ selection: sidebarSelection.worktree('wt-300') });

    // Below the Projects heading, the project row and worktrees 0–299.
    expect(tree().scrollTop).toBe(303 * SIDEBAR_ROW_HEIGHT - 240);
  });
});

// MARK: - Project-first tree (MESH-TREE.1, MESH-TREE.2)

describe('SidebarOutlineViewController project-first tree', () => {
  const identity = (projectId: string) => ({
    projectId,
    remoteKey: 'github.com/o/repo',
    remoteUrl: null,
    defaultBranch: 'main',
    currentBranch: 'main',
    head: null,
    gitIdentityError: null,
  });

  it('greys an offline computer, and its project says why its checkout there can’t act', () => {
    const remote = {
      ...makeProject('/l/repo', { worktreeCount: 0 }),
      identity: identity('p-repo'),
    };
    const laptop = makeMachine('laptop', {
      state: { kind: 'offline', reason: 'timed out' },
      statusText: 'Offline',
      projects: [remote],
    });
    const here = { ...makeSidebarProject('/repo', 0), identity: identity('p-repo') };
    renderOutline({ projects: [here], machines: [laptop], expansionStore: memoryStore().store });

    // The laptop's own row is greyed.
    const computer = screen.getByTestId('sidebar-row-computer-laptop');
    expect(computer).toHaveAttribute('data-dimmed', 'true');
    expect(computer).toHaveAttribute('aria-level', '1');
    // The project stays live through its local checkout, and says why the laptop's can't act.
    const row = requireRow(rowKey('project', 'p-repo'));
    expect(row).not.toHaveAttribute('data-dimmed');
    expect(row).toHaveAttribute('title', expect.stringContaining('laptop is offline: timed out'));
    expect(row.getAttribute('aria-label')).toContain('laptop is offline');
    expect(within(row).queryByTestId('sidebar-location-badge')).toBeNull();
    expect(within(row).getByRole('button', { name: 'Add' })).toBeInTheDocument();

    fireEvent.contextMenu(row, { clientX: 1, clientY: 1 });
    const reason = within(screen.getByRole('menu'))
      .getAllByRole('menuitem')
      .find((item) => item.textContent.includes('laptop is offline'));
    expect(reason).toBeDisabled();
  });

  it('keeps the closed state of rows the location filter hides', () => {
    const storage = new MemoryStorage();
    const remote = makeProject('/s/hidden', { worktreeCount: 0, hasLoadedWorktrees: true });
    const studio = makeMachine('studio', {
      state: { kind: 'connected', daemon: { kind: 'running' } },
      hasLoadedProjects: true,
      projects: [remote],
    });
    const hiddenKey = projectKey(remote);
    createSidebarExpansionStore(storage).getState().setExpanded(hiddenKey, false);
    const store = createSidebarExpansionStore(storage);
    const here = makeSidebarProject('/here', 0, { hasLoadedWorktrees: true });
    const view = renderOutline({
      projects: [here],
      machines: [studio],
      expansionStore: store,
      filter: { kind: 'local' },
    });
    expect(rowFor(hiddenKey)).toBeNull();
    // Filtered, the tree is not the whole tree: nothing it leaves out is forgotten.
    expect(store.getState().closedRowKeys.has(hiddenKey)).toBe(true);

    view.update({ filter: { kind: 'all' } });
    expect(isExpanded(hiddenKey)).toBe(false);
  });

  it('lists this computer by name above the projects, with its sessions; + starts one', () => {
    const onShowMachinePalette = vi.fn();
    const home = makeProject('/home/me', { machineId: null });
    const session = adoptingWorkspace('home-agent', PROJECT_ROOT);
    const here = {
      ...makeMachine('Windows', { state: { kind: 'connected', daemon: { kind: 'running' } } }),
      id: 'local',
      isLocal: true,
      home,
    };
    renderOutline({
      projects: [makeSidebarProject('/work/app', 0)],
      machines: [here],
      workspacesByProject: { [home.projectId]: [session] },
      expansionStore: memoryStore().store,
      onShowMachinePalette,
    });
    const computer = screen.getByTestId('sidebar-row-computer-Windows');
    expect(computer).toHaveAttribute('aria-level', '1');
    expect(computer.querySelector('[data-symbol="desktopcomputer"]')).not.toBeNull();
    // No "Home": the computer's name, first in the tree, its sessions one level in.
    expect(screen.queryByText('Home')).not.toBeInTheDocument();
    const rowsNow = rows();
    expect(rowsNow.indexOf(computer)).toBe(0);
    const sessionRow = rowsNow[1];
    expect(sessionRow).toHaveAttribute('data-kind', 'workspace');
    expect(sessionRow).toHaveAttribute('aria-level', '2');
    fireEvent.click(within(computer).getByRole('button', { name: 'New Session on Windows' }));
    expect(onShowMachinePalette).toHaveBeenCalledWith('local');
  });

  it('heads the machines and the projects, even for one machine and no projects', () => {
    const here = {
      ...makeMachine('Windows', { state: { kind: 'connected', daemon: { kind: 'running' } } }),
      id: 'local',
      isLocal: true,
    };
    renderOutline({ projects: [], machines: [here], expansionStore: memoryStore().store });
    // Each heading names a group holding its rows; the heading's own text is not a tree item.
    const machinesGroup = screen.getByRole('group', { name: 'Machines' });
    const projectsGroup = screen.getByRole('group', { name: 'Projects' });
    const kinds = (group: HTMLElement) =>
      within(group)
        .getAllByRole('treeitem')
        .map((row) => row.getAttribute('data-kind'));
    expect(kinds(machinesGroup)).toEqual(['computer']);
    expect(kinds(projectsGroup)).toEqual(['addProjectPrompt']);
    const machines = screen.getByTestId('sidebar-section-machines');
    expect(machines).toHaveTextContent('MACHINES');
    expect(machines).toHaveAttribute('aria-hidden', 'true');
    expect(machines).not.toHaveAttribute('role');
    expect(machinesGroup).toContainElement(machines);
    expect(screen.getByTestId('sidebar-section-projects')).toHaveTextContent('PROJECTS');
  });

  it('never selects a heading, by click or by arrow key', () => {
    const onSelectionChanged = vi.fn();
    const here = {
      ...makeMachine('Windows', { state: { kind: 'connected', daemon: { kind: 'running' } } }),
      id: 'local',
      isLocal: true,
    };
    const project = makeSidebarProject('/work/headed', 0);
    const view = renderOutline({
      projects: [project],
      machines: [here],
      expansionStore: memoryStore().store,
      onSelectionChanged,
    });
    fireEvent.mouseDown(screen.getByTestId('sidebar-section-projects'), { button: 0 });
    expect(onSelectionChanged).not.toHaveBeenCalled();
    // Down from nothing selects the computer, stepping over the Machines heading.
    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    expect(onSelectionChanged).toHaveBeenLastCalledWith({ kind: 'environment', id: 'local' });
    view.update({ selection: { kind: 'environment', id: 'local' } });
    // Then over the Projects heading to the project.
    fireEvent.keyDown(tree(), { key: 'ArrowDown' });
    expect(onSelectionChanged.mock.lastCall?.[0]).toMatchObject({ kind: 'projectGroup' });
  });

  it('offers Add Project from the empty state', () => {
    const onShowMachinePalette = vi.fn();
    renderOutline({ projects: [], expansionStore: memoryStore().store, onShowMachinePalette });
    const prompt = rows()[0];
    if (prompt === undefined) throw new Error('missing prompt');
    expect(prompt).toHaveAttribute('data-kind', 'addProjectPrompt');
    fireEvent.click(within(prompt).getByRole('button', { name: 'Add Project' }));
    expect(onShowMachinePalette).toHaveBeenCalledWith('local');
  });
});

describe('Sidebar location filter', () => {
  it('lists every location, Local, then each computer by name', () => {
    expect(
      locationFilterOptions([
        { id: 'b', name: 'zed' },
        { id: 'a', name: 'alpha' },
      ]).map((option) => option.title),
    ).toEqual(['All Locations', 'Local', 'alpha', 'zed']);
  });

  it('keeps the chosen location across launches', () => {
    const storage = new MemoryStorage();
    const id = '11111111-1111-4111-8111-111111111111';
    createSidebarLocationFilterStore(storage).getState().setFilter({ kind: 'machine', id });
    expect(createSidebarLocationFilterStore(storage).getState().filter).toEqual({
      kind: 'machine',
      id,
    });
    expect(createSidebarLocationFilterStore(new MemoryStorage()).getState().filter).toEqual({
      kind: 'all',
    });
  });

  it('given an SSH machine merged into a mesh computer, should list the computer once (R14)', () => {
    const app = makeTestApp();
    const fakeMachine = (id: string, name: string, kind: 'ssh' | 'mesh', memberId: string | null) =>
      ({
        machine: { id, name, sshHost: kind === 'mesh' ? '' : name, kind, memberId },
        projects: [],
        snapshot: () => ({
          id,
          name,
          sshHost: '',
          state: { kind: 'connected', daemon: { kind: 'running' } },
          statusText: 'Connected',
          actionError: null,
          isStartingDaemon: false,
          hiddenProjectCount: 0,
          hiddenCountRevision: 0,
          hasLoadedProjects: true,
          projects: [],
        }),
      }) as unknown as MachineState;
    app.store.setState({
      machines: [
        fakeMachine('m-studio', 'studio', 'mesh', null),
        fakeMachine('11111111-1111-4111-8111-111111111111', 'studio-ssh', 'ssh', 'm-studio'),
        fakeMachine('22222222-2222-4222-8222-222222222222', 'attic', 'ssh', null),
      ],
    });
    render(
      <AppStateContext.Provider value={app}>
        <SidebarView selection={null} onSelectionChange={vi.fn()} />
      </AppStateContext.Provider>,
    );
    const options = within(screen.getByTestId('sidebar-location-filter')).getAllByRole('option');
    expect(options.map((option) => option.textContent)).toEqual([
      'All Locations',
      'Local',
      'attic',
      'studio',
    ]);
  });

  it('is not shown while this is the only computer', () => {
    render(
      <AppStateContext.Provider value={makeTestApp()}>
        <SidebarView selection={null} onSelectionChange={vi.fn()} />
      </AppStateContext.Provider>,
    );
    expect(screen.queryByTestId('sidebar-location-filter')).toBeNull();
  });
});

// MARK: - Footer and shell

describe('SidebarView', () => {
  function renderShell(app = makeTestApp()) {
    render(
      <AppStateContext.Provider value={app}>
        <ContentView />
      </AppStateContext.Provider>,
    );
    return app;
  }

  it('brands the Point Guard button with a decorative 16px PurePoint logo for both themes', () => {
    render(
      <AppStateContext.Provider value={makeTestApp()}>
        <SidebarView selection={null} onSelectionChange={vi.fn()} />
      </AppStateContext.Provider>,
    );

    const button = screen.getByRole('button', { name: 'Point Guard' });
    const logos = Array.from(button.querySelectorAll('img'));
    expect(logos.map((logo) => logo.getAttribute('src'))).toEqual([
      expect.stringContaining('PurePointLogo-Dark.png'),
      expect.stringContaining('PurePointLogo.png'),
    ]);
    for (const logo of logos) {
      expect(logo).toHaveAttribute('width', '16');
      expect(logo).toHaveAttribute('height', '16');
      expect(logo).toHaveAttribute('alt', '');
    }
    expect(within(button).queryByRole('img')).not.toBeInTheDocument();
  });

  it('shows no Computers section, and the project at the top level with no main row', () => {
    const app = renderShell();
    expect(screen.queryByText('Computers')).not.toBeInTheDocument();
    // With no project yet, the tree offers to add one.
    expect(screen.getByRole('treeitem', { name: /No projects yet/ })).toBeInTheDocument();
    act(() => {
      app.openProject('C:\\work\\purepoint');
    });
    // The project is a top-level row, and its folder is the project row itself.
    expect(screen.getByRole('treeitem', { name: 'purepoint, project' })).toHaveAttribute(
      'aria-level',
      '1',
    );
    expect(screen.queryByRole('treeitem', { name: 'purepoint' })).not.toBeInTheDocument();
  });

  it('changes the detail as a project is selected, and back to a nav screen', () => {
    const app = renderShell();
    act(() => {
      app.openProject('C:\\work\\purepoint');
    });
    fireEvent.mouseDown(screen.getByRole('treeitem', { name: 'purepoint, project' }), {
      button: 0,
    });
    expect(screen.getByText('purepoint', { selector: '.detail-title' })).toBeInTheDocument();
    expect(app.activeProjectRoot).toBe('C:\\work\\purepoint');

    fireEvent.click(screen.getByRole('button', { name: 'Point Guard' }));
    expect(screen.getByTestId('point-guard-view')).toBeInTheDocument();
    expect(screen.getByRole('treeitem', { name: 'purepoint, project' })).toHaveAttribute(
      'aria-selected',
      'false',
    );
  });

  it('opens Settings from the footer gear', () => {
    const app = renderShell();
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    expect(app.store.getState().showSettings).toBe(true);
  });

  it('opens Add Machine from the footer, with no LANP pairing (C47)', () => {
    renderShell();
    fireEvent.click(screen.getByRole('button', { name: 'Add machine' }));
    const sheet = screen.getByTestId('add-machine-sheet');
    expect(sheet).toBeVisible();
    expect(screen.queryByRole('radio', { name: 'Phone or tablet' })).toBeNull();
    fireEvent.click(within(sheet).getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByTestId('add-machine-sheet')).toBeNull();
  });

  it('opens the command palette for the selected project from the footer', () => {
    const app = makeTestApp();
    act(() => {
      app.openProject('C:\\work\\purepoint');
    });
    const openPalette = vi.fn();
    const selection = sidebarSelection.project('C:\\work\\purepoint');
    render(
      <AppStateContext.Provider value={app}>
        <SidebarFooter selection={selection} openPalette={openPalette} />
      </AppStateContext.Provider>,
    );
    expect(screen.getByRole('button', { name: 'New' })).toHaveTextContent('Ctrl+Shift+N');
    fireEvent.click(screen.getByRole('button', { name: 'New' }));
    expect(openPalette).toHaveBeenCalledWith({
      projectId: 'C:\\work\\purepoint',
      selection,
      includeWorktree: true,
    });
  });

  function openProjectsWithDuplicateWorktreeIds(app: ReturnType<typeof makeTestApp>) {
    app.openProject('C:\\work\\first');
    app.openProject('C:\\work\\second');
    const first = app.projectState('C:\\work\\first');
    const second = app.projectState('C:\\work\\second');
    if (first === null || second === null) throw new Error('failed to open test projects');
    first.store.setState({ worktrees: [makeSidebarWorktree('shared', 'pu/first-feature')] });
    second.store.setState({ worktrees: [makeSidebarWorktree('shared', 'pu/second-feature')] });
    return { first, second };
  }

  it('resolves duplicate worktree ids to the selected project in the footer and detail', () => {
    const app = makeTestApp();
    const { first, second } = openProjectsWithDuplicateWorktreeIds(app);
    app.setActiveProjectRoot(first.projectId);
    const openPalette = vi.fn();
    const contents = (selection: SidebarSelection) => (
      <AppStateContext.Provider value={app}>
        <SidebarFooter selection={selection} openPalette={openPalette} />
        <DetailView selection={selection} />
      </AppStateContext.Provider>
    );
    const selected = sidebarSelection.worktree('shared', second.projectId);
    const view = render(contents(selected));
    expect(screen.getByText('pu/second-feature')).toBeInTheDocument();
    expect(screen.queryByText('pu/first-feature')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'New' }));
    expect(openPalette).toHaveBeenCalledExactlyOnceWith({
      projectId: second.projectId,
      selection: selected,
      includeWorktree: true,
    });

    openPalette.mockClear();
    view.rerender(contents(sidebarSelection.worktree('shared', 'C:\\work\\unavailable')));
    expect(screen.getByText('Worktree not found')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'New' }));
    expect(openPalette).not.toHaveBeenCalled();
  });

  it('selects a worktree receipt using its project even when the active project changed', () => {
    const app = renderShell();
    act(() => {
      const { first, second } = openProjectsWithDuplicateWorktreeIds(app);
      app.setActiveProjectRoot(first.projectId);
      app.setPendingWorktreeDestination({ projectId: second.projectId, worktreeId: 'shared' });
    });
    expect(screen.getByText('pu/second-feature')).toBeInTheDocument();
    expect(screen.queryByText('pu/first-feature')).toBeNull();
  });

  it('restores a saved worktree only after the owning project is available and hydrated', () => {
    const storage = new MemoryStorage();
    const firstLaunch = makeTestApp(storage);
    firstLaunch.rememberWorktreeSelection(sidebarSelection.worktree('shared', 'C:\\work\\second'));
    const app = makeTestApp(storage);
    const { first, second } = openProjectsWithDuplicateWorktreeIds(app);
    first.markWorktreesLoadedForTesting();
    second.isUnavailable = true;
    renderShell(app);
    expect(screen.getByTestId('point-guard-view')).toBeInTheDocument();
    expect(screen.queryByText('pu/first-feature')).toBeNull();

    act(() => {
      second.isUnavailable = false;
    });
    expect(screen.getByTestId('point-guard-view')).toBeInTheDocument();
    act(() => {
      second.markWorktreesLoadedForTesting();
    });
    expect(screen.getByText('pu/second-feature')).toBeInTheDocument();
    expect(screen.queryByText('pu/first-feature')).toBeNull();
  });

  it('keeps a new navigation choice when a previously selected project later hydrates', () => {
    const storage = new MemoryStorage();
    const firstLaunch = makeTestApp(storage);
    firstLaunch.rememberWorktreeSelection(sidebarSelection.worktree('shared', 'C:\\work\\second'));
    const app = makeTestApp(storage);
    const { first, second } = openProjectsWithDuplicateWorktreeIds(app);
    renderShell(app);
    fireEvent.mouseDown(screen.getByRole('treeitem', { name: 'first, project' }), { button: 0 });
    expect(app.activeProjectRoot).toBe(first.projectId);
    act(() => {
      second.markWorktreesLoadedForTesting();
    });
    expect(screen.getByText('first', { selector: '.detail-title' })).toBeInTheDocument();
  });

  it('opens the folder picker from the footer and opens the chosen folder (WIN-8.15)', async () => {
    const app = makeTestApp();
    const spy = globalThis as { __PU_DIALOG_SPY__?: (string | null)[] };
    spy.__PU_DIALOG_SPY__ = ['C:\\work\\picked'];
    try {
      render(
        <AppStateContext.Provider value={app}>
          <SidebarFooter selection={null} />
        </AppStateContext.Provider>,
      );
      expect(screen.getByRole('button', { name: 'Open' })).toHaveTextContent('Ctrl+Shift+O');
      fireEvent.click(screen.getByRole('button', { name: 'Open' }));
      await vi.waitFor(() => {
        expect(app.projects.map((project) => project.projectRoot)).toEqual(['C:\\work\\picked']);
      });
    } finally {
      delete spy.__PU_DIALOG_SPY__;
    }
  });
});
