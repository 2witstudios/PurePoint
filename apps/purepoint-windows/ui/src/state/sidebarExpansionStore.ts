// Port of apps/purepoint-macos/purepoint-macos/State/SidebarExpansionStore.swift (WIN-6.5).
//
// Which sidebar rows the user closed. The tree is rebuilt on every data refresh, so what is open
// cannot live in it — a rebuild would forget it and every row would snap back open. Keys are
// `SidebarNode.rowKey`, which is parent-scoped, so two rows sharing a bare id never stand in for
// each other. Only closed rows are kept: anything else is open, which is what a fresh launch
// shows, so this is the smaller set and it stays stable as rows come and go.

import { create } from 'zustand';
import { type ExpansionMigrationRow, migrateExpansion } from '../model/projectGroup.ts';
import { browserStorage } from './storage.ts';

/** localStorage key for the closed rows (a sorted JSON string array). */
export const SIDEBAR_EXPANSION_STORAGE_KEY = 'purepoint.sidebarExpansion.v1';
/**
 * The rows closed in the machine-first tree, copied once before the project-first tree first
 * recorded anything, and left readable for one release (MESH-PROJ.2).
 */
export const SIDEBAR_EXPANSION_LEGACY_KEY = SIDEBAR_EXPANSION_STORAGE_KEY + '.machineFirst';
/** New rows that have taken their legacy state; from then on the user's choice stands. */
export const SIDEBAR_EXPANSION_MIGRATED_KEY = SIDEBAR_EXPANSION_STORAGE_KEY + '.migrated';

export interface SidebarExpansionState {
  /** Rows the user closed. */
  readonly closedRowKeys: ReadonlySet<string>;
  /** Records one row the user opened or closed. */
  setExpanded(rowKey: string, isExpanded: boolean): void;
  /**
   * Records the rows a tree currently shows closed, dropping keys that no longer exist so a
   * removed row cannot resurrect itself when it comes back.
   */
  record(closedRowKeys: ReadonlySet<string>): void;
  /** Closes the new rows whose machine-first rows were closed, once per row. Idempotent. */
  migrate(rows: readonly ExpansionMigrationRow[]): void;
}

export function loadClosedRowKeys(
  storage: Storage | null,
  key = SIDEBAR_EXPANSION_STORAGE_KEY,
): Set<string> {
  try {
    const raw = storage?.getItem(key) ?? null;
    if (raw === null) return new Set();
    const saved: unknown = JSON.parse(raw);
    if (!Array.isArray(saved)) return new Set();
    return new Set(saved.filter((key): key is string => typeof key === 'string'));
  } catch {
    return new Set();
  }
}

function sameKeys(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
  return a.size === b.size && [...a].every((key) => b.has(key));
}

/** A store backed by `storage` (localStorage by default; null keeps it in memory). */
function save(storage: Storage | null, key: string, keys: ReadonlySet<string>): void {
  try {
    storage?.setItem(key, JSON.stringify([...keys].sort()));
  } catch {
    // Storage full or blocked: the rows stay as they are for this session.
  }
}

function hasItem(storage: Storage | null, key: string): boolean {
  try {
    return storage?.getItem(key) != null;
  } catch {
    return false;
  }
}

export function createSidebarExpansionStore(storage: Storage | null = browserStorage()) {
  const closed = loadClosedRowKeys(storage);
  const hasLegacy = hasItem(storage, SIDEBAR_EXPANSION_LEGACY_KEY);
  if (!hasLegacy) save(storage, SIDEBAR_EXPANSION_LEGACY_KEY, closed);
  const legacyClosed = hasLegacy
    ? loadClosedRowKeys(storage, SIDEBAR_EXPANSION_LEGACY_KEY)
    : closed;
  const migrated = loadClosedRowKeys(storage, SIDEBAR_EXPANSION_MIGRATED_KEY);
  return create<SidebarExpansionState>()((set, get) => ({
    closedRowKeys: closed,

    migrate: (rows) => {
      const result = migrateExpansion(rows, legacyClosed, migrated);
      if (result.migrated.size === 0) return;
      for (const key of result.migrated) migrated.add(key);
      save(storage, SIDEBAR_EXPANSION_MIGRATED_KEY, migrated);
      const current = get().closedRowKeys;
      if ([...result.closed].every((key) => current.has(key))) return;
      get().record(new Set([...current, ...result.closed]));
    },

    setExpanded: (rowKey, isExpanded) => {
      const keys = new Set(get().closedRowKeys);
      if (isExpanded) keys.delete(rowKey);
      else keys.add(rowKey);
      get().record(keys);
    },

    record: (closedRowKeys) => {
      if (sameKeys(closedRowKeys, get().closedRowKeys)) return;
      const keys = new Set(closedRowKeys);
      set({ closedRowKeys: keys });
      try {
        storage?.setItem(SIDEBAR_EXPANSION_STORAGE_KEY, JSON.stringify([...keys].sort()));
      } catch {
        // Storage full or blocked: the rows stay as they are for this session.
      }
    },
  }));
}

export const useSidebarExpansionStore = createSidebarExpansionStore();
