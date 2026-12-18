// AppState (WIN-6.0): project management, following the daemon's project list, active project
// routing, pending selections, event dispatch, machines and the sidebar projections.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ProjectsChanged } from '../services/subscriptions';

const listeners = new Map<string, (event: { payload: unknown }) => void>();
const invoke = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: unknown) => invoke(command, args),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: (event: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(event, handler);
    return Promise.resolve(() => {
      listeners.delete(event);
    });
  },
}));

const { AppState, isTooBroadProjectRoot } = await import('./appState');
const { MeshFollower } = await import('../services/meshStream');
const { WorkspaceRegistry } = await import('./workspaceRegistry');
const { ManualScheduler, MemoryWorkspacePersistence } =
  await import('./workspaceRegistry.fixtures');
const { makeAgentModel } = await import('../model/workspaceModel');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;
type ProjectState = import('./projectState').ProjectState;
type MachineDirectory = import('./appState').MachineDirectory;
type MachineState = import('./appState').MachineState;
type Machine = import('./appState').Machine;

const tick = () =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, 0);
  });

function memoryStorage() {
  const map = new Map<string, string>();
  return {
    map,
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
    removeItem: (key: string) => {
      map.delete(key);
    },
  };
}

const agent = (id: string) =>
  makeAgentModel({
    id,
    name: id,
    agentType: 'claude',
    status: 'running',
    prompt: '',
    startedAt: '',
  });

function setup(answer: (request: Request) => Response = () => ({ type: 'ok' })) {
  const registry = new WorkspaceRegistry({
    persistence: new MemoryWorkspacePersistence(),
    scheduler: new ManualScheduler(),
  });
  const requests: Request[] = [];
  const started: string[] = [];
  const storage = memoryStorage();
  // The hub-side project settings (MESH-PROJ.6) go to the local daemon through the mesh follower.
  const meshSent: Request[] = [];
  const mesh = new MeshFollower({
    status: () => Promise.resolve({ type: 'error', code: 'NOT_IN_MESH', message: 'not in a mesh' }),
    request: (request) => {
      meshSent.push(request);
      return Promise.resolve({ type: 'ok' });
    },
    start: () => Promise.resolve(false),
    stop: () => Promise.resolve(false),
    onMessage: () => () => undefined,
  });
  const app = new AppState({
    registry,
    client: {
      send: (request) => {
        requests.push(request);
        return Promise.resolve(answer(request));
      },
    },
    startProject: (project) => started.push(project.projectRoot),
    followsLocalDaemon: false,
    storage,
    homeDirectory: 'C:\\Users\\me',
    mesh,
  });
  return { app, registry, requests, started, storage, mesh, meshSent };
}

beforeEach(() => {
  listeners.clear();
  invoke.mockReset();
  invoke.mockResolvedValue(true);
});

