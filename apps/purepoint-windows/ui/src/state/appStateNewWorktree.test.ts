// The palette's Location (MESH-FOUNDATION) and fetch-first (MESH-PROJ.5, contract C6): the
// computers it offers, its default, the request each computer's daemon gets, cloning first where
// the project isn't, and a failed fetch that creates nothing until the person retries or chooses
// the local tip.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: () => Promise.resolve(true) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: () => Promise.resolve(() => undefined) }));

const { AppState } = await import('./appState');
const { ProjectState } = await import('./projectState');
const { MeshFollower, detachedMeshBackend } = await import('../services/meshStream');
const { spawnMode } = await import('../model/conversation');
const { WorkspaceRegistry } = await import('./workspaceRegistry');
const { ManualScheduler, MemoryWorkspacePersistence } =
  await import('./workspaceRegistry.fixtures');
const { fillSurface } = await import('../views/palette/openPalette');
const { refineLocation, showPalette, shownPaletteId, usePaletteStore } =
  await import('../views/palette/paletteStore');
const { CLAUDE: CLAUDE_AGENT } = await import('../model/agentVariant');
const { PROJECT_ROOT, adoptingWorkspace, surfaceById } = await import('../model/workspace');
const { PROJECT_PLACEMENT_PROTOCOL } = await import('../model/openAtComputer');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;
type MachineState = import('./appState').MachineState;
type NewWorktreeDialogTarget = import('./newWorktreeDialog').NewWorktreeDialogTarget;
type CommandPaletteResult = import('../model/commandPalette').CommandPaletteResult;
type ProjectStateT = InstanceType<typeof ProjectState>;
type AppStateT = InstanceType<typeof AppState>;

const PROJECT_ID = 'p-abcdefghijklmnop';
const LOCAL_HEAD = '1111111111111111111111111111111111111111';
const ROOT = '/Users/me/notes';
const FAILED_FIXTURE =
  '{"type":"worktree_fetch_failed","project_root":"/Users/me/notes","base":"main","reason":"Could not resolve host: github.com","local_tip":"0123456789abcdef0123456789abcdef01234567"}';
const FAILED_NO_TIP_FIXTURE =
  '{"type":"worktree_fetch_failed","project_root":"/Users/me/notes","base":"main","reason":"Could not resolve host: github.com"}';
const CREATED: Response = { type: 'create_worktree_result', worktree_id: 'wt-feature' };

/** A daemon that answers each request with the next of `answers` (then `ok`), recording them. */
function daemon(answers: unknown[] = []) {
  const sent: Record<string, unknown>[] = [];
  const send = (request: Request) => {
    sent.push(JSON.parse(JSON.stringify(request)) as Record<string, unknown>);
    return Promise.resolve((answers.shift() ?? { type: 'ok' }) as Response);
  };
  return { sent, client: { send } };
}

/** studio, holding a checkout of notes at /srv/notes, its daemon at `daemonProtocol`. */
function studio(
  answers: unknown[] = [],
  daemonProtocol: number | null = PROJECT_PLACEMENT_PROTOCOL,
) {
  const remote = daemon(answers);
  const project = new ProjectState({
    projectRoot: '/srv/notes',
    machineId: 's1',
    client: remote.client,
  });
  project.applyIdentity({
    projectId: PROJECT_ID,
    remoteKey: 'github.com/me/notes',
    remoteUrl: null,
    defaultBranch: 'main',
    currentBranch: 'main',
    head: null,
    gitIdentityError: null,
  });
  const state: MachineState = {
    machine: { id: 's1', name: 'studio' },
    daemonProtocol,
    projects: [project],
    snapshot: () => ({
      id: 's1',
      name: 'studio',
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: '',
      actionError: null,
      hiddenProjectCount: 0,
      hiddenCountRevision: 0,
      hasLoadedProjects: true,
      projects: [project.snapshot()],
    }),
    update: () => {},
    connect: () => {},
    disconnect: () => {},
    hideProject: () => {},
    removeProject: () => Promise.resolve(),
    client: remote.client,
    showHiddenProjects: () => {},
    dismissError: () => {},
    openProject: () => Promise.resolve(),
  };
  return { state, sent: remote.sent, project };
}

