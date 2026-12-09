// Port of apps/purepoint-macos/purepoint-macos/Models/LocationPickerModel.swift (MESH-PROJ.5).
//
// New worktree in a project with checkouts at several locations: which locations the picker
// offers, which it starts on, and what a fetch-first failure says (contract C6). The chosen
// computer's daemon fetches the base branch from the remote before it creates the worktree, and
// when that fetch fails nothing is created: the person retries or explicitly chooses the local tip.

import {
  type CheckoutLocation,
  type ProjectCheckout,
  type ProjectGroup,
  compareLocations,
  isReachable,
  unreachableReason,
} from './projectGroup.ts';
import type { FetchFirstFlags, WorktreeFetchFailed } from '../services/subscriptions.ts';

/** The stored value of this computer's checkouts (C6: a machine ID or `local`). */
export const LOCAL_LOCATION_KEY = 'local';

/** C6's per-client key for the picker's default in project `projectId`. */
export function lastLocationKey(projectId: string): string {
  return `lastLocation.${projectId}`;
}

/** The stored value naming `location`: its machine ID, or `local` for this computer. */
export function locationKey(location: CheckoutLocation): string {
  return location.machineId ?? LOCAL_LOCATION_KEY;
}

/** One location the picker offers: a checkout of the project, and why it cannot be used now. */
export interface LocationOption {
  readonly key: string;
  readonly label: string;
  /** The checkout (`ProjectKey` id) a worktree there is created in. */
  readonly checkoutId: string;
  readonly isEnabled: boolean;
  /** Why the location is disabled; null when it is enabled. */
  readonly reason: string | null;
}

function option(checkout: ProjectCheckout): LocationOption {
  const reason = unreachableReason(checkout.location);
  return {
    key: locationKey(checkout.location),
    label: checkout.location.name,
    checkoutId: checkout.project.projectId,
    isEnabled: isReachable(checkout.location),
    reason,
  };
}

/** One option per checkout of `group`, Local first, then by computer name (D-H19). */
export function locationOptions(group: ProjectGroup): LocationOption[] {
  return [...group.checkouts].sort((a, b) => compareLocations(a.location, b.location)).map(option);
}

/** The picker shows only when the project has more than one checkout to choose between. */
export function showsLocationPicker(group: ProjectGroup): boolean {
  return group.checkouts.length > 1;
}

/**
 * Where the picker starts: the location last chosen in this project while it still has a
 * reachable checkout, else the checkout the project row was pinned to, else the first reachable
 * one. Null when no location is reachable.
 */
export function defaultLocation(
  options: readonly LocationOption[],
  stored: string | null,
  pinnedCheckoutId: string | null,
): LocationOption | null {
  const enabled = options.filter((candidate) => candidate.isEnabled);
  return (
    enabled.find((candidate) => stored !== null && candidate.key === stored) ??
    enabled.find(
      (candidate) => pinnedCheckoutId !== null && candidate.checkoutId === pinnedCheckoutId,
    ) ??
    enabled[0] ??
    null
  );
}

/**
 * The C6 flags for a worktree in a checkout (Rev 2.1). With an identifying remote the daemon
 * fetches the base first; a project without one creates worktrees as before. The explicit "Use
 * local <base>" choice sends `allow_local_base` alone: it means "create from the local tip, do
 * not fetch" and overrides `fetch_base`, which is left out. Flags that are false are left out.
 */
export function fetchFirstFlags(
  remoteKey: string | null,
  allowLocalBase: boolean,
): FetchFirstFlags {
  if (remoteKey === null) return {};
  return allowLocalBase ? { allow_local_base: true } : { fetch_base: true };
}

/** `request` with `flags` added, each only when true. */
export function withFetchFirstFlags<T extends object>(
  request: T,
  flags: FetchFirstFlags,
): T & FetchFirstFlags {
  return {
    ...request,
    ...(flags.fetch_base === true ? { fetch_base: true } : {}),
    ...(flags.allow_local_base === true ? { allow_local_base: true } : {}),
  };
}

/** What the dialog says when the chosen computer could not fetch the base branch. */
export function fetchFailureMessage(failure: WorktreeFetchFailed, computer: string): string {
  return `Couldn't fetch ${failure.base} from the remote on ${computer}. ${failure.reason}`;
}

/** The explicit "use the stale local tip" choice; null when the daemon reported no local tip. */
export function localBaseChoiceLabel(failure: WorktreeFetchFailed): string | null {
  return failure.local_tip === null
    ? null
    : `Use local ${failure.base} at ${failure.local_tip.slice(0, 7)}`;
}

/** What creating a worktree with fetch-first came to. */
export type NewWorktreeOutcome =
  | { readonly kind: 'created'; readonly worktreeId: string | null }
  | { readonly kind: 'fetchFailed'; readonly failure: WorktreeFetchFailed }
  | { readonly kind: 'error'; readonly message: string };
