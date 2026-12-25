// Port of apps/purepoint-macos/purepoint-macosTests/WorkspaceRegistryTests.swift (WIN-6.2).
//
// Each title keeps the Swift test function name. The layout file is an in-memory
// `WorkspacePersistence` (WIN-6.3 ports the real one); "another Mac" writing the file is a write to
// it with a new modification time. The two AppState cases test `resolvePendingWorkspaceSelection`,
// the registry half of `AppState.resolvePendingWorkspaceSelection`.

import { describe, expect, it } from 'vitest';
import {
  adoptingWorkspace,
  agentContent,
  browserContent,
  fileContent,
  focusedSurface,
  locationOfAgent,
  paneCount,
  setSurfaceContent,
  splitPane,
  surfaceById,
  tabCount,
  workspaceAgentIds,
  type Workspace,
} from '../model/workspace';
import { makeAgentModel, makeWorktreeModel, type AgentModel } from '../model/workspaceModel';
import {
  ManualScheduler,
  MemoryWorkspacePersistence,
  type MemoryDocument,
} from './workspaceRegistry.fixtures';
import { WorkspaceRegistry, resolvePendingWorkspaceSelection } from './workspaceRegistry';

const root = '/tmp/pp-registry-tests';

function agent(id: string): AgentModel {
  return makeAgentModel({
    id,
    name: id,
    agentType: 'claude',
    status: 'running',
    prompt: '',
    startedAt: '',
  });
}

function newRegistry(persistence = new MemoryWorkspacePersistence()): WorkspaceRegistry {
  return new WorkspaceRegistry({ persistence, scheduler: new ManualScheduler() });
}

function makeRegistry(
  projectRoot: string,
  agents: string[],
  persistence = new MemoryWorkspacePersistence(),
): WorkspaceRegistry {
  const registry = newRegistry(persistence);
  registry.reconcile(projectRoot, agents.map(agent), []);
  return registry;
}

function required<T>(value: T | null | undefined): T {
  expect(value).not.toBeNull();
  expect(value).not.toBeUndefined();
  return value as T;
}

function ws(registry: WorkspaceRegistry, id: string): Workspace {
  return required(registry.workspace(id));
}

function ids(registry: WorkspaceRegistry, projectRoot = root): string[] {
  return registry.workspaces(projectRoot).map((workspace) => workspace.id);
}

function killedAgents(registry: WorkspaceRegistry): string[] {
  const killed: string[] = [];
  registry.onCloseAgent = (_, agentId) => killed.push(agentId);
  return killed;
}

/** Write `workspaces` as another Mac working on this project would. */
function writeLayoutFromAnotherMac(
  persistence: MemoryWorkspacePersistence,
  workspaces: Workspace[],
  projectRoot: string,
): void {
  const data = required(persistence.documentData(workspaces, null));
  persistence.writeFile(persistence.filePath(projectRoot), data);
}

