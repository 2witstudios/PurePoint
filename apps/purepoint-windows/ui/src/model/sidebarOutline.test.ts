import { describe, expect, it } from 'vitest';
import {
  adoptingWorkspace,
  agentContent,
  fileContent,
  newTab,
  splitPane,
  PROJECT_ROOT,
  worktreeContainer,
  type Workspace,
} from './workspace.ts';
import { makeAgent, makeMachine, makeProject, sidebarSignalAgent } from './sidebarFixtures.ts';
import { makeWorktreeModel } from './workspaceModel.ts';
import {
  checkoutNodes,
  projectGroupNodeId,
  selection,
  type ProjectSnapshot,
  type SidebarNode,
} from './sidebarItem.ts';
import {
  buildSidebarTree,
  displayBranch,
  projectIsProminent,
  sidebarRowPresentation,
  workspaceRenderState,
  workspacePresentation,
  type WorkspaceRenderState,
  initializeActiveProjectIfNeeded,
  isSelectable,
  isSettled,
  machinesSettled,
  selectionFor,
  sidebarAncestors,
  sidebarExpansion,
  targetId,
  updateActiveProject,
  worktreeNode,
  type ActiveProjectState,
  type WorkspacesByProject,
} from './sidebarOutline.ts';

// The sidebar's shared model: the tree, expansion and selection the outline draws.
// (Port of SidebarOutlineModelTests.swift.)

