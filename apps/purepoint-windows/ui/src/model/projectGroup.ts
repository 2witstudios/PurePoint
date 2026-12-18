// Port of apps/purepoint-macos/purepoint-macos/Models/ProjectGroup.swift (MESH-PROJ.2, RF-6).
//
// Projects keyed by project ID. A project is its git remote: every checkout whose daemon reports
// the same project ID is one project, whichever computer it is on. Each checkout keeps its
// `ProjectKey` (machine, root) as the address its daemon calls use, and as the key its
// checkout-level UI state (layouts, workspaces, drafts, selection) is saved under. Only
// project-level state (order, the project row's expansion) moves to the project ID.

import type { ProjectGitIdentity } from '../protocol';
import { type UpstreamStatus, upstreamFromWire } from './upstreamStatus.ts';
import { isMachineId, lastPathComponent } from './projectKey.ts';
import type { MachineSnapshot, ProjectSnapshot } from './sidebarItem.ts';

// MARK: - Identity

/**
 * A checkout's git identity as its daemon reports it (MESH-PROJ.1). Every field is optional: a
 * daemon older than the identity fields reports none, and the checkout then groups by its legacy
 * `ProjectKey`.
 */
export interface ProjectIdentity {
  /** `p-…` from the remote key, or `l-…` for a repository with no identifying remote. */
  readonly projectId: string | null;
  /** The normalized remote, e.g. `github.com/2witstudios/purepoint`. */
  readonly remoteKey: string | null;
  /** The identifying remote's URL with credentials stripped. */
  readonly remoteUrl: string | null;
  readonly defaultBranch: string | null;
  /** Null when HEAD is detached. */
  readonly currentBranch: string | null;
  /** HEAD's full SHA. */
  readonly head: string | null;
  /** Why the identity could not be read; the checkout stays available. */
  readonly gitIdentityError: string | null;
  /**
   * The repository's name in its original case, from the remote's path (C1 Rev 2.1.2). Only set
   * when reported, so an identity without it compares equal to one from an older daemon.
   */
  readonly repoName?: string;
  /**
   * The branch against its upstream (C16). Absent with no upstream or from an older daemon; only
   * set when reported, so an identity without it compares equal to one from before C16.
   */
  readonly upstream?: UpstreamStatus;
}

/**
 * The identity fields as a report carries them: the generated `ProjectGitIdentity`, `repo_name`
 * (C1 Rev 2.1.2) and `upstream` (C16, read leniently by `upstreamFromWire`) included.
 */
export type ProjectIdentityReport = ProjectGitIdentity;

function text(value: unknown): string | null {
  return typeof value === 'string' && value !== '' ? value : null;
}

/**
 * The identity a report carries (an inventory entry, the registry push, a publish or clone
 * result), or null when its daemon reports none (older). Every field is optional-nullable.
 */
export function identityFromWire(entry: ProjectIdentityReport): ProjectIdentity | null {
  const identity: ProjectIdentity = {
    projectId: text(entry.project_id),
    remoteKey: text(entry.remote_key),
    remoteUrl: text(entry.remote_url),
    defaultBranch: text(entry.default_branch),
    currentBranch: text(entry.current_branch),
    head: text(entry.head),
    gitIdentityError: text(entry.git_identity_error),
  };
  if (!Object.values(identity).some((value) => value !== null)) return null;
  const repoName = text(entry.repo_name);
  const upstream = upstreamFromWire(entry.upstream);
  return {
    ...identity,
    ...(repoName === null ? {} : { repoName }),
    ...(upstream === null ? {} : { upstream }),
  };
}

/** Each reported root's identity, from an inventory report's project entries. */
export function identitiesByRoot(
  entries: readonly (ProjectIdentityReport & { readonly project_root: string })[],
): Map<string, ProjectIdentity | null> {
  const identities = new Map<string, ProjectIdentity | null>();
  for (const entry of entries) {
    if (!identities.has(entry.project_root)) {
      identities.set(entry.project_root, identityFromWire(entry));
    }
  }
  return identities;
}