describe('WorkspaceRegistryTests', () => {
  const worktree = (agents: AgentModel[]) =>
    makeWorktreeModel({
      id: 'wt-1',
      name: 'wt-1',
      path: '/tmp/wt-1',
      branch: 'pu/wt-1',
      status: 'active',
      agents,
    });

  it('removingAWorktreeDropsTheBrowserLeftOpenInIt', () => {
    const registry = newRegistry();
    registry.reconcile(root, [], [worktree([agent('ag-a')])]);
    registry.newTab('ws-ag-a', 0, browserContent('T-1', null));
    registry.reconcile(root, [], [worktree([])], true);
    expect(ids(registry)).toEqual(['ws-ag-a']);

    // Not reported by its machine just now (offline, loading, a snapshot): nothing is dropped.
    registry.reconcile(root, [], []);
    expect(ids(registry)).toEqual(['ws-ag-a']);

    registry.reconcile(root, [], [], true);

    expect(ids(registry)).toEqual([]);
  });

  it('removingAWorktreeKeepsATabWithUnsavedEdits', () => {
    const registry = newRegistry();
    registry.reconcile(root, [], [worktree([agent('ag-a')])]);
    const tab = required(registry.newTab('ws-ag-a', 0, fileContent('/tmp/wt-1/a.md')));
    const session = registry.fileTabs.session('ws-ag-a', tab, '/tmp/wt-1/a.md');
    Object.defineProperty(session, 'hasUnsavedChanges', { value: true });

    registry.reconcile(root, [], [], true);

    expect(ids(registry)).toEqual(['ws-ag-a']);
  });

  it('aDroppedWorkspaceIsSavedOnce', () => {
    const persistence = new MemoryWorkspacePersistence();
    const registry = newRegistry(persistence);
    registry.reconcile(root, [], [worktree([agent('ag-a')])]);
    registry.newTab('ws-ag-a', 0, browserContent('T-1', null));
    registry.saveAll();

    registry.reconcile(root, [], [], true);
    expect(registry.hasPendingSave(root)).toBe(true);
    registry.saveAll();
    expect(persistence.loadForRegistry(root)).toEqual([]);

    registry.reconcile(root, [], [], true);
    expect(registry.hasPendingSave(root)).toBe(false);
  });

  it('aLayoutAdoptedInTheSamePassKeepsAWorktreeTheStatusDoesNotListYet', () => {
    const project = root + '-adopted-worktree';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    registry.saveAll();
    const theirs = adoptingWorkspace('ag-gone', { kind: 'worktree', worktreeId: 'wt-new' });
    writeLayoutFromAnotherMac(
      persistence,
      [ws(registry, 'ws-ag-a'), setSurfaceContent(theirs, browserContent('T-1', null), 0)],
      project,
    );

    registry.reconcile(project, [agent('ag-a')], [], true);
    expect(ids(registry, project)).toEqual(['ws-ag-a', 'ws-ag-gone']);

    // Nothing new to adopt: this status is the later word.
    registry.reconcile(project, [agent('ag-a')], [], true);
    expect(ids(registry, project)).toEqual(['ws-ag-a']);
  });

  // MARK: - Reservations

  it('pendingReservationDoesNotAdoptUnrelatedAgent', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.reserveSurface(root, 'ws-ag-a', 0);

    registry.reconcile(root, [agent('ag-a'), agent('ag-x')], []);

    expect(ids(registry)).toEqual(['ws-ag-a']);
    expect(registry.workspaceIdForAgent('ag-x')).toBeNull();
  });

  it('fulfillingByAgentIdPlacesTheBoundAgentNotTheFirstLiveOne', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.split('ws-ag-a', 0, 'vertical');
    const newTab = required(focusedSurface(ws(registry, 'ws-ag-a'))).id;
    registry.reserveSurface(root, 'ws-ag-a', newTab);

    registry.reconcile(root, [agent('ag-a'), agent('ag-x'), agent('ag-new')], []);
    registry.fulfillReservation(root, 'ws-ag-a', newTab, 'ag-new');

    expect(surfaceById(ws(registry, 'ws-ag-a'), newTab)?.content).toEqual(agentContent('ag-new'));
    expect(registry.workspaceIdForAgent('ag-x')).toBe('ws-ag-x');
    expect(ids(registry)).toEqual(['ws-ag-a', 'ws-ag-x']);
  });

  it('releasedReservationLetDeferredAgentsSurface', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.reserveSurface(root, 'ws-ag-a', 0);
    registry.reconcile(root, [agent('ag-a'), agent('ag-x')], []);

    registry.releaseReservation(root, 'ws-ag-a', 0);

    expect(registry.workspaceIdForAgent('ag-x')).toBe('ws-ag-x');
  });

  // MARK: - setAgent

  it('bindingAnAgentRemovesItsOtherTabClaims', () => {
    const registry = makeRegistry(root, ['ag-a', 'ag-b']);
    registry.split('ws-ag-b', 0, 'vertical');
    const newTab = required(focusedSurface(ws(registry, 'ws-ag-b'))).id;

    registry.setAgent('ag-a', 'ws-ag-b', newTab);

    expect(registry.workspaceIdForAgent('ag-a')).toBe('ws-ag-b');
    expect(registry.workspace('ws-ag-a')).toBeNull();
    expect(workspaceAgentIds(ws(registry, 'ws-ag-b'))).toEqual(['ag-b', 'ag-a']);
  });

  it('bindingAnAgentAlreadyInAnotherTabOfTheSameWorkspaceMovesIt', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const newTab = required(registry.newTab('ws-ag-a', 0));

    registry.setAgent('ag-a', 'ws-ag-a', newTab);

    const workspace = ws(registry, 'ws-ag-a');
    expect(workspaceAgentIds(workspace)).toEqual(['ag-a']);
    expect(surfaceById(workspace, newTab)?.content).toEqual(agentContent('ag-a'));
    expect(tabCount(workspace)).toBe(1);
  });

  // MARK: - Tabs

  it('closingATabKillsOnlyItsAgent', () => {
    const registry = makeRegistry(root, ['ag-a', 'ag-b']);
    registry.setAgent('ag-b', 'ws-ag-a', required(registry.newTab('ws-ag-a', 0)));
    const killed = killedAgents(registry);

    const tab = required(locationOfAgent(ws(registry, 'ws-ag-a'), 'ag-b')).surfaceId;
    registry.closeTab('ws-ag-a', tab);

    expect(killed).toEqual(['ag-b']);
    expect(workspaceAgentIds(ws(registry, 'ws-ag-a'))).toEqual(['ag-a']);
  });

  it('closingTheLastTabDropsTheWorkspace', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.activeWorkspaceId = 'ws-ag-a';
    const killed = killedAgents(registry);

    registry.closeTab('ws-ag-a', 0);

    expect(killed).toEqual(['ag-a']);
    expect(registry.workspace('ws-ag-a')).toBeNull();
    expect(registry.activeWorkspaceId).toBeNull();
  });

  it('closingTheLastAgentTabKeepsAWorkspaceThatStillHasAFileTab', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.newTab('ws-ag-a', 0, fileContent('/tmp/x.md'));

    registry.closeTab('ws-ag-a', 0);
    registry.reconcile(root, [], []);

    expect(ws(registry, 'ws-ag-a').panes[0]?.tabs.map((tab) => tab.content)).toEqual([
      fileContent('/tmp/x.md'),
    ]);
  });

  it('closingTheLastAgentTabBesideAnEmptyTabDropsTheWorkspaceAtOnce', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.newTab('ws-ag-a', 0);

    registry.closeTab('ws-ag-a', 0);

    expect(registry.workspace('ws-ag-a')).toBeNull();
  });

  it('anEmptyTabWaitingForASpawnKeepsItsWorkspace', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const pending = required(registry.newTab('ws-ag-a', 0));
    registry.reserveSurface(root, 'ws-ag-a', pending);

    registry.closeTab('ws-ag-a', 0);
    registry.reconcile(root, [], []);
    registry.fulfillReservation(root, 'ws-ag-a', pending, 'ag-new');

    expect(workspaceAgentIds(ws(registry, 'ws-ag-a'))).toEqual(['ag-new']);
  });

  it('closingAWorkspaceKillsItsAgentsAndRemovesFileOnlyWorkspacesToo', () => {
    const registry = makeRegistry(root, ['ag-a']);
    registry.newTab('ws-ag-a', 0, fileContent(null));
    const killed = killedAgents(registry);

    registry.closeWorkspace('ws-ag-a');

    expect(killed).toEqual(['ag-a']);
    expect(registry.workspace('ws-ag-a')).toBeNull();
  });

  it('fileTabSessionsLiveUntilTheirTabCloses', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const fileTab = required(registry.newTab('ws-ag-a', 0, fileContent(null)));
    const session = registry.fileTabs.session('ws-ag-a', fileTab, null);

    registry.selectTab('ws-ag-a', 0);
    expect(registry.fileTabs.existingSession('ws-ag-a', fileTab)).toBe(session);

    registry.closeTab('ws-ag-a', fileTab);
    expect(registry.fileTabs.existingSession('ws-ag-a', fileTab)).toBeNull();
  });

  it('activatingAWorkspaceRecordsItInTheSavedLayout', () => {
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(root, ['ag-a', 'ag-b'], persistence);
    registry.activeWorkspaceId = 'ws-ag-b';
    registry.saveAll();

    const data = required(persistence.readFile(persistence.filePath(root)));
    const document = JSON.parse(data) as MemoryDocument;
    expect(document.activeWorkspaceId).toBe('ws-ag-b');
  });

  it('closingAPaneKillsEveryAgentInItsTabs', () => {
    const registry = makeRegistry(root, ['ag-a', 'ag-b', 'ag-c']);
    registry.split('ws-ag-a', 0, 'vertical');
    const split = ws(registry, 'ws-ag-a');
    const newLeaf = split.focusedLeafId;
    registry.setAgent('ag-b', 'ws-ag-a', required(focusedSurface(split)).id);
    registry.setAgent('ag-c', 'ws-ag-a', required(registry.newTab('ws-ag-a', newLeaf)));
    const killed = killedAgents(registry);

    registry.closePane('ws-ag-a', newLeaf);

    expect(new Set(killed)).toEqual(new Set(['ag-b', 'ag-c']));
    expect(paneCount(ws(registry, 'ws-ag-a'))).toBe(1);
  });

  // MARK: - Layout written by another Mac

  it('givenAnotherMacSplitAPaneShouldPlaceItsNewAgentInThatPane', () => {
    const project = root + '-split';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    const theirs = splitPane(ws(registry, 'ws-ag-a'), 0, 'vertical').workspace;
    const tab = required(focusedSurface(theirs)).id;
    writeLayoutFromAnotherMac(persistence, [theirs], project);

    const spawned = { ...agent('ag-new'), placement: { workspace: 'ws-ag-a', surface: tab } };
    registry.reconcile(project, [agent('ag-a'), spawned], []);

    expect(ids(registry, project)).toEqual(['ws-ag-a']);
    expect(surfaceById(ws(registry, 'ws-ag-a'), tab)?.content).toEqual(agentContent('ag-new'));
  });

  it('givenAnotherMacWroteTheLayoutASaveShouldAdoptItNotOverwriteIt', () => {
    const project = root + '-save';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    const theirs = splitPane(ws(registry, 'ws-ag-a'), 0, 'vertical').workspace;
    writeLayoutFromAnotherMac(persistence, [theirs], project);
    const written = persistence.readFile(persistence.filePath(project));

    registry.saveAll();

    expect(paneCount(ws(registry, 'ws-ag-a'))).toBe(2);
    expect(persistence.readFile(persistence.filePath(project))).toBe(written);
  });

  it('givenLayoutFileDeletedASaveShouldWriteItAgain', () => {
    const project = root + '-deleted';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    registry.saveAll();
    persistence.removeFile(persistence.filePath(project));
    registry.split('ws-ag-a', 0, 'vertical');

    registry.saveAll();

    const restored = persistence.loadForRegistry(project);
    const restoredA = required(restored.find((workspace) => workspace.id === 'ws-ag-a'));
    expect(paneCount(restoredA)).toBe(2);
  });

  it('givenAnotherMacChangedADifferentWorkspaceASaveShouldKeepBothChanges', () => {
    const project = root + '-merge';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a', 'ag-b'], persistence);
    registry.saveAll();
    const theirs = registry
      .workspaces(project)
      .map((workspace) =>
        workspace.id === 'ws-ag-b' ? splitPane(workspace, 0, 'vertical').workspace : workspace,
      );
    writeLayoutFromAnotherMac(persistence, theirs, project);
    registry.split('ws-ag-a', 0, 'vertical');

    registry.saveAll(); // conflicts, merges
    registry.saveAll(); // writes the merged layout

    expect(paneCount(ws(registry, 'ws-ag-a'))).toBe(2);
    expect(paneCount(ws(registry, 'ws-ag-b'))).toBe(2);
    expect(persistence.loadForRegistry(project).map(paneCount)).toEqual([2, 2]);
  });

  it('givenBothMacsChangedTheSameWorkspaceOneSaveShouldKeepThisMacsNewTabOnDisk', () => {
    const project = root + '-same';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    registry.saveAll();
    const theirs = registry
      .workspaces(project)
      .map((workspace, index) =>
        index === 0 ? splitPane(workspace, 0, 'horizontal').workspace : workspace,
      );
    writeLayoutFromAnotherMac(persistence, theirs, project);
    registry.split('ws-ag-a', 0, 'vertical');
    const tab = required(focusedSurface(ws(registry, 'ws-ag-a'))).id;

    registry.saveNow(project); // as a spawn does: conflicts, merges, writes

    expect(surfaceById(ws(registry, 'ws-ag-a'), tab)?.content).toEqual({ kind: 'empty' });
    const onDisk = required(persistence.loadForRegistry(project)[0]);
    expect(surfaceById(onDisk, tab)?.content).toEqual({ kind: 'empty' });
    expect(registry.hasPendingSave(project)).toBe(false);
  });

  it('givenAnotherMacsLayoutNamesAnAgentThisMacHasNotSeenYetItsTabShouldWaitForTheManifest', () => {
    const project = root + '-unseen';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    registry.saveAll();
    const theirs = splitPane(
      ws(registry, 'ws-ag-a'),
      0,
      'vertical',
      agentContent('ag-new'),
    ).workspace;
    writeLayoutFromAnotherMac(persistence, [theirs], project);

    registry.adoptLocalLayoutIfChanged(project); // the file watcher, before the manifest

    expect(workspaceAgentIds(ws(registry, 'ws-ag-a'))).toEqual(['ag-a', 'ag-new']);
    registry.reconcile(project, [agent('ag-a'), agent('ag-new')], []);
    expect(workspaceAgentIds(ws(registry, 'ws-ag-a'))).toEqual(['ag-a', 'ag-new']);
    // A manifest without it means the agent exited: its tab goes.
    registry.reconcile(project, [agent('ag-a')], []);
    expect(workspaceAgentIds(ws(registry, 'ws-ag-a'))).toEqual(['ag-a']);
  });

  it('givenAnotherMacSplitsAgainBeforeTheManifestCatchesUpItsNewTabShouldSurvive', () => {
    const project = root + '-unseen-twice';
    const persistence = new MemoryWorkspacePersistence();
    const registry = makeRegistry(project, ['ag-a'], persistence);
    registry.saveAll();
    let theirs = splitPane(ws(registry, 'ws-ag-a'), 0, 'vertical', agentContent('ag-z')).workspace;
    writeLayoutFromAnotherMac(persistence, [theirs], project);
    registry.adoptLocalLayoutIfChanged(project);
    // Before this Mac's manifest lists ag-z, the other Mac splits again for its next spawn.
    theirs = splitPane(theirs, theirs.focusedLeafId, 'horizontal').workspace;
    const tab = required(focusedSurface(theirs)).id;
    writeLayoutFromAnotherMac(persistence, [theirs], project);

    registry.adoptLocalLayoutIfChanged(project);

    expect(surfaceById(ws(registry, 'ws-ag-a'), tab)?.content).toEqual({ kind: 'empty' });
    expect(workspaceAgentIds(ws(registry, 'ws-ag-a'))).toEqual(['ag-a', 'ag-z']);
    expect(registry.hasPendingSave(project)).toBe(false);
  });

  it('givenOwnSavesShouldNotBeMistakenForAnotherMacs', () => {
    const project = root + '-own';
    const registry = makeRegistry(project, ['ag-a']);
    registry.saveAll();
    registry.split('ws-ag-a', 0, 'vertical');

    registry.adoptLocalLayoutIfChanged(project);

    expect(paneCount(ws(registry, 'ws-ag-a'))).toBe(2);
  });

  // MARK: - Pending workspace restore

  it('pendingWorkspaceSurvivesUntilItsProjectReconciles', () => {
    const registry = newRegistry();
    const pending = { pendingId: 'ws-ag-a', awaitingLocalProjects: false, localProjectIds: [root] };

    const before = resolvePendingWorkspaceSelection(registry, pending);
    expect(before.selectedId).toBeNull();
    expect(before.pendingId).toBe('ws-ag-a');

    registry.reconcile(root, [agent('ag-a')], []);

    const after = resolvePendingWorkspaceSelection(registry, pending);
    expect(after.selectedId).toBe('ws-ag-a');
    expect(after.pendingId).toBeNull();
    expect(after.activeProjectRoot).toBe(root);
  });

  it('pendingWorkspaceClearsOnceAllProjectsReconciledWithoutIt', () => {
    const registry = newRegistry();
    const pending = { pendingId: 'ws-gone', awaitingLocalProjects: false, localProjectIds: [root] };

    registry.reconcile(root, [agent('ag-a')], []);

    const result = resolvePendingWorkspaceSelection(registry, pending);
    expect(result.selectedId).toBeNull();
    expect(result.pendingId).toBeNull();
  });
});

