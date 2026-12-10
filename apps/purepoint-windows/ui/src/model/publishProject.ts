// Port of apps/purepoint-macos/purepoint-macos/Models/PublishProjectModel.swift (MESH-PROJ.3).
//
// Publish… on a project with no remote (D-H16): add a remote and push its current branch, so the
// checkout gets a project ID and joins its project (contract C4). The form's state, validation,
// request and error wording live here; PublishProjectSheet only draws them.

import type { PublishProjectRequest } from '../services/subscriptions.ts';
import type { ProjectSnapshot } from './sidebarItem.ts';

/** The remote a publish adds when the form leaves its name as is. */
export const DEFAULT_REMOTE_NAME = 'origin';

/**
 * Whether Publish… applies: the checkout's daemon reported its identity (so it is a repository
 * that daemon reads) and that identity has no remote. An older daemon reports no identity, and its
 * checkouts are never offered Publish….
 */
export function isUnpublished(project: Pick<ProjectSnapshot, 'identity'>): boolean {
  return project.identity?.projectId != null && project.identity.remoteKey == null;
}

/** What the person typed. */
export interface PublishProjectForm {
  readonly remoteUrl: string;
  readonly remoteName: string;
  readonly push: boolean;
}

export const INITIAL_PUBLISH_FORM: PublishProjectForm = {
  remoteUrl: '',
  remoteName: DEFAULT_REMOTE_NAME,
  push: true,
};

/** The sheet's wording for one checkout. */
export interface PublishSheetText {
  readonly title: string;
  readonly subtitle: string;
  /** The push checkbox's label, or null when there is no branch to push (it is not shown). */
  readonly pushLabel: string | null;
}

export function publishSheetText(
  projectName: string,
  root: string,
  computer: string,
  currentBranch: string | null,
): PublishSheetText {
  const adds = `Adds a remote to ${root} on ${computer}`;
  return {
    title: `Publish ${projectName}`,
    subtitle: currentBranch === null ? `${adds}.` : `${adds} and pushes the current branch.`,
    pushLabel: currentBranch === null ? null : `Push ${currentBranch}`,
  };
}

/** Publish is offered once there is a URL, and not while a publish is in flight. */
export function canPublish(form: PublishProjectForm, inFlight: boolean): boolean {
  return !inFlight && form.remoteUrl.trim() !== '';
}

/** The remote name the request names, or null for the daemon's default (`origin`). */
export function requestedRemoteName(form: PublishProjectForm): string | null {
  const name = form.remoteName.trim();
  return name === '' || name === DEFAULT_REMOTE_NAME ? null : name;
}

/** The C4 request for `root`; it pushes only when there is a branch to push and Push is on. */
export function publishProjectRequest(
  root: string,
  form: PublishProjectForm,
  currentBranch: string | null,
): PublishProjectRequest {
  const name = requestedRemoteName(form);
  return {
    type: 'publish_project',
    project_root: root,
    remote_url: form.remoteUrl.trim(),
    ...(name === null ? {} : { remote_name: name }),
    push: currentBranch !== null && form.push,
  };
}

/** A publish the daemon refused, with its error code. */
export class PublishProjectError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'PublishProjectError';
  }
}

/** The older daemon's answer to a request it does not know. */
function isUnknownRequest(code: string, message: string): boolean {
  return code === 'PARSE_ERROR' && message.startsWith('unknown variant `publish_project`');
}

/** The inline error the sheet shows for a refusal (contract C4's codes). */
export function publishErrorMessage(
  code: string,
  message: string,
  context: { readonly remoteName: string; readonly computer: string },
): string {
  if (isUnknownRequest(code, message)) {
    return `${context.computer}'s daemon can't publish projects yet. Update PurePoint there.`;
  }
  switch (code) {
    case 'INVALID_REMOTE':
      return `Couldn't reach that remote. ${message}`;
    case 'REMOTE_EXISTS': {
      const name =
        context.remoteName.trim() === '' ? DEFAULT_REMOTE_NAME : context.remoteName.trim();
      return `This repository already has a remote named ${name}. Choose another name.`;
    }
    case 'PUSH_FAILED':
      return `The push failed. ${message}`;
    default:
      return message;
  }
}
