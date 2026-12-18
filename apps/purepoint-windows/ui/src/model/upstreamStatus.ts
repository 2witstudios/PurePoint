// Port of apps/purepoint-macos/purepoint-macos/Models/UpstreamStatus.swift (contract C16).
//
// A checkout's upstream as its daemon reports it on the identity.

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
  /**
   * The configured upstream no longer exists (its remote-tracking ref is gone, e.g. the branch was
   * deleted and pruned): the counts are 0 and mean nothing (MESH-ISSUE.26). False when the wire
   * omits it.
   */
  readonly gone: boolean;
}

function count(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffffffff
    ? value
    : null;
}

/**
 * The `upstream` field as the wire carries it (`upstream_ref`, `ahead`, `behind`,
 * `fetched_at_ms`, `gone`), or null. Lenient like the Mac's decoder: an empty ref or a bad count
 * reads as no upstream, a bad `fetched_at_ms` as never fetched, anything but `true` in `gone` as
 * not gone.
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
  return { upstreamRef: ref, ahead, behind, fetchedAtMs, gone: wire.gone === true };
}
