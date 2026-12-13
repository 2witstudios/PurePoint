// Open at <computer>… (MESH-PROJ.4, contract C5): the clone goes to the chosen computer's daemon,
// the cloned checkout joins its project at once with the project row selected, and a failure
// leaves the sidebar as it was.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: () => Promise.resolve(true) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: () => Promise.resolve(() => undefined) }));

const { AppState } = await import('./appState');
const { ProjectState } = await import('./projectState');
const { createSidebarExpansionStore } = await import('./sidebarExpansionStore');
const { projectGroupRowKey, selection } = await import('../model/sidebarItem');
const { CloneProjectError, PROJECT_PLACEMENT_PROTOCOL } = await import('../model/openAtComputer');
const { DaemonStreamEnded } = await import('../services/daemonStream');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;
type MachineState = import('./appState').MachineState;
type DaemonStreamRequester = import('../services/daemonConnection').DaemonStreamRequester;
type ProjectIdentity = import('../model/projectGroup').ProjectIdentity;

const PROJECT_ID = 'p-abcdefghijklmnop';
const REMOTE = 'git@github.com:me/notes.git';
const CLONED_ROOT = '/Users/me/code/notes';
const SUGGEST_REQUEST_FIXTURE =
  '{"type":"suggest_clone_dir","remote_url":"git@github.com:me/notes.git"}';
const SUGGESTED_FIXTURE = '{"type":"suggested_clone_dir","path":"/Users/me/code/notes"}';
const CLONE_REQUEST_FIXTURE =
  '{"type":"clone_project","request_id":"r-1","remote_url":"git@github.com:me/notes.git","dest_dir":"/Users/me/code/notes"}';
const PROGRESS_FIXTURE =
  '{"type":"clone_progress","request_id":"r-1","phase":"receiving","percent":42}';
const PROGRESS_NO_PERCENT_FIXTURE =
  '{"type":"clone_progress","request_id":"r-1","phase":"connecting"}';
const RESULT_FIXTURE =
  '{"type":"clone_project_result","request_id":"r-1","project_root":"/Users/me/code/notes","identity":{"project_id":"p-abcdefghijklmnop","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"0123456789abcdef0123456789abcdef01234567"}}';
const CANCEL_FIXTURE = '{"type":"cancel_clone","request_id":"r-1"}';

const identity: ProjectIdentity = {
  projectId: PROJECT_ID,
  remoteKey: 'github.com/me/notes',
  remoteUrl: REMOTE,
  defaultBranch: 'main',
  currentBranch: 'main',
  head: null,
  gitIdentityError: null,
};

function memoryStorage() {
  const map = new Map<string, string>();
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
    removeItem: (key: string) => {
      map.delete(key);
    },
  };
}

/** A machine `name` holding checkouts at `roots`; `refreshProjects` adds `onRefresh`'s roots. */
function machineWith(
  id: string,
  name: string,
  roots: readonly string[],
  hasLoadedProjects = true,
  daemonProtocol: number | null = PROJECT_PLACEMENT_PROTOCOL,
) {
  const sent: string[] = [];
  const send = (request: Request) => {
    sent.push(JSON.stringify(request));
    return Promise.resolve({ type: 'ok' } as Response);
  };
  const projects: InstanceType<typeof ProjectState>[] = [];
  const add = (root: string) => {
    const project = new ProjectState({ projectRoot: root, machineId: id, client: { send } });
    project.applyIdentity(identity);
    projects.push(project);
  };
  for (const root of roots) add(root);
  let pending: string[] = [];
  const state: MachineState = {
    machine: { id, name, sshHost: name },
    daemonProtocol,
    get projects() {
      return projects;
    },
    snapshot: () => ({
      id,
      name,
      sshHost: name,
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: '',
      actionError: null,
      isStartingDaemon: false,
      hiddenProjectCount: 0,
      hiddenCountRevision: 0,
      hasLoadedProjects,
      projects: projects.map((project) => project.snapshot()),
    }),
    refreshProjects: () => {
      for (const root of pending) {
        const project = new ProjectState({ projectRoot: root, machineId: id, client: { send } });
        projects.push(project);
      }
      pending = [];
      return Promise.resolve();
    },
    applyIdentities: (identities) => {
      for (const project of projects) {
        const next = identities.get(project.projectRoot);
        if (next !== undefined) project.applyIdentity(next);
      }
    },
    update: () => {},
    connect: () => {},
    disconnect: () => {},
    hideProject: () => {},
    removeProject: () => Promise.resolve(),
    client: { send },
    startDaemon: () => {},
    showHiddenProjects: () => {},
    dismissError: () => {},
    openProject: () => Promise.resolve(),
  };
  return {
    state,
    sent,
    registersOnRefresh: (root: string) => {
      pending.push(root);
    },
  };
}