describe('AppState project management', () => {
  it('opens a project once, starts it and makes it active if none is', () => {
    const { app, started } = setup();
    expect(app.isLoaded).toBe(false);
    expect(app.activeSidebarSelection).toEqual({ kind: 'nav', item: 'dashboard' });
    app.openProject('C:\\a');
    app.openProject('C:\\a');
    app.openProject('C:\\b');
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\a', 'C:\\b']);
    expect(started).toEqual(['C:\\a', 'C:\\b']);
    expect(app.activeProjectRoot).toBe('C:\\a');
    expect(app.projects[0]?.owner).toBe(app);
  });

  it('closes a project: forgets it and moves the active project on', () => {
    const { app, registry } = setup();
    app.openProject('C:\\a');
    app.openProject('C:\\b');
    registry.reconcile('C:\\a', [agent('ag-1')], []);
    expect(app.closeProject('C:\\a')).toBe(true);
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\b']);
    expect(registry.workspacesByProject['C:\\a']).toBeUndefined();
    expect(app.activeProjectRoot).toBe('C:\\b');
    expect(app.closeProject('C:\\missing')).toBe(false);
  });

  it('keeps a Point Guard folder followed after it leaves the sidebar', () => {
    const { app } = setup();
    app.updatePointGuardRoot('C:\\pg\\.\\sub\\..');
    expect(app.pointGuardRoot).toBe('C:\\pg');
    app.openProject('C:\\pg');
    expect(app.isPointGuardFolder('C:\\pg')).toBe(true);
    expect(app.closeProject('C:\\pg')).toBe(false);
    expect(app.projectState('C:\\pg')).not.toBeNull();
    app.updatePointGuardRoot('');
    expect(app.pointGuardRoot).toBeNull();
  });

  it('removes a project through the daemon', async () => {
    const { app, requests } = setup(() => ({
      type: 'project_removed',
      removed: true,
      project_root: 'C:\\a',
      suspended: [],
      killed: [],
    }));
    app.updatePointGuardRoot('C:\\a');
    app.openProject('C:\\a');
    const project = app.projects[0] as ProjectState;
    await app.removeProject(project);
    expect(requests).toEqual([
      { type: 'remove_project', project_root: 'C:\\a', suspend_agents: true },
    ]);
    expect(app.projects).toEqual([]);
    expect(app.projectState(project.projectRoot)).toBe(project);
  });

  it('shows a local removal failure from the sidebar action', async () => {
    const { wireCallbacks } = await import('../views/sidebar/sidebarOutlineViewCallbacks');
    const { app } = setup((request) => {
      if (request.type === 'remove_project') throw new Error('connection closed');
      return { type: 'ok' };
    });
    app.openProject('C:\\a');
    const project = app.projects[0] as ProjectState;
    const showError = vi.spyOn(app, 'showError');

    wireCallbacks(app, { select() {} }).onRemoveProject?.(project.projectId);
    await tick();

    expect(app.projects).toContain(project);
    expect(showError).toHaveBeenCalledWith('Could not remove a: connection closed');
  });

  describe('Convert… (migrate_worktrees)', () => {
    const report = (overrides: Record<string, unknown> = {}) => ({
      applied: false,
      alreadyMigrated: false,
      backup: 'C:\\a\\.pu\\manifest.v1.json',
      worktrees: [
        {
          worktreeId: 'wt-1',
          branch: 'pu/one',
          previousBase: 'main',
          parentWorktreeId: null,
          disposition: 'converted',
        },
      ],
      ...overrides,
    });

    function convertSetup(recoveryNeeded: boolean) {
      const harness = setup((request) =>
        request.type === 'migrate_worktrees'
          ? {
              type: 'worktree_migration',
              project_root: request.project_root,
              report: report({ applied: request.apply === true }),
              recovery_needed: recoveryNeeded,
            }
          : { type: 'ok' },
      );
      harness.app.openProject('C:\\a');
      const project = harness.app.projects[0] as ProjectState;
      project.store.setState({ worktreeMigrationRequired: true });
      return { ...harness, project };
    }

    const migrations = (requests: Request[]) =>
      requests.filter((request) => request.type === 'migrate_worktrees');

    it('previews, then converts and reloads the project, with no notice', async () => {
      const { wireCallbacks } = await import('../views/sidebar/sidebarOutlineViewCallbacks');
      const { app, project, requests } = convertSetup(false);
      const showError = vi.spyOn(app, 'showError');
      const callbacks = wireCallbacks(app, { select() {} });

      const preview = await callbacks.onPreviewWorktreeMigration?.(project.projectId);
      expect(preview).toEqual({ worktreeCount: 1, backup: 'C:\\a\\.pu\\manifest.v1.json' });
      expect(migrations(requests)).toEqual([
        { type: 'migrate_worktrees', project_root: 'C:\\a', apply: false },
      ]);
      // A preview changes nothing.
      expect(project.snapshot().worktreeMigrationRequired).toBe(true);

      requests.length = 0;
      callbacks.onConvertWorktrees?.(project.projectId);
      await tick();
      expect(migrations(requests)).toEqual([
        { type: 'migrate_worktrees', project_root: 'C:\\a', apply: true },
      ]);
      expect(project.snapshot().worktreeMigrationRequired).toBe(false);
      // The project reloads its status.
      expect(requests.some((request) => request.type === 'status')).toBe(true);
      expect(showError).not.toHaveBeenCalled();
    });

    it('tells the user to relaunch only when agents were waiting to be recovered', async () => {
      const { wireCallbacks } = await import('../views/sidebar/sidebarOutlineViewCallbacks');
      const { app, project } = convertSetup(true);
      const showError = vi.spyOn(app, 'showError');
      wireCallbacks(app, { select() {} }).onConvertWorktrees?.(project.projectId);
      await tick();
      expect(showError).toHaveBeenCalledWith(
        'a converted. Some agents in this project were waiting to be recovered. ' +
          'Relaunch PurePoint once to recover them.',
      );
    });

    it('given an already converted manifest, should just reload without asking', async () => {
      const { wireCallbacks } = await import('../views/sidebar/sidebarOutlineViewCallbacks');
      const { app, requests } = setup((request) =>
        request.type === 'migrate_worktrees'
          ? {
              type: 'worktree_migration',
              project_root: request.project_root,
              report: report({ alreadyMigrated: true, backup: null, worktrees: [] }),
              recovery_needed: false,
            }
          : { type: 'ok' },
      );
      app.openProject('C:\\a');
      const project = app.projects[0] as ProjectState;
      project.store.setState({ worktreeMigrationRequired: true });

      const preview = await wireCallbacks(app, { select() {} }).onPreviewWorktreeMigration?.(
        project.projectId,
      );
      expect(preview).toBeNull();
      expect(migrations(requests)).toHaveLength(1);
      expect(project.snapshot().worktreeMigrationRequired).toBe(false);
    });

    it('shows a failed conversion like other failed project actions', async () => {
      const { wireCallbacks } = await import('../views/sidebar/sidebarOutlineViewCallbacks');
      const { app } = setup((request) =>
        request.type === 'migrate_worktrees'
          ? { type: 'error', code: 'IO', message: 'disk full' }
          : { type: 'ok' },
      );
      app.openProject('C:\\a');
      const project = app.projects[0] as ProjectState;
      const showError = vi.spyOn(app, 'showError');
      const callbacks = wireCallbacks(app, { select() {} });

      expect(await callbacks.onPreviewWorktreeMigration?.(project.projectId)).toBeNull();
      expect(showError).toHaveBeenLastCalledWith('Could not convert a: disk full');
      callbacks.onConvertWorktrees?.(project.projectId);
      await tick();
      expect(showError).toHaveBeenCalledTimes(2);
    });
  });

  it('refuses roots that are too broad', () => {
    expect(isTooBroadProjectRoot('C:\\', null)).toBe(true);
    expect(isTooBroadProjectRoot('c:', null)).toBe(true);
    expect(isTooBroadProjectRoot('/', null)).toBe(true);
    expect(isTooBroadProjectRoot('C:\\Users', 'C:\\Users\\me')).toBe(true);
    expect(isTooBroadProjectRoot('c:/users/ME/', 'C:\\Users\\me')).toBe(true);
    expect(isTooBroadProjectRoot('C:\\Users\\me\\code', 'C:\\Users\\me')).toBe(false);
    expect(isTooBroadProjectRoot('C:\\Users\\meet', 'C:\\Users\\me')).toBe(false);
  });

  it('moves a whole project by its ID and sends the order to the hub-side settings', () => {
    const { app, requests, meshSent } = setup();
    for (const root of ['C:\\a', 'C:\\b', 'C:\\c']) app.openProject(root);
    app.applyLocalProjects(['C:\\a', 'C:\\b', 'C:\\c']);
    const [a, b, c] = app.projectGroups.map((group) => group.id);
    if (a === undefined || b === undefined || c === undefined) throw new Error('missing groups');
    requests.length = 0;

    app.moveProjectGroup(c, 0);
    expect(app.projectGroups.map((group) => group.id)).toEqual([c, a, b]);
    app.moveProjectGroupBefore(a, null);
    expect(app.projectGroups.map((group) => group.id)).toEqual([c, b, a]);
    // The order is the hub-side one (MESH-PROJ.6): each move sends the whole order, and the
    // daemon's own project list is not reordered.
    expect(meshSent).toEqual([
      { type: 'project_settings_update', change: { kind: 'order', order: [c, a, b] } },
      { type: 'project_settings_update', change: { kind: 'order', order: [c, b, a] } },
    ]);
    expect(requests.filter((request) => request.type === 'reorder_projects')).toEqual([]);
  });

  it('puts the order back and says why when the daemon refuses a move', async () => {
    const { app, mesh } = setup();
    for (const root of ['C:\\a', 'C:\\b']) app.openProject(root);
    app.applyLocalProjects(['C:\\a', 'C:\\b']);
    const [a, b] = app.projectGroups.map((group) => group.id);
    if (a === undefined || b === undefined) throw new Error('missing groups');
    mesh.handle({
      type: 'project_settings',
      settings: { version: 1, order: [a, b], projects: {} },
    });
    const refusing = new MeshFollower({
      status: () => Promise.resolve({ type: 'error', code: 'NOT_IN_MESH', message: 'x' }),
      request: () =>
        Promise.resolve({
          type: 'error',
          code: 'PEER_UNREACHABLE',
          message: 'The hub did not answer.',
        }),
      start: () => Promise.resolve(false),
      stop: () => Promise.resolve(false),
      onMessage: () => () => undefined,
    });
    refusing.handle({
      type: 'project_settings',
      settings: { version: 1, order: [a, b], projects: {} },
    });
    const showError = vi.fn();
    const refused = new AppState({ followsLocalDaemon: false, storage: null, mesh: refusing });
    for (const root of ['C:\\a', 'C:\\b']) refused.openProject(root);
    refused.applyLocalProjects(['C:\\a', 'C:\\b']);
    refused.showError = showError;
    refused.moveProjectGroup(b, 0);
    expect(refused.store.getState().projectGroupOrder).toEqual([b, a]);
    await vi.waitFor(() => {
      expect(refused.store.getState().projectGroupOrder).toEqual([a, b]);
    });
    expect(showError).toHaveBeenCalledWith('The hub did not answer.');
  });
});

