// Front end of the daemon subscriptions (WIN-5.5): `src-tauri/src/subscriptions/`, ported
// from Services/{DaemonStatusSubscription,DaemonWorkspaceSubscription,DaemonProjectsSubscription}.swift.
// Each stream runs on its own daemon connection in the backend, which reconnects with the
// Swift backoff and raises one Tauri event per daemon message.
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

import type { Request, Response, WorkspaceAnswer } from '../protocol';
import type { ProjectIdentityEntry } from '../protocol/generated/ProjectIdentityEntry';
import type { ProjectGitIdentity } from '../protocol/generated/ProjectGitIdentity';
import type { ClonePhase } from '../protocol/generated/ClonePhase';

export const SUBSCRIPTION_EVENTS = {
  status: 'status-event',
  workspace: 'workspace-event',
  projects: 'projects-changed',
  state: 'subscription-state',
} as const;

type StatusEventResponse = Extract<Response, { type: 'status_event' }>;
type WorkspaceEventResponse = Extract<Response, { type: 'workspace_event' }>;
type ProjectsChangedResponse = Extract<Response, { type: 'projects_changed' }>;

/**
 * Which daemon an event comes from: a machine's id for a remote project's streams (WIN-8.14),
 * absent for the local daemon's.
 */
interface EventSource {
  machineId?: string | null;
}

/** `status-event`: a project's full status, on subscribe and after every change. */
export type StatusEvent = EventSource & { projectRoot: string } & Pick<
    StatusEventResponse,
    'worktrees' | 'agents'
  >;

/**
 * `workspace-event`: a workspace command an agent sent, for the app to apply and answer
 * (`answerWorkspace`) under `requestId`.
 */
export type WorkspaceEvent = EventSource & {
  projectRoot: string;
  requestId: string;
  caller: string | null;
  workspace: string | null;
} & Pick<WorkspaceEventResponse, 'command'>;

/** One root's git identity as a `projects_changed` push carries it (MESH-PROJ.1, protocol 23). */
export type { ProjectIdentityEntry };

// Protocol 24 (contracts C4 to C6), named from the generated bindings.

/** A checkout's git identity (Hub mesh contract C1); every field is optional. */
export type { ProjectGitIdentity, ClonePhase };

/** Publish a project (C4): add `remote_url` as `remote_name` (`origin` when absent), then push. */
export type PublishProjectRequest = Extract<Request, { type: 'publish_project' }>;

/** The answer to a successful publish (C4); a C2 `projects_changed` push follows it. */
export type PublishProjectResult = Extract<Response, { type: 'publish_project_result' }>;

/** Where a clone of `remote_url` would go by default on the daemon's computer (C5). */
export type SuggestCloneDirRequest = Extract<Request, { type: 'suggest_clone_dir' }>;

/** The answer to `suggest_clone_dir`: beside the last project registered there, else Home. */
export type SuggestedCloneDir = Extract<Response, { type: 'suggested_clone_dir' }>;

/** Clone `remote_url` into `dest_dir` with that computer's own git credentials, then register it. */
export type CloneProjectRequest = Extract<Request, { type: 'clone_project' }>;

/** One progress frame of a clone; `percent` is null while git reports none. */
export type CloneProgress = Extract<Response, { type: 'clone_progress' }>;

/** The clone's last frame: the registered checkout and its identity (a C2 push follows). */
export type CloneProjectResult = Extract<Response, { type: 'clone_project_result' }>;

/** Stop a clone; the daemon removes its folder only if the clone created it. */
export type CancelCloneRequest = Extract<Request, { type: 'cancel_clone' }>;

/** C6: fetch the base from the identifying remote first; or, explicitly, use the local tip. */
export type FetchFirstFlags = Pick<
  Extract<Request, { type: 'create_worktree' }>,
  'fetch_base' | 'allow_local_base' | 'base_commit'
>;

/** The base branch could not be fetched, so nothing was created (C6). */
export type WorktreeFetchFailed = Extract<Response, { type: 'worktree_fetch_failed' }>;

