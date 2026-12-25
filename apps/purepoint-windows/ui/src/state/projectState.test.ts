// ProjectState (WIN-6.0): open sequence, status-event application, kill suppression, spawns and
// the remote layout restore, with the daemon and backend events stood in for.
import { describe, expect, it, vi } from 'vitest';
import {
  adoptingWorkspace,
  browserContent,
  setSurfaceContent,
  worktreeContainer,
  type Workspace,
} from '../model/workspace';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const { ProjectState } = await import('./projectState');
const { WorkspaceRegistry } = await import('./workspaceRegistry');
const { ManualScheduler, MemoryWorkspacePersistence } =
  await import('./workspaceRegistry.fixtures');
const { CachedWorkspacePersistence } = await import('./cachedWorkspacePersistence');
const { RemoteLayoutSaver } = await import('./remoteLayoutSaver');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;
type AgentStatusReport = import('../protocol').AgentStatusReport;
type WorktreeEntry = import('../protocol').WorktreeEntry;
type ProjectEnvironment = import('./projectState').ProjectEnvironment;
type ProjectStateOwner = import('./projectState').ProjectStateOwner;
type LayoutHostIO = import('../model/workspacePersistence').LayoutHostIO;

const root = 'C:\\work\\app';

const tick = () =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, 0);
  });

async function until(condition: () => boolean): Promise<void> {
  for (let i = 0; i < 200 && !condition(); i += 1) await tick();
  expect(condition()).toBe(true);
}

function report(id: string, extra: Partial<AgentStatusReport> = {}): AgentStatusReport {
  return {
    id,
    name: id,
    agent_type: 'claude',
    status: 'running',
    pid: null,
    exit_code: null,
    idle_seconds: null,
    worktree_id: null,
    started_at: '',
    suspended: false,
    ...extra,
  };
}

function worktreeEntry(id: string, agentIds: string[]): WorktreeEntry {
  return {
    id,
    name: id,
    path: `C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\${id}`,
    branch: `pu/${id}`,
    baseBranch: null,
    status: 'active',
    createdAt: '',
    agents: Object.fromEntries(
      agentIds.map((agentId) => [
        agentId,
        {
          id: agentId,
          name: agentId,
          agentType: 'claude',
          status: 'running' as const,
          prompt: null,
          startedAt: '',
          suspended: false,
        },
      ]),
    ),
  };
}

/** A daemon answering from a script; every request is recorded. */
function daemon(answer: (request: Request) => Response | Promise<Response>) {
  const requests: Request[] = [];
  return {
    requests,
    client: {
      send: (request: Request) => {
        requests.push(request);
        return Promise.resolve(answer(request));
      },
    },
  };
}

function status(agents: AgentStatusReport[] = [], worktrees: WorktreeEntry[] = []): Response {
  return { type: 'status_report', worktrees, agents };
}

function owner(): ProjectStateOwner & {
  errors: (string | null)[];
  toasts: string[];
  active: string | null;
  pendingAgent: string | null;
  pendingWorktree: { projectId: string; worktreeId: string } | null;
  project: unknown;
} {
  const o = {
    errors: [] as (string | null)[],
    toasts: [] as string[],
    showError(message: string) {
      o.toasts.push(message);
    },
    active: null as string | null,
    pendingAgent: null as string | null,
    pendingWorktree: null as { projectId: string; worktreeId: string } | null,
    project: null as unknown,
    setDaemonError(message: string | null) {
      o.errors.push(message);
    },
    projectState() {
      return o.project as never;
    },
    setActiveProjectRoot(r: string | null) {
      o.active = r;
    },
    setPendingSelectAgentId(id: string | null) {
      o.pendingAgent = id;
    },
    setPendingWorktreeDestination(destination: { projectId: string; worktreeId: string } | null) {
      o.pendingWorktree = destination;
    },
  };
  return o;
}

function environment(overrides: Partial<ProjectEnvironment> = {}) {
  const calls: string[] = [];
  let now = 0;
  const env: ProjectEnvironment = {
    startSubscriptions: (r) => {
      calls.push(`subscribe ${r}`);
      return Promise.resolve();
    },
    stopSubscriptions: (r) => {
      calls.push(`unsubscribe ${r}`);
      return Promise.resolve(true);
    },
    watchManifest: (r) => {
      calls.push(`watch ${r}`);
      return Promise.resolve(7);
    },
    unwatch: (id) => {
      calls.push(`unwatch ${String(id)}`);
      return Promise.resolve(true);
    },
    sendReleasingWatchers: (request, send) => {
      calls.push(`send ${request.type}`);
      return send(request);
    },
    sleep: (ms) => {
      now += ms;
      return Promise.resolve();
    },
    now: () => now,
    log: () => {},
    ...overrides,
  };
  return { env, calls };
}