/** A stream that answers with `frames` (parsed JSON), recording the request it was sent. */
function streamOf(frames: readonly string[]) {
  const requests: string[] = [];
  const requester: DaemonStreamRequester = {
    stream: (request, onFrame) => {
      requests.push(JSON.stringify(request));
      for (const frame of frames) if (onFrame(JSON.parse(frame))) return Promise.resolve();
      return Promise.reject(new DaemonStreamEnded());
    },
  };
  return { requester, requests };
}

/** This PC with no checkout of notes, and studio holding one; the clone goes to this PC. */
function setup(
  frames: readonly string[] = [PROGRESS_NO_PERCENT_FIXTURE, PROGRESS_FIXTURE, RESULT_FIXTURE],
) {
  const sent: string[] = [];
  const expansion = createSidebarExpansionStore(null);
  const stream = streamOf(frames);
  const streamsAsked: (string | null)[] = [];
  const app = new AppState({
    client: {
      send: (request: Request) => {
        sent.push(JSON.stringify(request));
        const type = (request as { type: string }).type;
        return Promise.resolve(
          (type === 'suggest_clone_dir'
            ? JSON.parse(SUGGESTED_FIXTURE)
            : { type: 'ok' }) as Response,
        );
      },
    },
    startProject: () => undefined,
    followsLocalDaemon: false,
    storage: memoryStorage(),
    sidebarExpansion: expansion,
    cloneStreams: (machineId) => {
      streamsAsked.push(machineId);
      return stream.requester;
    },
  });
  app.noteLocalDaemonProtocol(PROJECT_PLACEMENT_PROTOCOL);
  const studio = machineWith('s1', 'studio', ['/srv/notes']);
  app.store.setState({ machines: [studio.state], projectGroupOrder: ['p-first', PROJECT_ID] });
  return { app, sent, expansion, stream, streamsAsked, studio };
}

beforeEach(() => {
  vi.restoreAllMocks();
});