/**
 * The repository's name, what a project row is titled: the daemon's `repo_name` in its original
 * case (C1 Rev 2.1.2), else the (lowercased) remote key's last path component (D-H15), as an older
 * daemon reports it.
 */
export function repositoryName(identity: ProjectIdentity | null | undefined): string | null {
  if (identity?.repoName !== undefined && identity.repoName !== '') return identity.repoName;
  const name = identity?.remoteKey?.split('/').at(-1) ?? '';
  return name === '' ? null : name;
}

/**
 * The identity a checkout holds after `next` arrives (C1 Rev 2.1.2). A report that names no
 * project ID (a timed-out or failed read, or an entry without identity fields) keeps the last
 * identity that had one, so a checkout never drops out of its project for one bad read, and
 * carries the report's `gitIdentityError` (null when it has none). It drops the kept `upstream`,
 * whose ahead/behind may be stale, so no old counts show. Anything else replaces it.
 * Shared with macOS and the phone through docs/reference/fixtures/project-grouping (MESH-ISSUE.17).
 */
export function mergedIdentity(
  previous: ProjectIdentity | null,
  next: ProjectIdentity | null,
): ProjectIdentity | null {
  if ((next?.projectId ?? null) !== null || previous === null || previous.projectId === null) {
    return next;
  }
  // The kept counts may be stale (the read that failed would have refreshed them): no ↑n ↓m.
  const kept: { -readonly [K in keyof ProjectIdentity]: ProjectIdentity[K] } = {
    ...previous,
    gitIdentityError: next?.gitIdentityError ?? null,
  };
  delete kept.upstream;
  return kept;
}

/** What a checkout row is titled: its branch, or the short head when detached. */
export function branchTitle(identity: ProjectIdentity | null | undefined): string | null {
  if (identity?.currentBranch != null) return identity.currentBranch;
  if (identity?.head != null) return 'detached at ' + identity.head.slice(0, 7);
  return null;
}

// MARK: - Location

export type CheckoutHealth =
  | { readonly kind: 'online' }
  | { readonly kind: 'connecting' }
  | { readonly kind: 'offline'; readonly detail: string | null }
  | { readonly kind: 'needsAttention'; readonly detail: string }
  /** The user disconnected it: its last-known checkouts stay, greyed, with a Connect action. */
  | { readonly kind: 'disconnected' }
  /**
   * Reachable over SSH but not answering for its checkouts: "Daemon stopped", "Needs update", or
   * "Not connected yet" (shown from its last snapshot since launch).
   */
  | { readonly kind: 'unavailable'; readonly reason: string };

/** Where a checkout lives and runs. "Local" is the computer you are looking from (D-H12). */
export interface CheckoutLocation {
  /** Null for this computer. */
  readonly machineId: string | null;
  /** The computer's name; for this computer, its own name (the badge still says "Local"). */
  readonly name: string;
  readonly health: CheckoutHealth;
  /**
   * The computer's color, an index into the `--pp-computer-N` tokens: its name's place among
   * every computer's (`computerHues`), so each device colors a computer the same. Set by the tree.
   */
  readonly hue?: number;
}

/**
 * Each computer's hue by its lowercased name: its place among the names, case ignored, so up to
 * eight computers never share a color.
 */
export function computerHues(names: readonly string[]): ReadonlyMap<string, number> {
  const sorted = [...new Set(names.map((name) => name.toLowerCase()))].sort();
  return new Map(sorted.map((name, index) => [name, index]));
}

export const ONLINE: CheckoutHealth = { kind: 'online' };

/** This computer's checkouts; `health` is its daemon's, from the live connection to it. */
export function localLocation(name: string, health: CheckoutHealth = ONLINE): CheckoutLocation {
  return { machineId: null, name, health };
}

