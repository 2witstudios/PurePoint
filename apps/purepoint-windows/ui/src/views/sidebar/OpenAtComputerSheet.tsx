// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/OpenAtComputerSheet.swift (MESH-PROJ.4).
//
// Open at <computer>…: the project's remote (read-only) and the folder to clone it into, prefilled
// from the computer's own suggestion (contract C5). While the clone runs it shows each phase, with
// a bar once git reports a percent; Cancel stops it. A failure stays inline with the dialog open.
// The rules and wording are model/openAtComputer.ts.

import { useEffect, useId, useReducer, useRef } from 'react';
import {
  INITIAL_OPEN_AT_STATE,
  CloneProjectError,
  canOpen,
  cloneErrorMessage,
  clonePhaseText,
  openAtReducer,
  openAtTitle,
} from '../../model/openAtComputer.ts';
import type { CloneProgress } from '../../services/subscriptions.ts';

export interface OpenAtComputerSheetProps {
  /** The project's name, as its row shows it. */
  readonly projectName: string;
  /** The computer to clone onto ("Windows" for this PC). */
  readonly computer: string;
  /** The project's identifying remote, credentials stripped. */
  readonly remoteUrl: string;
  /** The computer's suggested folder; null when it cannot say. */
  readonly suggest: () => Promise<string | null>;
  /** Clones into `destDir`, reporting progress; resolves once the checkout is in the sidebar. */
  readonly clone: (
    destDir: string,
    requestId: string,
    onProgress: (progress: CloneProgress) => void,
  ) => Promise<unknown>;
  /** Asks the daemon to stop the clone `requestId`; its Ok only means the cancel was sent. */
  readonly cancel: (requestId: string) => Promise<unknown>;
  /** A fresh request ID (tests pass a fixed one). */
  readonly newRequestId?: () => string;
  readonly onDismiss: () => void;
}

function failureText(error: unknown, computer: string): string | null {
  if (error instanceof CloneProjectError) {
    return cloneErrorMessage(error.code, error.message, computer);
  }
  return error instanceof Error ? error.message : String(error);
}

export function OpenAtComputerSheet(props: OpenAtComputerSheetProps) {
  const { projectName, computer, remoteUrl, suggest, clone, cancel, onDismiss } = props;
  const newRequestId = props.newRequestId ?? (() => crypto.randomUUID());
  const titleId = useId();
  const [state, dispatch] = useReducer(openAtReducer, INITIAL_OPEN_AT_STATE);
  const dismissed = useRef(false);
  const enabled = canOpen(state);
  const busy = state.kind === 'cloning' || state.kind === 'cancelling';

  useEffect(() => {
    let live = true;
    suggest().then(
      (path) => {
        if (live && path !== null) dispatch({ kind: 'suggested', path });
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
    // The suggestion is asked for once, when the dialog opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (state.kind === 'closed' && !dismissed.current) {
      dismissed.current = true;
      onDismiss();
    }
  }, [state.kind, onDismiss]);

  const submit = () => {
    if (state.kind !== 'editing' || !enabled) return;
    const requestId = newRequestId();
    dispatch({ kind: 'started', requestId });
    clone(state.destDir, requestId, (progress) => {
      dispatch({ kind: 'progress', phase: progress.phase, percent: progress.percent });
    }).then(
      () => {
        dispatch({ kind: 'finished' });
      },
      (failure: unknown) => {
        dispatch({ kind: 'failed', message: failureText(failure, computer) });
      },
    );
  };

  const dismiss = () => {
    if (state.kind === 'cloning') {
      const { requestId } = state;
      dispatch({ kind: 'cancelRequested' });
      // The daemon answers Ok at once (C5 Rev 2.1): that only means the cancel was sent. The
      // dialog stays "Cancelling…" until the clone's own stream ends, with CANCELLED (closes
      // silently) or, when it had already finished, its result (applied as a success).
      void cancel(requestId).catch(() => undefined);
    } else if (state.kind === 'editing') {
      dispatch({ kind: 'finished' });
    }
  };

  const progress = state.kind === 'cloning' ? state.progress : null;
  const destDir = state.kind === 'closed' ? '' : state.destDir;
  const error = state.kind === 'editing' ? state.error : null;

  return (
    <div
      className="sidebar-confirm-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget && !busy) dismiss();
      }}
    >
      <div
        className="sidebar-confirm sidebar-sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-testid="open-at-computer"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            dismiss();
          } else if (event.key === 'Enter' && enabled) {
            event.preventDefault();
            submit();
          }
        }}
      >
        <h2 id={titleId} className="sidebar-confirm-title">
          {openAtTitle(projectName, computer)}
        </h2>
        <label className="sidebar-sheet-field">
          <span>Remote</span>
          <input type="text" value={remoteUrl} readOnly spellCheck={false} />
        </label>
        <label className="sidebar-sheet-field">
          <span>Folder on {computer}</span>
          <input
            type="text"
            value={destDir}
            spellCheck={false}
            autoFocus
            disabled={busy}
            onChange={(event) => {
              dispatch({ kind: 'destChanged', destDir: event.target.value });
            }}
          />
        </label>
        <div aria-live="polite">
          {state.kind === 'cloning' && (
            <div className="sidebar-sheet-note" data-testid="open-at-progress">
              <span>{progress === null ? 'Starting…' : clonePhaseText(progress.phase)}</span>
              {progress?.percent != null ? (
                <progress max={100} value={progress.percent} aria-label="Clone progress" />
              ) : (
                <progress aria-label="Clone progress" />
              )}
            </div>
          )}
          {state.kind === 'cancelling' && <p className="sidebar-sheet-note">Cancelling…</p>}
          {error !== null && (
            <p className="sidebar-sheet-note" data-ok="false" role="alert">
              {error}
            </p>
          )}
        </div>
        <div className="sidebar-confirm-buttons">
          <button type="button" disabled={state.kind === 'cancelling'} onClick={dismiss}>
            Cancel
          </button>
          <button type="button" data-default="true" disabled={!enabled} onClick={submit}>
            {busy ? 'Opening…' : 'Open'}
          </button>
        </div>
      </div>
    </div>
  );
}