function memoryHost(): LayoutHostIO {
  return {
    stat: () => Promise.resolve(null),
    read: () => Promise.resolve(null),
    write: () => Promise.resolve(1),
  };
}

function setup(answer: (request: Request) => Response | Promise<Response>) {
  const { client, requests } = daemon(answer);
  const layout = new CachedWorkspacePersistence({ host: memoryHost() });
  const registry = new WorkspaceRegistry({ persistence: layout, scheduler: new ManualScheduler() });
  const logs: string[] = [];
  const { env, calls } = environment({ log: (message) => logs.push(message) });
  const project = new ProjectState({
    projectRoot: root,
    client,
    registry,
    layout,
    environment: env,
  });
  const o = owner();
  o.project = project;
  project.owner = o;
  return { project, registry, layout, requests, calls, logs, owner: o };
}

describe('ProjectState', () => {
  it('watches an already registered project without registering again and resumes suspended agents', async () => {
    const { project, registry, requests, calls } = setup((request) => {
      if (request.type === 'init') return { type: 'init_result', created: false };
      if (request.type === 'status') return status([report('ag-1', { suspended: true })]);
      return { type: 'resume_result', agent_id: 'ag-1', status: 'running' };
    });
    project.startWatching();
    await until(() => requests.some((r) => r.type === 'resume'));
    expect(requests.map((r) => r.type)).toEqual(['status', 'resume']);
    expect(calls).toEqual([`watch ${root}`, `subscribe ${root}`]);
    expect(project.hasLoadedWorktrees).toBe(true);
    expect(project.rootAgents.map((a) => a.id)).toEqual(['ag-1']);
    expect(registry.workspaces(root).map((w) => w.id)).toEqual(['ws-ag-1']);
    expect(project.snapshot()).toMatchObject({
      projectId: root,
      layoutError: null,
    });
  });

  it('keeps suspended agents benched when asked, once', async () => {
    const { project, requests } = setup((request) =>
      request.type === 'status'
        ? status([report('ag-1', { suspended: true })])
        : { type: 'init_result', created: false },
    );
    project.keepsSuspendedAgentsOnNextOpen = true;
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    await tick();
    expect(requests.some((r) => r.type === 'resume')).toBe(false);
    expect(project.keepsSuspendedAgentsOnNextOpen).toBe(false);
  });

  it('retries registration after BUSY and surfaces an explicit refusal', async () => {
    let attempts = 0;
    const busy = setup((request) => {
      if (request.type !== 'reopen_project') return status();
      attempts += 1;
      return attempts < 3
        ? { type: 'error', code: 'BUSY', message: 'busy' }
        : { type: 'init_result', created: true };
    });
    busy.project.startWatching('picker');
    await until(() => busy.project.hasLoadedWorktrees);
    expect(attempts).toBe(3);

    const refused = setup(() => ({ type: 'error', code: 'BAD_ROOT', message: 'no such root' }));
    refused.project.startWatching('picker');
    await until(() => refused.owner.toasts.length > 0);
    expect(refused.owner.errors).toEqual([]);
    expect(refused.owner.toasts).toContain(`Could not open ${root}: no such root`);
  });

  it('shows a daemon refusal when the user chose the project from the picker', async () => {
    const {
      project,
      owner: o,
      requests,
    } = setup(() => ({
      type: 'error',
      code: 'project_root_not_allowed',
      message: 'Register a project directory instead',
    }));
    project.startWatching('picker');
    await until(() => o.toasts.length > 0);
    expect(o.toasts).toEqual([`Could not open ${root}: Register a project directory instead`]);
    expect(o.errors).toEqual([]);
    expect(requests).toHaveLength(1);
  });

  it('does not resend a registration whose reply was lost', async () => {
    const { project, owner: o, requests } = setup(() => Promise.reject(new Error('pipe closed')));
    project.startWatching('picker');
    await until(() => o.toasts.length > 0);
    expect(requests.map((request) => request.type)).toEqual(['reopen_project']);
    expect(o.toasts).toEqual([`Could not open ${root}: pipe closed`]);
  });

  it('drops a browser from a removed worktree on a status, never on the last-known worktrees', async () => {
    const { project, registry, layout } = setup(() => ({ type: 'ok' }));
    await layout.open(root);
    project.applyStatusEvent([worktreeEntry('wt-1', ['ag-1'])], []);
    await until(() => registry.workspace('ws-ag-1') !== null);
    registry.newTab('ws-ag-1', 0, browserContent('T-1', null));

    // The worktrees shown until the daemon answers, then a change made on them here.
    project.restoreWorktrees([]);
    project.removeAndKillAgent('ag-1');
    expect(registry.workspaces(root).map((w) => w.id)).toEqual(['ws-ag-1']);

    project.applyStatusEvent([], []);
    await until(() => registry.workspaces(root).length === 0);
  });

  it('applies status events and drops a killed agent until the manifest catches up', async () => {
    const { project, registry } = setup((request) =>
      request.type === 'status'
        ? status()
        : request.type === 'kill'
          ? { type: 'kill_result', killed: ['ag-2'], exit_codes: {}, skipped: [] }
          : { type: 'init_result', created: false },
    );
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    project.applyStatusEvent([worktreeEntry('wt-1', ['ag-2'])], [report('ag-1')]);
    await until(() => project.worktrees.length === 1);
    expect(project.allAgents.map((a) => a.id)).toEqual(['ag-2', 'ag-1']);
    expect(project.worktreeId('ag-2')).toBe('wt-1');

    project.removeAndKillAgent('ag-2');
    expect(project.agent('ag-2')).toBeNull();
    // A status push from before the kill landed must not bring it back.
    project.applyStatusEvent([worktreeEntry('wt-1', ['ag-2'])], [report('ag-1')]);
    await tick();
    expect(project.agent('ag-2')).toBeNull();
    expect(registry.workspaceIdForAgent('ag-2')).toBeNull();
    // Once the manifest drops it, a new agent with that id would show again.
    project.applyStatusEvent([worktreeEntry('wt-1', [])], [report('ag-1')]);
    await tick();
    project.applyStatusEvent([worktreeEntry('wt-1', ['ag-2'])], [report('ag-1')]);
    await tick();
    expect(project.agent('ag-2')).not.toBeNull();
  });

  it('brings a killed agent back when the daemon refuses the kill', async () => {
    const { project, owner: o } = setup((request) => {
      if (request.type === 'kill') return { type: 'error', code: 'NOPE', message: 'refused' };
      if (request.type === 'status') return status([report('ag-1')]);
      return { type: 'init_result', created: false };
    });
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    project.removeAndKillAgent('ag-1');
    expect(project.agent('ag-1')).toBeNull();
    await until(() => project.agent('ag-1') !== null);
    expect(o.errors).toEqual([]);
    expect(o.toasts).toEqual(['refused']);
  });

  it('coalesces rapid refreshes into the active load and one more, and drops queued work on stop', async () => {
    const gates: ((response: Response) => void)[] = [];
    const { project, requests } = setup(() => new Promise((resolve) => gates.push(resolve)));
    project.refresh();
    project.refresh();
    project.refresh();
    expect(requests).toHaveLength(1);
    gates[0]?.(status([report('ag-first')]));
    await until(() => requests.length === 2);
    expect(project.rootAgents.map(({ id }) => id)).toEqual(['ag-first']);
    gates[1]?.(status([report('ag-last')]));
    await until(() => project.agent('ag-last') !== null);
    expect(requests).toHaveLength(2);

    project.refresh();
    expect(requests).toHaveLength(3);
    project.refresh();
    project.stopWatching();
    gates[2]?.(status([report('ag-stopped')]));
    await tick();
    expect(requests).toHaveLength(3);
    expect(project.agent('ag-stopped')).toBeNull();

    project.refresh();
    expect(requests).toHaveLength(4);
    gates[3]?.(status());
  });

  it('logs a failed refresh and loads the queued snapshot', async () => {
    let loads = 0;
    const {
      project,
      owner: o,
      logs,
    } = setup(() => {
      loads += 1;
      return loads === 1
        ? Promise.reject(new Error('connection closed'))
        : status([report('ag-live')]);
    });
    project.refresh();
    project.refresh();
    await until(() => project.agent('ag-live') !== null);
    expect(logs).toEqual([expect.stringContaining('connection closed')]);
    expect(o.errors).toEqual([]);
    expect(o.toasts).toEqual([]);
  });

  it('retries actions only when safe and logs the exhausted transport failure', async () => {
    for (const [action, mayHaveReachedDaemon, expectedAttempts] of [
      ['all', false, 2],
      ['all', true, 1],
      ['worktree', true, 1],
      ['agent', true, 2],
    ] as const) {
      const {
        project,
        requests,
        logs,
        owner: o,
      } = setup((request) =>
        request.type === 'status'
          ? status()
          : Promise.reject(Object.assign(new Error('connection closed'), { mayHaveReachedDaemon })),
      );
      if (action === 'all') project.killAllAgents();
      else if (action === 'worktree') project.killWorktreeAgents('wt-1');
      else project.killAgent('ag-1');
      await until(() => logs.some((entry) => entry.includes('kill request')));
      expect(requests.filter(({ type }) => type === 'kill')).toHaveLength(expectedAttempts);
      expect(o.errors).toEqual([]);
      expect(o.toasts).toEqual([]);
    }
  });

  it('never sends a change again whose answer was lost on the way from another machine', async () => {
    const {
      project,
      requests,
      owner: o,
    } = setup((request) =>
      request.type === 'kill' ? { type: 'error', code: 'ANSWER_LOST', message: 'lost' } : status(),
    );
    project.killAgent('ag-1');
    await until(() => o.toasts.length > 0);
    expect(requests.filter(({ type }) => type === 'kill')).toHaveLength(1);
    expect(o.toasts).toEqual(['lost']);
  });

  it('does not replay a rename after the daemon may have handled it', async () => {
    const { project, requests, logs } = setup((request) =>
      request.type === 'rename'
        ? Promise.reject(
            Object.assign(new Error('connection closed'), { mayHaveReachedDaemon: true }),
          )
        : status(),
    );
    project.renameAgent('ag-1', 'old name');
    project.renameAgent('ag-1', 'new name');
    await until(() => logs.filter((entry) => entry.includes('rename request')).length === 2);
    expect(requests.filter(({ type }) => type === 'rename')).toHaveLength(2);
  });

  it('does not retry an older rename after a newer rename succeeds', async () => {
    let currentName = '';
    let rejected = false;
    const { project, requests, logs } = setup((request) => {
      if (request.type !== 'rename') return status();
      if (request.name === 'old name' && !rejected) {
        rejected = true;
        return Promise.reject(
          Object.assign(new Error('connection closed'), { mayHaveReachedDaemon: false }),
        );
      }
      currentName = request.name;
      return { type: 'ok' };
    });
    project.renameAgent('ag-1', 'old name');
    project.renameAgent('ag-1', 'new name');
    await until(
      () => requests.length >= 3 || logs.some((entry) => entry.includes('rename request')),
    );
    expect(requests.filter(({ type }) => type === 'rename')).toHaveLength(2);
    expect(currentName).toBe('new name');
  });

  it('restarts the open sequence when the daemon is lost, clearing signals', async () => {
    const signal = {
      identity: {
        agent_id: 'ag-1',
        worktree_id: null,
        launch_id: 'l',
        generation: 1,
        native_session_id: 'n',
      },
    } as never;
    const { project, requests } = setup((request) =>
      request.type === 'status'
        ? status([report('ag-1', { signal })])
        : { type: 'init_result', created: false },
    );
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    expect(project.rootAgents[0]?.signal).not.toBeNull();
    expect(requests.filter((r) => r.type === 'status')).toHaveLength(1);
    project.handleSubscriptionState({ kind: 'workspace', projectRoot: root, state: 'daemon_lost' });
    project.handleSubscriptionState({ kind: 'status', projectRoot: root, state: 'subscribed' });
    expect(requests.filter((r) => r.type === 'status')).toHaveLength(1);
    project.handleSubscriptionState({ kind: 'status', projectRoot: root, state: 'daemon_lost' });
    expect(project.rootAgents[0]?.signal).toBeNull();
    await until(() => requests.filter((r) => r.type === 'status').length === 2);
    expect(
      requests.some((request) => request.type === 'init' || request.type === 'reopen_project'),
    ).toBe(false);
  });

  it('keeps migration guidance until an existing project refreshes successfully', async () => {
    let migrated = false;
    const {
      project,
      requests,
      owner: o,
    } = setup((request) =>
      request.type === 'status' && migrated
        ? status([], [worktreeEntry('existing', [])])
        : { type: 'error', code: 'MANIFEST_MIGRATION_REQUIRED', message: 'v1 manifest' },
    );
    project.startWatching();
    await until(() => project.snapshot().worktreeMigrationRequired === true);
    expect(o.toasts).toEqual([]);
    migrated = true;
    project.handleManifestChanged();
    await until(() => project.hasLoadedWorktrees);
    expect(project.snapshot().worktreeMigrationRequired).toBe(false);
    expect(project.worktrees.map((worktree) => worktree.id)).toEqual(['existing']);
    expect(requests.some((request) => request.type === 'init')).toBe(false);
  });

  it('retries a pending project registration after migration without closing the project', async () => {
    let migrated = false;
    const {
      project,
      requests,
      owner: o,
    } = setup((request) => {
      if (!migrated) {
        return { type: 'error', code: 'MANIFEST_MIGRATION_REQUIRED', message: 'v1 manifest' };
      }
      return request.type === 'init' ? { type: 'init_result', created: false } : status();
    });
    project.startWatching('legacy');
    await until(() => project.snapshot().worktreeMigrationRequired === true);
    expect(project.isRegistering).toBe(true);
    expect(o.toasts).toEqual([]);
    migrated = true;
    project.handleManifestChanged();
    await until(() => project.hasLoadedWorktrees);
    expect(project.snapshot().worktreeMigrationRequired).toBe(false);
    expect(project.isRegistering).toBe(false);
    expect(requests.filter((request) => request.type === 'init')).toHaveLength(2);
  });

  it('refreshes on a manifest change', async () => {
    let agents = [report('ag-1')];
    const { project } = setup((request) =>
      request.type === 'status' ? status(agents) : { type: 'init_result', created: false },
    );
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    agents = [report('ag-1'), report('ag-2')];
    project.handleManifestChanged();
    await until(() => project.rootAgents.length === 2);
  });

  it('spawns Codex in the selected worktree with automatic mode when no preference is set', async () => {
    const {
      project,
      requests,
      owner: o,
    } = setup((request) =>
      request.type === 'spawn'
        ? { type: 'spawn_result', worktree_id: 'wt-1', agent_id: 'ag-new', status: 'running' }
        : request.type === 'create_worktree'
          ? { type: 'create_worktree_result', worktree_id: 'wt-9' }
          : { type: 'ok' },
    );
    project.createAgent({
      agent: 'codex',
      prompt: 'go',
      selection: { kind: 'worktree', id: 'wt-1' },
    });
    await until(() => o.pendingAgent !== null);
    expect(requests[0]).toEqual({
      type: 'spawn',
      project_root: root,
      prompt: 'go',
      agent: 'codex',
      name: null,
      root: false,
      worktree: 'wt-1',
      command: null,
      mode: null,
    });
    expect(o.pendingAgent).toBe('ag-new');
    expect(o.active).toBe(root);
    project.createWorktree('feature');
    await until(() => o.pendingWorktree !== null);
    expect(o.pendingWorktree).toEqual({ projectId: root, worktreeId: 'wt-9' });
  });

  it('routes palette results', async () => {
    const { project, requests } = setup(() => ({ type: 'ok' }));
    const swarms: string[] = [];
    project.handlePaletteResult(
      {
        kind: 'runSwarm',
        def: {
          name: 'full',
          worktree_count: 1,
          worktree_template: '',
          roster: [],
          include_terminal: false,
          scope: 'local',
        },
      },
      null,
      (r, name) => {
        swarms.push(`${r}:${name}`);
        return Promise.resolve();
      },
    );
    expect(swarms).toEqual([`${root}:full`]);
    // A worktree is selected for both named worktrees; only the explicit child action nests.
    const selected = { kind: 'worktree', id: 'wt-parent', projectId: root } as const;
    project.handlePaletteResult({ kind: 'createWorktree', name: null, nested: false }, null);
    project.handlePaletteResult({ kind: 'createWorktree', name: 'slice', nested: false }, selected);
    project.handlePaletteResult({ kind: 'createWorktree', name: 'child', nested: true }, selected);
    project.handlePaletteResult({ kind: 'openFilePane', path: null }, null);
    await until(() => requests.length === 3);
    expect(requests[0]).toEqual({ type: 'create_worktree', project_root: root, name: null });
    expect(requests[1]).toEqual({ type: 'create_worktree', project_root: root, name: 'slice' });
    expect(requests[2]).toEqual({
      type: 'nested_worktree',
      project_root: root,
      parent_worktree_id: 'wt-parent',
      request: { type: 'create_worktree', project_root: root, name: 'child' },
    });
  });

  it('starts an agent with its saved prompt over its own, and what is typed over both', async () => {
    const {
      project,
      requests,
      owner: o,
    } = setup((request) =>
      request.type === 'get_template'
        ? request.name === 'review'
          ? {
              type: 'template_detail',
              name: 'review',
              description: '',
              agent: '',
              body: 'saved',
              source: 'local',
              variables: [],
              command: null,
            }
          : { type: 'error', code: 'NOT_FOUND', message: 'no template' }
        : { type: 'ok' },
    );
    const def = {
      name: 'reviewer',
      agent_type: 'claude',
      template: 'review',
      inline_prompt: 'own',
      tags: [],
      scope: 'local',
      available_in_command_dialog: true,
      icon: null,
    };
    const prompts = () => requests.flatMap((r) => (r.type === 'spawn' ? [r.prompt] : []));
    project.handlePaletteResult({ kind: 'spawnAgentDef', def, prompt: null }, null);
    await until(() => prompts().length === 1);
    project.handlePaletteResult({ kind: 'spawnAgentDef', def, prompt: 'typed' }, null);
    await until(() => prompts().length === 2);
    const own = { ...def, template: null };
    project.handlePaletteResult({ kind: 'spawnAgentDef', def: own, prompt: null }, null);
    await until(() => prompts().length === 3);
    expect(prompts()).toEqual(['saved', 'typed', 'own']);

    const gone = { ...def, template: 'gone' };
    project.handlePaletteResult({ kind: 'spawnAgentDef', def: gone, prompt: null }, null);
    await until(() => o.toasts.length > 0);
    expect(o.toasts).toEqual(['Could not start reviewer: its saved prompt gone was not found.']);
    expect(prompts()).toHaveLength(3);
  });

  it('sends worktree removals through the watcher release', async () => {
    const { project, calls, requests } = setup(() => ({ type: 'ok' }));
    project.deleteWorktree('wt-1', false);
    project.deleteWorktree('wt-3', true);
    project.killWorktreeAgents('wt-2');
    project.renameAgent('ag-1', 'new');
    project.killAllAgents();
    await until(() => requests.length === 5);
    expect(calls).toEqual([
      'send delete_worktree',
      'send delete_worktree_local',
      'send kill',
      'send rename',
      'send kill',
    ]);
    expect(requests[1]).toEqual({
      type: 'delete_worktree_local',
      project_root: root,
      worktree_id: 'wt-3',
    });
    expect(requests[2]).toEqual({ type: 'kill', project_root: root, target: { worktree: 'wt-2' } });
  });

  it('shows a manifest error after the worktree directory was removed', async () => {
    const error =
      'The directory was removed. Resolve the manifest error and retry the same removal option.';
    const {
      project,
      requests,
      owner: o,
    } = setup(() => ({
      type: 'delete_worktree_result',
      worktree_id: 'wt-1',
      killed_agents: [],
      branch_deleted: false,
      remote_deleted: false,
      directory_removed: true,
      error,
    }));

    project.deleteWorktree('wt-1', true);
    await until(() => o.toasts.length > 0);
    expect(o.toasts).toEqual([error]);
    expect(requests.map((request) => request.type)).toEqual(['delete_worktree_local']);
  });

  it('drops a worktree the daemon no longer has, with no error, and reloads', async () => {
    let gone = false;
    const { project, owner: o } = setup((request) => {
      if (request.type === 'status') {
        return status(
          [],
          (gone ? ['wt-2'] : ['wt-1', 'wt-2']).map((id) => worktreeEntry(id, [])),
        );
      }
      gone = true;
      return { type: 'error', code: 'WORKTREE_NOT_FOUND', message: 'worktree wt-1 not found' };
    });
    project.startWatching();
    await until(() => project.worktrees.length === 2);

    project.deleteWorktree('wt-1', true);
    await until(() => project.worktrees.length === 1);

    expect(project.worktrees.map(({ id }) => id)).toEqual(['wt-2']);
    expect(o.toasts).toEqual([]);
  });

  it('shows any other refused removal and keeps the row', async () => {
    const { project, owner: o } = setup((request) =>
      request.type === 'status'
        ? status([], [worktreeEntry('wt-1', [])])
        : { type: 'error', code: 'WORKTREE_BUSY', message: 'busy' },
    );
    project.startWatching();
    await until(() => project.worktrees.length === 1);

    project.deleteWorktree('wt-1', true);
    await until(() => o.toasts.length === 1);

    expect(o.toasts).toEqual(['busy']);
    expect(project.worktrees).toHaveLength(1);
  });

  it('stays stopped when its stream is reported lost after it stopped', async () => {
    const { project, calls } = setup(() => status());
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    project.stopWatching();
    await tick();
    calls.length = 0;

    project.handleSubscriptionState({ kind: 'status', projectRoot: root, state: 'daemon_lost' });
    await tick();

    expect(calls).toEqual([]);
  });

  it('reserves a tab, writes the layout, and binds the spawned agent to it', async () => {
    const { project, registry, layout, requests } = setup((request) => {
      if (request.type === 'spawn') {
        return { type: 'spawn_result', worktree_id: null, agent_id: 'ag-2', status: 'running' };
      }
      if (request.type === 'status') return status([report('ag-1')]);
      return { type: 'init_result', created: false };
    });
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    await layout.open(root);
    const workspace = registry.workspace('ws-ag-1');
    expect(workspace).not.toBeNull();
    const surfaceId = registry.newTab('ws-ag-1', workspace?.focusedLeafId ?? 0);
    expect(surfaceId).not.toBeNull();
    project.spawnAgentForSurface({
      agent: 'claude',
      prompt: '',
      workspaceId: 'ws-ag-1',
      surfaceId: surfaceId ?? 0,
    });
    await until(() => requests.some((r) => r.type === 'spawn'));
    const spawn = requests.find((r) => r.type === 'spawn');
    expect(spawn).toMatchObject({
      root: true,
      worktree: null,
      placement: { workspace: 'ws-ag-1', surface: surfaceId },
    });
    await until(() => registry.workspaceIdForAgent('ag-2') === 'ws-ag-1');
  });

  it.each(['closed', 'repurposed'])(
    'cancels a workspace launch when its reserved tab is %s during the local layout flush',
    async (change) => {
      const initial = report('ag-1');
      const { project, registry, layout, requests } = setup(() => ({ type: 'ok' }));
      await layout.open(root);
      const id = 'ws-ag-1';
      project.applyStatusEvent([], [initial]);
      await until(() => registry.workspace(id) !== null);
      let finishFlush = () => {};
      const flush = vi.spyOn(layout, 'flush').mockReturnValue(
        new Promise<void>((resolve) => {
          finishFlush = resolve;
        }),
      );
      const surfaceId = registry.newTab(id, 0);
      if (surfaceId == null || surfaceId === 0) throw new Error('Expected the reserved tab');
      project.spawnAgentForSurface({ agent: 'claude', prompt: '', workspaceId: id, surfaceId });
      expect(flush).toHaveBeenCalledOnce();

      if (change === 'closed') registry.closeTab(id, surfaceId);
      else registry.openFile(id, surfaceId, 'README.md');
      finishFlush();
      await tick();

      expect(requests.filter((request) => request.type === 'spawn')).toEqual([]);
      project.applyStatusEvent([], [initial, report('ag-2')]);
      await until(() => registry.workspaceIdForAgent('ag-2') === 'ws-ag-2');
    },
  );

  it('stops watching: unwatches the manifest and stops the subscriptions', async () => {
    const { project, calls } = setup((request) =>
      request.type === 'status' ? status() : { type: 'init_result', created: false },
    );
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    project.stopWatching();
    await until(() => calls.includes('unwatch 7'));
    expect(calls).toContain(`unsubscribe ${root}`);
  });
});

