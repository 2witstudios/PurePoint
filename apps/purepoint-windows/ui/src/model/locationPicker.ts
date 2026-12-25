// Port of apps/purepoint-macos/purepoint-macos/Models/LocationPickerModel.swift (MESH-PROJ.5).
//
// The palette's Location (MESH-FOUNDATION): which computers a new agent or worktree can start on,
// which it starts on, and what a fetch-first failure says (contract C6). The chosen computer's
// daemon fetches the base branch from the remote before it creates the worktree, and when that
// fetch fails nothing is created: the person retries or explicitly chooses the local tip.

import {
  type CheckoutLocation,
  type ProjectGroup,
  isReachable,
  unreachableReason,
} from './projectGroup.ts';
import type { FetchFirstFlags, WorktreeFetchFailed } from '../services/subscriptions.ts';
import type { ProjectLocationsReport } from '../protocol/generated/ProjectLocationsReport.ts';

/** The stored value of this computer's checkouts (C6: a machine ID or `local`). */
export const LOCAL_LOCATION_KEY = 'local';

/** The stored value naming `location`: its machine ID, or `local` for this computer. */
export function locationKey(location: CheckoutLocation): string {
  return location.machineId ?? LOCAL_LOCATION_KEY;
}

/** The checkout a New worktree dialog (a fetch failure's Retry) creates in. */
export interface LocationOption {
  /** The checkout (`ProjectKey` id). */
  readonly key: string;
  /** Its location's stored value (a machine ID or `local`), what `lastLocation` keeps. */
  readonly locationKey: string;
  /** The location's name. */
  readonly label: string;
  /** The checkout (`ProjectKey` id) a worktree there is created in. */
  readonly checkoutId: string;
}

/**
 * One computer the palette can start work on (MESH-FOUNDATION): its checkout of the project, or
 * none yet, and then choosing it clones the project there first.
 */
export interface SpawnLocation {
  /** The stored value naming it: its machine ID, or `local` for this computer. */
  readonly id: string;
  /** The machine ID; null for this computer. */
  readonly machineId: string | null;
  readonly name: string;
  /** The checkout there (`ProjectKey` id); null when the project isn't there yet. */
  readonly checkoutId: string | null;
  /** Why it cannot be chosen now; null when it can. */
  readonly reason: string | null;
  /** A caution that leaves it enabled (a macOS-protected folder); null without one. */
  readonly warning: string | null;
}

/** The palette's Location for one project (`ProjectGroup.id`): its computers and the one chosen. */
export interface SpawnLocationChoice {
  readonly projectId: string;
  readonly options: readonly SpawnLocation[];
  readonly selectedId: string | null;
  /** The computer the palette was opened from, where whatever doesn't start at the Location stays. */
  readonly openedFromId: string | null;
  /** Whether the palette fills a tab, which only an agent on the tab's own computer can. */
  readonly fillsTab: boolean;
}

export const isSpawnLocationEnabled = (location: SpawnLocation): boolean =>
  location.reason === null;

/** What the palette's Location menu shows for `location`. */
export function spawnLocationTitle(location: SpawnLocation): string {
  const place = location.checkoutId === null ? `${location.name} (clones first)` : location.name;
  return location.reason === null ? place : `${place} — ${location.reason}`;
}

/**
 * One location per computer, this computer first, then by name: each computer holding a checkout
 * of the project (`preferred`, the checkout the palette opened from, even while it can't be used,
 * else its first that can), then each of `cloneTargets` (the computers that can clone it, `openAtTargets`).
 */
export function spawnLocations(
  group: ProjectGroup,
  cloneTargets: readonly { readonly machineId: string | null; readonly name: string }[],
  preferred: string | null = null,
): SpawnLocation[] {
  const byLocation = new Map<string, SpawnLocation>();
  for (const checkout of group.checkouts) {
    const id = locationKey(checkout.location);
    const reason = isReachable(checkout.location) ? null : unreachableReason(checkout.location);
    const isPreferred = checkout.project.projectId === preferred;
    const held = byLocation.get(id);
    if (held !== undefined && !isPreferred) {
      if (held.checkoutId === preferred || held.reason === null || reason !== null) continue;
    }
    byLocation.set(id, {
      id,
      machineId: checkout.location.machineId,
      name: checkout.location.name,
      checkoutId: checkout.project.projectId,
      reason,
      warning: null,
    });
  }
  const clones = cloneTargets
    .filter((target) => !byLocation.has(target.machineId ?? LOCAL_LOCATION_KEY))
    .map<SpawnLocation>((target) => ({
      id: target.machineId ?? LOCAL_LOCATION_KEY,
      machineId: target.machineId,
      name: target.name,
      checkoutId: null,
      reason: null,
      warning: null,
    }));
  // This computer first, then by name, across held and cloneable alike.
  return [...byLocation.values(), ...clones].sort((a, b) =>
    a.machineId === null ? -1 : b.machineId === null ? 1 : a.name.localeCompare(b.name),
  );
}