describe('AppState project identities (MESH-PROJ.1)', () => {
  const inventory =
    (projects: readonly Record<string, unknown>[]): ((request: Request) => Response) =>
    (request) =>
      (request.type === 'inventory'
        ? { type: 'inventory', project_root: null, projects, worktrees: [] }
        : { type: 'ok' }) as Response;

  it('applies the identities a push carries without asking the inventory', () => {
    const { app, requests } = setup();
    app.handleProjectsChanged({
      projects: ['C:\\a', 'C:\\b'],
      identities: [
        { project_root: 'C:\\a', project_id: 'p-repo', remote_key: 'github.com/o/repo' },
        { project_root: 'C:\\b', project_id: 'p-repo', remote_key: 'github.com/o/repo' },
      ],
    });
    expect(app.projectGroups.map((group) => [group.id, group.checkouts.length])).toEqual([
      ['p-repo', 2],
    ]);
    expect(requests.some((request) => request.type === 'inventory')).toBe(false);
  });

  it('regroups on an identity-only push with the same roots', () => {
    const { app } = setup();
    const push = (b: string) => {
      app.handleProjectsChanged({
        projects: ['C:\\a', 'C:\\b'],
        identities: [
          { project_root: 'C:\\a', project_id: 'p-repo' },
          { project_root: 'C:\\b', project_id: b },
        ],
      });
    };
    push('p-repo');
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo']);
    const revision = app.store.getState().projectRevision;
    push('p-fork');
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo', 'p-fork']);
    expect(app.store.getState().projectRevision).toBeGreaterThan(revision);
  });

  it('reads identities from the inventory when a push has none (an older daemon)', async () => {
    const { app, requests } = setup(
      inventory([
        { project_root: 'C:\\a', name: 'a', available: true, project_id: 'p-repo' },
        { project_root: 'C:\\b', name: 'b', available: true, project_id: 'p-repo' },
      ]),
    );
    app.handleProjectsChanged({ projects: ['C:\\a', 'C:\\b'] });
    await tick();
    expect(requests).toContainEqual({ type: 'inventory', kind: 'projects' });
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo']);
  });

  it('keeps one project per ProjectKey when no identity is reported anywhere', async () => {
    const { app } = setup(
      inventory([
        { project_root: 'C:\\a', name: 'a', available: true },
        { project_root: 'C:\\b', name: 'b', available: true },
      ]),
    );
    app.handleProjectsChanged({ projects: ['C:\\a', 'C:\\b'] });
    await tick();
    expect(app.projectGroups.map((group) => group.id)).toEqual(
      app.projects.map((project) => project.projectId),
    );
  });

  it('keeps the last-known identity of a root a report leaves out', () => {
    const { app } = setup();
    app.handleProjectsChanged({
      projects: ['C:\\a'],
      identities: [{ project_root: 'C:\\a', project_id: 'p-repo' }],
    });
    app.handleProjectsChanged({ projects: ['C:\\a'], identities: [] });
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo']);
  });

  it('keeps a checkout in its project when a report names no project ID', () => {
    const { app } = setup();
    const push = (entry: Record<string, string>) => {
      app.handleProjectsChanged({
        projects: ['C:\\a', 'C:\\b'],
        identities: [
          { project_root: 'C:\\a', project_id: 'p-repo' },
          { project_root: 'C:\\b', ...entry },
        ],
      });
    };
    push({ project_id: 'p-repo' });
    // A transient git error, then an entry with no identity fields at all.
    push({ git_identity_error: 'index.lock exists' });
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo']);
    push({});
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo']);
    // A different ID still moves it (origin changed).
    push({ project_id: 'p-fork' });
    expect(app.projectGroups.map((group) => group.id)).toEqual(['p-repo', 'p-fork']);
  });
});

describe('AppState following the daemon project list', () => {
  it('opens joined projects, closes removed ones and takes the daemon order', () => {
    const { app } = setup();
    app.applyLocalProjects(['C:\\a', 'C:\\b']);
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\a', 'C:\\b']);
    app.applyLocalProjects(['C:\\c', 'C:\\b']);
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\c', 'C:\\b']);
    app.applyLocalProjects(['C:\\b', 'C:\\c', 'C:\\']);
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\b', 'C:\\c']);
  });

  it('resumes agents only for the first list after a session restore', () => {
    const { app } = setup();
    app.restoreProjects();
    app.applyLocalProjects(['C:\\a']);
    app.applyLocalProjects(['C:\\a', 'C:\\b']);
    expect(app.projects[0]?.keepsSuspendedAgentsOnNextOpen).toBe(false);
    expect(app.projects[1]?.keepsSuspendedAgentsOnNextOpen).toBe(true);
  });

  it('imports the legacy open-projects list once', () => {
    const { app, storage } = setup();
    storage.setItem('PurePointOpenProjects', JSON.stringify(['C:\\legacy']));
    app.restoreProjects();
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\legacy']);
    expect(storage.getItem('PurePointOpenProjects')).toBeNull();
  });

  it('follows the daemon list through the projects subscription and its event', async () => {
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    const app = new AppState({
      registry,
      client: { send: () => Promise.resolve({ type: 'ok' }) },
      startProject: () => {},
      storage: memoryStorage(),
    });
    const stop = await app.connect();
    app.restoreProjects();
    expect(invoke).toHaveBeenCalledWith('subscriptions_start_projects', undefined);
    listeners.get('projects-changed')?.({ payload: { projects: ['C:\\x'] } });
    expect(app.projects.map((p) => p.projectRoot)).toEqual(['C:\\x']);
    stop();
    expect(listeners.size).toBe(0);
  });
});