describe('AppState Open at (MESH-PROJ.4)', () => {
  it('should offer this PC, which has no checkout, and not studio, which has one', () => {
    const { app } = setup();
    const [group] = app.projectGroups;
    if (group === undefined) throw new Error('missing project');
    expect(app.openAtTargets(group)).toEqual([{ machineId: null, name: 'Windows' }]);
  });

  it('should list this PC first, then by name each computer whose projects are read', () => {
    const { app, studio } = setup();
    app.store.setState({
      machines: [
        machineWith('z1', 'zeta', []).state,
        studio.state,
        machineWith('b1', 'beta', [], false).state,
        machineWith('a1', 'alpha', []).state,
      ],
    });
    const [group] = app.projectGroups;
    if (group === undefined) throw new Error('missing project');
    expect(app.openAtTargets(group).map((target) => target.name)).toEqual([
      'Windows',
      'alpha',
      'zeta',
    ]);
  });

  it('should not offer this PC while its daemon is stopped', () => {
    const { app } = setup();
    app.store.setState({ localDaemonHealth: { kind: 'unavailable', reason: 'Daemon stopped' } });
    const [group] = app.projectGroups;
    if (group === undefined) throw new Error('missing project');
    expect(app.openAtTargets(group)).toEqual([]);
  });

  it('should ask the computer for its suggested folder with the shared fixture', async () => {
    const { app, sent } = setup();
    await expect(app.suggestCloneDir(null, REMOTE)).resolves.toBe(CLONED_ROOT);
    expect(sent).toEqual([SUGGEST_REQUEST_FIXTURE]);
  });

  it('should clone with the shared fixture and report each progress frame', async () => {
    const { app, stream, streamsAsked } = setup();
    const progress: unknown[] = [];
    await app.cloneProject(null, REMOTE, CLONED_ROOT, 'r-1', (frame) => progress.push(frame));
    expect(streamsAsked).toEqual([null]);
    expect(stream.requests).toEqual([CLONE_REQUEST_FIXTURE]);
    expect(progress).toEqual([
      { type: 'clone_progress', request_id: 'r-1', phase: 'connecting', percent: null },
      { type: 'clone_progress', request_id: 'r-1', phase: 'receiving', percent: 42 },
    ]);
  });

  it('should join the cloned checkout to its project, pinned and selected, keeping its order and row', async () => {
    const { app, expansion } = setup();
    expansion.getState().setExpanded(projectGroupRowKey('p-first'), false);
    const result = await app.cloneProject(null, REMOTE, CLONED_ROOT, 'r-1');
    expect(result.project_root).toBe(CLONED_ROOT);
    expect(app.projectGroups.map((group) => group.id)).toEqual([PROJECT_ID]);
    // Local first, then studio.
    expect(app.projectGroups[0]?.checkouts.map((c) => c.location.machineId)).toEqual([null, 's1']);
    expect(app.activeSidebarSelection).toEqual(selection.projectGroup(PROJECT_ID, CLONED_ROOT));
    expect(app.store.getState().projectGroupOrder).toEqual(['p-first', PROJECT_ID]);
    expect([...expansion.getState().closedRowKeys]).toEqual([projectGroupRowKey('p-first')]);
  });

  it('should read studio projects again when the clone is on studio', async () => {
    const { app, studio } = setup();
    // This PC has its own checkout; studio is offered a second one.
    app.handleProjectsChanged({
      projects: ['/Users/me/notes'],
      identities: [{ project_root: '/Users/me/notes', project_id: PROJECT_ID, remote_key: 'k' }],
    });
    studio.registersOnRefresh(CLONED_ROOT);
    await app.cloneProject('s1', REMOTE, CLONED_ROOT, 'r-1');
    const [group] = app.projectGroups;
    expect(group?.checkouts.map((c) => [c.location.machineId, c.project.projectRoot])).toEqual([
      [null, '/Users/me/notes'],
      ['s1', '/srv/notes'],
      ['s1', CLONED_ROOT],
    ]);
    expect(app.activeSidebarSelection).toMatchObject({ kind: 'projectGroup', id: PROJECT_ID });
  });

  it('should reject a refusal with its code and leave the sidebar as it was', async () => {
    const { app } = setup([
      PROGRESS_FIXTURE,
      '{"type":"error","code":"AUTH_FAILED","message":"Permission denied (publickey)"}',
    ]);
    const before = app.projectGroups;
    const failure = await app
      .cloneProject(null, REMOTE, CLONED_ROOT, 'r-1')
      .catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(CloneProjectError);
    expect(failure).toMatchObject({ code: 'AUTH_FAILED' });
    expect(app.projects).toHaveLength(0);
    expect(app.projectGroups).toEqual(before);
    expect(app.activeSidebarSelection).toEqual(selection.nav('dashboard'));
  });

  it('should ignore frames for another clone', async () => {
    const { app } = setup([
      '{"type":"clone_progress","request_id":"r-other","phase":"receiving","percent":9}',
      PROGRESS_FIXTURE,
      RESULT_FIXTURE,
    ]);
    const progress: unknown[] = [];
    await app.cloneProject(null, REMOTE, CLONED_ROOT, 'r-1', (frame) => progress.push(frame));
    expect(progress).toHaveLength(1);
  });

  it('should send cancel_clone with the same request ID to the same daemon', async () => {
    const { app, sent, studio } = setup();
    await app.cancelClone(null, 'r-1');
    expect(sent).toEqual([CANCEL_FIXTURE]);
    await app.cancelClone('s1', 'r-1');
    expect(studio.sent).toEqual([CANCEL_FIXTURE]);
  });

  it('should say the computer stopped answering when its stream ends before the result', async () => {
    const { app } = setup([PROGRESS_FIXTURE]);
    await expect(app.cloneProject(null, REMOTE, CLONED_ROOT, 'r-1')).rejects.toMatchObject({
      code: 'UNEXPECTED',
      message: 'Windows stopped answering before the clone finished.',
    });
    expect(app.projects).toHaveLength(0);
  });

  it('should offer only computers whose daemon speaks the project-placement protocol (C5 Rev 2.1)', () => {
    const { app, studio } = setup();
    app.store.setState({
      machines: [
        studio.state,
        machineWith('o1', 'old', [], true, PROJECT_PLACEMENT_PROTOCOL - 1).state,
        machineWith('u1', 'unknown', [], true, null).state,
        machineWith('n1', 'new', [], true, PROJECT_PLACEMENT_PROTOCOL).state,
      ],
    });
    const [group] = app.projectGroups;
    if (group === undefined) throw new Error('missing project');
    expect(app.openAtTargets(group).map((target) => target.name)).toEqual(['Windows', 'new']);
  });

  it('should offer this PC only when its own daemon speaks the project-placement protocol', () => {
    const { app } = setup();
    const [group] = app.projectGroups;
    if (group === undefined) throw new Error('missing project');
    app.noteLocalDaemonProtocol(PROJECT_PLACEMENT_PROTOCOL - 1);
    expect(app.openAtTargets(group)).toEqual([]);
    app.noteLocalDaemonProtocol(null);
    expect(app.openAtTargets(group)).toEqual([]);
    app.noteLocalDaemonProtocol(PROJECT_PLACEMENT_PROTOCOL);
    expect(app.openAtTargets(group)).toEqual([{ machineId: null, name: 'Windows' }]);
  });

  it('should send nothing about placement to a daemon below the project-placement protocol', async () => {
    const { app, sent, stream } = setup();
    app.noteLocalDaemonProtocol(PROJECT_PLACEMENT_PROTOCOL - 1);
    await expect(app.suggestCloneDir(null, REMOTE)).resolves.toBeNull();
    await expect(app.cloneProject(null, REMOTE, CLONED_ROOT, 'r-1')).rejects.toBeInstanceOf(
      CloneProjectError,
    );
    await app.cancelClone(null, 'r-1');
    expect(sent).toEqual([]);
    expect(stream.requests).toEqual([]);
  });
});
