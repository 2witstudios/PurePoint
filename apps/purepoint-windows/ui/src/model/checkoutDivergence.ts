// Port of apps/purepoint-macos/purepoint-macos/Models/CheckoutDivergence.swift (MESH-DIVERGE,
// contract C16).
//
// Upstream divergence per checkout. The daemon counts each main checkout's commits ahead of and
// behind its upstream from local refs only (it never fetches for this), so the numbers are as
// fresh as the last fetch, which `fetchedAtMs` dates.

import type { ProjectIdentity } from './projectGroup.ts';

/**
 * A checkout's branch against its upstream, as its daemon reports it. Absent with no upstream, a
 * detached HEAD, an unborn branch, or a daemon older than C16.
 */
export interface UpstreamStatus {
  /** The upstream ref, e.g. `origin/main`. */
  readonly upstreamRef: string;
  readonly ahead: number;
  readonly behind: number;
  /**
   * When the remote view was last fetched (`FETCH_HEAD`'s mtime), in milliseconds since 1970;
   * null when the repository has never fetched.
   */
  readonly fetchedAtMs: number | null;
}

function count(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffffffff
    ? value
    : null;
}

/**
 * The `upstream` field as the wire carries it (`upstream_ref`, `ahead`, `behind`,
 * `fetched_at_ms`), or null. Lenient like the Mac's decoder: an empty ref or a bad count reads as
 * no upstream, a bad `fetched_at_ms` as never fetched.
 */
export function upstreamFromWire(value: unknown): UpstreamStatus | null {
  if (typeof value !== 'object' || value === null) return null;
  const wire = value as Record<string, unknown>;
  const ref = wire.upstream_ref;
  const ahead = count(wire.ahead);
  const behind = count(wire.behind);
  if (typeof ref !== 'string' || ref === '' || ahead === null || behind === null) return null;
  const fetched = wire.fetched_at_ms;
  const fetchedAtMs =
    typeof fetched === 'number' && Number.isSafeInteger(fetched) && fetched >= 0 ? fetched : null;
  return { upstreamRef: ref, ahead, behind, fetchedAtMs };
}

export function isUpToDate(upstream: UpstreamStatus): boolean {
  return upstream.ahead === 0 && upstream.behind === 0;
}

/**
 * The row's note: `↑n ↓m` when either count is non-zero. A checkout whose branch is also checked
 * out at another location of its project (`showsUpToDate`) always shows its state, "Up to date"
 * included. Null when there is nothing to show.
 */
export function divergenceNote(
  upstream: UpstreamStatus | null | undefined,
  showsUpToDate: boolean,
): string | null {
  if (upstream == null) return null;
  if (!isUpToDate(upstream)) return `↑${String(upstream.ahead)} ↓${String(upstream.behind)}`;
  return showsUpToDate ? 'Up to date' : null;
}

/** "Dec 9, 2026, 12:00 AM" in the user's locale, as the Mac's abbreviated date and short time. */
export function formatFetchedAt(ms: number): string {
  return new Date(ms).toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
  });
}

/**
 * The tooltip line and accessibility phrase: the counts against the upstream ref, and how fresh
 * the remote view is ("as of" the last fetch).
 */
export function divergenceSummary(
  upstream: UpstreamStatus,
  formatDate: (ms: number) => string = formatFetchedAt,
): string {
  const state = isUpToDate(upstream)
    ? `Up to date with ${upstream.upstreamRef}`
    : `${String(upstream.ahead)} ahead, ${String(upstream.behind)} behind ${upstream.upstreamRef}`;
  const freshness =
    upstream.fetchedAtMs === null ? 'not fetched yet' : 'as of ' + formatDate(upstream.fetchedAtMs);
  return state + ', ' + freshness;
}

/**
 * The branches checked out at two or more of these checkouts: their rows always show their
 * upstream state. A detached HEAD has no branch and never counts.
 */
export function sharedBranches(
  identities: readonly (ProjectIdentity | null | undefined)[],
): Set<string> {
  const seen = new Set<string>();
  const shared = new Set<string>();
  for (const identity of identities) {
    const branch = identity?.currentBranch;
    if (branch == null || branch === '') continue;
    if (seen.has(branch)) shared.add(branch);
    else seen.add(branch);
  }
  return shared;
}
