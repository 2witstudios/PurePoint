// The New worktree dialog (MESH-PROJ.5): a fetch-first failure (contract C6) at the computer the
// palette chose, waiting for Retry or the explicit "Use local <base>". The shell shows it, so it
// is there even while the sidebar is hidden.

import { create } from 'zustand';
import type { LocationOption, NewWorktreeOutcome } from '../model/locationPicker.ts';
import type { WorktreeFetchFailed } from '../services/subscriptions.ts';

export interface NewWorktreeDialogTarget {
  /** The project's name, as its row shows it. */
  readonly projectName: string;
  /** The checkout the worktree goes to. */
  readonly option: LocationOption;
  /** The failure the dialog opens on. */
  readonly initialFailure: WorktreeFetchFailed;
  /** Creates the worktree again; `allowLocalBase` is the explicit "Use local" choice. */
  readonly submit: (allowLocalBase: boolean) => Promise<NewWorktreeOutcome>;
}

interface NewWorktreeDialogState {
  readonly target: NewWorktreeDialogTarget | null;
  /** Bumped on every open, so a dialog opened again starts afresh. */
  readonly serial: number;
  open(target: NewWorktreeDialogTarget | null): void;
}

export const useNewWorktreeDialog = create<NewWorktreeDialogState>()((set) => ({
  target: null,
  serial: 0,
  open: (target) => {
    set((state) => ({ target, serial: state.serial + 1 }));
  },
}));
