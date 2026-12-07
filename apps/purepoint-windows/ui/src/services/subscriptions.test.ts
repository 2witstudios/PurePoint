// Command and event wiring of the subscription wrappers; the streams are tested in Rust.
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { WorkspaceAnswer } from '../protocol';

const invoke = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: unknown) => invoke(command, args),
}));

type Listener = (event: { payload: unknown }) => void;
const listeners = new Map<string, Listener>();
vi.mock('@tauri-apps/api/event', () => ({
  listen: (name: string, handler: Listener) => {
    listeners.set(name, handler);
    return Promise.resolve(() => listeners.delete(name));
  },
}));

import type { StatusEvent, SubscriptionStateEvent, WorkspaceEvent } from './subscriptions';

const subscriptions = await import('./subscriptions');

describe('subscription service', () => {
  beforeEach(() => {
    invoke.mockReset();
    listeners.clear();
  });

  it('starts and stops subscriptions with camelCase arguments', async () => {
    invoke.mockResolvedValue(true);
    await subscriptions.startProjectSubscriptions('C:\\p');
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_start_project', {
      projectRoot: 'C:\\p',
      machineId: null,
    });
    await subscriptions.stopProjectSubscriptions('C:\\p');
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_stop_project', {
      projectRoot: 'C:\\p',
      machineId: null,
    });
    // A remote project's streams run on its machine's daemon (WIN-8.14).
    await subscriptions.startProjectSubscriptions('/srv/app', 'm1');
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_start_project', {
      projectRoot: '/srv/app',
      machineId: 'm1',
    });
    await subscriptions.startProjectsSubscription();
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_start_projects', undefined);
    await subscriptions.stopProjectsSubscription();
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_stop_projects', undefined);
    const answer: WorkspaceAnswer = {
      outcome: 'applied',
      message: 'Focused p1.',
      snapshot: null,
      others: [],
    };
    await expect(subscriptions.answerWorkspace('C:\\p', 'w3', answer)).resolves.toBe(true);
    expect(invoke).toHaveBeenLastCalledWith('subscriptions_answer_workspace', {
      projectRoot: 'C:\\p',
      requestId: 'w3',
      answer,
      machineId: null,
    });
  });

  it('delivers typed event payloads to listeners', async () => {
    const status = vi.fn();
    const workspace = vi.fn();
    const projects = vi.fn();
    const state = vi.fn();
    const unlisten = await subscriptions.onStatusEvent(status);
    await subscriptions.onWorkspaceEvent(workspace);
    await subscriptions.onProjectsChanged(projects);
    await subscriptions.onSubscriptionState(state);

    const statusEvent: StatusEvent = {
      projectRoot: 'C:\\p',
      worktrees: [],
      agents: [],
    };
    const workspaceEvent: WorkspaceEvent = {
      projectRoot: 'C:\\p',
      requestId: 'w1',
      caller: 'ag-a',
      workspace: null,
      command: { action: 'snapshot', all: false },
    };
    const lost: SubscriptionStateEvent = {
      kind: 'status',
      projectRoot: 'C:\\p',
      state: 'daemon_lost',
    };
    listeners.get('status-event')?.({ payload: statusEvent });
    listeners.get('workspace-event')?.({ payload: workspaceEvent });
    listeners.get('projects-changed')?.({ payload: { projects: ['C:\\a'] } });
    listeners.get('subscription-state')?.({ payload: lost });
    expect(status).toHaveBeenCalledWith(statusEvent);
    expect(workspace).toHaveBeenCalledWith(workspaceEvent);
    expect(projects).toHaveBeenCalledWith({ projects: ['C:\\a'] });
    expect(state).toHaveBeenCalledWith(lost);
    unlisten();
    expect(listeners.has('status-event')).toBe(false);
  });
});
