// Port of apps/purepoint-macos/purepoint-macos/Models/OpenAtComputerModel.swift (MESH-PROJ.4).
//
// Open at <computer>…: clone a project's remote onto a connected computer that has no checkout of
// it, with that computer's own git credentials, into a folder beside its other projects (contract
// C5). The daemon registers the clone only once it completes, so a failure leaves nothing behind.
// Which computers are offered, the requests, the dialog's state machine, the phase text and the
// error wording live here; OpenAtComputerSheet only draws them.

import type {
  CancelCloneRequest,
  ClonePhase,
  CloneProjectRequest,
  SuggestCloneDirRequest,
} from '../services/subscriptions.ts';
import type { ProjectGroup } from './projectGroup.ts';

/** A computer a project can be opened at: null `machineId` is this computer. */
export interface OpenAtTarget {
  readonly machineId: string | null;
  readonly name: string;
}

/**
 * The first daemon protocol that speaks C4–C6 (contract C7): pu-cli's `PROJECT_PLACEMENT_PROTOCOL`.
 * `suggest_clone_dir`, `clone_project` and `cancel_clone` go only to a daemon at or above it.
 */
export const PROJECT_PLACEMENT_PROTOCOL = 24;

/** Whether a daemon reporting `protocol` can clone; an unknown protocol cannot. */
export function speaksProjectPlacement(protocol: number | null | undefined): boolean {
  return protocol != null && protocol >= PROJECT_PLACEMENT_PROTOCOL;
}

/**
 * A computer the sidebar knows: whether its daemon is connected and running, and the protocol
 * that daemon reported (null while unknown).
 */
export interface OpenAtCandidate extends OpenAtTarget {
  readonly isRunning: boolean;
  readonly protocol: number | null;
}

/** The remote a clone of `group` would fetch: the identifying remote any checkout reports. */
export function cloneRemoteUrl(group: ProjectGroup): string | null {
  if (group.remoteKey === null) return null;
  for (const checkout of group.checkouts) {
    const url = checkout.project.identity?.remoteUrl ?? null;
    if (url !== null && url !== '') return url;
  }
  return null;
}

/**
 * The computers "Open at <computer>…" offers for `group`, in `candidates` order: connected, with
 * a running daemon at protocol 24 or later (C5 Rev 2.1), and holding no checkout of it. None for a
 * project without a remote to clone.
 */
export function openAtTargets(
  group: ProjectGroup,
  candidates: readonly OpenAtCandidate[],
): OpenAtTarget[] {
  if (cloneRemoteUrl(group) === null) return [];
  const holding = new Set(group.checkouts.map((checkout) => checkout.location.machineId));
  return candidates
    .filter(
      (candidate) =>
        candidate.isRunning &&
        speaksProjectPlacement(candidate.protocol) &&
        !holding.has(candidate.machineId),
    )
    .map(({ machineId, name }) => ({ machineId, name }));
}

export function openAtTitle(projectName: string, computer: string): string {
  return `Open ${projectName} at ${computer}`;
}

export function suggestCloneDirRequest(remoteUrl: string): SuggestCloneDirRequest {
  return { type: 'suggest_clone_dir', remote_url: remoteUrl };
}

export function cloneProjectRequest(
  requestId: string,
  remoteUrl: string,
  destDir: string,
): CloneProjectRequest {
  return {
    type: 'clone_project',
    request_id: requestId,
    remote_url: remoteUrl,
    dest_dir: destDir.trim(),
  };
}

export function cancelCloneRequest(requestId: string): CancelCloneRequest {
  return { type: 'cancel_clone', request_id: requestId };
}

/** The line the dialog shows for each phase of a clone. */
export function clonePhaseText(phase: ClonePhase): string {
  switch (phase) {
    case 'connecting':
      return 'Connecting…';
    case 'receiving':
      return 'Receiving objects…';
    case 'resolving':
      return 'Resolving deltas…';
    case 'checkout':
      return 'Checking out…';
  }
}

/** A clone the daemon refused, or that could not run, with its error code. */
export class CloneProjectError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'CloneProjectError';
  }
}

/** The older daemon's answer to a C5 request it does not know. */
function isUnknownRequest(code: string, message: string): boolean {
  return (
    code === 'PARSE_ERROR' &&
    (message.startsWith('unknown variant `clone_project`') ||
      message.startsWith('unknown variant `suggest_clone_dir`'))
  );
}