describe('WorkspaceRegistry store', () => {
  it('publishes the canonical workspaces through its Zustand store', () => {
    const registry = newRegistry();
    const seen: string[][] = [];
    const unsubscribe = registry.store.subscribe((state) =>
      seen.push((state.workspacesByProject[root] ?? []).map((workspace) => workspace.id)),
    );

    registry.reconcile(root, [agent('ag-a')], []);
    registry.setFocus('ws-ag-a', 0); // already focused: no publish
    unsubscribe();

    expect(seen).toEqual([[], ['ws-ag-a']]);
  });

  it('debounces local saves and writes once when the timer fires', () => {
    const persistence = new MemoryWorkspacePersistence();
    const scheduler = new ManualScheduler();
    const registry = new WorkspaceRegistry({ persistence, scheduler });
    registry.reconcile(root, [agent('ag-a')], []);
    registry.split('ws-ag-a', 0, 'vertical');
    expect(registry.hasPendingSave(root)).toBe(true);
    expect(persistence.readFile(persistence.filePath(root))).toBeNull();

    scheduler.flush();

    expect(registry.hasPendingSave(root)).toBe(false);
    expect(persistence.loadForRegistry(root).map(paneCount)).toEqual([2]);
  });

  it('reports a layout that cannot be restored and keeps the manifest for a retry', () => {
    let fail = true;
    const persistence = new MemoryWorkspacePersistence();
    const registry = new WorkspaceRegistry({
      persistence,
      scheduler: new ManualScheduler(),
      loadWorkspaces: (projectRoot) => {
        if (fail) throw new Error('migration failed');
        return persistence.loadForRegistry(projectRoot);
      },
    });

    registry.reconcile(root, [agent('ag-a')], []);
    expect(registry.layoutErrorsByProject[root]).toBe(
      "Could not restore this project's layout: migration failed",
    );
    expect(registry.workspaces(root)).toEqual([]);

    fail = false;
    registry.reconcile(root, [agent('ag-a')], []);
    expect(registry.layoutErrorsByProject[root]).toBeUndefined();
    expect(ids(registry)).toEqual(['ws-ag-a']);
  });
});