/** The local daemon connection's states, as the backend's `daemon-state` reports them. */
export interface LocalDaemonConnection {
  readonly state: 'idle' | 'starting' | 'connected' | 'incompatible' | 'failed';
}

/**
 * This computer's daemon as the Local checkouts show it, after the connection reports `next`:
 * online while it is connected, "Daemon stopped" when it could not be started or was lost
 * mid-session (stopped, crashed) until it is back, "Needs update" when it is outdated. Idle and
 * starting keep what was shown, so the launch shows online until the start fails.
 */
export function nextLocalDaemonHealth(
  current: CheckoutHealth,
  next: LocalDaemonConnection,
): CheckoutHealth {
  switch (next.state) {
    case 'connected':
      return current.kind === 'online' ? current : ONLINE;
    case 'failed':
      return { kind: 'unavailable', reason: 'Daemon stopped' };
    case 'incompatible':
      return { kind: 'unavailable', reason: 'Needs update' };
    case 'idle':
    case 'starting':
      return current;
  }
}

export function isLocalLocation(location: CheckoutLocation): boolean {
  return location.machineId === null;
}

/** The trailing badge: `Local` here, the computer's name elsewhere. */
export function locationBadge(location: CheckoutLocation): string {
  return isLocalLocation(location) ? 'Local' : location.name;
}

export function isReachable(location: CheckoutLocation | null | undefined): boolean {
  return location == null || location.health.kind === 'online';
}

/** Why actions that need this checkout's daemon are unavailable, or null when they are not. */
export function unreachableReason(location: CheckoutLocation | null | undefined): string | null {
  if (location == null) return null;
  const { health, name } = location;
  switch (health.kind) {
    case 'online':
      return null;
    case 'connecting':
      return `${name} is connecting`;
    case 'offline':
      return `${name} is offline` + (health.detail === null ? '' : ': ' + health.detail);
    case 'needsAttention':
      return `${name} needs attention: ${health.detail}`;
    case 'disconnected':
      return `${name}: Disconnected`;
    case 'unavailable':
      return `${name}: ${health.reason}`;
  }
}

function compareNames(a: string, b: string): number {
  return a.localeCompare(b, undefined, { numeric: true, sensitivity: 'base' });
}

export function locationsEqual(a: CheckoutLocation, b: CheckoutLocation): boolean {
  return a.machineId === b.machineId && a.name === b.name;
}

/** Local first, then by computer name (D-H19). Negative when `a` comes first. */
export function compareLocations(a: CheckoutLocation, b: CheckoutLocation): number {
  if (isLocalLocation(a) !== isLocalLocation(b)) return isLocalLocation(a) ? -1 : 1;
  const byName = compareNames(a.name, b.name);
  if (byName !== 0) return byName;
  return (a.machineId ?? '').localeCompare(b.machineId ?? '');
}

/** A machine's checkouts as its connection stands now. */
export function machineLocation(machine: MachineSnapshot): CheckoutLocation {
  if (machine.isLocal === true) return localLocation(machine.name, machine.localHealth);
  return { machineId: machine.id, name: machine.name, health: machineHealth(machine) };
}

/**
 * Each state its own reason. Rows seeded from the last snapshot read "Not connected yet" until
 * the computer's first live inventory, whatever the link is doing meanwhile; a stopped or
 * outdated daemon and a user disconnect keep their own reasons.
 */
function machineHealth(machine: MachineSnapshot): CheckoutHealth {
  const { state } = machine;
  if (state.kind === 'connected' && state.daemon.kind === 'stopped') {
    return { kind: 'unavailable', reason: 'Daemon stopped' };
  }
  if (state.kind === 'connected' && state.daemon.kind === 'incompatible') {
    return { kind: 'unavailable', reason: 'Needs update' };
  }
  if (state.kind === 'disconnected') return { kind: 'disconnected' };
  if (machine.showsSnapshot === true) return { kind: 'unavailable', reason: 'Not connected yet' };
  switch (state.kind) {
    case 'connected':
      return ONLINE;
    case 'connecting':
      return { kind: 'connecting' };
    case 'offline':
      return state.waitingForNetwork === true
        ? { kind: 'connecting' }
        : { kind: 'offline', detail: state.summary ?? state.reason };
  }
}

