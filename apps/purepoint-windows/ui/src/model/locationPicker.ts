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
import type { ProjectLocationsReport } from '../protocol/generated/ProjectLocationsReport.ts';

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

/**
 * One place the picker offers: a checkout of the project, and why it cannot be used now. Options
 * are keyed by checkout, not by location, so two clones on one computer are both offered.
 */
export interface LocationOption {
  /** The checkout (`ProjectKey` id): what the picker selects. */
  readonly key: string;
  /** Its location's stored value (a machine ID or `local`), what `lastLocation` keeps. */
  readonly locationKey: string;
  /** The location's name. */
  readonly label: string;
  /** The checkout's folder, shown when its computer holds another checkout of the project. */
  readonly root: string | null;
  /** The checkout (`ProjectKey` id) a worktree there is created in. */
  readonly checkoutId: string;
  readonly isEnabled: boolean;
  /** Why the location is disabled; null when it is enabled. */
  readonly reason: string | null;
  /**
   * The checkout has a remote but its daemon is older than protocol 24, so it cannot fetch first:
   * the worktree starts from its local base, and the picker says so.
   */
  readonly baseIsLocal: boolean;
  /** A caution that leaves the option enabled (a macOS-protected folder); null without one. */
  readonly warning: string | null;
}

/**
 * Whether the daemon at a location (its machine ID, or null for this computer) speaks protocol 24
 * or later (C7); an unknown protocol does not.
 */
export type SpeaksProjectPlacement = (machineId: string | null) => boolean;

function option(
  checkout: ProjectCheckout,
  speaks: SpeaksProjectPlacement,
  sharesLocation: boolean,
): LocationOption {
  const reason = unreachableReason(checkout.location);
  return {
    key: checkout.project.projectId,
    locationKey: locationKey(checkout.location),
    label: checkout.location.name,
    root: sharesLocation ? checkout.project.projectRoot : null,
    checkoutId: checkout.project.projectId,
    isEnabled: isReachable(checkout.location),
    reason,
    baseIsLocal:
      (checkout.project.identity?.remoteKey ?? null) !== null &&
      !speaks(checkout.location.machineId),
    warning: null,
  };
}

/** One option per checkout of `group`, Local first, then by computer name (D-H19). */
export function locationOptions(
  group: ProjectGroup,
  speaksProjectPlacement: SpeaksProjectPlacement,
): LocationOption[] {
  const perLocation = new Map<string, number>();
  for (const checkout of group.checkouts) {
    const key = locationKey(checkout.location);
    perLocation.set(key, (perLocation.get(key) ?? 0) + 1);
  }
  return [...group.checkouts]
    .sort((a, b) => compareLocations(a.location, b.location))
    .map((checkout) =>
      option(
        checkout,
        speaksProjectPlacement,
        (perLocation.get(locationKey(checkout.location)) ?? 0) > 1,
      ),
    );
}

/** The picker shows only when the project has more than one checkout to choose between. */
export function showsLocationPicker(group: ProjectGroup): boolean {
  return group.checkouts.length > 1;
}

/**
 * Where the picker starts: the location last chosen in this project while it still has a
 * reachable checkout (the pinned checkout when it is there, else that location's first), else the
 * checkout the project row was pinned to, else the first reachable one. Null when no location is
 * reachable.
 */
export function defaultLocation(
  options: readonly LocationOption[],
  stored: string | null,
  pinnedCheckoutId: string | null,
): LocationOption | null {
  const enabled = options.filter((candidate) => candidate.isEnabled);
  const pinned =
    pinnedCheckoutId === null
      ? undefined
      : enabled.find((candidate) => candidate.checkoutId === pinnedCheckoutId);
  // At the stored location, the pinned checkout when it is there, else that location's first.
  const there = enabled.filter((candidate) => stored !== null && candidate.locationKey === stored);
  return (
    there.find((candidate) => candidate === pinned) ?? there[0] ?? pinned ?? enabled[0] ?? null
  );
}

/**
 * The C6 flags for a worktree in a checkout (Rev 2.1). With an identifying remote, on a daemon
 * that speaks protocol 24 (C7), the daemon fetches the base first. A project without a remote, or
 * a daemon below 24 (which would parse `fetch_base` and ignore it), creates worktrees as before,
 * from the local base, and the picker says so. The explicit "Use local <base>" choice sends
 * `allow_local_base` alone: it means "create from the local tip, do not fetch" and overrides
 * `fetch_base`, which is left out. Flags that are false are left out.
 */
export function fetchFirstFlags(
  remoteKey: string | null,
  speaksProjectPlacement: boolean,
  allowLocalBase: boolean,
): FetchFirstFlags {
  if (remoteKey === null || !speaksProjectPlacement) return {};
  return allowLocalBase ? { allow_local_base: true } : { fetch_base: true };
}

