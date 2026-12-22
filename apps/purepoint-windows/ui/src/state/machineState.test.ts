// MachineState and MachineConnection (WIN-8.14): what MachinesTests.swift checks of a machine's
// live state, plus the Windows relay's probe verdicts.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Request, Response } from '../protocol';
import { type HealthProbe, type Machine, NOT_IN_MESH_STATE } from '../model/machine';
import type { MachineConnectionState } from '../model/sidebarItem';
import { MachineConnection, WAITING_FOR_NETWORK, type MachineBackend } from '../services/machines';
import type { NetworkEvent } from '../model/machineConnectionPolicy';
import type { NetworkMonitor } from '../services/networkMonitor';
import { MemoryStorage } from '../model/sidebarFixtures';
import { MachineCheckoutSnapshotStore } from './machineCheckoutSnapshotStore';
import {
  LiveMachineState,
  type MachineConnectionLike,
  type MachineStateOwner,
  isUserDisconnected,
} from './machineState';
import type { ProjectState } from './projectState';
import {
  adoptingWorkspace,
  browserContent,
  setSurfaceContent,
  worktreeContainer,
} from '../model/workspace';
import { WorkspaceRegistry } from './workspaceRegistry';
import { ManualScheduler, MemoryWorkspacePersistence } from './workspaceRegistry.fixtures';

const MACHINE: Machine = { id: 'm1', name: 'studio', sshHost: 'studio-mac' };
/** Relayed over SSH: trusted (MESH-SSH, D-H5). */
const TRUSTED: Machine = { ...MACHINE, trusted: true };
const RUNNING: MachineConnectionState = { kind: 'connected', daemon: { kind: 'running' } };
const STOPPED: MachineConnectionState = { kind: 'connected', daemon: { kind: 'stopped' } };

function inventory(roots: string[]): Response {
  return {
    type: 'inventory',
    observed_at: '',
    project_root: null,
    complete: true,
    summary: { projects: roots.length, agents: 0, worktrees: 0 } as never,
    projects: roots.map((root) => ({
      project_root: root,
      name: root,
      available: true,
      error: null,
      counts: {} as never,
    })),
    agents: [],
    worktrees: [],
  };
}

class FakeDaemon {
  roots: string[] = [];
  requests: Request[] = [];
  initReply: Response = { type: 'init_result', created: true };
  oldDaemon = false;
  partialInventory: string[] | null = null;
  healthAvailable = true;
  protocol = 18;
  machineId: string | null = null;
  heldInventory: ((reply: Response) => void) | null = null;
  holdNextInventory = false;
  /** While set, file requests (layout saves) wait until released. */
  holdFiles = false;
  heldFiles: (() => void)[] = [];

  send = (request: Request): Promise<Response> => {
    this.requests.push(request);
    if (this.holdFiles && request.type.startsWith('fs_')) {
      return new Promise((resolve) => {
        this.heldFiles.push(() => {
          resolve({ type: 'error', code: 'UNSUPPORTED', message: request.type });
        });
      });
    }
    switch (request.type) {
      case 'inventory':
        if (this.holdNextInventory) {
          this.holdNextInventory = false;
          return new Promise((resolve) => {
            this.heldInventory = resolve;
          });
        }
        if (this.partialInventory !== null) {
          return Promise.resolve({
            ...inventory(this.partialInventory),
            complete: false,
          } as Response);
        }
        return Promise.resolve(inventory([...this.roots]));
      case 'health':
        return Promise.resolve(
          this.healthAvailable
            ? {
                type: 'health_report',
                pid: 1,
                uptime_seconds: 1,
                protocol_version: this.protocol,
                projects: this.roots,
                agent_count: 0,
                ...(this.machineId === null ? {} : { machine_id: this.machineId }),
              }
            : { type: 'error', code: 'BUSY', message: 'full' },
        );
      case 'reopen_project':
      case 'init':
        if (request.type === 'reopen_project' && this.oldDaemon) {
          return Promise.resolve({
            type: 'error',
            code: 'PARSE_ERROR',
            message: 'unknown variant `reopen_project`',
          });
        }
        if (this.initReply.type === 'init_result') this.roots.push(request.project_root);
        return Promise.resolve(this.initReply);
      case 'remove_project':
        this.roots = this.roots.filter((root) => root !== request.project_root);
        return Promise.resolve({
          type: 'project_removed',
          project_root: request.project_root,
        } as Response);
      default:
        return Promise.resolve({ type: 'error', code: 'UNSUPPORTED', message: request.type });
    }
  };
}

class FakeConnection implements MachineConnectionLike {
  connects = 0;
  disconnects = 0;
  closeGateAfter: Promise<unknown> | undefined;
  startError: string | null = null;
  onState: (state: MachineConnectionState) => void = () => {};
  connect() {
    this.connects += 1;
  }
  disconnect(options: { readonly closeGateAfter?: Promise<unknown> } = {}) {
    this.disconnects += 1;
    this.closeGateAfter = options.closeGateAfter;
  }
  refreshNow() {}
  startDaemon() {
    return Promise.resolve(this.startError);
  }
}

function owner(): MachineStateOwner & { followed: Set<ProjectState>; active: string | null } {
  const followed = new Set<ProjectState>();
  const self = {
    registry: null,
    followed,
    active: null as string | null,
    showError: () => {},
    projectState: () => null,
    setActiveProjectRoot: () => {},
    setPendingSelectAgentId: () => {},
    setPendingWorktreeDestination: () => {},
    machineChanged: () => {},
    followProject: (project: ProjectState) => followed.add(project),
    unfollowProject: (project: ProjectState) => followed.delete(project),
    initializeActiveProjectIfNeeded: (root: string) => {
      self.active ??= root;
    },
  };
  return self;
}