// Browser tabs in panes (moved from the workspace command tests: these drive the registry).
describe('browser tabs', () => {
  function closedBrowserTabs(registry: WorkspaceRegistry): string[] {
    const closed: string[] = [];
    registry.onCloseBrowserTab = (projectRoot, tabId) => {
      expect(projectRoot).toBe(root);
      closed.push(tabId);
    };
    return closed;
  }

  it('openBrowser shows a new browser in a tab, and updateBrowser records its tab and page', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const surfaceId = registry.newTab('ws-ag-a', 0);
    expect(surfaceId).not.toBeNull();
    const id = surfaceId as number;

    registry.openBrowser('ws-ag-a', id);
    expect(focusedSurface(ws(registry, 'ws-ag-a'))?.content).toEqual(browserContent(null, null));

    registry.updateBrowser('ws-ag-a', id, 'tab-7', 'http://localhost:3000/');
    expect(focusedSurface(ws(registry, 'ws-ag-a'))?.content).toEqual(
      browserContent('tab-7', 'http://localhost:3000/'),
    );
  });

  it('updateBrowser leaves a tab that shows something else by now alone', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const id = registry.newTab('ws-ag-a', 0) as number;

    registry.updateBrowser('ws-ag-a', id, 'tab-7', 'http://localhost:3000/');

    expect(focusedSurface(ws(registry, 'ws-ag-a'))?.content).toEqual({ kind: 'empty' });
  });

  it('closing the last pane tab showing a browser tab closes it on the daemon', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const closed = closedBrowserTabs(registry);
    const first = registry.newTab('ws-ag-a', 0, browserContent('tab-1', null)) as number;
    // A second pane tab on the same browser tab (a reload of the layout, a hand edit).
    const second = registry.newTab('ws-ag-a', 0, browserContent('tab-1', null)) as number;

    registry.closeTab('ws-ag-a', first);
    expect(closed).toEqual([]);

    registry.closeTab('ws-ag-a', second);
    expect(closed).toEqual(['tab-1']);
  });

  it('a browser tab that never opened one closes nothing', () => {
    const registry = makeRegistry(root, ['ag-a']);
    const closed = closedBrowserTabs(registry);
    const id = registry.newTab('ws-ag-a', 0, browserContent()) as number;

    registry.closeTab('ws-ag-a', id);

    expect(closed).toEqual([]);
  });

  it("openBrowserBesideAgent opens a loopback link in a new tab of the agent's workspace", () => {
    const registry = makeRegistry(root, ['ag-a']);

    expect(registry.openBrowserBesideAgent('ag-a', 'http://localhost:5173/')).toBe(true);
    expect(focusedSurface(ws(registry, 'ws-ag-a'))?.content).toEqual(
      browserContent(null, 'http://localhost:5173/'),
    );
    expect(registry.openBrowserBesideAgent('ag-unknown', 'http://localhost/')).toBe(false);
  });

  it('twoCheckoutsWithOneWorkspaceIdStayApart', () => {
    const [here, there] = ['/tmp/here', '/tmp/there'];
    const persistence = new MemoryWorkspacePersistence();
    const shared = { ...adoptingWorkspace('ag-a', { kind: 'projectRoot' }), id: 'ws-x' };
    for (const project of [here, there]) writeLayoutFromAnotherMac(persistence, [shared], project);
    const registry = newRegistry(persistence);
    for (const project of [here, there]) registry.reconcile(project, [agent('ag-a')], []);
    const [first] = ids(registry, here);
    const second = required(ids(registry, there)[0]);
    expect(first).toBe('ws-x');
    expect(second).not.toBe('ws-x');
    expect(registry.projectRoot('ws-x')).toBe(here);
    expect(registry.projectRoot(second)).toBe(there);

    // A change reaches only the one it is for, whose layout keeps the saved ID.
    registry.newTab(second, 0);
    registry.activeWorkspaceId = second;
    registry.saveAll();
    const saved = (project: string) =>
      JSON.parse(required(persistence.readFile(persistence.filePath(project)))) as MemoryDocument;
    expect(tabCount(ws(registry, 'ws-x'))).toBe(1);
    expect(tabCount(ws(registry, second))).toBe(2);
    expect(saved(there).workspaces.map((w) => [w.id, tabCount(w)])).toEqual([['ws-x', 2]]);
    expect(saved(there).activeWorkspaceId).toBe('ws-x');
    expect(saved(here).workspaces.map((w) => [w.id, tabCount(w)])).toEqual([['ws-x', 1]]);

    // Commands and other apps use the saved ID; the app's own stays the same through both.
    const answer = registry.applyWorkspaceCommand(there, {
      caller: null,
      workspace: 'ws-x',
      command: { action: 'snapshot', all: true },
    });
    expect(answer.snapshot?.id).toBe('ws-x');
    expect(answer.snapshot?.on_screen).toBe(true);
    expect(answer.snapshot?.panes[0]?.tabs.length).toBe(2);
    writeLayoutFromAnotherMac(
      persistence,
      [shared, { ...adoptingWorkspace('ag-b', { kind: 'projectRoot' }), id: 'ws-y' }],
      there,
    );
    registry.reconcile(there, [agent('ag-a'), agent('ag-b')], []);
    expect(ids(registry, there)).toEqual([second, 'ws-y']);
    expect(registry.activeWorkspaceId).toBe(second);
  });

  it('anAgentAdoptedBesideARenamedWorkspaceGetsAFreeId', () => {
    const [here, there] = ['/tmp/here', '/tmp/there'];
    const persistence = new MemoryWorkspacePersistence();
    // `ws-ag-a` no longer holds the agent it is named after, on either checkout.
    const shared = { ...adoptingWorkspace('ag-b', { kind: 'projectRoot' }), id: 'ws-ag-a' };
    for (const project of [here, there]) writeLayoutFromAnotherMac(persistence, [shared], project);
    const registry = newRegistry(persistence);
    for (const project of [here, there]) {
      registry.reconcile(project, [agent('ag-a'), agent('ag-b')], []);
    }
    const all = [...ids(registry, here), ...ids(registry, there)];
    expect(all.length).toBe(4);
    expect(new Set(all).size).toBe(4);
  });
});