function setup(
  options: {
    localAnswers?: unknown[];
    remote?: boolean;
    withStudio?: boolean;
    studioAnswers?: unknown[];
    studioProtocol?: number | null;
    locations?: (projectRoot: string) => Promise<Response | null>;
    /** This PC's checkout HEAD; without one, a new worktree on studio is not pinned to it. */
    localHead?: string;
    cloneStreams?: ConstructorParameters<typeof AppState>[0] extends infer O
      ? O extends { cloneStreams?: infer C }
        ? C
        : never
      : never;
  } = {},
) {
  const local = daemon(options.localAnswers);
  const dialogs: (NewWorktreeDialogTarget | null)[] = [];
  // The hub-side project settings (MESH-PROJ.6) come from this follower's stream.
  const mesh = new MeshFollower(detachedMeshBackend);
  const app = new AppState({
    client: local.client,
    startProject: () => undefined,
    followsLocalDaemon: false,
    storage: null,
    mesh,
    showNewWorktreeDialog: (target) => {
      dialogs.push(target);
    },
    projectLocations: options.locations ?? (() => Promise.resolve(null)),
    ...(options.cloneStreams === undefined ? {} : { cloneStreams: options.cloneStreams }),
  });
  app.handleProjectsChanged({
    projects: [ROOT],
    identities: [
      {
        project_root: ROOT,
        project_id: PROJECT_ID,
        ...(options.remote === false
          ? {}
          : { remote_key: 'github.com/me/notes', remote_url: 'git@github.com:me/notes.git' }),
        current_branch: 'main',
        ...(options.localHead === undefined ? {} : { head: options.localHead }),
      },
    ],
  });
  app.noteLocalDaemonProtocol(PROJECT_PLACEMENT_PROTOCOL);
  const remote = studio(
    options.studioAnswers,
    options.studioProtocol === undefined ? PROJECT_PLACEMENT_PROTOCOL : options.studioProtocol,
  );
  // As MachineState does for the projects it opens.
  remote.project.owner = app;
  if (options.withStudio !== false) app.store.setState({ machines: [remote.state] });
  const project = app.projectState(ROOT);
  if (project === null) throw new Error('missing checkout');
  /** The last location stored for the project. */
  const stored = () => mesh.store.getState().projectSettings.projects[PROJECT_ID]?.last_location;
  return { app, local, remote, project, dialogs, mesh, stored };
}

const lastDialog = (dialogs: readonly (NewWorktreeDialogTarget | null)[]) => {
  const target = dialogs.at(-1);
  if (target == null) throw new Error('no dialog');
  return target;
};

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const NEW_WORKTREE = { kind: 'createWorktree', name: 'feature', nested: false } as const;

/** `state` holding just `projects`, in its live list and its snapshot alike. */
function holding(state: MachineState, projects: ProjectStateT[]): MachineState {
  return {
    ...state,
    projects,
    snapshot: () => ({ ...state.snapshot(), projects: projects.map((p) => p.snapshot()) }),
  };
}

/** The palette's answer from `from`, started on the computer `locationId` names (null: default). */
function startAt(
  app: AppStateT,
  from: ProjectStateT,
  result: CommandPaletteResult,
  locationId?: string | null,
  parent: string | null = null,
) {
  const offered = app.spawnLocationChoice(from.projectId);
  const choice =
    offered === null || locationId === undefined ? offered : { ...offered, selectedId: locationId };
  app.startAtLocation(from, result, choice, (target, here) => {
    target.handlePaletteResult(result, null, undefined, here ? parent : null);
  });
  return choice;
}

beforeEach(() => {
  vi.restoreAllMocks();
});