describe('AppState routing and selection', () => {
  it('routes sidebar selections to their project', () => {
    const { app, registry } = setup();
    app.openProject('C:\\a');
    app.openProject('C:\\b');
    registry.reconcile('C:\\b', [agent('ag-1')], []);
    app.updateActiveProject({ kind: 'workspace', id: 'ws-ag-1' });
    expect(app.activeProjectRoot).toBe('C:\\b');
    app.updateActiveProject({ kind: 'nav', item: 'agents' });
    expect(app.activeProjectRoot).toBe('C:\\b');
    expect(app.activeSidebarSelection).toEqual({ kind: 'nav', item: 'agents' });
    app.updateActiveProject({ kind: 'project', id: 'C:\\a' });
    expect(app.activeProjectRoot).toBe('C:\\a');
  });

  it('resolves a pending workspace once the registry has it, and drops one that never appears', () => {
    const { app, registry, storage } = setup();
    storage.setItem(
      'purepoint.workspaceSelection.v1',
      JSON.stringify({ activeWorkspaceId: 'ws-ag-1' }),
    );
    expect(app.restoreActiveWorkspace()).toBe('ws-ag-1');
    app.openProject('C:\\a');
    app.openProject('C:\\b');
    expect(app.resolvePendingWorkspaceSelection()).toBeNull();
    expect(app.pendingSelectWorkspaceId).toBe('ws-ag-1');
    registry.reconcile('C:\\b', [agent('ag-1')], []);
    expect(app.resolvePendingWorkspaceSelection()).toBe('ws-ag-1');
    expect(app.pendingSelectWorkspaceId).toBeNull();
    expect(app.activeProjectRoot).toBe('C:\\b');

    app.pendingSelectWorkspaceId = 'ws-gone';
    registry.reconcile('C:\\a', [], []);
    expect(app.resolvePendingWorkspaceSelection()).toBeNull();
    expect(app.pendingSelectWorkspaceId).toBeNull();
  });

  it('answers cross-project queries', () => {
    const { app } = setup();
    app.openProject('C:\\a');
    const project = app.projects[0] as ProjectState;
    project.applyStatusEvent(
      [
        {
          id: 'wt-1',
          name: 'wt',
          path: 'C:\\Users\\u\\.pu\\worktrees\\a-1a2b3c4d\\wt-1',
          branch: 'b',
          baseBranch: null,
          status: 'active',
          createdAt: '',
          agents: {
            w: {
              id: 'w',
              name: 'w',
              agentType: 'claude',
              status: 'running',
              prompt: null,
              startedAt: '',
              suspended: false,
              sessionId: 'sess-1',
            },
          },
        },
      ],
      [],
    );
    return tick().then(() => {
      expect(app.agent('w')?.id).toBe('w');
      expect(app.projectStateForAgent('w')).toBe(project);
      expect(app.projectStateForWorktree('wt-1')).toBe(project);
      expect(app.agentIdForSession('sess-1')).toBe('w');
      expect(app.worktreeIdForPath('c:/users/u/.pu/worktrees/a-1a2b3c4d/wt-1/')).toBe('wt-1');
      expect(app.client('w')).toBe(project.client);
      expect(app.projectSnapshots()[0]).toMatchObject({
        projectId: 'C:\\a',
        hasLoadedWorktrees: false,
      });
      expect(app.store.getState().projectRevision).toBeGreaterThan(0);
    });
  });

  it('roots palette definitions at the pane project first', () => {
    const { app, registry } = setup();
    app.openProject('C:\\a');
    app.openProject('C:\\b');
    registry.reconcile('C:\\b', [agent('ag-1')], []);
    expect(app.paletteProjectRoots('ws-ag-1')).toEqual(['C:\\b', 'C:\\a']);
    expect(app.paletteProjectRoots('ws-none')).toEqual(['C:\\a', 'C:\\b']);
    expect(app.fileRoot('ws-ag-1')).toBe('C:\\b');
  });
});

