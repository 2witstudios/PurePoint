// New worktree at a location (MESH-PROJ.5, contract C6): the picker for a project with checkouts
// at several locations, its default, the request each location's daemon gets, and a failed fetch
// that creates nothing until the person retries or chooses the local tip.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: () => Promise.resolve(true) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: () => Promise.resolve(() => undefined) }));

const { AppState } = await import('./appState');
const { ProjectState } = await import('./projectState');
const { MeshFollower, detachedMeshBackend } = await import('../services/meshStream');
const { selection } = await import('../model/sidebarItem');
const { spawnMode } = await import('../model/conversation');
const { PROJECT_PLACEMENT_PROTOCOL } = await import('../model/openAtComputer');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;
type MachineState = import('./appState').MachineState;
type NewWorktreeDialogTarget = import('./newWorktreeDialog').NewWorktreeDialogTarget;
type LocationOption = import('../model/locationPicker').LocationOption;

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
  } = {},
) {
  const local = daemon(options.localAnswers);
  const dialogs: (NewWorktreeDialogTarget | null)[] = [];
  const updates: { target: NewWorktreeDialogTarget; options: readonly LocationOption[] }[] = [];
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
    updateNewWorktreeDialog: (target, next) => {
      updates.push({ target, options: next });
    },
    projectLocations: options.locations ?? (() => Promise.resolve(null)),
  });
  app.handleProjectsChanged({
    projects: [ROOT],
    identities: [
      {
        project_root: ROOT,
        project_id: PROJECT_ID,
        ...(options.remote === false ? {} : { remote_key: 'github.com/me/notes' }),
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
  return { app, local, remote, project, dialogs, mesh, stored, updates };
}

const lastDialog = (dialogs: readonly (NewWorktreeDialogTarget | null)[]) => {
  const target = dialogs.at(-1);
  if (target == null) throw new Error('no dialog');
  return target;
};

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const NEW_WORKTREE = { kind: 'createWorktree', name: 'feature', nested: false } as const;

beforeEach(() => {
  vi.restoreAllMocks();
});

describe('New worktree in a project with several checkouts (MESH-PROJ.5)', () => {
  it('should offer the picker with every location, starting on the checkout it was asked from', () => {
    const { project, dialogs, local } = setup();
    project.handlePaletteResult(NEW_WORKTREE, null);
    const target = lastDialog(dialogs);
    expect(target.showsPicker).toBe(true);
    expect(target.options.map((option) => option.locationKey)).toEqual(['local', 's1']);
    expect(target.options[1]?.label).toBe('studio');
    expect(target.initialKey).toBe(ROOT);
    expect(local.sent.filter((request) => request.type === 'create_worktree')).toEqual([]);
  });

  it("should lay this computer's ProjectLocations report over the open picker (MESH-PLACE)", async () => {
    const asked: string[] = [];
    const { project, dialogs, updates } = setup({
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
    project.handlePaletteResult(NEW_WORKTREE, null);
    await settle();
    expect(asked).toEqual([ROOT]);
    expect(updates).toHaveLength(1);
    expect(updates[0]?.target).toBe(lastDialog(dialogs));
    expect(updates[0]?.options.map((option) => [option.label, option.reason])).toEqual([
      [expect.any(String), null],
      ['studio', "studio didn't answer in time"],
    ]);
  });

  it('should start on the location last chosen in the project, then the pinned checkout', () => {
    const { app, project, dialogs, mesh, remote } = setup();
    app.store.setState({
      activeSidebarSelection: selection.projectGroup(PROJECT_ID, remote.project.projectId),
    });
    project.handlePaletteResult(NEW_WORKTREE, null);
    expect(lastDialog(dialogs).initialKey).toBe(
      lastDialog(dialogs).options.find((option) => option.label === 'studio')?.key,
    );
    mesh.handle({
      type: 'project_settings',
      settings: { version: 1, order: [], projects: { [PROJECT_ID]: { last_location: 'local' } } },
    });
    project.handlePaletteResult(NEW_WORKTREE, null);
    expect(lastDialog(dialogs).initialKey).toBe(ROOT);
  });

  it("should create at the chosen location with fetch_base, through that computer's daemon, and remember it", async () => {
    const { project, dialogs, remote, local, stored } = setup({ studioAnswers: [CREATED] });
    project.handlePaletteResult(NEW_WORKTREE, null);
    const target = lastDialog(dialogs);
    const studioOption = target.options.find((option) => option.label === 'studio');
    if (studioOption === undefined) throw new Error('no studio option');
    const outcome = await target.submit(studioOption, false);
    expect(outcome).toEqual({ kind: 'created', worktreeId: 'wt-feature' });
    expect(remote.sent).toEqual([
      { type: 'create_worktree', project_root: '/srv/notes', name: 'feature', fetch_base: true },
    ]);
    expect(local.sent.filter((request) => request.type === 'create_worktree')).toEqual([]);
    expect(stored()).toBe(studioOption.locationKey);
  });

  it("should pin a mesh computer's new worktree to this computer's HEAD, with no C6 flags (MESH-BRIDGE R2)", async () => {
    const { project, dialogs, remote, app, local } = setup({
      studioAnswers: [CREATED, { type: 'spawn_result', agent_id: 'ag-1', worktree_id: 'wt-2' }],
      studioKind: 'mesh',
    });
    project.handlePaletteResult(NEW_WORKTREE, null);
    const target = lastDialog(dialogs);
    const studioOption = target.options.find((option) => option.label === 'studio');
    if (studioOption === undefined) throw new Error('no studio option');
    expect(await target.submit(studioOption, false)).toEqual({
      kind: 'created',
      worktreeId: 'wt-feature',
    });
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
    const { project, dialogs, local, app } = setup({
      studioAnswers: [CREATED],
      studioKind: 'mesh',
    });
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
    project.handlePaletteResult(NEW_WORKTREE, null);
    const target = lastDialog(dialogs);
    const studioOption = target.options.find((option) => option.label === 'studio');
    if (studioOption === undefined) throw new Error('no studio option');
    await target.submit(studioOption, false);
    expect(local.sent.filter((request) => request.type === 'mirror_publish')).toEqual([]);
  });

  it('should create from the local base, with no C6 flags, on a daemon below protocol 24, and label it', async () => {
    for (const studioProtocol of [PROJECT_PLACEMENT_PROTOCOL - 1, null]) {
      const { project, dialogs, remote } = setup({ studioAnswers: [CREATED], studioProtocol });
      project.handlePaletteResult(NEW_WORKTREE, null);
      const target = lastDialog(dialogs);
      expect(target.options.map((option) => [option.label, option.baseIsLocal])).toEqual([
        ['This computer', false],
        ['studio', true],
      ]);
      const studioOption = target.options.find((option) => option.label === 'studio');
      if (studioOption === undefined) throw new Error('no studio option');
      await target.submit(studioOption, false);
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
    project.handlePaletteResult(NEW_WORKTREE, null);
    const target = lastDialog(dialogs);
    const studioOption = target.options.find((option) => option.label === 'studio');
    if (studioOption === undefined) throw new Error('no studio option');
    const failed = await target.submit(studioOption, false);
    expect(failed.kind).toBe('fetchFailed');
    expect(app.store.getState().pendingWorktreeDestination).toBeNull();
    await target.submit(studioOption, true);
    expect(remote.sent[1]).toEqual({
      type: 'create_worktree',
      project_root: '/srv/notes',
      name: 'feature',
      allow_local_base: true,
    });
  });

  it('should keep Child Worktree under the selected worktree, without the picker or the C6 flags', async () => {
    const { project, dialogs, local } = setup();
    project.handlePaletteResult({ ...NEW_WORKTREE, nested: true }, null, undefined, 'wt-parent');
    await settle();
    expect(dialogs).toEqual([]);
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
});

describe('New worktree in a project with one checkout', () => {
  it('should create at once with fetch_base, and show no picker', async () => {
    const { project, dialogs, local } = setup({ withStudio: false, localAnswers: [CREATED] });
    project.handlePaletteResult(NEW_WORKTREE, null);
    await settle();
    expect(dialogs).toEqual([]);
    expect(local.sent.filter((request) => request.type === 'create_worktree')).toEqual([
      { type: 'create_worktree', project_root: ROOT, name: 'feature', fetch_base: true },
    ]);
  });

  it('should open the dialog on a failed fetch, without the picker', async () => {
    const { project, dialogs } = setup({
      withStudio: false,
      localAnswers: [JSON.parse(FAILED_NO_TIP_FIXTURE)],
    });
    project.handlePaletteResult(NEW_WORKTREE, null);
    await settle();
    const target = lastDialog(dialogs);
    expect(target.showsPicker).toBe(false);
    expect(target.initialFailure?.failure.local_tip).toBeNull();
    expect(target.initialFailure?.key).toBe(ROOT);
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
    expect(target.initialFailure?.failure.base).toBe('main');
    const option = target.options[0];
    if (option === undefined) throw new Error('no option');
    expect(await target.submit(option, true)).toEqual({ kind: 'created', worktreeId: 'wt-1' });
    expect(local.sent.filter((request) => request.type === 'spawn')[1]).toEqual({
      ...spawn,
      allow_local_base: true,
    });
  });

  it('should ask where first in a project at several locations, then spawn at the chosen one (APP-023)', async () => {
    const spawned: Response = {
      type: 'spawn_result',
      worktree_id: 'wt-2',
      agent_id: 'ag-2',
      status: 'streaming',
    } as unknown as Response;
    const { project, dialogs, local, remote, stored } = setup({ studioAnswers: [spawned] });
    project.createAgent({ agent: 'claude', prompt: 'hi', isWorktree: true, selection: null });
    await settle();
    expect(local.sent.filter((request) => request.type === 'spawn')).toEqual([]);
    const target = lastDialog(dialogs);
    expect(target.showsPicker).toBe(true);
    expect(target.options.map((option) => option.locationKey)).toEqual(['local', 's1']);
    expect(target.initialKey).toBe(ROOT);
    const studioOption = target.options.find((option) => option.label === 'studio');
    if (studioOption === undefined) throw new Error('no studio option');
    expect(await target.submit(studioOption, false)).toEqual({
      kind: 'created',
      worktreeId: 'wt-2',
    });
    expect(remote.sent).toEqual([
      {
        type: 'spawn',
        project_root: '/srv/notes',
        prompt: 'hi',
        agent: 'claude',
        name: null,
        root: false,
        worktree: null,
        command: null,
        mode: spawnMode(),
        fetch_base: true,
      },
    ]);
    expect(local.sent.filter((request) => request.type === 'spawn')).toEqual([]);
    expect(stored()).toBe(studioOption.locationKey);
  });
});