function setup(from: Machine = MACHINE) {
  const daemon = new FakeDaemon();
  const connection = new FakeConnection();
  const members: string[] = [];
  const connections: string[] = [];
  const storage = new MemoryStorage();
  const appState = owner();
  const subscriptions: string[] = [];
  const projectsStream: string[] = [];
  const machine = new LiveMachineState({
    machine: from,
    owner: appState,
    storage,
    snapshots: new MachineCheckoutSnapshotStore(storage),
    makeClient: () => ({ send: daemon.send }),
    recordMember: (machineId, memberId) => {
      members.push(`${machineId}:${memberId}`);
      return Promise.resolve();
    },
    makeConnection: (machine, onState) => {
      connections.push(machine.id);
      connection.onState = onState;
      return connection;
    },
    projectEnvironment: {
      startSubscriptions: (root, machineId) => {
        subscriptions.push(`${String(machineId)}:${root}`);
        return Promise.resolve();
      },
      stopSubscriptions: () => Promise.resolve(true),
      sleep: () => new Promise(() => {}),
      log: () => {},
    },
    resumeDelayMs: () => 0,
    now: () => clock.now,
    projectsStream: {
      start: (id) => {
        projectsStream.push('start:' + id);
        return Promise.resolve(true);
      },
      stop: (id) => {
        projectsStream.push('stop:' + id);
        return Promise.resolve(true);
      },
    },
  });
  return {
    machine,
    daemon,
    connection,
    storage,
    appState,
    subscriptions,
    projectsStream,
    members,
    connections,
  };
}

const clock = { now: 1_000_000 };

const live: LiveMachineState[] = [];
afterEach(() => {
  for (const machine of live.splice(0)) machine.disconnect();
});