/** A checkout's own row with its worktree rows under it, as the tests read them. */
function projectNode(project: ProjectSnapshot, workspaces: readonly Workspace[]): SidebarNode {
  const { main, worktrees } = checkoutNodes(project, workspaces);
  return { ...main, children: [...main.children, ...worktrees] };
}
describe('SidebarOutlineModelTests', () => {
  // MARK: - Tree

  it('givenMachinesShouldShowNoComputersSection', () => {
    const machine = makeMachine('studio', { sshHost: 'me@studio' });
    const nodes = buildSidebarTree([], [machine], {});

    // MESH-ONE: a computer's Home opens from Settings › Devices, not a sidebar section.
    expect(nodes.map((node) => node.id)).toEqual(['add-project']);
  });

  it('givenHomeSessionsShouldShowAHomeGroupAfterTheProjects', () => {
    const running = { kind: 'connected', daemon: { kind: 'running' } } as const;
    const localHome = makeProject('/home/me', { machineId: null });
    const studioHome = makeProject('/home/studio', { machineId: 'studio' });
    const here = { ...makeMachine('Windows', { state: running }), id: 'local', isLocal: true };
    const studio = makeMachine('studio', { state: running, home: studioHome });
    const project = makeProject('/tmp/p');
    const claude = adoptingWorkspace('home-claude', PROJECT_ROOT);
    const terminal = adoptingWorkspace('studio-terminal', PROJECT_ROOT);

    // Nothing running and this computer has no Home to start one in: no group.
    expect(buildSidebarTree([project], [here, studio], {}).map((node) => node.kind)).toEqual([
      'projectGroup',
    ]);

    // This computer's Home: the group shows, empty, with its + (MESH-ONE).
    const withHome = { ...here, home: localHome };
    const empty = buildSidebarTree([project], [withHome, studio], {});
    expect(empty.map((node) => node.kind)).toEqual(['projectGroup', 'homeGroup']);
    const group = empty[1];
    if (group?.kind !== 'homeGroup') throw new Error('no Home group');
    expect(group.canStart).toBe(true);
    expect(group.children).toEqual([]);
    const row = sidebarRowPresentation(group, true);
    expect(row).toMatchObject({
      title: 'Home',
      glyph: 'project',
      nameSize: 13,
      nameIsMedium: false,
    });
    expect(selectionFor(group)).toBeNull();

    // Sessions on one computer: ordinary rows one level in, naming no computer.
    const one = buildSidebarTree([project], [withHome, studio], {
      [localHome.projectId]: [claude],
    });
    const oneGroup = one[1];
    expect(oneGroup?.children.map((node) => node.id)).toEqual([claude.id]);
    expect(oneGroup?.children[0]?.kind).toBe('workspace');
    expect(
      sidebarRowPresentation(oneGroup?.children[0] as SidebarNode, true).badge,
    ).toBeUndefined();
    expect(sidebarRowPresentation(oneGroup as SidebarNode, true).nameIsMedium).toBe(true);

    // On two computers: this computer's first, each naming its computer.
    const two = buildSidebarTree([project], [studio, withHome], {
      [localHome.projectId]: [claude],
      [studioHome.projectId]: [terminal],
    });
    const twoGroup = two[1];
    expect(twoGroup?.children.map((node) => node.id)).toEqual([claude.id, terminal.id]);
    expect(
      twoGroup?.children.map((node) => sidebarRowPresentation(node, true).badge?.text),
    ).toEqual(['Local', 'studio']);
    expect(isSettled([twoGroup as SidebarNode])).toBe(true);
  });

  it('givenNoMachinesShouldShowNoComputersSection', () => {
    const project = makeProject('/tmp/p', { worktreeCount: 1 });
    const nodes = buildSidebarTree([project], [], {});
    expect(nodes.map((node) => node.id)).toEqual([projectGroupNodeId(project.projectId)]);
    expect(nodes[0]?.children.map((node) => node.id)).toEqual([project.projectId, 'wt-0']);
  });

  it('givenAClosedRowShouldNotOpenItsChildrenButShouldKeepTheirClosedState', () => {
    const project = makeProject('/tmp/expansion', { worktreeCount: 2 });
    const nodes = buildSidebarTree([project], [], {});
    const root = nodes[0];
    if (root === undefined) throw new Error('no project row');
    const projectKey = root.rowKey;
    const closedChild = root.children[1]?.rowKey ?? '';

    const closedParent = sidebarExpansion(nodes, new Set([projectKey, closedChild]));
    expect(closedParent.open).toEqual([]);
    expect(closedParent.closed).toEqual(new Set([projectKey, closedChild]));

    const openParent = sidebarExpansion(nodes, new Set([closedChild, 'gone']));
    expect(openParent.open.map((node) => node.rowKey)).toEqual([
      projectKey,
      root.children[0]?.rowKey,
      root.children[2]?.rowKey,
    ]);
    expect(openParent.closed).toEqual(new Set([closedChild]));
  });

  it('givenAProjectThatHasNotLoadedShouldNotCountAsSettled', () => {
    const project = makeProject('/tmp/settled');
    const nodes = (p: ProjectSnapshot) => buildSidebarTree([p], [], {});
    expect(isSettled(nodes(project))).toBe(false);
    // `markWorktreesLoadedForTesting()`: the snapshot has been read.
    expect(isSettled(nodes({ ...project, hasLoadedWorktrees: true }))).toBe(true);
  });

  it('givenAComputerThatHasNotReportedItsProjectsShouldNotCountAsSettled', () => {
    // With no computer rows (MESH-ONE), the computers themselves gate pruning closed rows.
    const running = { kind: 'connected', daemon: { kind: 'running' } } as const;
    const loading = makeMachine('studio', { state: running, hasLoadedProjects: false });
    expect(machinesSettled([loading])).toBe(false);
    expect(machinesSettled([{ ...loading, hasLoadedProjects: true }])).toBe(true);
    expect(machinesSettled([{ ...loading, state: { kind: 'disconnected' } }])).toBe(false);
    expect(machinesSettled([{ ...loading, isLocal: true }])).toBe(true);
  });

  it('givenARowShouldReportTheSelectionTheMacReports', () => {
    const project = makeProject('/tmp/select', { worktreeCount: 1 });
    const workspace = adoptingWorkspace('agent-0', worktreeContainer('wt-0'));
    const machine = makeMachine('m');
    const nodes = buildSidebarTree([project], [machine], { [project.projectId]: [workspace] });
    const [groupRow] = nodes;
    const checkout = groupRow?.children[0];
    const worktree = groupRow?.children[1];
    if (groupRow === undefined || checkout === undefined) throw new Error('missing rows');
    if (worktree === undefined) throw new Error('no worktree row');
    const workspaceRow = worktree.children[0];
    if (workspaceRow === undefined) throw new Error('no workspace row');

    expect(selectionFor(groupRow)).toEqual(
      selection.projectGroup(project.projectId, project.projectId),
    );
    expect(selectionFor(checkout)).toEqual(selection.project(project.projectId));
    expect(selectionFor(worktree)).toEqual(selection.worktree('wt-0', project.projectId));
    expect(selectionFor(workspaceRow)).toEqual(selection.workspace(workspace.id));
    expect(isSelectable(groupRow)).toBe(true);
    // A computer's Home has no row to select (MESH-ONE).
    expect(targetId(selection.environment(machine.id))).toBeNull();
    expect(targetId(selection.nav('agents'))).toBeNull();
    expect(targetId(selection.channel(project.projectId))).toBe(project.projectId);
    expect(targetId(selection.projectGroup(project.projectId, project.projectId))).toBe(
      projectGroupNodeId(project.projectId),
    );
    expect(
      sidebarAncestors((node) => node.id === workspace.id, nodes).map((node) => node.id),
    ).toEqual([projectGroupNodeId(project.projectId), 'wt-0']);
    expect(worktreeNode('wt-0', nodes)).toBe(worktree);
  });
});

