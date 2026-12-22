// Port of apps/purepoint-macos/purepoint-macos/Models/ProjectKey.swift (WIN-6.5).
//
// Only the identity half is ported here: `ProjectKey` and the endpoint/path naming. How an
// endpoint is reached is the Rust backend's job on Windows, so those members have no TS
// counterpart.

/**
 * Project identity: `(machineId, projectRoot)` (MACH-005). `machineId === null` is the local
 * machine.
 *
 * The string form (`projectKeyId`) is what the registry, sidebar, selection and persisted UI state
 * key projects by. A local key is the bare root; a remote key is `machine:<member ID>:<root>`, which
 * can never collide with a local root (roots are absolute).
 */
export interface ProjectKey {
  /**
   * The member ID (`m-…`) of the machine that owns the project, or `null` for this one.
   */
  readonly machineId: string | null;
  /** Absolute path of the project root on the machine that owns it. */
  readonly root: string;
}

export const PROJECT_KEY_REMOTE_PREFIX = 'machine:';

const MEMBER_ID_PATTERN = /^m-[a-z0-9]{1,64}$/i;

/** Whether `value` is a machine's member ID (`m-…`, C41). */
export function isMemberId(value: string): boolean {
  return MEMBER_ID_PATTERN.test(value);
}

export function projectKey(root: string, machineId: string | null = null): ProjectKey {
  return { machineId: machineId === null ? null : machineId.toLowerCase(), root };
}

export function isRemoteKey(key: ProjectKey): boolean {
  return key.machineId !== null;
}

export function projectKeyId(key: ProjectKey): string {
  if (key.machineId === null) return key.root;
  return PROJECT_KEY_REMOTE_PREFIX + key.machineId.toLowerCase() + ':' + key.root;
}

/** Parse a key's string form. Anything that is not a well-formed remote key is a local root. */
export function parseProjectKey(id: string): ProjectKey {
  if (id.startsWith(PROJECT_KEY_REMOTE_PREFIX)) {
    const rest = id.slice(PROJECT_KEY_REMOTE_PREFIX.length);
    const colon = rest.indexOf(':');
    if (colon !== -1) {
      const machineId = rest.slice(0, colon);
      if (isMemberId(machineId)) return projectKey(rest.slice(colon + 1), machineId);
    }
  }
  return projectKey(id);
}

/**
 * The last path component, as `URL(fileURLWithPath:).lastPathComponent` gives it: trailing
 * separators are ignored and the filesystem root names itself. Both separators count, since a
 * Windows root uses `\` and a remote machine's root uses `/`.
 */
export function lastPathComponent(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '');
  if (trimmed === '') return path === '' ? '' : path.slice(0, 1);
  const index = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return trimmed.slice(index + 1);
}

export function projectName(key: ProjectKey): string {
  return lastPathComponent(key.root);
}