/**
 * `projects-changed`: the local daemon's registered project roots, in registry order, with each
 * root's git identity when the daemon sends it (MESH-PROJ.1; an older daemon sends none).
 */
/**
 * `projects-changed`: the daemon's registered roots and, from a current daemon, each root's git
 * identity (C16 upstream included). A machine's stream carries its `machineId`.
 */
export type ProjectsChanged = EventSource & Omit<ProjectsChangedResponse, 'type'>;

export type SubscriptionKind = 'status' | 'workspace' | 'projects' | 'mesh';

/**
 * `subscription-state`. `daemon_lost` (status only) and `failed` end the stream: after
 * `daemon_lost` the app ensures a daemon, inits the project and starts it again.
 */
export type SubscriptionStateEvent = EventSource & {
  kind: SubscriptionKind;
  /** Null for the projects and mesh streams. */
  projectRoot: string | null;
} & (
    | { state: 'subscribed' }
    | { state: 'retrying'; attempt: number; delayMs: number; message: string }
    | { state: 'daemon_lost' }
    | { state: 'failed'; message: string }
  );

/**
 * Starts (or restarts) a project's status and workspace subscriptions: on its machine's daemon (over
 * the ssh relay) when `machineId` is given, else on the local daemon.
 */
export async function startProjectSubscriptions(
  projectRoot: string,
  machineId: string | null = null,
): Promise<void> {
  await invoke('subscriptions_start_project', { projectRoot, machineId });
}

/** Stops a project's subscriptions; resolves false if none were running. */
export function stopProjectSubscriptions(
  projectRoot: string,
  machineId: string | null = null,
): Promise<boolean> {
  return invoke<boolean>('subscriptions_stop_project', { projectRoot, machineId });
}

/** Follows the daemon's registered projects (starting the daemon first); false if already. */
export function startProjectsSubscription(): Promise<boolean> {
  return invoke<boolean>('subscriptions_start_projects');
}

/** Stops following the registered projects. */
export function stopProjectsSubscription(): Promise<boolean> {
  return invoke<boolean>('subscriptions_stop_projects');
}

/**
 * Follows a machine's registered projects and their identities on its daemon (through the relay),
 * so its checkouts' identities, upstream divergence (C16) included, arrive with the daemon's push
 * rather than the next poll. False if already following.
 */
export function startMachineProjectsSubscription(machineId: string): Promise<boolean> {
  return invoke<boolean>('subscriptions_start_machine_projects', { machineId });
}

/** Stops following a machine's registered projects. */
export function stopMachineProjectsSubscription(machineId: string): Promise<boolean> {
  return invoke<boolean>('subscriptions_stop_machine_projects', { machineId });
}

/**
 * Answers workspace command `requestId` on the project's workspace connection; false when it has
 * none (the agent is then told no app answered).
 */
export function answerWorkspace(
  projectRoot: string,
  requestId: string,
  answer: WorkspaceAnswer,
  machineId: string | null = null,
): Promise<boolean> {
  return invoke<boolean>('subscriptions_answer_workspace', {
    projectRoot,
    requestId,
    answer,
    machineId,
  });
}

export function onStatusEvent(handler: (event: StatusEvent) => void): Promise<UnlistenFn> {
  return listen<StatusEvent>(SUBSCRIPTION_EVENTS.status, (event) => {
    handler(event.payload);
  });
}

export function onWorkspaceEvent(handler: (event: WorkspaceEvent) => void): Promise<UnlistenFn> {
  return listen<WorkspaceEvent>(SUBSCRIPTION_EVENTS.workspace, (event) => {
    handler(event.payload);
  });
}

export function onProjectsChanged(handler: (event: ProjectsChanged) => void): Promise<UnlistenFn> {
  return listen<ProjectsChanged>(SUBSCRIPTION_EVENTS.projects, (event) => {
    handler(event.payload);
  });
}

export function onSubscriptionState(
  handler: (event: SubscriptionStateEvent) => void,
): Promise<UnlistenFn> {
  return listen<SubscriptionStateEvent>(SUBSCRIPTION_EVENTS.state, (event) => {
    handler(event.payload);
  });
}
