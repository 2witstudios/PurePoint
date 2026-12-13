// The location picker's default per project (MESH-PROJ.5, contract C6): this client's last choice
// in each project, under `lastLocation.<project_id>` as a machine ID or `local`, until a hub keeps
// it (MESH-PROJ.6). Storage that is full, blocked or missing keeps the choice for this session.

import { lastLocationKey } from '../model/locationPicker.ts';
import { browserStorage } from './storage.ts';

export interface LastLocationStore {
  /** The location last chosen in `projectId`, or null when none was. */
  get(projectId: string): string | null;
  set(projectId: string, location: string): void;
}

export function createLastLocationStore(
  storage: Storage | null = browserStorage(),
): LastLocationStore {
  const session = new Map<string, string>();
  return {
    get(projectId) {
      const key = lastLocationKey(projectId);
      try {
        return session.get(key) ?? storage?.getItem(key) ?? null;
      } catch {
        return session.get(key) ?? null;
      }
    },
    set(projectId, location) {
      const key = lastLocationKey(projectId);
      session.set(key, location);
      try {
        storage?.setItem(key, location);
      } catch {
        // Kept in `session` for this run.
      }
    },
  };
}

export const lastLocationStore = createLastLocationStore();
