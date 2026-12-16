// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/NewWorktreeLocationSheet.swift
// (MESH-PROJ.5).
//
// New worktree in a project with checkouts at several locations: where to create it, starting on
// the location last chosen in the project. The chosen computer's daemon fetches the base first
// (contract C6); when it cannot, nothing is created and the dialog stays open on that failure,
// offering Retry and, when the daemon knows the local tip, the explicit "Use local <base>". The
// rules and wording are model/locationPicker.ts.

import { useId, useState } from 'react';
import {
  type LocationOption,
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

interface Failure {
  readonly failure: WorktreeFetchFailed;
  readonly key: string;
}

export function NewWorktreeLocationDialog({ target, onDismiss }: NewWorktreeLocationDialogProps) {
  const titleId = useId();
  const [selectedKey, setSelectedKey] = useState<string | null>(target.initialKey);
  const [failure, setFailure] = useState<Failure | null>(target.initialFailure);
  const [error, setError] = useState<string | null>(null);
  const [inFlight, setInFlight] = useState(false);
  const selected: LocationOption | undefined = target.options.find(
    (candidate) => candidate.key === selectedKey,
  );
  const canCreate = selected?.isEnabled === true && !inFlight;
  const failedHere = failure !== null && failure.key === selectedKey ? failure : null;
  const useLocalLabel = failedHere === null ? null : localBaseChoiceLabel(failedHere.failure);

  const submit = (allowLocalBase: boolean) => {
    if (selected === undefined || !canCreate) return;
    setInFlight(true);
    setError(null);
    target.submit(selected, allowLocalBase).then(
      (outcome) => {
        setInFlight(false);
        switch (outcome.kind) {
          case 'created':
            onDismiss();
            return;
          case 'fetchFailed':
            setFailure({ failure: outcome.failure, key: selected.key });
            return;
          case 'error':
            setFailure(null);
            setError(
              outcome.message === '' && outcome.code === undefined
                ? 'The worktree was not created.'
                : launchErrorMessage(outcome.code, outcome.message, selected.label),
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
          New worktree in {target.projectName}
        </h2>
        {target.showsPicker && (
          <fieldset className="sidebar-sheet-field" disabled={inFlight}>
            <legend>Location</legend>
            {target.options.map((candidate) => (
              <label
                key={candidate.key}
                className="remote-folder-hidden"
                title={candidate.reason ?? undefined}
              >
                <input
                  type="radio"
                  name="new-worktree-location"
                  value={candidate.key}
                  checked={candidate.key === selectedKey}
                  disabled={!candidate.isEnabled}
                  onChange={() => {
                    setSelectedKey(candidate.key);
                    setError(null);
                  }}
                />
                {candidate.label}
                {candidate.root !== null && (
                  <span className="sidebar-sheet-note">{` (${candidate.root})`}</span>
                )}
                {candidate.baseIsLocal && (
                  <span className="sidebar-sheet-note">{' (base is local)'}</span>
                )}
                {candidate.reason !== null && (
                  <span className="sidebar-sheet-note"> ({candidate.reason})</span>
                )}
              </label>
            ))}
          </fieldset>
        )}
        <div aria-live="polite">
          {selected?.warning != null && (
            <p className="sidebar-sheet-note" data-testid="new-worktree-location-warning">
              {selected.warning}
            </p>
          )}
          {failedHere !== null && selected !== undefined && (
            <p className="sidebar-sheet-note" data-ok="false" role="alert">
              {fetchFailureMessage(failedHere.failure, selected.label)}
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
            {inFlight ? 'Creating…' : failedHere === null ? 'Create' : 'Retry'}
          </button>
        </div>
      </div>
    </div>
  );
}