describe("The palette's Location (MESH-FOUNDATION)", () => {
  it('should offer every computer, starting on the checkout it opened from', () => {
    const { app, project, remote } = setup();
    const choice = app.spawnLocationChoice(project.projectId);
    expect(choice?.options.map((option) => [option.id, option.name])).toEqual([
      ['local', 'This PC'],
      ['s1', 'studio'],
    ]);
    expect(choice?.selectedId).toBe('local');
    expect(app.spawnLocationChoice(remote.project.projectId)?.selectedId).toBe('s1');
  });

  it("should lay this computer's ProjectLocations report over the options (MESH-PLACE)", async () => {
    const asked: string[] = [];
    const { app, project } = setup({
      locations: (projectRoot) => {
        asked.push(projectRoot);
        return Promise.resolve({
          type: 'project_locations',
          project_root: projectRoot,
          project_id: PROJECT_ID,
          default_location: 'local',
          locations: [
            {
              key: 'local',
              name: 'local',
              state: 'self',
              checkout: ROOT,
              can_spawn: true,
              tcc_protected: false,
            },
            {
              key: 's1',
              name: 'studio',
              state: 'timeout',
              checkout: null,
              can_spawn: true,
              tcc_protected: false,
            },
          ],
        } as Response);
      },
    });
    const choice = app.spawnLocationChoice(project.projectId);
    if (choice === null) throw new Error('no choice');
    const refined = await app.refinedSpawnLocations(choice);
    expect(asked).toEqual([ROOT]);
    expect(refined?.map((option) => [option.name, option.reason])).toEqual([
      ['This PC', null],
      ['studio', "studio didn't answer in time"],
    ]);
  });

  it('should start on the location last chosen in the project when opened from none there', () => {
    const { app, project, mesh } = setup();
    mesh.handle({
      type: 'project_settings',
      settings: { version: 1, order: [], projects: { [PROJECT_ID]: { last_location: 's1' } } },
    });
    // Opened from this computer's checkout: it starts there whatever was stored.
    expect(app.spawnLocationChoice(project.projectId)?.selectedId).toBe('local');
  });

  it('should create on the chosen computer with fetch_base when no HEAD is known, and remember it', async () => {
    const { app, project, remote, local, stored } = setup({ studioAnswers: [CREATED] });
    startAt(app, project, NEW_WORKTREE, 's1');
    await settle();
    expect(remote.sent).toEqual([
      { type: 'create_worktree', project_root: '/srv/notes', name: 'feature', fetch_base: true },
    ]);
    expect(local.sent.filter((request) => request.type === 'create_worktree')).toEqual([]);
    expect(stored()).toBe('s1');
  });

  it('should spawn an agent on the chosen computer, at its root, fetch-first', async () => {
    const spawned = {
      type: 'spawn_result',
      worktree_id: 'wt-2',
      agent_id: 'ag-2',
      status: 'streaming',
    } as unknown as Response;
    const { app, project, local, remote } = setup({ studioAnswers: [spawned] });
    const variant = {
      id: 'claude',
      displayName: 'Claude',
      icon: 'cpu',
      subtitle: '',
      promptPlaceholder: '',
      kind: 'worktree',
    } as const;
    startAt(
      app,
      project,
      { kind: 'spawnBuiltIn', variant: { ...variant, kind: 'agent' }, prompt: 'hi' },
      's1',
    );
    await settle();
    expect(
      remote.sent.map((request) => [request.type, request.project_root, request.root]),
    ).toEqual([['spawn', '/srv/notes', true]]);
    expect(local.sent.filter((request) => request.type === 'spawn')).toEqual([]);
  });

  it("should pin a mesh computer's new worktree to this computer's HEAD, with no C6 flags (MESH-BRIDGE R2)", async () => {
    const { app, project, remote, local } = setup({
      studioAnswers: [CREATED],
      localHead: LOCAL_HEAD,
    });
    startAt(app, project, NEW_WORKTREE, 's1');
    await settle();
    expect(remote.sent[0]).toEqual({
      type: 'create_worktree',
      project_root: '/srv/notes',
      name: 'feature',
      base_commit: LOCAL_HEAD,
    });
    // With no upstream known to hold it, the commit went to the hub's mirror first, through this
    // computer's own daemon (MESH-MIRROR).
    expect(local.sent.filter((request) => request.type === 'mirror_publish')).toEqual([
      { type: 'mirror_publish', project_root: ROOT, commit: LOCAL_HEAD },
    ]);
    // This machine's checkout is never pinned.
    expect(app.pinnedBaseCommit(ROOT)).toBeNull();
    expect(app.pinnedBaseCommit(remote.project.projectId)).toBe(LOCAL_HEAD);
  });

  it('should not publish a pinned commit whose branch is on its upstream', async () => {
    const { app, project, local } = setup({ studioAnswers: [CREATED], localHead: LOCAL_HEAD });
    app.handleProjectsChanged({
      projects: [ROOT],
      identities: [
        {
          project_root: ROOT,
          project_id: PROJECT_ID,
          remote_key: 'github.com/me/notes',
          current_branch: 'main',
          head: LOCAL_HEAD,
          upstream: { upstream_ref: 'origin/main', ahead: 0, behind: 0 },
        },
      ],
    });
    startAt(app, project, NEW_WORKTREE, 's1');
    await settle();
    expect(local.sent.filter((request) => request.type === 'mirror_publish')).toEqual([]);
  });

  it('should create from the local base, with no C6 flags, on a daemon below protocol 24', async () => {
    for (const studioProtocol of [PROJECT_PLACEMENT_PROTOCOL - 1, null]) {
      const { app, project, remote } = setup({ studioAnswers: [CREATED], studioProtocol });
      startAt(app, project, NEW_WORKTREE, 's1');
      await settle();
      // A v23 daemon would parse fetch_base and ignore it: none is sent.
      expect(remote.sent).toEqual([
        { type: 'create_worktree', project_root: '/srv/notes', name: 'feature' },
      ]);
    }
  });

  it('should create nothing when the fetch fails, and send allow_local_base alone when Use local is chosen', async () => {
    const { app, project, dialogs, remote } = setup({
      studioAnswers: [JSON.parse(FAILED_FIXTURE), CREATED],
    });
    startAt(app, project, NEW_WORKTREE, 's1');
    await settle();
    const target = lastDialog(dialogs);
    expect(target.option.label).toBe('studio');
    expect(target.initialFailure.local_tip).toBe('0123456789abcdef0123456789abcdef01234567');
    expect(app.store.getState().pendingWorktreeDestination).toBeNull();
    await target.submit(true);
    expect(remote.sent[1]).toEqual({
      type: 'create_worktree',
      project_root: '/srv/notes',
      name: 'feature',
      allow_local_base: true,
    });
  });

  it('should keep Child Worktree under the selected worktree, whatever the Location says', async () => {
    const { app, project, dialogs, local, remote, stored } = setup();
    startAt(app, project, { ...NEW_WORKTREE, nested: true }, 's1', 'wt-parent');
    await settle();
    expect(dialogs).toEqual([]);
    expect(remote.sent).toEqual([]);
    expect(stored()).toBeUndefined();
    // Rev 2.1: nested worktrees never fetch, so neither flag is sent.
    expect(local.sent.filter((request) => request.type === 'nested_worktree')).toEqual([
      {
        type: 'nested_worktree',
        project_root: ROOT,
        parent_worktree_id: 'wt-parent',
        request: { type: 'create_worktree', project_root: ROOT, name: 'feature' },
      },
    ]);
  });

  it('should offer a computer without the project, and clone it there before starting', async () => {
    const cloned: Record<string, unknown>[] = [];
    let state: MachineState | null = null;
    let app: AppStateT | null = null;
    const clone = studio([CREATED]);
    const {
      app: created,
      project,
      remote,
    } = setup({
      studioAnswers: [{ type: 'suggested_clone_dir', path: '/srv/notes-2' }],
      cloneStreams: () => ({
        stream: (request, onFrame) => {
          cloned.push(request as Record<string, unknown>);
          const { request_id: requestId } = request as { request_id: string };
          // The daemon registered the clone: studio now lists it.
          const checkout = new ProjectState({
            projectRoot: '/srv/notes-2',
            machineId: 's1',
            client: clone.state.client,
          });
          checkout.owner = app;
          if (state !== null) app?.store.setState({ machines: [holding(state, [checkout])] });
          onFrame(
            JSON.parse(
              `{"type":"clone_project_result","request_id":"${requestId}","project_root":"/srv/notes-2","identity":{"project_id":"${PROJECT_ID}","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"${LOCAL_HEAD}"}}`,
            ),
          );
          return Promise.resolve();
        },
      }),
    });
    app = created;
    // studio holds no checkout of notes yet.
    state = holding(remote.state, []);
    created.store.setState({ machines: [state] });
    const choice = created.spawnLocationChoice(project.projectId);
    expect(choice?.options.map((option) => [option.id, option.checkoutId])).toEqual([
      ['local', ROOT],
      ['s1', null],
    ]);

    startAt(created, project, NEW_WORKTREE, 's1');
    for (let i = 0; i < 20 && clone.sent.length === 0; i += 1) await settle();
    expect(remote.sent).toEqual([
      { type: 'suggest_clone_dir', remote_url: 'git@github.com:me/notes.git' },
    ]);
    expect(cloned.map((request) => [request.type, request.dest_dir])).toEqual([
      ['clone_project', '/srv/notes-2'],
    ]);
    expect(clone.sent.map((request) => [request.type, request.project_root])).toEqual([
      ['create_worktree', '/srv/notes-2'],
    ]);
  });
});

