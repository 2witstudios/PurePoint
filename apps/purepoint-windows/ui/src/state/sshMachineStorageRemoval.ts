// Machines over SSH were removed; every machine is now a mesh member (`m-…`). The app deletes what
// Web Storage kept about the old ones, which had UUIDs, once at start: a later start finds nothing.
// Anything about a mesh machine or this PC stays. The registry itself (`~/.pu/machines.json`) is
// the daemon's to delete.
import type { KeyedStorage } from './channelStorageRemoval.ts';

/** The slice of Web Storage this needs (`localStorage` in the app). */
export type EditableStorage = KeyedStorage & Pick<Storage, 'getItem' | 'setItem'>;

const UUID = '[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}';
const MACHINE_ID = new RegExp(`^${UUID}$`, 'i');
/** A project key on an SSH machine (`machine:<uuid>:<root>`), alone or inside a workspace ID. */
const PROJECT_KEY = new RegExp(`(?:^|:)machine:${UUID}:`, 'i');
/**
 * A sidebar row of an SSH machine, or under one; a project key inside a row key is escaped. U+001F
 * separates the two keys of a migrated pair.
 */
const ROW_KEY = new RegExp(
  `(?:^|[:/\\u001f])(?:machine(?::|%3A)|computer:)${UUID}(?=$|[:/%])`,
  'i',
);
const HIDDEN_PROJECTS = new RegExp(`^PurePointHiddenRemoteProjects\\.${UUID}$`, 'i');

const DISCONNECTED_MACHINES = 'PurePointDisconnectedMachines';
const MACHINE_CHECKOUTS = 'purepoint.machineCheckouts';
const WORKSPACE_SELECTION = 'purepoint.workspaceSelection.v1';
const WORKTREE_SELECTION = 'purepoint.worktreeSelection.v1';
const EXPANSION = 'purepoint.sidebarExpansion.v1';

export function removeSshMachineStorage(storage: EditableStorage | null): void {
  if (storage === null) return;
  try {
    const keys = Array.from({ length: storage.length }, (_, index) => storage.key(index));
    for (const key of keys) {
      if (key !== null && HIDDEN_PROJECTS.test(key)) storage.removeItem(key);
    }
    filterList(storage, DISCONNECTED_MACHINES, MACHINE_ID);
    for (const key of [EXPANSION, `${EXPANSION}.machineFirst`, `${EXPANSION}.migrated`]) {
      filterList(storage, key, ROW_KEY);
    }
    filterMachineCheckouts(storage);
    removeSelection(storage, WORKSPACE_SELECTION, 'activeWorkspaceId');
    removeSelection(storage, WORKTREE_SELECTION, 'projectId');
  } catch {
    // Storage is blocked or full: what is left names machines the app no longer lists.
  }
}

/** The JSON stored under `key`; null when there is none or it cannot be read. */
function read(storage: EditableStorage, key: string): unknown {
  const raw = storage.getItem(key);
  if (raw === null) return null;
  try {
    return JSON.parse(raw) as unknown;
  } catch {
    return null;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function filterList(storage: EditableStorage, key: string, removed: RegExp): void {
  const list = read(storage, key);
  if (!Array.isArray(list)) return;
  const kept = list.filter((item) => typeof item !== 'string' || !removed.test(item));
  if (kept.length < list.length) storage.setItem(key, JSON.stringify(kept));
}

function filterMachineCheckouts(storage: EditableStorage): void {
  const envelope = read(storage, MACHINE_CHECKOUTS);
  if (!isRecord(envelope) || !isRecord(envelope.machines)) return;
  const all = Object.entries(envelope.machines);
  const kept = all.filter(([id]) => !MACHINE_ID.test(id));
  if (kept.length === all.length) return;
  storage.setItem(
    MACHINE_CHECKOUTS,
    JSON.stringify({ ...envelope, machines: Object.fromEntries(kept) }),
  );
}

function removeSelection(storage: EditableStorage, key: string, field: string): void {
  const selection = read(storage, key);
  const id = isRecord(selection) ? selection[field] : undefined;
  if (typeof id === 'string' && PROJECT_KEY.test(id)) storage.removeItem(key);
}
