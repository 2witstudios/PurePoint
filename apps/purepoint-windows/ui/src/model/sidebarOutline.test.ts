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
import {
  makeAgent,
  makeMachine,
  makeProject,
  projectRow,
  sidebarSignalAgent,
} from './sidebarFixtures.ts';
import { makeWorktreeModel } from './workspaceModel.ts';
import {
  checkoutNodes,
  computerNodeId,
  projectGroupNodeId,
  selection,
  type ProjectSnapshot,
  type SidebarNode,
} from './sidebarItem.ts';
import {
  buildSidebarTree,
  displayBranch,
  sidebarRowPresentation,
  workspaceRenderState,
  workspacePresentation,
  initializeActiveProjectIfNeeded,
  isSelectable,
  isSettled,
  machinesSettled,
  selectionFor,
  selectionMatches,
  sidebarAncestors,
  sidebarExpansion,
  targetId,
  updateActiveProject,
  worktreeNode,
  type ActiveProjectState,
  type WorkspacesByProject,
  projectCheckouts,
} from './sidebarOutline.ts';

// The sidebar's shared model: the tree, expansion and selection the outline draws.
// (Port of SidebarOutlineModelTests.swift.)

/** A project's row holding its one checkout's rows, as the tests read them. */
function projectNode(project: ProjectSnapshot, workspaces: readonly Workspace[]): SidebarNode {
  const { sessions, worktrees } = checkoutNodes(project, workspaces);
  return { ...projectRow(project), children: [...sessions, ...worktrees] };
}
describe('SidebarOutlineModelTests', () => {
  // MARK: - Tree

  it('givenAMachineShouldListItByNameAboveAddProject', () => {
    const machine = makeMachine('studio');
    const nodes = buildSidebarTree([], [machine], {});

    expect(nodes.map((node) => node.id)).toEqual([
      'section:machines',
      computerNodeId(machine.id),
      'section:projects',
      'add-project',
    ]);
    expect(isSelectable(nodes[0] as SidebarNode)).toBe(false);
    expect(isSelectable(nodes[1] as SidebarNode)).toBe(true);
    expect(selectionFor(nodes[1] as SidebarNode)).toEqual(selection.environment(machine.id));
    expect(targetId(selection.environment(machine.id))).toBe(computerNodeId(machine.id));
  });

  it('givenComputersShouldListEachByNameAboveTheProjectsHoldingItsRootSessions', () => {
    const running = { kind: 'connected', daemon: { kind: 'running' } } as const;
    const localHome = makeProject('/home/me', { machineId: null });
    const studioHome = makeProject('/home/studio', { machineId: 'studio' });
    const here = {
      ...makeMachine('Windows', { state: running, home: localHome }),
      id: 'local',
      isLocal: true,
    };
    const studio = makeMachine('studio', { state: running, home: studioHome });
    const project = makeProject('/tmp/p');
    const claude = adoptingWorkspace('home-claude', PROJECT_ROOT);
    const terminal = adoptingWorkspace('studio-terminal', PROJECT_ROOT);

    // This computer first, then the others by name, then the projects.
    const nodes = buildSidebarTree([project], [studio, here], {
      [localHome.projectId]: [claude],
      [studioHome.projectId]: [terminal],
    });
    expect(nodes.map((node) => node.id)).toEqual([
      'section:machines',
      computerNodeId(null),
      computerNodeId(studio.id),
      'section:projects',
      projectGroupNodeId(project.projectId),
    ]);
    const [, mine, theirs] = nodes;
    if (mine?.kind !== 'computer' || theirs?.kind !== 'computer') throw new Error('no computers');
    expect(sidebarRowPresentation(mine, true)).toMatchObject({
      title: 'Windows',
      glyph: 'computer',
      nameSize: 13,
      nameIsMedium: true,
    });
    expect(mine.canStart).toBe(true);
    expect(selectionFor(mine)).toEqual(selection.environment('local'));
    // Its root sessions sit under it, naming no computer: the row does.
    expect(mine.children.map((node) => node.id)).toEqual([claude.id]);
    expect(theirs.children.map((node) => node.id)).toEqual([terminal.id]);
    expect(sidebarRowPresentation(mine.children[0] as SidebarNode, true).badge).toBeUndefined();
    expect(isSettled(nodes.slice(0, 2))).toBe(true);
    // No Home yet: the row stays, with nothing to start there.
    const [bare] = buildSidebarTree([], [{ ...here, home: null }], {});
    expect(bare?.kind === 'computer' && bare.canStart).toBe(false);
  });

  it('givenAProjectShouldHoldItsWorktreesWithNoRowForItsMainCheckout', () => {
    const project = makeProject('/tmp/p', { worktreeCount: 1 });
    const nodes = buildSidebarTree([project], [], {});
    expect(nodes.map((node) => node.id)).toEqual([
      'section:projects',
      projectGroupNodeId(project.projectId),
    ]);
    expect(nodes[1]?.children.map((node) => node.id)).toEqual(['wt-0']);
  });

  it('givenAClosedRowShouldNotOpenItsChildrenButShouldKeepTheirClosedState', () => {
    const project = makeProject('/tmp/expansion', { worktreeCount: 2 });
    const nodes = buildSidebarTree([project], [], {});
    const root = nodes[1];
    if (root === undefined) throw new Error('no project row');
    const projectKey = root.rowKey;
    const closedChild = root.children[0]?.rowKey ?? '';

    const closedParent = sidebarExpansion(nodes, new Set([projectKey, closedChild]));
    expect(closedParent.open).toEqual([]);
    expect(closedParent.closed).toEqual(new Set([projectKey, closedChild]));

    const openParent = sidebarExpansion(nodes, new Set([closedChild, 'gone']));
    expect(openParent.open.map((node) => node.rowKey)).toEqual([
      projectKey,
      root.children[1]?.rowKey,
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
    const [, computer, , groupRow] = nodes;
    const worktree = groupRow?.children[0];
    if (computer === undefined || groupRow === undefined) throw new Error('missing rows');
    if (worktree === undefined) throw new Error('no worktree row');
    const workspaceRow = worktree.children[0];
    if (workspaceRow === undefined) throw new Error('no workspace row');

    expect(selectionFor(computer)).toEqual(selection.environment(machine.id));
    expect(selectionFor(groupRow)).toEqual(
      selection.projectGroup(project.projectId, project.projectId),
    );
    expect(selectionFor(worktree)).toEqual(selection.worktree('wt-0', project.projectId));
    expect(selectionFor(workspaceRow)).toEqual(selection.workspace(workspace.id));
    expect(isSelectable(groupRow)).toBe(true);
    // The project row is its main checkout: a checkout's selection lands on it.
    expect(selectionMatches(groupRow, selection.project(project.projectId))).toBe(true);
    expect(selectionMatches(computer, selection.environment(machine.id))).toBe(true);
    expect(targetId(null)).toBeNull();
    expect(targetId(selection.projectGroup(project.projectId, project.projectId))).toBe(
      projectGroupNodeId(project.projectId),
    );
    expect(
      sidebarAncestors((node) => node.id === workspace.id, nodes).map((node) => node.id),
    ).toEqual([projectGroupNodeId(project.projectId), 'wt-0']);
    expect(worktreeNode('wt-0', nodes)).toBe(worktree);
  });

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

  // An agent whose command exited 0 is done, not broken; one that failed says its
  // exit code, and one that ended with none is broken.
  it.each([
    [0, 'finished', 'Done'],
    [2, 'error', 'Failed (exit 2)'],
    [null, 'error', 'Broken'],
  ] as const)('shows an agent that ended with %s as %s', (exitCode, glyph, spoken) => {
    const project = makeProject('/tmp/sample');
    const workspace = adoptingWorkspace('job', worktreeContainer('wt-0'));
    const state = workspaceRenderState(workspace, {
      ...project,
      rootAgents: [{ ...makeAgent('job', 'broken'), exitCode }],
    });
    expect(workspacePresentation(state)).toMatchObject({
      glyph,
      accessibilityLabel: `job, ${spoken}`,
    });
  });

  // Done only when every agent has ended with 0: with one still working, the row shows
  // that one's status, whichever pane holds it. A failed one still wins.
  it.each([
    [0, true, 'working', 'Working'],
    [0, false, 'working', 'Working'],
    [2, true, 'error', 'Failed (exit 2)'],
    [2, false, 'error', 'Failed (exit 2)'],
  ] as const)(
    'shows an agent that ended with %s beside a working one (ended first: %s) as %s',
    (exitCode, endedFirst, glyph, spoken) => {
      const now = 100_000;
      const project = makeProject('/tmp/sample');
      const [first, second] = endedFirst ? ['job', 'live'] : ['live', 'job'];
      const split = splitPane(
        adoptingWorkspace(first, worktreeContainer('wt-0')),
        0,
        'horizontal',
        agentContent(second),
      );
      const state = workspaceRenderState(
        split.workspace,
        {
          ...project,
          rootAgents: [
            { ...makeAgent('job', 'broken'), exitCode },
            sidebarSignalAgent('live', 'working', now),
          ],
        },
        now,
      );
      expect(workspacePresentation(state)).toMatchObject({
        glyph,
        accessibilityLabel: `${first}, ${spoken}, 2 panes`,
      });
    },
  );

  it('keeps the full branch', () => {
    expect(displayBranch('pu/sample')).toBe('sample');
    expect(displayBranch('release/1.4')).toBe('release/1.4');
    expect(displayBranch('topic/pu/sample')).toBe('topic/pu/sample');

    // The project row is prominent; its checkout rows are not.
    const [, quiet] = buildSidebarTree([makeProject('/tmp/quiet')], [], {});
    const [, populated] = buildSidebarTree(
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
    // Project → worktree: the machine's row sits above, not over the project.
    // Machines, Sample, Projects, then the project.
    const root = buildSidebarTree([], [machine], { [project.projectId]: [workspace] }, now)[3];
    const child = root?.children[0];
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

describe('projectCheckouts local name (MESH-NAME)', () => {
  it('given no local machine snapshot, should place local checkouts at the name it is given', () => {
    const project = makeProject('/tmp/named');
    const [checkout] = projectCheckouts([project], [], { kind: 'online' }, 'studio-pc');
    expect(checkout?.location.name).toBe('studio-pc');
    const [unnamed] = projectCheckouts([project], []);
    expect(unnamed?.location.name).toBe('This PC');
  });
});
