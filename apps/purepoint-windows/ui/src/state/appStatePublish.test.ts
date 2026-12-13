// Publish… (MESH-PROJ.3): the request goes to the checkout's own daemon, the identity it returns
// regroups the checkout at once, and the project's UI state follows it from its l- ID to its p- ID.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: () => Promise.resolve(true) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: () => Promise.resolve(() => undefined) }));

const { AppState } = await import('./appState');
const { ProjectState } = await import('./projectState');
const { createSidebarExpansionStore } = await import('./sidebarExpansionStore');
const { projectGroupRowKey, selection } = await import('../model/sidebarItem');
const { PublishProjectError } = await import('../model/publishProject');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;
type MachineState = import('./appState').MachineState;

const LOCAL_ID = 'l-notesnotesnotesno';
const PUBLISHED_ID = 'p-abcdefghijklmnop';
const ROOT = '/Users/me/notes';
const REQUEST_FIXTURE =
  '{"type":"publish_project","project_root":"/Users/me/notes","remote_url":"git@github.com:me/notes.git","push":true}';
const RESULT_FIXTURE =
  '{"type":"publish_project_result","project_root":"/Users/me/notes","identity":{"project_id":"p-abcdefghijklmnop","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"0123456789abcdef0123456789abcdef01234567"},"pushed_branch":"main"}';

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

/** A daemon that answers a publish with `answer`, recording every request as JSON. */
function setup(answer: unknown = JSON.parse(RESULT_FIXTURE)) {
  const sent: string[] = [];
  const storage = memoryStorage();
  const expansion = createSidebarExpansionStore(null);
  const app = new AppState({
    client: {
      send: (request: Request) => {
        sent.push(JSON.stringify(request));
        return Promise.resolve(
          ((request as { type: string }).type === 'publish_project'
            ? answer
            : { type: 'ok' }) as Response,
        );
      },
    },
    startProject: () => undefined,
    followsLocalDaemon: false,
    storage,
    sidebarExpansion: expansion,
  });
  // The local daemon reports the folder as a repository with no remote.
  app.handleProjectsChanged({
    projects: [ROOT],
    identities: [{ project_root: ROOT, project_id: LOCAL_ID, current_branch: 'main' }],
  });
  const project = app.projectState(ROOT);
  if (project === null) throw new Error('missing checkout');
  return { app, sent, storage, expansion, project };
}

/** Another computer with a checkout of the published repository. */
function studioWithCheckout(): MachineState {
  const send = () => Promise.resolve({ type: 'ok' } as const);
  const remote = new ProjectState({ projectRoot: '/srv/notes', machineId: 's1', client: { send } });
  remote.applyIdentity({
    projectId: PUBLISHED_ID,
    remoteKey: 'github.com/me/notes',
    remoteUrl: null,
    defaultBranch: 'main',
    currentBranch: 'main',
    head: null,
    gitIdentityError: null,
  });
  return {
    machine: { id: 's1', name: 'studio', sshHost: 'studio' },
    projects: [remote],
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
      projects: [remote.snapshot()],
    }),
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
}

const publishRequest = JSON.parse(REQUEST_FIXTURE) as Parameters<
  InstanceType<typeof AppState>['publishProject']
>[1];

beforeEach(() => {
  vi.restoreAllMocks();
});

