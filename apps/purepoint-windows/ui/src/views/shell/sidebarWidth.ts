import { create } from 'zustand';
import { browserStorage } from '../../state/storage.ts';

export const SIDEBAR_WIDTH_KEY = 'purepoint.sidebar.width.v1';
const EXPANDED_KEY = 'purepoint.sidebar.expanded-width.v1';
export const SIDEBAR_MIN_WIDTH = 52;
export const SIDEBAR_IDEAL_WIDTH = 240;
export const SIDEBAR_MAX_WIDTH = 360;
export const SIDEBAR_MIN_EXPANDED_WIDTH = 120;
const SNAP_WIDTH = 100;
const WORKSPACE_MIN_WIDTH = 300;

export function sidebarCapacity(shellWidth: number): number {
  if (shellWidth <= 0) return SIDEBAR_MAX_WIDTH;
  return clampSidebarWidth(shellWidth - WORKSPACE_MIN_WIDTH - 1);
}

export function clampSidebarWidth(width: number, maximum = SIDEBAR_MAX_WIDTH): number {
  if (!Number.isFinite(width)) return SIDEBAR_IDEAL_WIDTH;
  return Math.round(Math.min(maximum, Math.max(SIDEBAR_MIN_WIDTH, width)));
}

export function visibleSidebarWidth(width: number, maximum: number): number {
  return maximum < SIDEBAR_MIN_EXPANDED_WIDTH
    ? SIDEBAR_MIN_WIDTH
    : clampSidebarWidth(width, maximum);
}

function settledWidth(width: number, maximum = SIDEBAR_MAX_WIDTH): number {
  const bounded = clampSidebarWidth(width, maximum);
  return bounded <= SNAP_WIDTH || maximum < SIDEBAR_MIN_EXPANDED_WIDTH
    ? SIDEBAR_MIN_WIDTH
    : Math.max(SIDEBAR_MIN_EXPANDED_WIDTH, bounded);
}

function readWidth(storage: Storage | null, key: string): number {
  try {
    const raw = storage?.getItem(key) ?? null;
    return raw === null ? SIDEBAR_IDEAL_WIDTH : settledWidth(Number(raw));
  } catch {
    return SIDEBAR_IDEAL_WIDTH;
  }
}

interface SidebarWidthState {
  readonly width: number;
  readonly expandedWidth: number;
  readonly previewWidth: number | null;
  preview(width: number | null): void;
  commit(width: number): void;
}

export function createSidebarWidthStore(storage: Storage | null = browserStorage()) {
  const width = readWidth(storage, SIDEBAR_WIDTH_KEY);
  const expandedWidth = width > SIDEBAR_MIN_WIDTH ? width : readWidth(storage, EXPANDED_KEY);
  return create<SidebarWidthState>()((set, get) => ({
    width,
    expandedWidth: Math.max(SIDEBAR_MIN_EXPANDED_WIDTH, expandedWidth),
    previewWidth: null,
    preview: (previewWidth) => {
      set({ previewWidth });
    },
    commit: (value) => {
      const next = settledWidth(value);
      const expanded = next === SIDEBAR_MIN_WIDTH ? get().expandedWidth : next;
      try {
        storage?.setItem(EXPANDED_KEY, String(expanded));
        storage?.setItem(SIDEBAR_WIDTH_KEY, String(next));
      } catch {
        // The preference still applies in memory if storage is unavailable.
      }
      set({ width: next, expandedWidth: expanded, previewWidth: null });
    },
  }));
}

export const useSidebarWidthStore = createSidebarWidthStore();