// MARK: - Location filter

/** The sidebar header's location filter (D-H18): every location, this computer, or one other. */
export type SidebarLocationFilter =
  | { readonly kind: 'all' }
  | { readonly kind: 'local' }
  | { readonly kind: 'machine'; readonly id: string };

export const ALL_LOCATIONS: SidebarLocationFilter = { kind: 'all' };

/** A saved or chosen filter: an SSH machine's UUID or a mesh computer's member ID (C41). */
export function parseLocationFilter(raw: string | null | undefined): SidebarLocationFilter {
  if (raw === 'local') return { kind: 'local' };
  if (raw != null && isMachineId(raw)) return { kind: 'machine', id: raw.toLowerCase() };
  return ALL_LOCATIONS;
}

export function locationFilterRaw(filter: SidebarLocationFilter): string {
  switch (filter.kind) {
    case 'all':
      return 'all';
    case 'local':
      return 'local';
    case 'machine':
      return filter.id.toLowerCase();
  }
}

export function filterIncludes(filter: SidebarLocationFilter, location: CheckoutLocation): boolean {
  switch (filter.kind) {
    case 'all':
      return true;
    case 'local':
      return isLocalLocation(location);
    case 'machine':
      return location.machineId?.toLowerCase() === filter.id.toLowerCase();
  }
}

/**
 * The filter as it applies to the computers that exist: one naming a computer that was removed
 * shows everything rather than an empty tree.
 */
export function resolvedLocationFilter(
  filter: SidebarLocationFilter,
  machineIds: readonly string[],
): SidebarLocationFilter {
  // With no other computer there is only one location: the menu is hidden, so a stored Local
  // filter must not keep narrowing the tree (or stop its open/closed state being saved).
  if (machineIds.length === 0) return ALL_LOCATIONS;
  if (
    filter.kind === 'machine' &&
    !machineIds.some((id) => id.toLowerCase() === filter.id.toLowerCase())
  ) {
    return ALL_LOCATIONS;
  }
  return filter;
}

// MARK: - Groups

/** One checkout of a project: a registered root on one computer, with its worktrees. */
export interface ProjectCheckout {
  readonly project: ProjectSnapshot;
  readonly location: CheckoutLocation;
}

/**
 * One project: every checkout reporting the same project ID (or, from an older daemon, the one
 * checkout its legacy key names).
 */
export interface ProjectGroup {
  /** The project ID, or the legacy `ProjectKey` id when its daemon reports no identity. */
  readonly id: string;
  readonly name: string;
  readonly remoteKey: string | null;
  /** Main checkouts, Local first, then by computer name. */
  readonly checkouts: readonly ProjectCheckout[];
}

export const LOCAL_ONLY_PREFIX = 'l-';

/** The key a checkout groups by: its project ID, else its legacy key (older daemons). */
export function groupKey(project: Pick<ProjectSnapshot, 'projectId' | 'identity'>): string {
  return project.identity?.projectId ?? project.projectId;
}

/**
 * The checkout that speaks for the project when the project row itself is chosen: the first
 * reachable one, Local first.
 */
export function groupPrimary(group: ProjectGroup): ProjectSnapshot | null {
  return (
    (group.checkouts.find((checkout) => isReachable(checkout.location)) ?? group.checkouts[0])
      ?.project ?? null
  );
}

/** A repository with no identifying remote (D-H16). */
export function groupIsLocalOnly(group: ProjectGroup): boolean {
  return group.remoteKey === null && group.id.startsWith(LOCAL_ONLY_PREFIX);
}

/** The keys this project's rows and order were saved under before projects had IDs. */
export function groupLegacyKeys(group: ProjectGroup): string[] {
  return group.checkouts.map((checkout) => checkout.project.projectId);
}

