// The presented palette: the static `CommandPalettePanel.current` / `requestOpen` / `show` of
// apps/purepoint-macos/purepoint-macos/Views/CommandPalette/CommandPalettePanel.swift (WIN-7.5).
// One palette shows at a time; `CommandPaletteHost` (CommandPalettePanel.tsx) renders it.
import { create } from 'zustand';
import type { CommandPaletteItem, CommandPaletteResult } from '../../model/commandPalette.ts';
import {
  type SpawnLocation,
  type SpawnLocationChoice,
  cycleSpawnLocation,
  isSpawnLocationEnabled,
} from '../../model/locationPicker.ts';
import type { RoleSource } from '../../model/roles.ts';
import { CommandPaletteOpenCoordinator } from '../../state/commandPaletteOpenCoordinator.ts';

export interface PalettePresentation {
  readonly items: readonly CommandPaletteItem[];
  readonly scopeLabel?: string;
  /** Selected as soon as the palette shows (the worktree add menu's New Terminal). */
  readonly initialItem: CommandPaletteItem | null;
  /** Which computer a new agent or worktree starts on (MESH-FOUNDATION); null for no choice. */
  readonly location: SpawnLocationChoice | null;
  /** The roles an agent can start in at a Location; null where agents take none. */
  readonly roles: ((location: SpawnLocationChoice | null) => RoleSource) | null;
  readonly onSelect: (result: CommandPaletteResult) => void;
  /** Tells one presentation from the next, so a reopened palette starts fresh. */
  readonly id: number;
}

interface PaletteStoreState {
  readonly presentation: PalettePresentation | null;
}

export const usePaletteStore = create<PaletteStoreState>()(() => ({ presentation: null }));

const openCoordinator = new CommandPaletteOpenCoordinator();
let nextId = 1;

export const isPaletteVisible = (): boolean => usePaletteStore.getState().presentation !== null;

export function dismissPalette(): void {
  usePaletteStore.setState({ presentation: null });
}

/**
 * Swift `requestOpen`: toggles a visible palette closed at once; otherwise runs `open` (which
 * loads the items and calls `showPalette`) unless an earlier open is still loading.
 */
export function requestPaletteOpen(open: () => Promise<void> | void): Promise<void> | null {
  if (isPaletteVisible()) {
    dismissPalette();
    return null;
  }
  return openCoordinator.request(open);
}

/** Swift `show(relativeTo:items:initialItem:onSelect:)`. */
export function showPalette(options: {
  items: readonly CommandPaletteItem[];
  initialItem?: CommandPaletteItem | null;
  scopeLabel?: string;
  location?: SpawnLocationChoice | null;
  roles?: PalettePresentation['roles'];
  /** The choice, and the Location as it stood then (null without one). */
  onSelect: (result: CommandPaletteResult, location: SpawnLocationChoice | null) => void;
}): void {
  if (isPaletteVisible()) {
    dismissPalette();
    return;
  }
  const { onSelect } = options;
  usePaletteStore.setState({
    presentation: {
      items: options.items,
      initialItem: options.initialItem ?? null,
      location: options.location ?? null,
      roles: options.roles ?? null,
      ...(options.scopeLabel === undefined ? {} : { scopeLabel: options.scopeLabel }),
      onSelect: (result) => {
        const location = usePaletteStore.getState().presentation?.location ?? null;
        dismissPalette();
        onSelect(result, location);
      },
      id: nextId++,
    },
  });
}

/** Sets the shown palette's Location to `location`'s computer when it can be chosen. */
function updateLocation(update: (location: SpawnLocationChoice) => SpawnLocationChoice): void {
  const presentation = usePaletteStore.getState().presentation;
  if (presentation?.location == null) return;
  usePaletteStore.setState({
    presentation: { ...presentation, location: update(presentation.location) },
  });
}

/** The person picked `id` from the Location menu. */
export function chooseLocation(id: string): void {
  updateLocation((location) =>
    location.options.some((option) => option.id === id && isSpawnLocationEnabled(option))
      ? { ...location, selectedId: id }
      : location,
  );
}

/** Ctrl+Tab (`step` 1) and Ctrl+Shift+Tab (-1): the next or previous computer. */
export function cycleLocation(step: number): void {
  updateLocation((location) => ({
    ...location,
    selectedId: cycleSpawnLocation(location.options, location.selectedId, step),
  }));
}

/**
 * The local daemon's report arrived for presentation `id` (MESH-PLACE): its options take it. The
 * choice stays, even on a computer the report says can't be used: only the person changes it.
 */
export function refineLocation(id: number, options: readonly SpawnLocation[]): void {
  if (usePaletteStore.getState().presentation?.id !== id) return;
  updateLocation((location) => ({ ...location, options }));
}

/** The shown palette's presentation ID, for {@link refineLocation}; null when none shows. */
export const shownPaletteId = (): number | null =>
  usePaletteStore.getState().presentation?.id ?? null;
