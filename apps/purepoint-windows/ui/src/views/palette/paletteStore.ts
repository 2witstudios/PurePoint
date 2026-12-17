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
import { CommandPaletteOpenCoordinator } from '../../state/commandPaletteOpenCoordinator.ts';

export interface PalettePresentation {
  readonly items: readonly CommandPaletteItem[];
  readonly usePointGuardNames: boolean;
  readonly scopeLabel?: string;
  /** Selected as soon as the palette shows (the worktree add menu's New Terminal). */
  readonly initialItem: CommandPaletteItem | null;
  /** Which computer a new agent or worktree starts on (MESH-FOUNDATION); null for no choice. */
  readonly location: SpawnLocationChoice | null;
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

/** Swift `show(relativeTo:items:usePointGuardNames:initialItem:onSelect:)`. */
export function showPalette(options: {
  items: readonly CommandPaletteItem[];
  usePointGuardNames: boolean;
  initialItem?: CommandPaletteItem | null;
  scopeLabel?: string;
  location?: SpawnLocationChoice | null;
  /** The choice, and the computer the Location chose (null without one). */
  onSelect: (result: CommandPaletteResult, locationId: string | null) => void;
}): void {
  if (isPaletteVisible()) {
    dismissPalette();
    return;
  }
  const { onSelect } = options;
  usePaletteStore.setState({
    presentation: {
      items: options.items,
      usePointGuardNames: options.usePointGuardNames,
      initialItem: options.initialItem ?? null,
      location: options.location ?? null,
      ...(options.scopeLabel === undefined ? {} : { scopeLabel: options.scopeLabel }),
      onSelect: (result) => {
        const locationId = usePaletteStore.getState().presentation?.location?.selectedId ?? null;
        dismissPalette();
        onSelect(result, locationId);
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
 * The local daemon's report arrived for presentation `id` (MESH-PLACE): its options take it, and
 * the choice stays while it can still be chosen.
 */
export function refineLocation(id: number, options: readonly SpawnLocation[]): void {
  if (usePaletteStore.getState().presentation?.id !== id) return;
  updateLocation((location) => {
    const stays = options.some(
      (option) => option.id === location.selectedId && isSpawnLocationEnabled(option),
    );
    return {
      ...location,
      options,
      selectedId: stays
        ? location.selectedId
        : (options.find(isSpawnLocationEnabled)?.id ?? location.selectedId),
    };
  });
}

/** The shown palette's presentation ID, for {@link refineLocation}; null when none shows. */
export const shownPaletteId = (): number | null =>
  usePaletteStore.getState().presentation?.id ?? null;