/**
 * Every checkout grouped into projects. Groups are in `order` (project IDs, or legacy keys saved
 * before the migration); groups `order` does not list follow in the order their first checkout
 * was given. Checkouts are Local first, then by computer name.
 */
export function groupProjects(
  checkouts: readonly ProjectCheckout[],
  order: readonly string[] = [],
): ProjectGroup[] {
  const byKey = new Map<string, ProjectCheckout[]>();
  for (const checkout of checkouts) {
    const key = groupKey(checkout.project);
    const members = byKey.get(key) ?? [];
    members.push(checkout);
    byKey.set(key, members);
  }
  const groups = [...byKey].map(([id, members]): ProjectGroup => {
    const sorted = members
      .map((checkout, offset) => ({ checkout, offset }))
      .sort((a, b) => {
        if (!locationsEqual(a.checkout.location, b.checkout.location)) {
          return compareLocations(a.checkout.location, b.checkout.location);
        }
        return a.offset - b.offset;
      })
      .map(({ checkout }) => checkout);
    // Titled by whichever checkout reports `repo_name` (C1 Rev 2.1.2), so an older daemon's
    // checkout listed first does not lowercase the title.
    const remotes = sorted
      .map((checkout) => checkout.project.identity)
      .filter((candidate) => candidate?.remoteKey != null);
    const identity = remotes.find((candidate) => (candidate?.repoName ?? '') !== '') ?? remotes[0];
    const first = sorted[0]?.project;
    return {
      id,
      name:
        repositoryName(identity) ??
        (first === undefined ? id : lastPathComponent(first.projectRoot)),
      remoteKey: identity?.remoteKey ?? null,
      checkouts: sorted,
    };
  });
  return sortedGroups(groups, order);
}

/**
 * `groups` in `order`. A group's place is the earliest of its project ID and the legacy keys of
 * its checkouts, so an order saved before the migration still applies.
 */
export function sortedGroups(
  groups: readonly ProjectGroup[],
  order: readonly string[],
): ProjectGroup[] {
  const rank = new Map<string, number>();
  order.forEach((key, index) => {
    if (!rank.has(key)) rank.set(key, index);
  });
  const place = (group: ProjectGroup) =>
    Math.min(...[group.id, ...groupLegacyKeys(group)].map((key) => rank.get(key) ?? Infinity));
  return groups
    .map((group, offset) => ({ group, offset, place: place(group) }))
    .sort((a, b) => (a.place !== b.place ? a.place - b.place : a.offset - b.offset))
    .map(({ group }) => group);
}

/** The groups a location filter keeps, each with only its checkouts at that location. */
export function filteredGroups(
  groups: readonly ProjectGroup[],
  filter: SidebarLocationFilter,
): ProjectGroup[] {
  if (filter.kind === 'all') return [...groups];
  return groups.flatMap((group) => {
    const kept = group.checkouts.filter((checkout) => filterIncludes(filter, checkout.location));
    return kept.length === 0 ? [] : [{ ...group, checkouts: kept }];
  });
}

// MARK: - Order

/**
 * The order after moving `groupId` to `index` among `groups` (as shown, unfiltered), written in
 * project IDs; null when nothing moves. Keys of projects not on screen now (a computer that is
 * offline) keep their place after the ones shown, so they return where they were.
 */
export function movingGroup(
  order: readonly string[],
  groupId: string,
  index: number,
  groups: readonly ProjectGroup[],
): string[] | null {
  const ids = groups.map((group) => group.id);
  const from = ids.indexOf(groupId);
  if (from === -1) return null;
  const next = [...ids];
  next.splice(from, 1);
  const to = Math.min(Math.max(index, 0), next.length);
  if (to === from) return null;
  next.splice(to, 0, groupId);
  return mergedOrder(next, order, groups);
}

