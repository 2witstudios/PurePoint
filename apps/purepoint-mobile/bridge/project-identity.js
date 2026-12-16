// A checkout's git identity as its daemon reports it (protocol 23, MESH-PROJ.1, plan §9 C1),
// relayed to the phone in camelCase. The phone groups checkouts by `projectId` and never parses
// a remote URL itself (MESH-TREE.3). Every field is optional and checked on its own: a field the
// bridge cannot vouch for is left out, so one bad value never loses the project it came with,
// and a daemon older than 23 reports none (the phone then groups by machine and root).

const projectIdPattern = /^[pl]-[a-z2-7]{16}$/;
const headPattern = /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/;
const maxFieldBytes = 4096;

const text = (value) =>
  typeof value === "string" &&
  value.length > 0 &&
  Buffer.byteLength(value) <= maxFieldBytes &&
  !/[\x00-\x1f\x7f]/.test(value);

/** Wire name → phone name, with the check each value must pass.
 * @type {[string, string, (value: unknown) => boolean][]} */
const fields = [
  [
    "project_id",
    "projectId",
    (v) => typeof v === "string" && projectIdPattern.test(v),
  ],
  ["remote_key", "remoteKey", text],
  // The repository name in its original case (C1 Rev 2.1.2), for project titles.
  [
    "repo_name",
    "repoName",
    (v) =>
      text(v) &&
      !/[\/\\]/.test(/** @type {string} */ (v)) &&
      Buffer.byteLength(/** @type {string} */ (v)) <= 255,
  ],
  // The daemon strips credentials before it sends a URL (D-H21); the bridge forwards it as is.
  ["remote_url", "remoteUrl", text],
  ["default_branch", "defaultBranch", text],
  ["current_branch", "currentBranch", text],
  ["head", "head", (v) => typeof v === "string" && headPattern.test(v)],
  ["git_identity_error", "gitIdentityError", text],
];

/**
 * The identity fields of one inventory or `projects_changed` entry, or undefined when the
 * daemon reported none the bridge accepts.
 * @param {Record<string, unknown> | null | undefined} entry
 * @returns {Record<string, any> | undefined}
 */
export function projectIdentity(entry) {
  if (entry == null || typeof entry !== "object") return undefined;
  /** @type {Record<string, any>} */
  const identity = {};
  for (const [wire, name, valid] of fields) {
    if (valid(entry[wire]))
      identity[name] = /** @type {string} */ (entry[wire]);
  }
  const upstream = upstreamStatus(entry.upstream);
  if (upstream) identity.upstream = upstream;
  return Object.keys(identity).length > 0 ? identity : undefined;
}

const count = (v) => Number.isSafeInteger(v) && v >= 0 && v <= 0xffffffff;

/**
 * C16 `UpstreamStatus`, relayed whole or not at all: a partial ahead/behind would mislead.
 * Absent with no upstream, a detached or unborn HEAD, or a daemon that predates C16.
 * @param {any} value
 * @returns {any}
 */
export function upstreamStatus(value) {
  if (value == null || typeof value !== "object" || Array.isArray(value))
    return undefined;
  if (!text(value.upstream_ref) || Buffer.byteLength(value.upstream_ref) > 512)
    return undefined;
  if (!count(value.ahead) || !count(value.behind)) return undefined;
  const fetched = value.fetched_at_ms;
  return {
    upstreamRef: value.upstream_ref,
    ahead: value.ahead,
    behind: value.behind,
    // How fresh the remote view is (FETCH_HEAD's mtime); null when never fetched or unreadable.
    fetchedAtMs: Number.isSafeInteger(fetched) && fetched >= 0 ? fetched : null,
    // The configured upstream no longer exists (MESH-ISSUE.26); anything but true reads as false.
    gone: value.gone === true,
  };
}

/**
 * A worktree entry's owning project ID (C1 `WorktreeInventoryEntry.project_id`), or undefined.
 * @param {Record<string, unknown> | null | undefined} entry
 */
export function worktreeProjectId(entry) {
  const value = entry?.project_id;
  return typeof value === "string" && projectIdPattern.test(value)
    ? value
    : undefined;
}