describe('SidebarOutlineModelTests presentation', () => {
  it.each([
    ['Working', 'running', 'working', null, 'Working'],
    ['Permission', 'running', 'attention', 'Permission', 'Permission'],
    ['Question', 'running', 'attention', 'Question', 'Question'],
    ['Error', 'running', 'error', 'Error', 'Error'],
    ['Finished', 'running', 'finished', null, 'Finished'],
    ['Idle', 'running', 'idle', null, 'Idle'],
    ['Suspended', 'running', 'suspended', null, 'Suspended'],
    ['Stopped', 'running', 'stopped', null, 'Stopped'],
    ['Unknown', 'running', 'running', null, 'Running'],
    ['Unknown', 'broken', 'error', null, 'Broken'],
    ['Unknown', 'files', 'document', null, 'Files'],
  ] as const)(
    'chooses one glyph for %s / %s and reserves words for attention',
    (label, process, glyph, note, spoken) => {
      const state: WorkspaceRenderState = {
        id: 'sample',
        title: 'Sample',
        paneCount: 1,
        tabCount: 1,
        process,
        agentIds: process === 'files' ? [] : ['sample'],
        signal:
          process === 'files'
            ? null
            : { label, eventId: null, needsAttention: note !== null, detail: 'Details' },
      };
      const row = workspacePresentation(state);
      expect(row.glyph).toBe(glyph);
      expect(row.notes[0]?.text ?? null).toBe(note);
      expect(row.accessibilityLabel).toBe(
        process === 'files' ? 'Sample, Files' : `Sample, ${spoken}, Details`,
      );
    },
  );

  it('shows status unavailable until the manifest entry resolves', () => {
    const project = makeProject('/tmp/sample', { worktreeCount: 1 });
    const workspace = adoptingWorkspace('new-agent', worktreeContainer('wt-0'));
    const pending = workspaceRenderState(workspace, project);
    expect(pending.process).toBe('unresolved');
    expect(workspacePresentation(pending)).toMatchObject({
      glyph: 'unresolved',
      accessibilityLabel: 'new-agent, Status unavailable',
    });

    const running = workspaceRenderState(workspace, {
      ...project,
      rootAgents: [makeAgent('new-agent')],
    });
    expect(workspacePresentation(running)).toMatchObject({
      glyph: 'running',
      accessibilityLabel: 'new-agent, Running',
    });
  });

  it.each([
    ['working', 'question', 'Question'],
    ['question', 'permission', 'Permission'],
    ['error', 'question', 'Question'],
    ['broken', 'error', 'Error'],
    ['working', 'broken', 'Broken'],
    ['working', 'working', 'Working'],
  ] as const)('uses the highest priority across panes for %s / %s', (first, second, expected) => {
    const now = 100_000;
    const project = makeProject('/tmp/sample', { worktreeCount: 1 });
    const primary = adoptingWorkspace('primary', worktreeContainer('wt-0'));
    const split = splitPane(primary, 0, 'horizontal', agentContent('secondary'));
    if (split.leafId === null) throw new Error('missing pane');
    const { workspace } = newTab(split.workspace, split.leafId, fileContent('/tmp/example.txt'));
    const state = workspaceRenderState(
      workspace,
      {
        ...project,
        rootAgents: [
          sidebarSignalAgent('primary', first, now),
          sidebarSignalAgent('secondary', second, now),
        ],
      },
      now,
    );
    expect(state).toMatchObject({ title: 'primary', paneCount: 2, tabCount: 3 });
    const row = workspacePresentation(state);
    expect(row.accessibilityLabel.startsWith(`primary, ${expected}`)).toBe(true);
    expect(row.accessibilityLabel.endsWith(', 2 panes, 3 tabs')).toBe(true);
    if (second === 'permission' || second === 'question') {
      expect(row.accessibilityLabel).toContain(second + ' secondary-request');
    }
  });

  it('keeps the full branch and makes only populated or unread projects prominent', () => {
    expect(projectIsProminent(false, 0)).toBe(false);
    expect(projectIsProminent(true, 0)).toBe(true);
    expect(projectIsProminent(false, 1)).toBe(true);
    expect(displayBranch('pu/sample')).toBe('sample');
    expect(displayBranch('release/1.4')).toBe('release/1.4');
    expect(displayBranch('topic/pu/sample')).toBe('topic/pu/sample');

    // The project row is prominent; its checkout rows are not.
    const [quiet] = buildSidebarTree([makeProject('/tmp/quiet')], [], {});
    const [populated] = buildSidebarTree(
      [makeProject('/tmp/populated', { worktreeCount: 1 })],
      [],
      {},
    );
    if (quiet === undefined || populated === undefined) throw new Error('missing rows');
    expect(sidebarRowPresentation(quiet, false).nameIsMedium).toBe(false);
    expect(sidebarRowPresentation(populated, true).nameIsMedium).toBe(true);

    const project = makeProject('/tmp/sample');
    const worktree = makeWorktreeModel({
      id: 'wt-1',
      name: 'sample',
      branch: 'pu/sample',
      path: '/tmp/sample',
      status: 'active',
      agents: [],
    });
    const row = projectNode({ ...project, worktrees: [worktree] }, []).children[0];
    if (row === undefined) throw new Error('missing worktree');
    expect(sidebarRowPresentation(row, false)).toMatchObject({
      title: 'sample',
      tooltip: 'pu/sample',
      accessibilityLabel: 'pu/sample',
    });
  });

  it.each([
    [1, 'pu/sample, 1 agent'],
    [2, 'pu/sample, 2 agents'],
  ] as const)('includes the full branch and the count for %s collapsed agents', (count, label) => {
    const project = makeProject('/tmp/sample', { worktreeCount: 1 });
    const [worktree] = project.worktrees;
    if (worktree === undefined) throw new Error('missing worktree');
    const node = projectNode(
      {
        ...project,
        worktrees: [
          {
            ...worktree,
            branch: 'pu/sample',
            agents: Array.from({ length: count }, (_, index) =>
              makeAgent(`agent-${String(index)}`),
            ),
          },
        ],
      },
      [],
    ).children[0];
    if (node === undefined) throw new Error('missing worktree row');
    expect(sidebarRowPresentation(node, false).accessibilityLabel).toBe(label);
  });

  it.each(['permission', 'working'] as const)('rolls up %s only to a closed ancestor', (signal) => {
    const now = 100_000;
    const workspace = adoptingWorkspace('primary', worktreeContainer('wt-0'));
    const project = makeProject('/tmp/sample');
    const worktree = makeWorktreeModel({
      id: 'wt-0',
      name: 'sample',
      branch: 'pu/sample',
      path: '/tmp/sample',
      status: 'active',
      agents: [sidebarSignalAgent('primary', signal, now)],
    });
    const machine = makeMachine('Sample', { projects: [{ ...project, worktrees: [worktree] }] });
    // Project → worktree: the machine is no longer a level of the project tree.
    const root = buildSidebarTree([], [machine], { [project.projectId]: [workspace] }, now)[0];
    const child = root?.children[1];
    if (root === undefined || child === undefined) throw new Error('missing rows');
    const needsYou = { text: 'Needs you', tone: 'accent' };
    for (const node of [root, child]) {
      const closed = sidebarRowPresentation(node, false);
      expect(closed.notes.some(({ text }) => text === needsYou.text)).toBe(signal === 'permission');
      expect(closed.accessibilityLabel.includes(needsYou.text)).toBe(signal === 'permission');
      expect(sidebarRowPresentation(node, true).notes).not.toContainEqual(needsYou);
    }
    expect(sidebarRowPresentation(child, false).notes).toContainEqual({ text: '1', tone: 'quiet' });
    expect(sidebarRowPresentation(child, true).notes).toEqual([]);
  });
});