/**
 * The inline error the dialog shows for a failed clone (contract C5's codes), or null for one the
 * person cancelled, which closes the dialog without a word.
 */
export function cloneErrorMessage(code: string, message: string, computer: string): string | null {
  if (isUnknownRequest(code, message)) {
    return `${computer}'s daemon can't open projects yet. Update PurePoint there.`;
  }
  switch (code) {
    case 'AUTH_FAILED':
      return `${computer} couldn't sign in to the remote. Check its git credentials. ${message}`;
    case 'HOST_KEY':
      return `${computer} doesn't trust the remote's host key yet. ${message}`;
    case 'DEST_EXISTS':
      return "That folder already exists and isn't empty. Choose another folder.";
    case 'NO_SPACE':
      return `${computer} is out of disk space. ${message}`;
    case 'NETWORK':
      // Also a remote that answers but is not a git repository (C5).
      return `${computer} couldn't reach the remote, or it isn't a git repository. ${message}`;
    case 'INVALID_REMOTE':
      return `${computer} can't clone that remote URL. ${message}`;
    case 'INVALID_ARGUMENT':
      return `${computer} couldn't start the clone. Check the folder. ${message}`;
    case 'CANCELLED':
      return null;
    default:
      return message;
  }
}

// MARK: - The dialog's state machine

/** How far a running clone has got: its phase, and a percent once git reports one. */
export interface CloneProgressState {
  readonly phase: ClonePhase;
  readonly percent: number | null;
}

export type OpenAtState =
  /** Choosing the folder; `error` is the last failure, shown inline. */
  | { readonly kind: 'editing'; readonly destDir: string; readonly error: string | null }
  | {
      readonly kind: 'cloning';
      readonly destDir: string;
      readonly requestId: string;
      readonly progress: CloneProgressState | null;
    }
  /**
   * Cancel was sent and the daemon said Ok (C5 Rev 2.1). The dialog stays until the clone's own
   * stream ends: CANCELLED closes it silently, and a clone that finished first keeps its result.
   */
  | { readonly kind: 'cancelling'; readonly destDir: string; readonly requestId: string }
  | { readonly kind: 'closed' };

export type OpenAtEvent =
  /** The daemon's suggested folder arrived; it fills the field only while the person left it empty. */
  | { readonly kind: 'suggested'; readonly path: string }
  | { readonly kind: 'destChanged'; readonly destDir: string }
  | { readonly kind: 'started'; readonly requestId: string }
  | { readonly kind: 'progress'; readonly phase: ClonePhase; readonly percent: number | null }
  | { readonly kind: 'failed'; readonly message: string | null }
  | { readonly kind: 'cancelRequested' }
  | { readonly kind: 'finished' };

export const INITIAL_OPEN_AT_STATE: OpenAtState = { kind: 'editing', destDir: '', error: null };

export function openAtReducer(state: OpenAtState, event: OpenAtEvent): OpenAtState {
  switch (event.kind) {
    case 'suggested':
      return state.kind === 'editing' && state.destDir === ''
        ? { ...state, destDir: event.path }
        : state;
    case 'destChanged':
      return state.kind === 'editing' ? { ...state, destDir: event.destDir } : state;
    case 'started':
      return state.kind === 'editing'
        ? { kind: 'cloning', destDir: state.destDir, requestId: event.requestId, progress: null }
        : state;
    case 'progress':
      return state.kind === 'cloning'
        ? { ...state, progress: { phase: event.phase, percent: event.percent } }
        : state;
    case 'failed':
      if (state.kind === 'closed') return state;
      // A cancelled clone (null message) closes; any other failure returns to the form.
      if (event.message === null || state.kind === 'cancelling') return { kind: 'closed' };
      return { kind: 'editing', destDir: state.destDir, error: event.message };
    case 'cancelRequested':
      return state.kind === 'cloning'
        ? { kind: 'cancelling', destDir: state.destDir, requestId: state.requestId }
        : { kind: 'closed' };
    case 'finished':
      return { kind: 'closed' };
  }
}

/** Open is offered once there is a folder, and only while choosing one. */
export function canOpen(state: OpenAtState): boolean {
  return state.kind === 'editing' && state.destDir.trim() !== '';
}