describe('New worktree in a project with one checkout', () => {
  it('should create at once with fetch_base', async () => {
    const { project, dialogs, local } = setup({ withStudio: false, localAnswers: [CREATED] });
    project.handlePaletteResult(NEW_WORKTREE, null);
    await settle();
    expect(dialogs).toEqual([]);
    expect(local.sent.filter((request) => request.type === 'create_worktree')).toEqual([
      { type: 'create_worktree', project_root: ROOT, name: 'feature', fetch_base: true },
    ]);
  });

  it('should open the dialog on a failed fetch', async () => {
    const { project, dialogs } = setup({
      withStudio: false,
      localAnswers: [JSON.parse(FAILED_NO_TIP_FIXTURE)],
    });
    project.handlePaletteResult(NEW_WORKTREE, null);
    await settle();
    const target = lastDialog(dialogs);
    expect(target.initialFailure.local_tip).toBeNull();
    expect(target.option.key).toBe(ROOT);
  });

  it('should not fetch for a project with no remote', async () => {
    const { project, local } = setup({ withStudio: false, remote: false, localAnswers: [CREATED] });
    project.handlePaletteResult(NEW_WORKTREE, null);
    await settle();
    expect(local.sent.filter((request) => request.type === 'create_worktree')).toEqual([
      { type: 'create_worktree', project_root: ROOT, name: 'feature' },
    ]);
  });
});