/**
 * Where a spawn starts unless the person changes it: the computer of the checkout the palette
 * opened from, even while it can't be used (its reason shows, and nothing starts until the person
 * chooses another), else the last one chosen in the project, else the first that can be used.
 */
export function defaultSpawnLocation(
  options: readonly SpawnLocation[],
  fromCheckout: string | null,
  stored: string | null,
): string | null {
  const enabled = options.filter(isSpawnLocationEnabled);
  return (
    (
      options.find((option) => option.checkoutId !== null && option.checkoutId === fromCheckout) ??
      enabled.find((option) => option.id === stored) ??
      enabled[0]
    )?.id ?? null
  );
}

/** Why nothing can start on `choice`'s chosen computer now; null when it can. */
export function blockedReason(choice: SpawnLocationChoice): string | null {
  const chosen = choice.options.find((option) => option.id === choice.selectedId);
  return chosen === undefined ? 'Choose a location first' : chosen.reason;
}

/**
 * The line under the Location for `item` (the highlighted or picked one): why it can't start
 * there, or where it goes when that isn't where the palette was opened. Null when the computer's
 * name says it all.
 */
export function locationNote(
  choice: SpawnLocationChoice,
  item: { readonly name: string; readonly startsAtLocation: boolean } | null,
): string | null {
  const opened = choice.options.find((option) => option.id === choice.openedFromId);
  if (item !== null && !item.startsAtLocation) {
    return opened === undefined || opened.id === choice.selectedId
      ? null
      : `${item.name} stays on ${opened.name}.`;
  }
  const blocked = blockedReason(choice);
  if (blocked !== null) return `${blocked}. Choose another location, or try again later.`;
  const chosen = choice.options.find((option) => option.id === choice.selectedId);
  if (chosen === undefined || opened === undefined || chosen.id === opened.id) return null;
  if (chosen.checkoutId === null) return `Clones the project on ${chosen.name}, then starts there.`;
  return choice.fillsTab
    ? `Opens in its own workspace on ${chosen.name}, not in this tab.`
    : `Starts on ${chosen.name}.`;
}

/** Ctrl+Tab: the next (or, with a negative `step`, previous) enabled computer, wrapping. */
export function cycleSpawnLocation(
  options: readonly SpawnLocation[],
  selectedId: string | null,
  step: number,
): string | null {
  const enabled = options.filter(isSpawnLocationEnabled);
  if (enabled.length === 0) return selectedId;
  const at = enabled.findIndex((option) => option.id === selectedId);
  const index = at === -1 ? (step > 0 ? -1 : 0) : at;
  const count = enabled.length;
  return enabled[(((index + step) % count) + count) % count]?.id ?? selectedId;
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
  return `This machine isn't allowed to start agents on ${name}`;
}

/** The checkout is under a folder macOS protects (TCC): agents there can stall on a prompt. */
export function tccWarning(name: string): string {
  return `This checkout on ${name} is in a folder macOS protects (Desktop, Documents, Downloads, iCloud Drive or a removable volume). Agents there may stop at a permission prompt no one can answer.`;
}

/**
 * `options` with the local daemon's `ProjectLocations` report laid over them: a computer whose C31
 * state is not `self`/`ok` is disabled with that reason, as is one whose policy doesn't grant
 * `spawn`; a TCC-protected checkout keeps its option with a warning. A computer the report doesn't
 * name is left as it was. Report keys are `local` or a member ID, which is a mesh
 * machine's ID lowercased.
 */
export function withProjectLocations(
  options: readonly SpawnLocation[],
  report: ProjectLocationsReport,
): SpawnLocation[] {
  const rows = new Map(report.locations.map((row) => [row.key.toLowerCase(), row]));
  return options.map((candidate) => {
    const row = rows.get(candidate.id.toLowerCase());
    if (row === undefined) return candidate;
    const reason =
      candidate.reason ??
      locationStateReason(row.state, candidate.name) ??
      (row.can_spawn ? null : spawnNotGrantedReason(candidate.name));
    return {
      ...candidate,
      reason,
      warning:
        row.tcc_protected === true && candidate.checkoutId !== null
          ? tccWarning(candidate.name)
          : null,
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
