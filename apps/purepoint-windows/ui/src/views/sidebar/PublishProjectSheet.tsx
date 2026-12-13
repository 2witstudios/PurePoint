// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/PublishProjectSheet.swift (MESH-PROJ.3).
//
// Publish… on a checkout with no remote: a remote URL, its name (origin unless changed) and
// whether to push the current branch. The checkout's own daemon adds the remote (contract C4); the
// identity it returns regroups the checkout at once, and a refusal stays inline with the sheet
// open. The form's rules and wording are model/publishProject.ts.

import { useId, useState } from 'react';
import {
  INITIAL_PUBLISH_FORM,
  type PublishProjectForm,
  PublishProjectError,
  canPublish,
  publishErrorMessage,
  publishProjectRequest,
  publishSheetText,
} from '../../model/publishProject.ts';
import type { PublishProjectRequest } from '../../services/subscriptions.ts';

export interface PublishProjectSheetProps {
  /** The project's name, as its row shows it. */
  readonly projectName: string;
  readonly projectRoot: string;
  /** The computer the checkout is on ("Windows" for this PC). */
  readonly computer: string;
  /** The checkout's current branch; null when detached or unknown (nothing to push). */
  readonly currentBranch: string | null;
  /** Sends the request to the checkout's daemon and applies the identity it returns. */
  readonly publish: (request: PublishProjectRequest) => Promise<unknown>;
  readonly onDismiss: () => void;
}

function failureText(error: unknown, form: PublishProjectForm, computer: string): string {
  if (error instanceof PublishProjectError) {
    return publishErrorMessage(error.code, error.message, {
      remoteName: form.remoteName,
      computer,
    });
  }
  return error instanceof Error ? error.message : String(error);
}

export function PublishProjectSheet(props: PublishProjectSheetProps) {
  const { projectName, projectRoot, computer, currentBranch, publish, onDismiss } = props;
  const titleId = useId();
  const [form, setForm] = useState<PublishProjectForm>(INITIAL_PUBLISH_FORM);
  const [inFlight, setInFlight] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const text = publishSheetText(projectName, projectRoot, computer, currentBranch);
  const enabled = canPublish(form, inFlight);

  const change = (next: Partial<PublishProjectForm>) => {
    setForm((current) => ({ ...current, ...next }));
  };

  const submit = () => {
    if (!enabled) return;
    setInFlight(true);
    setError(null);
    publish(publishProjectRequest(projectRoot, form, currentBranch)).then(
      () => {
        setInFlight(false);
        onDismiss();
      },
      (failure: unknown) => {
        setInFlight(false);
        setError(failureText(failure, form, computer));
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
        data-testid="publish-project"
        onKeyDown={(event) => {
          if (event.key === 'Escape' && !inFlight) {
            event.stopPropagation();
            onDismiss();
          } else if (event.key === 'Enter' && enabled) {
            event.preventDefault();
            submit();
          }
        }}
      >
        <h2 id={titleId} className="sidebar-confirm-title">
          {text.title}
        </h2>
        <p className="sidebar-confirm-message">{text.subtitle}</p>
        <label className="sidebar-sheet-field">
          <span>Remote URL</span>
          <input
            type="text"
            value={form.remoteUrl}
            placeholder="git@github.com:you/repository.git"
            spellCheck={false}
            autoFocus
            disabled={inFlight}
            onChange={(event) => {
              change({ remoteUrl: event.target.value });
            }}
          />
        </label>
        <label className="sidebar-sheet-field">
          <span>Remote name</span>
          <input
            type="text"
            value={form.remoteName}
            spellCheck={false}
            disabled={inFlight}
            onChange={(event) => {
              change({ remoteName: event.target.value });
            }}
          />
        </label>
        {text.pushLabel !== null && (
          <label className="remote-folder-hidden">
            <input
              type="checkbox"
              checked={form.push}
              disabled={inFlight}
              onChange={(event) => {
                change({ push: event.target.checked });
              }}
            />
            {text.pushLabel}
          </label>
        )}
        <div aria-live="polite">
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
          <button type="button" data-default="true" disabled={!enabled} onClick={submit}>
            {inFlight ? 'Publishing…' : 'Publish'}
          </button>
        </div>
      </div>
    </div>
  );
}