// MARK: - updateActiveProject routing (port of ActiveProjectRoutingTests.swift)

function localProject(
  root: string,
  agentIds: readonly string[] = [],
  worktreeId: string | null = null,
  worktreeAgentIds: readonly string[] = [],
): ProjectSnapshot {
  const base = makeProject(root, { machineId: null, rootAgentIds: agentIds });
  if (worktreeId === null) return base;
  const worktree = makeWorktreeModel({
    id: worktreeId,
    name: 'wt',
    path: '/tmp/wt',
    branch: 'main',
    status: 'active',
    agents: worktreeAgentIds.map((id) => makeAgent(id)),
  });
  return { ...base, worktrees: [worktree] };
}

/**
 * The registry's workspaces: one single-pane workspace per agent, mirroring what reconcile
 * produces for a project whose agents have never been grouped.
 */
function makeRegistry(projects: readonly ProjectSnapshot[]): WorkspacesByProject {
  const byProject: Record<string, Workspace[]> = {};
  for (const project of projects) {
    byProject[project.projectId] = [
      ...project.rootAgents.map((agent) => adoptingWorkspace(agent.id, PROJECT_ROOT)),
      ...project.worktrees.flatMap((worktree) =>
        worktree.agents.map((agent) => adoptingWorkspace(agent.id, worktreeContainer(worktree.id))),
      ),
    ];
  }
  return byProject;
}

