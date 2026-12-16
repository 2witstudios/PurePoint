// Which New worktree dialog is up (MESH-PROJ.5): the location picker for a project with checkouts
// at several locations, or a fetch-first failure (contract C6) waiting for Retry or the explicit
// "Use local <base>". The shell shows it, so it is there even while the sidebar is hidden.

import { create } from 'zustand';
import type { LocationOption, NewWorktreeOutcome } from '../model/locationPicker.ts';
import type { WorktreeFetchFailed } from '../services/subscriptions.ts';

export interface NewWorktreeDialogTarget {
  /** The project's name, as its row shows it. */
  readonly projectName: string;
  /** Every checkout the worktree can go to, in location order. */
  readonly options: readonly LocationOption[];
  /** Whether to offer the choice (more than one checkout). */
  readonly showsPicker: boolean;
  /** The option it starts on; null when no location is reachable. */
  readonly initialKey: string | null;
  /** A failure the dialog opens on, at the location it happened. */
  readonly initialFailure: { readonly failure: WorktreeFetchFailed; readonly key: string } | null;
  /** Creates the worktree at `option`; `allowLocalBase` is the explicit "Use local" choice. */
  readonly submit: (option: LocationOption, allowLocalBase: boolean) => Promise<NewWorktreeOutcome>;
}

interface NewWorktreeDialogState {
  readonly target: NewWorktreeDialogTarget | null;
  /** Bumped on every open, so a dialog opened again starts afresh. */
  readonly serial: number;
  open(target: NewWorktreeDialogTarget | null): void;
  /**
   * Replaces the options of `target` while it is still the dialog up (the `ProjectLocations` report
   * arriving after it opened), keeping the person's choice.
   */
  update(target: NewWorktreeDialogTarget, options: readonly LocationOption[]): void;
}

export const useNewWorktreeDialog = create<NewWorktreeDialogState>()((set) => ({
  target: null,
  serial: 0,
  open: (target) => {
    set((state) => ({ target, serial: state.serial + 1 }));
  },
  update: (target, options) => {
    set((state) => (state.target === target ? { target: { ...target, options } } : {}));
  },
}));