describe('AppState backend events', () => {
  it('forwards status, manifest, subscription, workspace and daemon events', async () => {
    const { app, registry } = setup();
    app.openProject('C:\\a');
    const project = app.projects[0] as ProjectState;
    const applied = vi.spyOn(project, 'applyStatusEvent');
    const manifest = vi.spyOn(project, 'handleManifestChanged').mockImplementation(() => {});
    const lost = vi.spyOn(project, 'handleSubscriptionState').mockImplementation(() => {});
    const workspace = vi.spyOn(registry, 'applyWorkspaceCommand');
    await app.connect();
    listeners.get('status-event')?.({
      payload: { projectRoot: 'C:\\a', worktrees: [], agents: [] },
    });
    listeners.get('status-event')?.({
      payload: { projectRoot: 'C:\\z', worktrees: [], agents: [] },
    });
    listeners.get('manifest-changed')?.({ payload: { projectRoot: 'C:\\a' } });
    listeners.get('subscription-state')?.({
      payload: { kind: 'status', projectRoot: 'C:\\a', state: 'daemon_lost' },
    });
    listeners.get('workspace-event')?.({
      payload: {
        projectRoot: 'C:\\a',
        requestId: 'w1',
        caller: 'ag-1',
        workspace: null,
        command: { action: 'split_pane', side: 'right' },
      },
    });
    listeners.get('daemon-state')?.({
      payload: { state: 'failed', kind: 'io', message: 'pipe broke' },
    });
    expect(applied).toHaveBeenCalledTimes(1);
    expect(manifest).toHaveBeenCalledTimes(1);
    expect(lost).toHaveBeenCalledTimes(1);
    expect(workspace).toHaveBeenCalledWith('C:\\a', {
      caller: 'ag-1',
      workspace: null,
      command: { action: 'split_pane', side: 'right' },
    });
    expect(app.daemonError).toBeNull();
    expect(app.store.getState().daemonConnection.state).toBe('failed');
  });

  it('applies a workspace event to the project it names and answers it', async () => {
    const { app, registry } = setup();
    app.openProject('C:\\a');
    registry.reconcile('C:\\a', [agent('ag-1')], []);
    registry.activeWorkspaceId = 'ws-ag-1';
    await app.connect();
    invoke.mockResolvedValue(true);
    const event = (projectRoot: string, requestId: string) => ({
      payload: {
        projectRoot,
        requestId,
        caller: null,
        workspace: null,
        command: { action: 'split_pane', side: 'right' },
      },
    });

    listeners.get('workspace-event')?.(event('C:\\b', 'w1'));
    expect(Object.keys(registry.workspace('ws-ag-1')?.panes ?? {})).toHaveLength(1);
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_answer_workspace', {
      projectRoot: 'C:\\b',
      requestId: 'w1',
      answer: expect.objectContaining({ outcome: 'not_found' }) as unknown,
      machineId: null,
    });

    listeners.get('workspace-event')?.(event('C:\\a', 'w2'));
    expect(Object.keys(registry.workspace('ws-ag-1')?.panes ?? {})).toHaveLength(2);
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_answer_workspace', {
      projectRoot: 'C:\\a',
      requestId: 'w2',
      answer: expect.objectContaining({
        outcome: 'applied',
        message: 'Split p0; new empty pane p1 is to the right.',
      }) as unknown,
      machineId: null,
    });
  });

  it('clears the missing daemon banner once it connects and preserves unrelated errors', () => {
    const { app } = setup();
    const failed = {
      state: 'failed',
      kind: 'binary_not_found',
      message: 'Daemon binary not found',
    } as const;
    app.handleDaemonState(failed);
    expect(app.daemonError).toBe('Daemon binary not found');
    app.handleDaemonState({ state: 'starting' });
    expect(app.daemonError).toBe('Daemon binary not found');
    app.handleDaemonState({ state: 'connected', pid: 1, launched: true });
    expect(app.daemonError).toBeNull();

    app.handleDaemonState(failed);
    app.setDaemonError('Could not save the project order.');
    app.handleDaemonState({ state: 'connected', pid: 1, launched: true });
    expect(app.daemonError).toBe('Could not save the project order.');
  });

  it("keeps the local daemon's protocol from its health report while it is connected", async () => {
    const { app } = setup((request) =>
      request.type === 'health'
        ? {
            type: 'health_report',
            pid: 1,
            uptime_seconds: 1,
            protocol_version: 24,
            projects: [],
            agent_count: 0,
          }
        : { type: 'ok' },
    );
    expect(app.store.getState().localDaemonProtocol).toBeNull();
    app.handleDaemonState({ state: 'connected', pid: 1, launched: true });
    await Promise.resolve();
    await Promise.resolve();
    expect(app.store.getState().localDaemonProtocol).toBe(24);
    app.handleDaemonState({ state: 'idle' });
    expect(app.store.getState().localDaemonProtocol).toBeNull();
  });

  it('suspends and shuts down on quit only when this app launched the daemon', async () => {
    const { app, requests } = setup();
    app.openProject('C:\\a');
    await app.shutdownWithSuspend();
    expect(requests).toEqual([]);
    app.handleDaemonState({ state: 'connected', pid: 1, launched: true });
    await app.shutdownWithSuspend();
    // Connecting also asks the daemon its protocol (`health`, for the project-placement gate).
    expect(requests.filter((request) => request.type !== 'health')).toEqual([
      { type: 'suspend', project_root: 'C:\\a', target: 'all' },
      { type: 'shutdown' },
    ]);
  });
});