/** A full commit ID (SHA-1 or SHA-256, lowercase hex), the only form `base_commit` takes. */
export function isFullCommit(text: string): boolean {
  return (text.length === 40 || text.length === 64) && /^[0-9a-f]+$/.test(text);
}

/**
 * The flags for a new top-level worktree in a checkout on a mesh computer (MESH-BRIDGE R2): its
 * daemon takes the app's connection as a peer, which must name the exact commit the worktree
 * starts at, and with one nothing is fetched by branch, so `pinned` replaces the C6 flags.
 * Elsewhere (`pinned` null) the C6 flags stand.
 */
export function newWorktreeFlags(
  pinned: string | null,
  fetchFirst: FetchFirstFlags,
): FetchFirstFlags {
  return pinned === null ? fetchFirst : { base_commit: pinned };
}

/** `request` with `flags` added, each only when set. */
export function withFetchFirstFlags<T extends object>(
  request: T,
  flags: FetchFirstFlags,
): T & FetchFirstFlags {
  return {
    ...request,
    ...(flags.fetch_base === true ? { fetch_base: true } : {}),
    ...(flags.allow_local_base === true ? { allow_local_base: true } : {}),
    ...(flags.base_commit != null ? { base_commit: flags.base_commit } : {}),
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

/**
 * Why `ProjectLocations` (MESH-PLACE) says a location can't be used, by its C31 state; null for
 * `self` and `ok`.
 */
export function locationStateReason(state: string, name: string): string | null {
  switch (state) {
    case 'self':
    case 'ok':
      return null;
    case 'unreachable':
      return `Can't reach ${name}`;
    case 'timeout':
      return `${name} didn't answer in time`;
    case 'not_granted':
      return `Not allowed on ${name}`;
    case 'revoked':
      return `${name} was removed from the mesh`;
    case 'identity':
      return `${name} answered with the wrong identity`;
    case 'version':
      return `${name} runs an older PurePoint`;
    case 'expired':
      return `${name}'s certificate expired`;
    default:
      return `${name} reported an error`;
  }
}

/** A location whose policy doesn't grant this computer `spawn` there. */
export function spawnNotGrantedReason(name: string): string {
  return `This computer isn't allowed to start agents on ${name}`;
}

/** The checkout is under a folder macOS protects (TCC): agents there can stall on a prompt. */
export function tccWarning(name: string): string {
  return `This checkout on ${name} is in a folder macOS protects (Desktop, Documents, Downloads, iCloud Drive or a removable volume). Agents there may stop at a permission prompt no one can answer.`;
}

/**
 * `options` with the local daemon's `ProjectLocations` report laid over them: a location whose C31
 * state is not `self`/`ok` is disabled with that reason; for an agent (`forSpawn`), one where the
 * policy doesn't grant `spawn` is too; a TCC-protected checkout keeps its option with a warning.
 * A location the report doesn't name (an SSH computer) is left as it was. Report keys are
 * `local` or a member ID, which is a mesh machine's ID lowercased.
 */
export function withProjectLocations(
  options: readonly LocationOption[],
  report: ProjectLocationsReport,
  forSpawn: boolean,
): LocationOption[] {
  const rows = new Map(report.locations.map((row) => [row.key.toLowerCase(), row]));
  return options.map((candidate) => {
    const row = rows.get(candidate.locationKey.toLowerCase());
    if (row === undefined) return candidate;
    const reason =
      candidate.reason ??
      locationStateReason(row.state, candidate.label) ??
      (forSpawn && !row.can_spawn ? spawnNotGrantedReason(candidate.label) : null);
    return {
      ...candidate,
      isEnabled: reason === null,
      reason,
      warning: row.tcc_protected === true ? tccWarning(candidate.label) : null,
    };
  });
}

/** What creating a worktree with fetch-first came to. */
export type NewWorktreeOutcome =
  | { readonly kind: 'created'; readonly worktreeId: string | null }
  | { readonly kind: 'fetchFailed'; readonly failure: WorktreeFetchFailed }
  | { readonly kind: 'error'; readonly message: string; readonly code?: string };

/**
 * What a refused launch at `computer` says (MESH-BRIDGE codes): readable text for the codes a
 * new worktree can meet, else the daemon's own message.
 */
export function launchErrorMessage(
  code: string | undefined,
  message: string,
  computer: string,
): string {
  switch (code) {
    case 'SOURCE_UNAVAILABLE':
      return `${computer} couldn't get the starting commit from the project's remote, so nothing was created. Push the branch, or choose another location.`;
    case 'PROJECT_NOT_REGISTERED':
      return `${computer} doesn't have this project open. Open it there, then try again.`;
    case 'OP_IN_PROGRESS':
      return `${computer} is still working on this request. Wait a moment, then check the sidebar.`;
    case 'OP_UNKNOWN':
      return `${computer} restarted while starting this, so it may or may not have started. Check the sidebar before trying again.`;
    case 'OP_CONFLICT':
      return `${computer} already used this request's ID for a different request. Try again.`;
    default:
      return message;
  }
}
