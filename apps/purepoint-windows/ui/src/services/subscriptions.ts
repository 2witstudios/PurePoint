// Front end of the daemon subscriptions (WIN-5.5): `src-tauri/src/subscriptions/`, ported
// from Services/{DaemonStatusSubscription,DaemonWorkspaceSubscription,DaemonProjectsSubscription}.swift.
// Each stream runs on its own daemon connection in the backend, which reconnects with the
// Swift backoff and raises one Tauri event per daemon message.
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

import type { Request, Response, WorkspaceAnswer } from '../protocol';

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

/**
 * One root's git identity as a `projects_changed` push carries it (MESH-PROJ.1). Shaped exactly as
 * the generated binding `ProjectIdentityEntry` (protocol/generated), which replaces this once
 * MESH-PROJ.1 is merged.
 */
export type ProjectIdentityEntry = {
  project_root: string;
  project_id?: string | null;
  remote_key?: string | null;
  remote_url?: string | null;
  default_branch?: string | null;
  current_branch?: string | null;
  head?: string | null;
  git_identity_error?: string | null;
};

/**
 * A checkout's git identity (Hub mesh contract C1), as `publish_project_result` carries it. Every
 * field is optional. Replace with generated/ProjectGitIdentity.ts once the daemon lane lands C4
 * (protocol 24).
 */
export type ProjectGitIdentity = {
  project_id?: string | null;
  remote_key?: string | null;
  remote_url?: string | null;
  default_branch?: string | null;
  current_branch?: string | null;
  head?: string | null;
  git_identity_error?: string | null;
};

/**
 * Publish a project (contract C4): add `remote_url` as `remote_name` (the daemon's default is
 * `origin` when absent) and, with `push`, push the current branch. Replace with the generated
 * `Request` variant (generated/Request.ts) once the daemon lane lands C4 (protocol 24).
 */
export type PublishProjectRequest = {
  type: 'publish_project';
  project_root: string;
  remote_url: string;
  remote_name?: string;
  push: boolean;
};

/**
 * The answer to a successful publish (contract C4); a C2 `projects_changed` push follows it.
 * Replace with generated/PublishProjectResult.ts (or its `Response` variant) once the daemon lane
 * lands C4 (protocol 24).
 */
export type PublishProjectResult = {
  type: 'publish_project_result';
  project_root: string;
  identity: ProjectGitIdentity;
  pushed_branch: string | null;
};

// Clone a project onto a computer (contract C5, MESH-PROJ.4). Replace each with the generated
// `Request`/`Response` variant (generated/Request.ts, generated/Response.ts) once the daemon lane
// lands C5 (protocol 24).

/** Where a clone of `remote_url` would go by default on the daemon's computer (C5). */
export type SuggestCloneDirRequest = {
  type: 'suggest_clone_dir';
  remote_url: string;
};

/** The answer to `suggest_clone_dir`: beside the last project registered there, else Home. */
export type SuggestedCloneDir = {
  type: 'suggested_clone_dir';
  path: string;
};

/** Clone `remote_url` into `dest_dir` with that computer's own git credentials, then register it. */
export type CloneProjectRequest = {
  type: 'clone_project';
  request_id: string;
  remote_url: string;
  dest_dir: string;
};

/** The phases a clone reports, in order. */
export type ClonePhase = 'connecting' | 'receiving' | 'resolving' | 'checkout';

/** One progress frame of a clone; `percent` is absent while git reports none. */
export type CloneProgress = {
  type: 'clone_progress';
  request_id: string;
  phase: ClonePhase;
  percent: number | null;
};

/** The clone's last frame: the registered checkout and its identity (a C2 push follows). */
export type CloneProjectResult = {
  type: 'clone_project_result';
  request_id: string;
  project_root: string;
  identity: ProjectGitIdentity;
};

/** Stop a clone; the daemon removes its folder only if the clone created it. */
export type CancelCloneRequest = {
  type: 'cancel_clone';
  request_id: string;
};

// MARK: Fetch-first worktrees (MESH-PROJ.5, contract C6). Replace with the generated
// `Request` fields and `generated/WorktreeFetchFailed.ts` once the daemon lane lands C6
// (protocol 24).

/** C6: fetch the base from the identifying remote first; or, explicitly, use the local tip. */
export type FetchFirstFlags = {
  readonly fetch_base?: boolean;
  readonly allow_local_base?: boolean;
};

/** `create_worktree` with the C6 flags. */
export type CreateWorktreeRequestC6 = Extract<Request, { type: 'create_worktree' }> &
  FetchFirstFlags;

/** `spawn` with the C6 flags. */
export type SpawnRequestC6 = Extract<Request, { type: 'spawn' }> & FetchFirstFlags;

/** The base branch could not be fetched, so nothing was created (C6). */
export type WorktreeFetchFailed = {
  type: 'worktree_fetch_failed';
  project_root: string;
  base: string;
  reason: string;
  /** The local base's commit, which the client may choose with `allow_local_base`. */
  local_tip: string | null;
};

/**
 * `projects-changed`: the local daemon's registered project roots, in registry order, with each
 * root's git identity when the daemon sends it (MESH-PROJ.1; an older daemon sends none). Defined
 * here until the generated bindings name the field.
 */
export type ProjectsChanged = Pick<ProjectsChangedResponse, 'projects'> & {
  readonly identities?: Array<ProjectIdentityEntry> | null;
};

export type SubscriptionKind = 'status' | 'workspace' | 'projects';

/**
 * `subscription-state`. `daemon_lost` (status only) and `failed` end the stream: after
 * `daemon_lost` the app ensures a daemon, inits the project and starts it again.
 */
export type SubscriptionStateEvent = EventSource & {
  kind: SubscriptionKind;
  /** Null for the projects stream. */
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