describe('AppState machines', () => {
  function fakeDirectory(machines: Machine[]) {
    const states: {
      connected: number;
      disconnected: number;
      machine: Machine;
      pushes: ProjectsChanged[];
    }[] = [];
    const directory: MachineDirectory = {
      displayPath: '%USERPROFILE%\\.pu\\machines.json',
      load: () => Promise.resolve([...machines]),
      add: (name, sshHost, id) => Promise.resolve({ id: id ?? 'new', name, sshHost }),
      remove: () => Promise.resolve(),
      setTrusted: (id, trusted) => {
        const index = machines.findIndex((machine) => machine.id === id);
        const machine = machines[index];
        if (machine === undefined) return Promise.reject(new Error(`no machine ${id}`));
        const next = { ...machine, trusted };
        machines.splice(index, 1, next);
        return Promise.resolve(next);
      },
      isUserDisconnected: (id) => id === 'off',
      makeState: (machine) => {
        const record = { connected: 0, disconnected: 0, machine, pushes: [] as ProjectsChanged[] };
        states.push(record);
        const state: MachineState = {
          get machine() {
            return record.machine;
          },
          projects: [],
          snapshot: () => ({
            id: record.machine.id,
            name: record.machine.name,
            sshHost: record.machine.sshHost,
            state: { kind: 'disconnected' },
            statusText: '',
            actionError: null,
            isStartingDaemon: false,
            hiddenProjectCount: 0,
            hiddenCountRevision: 0,
            hasLoadedProjects: false,
            projects: [],
          }),
          update: (from) => {
            record.machine = from;
          },
          connect: () => {
            record.connected += 1;
          },
          disconnect: () => {
            record.disconnected += 1;
          },
          hideProject: () => {},
          removeProject: () => Promise.resolve(),
          client: { send: () => Promise.reject(new Error('no daemon')) },
          startDaemon: () => {},
          showHiddenProjects: () => {},
          dismissError: () => {},
          openProject: () => Promise.resolve(),
          handleProjectsChanged: (event) => {
            record.pushes.push(event);
          },
        };
        return state;
      },
    };
    return { directory, states };
  }

  it('connects registered machines, updates changed ones and drops removed ones', async () => {
    const machines: Machine[] = [
      { id: 'm1', name: 'Box', sshHost: 'box' },
      { id: 'off', name: 'Off', sshHost: 'off' },
    ];
    const { directory, states } = fakeDirectory(machines);
    const app = new AppState({
      machines: directory,
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    await app.loadMachines();
    expect(app.machines.map((m) => m.machine.id)).toEqual(['m1', 'off']);
    expect(states.map((s) => s.connected)).toEqual([1, 0]);
    machines.splice(0, 2, { id: 'm1', name: 'Renamed', sshHost: 'box' });
    await app.reloadMachines();
    expect(app.machines.map((m) => m.machine.name)).toEqual(['Renamed']);
    expect(states[1]?.disconnected).toBe(1);
    expect(app.machineSnapshots()[0]?.name).toBe('Renamed');
  });

  it('given trusted SSH turned on, should save it and update that machine (D-H5)', async () => {
    const machines: Machine[] = [{ id: 'm1', name: 'Box', sshHost: 'box' }];
    const { directory, states } = fakeDirectory(machines);
    const app = new AppState({
      machines: directory,
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    await app.loadMachines();
    const [box] = app.machines;
    if (box === undefined) throw new Error('no machine');
    await app.setMachineTrusted(box, true);
    expect(machines[0]?.trusted).toBe(true);
    expect(states[0]?.machine.trusted).toBe(true);
    expect(app.store.getState().toast).toBeNull();
  });

  it('given trusted SSH cannot be saved, should say so and leave the machine as it was', async () => {
    const { directory, states } = fakeDirectory([{ id: 'm1', name: 'Box', sshHost: 'box' }]);
    const app = new AppState({
      machines: { ...directory, setTrusted: () => Promise.reject(new Error('registry locked')) },
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    await app.loadMachines();
    const [box] = app.machines;
    if (box === undefined) throw new Error('no machine');
    await app.setMachineTrusted(box, true);
    expect(states[0]?.machine.trusted).toBeUndefined();
    expect(app.store.getState().toast).toBe('Could not trust Box for SSH: registry locked');
  });

  it("hands a computer's projects push to that computer, not to this PC (C16)", async () => {
    const { directory, states } = fakeDirectory([{ id: 'M1', name: 'Box', sshHost: 'box' }]);
    const app = new AppState({
      machines: directory,
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    await app.loadMachines();
    const push = { machineId: 'm1', projects: ['/srv/pp'], identities: [] };
    app.handleProjectsChanged(push);
    expect(states[0]?.pushes).toEqual([push]);
    expect(app.projects).toEqual([]);
  });

  it('ignores a projects push from a computer that is gone', async () => {
    const machines: Machine[] = [{ id: 'm1', name: 'Box', sshHost: 'box' }];
    const { directory, states } = fakeDirectory(machines);
    const app = new AppState({
      machines: directory,
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    await app.loadMachines();
    machines.splice(0, 1);
    await app.reloadMachines();
    app.handleProjectsChanged({ machineId: 'm1', projects: ['/srv/pp'], identities: [] });
    app.handleProjectsChanged({ machineId: 'never', projects: ['/srv/pp'], identities: [] });
    expect(states[0]?.pushes).toEqual([]);
    expect(app.projects).toEqual([]);
  });

  it('logs a registry that cannot be read', async () => {
    const log = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { directory } = fakeDirectory([]);
    const app = new AppState({
      machines: { ...directory, load: () => Promise.reject(new Error('bad json')) },
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    try {
      await app.reloadMachines();
      expect(app.daemonError).toBeNull();
      expect(log).toHaveBeenCalledWith(
        '[Daemon] reading machines from %USERPROFILE%\\.pu\\machines.json: bad json',
      );
    } finally {
      log.mockRestore();
    }
  });

  it("routes a machine's status events to its project, not a local one with the same root", async () => {
    const { ProjectState: Project } = await import('./projectState');
    const remote = new Project({
      projectRoot: '/srv/app',
      machineId: 'm1',
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    const local = new Project({
      projectRoot: '/srv/app',
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    const { directory } = fakeDirectory([{ id: 'm1', name: 'Box', sshHost: 'box' }]);
    const app = new AppState({
      machines: {
        ...directory,
        makeState: (machine, owner) => ({
          ...directory.makeState(machine, owner),
          projects: [remote],
        }),
      },
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
      startProject: () => undefined,
      followsLocalDaemon: false,
    });
    app.store.setState({ projects: [local] });
    await app.loadMachines();
    const remoteApply = vi.spyOn(remote, 'applyStatusEvent');
    const localApply = vi.spyOn(local, 'applyStatusEvent');
    app.handleStatusEvent({ projectRoot: '/srv/app', machineId: 'm1', worktrees: [], agents: [] });
    expect(remoteApply).toHaveBeenCalledOnce();
    expect(localApply).not.toHaveBeenCalled();
    app.handleStatusEvent({ projectRoot: '/srv/app', worktrees: [], agents: [] });
    expect(localApply).toHaveBeenCalledOnce();
    expect(app.projectState('machine:m1:/srv/app')).toBe(remote);
  });
  it('routes Home events to the owning machine when local and remote scopes share a path', async () => {
    const { ProjectState: Project } = await import('./projectState');
    const scope = '/private/home-state';
    const info = {
      type: 'machine_home',
      scope,
      cwd: '/users/example',
      available: true,
    } as const;
    const remote = new Project({
      projectRoot: scope,
      homeInfo: info,
      machineId: 'm1',
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    const { directory } = fakeDirectory([{ id: 'm1', name: 'Box', sshHost: 'box' }]);
    const app = new AppState({
      machines: {
        ...directory,
        makeState: (machine, owner) => ({
          ...directory.makeState(machine, owner),
          homeWorkspace: remote,
        }),
      },
      storage: memoryStorage(),
      client: { send: () => Promise.resolve(info) },
      startProject: () => undefined,
    });
    const local = await app.discoverLocalHome();
    await app.loadMachines();
    const manifestChanged = vi.spyOn(local, 'handleManifestChanged').mockImplementation(() => {});
    const status = {
      id: 'ag-home-new',
      name: 'Terminal',
      agent_type: 'terminal',
      status: 'running',
      pid: 12,
      exit_code: null,
      idle_seconds: null,
      worktree_id: null,
      started_at: '',
      suspended: false,
    } as const;

    app.handleStatusEvent({ projectRoot: scope, machineId: 'm1', worktrees: [], agents: [status] });
    await tick();
    expect(remote.rootAgents.map((candidate) => candidate.id)).toEqual([status.id]);
    expect(local.rootAgents).toEqual([]);
    app.handleStatusEvent({
      projectRoot: scope,
      worktrees: [],
      agents: [{ ...status, id: 'ag-home-local' }],
    });
    await tick();
    expect(local.rootAgents.map((candidate) => candidate.id)).toEqual(['ag-home-local']);
    expect(remote.rootAgents.map((candidate) => candidate.id)).toEqual([status.id]);

    app.handleManifestChanged({ projectRoot: scope });
    expect(manifestChanged).toHaveBeenCalledOnce();
  });
});

describe('AppState agent signals (WIN-7.7)', () => {
  const NOW = 1792195201 * 1000;
  const signal = {
    schema_version: 1,
    identity: {
      agent_id: 'ag-1',
      worktree_id: null,
      launch_id: 'launch-1',
      generation: 1,
      native_session_id: 'native-1',
    },
    activity: 'working',
    pending_attention: [
      {
        request_id: 'request-1',
        kind: 'permission',
        event_id: 'event-1',
        turn_id: null,
        confidence: 'authoritative',
        actionability: { macos: false, ios: false },
      },
    ],
    outcome: null,
    observation: {
      state: 'current',
      last_received_at_ms: NOW - 1000,
      expires_at_ms: NOW + 30_000,
    },
    evidence: null,
  } as const;

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW, toFake: ['Date'] });
    return () => {
      vi.useRealTimers();
    };
  });

  async function signalSetup() {
    const { AgentSignalNotifications } = await import('../services/agentSignalNotifications');
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    const toasts: string[] = [];
    const badges: number[] = [];
    const notifications = new AgentSignalNotifications({
      storage: memoryStorage(),
      postToast: (toast) => {
        toasts.push(toast.body);
        return Promise.resolve();
      },
      setBadge: (count) => {
        badges.push(count);
        return Promise.resolve();
      },
    });
    const app = new AppState({
      registry,
      client: { send: () => Promise.resolve({ type: 'ok' }) },
      startProject: () => undefined,
      followsLocalDaemon: false,
      storage: memoryStorage(),
      signalNotifications: notifications,
    });
    app.openProject('C:\\a');
    const project = app.projects[0] as ProjectState;
    project.applyStatusEvent(
      [],
      [
        {
          id: 'ag-1',
          name: 'one',
          agent_type: 'claude',
          status: 'running',
          pid: 1,
          exit_code: null,
          idle_seconds: 0,
          worktree_id: null,
          started_at: '',
          session_id: 'native-1',
          suspended: false,
          signal: structuredClone(signal),
        } as unknown as import('../protocol').AgentStatusReport,
      ],
    );
    await tick();
    return { app, registry, toasts, badges };
  }

  it('routes a signal to the pane that holds its agent', async () => {
    const { app, registry } = await signalSetup();
    const workspaceId = registry.workspaceIdForAgent('ag-1') as string;
    expect(workspaceId).not.toBeNull();
    const { agents, foreground } = app.signalAlertAgents(NOW);
    expect(foreground).toBeNull();
    expect(agents).toHaveLength(1);
    expect(agents[0]?.presentation.label).toBe('Permission');
    expect(agents[0]?.destination).toMatchObject({
      projectId: 'C:\\a',
      agentId: 'ag-1',
      eventId: 'event-1',
    });
  });

  it('badges, toasts while unfocused, and routes on refocus', async () => {
    const { app, registry, toasts, badges } = await signalSetup();
    app.setWindowFocused(false);
    app.updateAgentSignals();
    expect(toasts).toEqual(['An agent needs attention.']);
    await tick();
    expect(badges).toEqual([1]);
    app.setWindowFocused(true);
    await tick();
    expect(app.store.getState().pendingSignalDestination).toMatchObject({ agentId: 'ag-1' });
    const target = app.takeSignalDestination(NOW);
    expect(target?.workspaceId).toBe(registry.workspaceIdForAgent('ag-1'));
    expect(app.activeProjectRoot).toBe('C:\\a');
    expect(app.store.getState().pendingSignalDestination).toBeNull();
  });

  it('treats the focused, selected agent as on screen and refuses an expired route', async () => {
    const { app, registry } = await signalSetup();
    const workspaceId = registry.workspaceIdForAgent('ag-1') as string;
    app.updateActiveProject({ kind: 'workspace', id: workspaceId });
    registry.activate(workspaceId);
    expect(app.signalAlertAgents(NOW).foreground).not.toBeNull();
    const agent = app.signalAlertAgents(NOW).agents[0];
    expect(agent !== undefined && app.openSignal(agent, NOW + 60_000)).toBe(false);
  });
});

const { buildSidebarTree, selectionFor, sidebarRowPresentation, LOCAL_COMPUTER_NAME } =
  await import('../model/sidebarOutline');
const { groupPrimary } = await import('../model/projectGroup');

describe('AppState pinned project rows and Local health (#449)', () => {
  type MachineConnectionState = import('../model/sidebarItem').MachineConnectionState;
  type ProjectIdentity = import('../model/projectGroup').ProjectIdentity;
  type SidebarNode = import('../model/sidebarItem').SidebarNode;
  type CheckoutHealth = import('../model/projectGroup').CheckoutHealth;

  const RUNNING: MachineConnectionState = { kind: 'connected', daemon: { kind: 'running' } };
  const repo = (projectId: string, remoteKey: string): ProjectIdentity => ({
    projectId,
    remoteKey,
    remoteUrl: null,
    defaultBranch: 'main',
    currentBranch: 'main',
    head: null,
    gitIdentityError: null,
  });

  /** A computer whose connection state and checkouts the test sets. */
  function liveMachine(machine: Machine, projects: ProjectState[]) {
    const live = { state: RUNNING, projects };
    const state: MachineState = {
      machine,
      get projects() {
        return live.projects;
      },
      snapshot: () => ({
        id: machine.id,
        name: machine.name,
        sshHost: machine.sshHost,
        state: live.state,
        statusText: '',
        actionError: null,
        isStartingDaemon: false,
        hiddenProjectCount: 0,
        hiddenCountRevision: 0,
        hasLoadedProjects: true,
        projects: live.projects.map((project) => project.snapshot()),
      }),
      update: () => {},
      connect: () => {},
      disconnect: () => {},
      hideProject: () => {},
      removeProject: () => Promise.resolve(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
      startDaemon: () => {},
      showHiddenProjects: () => {},
      dismissError: () => {},
      openProject: () => Promise.resolve(),
    };
    return { state, live };
  }

  it('given a project row selection, should keep its checkout through offline and regroup', async () => {
    // No Local checkout: alpha sorts first, so it is the primary when the row is selected.
    const { ProjectState: Project } = await import('./projectState');
    const send = () => Promise.resolve({ type: 'ok' } as const);
    const alphaCheckout = new Project({
      projectRoot: '/srv/pp',
      machineId: 'a1',
      client: { send },
    });
    const zetaCheckout = new Project({
      projectRoot: '/home/pp',
      machineId: 'z1',
      client: { send },
    });
    alphaCheckout.applyIdentity(repo('p-pp', 'github.com/o/pp'));
    zetaCheckout.applyIdentity(repo('p-pp', 'github.com/o/pp'));
    const alpha = liveMachine({ id: 'a1', name: 'alpha', sshHost: 'a' }, [alphaCheckout]);
    const zeta = liveMachine({ id: 'z1', name: 'zeta', sshHost: 'z' }, [zetaCheckout]);
    const app = new AppState({
      storage: memoryStorage(),
      client: { send },
      startProject: () => undefined,
      followsLocalDaemon: false,
    });
    app.store.setState({ machines: [alpha.state, zeta.state] });

    const row = buildSidebarTree([], app.machineSnapshots(), {}).find(
      (node) => node.kind === 'projectGroup',
    );
    if (row === undefined) throw new Error('missing project row');
    const selection = selectionFor(row);
    expect(selection).toEqual({
      kind: 'projectGroup',
      id: 'p-pp',
      checkout: alphaCheckout.projectId,
    });
    app.updateActiveProject(selection);
    expect(app.activeProjectRoot).toBe(alphaCheckout.projectId);
    expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId)).toBeNull();

    // alpha goes offline: the project's primary moves to zeta, the selection does not, and the
    // action says why it cannot run.
    alpha.live.state = { kind: 'offline', reason: 'Connection refused' };
    const group = app.projectGroups.find((candidate) => candidate.id === 'p-pp');
    expect(group === undefined ? null : groupPrimary(group)?.projectId).toBe(
      zetaCheckout.projectId,
    );
    expect(app.projectState(alphaCheckout.projectId)).toBe(alphaCheckout);
    expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId)).toBe(
      'alpha is offline: Connection refused',
    );

    // alpha comes back with a new origin, so its checkout leaves the project: still the target.
    alpha.live.state = RUNNING;
    alphaCheckout.applyIdentity(repo('p-forkforkforkfork', 'github.com/me/fork'));
    expect(app.projectState(alphaCheckout.projectId)).toBe(alphaCheckout);
    expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId)).toBeNull();

    // The checkout is gone: the action is disabled with the reason, never retargeted.
    alpha.live.projects = [];
    expect(app.projectState(alphaCheckout.projectId)).toBeNull();
    expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId)).toContain('gone');
  });

  it('given the local daemon lost and back mid-session, should grey the Local checkouts and recover', () => {
    const { app } = setup();
    app.openProject('C:\\repo');
    const localRow = (health: CheckoutHealth) => {
      const machine = {
        id: 'local',
        name: LOCAL_COMPUTER_NAME,
        sshHost: '',
        isLocal: true,
        localHealth: health,
        state: RUNNING,
        statusText: 'This computer',
        actionError: null,
        isStartingDaemon: false,
        hiddenProjectCount: 0,
        hiddenCountRevision: 0,
        hasLoadedProjects: true,
        projects: app.projectSnapshots(),
      };
      // The project row is its one checkout, on this computer.
      const row: SidebarNode | undefined = buildSidebarTree([], [machine], {}).find(
        (node) => node.kind === 'projectGroup',
      );
      if (row === undefined) throw new Error('missing Local checkout');
      return sidebarRowPresentation(row, true);
    };

    app.handleDaemonState({ state: 'connected', pid: 1, launched: true });
    expect(app.localDaemonHealth).toEqual({ kind: 'online' });
    expect(localRow(app.localDaemonHealth).isDimmed ?? false).toBe(false);
    expect(app.pinnedCheckoutUnavailableReason('C:\\repo')).toBeNull();

    // The daemon dies: a request finds it gone and the connection reports it.
    app.handleDaemonState({ state: 'failed', kind: 'not_running', message: 'not running' });
    const lost = localRow(app.localDaemonHealth);
    expect(lost.isDimmed).toBe(true);
    expect(lost.accessibilityLabel).toContain('Windows: Daemon stopped');
    expect(app.pinnedCheckoutUnavailableReason('C:\\repo')).toBe('Windows: Daemon stopped');
    // A restart under way keeps it greyed until the daemon answers.
    app.handleDaemonState({ state: 'starting' });
    expect(app.localDaemonHealth).toEqual({ kind: 'unavailable', reason: 'Daemon stopped' });

    app.handleDaemonState({ state: 'connected', pid: 2, launched: true });
    expect(app.localDaemonHealth).toEqual({ kind: 'online' });
    expect(localRow(app.localDaemonHealth).isDimmed ?? false).toBe(false);
    expect(app.pinnedCheckoutUnavailableReason('C:\\repo')).toBeNull();
  });

  it('given an outdated local daemon, should grey the Local checkouts as needing an update', () => {
    const { app } = setup();
    app.handleDaemonState({
      state: 'incompatible',
      daemonVersion: 1,
      appVersion: 2,
      message: 'Update the daemon',
    });
    expect(app.localDaemonHealth).toEqual({ kind: 'unavailable', reason: 'Needs update' });
  });

  it('given a machine removed from the registry, should forget its snapshot', async () => {
    const machines: Machine[] = [
      { id: 'm1', name: 'Box', sshHost: 'box' },
      { id: 'm2', name: 'Gone', sshHost: 'gone' },
    ];
    const retained: string[][] = [];
    const app = new AppState({
      machines: {
        displayPath: 'machines.json',
        load: () => Promise.resolve([...machines]),
        add: (name, sshHost, id) => Promise.resolve({ id: id ?? 'new', name, sshHost }),
        remove: () => Promise.resolve(),
        setTrusted: () => Promise.reject(new Error('unused')),
        isUserDisconnected: () => true,
        makeState: (machine) => liveMachine(machine, []).state,
        retainSnapshots: (ids) => retained.push([...ids]),
      },
      storage: memoryStorage(),
      client: { send: () => Promise.resolve({ type: 'ok' }) },
    });
    await app.loadMachines();
    machines.splice(1, 1);
    await app.reloadMachines();
    expect(retained.at(-1)).toEqual(['m1']);
  });
});