describe('AppState publish (MESH-PROJ.3)', () => {
  it('given a publish, should send the shared request fixture to the checkout daemon', async () => {
    const { app, sent, project } = setup();
    await app.publishProject(project, publishRequest);
    expect(sent.filter((line) => line.includes('publish_project'))).toEqual([REQUEST_FIXTURE]);
  });

  it('given the result, should regroup the l- checkout under its p- ID at once', async () => {
    const { app, project } = setup();
    expect(app.projectGroups.map((group) => group.id)).toEqual([LOCAL_ID]);
    const result = await app.publishProject(project, publishRequest);
    expect(result.pushed_branch).toBe('main');
    expect(app.projectGroups.map((group) => [group.id, group.remoteKey])).toEqual([
      [PUBLISHED_ID, 'github.com/me/notes'],
    ]);
  });

  it('given a new project, should keep its place, its closed row and its selected row', async () => {
    const { app, storage, expansion, project } = setup();
    app.store.setState({ projectGroupOrder: ['p-first', LOCAL_ID, 'p-last'] });
    expansion.getState().setExpanded(projectGroupRowKey(LOCAL_ID), false);
    app.updateActiveProject(selection.projectGroup(LOCAL_ID, project.projectId));

    await app.publishProject(project, publishRequest);

    expect(app.store.getState().projectGroupOrder).toEqual(['p-first', PUBLISHED_ID, 'p-last']);
    expect(JSON.parse(storage.map.get('PurePointProjectGroupOrder') ?? '[]')).toEqual([
      'p-first',
      PUBLISHED_ID,
      'p-last',
    ]);
    expect([...expansion.getState().closedRowKeys]).toEqual([projectGroupRowKey(PUBLISHED_ID)]);
    expect(app.activeSidebarSelection).toEqual(
      selection.projectGroup(PUBLISHED_ID, project.projectId),
    );
  });

  it('given it joins a project another computer shows, should keep that project state', async () => {
    const { app, expansion, project } = setup();
    app.store.setState({
      machines: [studioWithCheckout()],
      projectGroupOrder: [PUBLISHED_ID, LOCAL_ID],
    });
    expansion.getState().setExpanded(projectGroupRowKey(LOCAL_ID), false);
    app.updateActiveProject(selection.projectGroup(LOCAL_ID, project.projectId));

    await app.publishProject(project, publishRequest);

    const [group] = app.projectGroups;
    expect(app.projectGroups).toHaveLength(1);
    expect(group?.id).toBe(PUBLISHED_ID);
    // Local first, then the other computer.
    expect(group?.checkouts.map((checkout) => checkout.location.machineId)).toEqual([null, 's1']);
    expect(app.store.getState().projectGroupOrder).toEqual([PUBLISHED_ID]);
    // The project already open from studio stays open.
    expect(expansion.getState().closedRowKeys.size).toBe(0);
    expect(app.activeSidebarSelection).toEqual(
      selection.projectGroup(PUBLISHED_ID, project.projectId),
    );
  });

  it('given a refusal, should reject with its code and leave the checkout as it was', async () => {
    const { app, project } = setup({ type: 'error', code: 'REMOTE_EXISTS', message: 'exists' });
    const failure = await app.publishProject(project, publishRequest).catch((e: unknown) => e);
    expect(failure).toBeInstanceOf(PublishProjectError);
    expect(failure).toMatchObject({ code: 'REMOTE_EXISTS', message: 'exists' });
    expect(app.projectGroups.map((group) => group.id)).toEqual([LOCAL_ID]);
  });

  it('given an identity change from a push, should migrate as a publish does', () => {
    const { app, expansion, project } = setup();
    app.store.setState({ projectGroupOrder: [LOCAL_ID] });
    expansion.getState().setExpanded(projectGroupRowKey(LOCAL_ID), false);
    app.updateActiveProject(selection.projectGroup(LOCAL_ID, project.projectId));
    app.handleProjectsChanged({
      projects: [ROOT],
      identities: [
        { project_root: ROOT, project_id: PUBLISHED_ID, remote_key: 'github.com/me/notes' },
      ],
    });
    expect(app.store.getState().projectGroupOrder).toEqual([PUBLISHED_ID]);
    expect([...expansion.getState().closedRowKeys]).toEqual([projectGroupRowKey(PUBLISHED_ID)]);
    expect(app.activeSidebarSelection).toMatchObject({ id: PUBLISHED_ID });
  });

  it('should be idempotent, and do nothing when the ID is unchanged', () => {
    const { app, expansion } = setup();
    app.store.setState({ projectGroupOrder: [LOCAL_ID, 'p-other'] });
    expansion.getState().setExpanded(projectGroupRowKey(LOCAL_ID), false);
    app.migrateProjectGroup(LOCAL_ID, LOCAL_ID);
    expect(app.store.getState().projectGroupOrder).toEqual([LOCAL_ID, 'p-other']);
    app.migrateProjectGroup(LOCAL_ID, PUBLISHED_ID);
    app.migrateProjectGroup(LOCAL_ID, PUBLISHED_ID);
    expect(app.store.getState().projectGroupOrder).toEqual([PUBLISHED_ID, 'p-other']);
    expect([...expansion.getState().closedRowKeys]).toEqual([projectGroupRowKey(PUBLISHED_ID)]);
  });
});