async function settle() {
  for (let i = 0; i < 5; i++) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe('LiveMachineState', () => {
  it('given its daemon reports a machine id the registry lacks, should record it as its member (R14)', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.machineId = 'M-STUDIO';
    t.machine.connect();
    await settle();
    t.connection.onState(RUNNING);
    await settle();
    expect(t.members).toEqual(['m1:m-studio']);
  });

  it('given the registry already names the member its daemon reports, should not write it again', async () => {
    const t = setup({ ...MACHINE, memberId: 'm-studio', trusted: true });
    live.push(t.machine);
    t.daemon.machineId = 'M-Studio';
    t.machine.connect();
    await settle();
    t.connection.onState(RUNNING);
    await settle();
    expect(t.members).toEqual([]);
  });

  it('given trusted SSH turns off, should reconnect so the relay stops (D-H5)', async () => {
    const t = setup({ ...MACHINE, trusted: true });
    live.push(t.machine);
    t.machine.connect();
    await settle();
    const before = t.connections.length;
    // A rename alone keeps the connection.
    t.machine.update({ ...MACHINE, name: 'Studio', trusted: true });
    await settle();
    expect(t.connections.length).toBe(before);
    t.machine.update({ ...MACHINE, name: 'Studio' });
    await settle();
    expect(t.connections.length).toBe(before + 1);
  });

  it('given its daemon pushes an identity change, should show the new upstream divergence at once (C16)', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/pp'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    expect(t.projectsStream).toEqual(['start:m1']);
    expect(t.machine.projects[0]?.identity?.upstream).toBeUndefined();

    t.machine.handleProjectsChanged({
      machineId: 'm1',
      projects: ['/srv/pp'],
      identities: [
        {
          project_root: '/srv/pp',
          project_id: 'p-abcdefghijklmnop',
          current_branch: 'main',
          upstream: { upstream_ref: 'origin/main', ahead: 2, behind: 3, fetched_at_ms: 1 },
        },
      ],
    });
    expect(t.machine.projects[0]?.identity?.upstream).toEqual({
      upstreamRef: 'origin/main',
      ahead: 2,
      behind: 3,
      fetchedAtMs: 1,
      gone: false,
    });

    // Pushed back to even: the divergence clears without waiting for the poll.
    t.machine.handleProjectsChanged({
      machineId: 'm1',
      projects: ['/srv/pp'],
      identities: [
        { project_root: '/srv/pp', project_id: 'p-abcdefghijklmnop', current_branch: 'main' },
      ],
    });
    expect(t.machine.projects[0]?.identity?.upstream).toBeUndefined();

    // A root the push adds appears.
    t.machine.handleProjectsChanged({
      machineId: 'm1',
      projects: ['/srv/pp', '/srv/new'],
      identities: [],
    });
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp', '/srv/new']);
  });

  it('given a push without identities (an older daemon), should read them from the inventory', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/pp'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    const polls = () => t.daemon.requests.filter((r) => r.type === 'inventory').length;
    const before = polls();
    t.daemon.roots = ['/srv/pp', '/srv/new'];
    t.machine.handleProjectsChanged({ machineId: 'm1', projects: ['/srv/pp', '/srv/new'] });
    await settle();
    expect(polls()).toBe(before + 1);
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp', '/srv/new']);
  });

  it('given a daemon below protocol 13, should not open the stream and stay on the poll', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.protocol = 12;
    t.daemon.roots = ['/srv/pp'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    expect(t.projectsStream).toEqual([]);
    // The poll still lists the projects, and a stray push is ignored.
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp']);
    t.machine.handleProjectsChanged({ machineId: 'm1', projects: [], identities: [] });
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp']);
  });

  it('given a daemon whose protocol is not known, should stay on the poll', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.healthAvailable = false;
    t.daemon.roots = ['/srv/pp'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    expect(t.projectsStream).toEqual([]);
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp']);
  });

  it('given a flapping link, should keep one stream open and close it only on disconnect', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/pp'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    for (let flap = 0; flap < 3; flap++) {
      t.connection.onState({ kind: 'offline', reason: 'ssh dropped' });
      // While down, a late push is ignored.
      t.machine.handleProjectsChanged({ machineId: 'm1', projects: [], identities: [] });
      expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp']);
      t.connection.onState(RUNNING);
      await settle();
    }
    // Never closed across the flaps; the backend's start is idempotent and backs off itself.
    expect(t.projectsStream.filter((call) => call.startsWith('stop'))).toEqual([]);

    t.machine.disconnect();
    expect(t.projectsStream.at(-1)).toBe('stop:m1');
    // After the disconnect, a push for this machine is ignored.
    t.machine.handleProjectsChanged({ machineId: 'm1', projects: [], identities: [] });
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/pp']);
  });

  it('given the machine is removed, should close its stream', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/pp'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.machine.disconnect({ forgetting: true });
    expect(t.projectsStream).toEqual(['start:m1', 'stop:m1']);
  });

  it('given a running daemon, should list its projects and follow them on the machine', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/home/me/app', '/home/me/site'];
    t.machine.connect();
    await settle();
    expect(t.connection.connects).toBe(1);
    expect(t.machine.snapshot().statusText).toBe('Disconnected');

    t.connection.onState({ kind: 'connecting' });
    expect(t.machine.statusText).toBe('Connecting…');
    t.connection.onState(RUNNING);
    await settle();
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/home/me/app', '/home/me/site']);
    expect(t.machine.projects.every((p) => p.machineId === 'm1')).toBe(true);
    expect(t.machine.projects[0]?.projectId).toBe('machine:m1:/home/me/app');
    expect(t.machine.hasLoadedProjects).toBe(true);
    expect(t.machine.statusText).toBe('2 projects');
    expect(t.subscriptions).toEqual(['m1:/home/me/app', 'm1:/home/me/site']);
    expect(t.appState.followed.size).toBe(2);
    const snapshot = t.machine.snapshot();
    expect(snapshot.projects.map((p) => p.projectId)).toEqual([
      'machine:m1:/home/me/app',
      'machine:m1:/home/me/site',
    ]);
  });

  it('given a running daemon, should keep the protocol its health reports until it stops', async () => {
    const t = setup();
    live.push(t.machine);
    t.machine.connect();
    expect(t.machine.daemonProtocol).toBeNull();
    t.connection.onState(RUNNING);
    await settle();
    expect(t.machine.daemonProtocol).toBe(18);
    t.connection.onState(STOPPED);
    expect(t.machine.daemonProtocol).toBeNull();
  });

  it('given a stopped daemon, should keep its projects greyed; offline keeps them too', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/app'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.connection.onState({ kind: 'offline', reason: 'ssh: timeout' });
    expect(t.machine.projects).toHaveLength(1);
    expect(t.machine.snapshot().statusText).toBe('Offline');
    t.connection.onState(STOPPED);
    // MESH-TREE.1: never hidden. Kept, unwatched and unavailable, until the daemon is back.
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/app']);
    expect(t.machine.projects[0]?.isUnavailable).toBe(true);
    expect(t.machine.statusText).toBe('Daemon stopped');
    t.connection.onState(RUNNING);
    await settle();
    expect(t.machine.projects[0]?.isUnavailable).toBe(false);
  });

  it('given a user disconnect, should keep its projects greyed; Remove Machine forgets them', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/app'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.machine.disconnect({ remember: true });
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/srv/app']);
    expect(t.machine.projects[0]?.isUnavailable).toBe(true);
    expect(new MachineCheckoutSnapshotStore(t.storage).snapshot('m1')?.checkouts).toHaveLength(1);
    t.machine.disconnect({ forgetting: true });
    expect(t.machine.projects).toHaveLength(0);
    expect(new MachineCheckoutSnapshotStore(t.storage).snapshot('m1')).toBeNull();
  });

  it('given a relaunch, should seed the last report greyed until live inventory replaces it', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/app', '/srv/gone'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    const app = t.machine.projects[0];
    app?.applyIdentity({
      projectId: 'p-app',
      remoteKey: 'github.com/o/app',
      remoteUrl: null,
      defaultBranch: 'main',
      currentBranch: 'main',
      head: null,
      gitIdentityError: null,
    });
    app?.restoreWorktrees([
      {
        id: 'wt-1',
        name: 'wt-1',
        path: '/srv/app/.wt/wt-1',
        branch: 'feature/ios',
        status: 'active',
        agents: [],
        baseBranch: null,
        parentWorktreeId: null,
      },
    ]);
    t.machine.saveCheckoutSnapshot();

    // Relaunch over the same storage, unreachable.
    const relaunched = new LiveMachineState({
      machine: MACHINE,
      owner: owner(),
      storage: t.storage,
      snapshots: new MachineCheckoutSnapshotStore(t.storage),
      makeClient: () => ({ send: t.daemon.send }),
      makeConnection: (_machine, onState) => {
        t.connection.onState = onState;
        return t.connection;
      },
      projectEnvironment: {
        startSubscriptions: () => Promise.resolve(),
        stopSubscriptions: () => Promise.resolve(true),
        sleep: () => new Promise(() => {}),
        log: () => {},
      },
      resumeDelayMs: () => 0,
    });
    live.push(relaunched);
    expect(relaunched.showsSnapshot).toBe(true);
    expect(relaunched.projects.map((p) => p.projectRoot)).toEqual(['/srv/app', '/srv/gone']);
    expect(relaunched.projects.every((p) => p.isUnavailable)).toBe(true);
    const seeded = relaunched.projects[0];
    expect(seeded?.identity?.projectId).toBe('p-app');
    expect(seeded?.worktrees.map((w) => [w.id, w.branch])).toEqual([['wt-1', 'feature/ios']]);
    expect(seeded?.worktrees[0]?.agents).toEqual([]);
    expect(relaunched.snapshot().showsSnapshot).toBe(true);

    // Live inventory replaces it: still-registered roots come back, gone ones go.
    t.daemon.roots = ['/srv/app'];
    relaunched.connect();
    t.connection.onState(RUNNING);
    await settle();
    expect(relaunched.showsSnapshot).toBe(false);
    expect(relaunched.projects.map((p) => p.projectRoot)).toEqual(['/srv/app']);
    expect(relaunched.projects[0]?.isUnavailable).toBe(false);
  });

  function relaunch(t: ReturnType<typeof setup>) {
    const machine = new LiveMachineState({
      machine: MACHINE,
      owner: owner(),
      storage: t.storage,
      snapshots: new MachineCheckoutSnapshotStore(t.storage),
      makeClient: () => ({ send: t.daemon.send }),
      makeConnection: (_machine, onState) => {
        t.connection.onState = onState;
        return t.connection;
      },
      projectEnvironment: {
        startSubscriptions: () => Promise.resolve(),
        stopSubscriptions: () => Promise.resolve(true),
        sleep: () => new Promise(() => {}),
        log: () => {},
      },
      resumeDelayMs: () => 0,
    });
    live.push(machine);
    return machine;
  }

  it('given an incomplete first report, should replace the snapshot without carrying seeded rows', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/app', '/srv/gone'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.machine.disconnect();

    // Relaunch: the computer answers with a partial report and no membership check.
    const relaunched = relaunch(t);
    expect(relaunched.showsSnapshot).toBe(true);
    t.daemon.roots = ['/srv/app'];
    t.daemon.partialInventory = ['/srv/app'];
    t.daemon.healthAvailable = false;
    relaunched.connect();
    t.connection.onState(RUNNING);
    await settle();
    expect(relaunched.showsSnapshot).toBe(false);
    expect(relaunched.projects.map((p) => p.projectRoot)).toEqual(['/srv/app']);
    // And the live report is what is saved for the next launch.
    expect(
      new MachineCheckoutSnapshotStore(t.storage).snapshot('m1')?.checkouts.map((c) => c.root),
    ).toEqual(['/srv/app']);
  });

  it('given Remove Machine, should never write its snapshot back', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/srv/app'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.machine.disconnect({ forgetting: true });
    // A report still in flight, or a later save, must not bring the forgotten computer back.
    t.machine.saveCheckoutSnapshot();
    t.machine.disconnect();
    expect(new MachineCheckoutSnapshotStore(t.storage).snapshot('m1')).toBeNull();
  });

  it('given open project, should register the folder and list it under the machine', async () => {
    const t = setup();
    live.push(t.machine);
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    await t.machine.openProject('/home/me/new');
    expect(t.daemon.requests).toContainEqual({
      type: 'reopen_project',
      project_root: '/home/me/new',
    });
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/home/me/new']);
    expect(t.appState.active).toBe('machine:m1:/home/me/new');

    t.daemon.initReply = { type: 'error', code: 'project_root_not_allowed', message: 'too broad' };
    await expect(t.machine.openProject('/home/me')).rejects.toThrow('too broad');
  });

  it('given an older daemon should fall back to init after its unknown variant refusal', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.oldDaemon = true;
    await t.machine.openProject('/older');
    expect(t.daemon.requests).toEqual([
      { type: 'reopen_project', project_root: '/older' },
      { type: 'init', project_root: '/older' },
    ]);
    expect(t.daemon.roots).toEqual(['/older']);
  });

  it('given hide and remove, should hide on this PC or remove from the machine', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/a', '/b'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.machine.hideProject('/a');
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/b']);
    expect(t.machine.hiddenProjectCount).toBe(1);
    await t.machine.refreshProjects();
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/b']);
    t.machine.showHiddenProjects();
    await settle();
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/a', '/b']);

    await t.machine.removeProject('/b', true);
    expect(t.daemon.requests).toContainEqual({
      type: 'remove_project',
      project_root: '/b',
      suspend_agents: true,
    });
    expect(t.machine.projects.map((p) => p.projectRoot)).toEqual(['/a']);
  });

  it('keeps unrelated projects across a partial refresh and discards a stale reply after removal', async () => {
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/removed', '/unrelated'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.daemon.holdNextInventory = true;
    const pending = t.machine.refreshProjects();
    const oldReply = inventory(['/removed', '/unrelated']);
    t.daemon.partialInventory = [];
    t.daemon.healthAvailable = false;
    await t.machine.removeProject('/removed', true);
    t.daemon.heldInventory?.(oldReply);
    await pending;
    expect(t.machine.projects.map((project) => project.projectRoot)).toEqual(['/unrelated']);

    t.daemon.roots = ['/new'];
    t.daemon.healthAvailable = true;
    await t.machine.refreshProjects();
    expect(t.machine.projects.map((project) => project.projectRoot)).toEqual(['/new']);
  });

  it('given a refused project read, should keep the refusal behind the error until it changes (ruling 17)', async () => {
    const t = setup();
    live.push(t.machine);
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    t.daemon.holdNextInventory = true;
    const pending = t.machine.refreshProjects();
    const refusal: Response = {
      type: 'error',
      code: 'not_granted',
      message: 'not granted',
      detail: { op: 'inventory', member_id: 'm-studio' },
    };
    t.daemon.heldInventory?.(refusal);
    await pending;
    expect(t.machine.actionError).not.toBeNull();
    expect(t.machine.actionRefusal).toMatchObject({
      code: 'not_granted',
      detail: { op: 'inventory', member_id: 'm-studio' },
    });
    t.machine.dismissError();
    expect(t.machine.actionRefusal).toBeNull();
  });

  it('given start daemon failing, should report it as the action error', async () => {
    const t = setup();
    live.push(t.machine);
    t.connection.startError = 'ssh exited with status 1';
    t.machine.startDaemon();
    expect(t.machine.isStartingDaemon).toBe(true);
    await settle();
    expect(t.machine.isStartingDaemon).toBe(false);
    expect(t.machine.actionError).toBe(
      'Could not start the daemon on studio: ssh exited with status 1',
    );
    t.machine.dismissError();
    expect(t.machine.actionError).toBeNull();
  });

  it('given drops and recoveries, should keep a connection log', async () => {
    const t = setup();
    live.push(t.machine);
    t.machine.connect();
    clock.now = 1_000;
    t.connection.onState(RUNNING);
    expect(t.machine.connectionLog).toEqual([]);
    clock.now = 2_000;
    t.connection.onState({
      kind: 'offline',
      reason: 'Connection closed by 10.0.0.5 port 22',
      cause: 'server_refused',
    });
    clock.now = 3_000;
    // Still down for the same cause: the same drop.
    t.connection.onState({ kind: 'offline', reason: 'again', cause: 'server_refused' });
    clock.now = 6_500;
    t.connection.onState(RUNNING);
    expect(t.machine.connectionLog).toEqual([
      {
        at: 2_000,
        cause: 'server_refused',
        message: 'Connection closed by 10.0.0.5 port 22',
        recoveredAfterMs: 4_500,
      },
    ]);
    await settle();
  });

  it('given a reconnect, should start the project refresh after the resume jitter', async () => {
    const daemon = new FakeDaemon();
    daemon.roots = ['/srv/app'];
    let onState: (state: MachineConnectionState) => void = () => {};
    const machine = new LiveMachineState({
      machine: MACHINE,
      owner: owner(),
      storage: new MemoryStorage(),
      snapshots: MachineCheckoutSnapshotStore.inMemory(),
      makeClient: () => ({ send: daemon.send }),
      makeConnection: (_machine, report) => {
        onState = report;
        return new FakeConnection();
      },
      projectEnvironment: {
        startSubscriptions: () => Promise.resolve(),
        stopSubscriptions: () => Promise.resolve(true),
        sleep: () => new Promise(() => {}),
        log: () => {},
      },
      resumeDelayMs: () => 40,
    });
    live.push(machine);
    const inventories = () => daemon.requests.filter((r) => r.type === 'inventory').length;
    machine.connect();
    onState(RUNNING);
    await settle();
    expect(inventories()).toBe(0);
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(inventories()).toBe(1);
    // Going offline before the jitter ran cancels it.
    onState({ kind: 'offline', reason: 'x' });
    onState(RUNNING);
    onState({ kind: 'offline', reason: 'y' });
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(inventories()).toBe(1);
  });

  it('given an explicit disconnect, should stay disconnected at the next launch', async () => {
    const t = setup();
    live.push(t.machine);
    t.machine.connect();
    await settle();
    t.machine.disconnect({ remember: true });
    expect(t.connection.disconnects).toBe(1);
    expect(isUserDisconnected('m1', t.storage)).toBe(true);
    // Reports in flight from the closed connection do not reopen it.
    t.connection.onState(RUNNING);
    expect(t.machine.state).toEqual({ kind: 'disconnected' });
    t.machine.connect();
    expect(isUserDisconnected('m1', t.storage)).toBe(false);
  });

  it('given a layout save in flight, should keep the gate open until it is flushed', async () => {
    // given: a project whose layout write is still on its way to the machine
    const t = setup();
    live.push(t.machine);
    t.daemon.roots = ['/home/me/app'];
    t.machine.connect();
    t.connection.onState(RUNNING);
    await settle();
    const saver = t.machine.projects[0]?.remoteLayoutSaver;
    expect(saver).toBeTruthy();
    t.daemon.holdFiles = true;
    saver?.enqueue('{}');
    await settle();
    expect(t.daemon.heldFiles.length).toBeGreaterThan(0);

    // when
    t.machine.disconnect();

    // then: the machine reads as disconnected at once, but its gate closes only after the flush
    expect(t.machine.state).toEqual({ kind: 'disconnected' });
    expect(t.connection.disconnects).toBe(1);
    let gateClosed = false;
    void t.connection.closeGateAfter?.then(() => {
      gateClosed = true;
    });
    await settle();
    expect(gateClosed).toBe(false);
    t.daemon.holdFiles = false;
    for (const release of t.daemon.heldFiles.splice(0)) release();
    await settle();
    expect(gateClosed).toBe(true);
  });
});