describe('ProjectState remote projects', () => {
  const machineId = 'm-studio';

  it.each(['timed out', 'failed', 'saved'])(
    'only spawns into a remote tab after its layout write is confirmed (%s)',
    async (outcome) => {
      const registry = new WorkspaceRegistry({
        persistence: new MemoryWorkspacePersistence(),
        scheduler: new ManualScheduler(),
      });
      const { client, requests } = daemon(() => ({ type: 'ok' }));
      let finishWrite = () => {};
      const blocked = new Promise<number>((resolve) => {
        finishWrite = () => {
          resolve(5);
        };
      });
      const host: LayoutHostIO = {
        ...memoryHost(),
        write: () => {
          if (outcome === 'timed out') return blocked;
          if (outcome === 'failed') return Promise.reject(new Error('write failed'));
          return Promise.resolve(5);
        },
      };
      const project = new ProjectState({
        projectRoot: '/srv/app',
        machineId,
        client,
        registry,
        layoutHost: host,
      });
      const projectOwner = owner();
      projectOwner.project = project;
      project.owner = projectOwner;
      const saver = project.remoteLayoutSaver;
      if (saver === null) throw new Error('Expected a remote layout saver');
      await ProjectState.restoreRemoteLayout({
        projectRoot: project.projectRoot,
        projectId: project.projectId,
        host,
        registry,
        saver,
        isCancelled: () => false,
        sleep: () => Promise.resolve(),
      });
      project.applyStatusEvent([], [report('ag-1')]);
      const id = 'ws-ag-1';
      await until(() => registry.workspace(id) !== null);
      vi.useFakeTimers();
      try {
        const surfaceId = registry.newTab(id, 0);
        if (surfaceId === null) throw new Error('Expected the reserved tab');
        project.spawnAgentForSurface({ agent: 'claude', prompt: '', workspaceId: id, surfaceId });
        await vi.advanceTimersByTimeAsync(5000);
        expect(requests.filter((request) => request.type === 'spawn')).toHaveLength(
          outcome === 'saved' ? 1 : 0,
        );
        expect(projectOwner.toasts).toEqual(
          outcome === 'saved' ? [] : ['Could not save the remote tab before starting the agent.'],
        );
        expect(projectOwner.errors).toEqual([]);
        if (outcome !== 'saved') {
          project.applyStatusEvent([], [report('ag-1'), report('ag-other')]);
          await vi.advanceTimersByTimeAsync(0);
          expect(registry.workspaceIdForAgent('ag-other')).toBe('ws-ag-other');
        }
      } finally {
        finishWrite();
        vi.useRealTimers();
      }
    },
  );

  it('restores the remote layout through the host, retrying a failed read', async () => {
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    const projectId = `machine:${machineId}:/srv/app`;
    let reads = 0;
    const host: LayoutHostIO = {
      stat: () => Promise.resolve(null),
      read: () => {
        reads += 1;
        return reads === 1 ? Promise.reject(new Error('link dropped')) : Promise.resolve(null);
      },
      write: () => Promise.resolve(5),
    };
    const saver = RemoteLayoutSaver.forHost('/srv/app', host);
    const delays: number[] = [];
    let errorSeen: string | null = null;
    await ProjectState.restoreRemoteLayout({
      projectRoot: '/srv/app',
      projectId,
      host,
      registry,
      saver,
      isCancelled: () => false,
      sleep: (ms) => {
        delays.push(ms);
        errorSeen = registry.layoutErrorsByProject[projectId] ?? null;
        return Promise.resolve();
      },
    });
    expect(delays).toEqual([2000]);
    expect(errorSeen).toBe("Could not restore this project's layout: link dropped");
    expect(registry.layoutErrorsByProject[projectId]).toBeUndefined();
    expect(registry.workspaces(projectId)).toEqual([]);
  });

  it('drops a saved browser only on a live status: not on a close before the first one, offline, or while adopting', async () => {
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    const project = new ProjectState({
      projectRoot: '/srv/app',
      machineId,
      client: daemon(() => ({ type: 'ok' })).client,
      registry,
      environment: environment().env,
    });
    let live = false;
    project.reportsLiveInventory = () => live;
    const id = project.projectId;
    const left = (agentId: string, worktree: string): Workspace =>
      setSurfaceContent(
        adoptingWorkspace(agentId, worktreeContainer(worktree)),
        browserContent('T-1', null),
        0,
      );
    const shown = () => registry.workspaces(id).map((w) => w.id);
    const saves: string[][] = [];
    registry.registerRemoteProject(id, [left('ag-old', 'wt-old')], (workspaces) => {
      saves.push(workspaces.map((w) => w.id));
    });

    // Loading: an agent tab is closed before any status, with no worktrees, then with last launch's.
    live = true;
    project.removeAndKillAgent('ag-x');
    project.restoreWorktrees([]);
    project.removeAndKillAgent('ag-y');
    expect(shown()).toEqual(['ws-ag-old']);

    // Online: a status that lists it, then the machine goes away and a stale status is applied.
    project.applyStatusEvent([worktreeEntry('wt-old', [])], []);
    await tick();
    live = false;
    project.applyStatusEvent([], []);
    await tick();
    expect(shown()).toEqual(['ws-ag-old']);

    // Back online, before a new status: another machine's layout names a worktree not seen here.
    live = true;
    registry.adoptExternalLayout(id, [left('ag-old', 'wt-old'), left('ag-new', 'wt-new')]);
    project.removeAndKillAgent('ag-z');
    expect(shown()).toEqual(['ws-ag-old', 'ws-ag-new']);
    registry.saveAll();
    expect(saves).toEqual([]);

    // The next live status decides, and what it drops is saved once.
    project.applyStatusEvent([worktreeEntry('wt-new', [])], []);
    await tick();
    registry.saveAll();
    project.applyStatusEvent([worktreeEntry('wt-new', [])], []);
    await tick();
    registry.saveAll();
    expect(shown()).toEqual(['ws-ag-new']);
    expect(saves).toEqual([['ws-ag-new']]);
  });

  it('polls its status one load at a time, publishing only a change', async () => {
    const entry = worktreeEntry('wt-1', ['ag-1']);
    // A status report carries each agent's prompt; the stream leaves it out.
    const reported = worktreeEntry('wt-1', ['ag-1']);
    const agent = reported.agents['ag-1'];
    if (agent !== undefined) agent.prompt = 'do it';
    let worktrees = [reported];
    const { client, requests } = daemon(() => status([], worktrees));
    const project = new ProjectState({
      projectRoot: '/srv/app',
      machineId,
      client,
      registry: null,
      environment: environment().env,
    });
    await project.pollStatus();
    expect(requests).toHaveLength(0);

    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    project.applyStatusEvent([entry], []);
    await tick();
    let published = 0;
    project.store.subscribe(() => (published += 1));
    await Promise.all([project.pollStatus(), project.pollStatus()]);
    expect(requests).toHaveLength(2);
    expect(published).toBe(0);

    worktrees = [];
    await project.pollStatus();
    expect(project.worktrees).toEqual([]);

    // An event that comes while a poll is out is newer than its answer.
    const poll = project.pollStatus();
    project.applyStatusEvent([entry], []);
    await poll;
    expect(project.worktrees).toHaveLength(1);
  });

  it('follows a remote project through its own client and never inits it', async () => {
    const { client, requests } = daemon(() => status([report('ag-1')]));
    const project = new ProjectState({
      projectRoot: '/srv/app',
      machineId,
      client,
      registry: null,
      environment: environment().env,
    });
    expect(project.isRemote).toBe(true);
    expect(project.projectId).toBe(`machine:${machineId}:/srv/app`);
    project.startWatching();
    await until(() => project.hasLoadedWorktrees);
    expect(requests.map((r) => r.type)).toEqual(['status']);
    expect(project.remoteLayoutSaver).not.toBeNull();
  });
});
