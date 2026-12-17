// The sidebar header's location filter (MESH-TREE.2, D-H18), kept across launches. Swift keeps it
// per window in `@SceneStorage`; the Windows app has one main window, so one stored value is that
// window's.

import { create } from 'zustand';
import {
  ALL_LOCATIONS,
  type SidebarLocationFilter,
  locationFilterRaw,
  parseLocationFilter,
} from '../model/projectGroup.ts';
import { browserStorage } from './storage.ts';

export const SIDEBAR_LOCATION_FILTER_KEY = 'purepoint.sidebarLocationFilter.v1';

export interface SidebarLocationFilterState {
  readonly filter: SidebarLocationFilter;
  readonly setFilter: (filter: SidebarLocationFilter) => void;
}

export function createSidebarLocationFilterStore(storage: Storage | null = browserStorage()) {
  let saved: string | null = null;
  try {
    saved = storage?.getItem(SIDEBAR_LOCATION_FILTER_KEY) ?? null;
  } catch {
    saved = null;
  }
  return create<SidebarLocationFilterState>()((set) => ({
    filter: saved === null ? ALL_LOCATIONS : parseLocationFilter(saved),
    setFilter: (filter) => {
      set({ filter });
      try {
        storage?.setItem(SIDEBAR_LOCATION_FILTER_KEY, locationFilterRaw(filter));
      } catch {
        // Storage full or blocked: the filter holds for this session.
      }
    },
  }));
}

export const useSidebarLocationFilterStore = createSidebarLocationFilterStore();
