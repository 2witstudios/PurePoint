// Test fixtures shared by the sidebar suites: the Swift tests' `makeAgent`, `makeProject` and
// `MachineState(machine:appState:nil,registry:nil)`, as plain snapshots.

import type { AgentStatus } from '../protocol';
import { makeAgentModel, makeWorktreeModel, type AgentModel } from './workspaceModel.ts';
import { projectKey, projectKeyId } from './projectKey.ts';
import type { MachineSnapshot, ProjectSnapshot, SidebarNode } from './sidebarItem.ts';
import { type CheckoutLocation, groupProjects, localLocation } from './projectGroup.ts';
import { projectGroupNode } from './sidebarOutline.ts';

export function makeAgent(id: string, status: AgentStatus = 'running'): AgentModel {
  return makeAgentModel({ id, name: id, agentType: 'claude', status, prompt: '', startedAt: '' });
}

/** The machine every test project lives on, so a root names the same project each time. */
export const TEST_MACHINE_ID = '6f1c2b0e-3d4a-4b5c-9e8f-0a1b2c3d4e5f';

export interface ProjectFixture {
  readonly worktreeCount?: number;
  readonly status?: AgentStatus;
  /** Null makes a local project. */
  readonly machineId?: string | null;
  readonly rootAgentIds?: readonly string[];
  readonly hasLoadedWorktrees?: boolean;
}

/** A project with `wt-<i>` worktrees on `branch-<i>`, each holding one `agent-<i>`. */
export function makeProject(root: string, fixture: ProjectFixture = {}): ProjectSnapshot {
  const machineId = fixture.machineId === undefined ? TEST_MACHINE_ID : fixture.machineId;
  const status = fixture.status ?? 'running';
  return {
    projectId: projectKeyId(projectKey(root, machineId)),
    projectRoot: root,
    rootAgents: (fixture.rootAgentIds ?? []).map((id) => makeAgent(id, status)),
    worktrees: Array.from({ length: fixture.worktreeCount ?? 0 }, (_, index) =>
      makeWorktreeModel({
        id: `wt-${String(index)}`,
        name: `wt-${String(index)}`,
        path: `/tmp/wt-${String(index)}`,
        branch: `branch-${String(index)}`,
        status: 'active',
        agents: [makeAgent(`agent-${String(index)}`, status)],
      }),
    ),
    hasLoadedWorktrees: fixture.hasLoadedWorktrees ?? false,
    isUnavailable: false,
    channelUnread: 0,
    layoutError: null,
  };
}

let machineCounter = 0;

/** A freshly added machine: disconnected, nothing loaded, no projects. */
export function makeMachine(
  name: string,
  overrides: Partial<MachineSnapshot> = {},
): MachineSnapshot {
  machineCounter += 1;
  return {
    id: `00000000-0000-4000-8000-${machineCounter.toString(16).padStart(12, '0')}`,
    name,
    sshHost: name,
    state: { kind: 'disconnected' },
    statusText: 'Disconnected',
    actionError: null,
    isStartingDaemon: false,
    hiddenProjectCount: 0,
    hiddenCountRevision: 0,
    hasLoadedProjects: false,
    projects: [],
    ...overrides,
  };
}

/** An in-memory `Storage`, standing in for a private `UserDefaults` suite. */
export class MemoryStorage implements Storage {
  private readonly items = new Map<string, string>();
  writes = 0;

  get length(): number {
    return this.items.size;
  }

  clear(): void {
    this.items.clear();
  }

  getItem(key: string): string | null {
    return this.items.get(key) ?? null;
  }

  key(index: number): string | null {
    return [...this.items.keys()][index] ?? null;
  }

  removeItem(key: string): void {
    this.items.delete(key);
  }

  setItem(key: string, value: string): void {
    this.writes += 1;
    this.items.set(key, value);
  }
}

/** The Swift sidebar signal fixture, with a deterministic clock. */
export function sidebarSignalAgent(
  id: string,
  state: 'working' | 'question' | 'permission' | 'error' | 'broken',
  now: number,
): AgentModel {
  return {
    ...makeAgent(id, state === 'broken' ? 'broken' : 'running'),
    signal: {
      schema_version: 1,
      identity: {
        agent_id: id,
        worktree_id: null,
        launch_id: 'sample-launch',
        generation: 0,
        native_session_id: 'sample-session',
      },
      activity: state === 'working' ? 'working' : 'idle',
      pending_attention:
        state === 'permission' || state === 'question'
          ? [
              {
                request_id: id + '-request',
                kind: state,
                event_id: 'request',
                turn_id: null,
                confidence: 'authoritative',
                actionability: { macos: false, ios: false },
              },
            ]
          : [],
      outcome:
        state === 'error'
          ? { kind: 'errored', event_id: 'error', turn_id: null, confidence: 'authoritative' }
          : null,
      observation: {
        state: 'current',
        last_received_at_ms: now - 1000,
        expires_at_ms: now + 60_000,
      },
      evidence: null,
    },
  };
}

/** The project rows among the top-level rows, below the computers. */
export function projectRows(nodes: readonly SidebarNode[]): SidebarNode[] {
  return nodes.filter((node) => node.kind === 'projectGroup');
}

/** The computer rows among the top-level rows. */
export function computerRows(nodes: readonly SidebarNode[]): SidebarNode[] {
  return nodes.filter((node) => node.kind === 'computer');
}

/** `project`'s row as the sidebar draws it: its project row, of which it is the one checkout. */
export function projectRow(
  project: ProjectSnapshot,
  location: CheckoutLocation = localLocation('Windows'),
): SidebarNode {
  const [group] = groupProjects([{ project, location }]);
  if (group === undefined) throw new Error('no project');
  return projectGroupNode(group, {});
}