/** `registry.workspaceId(forAgent:)`. */
function workspaceId(registry: WorkspacesByProject, agentId: string): string {
  for (const workspaces of Object.values(registry)) {
    const found = workspaces?.find((workspace) => workspace.id === `ws-${agentId}`);
    if (found !== undefined) return found.id;
  }
  return '';
}

const fresh: ActiveProjectState = { activeProjectRoot: null, activeSidebarSelection: null };
const at = (root: string): ActiveProjectState => ({ ...fresh, activeProjectRoot: root });

describe('ActiveProjectRoutingTests', () => {
  it('workspaceSelectionSetsActiveProjectRoot', () => {
    const projects = [localProject('/a', ['a1']), localProject('/b', ['b1'])];
    const registry = makeRegistry(projects);

    const state = updateActiveProject(fresh, selection.workspace(workspaceId(registry, 'b1')), {
      projects,
      workspacesByProject: registry,
    });

    expect(state.activeProjectRoot).toBe('/b');
  });

  it('worktreeSelectionSetsActiveProjectRoot', () => {
    const projects = [localProject('/a'), localProject('/b', [], 'wt-1')];

    const state = updateActiveProject(fresh, selection.worktree('wt-1'), {
      projects,
      workspacesByProject: {},
    });

    expect(state.activeProjectRoot).toBe('/b');
  });

  it('selects the clicked project if two hosts report the same worktree id', () => {
    const projects = [localProject('/a', [], 'wt-1'), localProject('/b', [], 'wt-1')];
    const state = updateActiveProject(fresh, selection.worktree('wt-1', '/b'), {
      projects,
      workspacesByProject: {},
    });
    expect(state.activeProjectRoot).toBe('/b');
  });

  it('projectSelectionSetsActiveProjectRoot', () => {
    const projects = [localProject('/a'), localProject('/b')];

    const state = updateActiveProject(fresh, selection.project('/b'), {
      projects,
      workspacesByProject: {},
    });

    expect(state.activeProjectRoot).toBe('/b');
  });

  it('navSelectionKeepsExistingActiveProject', () => {
    const state = updateActiveProject(at('/a'), selection.nav('dashboard'), {
      projects: [],
      workspacesByProject: {},
    });

    expect(state.activeProjectRoot).toBe('/a');
  });

  it('nilSelectionKeepsExistingActiveProject', () => {
    const state = updateActiveProject(at('/a'), null, { projects: [], workspacesByProject: {} });

    expect(state.activeProjectRoot).toBe('/a');
  });

  it('updateAlsoSetsActiveSidebarSelection', () => {
    const projects = [localProject('/a', ['a1'])];
    const registry = makeRegistry(projects);
    const wsId = workspaceId(registry, 'a1');

    const state = updateActiveProject(fresh, selection.workspace(wsId), {
      projects,
      workspacesByProject: registry,
    });

    expect(state.activeSidebarSelection).toEqual(selection.workspace(wsId));
  });

  it('unknownWorktreeIdPreservesActiveProjectRoot', () => {
    const projects = [localProject('/a'), localProject('/b')];

    const state = updateActiveProject(at('/a'), selection.worktree('nonexistent'), {
      projects,
      workspacesByProject: {},
    });

    expect(state.activeProjectRoot).toBe('/a');
  });

  it('unknownWorkspaceIdPreservesActiveProjectRoot', () => {
    const projects = [localProject('/a'), localProject('/b')];
    const registry = makeRegistry(projects);

    const state = updateActiveProject(at('/a'), selection.workspace('ws-nonexistent'), {
      projects,
      workspacesByProject: registry,
    });

    expect(state.activeProjectRoot).toBe('/a');
  });

  it('worktreeAgentWorkspaceRoutesThroughItsProject', () => {
    const projects = [localProject('/a'), localProject('/b', [], 'wt-1', ['wt-agent'])];
    const registry = makeRegistry(projects);

    const state = updateActiveProject(
      fresh,
      selection.workspace(workspaceId(registry, 'wt-agent')),
      { projects, workspacesByProject: registry },
    );

    expect(state.activeProjectRoot).toBe('/b');
  });
});

describe('OpenProjectActiveRootTests', () => {
  it('firstProjectSetsActiveProjectRoot', () => {
    const state = fresh;
    expect(state.activeProjectRoot).toBeNull();

    expect(initializeActiveProjectIfNeeded(state.activeProjectRoot, '/first')).toBe('/first');
  });

  it('secondProjectDoesNotOverrideActiveProjectRoot', () => {
    expect(initializeActiveProjectIfNeeded('/first', '/second')).toBe('/first');
  });
});