/**
 * `shown` (the projects on screen, in their new order) written into `saved`: each shown project
 * takes the next slot a shown project held, so the keys of projects not on screen now (a computer
 * that is offline) keep their places. Shown projects `saved` never held go after it, in order.
 */
export function mergedOrder(
  shown: readonly string[],
  saved: readonly string[],
  groups: readonly ProjectGroup[],
): string[] {
  const owner = new Map<string, string>();
  for (const group of groups) {
    for (const key of [group.id, ...groupLegacyKeys(group)]) owner.set(key, group.id);
  }
  const slotted = new Set<string>();
  const result: string[] = [];
  let placed = 0;
  for (const key of saved) {
    const id = owner.get(key);
    if (id === undefined) {
      result.push(key);
      continue;
    }
    // A project saved under its ID and a legacy key holds one slot.
    if (slotted.has(id) || placed >= shown.length) continue;
    slotted.add(id);
    result.push(shown[placed] as string);
    placed += 1;
  }
  return [...result, ...shown.slice(placed)];
}

/** Where a project lands: just before the project `before` (null: the end). */
export interface ProjectPlacement {
  readonly before: string | null;
}

/**
 * Move Up (`step` -1) or Down (+1) among the projects `shown` (as the location filter leaves them),
 * past the neighbour there, as a placement in the full order `all`: up lands before the shown
 * neighbour; down lands before whatever follows that neighbour in the full order. Projects the
 * filter hides keep their places. Null when there is no neighbour that way.
 */
export function stepTarget(
  groupId: string,
  step: number,
  shown: readonly string[],
  all: readonly string[],
): ProjectPlacement | null {
  const index = shown.indexOf(groupId);
  const neighbour = index === -1 ? undefined : shown[index + step];
  if (neighbour === undefined) return null;
  if (step < 0) return { before: neighbour };
  const others = all.filter((id) => id !== groupId);
  const at = others.indexOf(neighbour);
  if (at === -1) return null;
  return { before: others[at + 1] ?? null };
}

/**
 * The index a drop that lands just before `target` (null: the end) gives `groupId` among all of
 * `groups` — so a drop made while the location filter hides some projects keeps the hidden ones
 * where they were.
 */
export function groupIndexBefore(
  groups: readonly ProjectGroup[],
  groupId: string,
  target: string | null,
): number {
  const others = groups.map((group) => group.id).filter((id) => id !== groupId);
  const index = target === null ? -1 : others.indexOf(target);
  return index === -1 ? others.length : index;
}

// MARK: - Expansion migration

/** One row in the new tree with the keys it was saved under before. */
export interface ExpansionMigrationRow {
  readonly rowKey: string;
  readonly legacyRowKeys: readonly string[];
}

/** How one applied (row, closed legacy key) pair is recorded. */
export function appliedMigration(rowKey: string, legacyKey: string): string {
  return `${rowKey}\u001f${legacyKey}`;
}

/**
 * Carries the rows the user closed in the machine-first tree over to the project-first one. A
 * project row closed under its machine closes its project; a worktree row closed under its project
 * stays closed under its checkout. Each closed legacy key applies to each of its new rows once,
 * including a checkout that joins its project later: after that the user's own choice stands. Only
 * closed legacy keys are tracked, so the bookkeeping never outgrows the legacy set. Running it again
 * with its own output changes nothing.
 */
export function migrateExpansion(
  rows: readonly ExpansionMigrationRow[],
  legacyClosed: ReadonlySet<string>,
  alreadyMigrated: ReadonlySet<string>,
): { closed: Set<string>; migrated: Set<string> } {
  const closed = new Set<string>();
  const migrated = new Set<string>();
  for (const row of rows) {
    for (const legacy of row.legacyRowKeys) {
      if (!legacyClosed.has(legacy)) continue;
      const pair = appliedMigration(row.rowKey, legacy);
      if (alreadyMigrated.has(pair)) continue;
      migrated.add(pair);
      closed.add(row.rowKey);
    }
  }
  return { closed, migrated };
}
