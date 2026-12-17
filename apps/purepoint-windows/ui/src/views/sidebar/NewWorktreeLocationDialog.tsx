// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/NewWorktreeLocationSheet.swift
// (MESH-PROJ.5).
//
// A new worktree whose base the chosen computer's daemon could not fetch (contract C6): nothing
// was created, and the dialog offers Retry and, when the daemon knows the local tip, the explicit
// "Use local <base>". The rules and wording are model/locationPicker.ts.

import { useId, useState } from 'react';
import {
  fetchFailureMessage,
  launchErrorMessage,
  localBaseChoiceLabel,
} from '../../model/locationPicker.ts';
import type { NewWorktreeDialogTarget } from '../../state/newWorktreeDialog.ts';
import type { WorktreeFetchFailed } from '../../services/subscriptions.ts';

export interface NewWorktreeLocationDialogProps {
  readonly target: NewWorktreeDialogTarget;
  readonly onDismiss: () => void;
}

export function NewWorktreeLocationDialog({ target, onDismiss }: NewWorktreeLocationDialogProps) {
  const titleId = useId();
  const [failure, setFailure] = useState<WorktreeFetchFailed | null>(target.initialFailure);
  const [error, setError] = useState<string | null>(null);
  const [inFlight, setInFlight] = useState(false);
  const { option } = target;
  const canCreate = !inFlight;
  const useLocalLabel = failure === null ? null : localBaseChoiceLabel(failure);

  const submit = (allowLocalBase: boolean) => {
    if (!canCreate) return;
    setInFlight(true);
    setError(null);
    target.submit(allowLocalBase).then(
      (outcome) => {
        setInFlight(false);
        switch (outcome.kind) {
          case 'created':
            onDismiss();
            return;
          case 'fetchFailed':
            setFailure(outcome.failure);
            return;
          case 'error':
            setFailure(null);
            setError(
              outcome.message === '' && outcome.code === undefined
                ? 'The worktree was not created.'
                : launchErrorMessage(outcome.code, outcome.message, option.label),
            );
            return;
        }
      },
      (thrown: unknown) => {
        setInFlight(false);
        setError(thrown instanceof Error ? thrown.message : String(thrown));
      },
    );
  };

  return (
    <div
      className="sidebar-confirm-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget && !inFlight) onDismiss();
      }}
    >
      <div
        className="sidebar-confirm sidebar-sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-testid="new-worktree-location"
        onKeyDown={(event) => {
          if (event.key === 'Escape' && !inFlight) {
            event.stopPropagation();
            onDismiss();
          } else if (event.key === 'Enter' && canCreate) {
            event.preventDefault();
            submit(false);
          }
        }}
      >
        <h2 id={titleId} className="sidebar-confirm-title">
          New worktree in {target.projectName} on {option.label}
        </h2>
        <div aria-live="polite">
          {failure !== null && (
            <p className="sidebar-sheet-note" data-ok="false" role="alert">
              {fetchFailureMessage(failure, option.label)}
            </p>
          )}
          {error !== null && (
            <p className="sidebar-sheet-note" data-ok="false" role="alert">
              {error}
            </p>
          )}
        </div>
        <div className="sidebar-confirm-buttons">
          <button type="button" disabled={inFlight} onClick={onDismiss}>
            Cancel
          </button>
          {useLocalLabel !== null && (
            <button
              type="button"
              disabled={!canCreate}
              onClick={() => {
                submit(true);
              }}
            >
              {useLocalLabel}
            </button>
          )}
          <button
            type="button"
            data-default="true"
            disabled={!canCreate}
            onClick={() => {
              submit(false);
            }}
          >
            {inFlight ? 'Creating…' : failure === null ? 'Create' : 'Retry'}
          </button>
        </div>
      </div>
    </div>
  );
}