describe('A spawn into a new worktree', () => {
  it('should add fetch_base to the spawn, and open the failure with a Use local retry', async () => {
    const spawned: Response = {
      type: 'spawn_result',
      worktree_id: 'wt-1',
      agent_id: 'ag-1',
      status: 'streaming',
    } as unknown as Response;
    const { project, dialogs, local } = setup({
      withStudio: false,
      localAnswers: [JSON.parse(FAILED_FIXTURE), spawned],
    });
    project.createAgent({ agent: 'claude', prompt: '', isWorktree: true, selection: null });
    await settle();
    const spawn = {
      type: 'spawn',
      project_root: ROOT,
      prompt: '',
      agent: 'claude',
      name: null,
      root: false,
      worktree: null,
      command: null,
      mode: spawnMode(),
    };
    expect(local.sent.filter((request) => request.type === 'spawn')).toEqual([
      { ...spawn, fetch_base: true },
    ]);
    const target = lastDialog(dialogs);
    expect(target.initialFailure.base).toBe('main');
    expect(await target.submit(true)).toEqual({ kind: 'created', worktreeId: 'wt-1' });
    expect(local.sent.filter((request) => request.type === 'spawn')[1]).toEqual({
      ...spawn,
      allow_local_base: true,
    });
  });
});

describe('the machine an agent starts on', () => {
  const CLAUDE: CommandPaletteResult = {
    kind: 'spawnBuiltIn',
    variant: CLAUDE_AGENT,
    prompt: 'x',
  };
  const spawns = (sent: Record<string, unknown>[]) => sent.filter((r) => r.type === 'spawn');

  /** This PC's checkout holding workspace `localId`, and studio's holding `studioId`. */
  function withWorkspaces(localId: string, studioId: string, localAnswer?: unknown) {
    const s = setup({ localAnswers: localAnswer === undefined ? [] : [localAnswer] });
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    s.app.registry = registry;
    s.project.registry = registry;
    s.remote.project.registry = registry;
    // No layout save to wait for before the spawn goes out.
    (s.remote.project as unknown as { remoteLayoutSaver: unknown }).remoteLayoutSaver = null;
    for (const [project, agent, id] of [
      [s.project, 'ag-l', localId],
      [s.remote.project, 'ag-s', studioId],
    ] as const) {
      const workspace = { ...adoptingWorkspace(agent, PROJECT_ROOT), id };
      registry.registerRemoteProject(project.projectId, [workspace], () => undefined);
    }
    return { ...s, registry };
  }

  const STARTED = {
    type: 'spawn_result',
    worktree_id: null,
    agent_id: 'ag-new',
    status: 'streaming',
  };

  /**
   * A new tab in studio's workspace, filled with an agent on `location` (the tab's own computer
   * unless the person changes it); the requests each machine got.
   */
  async function newTabOnStudio(
    s: ReturnType<typeof withWorkspaces>,
    { location, alone = false }: { location?: string; alone?: boolean } = {},
  ) {
    const shown = s.registry.workspaces(s.remote.project.projectId)[0];
    if (shown === undefined) throw new Error('no workspace');
    const tab = s.registry.newTab(shown.id, 0);
    if (tab === null) throw new Error('no tab');
    if (alone) s.registry.breakTab(shown.id, tab, 'horizontal');
    const choice = s.app.spawnLocationChoice(s.remote.project.projectId, true);
    if (choice === null) throw new Error('no location');
    expect(choice.selectedId).toBe('s1');
    fillSurface(s.app, shown.id, tab, CLAUDE, {
      ...choice,
      selectedId: location ?? choice.selectedId,
    });
    await vi.waitFor(() => {
      expect(spawns(s.local.sent).length + spawns(s.remote.sent).length).toBe(1);
    });
    const content = () => {
      const workspace = s.registry.workspace(shown.id);
      return workspace === null ? null : (surfaceById(workspace, tab)?.content.kind ?? null);
    };
    return { tab, content, local: spawns(s.local.sent), studio: spawns(s.remote.sent) };
  }

  it("should start a new tab's agent on its workspace's machine", async () => {
    const s = withWorkspaces('ws-l', 'ws-s');
    s.app.store.setState({ activeProjectRoot: s.project.projectId });
    const { tab, local, studio } = await newTabOnStudio(s);
    expect(local).toEqual([]);
    expect(studio[0]?.placement).toEqual({ workspace: 'ws-s', surface: tab });
  });

  it('should do so when both machines hold a workspace with the same ID', async () => {
    const s = withWorkspaces('ws-x', 'ws-x');
    const { tab, local, studio } = await newTabOnStudio(s);
    expect(local).toEqual([]);
    // Its daemon knows the workspace by the saved ID.
    expect(studio[0]?.placement).toEqual({ workspace: 'ws-x', surface: tab });
  });

  it('should open the agent in its own workspace on another machine chosen, and close the tab', async () => {
    const s = withWorkspaces('ws-l', 'ws-s', STARTED);
    const { content, local, studio } = await newTabOnStudio(s, { location: 'local' });
    expect(studio).toEqual([]);
    expect(local[0]).toMatchObject({ project_root: ROOT, root: true });
    expect(local[0]).not.toHaveProperty('placement');
    await vi.waitFor(() => {
      expect(content()).toBeNull();
    });
    // The app goes to it.
    expect(s.app.store.getState().pendingSelectAgentId).toBe('ag-new');
    expect(s.app.store.getState().activeProjectRoot).toBe(s.project.projectId);
    expect(s.registry.workspaceIdForAgent('ag-s')).toBe('ws-s');
  });

  it('should keep the tab when it is alone in its pane', async () => {
    const s = withWorkspaces('ws-l', 'ws-s', STARTED);
    const { content } = await newTabOnStudio(s, { location: 'local', alone: true });
    await vi.waitFor(() => {
      expect(s.app.store.getState().pendingSelectAgentId).toBe('ag-new');
    });
    await settle();
    expect(content()).toBe('empty');
  });

  it('should keep the tab when the agent fails to start on the other machine', async () => {
    const s = withWorkspaces('ws-l', 'ws-s', {
      type: 'error',
      code: 'SPAWN_FAILED',
      message: 'no',
    });
    const { content } = await newTabOnStudio(s, { location: 'local' });
    await vi.waitFor(() => {
      expect(s.app.store.getState().toast).toContain('no');
    });
    expect(content()).toBe('empty');
  });

  it('should not close a tab that is waiting for its own agent, or was filled', () => {
    const s = withWorkspaces('ws-l', 'ws-s');
    const waiting = s.registry.newTab('ws-s', 0) ?? -1;
    s.registry.reserveSurface(s.remote.project.projectId, 'ws-s', waiting);
    const filled = s.registry.newTab('ws-s', 0) ?? -1;
    s.registry.openFile('ws-s', filled, '/srv/notes/a');
    s.registry.closeLeftoverTab('ws-s', waiting);
    s.registry.closeLeftoverTab('ws-s', filled);
    const workspace = s.registry.workspace('ws-s');
    if (workspace === null) throw new Error('no workspace');
    expect(surfaceById(workspace, waiting)).not.toBeNull();
    expect(surfaceById(workspace, filled)).not.toBeNull();
  });

  it('should start nothing when the chosen machine stops answering while the palette is open', () => {
    const s = setup();
    const location = s.app.spawnLocationChoice(s.remote.project.projectId);
    expect(location?.selectedId).toBe('s1');
    const start = vi.fn();
    showPalette({
      items: [],
      location,
      onSelect: (result, chosen) => {
        s.app.startAtLocation(s.remote.project, result, chosen, start);
      },
    });
    refineLocation(
      shownPaletteId() ?? -1,
      (location?.options ?? []).map((option) =>
        option.id === 'local' ? option : { ...option, reason: "studio didn't answer in time" },
      ),
    );
    usePaletteStore.getState().presentation?.onSelect(CLAUDE);
    expect(start).not.toHaveBeenCalled();
    expect(s.app.store.getState().toast).toBe("Nothing was started: studio didn't answer in time");
  });

  it('should stay on a machine that is still connecting when the palette opens', () => {
    const s = setup();
    const connected = s.remote.state.snapshot();
    const connecting: MachineState = {
      ...s.remote.state,
      snapshot: () => ({ ...connected, state: { kind: 'connecting' } }),
    };
    s.app.store.setState({ machines: [connecting] });
    const start = vi.fn();
    const location = s.app.spawnLocationChoice(s.remote.project.projectId);
    expect(location?.selectedId).toBe('s1');
    s.app.startAtLocation(s.remote.project, CLAUDE, location, start);
    expect(start).not.toHaveBeenCalled();
  });
});
