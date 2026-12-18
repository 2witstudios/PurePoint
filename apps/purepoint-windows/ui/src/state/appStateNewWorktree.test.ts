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
  kind: 'ssh' | 'mesh' = 'ssh',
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
    machine: { id: 's1', name: 'studio', sshHost: 'studio', kind },
    daemonProtocol,
    projects: [project],
    snapshot: () => ({
      id: 's1',
      name: 'studio',
      sshHost: 'studio',
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: '',
      actionError: null,
      isStartingDaemon: false,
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
    startDaemon: () => {},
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
    studioKind?: 'ssh' | 'mesh';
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
        head: LOCAL_HEAD,
      },
    ],
  });
  app.noteLocalDaemonProtocol(PROJECT_PLACEMENT_PROTOCOL);
  const remote = studio(
    options.studioAnswers,
    options.studioProtocol === undefined ? PROJECT_PLACEMENT_PROTOCOL : options.studioProtocol,
    options.studioKind,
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
  const choice = app.spawnLocationChoice(from.projectId);
  app.startAtLocation(
    from,
    result,
    choice,
    locationId === undefined ? (choice?.selectedId ?? null) : locationId,
    (target, here) => {
      target.handlePaletteResult(result, null, undefined, here ? parent : null);
    },
  );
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
      ['local', 'This computer'],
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
      ['This computer', null],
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

  it('should create on the chosen computer with fetch_base, through its daemon, and remember it', async () => {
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
      { kind: 'spawnBuiltIn', variant: { ...variant, kind: 'agent' }, prompt: 'hi', name: null },
      's1',
    );
    await settle();
    expect(
      remote.sent.map((request) => [request.type, request.project_root, request.root]),
    ).toEqual([['spawn', '/srv/notes', true]]);
    expect(local.sent.filter((request) => request.type === 'spawn')).toEqual([]);
  });

  it("should pin a mesh computer's new worktree to this computer's HEAD, with no C6 flags (MESH-BRIDGE R2)", async () => {
    const { app, project, remote, local } = setup({ studioAnswers: [CREATED], studioKind: 'mesh' });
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
    // This computer's checkout is never pinned.
    expect(app.pinnedBaseCommit(ROOT)).toBeNull();
    expect(app.pinnedBaseCommit(remote.project.projectId)).toBe(LOCAL_HEAD);
  });

  it('should not publish a pinned commit whose branch is on its upstream', async () => {
    const { app, project, local } = setup({ studioAnswers: [CREATED], studioKind: 'mesh' });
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
