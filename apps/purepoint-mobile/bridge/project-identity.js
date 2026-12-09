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
  ["project_id", "projectId", (v) => typeof v === "string" && projectIdPattern.test(v)],
  ["remote_key", "remoteKey", text],
  // The repository name in its original case (C1 Rev 2.1.2), for project titles.
  ["repo_name", "repoName", (v) => text(v) && !/[\/\\]/.test(/** @type {string} */ (v)) && Buffer.byteLength(/** @type {string} */ (v)) <= 255],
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
 * @returns {Record<string, string> | undefined}
 */
export function projectIdentity(entry) {
  if (entry == null || typeof entry !== "object") return undefined;
  /** @type {Record<string, string>} */
  const identity = {};
  for (const [wire, name, valid] of fields) {
    if (valid(entry[wire])) identity[name] = /** @type {string} */ (entry[wire]);
  }
  return Object.keys(identity).length > 0 ? identity : undefined;
}

/**
 * A worktree entry's owning project ID (C1 `WorktreeInventoryEntry.project_id`), or undefined.
 * @param {Record<string, unknown> | null | undefined} entry
 */
export function worktreeProjectId(entry) {
  const value = entry?.project_id;
  return typeof value === "string" && projectIdPattern.test(value) ? value : undefined;
}