class FakeNetwork implements NetworkMonitor {
  isOnline = true;
  private readonly listeners = new Set<(event: NetworkEvent) => void>();
  get listening(): number {
    return this.listeners.size;
  }
  subscribe(listener: (event: NetworkEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  emit(event: NetworkEvent): void {
    for (const listener of this.listeners) listener(event);
  }
}

describe('MachineConnection', () => {
  it('given an untrusted SSH machine, should say it is not in the mesh and never probe it (D-H5)', async () => {
    const c = connection([], { machine: MACHINE });
    c.subject.connect();
    await settle();
    expect(c.states).toEqual([NOT_IN_MESH_STATE]);
    expect(c.probes()).toBe(0);
    c.subject.disconnect();
  });

  it('given an enrolled but untrusted SSH machine, should still not relay it (D-H5)', async () => {
    const c = connection([], { machine: { ...MACHINE, memberId: 'm-studio' } });
    c.subject.connect();
    await settle();
    expect(c.states).toEqual([NOT_IN_MESH_STATE]);
    expect(c.probes()).toBe(0);
    c.subject.disconnect();
  });

  function connection(
    probes: HealthProbe[],
    options: { random?: () => number; machine?: Machine } = {},
  ) {
    const states: MachineConnectionState[] = [];
    const delays: number[] = [];
    const gate: boolean[] = [];
    let probeCount = 0;
    let suspect: (() => void) | null = null;
    let wake: (() => void) | null = null;
    const policyListeners = new Set<() => void>();
    const now = { ms: 0 };
    const backend: MachineBackend = {
      probe: () => {
        probeCount += 1;
        return Promise.resolve(probes.shift() ?? { kind: 'running' });
      },
      startDaemon: () => Promise.resolve(null),
      setReachable: (_id, reachable) => {
        gate.push(reachable);
        return Promise.resolve();
      },
      onSuspect: (_id, listener) => {
        suspect = listener;
        return () => {
          suspect = null;
        };
      },
    };
    const network = new FakeNetwork();
    const subject = new MachineConnection(
      options.machine ?? TRUSTED,
      (state) => {
        states.push(state);
      },
      {
        backend,
        network,
        meshPolicy: {
          onPolicyChange: (listener) => {
            policyListeners.add(listener);
            return () => policyListeners.delete(listener);
          },
        },
        random: options.random ?? (() => 1),
        now: () => now.ms,
        sleep: (ms, signal) => {
          delays.push(ms);
          return new Promise((resolve) => {
            wake = resolve;
            signal.addEventListener('abort', () => {
              resolve();
            });
          });
        },
      },
    );
    const step = async () => {
      await settle();
      const next = wake;
      wake = null;
      next?.();
      await settle();
    };
    return {
      subject,
      states,
      delays,
      gate,
      network,
      now,
      step,
      probes: () => probeCount,
      suspect: () => {
        suspect?.();
      },
      policyChanged: () => {
        for (const listener of policyListeners) listener();
      },
    };
  }

  it('given relay verdicts, should report connecting, then each state, and back off offline', async () => {
    const offline: HealthProbe = {
      kind: 'offline',
      reason: 'kex_exchange_identification: Connection closed by remote host',
      cause: 'server_refused',
      summary: 'The server refused the login.',
    };
    const c = connection([offline, offline, { kind: 'stopped' }, { kind: 'running' }]);
    c.subject.connect();
    await c.step();
    await c.step();
    await c.step();
    await settle();
    expect(c.states).toEqual([{ kind: 'connecting' }, offline, STOPPED, RUNNING]);
    expect(c.delays.slice(0, 4)).toEqual([1_000, 2_000, 10_000, 10_000]);
    c.subject.disconnect();
    expect(c.states.at(-1)).toEqual({ kind: 'disconnected' });
  });

  it('given consecutive offline probes, should wait 1, 2, 4, 8, then 15 s with equal jitter', async () => {
    const offline: HealthProbe = { kind: 'offline', reason: 'ssh: timed out', cause: 'network' };
    const full = connection(Array<HealthProbe>(7).fill(offline));
    full.subject.connect();
    for (let i = 0; i < 6; i++) await full.step();
    expect(full.delays.slice(0, 6)).toEqual([1_000, 2_000, 4_000, 8_000, 15_000, 15_000]);
    full.subject.disconnect();

    const half = connection(Array<HealthProbe>(3).fill(offline), { random: () => 0 });
    half.subject.connect();
    for (let i = 0; i < 2; i++) await half.step();
    expect(half.delays.slice(0, 3)).toEqual([500, 1_000, 2_000]);
    half.subject.disconnect();
  });

  it('given the machine reachable, should open the backend gate before reporting it', async () => {
    const c = connection([
      { kind: 'running' },
      { kind: 'offline', reason: 'x', cause: 'network' },
      { kind: 'running' },
    ]);
    c.subject.connect();
    await settle();
    // Connecting closes the gate (whatever a reloaded page left), running opens it first.
    expect(c.gate).toEqual([false, true]);
    expect(c.states).toEqual([{ kind: 'connecting' }, RUNNING]);
    await c.step();
    expect(c.gate).toEqual([false, true, false]);
    await c.step();
    expect(c.gate).toEqual([false, true, false, true]);
    c.subject.disconnect();
    expect(c.gate.at(-1)).toBe(false);
  });

  it('given a deferred gate close, should report disconnected at once and close the gate after', async () => {
    const c = connection([{ kind: 'running' }]);
    c.subject.connect();
    await settle();
    expect(c.gate).toEqual([false, true]);
    let flushed = () => {};
    const flush = new Promise<void>((resolve) => {
      flushed = resolve;
    });

    c.subject.disconnect({ closeGateAfter: flush });

    expect(c.states.at(-1)).toEqual({ kind: 'disconnected' });
    expect(c.subject.isSupervising).toBe(false);
    await settle();
    expect(c.gate).toEqual([false, true]);
    flushed();
    await settle();
    expect(c.gate).toEqual([false, true, false]);
  });

  it('given a reconnect before a deferred gate close, should not close the reopened gate', async () => {
    const c = connection([{ kind: 'running' }, { kind: 'running' }]);
    c.subject.connect();
    await settle();
    let flushed = () => {};
    const flush = new Promise<void>((resolve) => {
      flushed = resolve;
    });
    c.subject.disconnect({ closeGateAfter: flush });

    c.subject.connect();
    await settle();
    expect(c.gate).toEqual([false, true, true]);
    flushed();
    await settle();

    expect(c.gate).toEqual([false, true, true]);
    expect(c.states.at(-1)).toEqual(RUNNING);
    c.subject.disconnect();
  });

  it('given a network change, should reset the backoff and probe at once', async () => {
    const offline: HealthProbe = { kind: 'offline', reason: 'x', cause: 'network' };
    const c = connection([offline, offline, offline, offline]);
    c.subject.connect();
    await c.step();
    await c.step();
    await settle();
    expect(c.delays).toEqual([1_000, 2_000, 4_000]);
    expect(c.probes()).toBe(3);
    // Sleeping 4 s: a network change wakes it now, and the backoff starts over.
    c.network.emit({ kind: 'trigger', trigger: 'network-change' });
    await settle();
    expect(c.probes()).toBe(4);
    expect(c.delays.at(-1)).toBe(1_000);
    c.subject.disconnect();
    expect(c.network.listening).toBe(0);
  });

  it('given a network change during a probe, should probe again at once with the backoff reset', async () => {
    const offline: HealthProbe = { kind: 'offline', reason: 'x', cause: 'network' };
    const pending: ((probe: HealthProbe) => void)[] = [];
    const delays: number[] = [];
    const network = new FakeNetwork();
    const subject = new MachineConnection(TRUSTED, () => {}, {
      backend: {
        probe: () =>
          new Promise<HealthProbe>((resolve) => {
            pending.push(resolve);
          }),
        startDaemon: () => Promise.resolve(null),
      },
      network,
      random: () => 1,
      now: () => 0,
      sleep: (ms, signal) => {
        delays.push(ms);
        return new Promise((resolve) => {
          signal.addEventListener('abort', () => {
            resolve();
          });
        });
      },
    });
    subject.connect();
    await settle();
    // Two failures: the backoff is at 2 s.
    pending.shift()?.(offline);
    await settle();
    subject.refreshNow();
    await settle();
    pending.shift()?.(offline);
    await settle();
    expect(delays).toEqual([1_000, 2_000]);
    subject.refreshNow();
    await settle();
    // The network changes while the third probe is in flight.
    network.emit({ kind: 'trigger', trigger: 'network-change' });
    pending.shift()?.(offline);
    await settle();
    // No 4 s pause: the next probe is already out.
    expect(delays).toEqual([1_000, 2_000]);
    expect(pending.length).toBe(1);
    pending.shift()?.(offline);
    await settle();
    // Paced from a reset backoff (second failure since the change), not the sixth.
    expect(delays).toEqual([1_000, 2_000, 2_000]);
    subject.disconnect();
  });

  it('given focus right after a probe, should not probe again', async () => {
    const c = connection([{ kind: 'running' }]);
    c.subject.connect();
    await settle();
    expect(c.probes()).toBe(1);
    c.now.ms = 500;
    c.network.emit({ kind: 'trigger', trigger: 'focus' });
    await settle();
    expect(c.probes()).toBe(1);
    c.now.ms = 5_000;
    c.network.emit({ kind: 'trigger', trigger: 'foreground' });
    await settle();
    expect(c.probes()).toBe(2);
    c.subject.disconnect();
  });

  it('given no network, should wait for it without probing', async () => {
    const c = connection([]);
    c.network.isOnline = false;
    c.subject.connect();
    await settle();
    expect(c.probes()).toBe(0);
    expect(c.states.at(-1)).toEqual(WAITING_FOR_NETWORK);
    // A missed `online` event: the periodic re-check still probes nothing while offline.
    await c.step();
    expect(c.probes()).toBe(0);
    c.network.isOnline = true;
    c.network.emit({ kind: 'trigger', trigger: 'online' });
    await settle();
    expect(c.probes()).toBe(1);
    expect(c.states.at(-1)).toEqual(RUNNING);
    c.network.isOnline = false;
    c.network.emit({ kind: 'offline' });
    await settle();
    expect(c.states.at(-1)).toEqual(WAITING_FOR_NETWORK);
    expect(c.gate.at(-1)).toBe(false);
    c.subject.disconnect();
  });

  it('given a failing remote stream while connected, should probe now', async () => {
    const c = connection([{ kind: 'running' }, { kind: 'running' }]);
    c.subject.connect();
    await settle();
    expect(c.probes()).toBe(1);
    c.suspect();
    await settle();
    expect(c.probes()).toBe(2);
    c.subject.disconnect();
  });

  it('given failed probes, should keep the last state until three in a row', async () => {
    const c = connection([
      { kind: 'running' },
      { kind: 'failed', reason: 'x' },
      { kind: 'busy' },
      { kind: 'failed', reason: 'x' },
      { kind: 'failed', reason: 'x' },
    ]);
    c.subject.connect();
    for (let i = 0; i < 5; i++) await c.step();
    expect(c.states.slice(0, 3)).toEqual([{ kind: 'connecting' }, RUNNING, STOPPED]);
    expect(c.delays.slice(0, 5)).toEqual([10_000, 2_000, 2_000, 2_000, 10_000]);
    c.subject.disconnect();
  });

  const MESH: Machine = { id: 'm-abcd', name: 'studio', sshHost: '', kind: 'mesh' };

  const refused = (code: string): HealthProbe => ({
    kind: 'mesh',
    outcome: { kind: 'refused', code, detail: { member_id: 'm-abcd' } },
  });
  const noAnswer: HealthProbe = { kind: 'mesh', outcome: { kind: 'no_answer' } };

  it('given a mesh refusal, should report offline with the table title and message (C43)', async () => {
    const c = connection([refused('PEER_UNREACHABLE')], { machine: MESH });
    c.subject.connect();
    await c.step();
    expect(c.states[1]).toEqual({
      kind: 'offline',
      reason: 'No route to studio answered.',
      meshCode: 'PEER_UNREACHABLE',
      label: "Can't reach studio",
      summary: 'No route to studio answered.',
    });
    // `retry` reconnect: the reconnect backoff.
    expect(c.delays[0]).toBe(1_000);
    c.subject.disconnect();
  });

  it('given a refusal the table keeps online while connected, should keep the state and back off', async () => {
    const c = connection([{ kind: 'running' }, refused('PEER_BUSY'), refused('PEER_BUSY')], {
      machine: MESH,
    });
    c.subject.connect();
    for (let i = 0; i < 3; i++) await c.step();
    expect(c.states).toEqual([{ kind: 'connecting' }, RUNNING]);
    // `retry` backoff: 1 s, then 2 s.
    expect(c.delays.slice(0, 3)).toEqual([10_000, 1_000, 2_000]);
    c.subject.disconnect();
  });

  it('given an online-row refusal on the first probe, should show the table words, not connecting', async () => {
    const c = connection([refused('HUB_UNREACHABLE')], { machine: MESH });
    c.subject.connect();
    await c.step();
    expect(c.states[1]).toMatchObject({ kind: 'offline', label: "Can't reach the hub" });
    c.subject.disconnect();
  });

  it('given no answer, should strike twice quietly, then go offline with the text on the third', async () => {
    const c = connection([{ kind: 'running' }, noAnswer, noAnswer, noAnswer], { machine: MESH });
    c.subject.connect();
    for (let i = 0; i < 4; i++) await c.step();
    expect(c.states.slice(0, 3)).toEqual([
      { kind: 'connecting' },
      RUNNING,
      {
        kind: 'offline',
        reason: 'studio did not answer through the mesh.',
        summary: 'studio did not answer through the mesh.',
      },
    ]);
    expect(c.delays.slice(0, 4)).toEqual([10_000, 2_000, 2_000, 1_000]);
    expect(c.states).not.toContainEqual(STOPPED);
    c.subject.disconnect();
  });

  it('given a socket that cannot be opened, should never read as the member offline at once', async () => {
    const local: HealthProbe = { kind: 'mesh', outcome: { kind: 'local', localDaemon: 'stopped' } };
    const c = connection([{ kind: 'running' }, local, local, local], { machine: MESH });
    c.subject.connect();
    await c.step();
    await c.step();
    expect(c.states).toEqual([{ kind: 'connecting' }, RUNNING]);
    await c.step();
    await c.step();
    expect(c.states[2]).toMatchObject({
      kind: 'offline',
      summary:
        "This machine's PurePoint daemon isn't running, so studio can't be reached through the mesh.",
    });
    c.subject.disconnect();
  });

  it('given a refusal no retry fixes, should probe no more until a policy applies or the user connects', async () => {
    const c = connection([refused('REVOKED'), refused('REVOKED'), { kind: 'running' }], {
      machine: MESH,
    });
    c.subject.connect();
    await settle();
    expect(c.probes()).toBe(1);
    expect(c.delays).toEqual([Number.POSITIVE_INFINITY]);
    // A device event doesn't wake it.
    c.network.emit({ kind: 'trigger', trigger: 'network-change' });
    c.now.ms = 60_000;
    c.network.emit({ kind: 'trigger', trigger: 'foreground' });
    await settle();
    expect(c.probes()).toBe(1);
    // A policy apply does.
    c.policyChanged();
    await settle();
    expect(c.probes()).toBe(2);
    expect(c.delays).toEqual([Number.POSITIVE_INFINITY, Number.POSITIVE_INFINITY]);
    // And so does the user's Connect.
    c.subject.connect();
    await settle();
    expect(c.probes()).toBe(3);
    expect(c.states.at(-1)).toEqual(RUNNING);
    c.subject.disconnect();
  });

  it('given an answer after a backoff, should probe at the normal interval with the backoff reset', async () => {
    const c = connection(
      [
        refused('PEER_UNREACHABLE'),
        refused('PEER_UNREACHABLE'),
        { kind: 'running' },
        refused('PEER_UNREACHABLE'),
      ],
      { machine: MESH },
    );
    c.subject.connect();
    for (let i = 0; i < 4; i++) await c.step();
    expect(c.delays.slice(0, 4)).toEqual([1_000, 2_000, 10_000, 1_000]);
    c.subject.disconnect();
  });

  it('given a probe that throws, should count it as a failure', async () => {
    const backend: MachineBackend = {
      probe: vi.fn(() => Promise.reject(new Error('invoke failed'))),
      startDaemon: () => Promise.resolve('no ssh'),
    };
    const states: MachineConnectionState[] = [];
    const subject = new MachineConnection(TRUSTED, (s) => states.push(s), {
      backend,
      network: new FakeNetwork(),
      sleep: () => new Promise(() => {}),
    });
    subject.connect();
    await settle();
    expect(states).toEqual([{ kind: 'connecting' }]);
    await expect(subject.startDaemon()).resolves.toBe('no ssh');
    subject.disconnect();
  });
});

// Dropping a saved workspace can't be undone, so only its machine's live inventory may.
describe('a browser left open in a worktree the status does not list', () => {
  const MESH: Machine = { id: 'm-studio', name: 'studio', sshHost: '', kind: 'mesh' };
  const OFFLINE: MachineConnectionState = { kind: 'offline', label: 'Offline', reason: '' };

  async function keptAfterStatus(
    options: {
      machine?: Machine;
      route?: string;
      entryState?: string;
      before?: (connection: FakeConnection) => void;
    } = {},
  ): Promise<boolean> {
    const connection = new FakeConnection();
    const storage = new MemoryStorage();
    const daemon = new FakeDaemon();
    daemon.roots = ['/srv/app'];
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    const machine = new LiveMachineState({
      machine: options.machine ?? MESH,
      owner: { ...owner(), registry },
      storage,
      snapshots: new MachineCheckoutSnapshotStore(storage),
      makeClient: () => ({ send: daemon.send }),
      makeConnection: (_machine, onState) => {
        connection.onState = onState;
        return connection;
      },
      projectEnvironment: {
        startSubscriptions: () => Promise.resolve(),
        stopSubscriptions: () => Promise.resolve(true),
        sleep: () => new Promise(() => {}),
        log: () => {},
      },
      resumeDelayMs: () => 0,
      meshGrants: { refreshGrants: () => Promise.resolve() },
      meshEntry: (member) => ({
        member_id: member,
        state: options.entryState ?? 'ok',
        since: 1,
        ...(options.route === undefined ? {} : { route: options.route }),
      }),
      projectsStream: { start: () => Promise.resolve(true), stop: () => Promise.resolve(true) },
    });
    live.push(machine);
    connection.onState(RUNNING);
    await settle();
    const project = machine.projects[0];
    if (project === undefined) throw new Error('no project');
    const saved = setSurfaceContent(
      adoptingWorkspace('ag-a', worktreeContainer('wt-1')),
      browserContent('T-1', null),
      0,
    );
    registry.forgetProject(project.projectId);
    registry.registerRemoteProject(project.projectId, [saved], () => {});
    options.before?.(connection);
    project.applyStatusEvent([], []);
    await settle();
    return registry.workspaces(project.projectId).length === 1;
  }

  it('is dropped once its machine is online, loaded and reached directly', async () => {
    expect(await keptAfterStatus({ route: 'direct' })).toBe(false);
    expect(await keptAfterStatus({ machine: TRUSTED })).toBe(false);
  });

  it('is kept while its machine is offline or loading', async () => {
    for (const state of [OFFLINE, STOPPED, { kind: 'connecting' } as const]) {
      const before = (connection: FakeConnection) => {
        connection.onState(state);
      };
      expect(await keptAfterStatus({ route: 'direct', before }), state.kind).toBe(true);
    }
  });

  it('is kept while its machine is reached through the hub, or by a route not known', async () => {
    expect(await keptAfterStatus({ route: 'hub' })).toBe(true);
    expect(await keptAfterStatus({})).toBe(true);
    expect(await keptAfterStatus({ route: 'direct', entryState: 'unreachable' })).toBe(true);
  });
});

describe('mesh computer effective grants (C43 greying)', () => {
  function meshState(kind: Machine['kind']) {
    const connection = new FakeConnection();
    const storage = new MemoryStorage();
    const refreshGrants = vi.fn(() => Promise.resolve());
    const id = kind === 'mesh' ? 'm-studio' : 'm1';
    const machine = new LiveMachineState({
      machine: {
        id,
        name: 'studio',
        sshHost: kind === 'mesh' ? '' : 'studio-mac',
        ...(kind === undefined ? {} : { kind }),
      },
      owner: owner(),
      storage,
      snapshots: new MachineCheckoutSnapshotStore(storage),
      makeClient: () => ({ send: new FakeDaemon().send }),
      makeConnection: (_machine, onState) => {
        connection.onState = onState;
        return connection;
      },
      resumeDelayMs: () => 0,
      meshGrants: { refreshGrants },
      projectsStream: { start: () => Promise.resolve(true), stop: () => Promise.resolve(true) },
    });
    return { machine, connection, refreshGrants };
  }

  it('given a mesh computer whose daemon comes up, should read what this computer may do there', () => {
    const { connection, refreshGrants } = meshState('mesh');
    connection.onState({ kind: 'connecting' });
    expect(refreshGrants).not.toHaveBeenCalled();
    connection.onState(RUNNING);
    expect(refreshGrants).toHaveBeenCalledWith(['m-studio']);
    // Still up: no second read.
    connection.onState(RUNNING);
    expect(refreshGrants).toHaveBeenCalledTimes(1);
  });

  it('given an SSH machine, should never ask (an SSH machine holds owner authority)', () => {
    const { connection, refreshGrants } = meshState(undefined);
    connection.onState(RUNNING);
    expect(refreshGrants).not.toHaveBeenCalled();
  });
});
