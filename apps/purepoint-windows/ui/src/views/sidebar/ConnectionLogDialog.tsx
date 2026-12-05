// A machine's connection log (machines.md MACH-018): the last 50 drops this app saw, newest first,
// each with its time, cause, ssh's message and how long the machine took to come back. The
// machine's context menu opens it (Connection Log…). The log is in memory only (`LiveMachineState`)
// and starts empty at launch.

import { useEffect, useId, useRef } from 'react';
import { useStore } from 'zustand';
import {
  type ConnectionLogEntry,
  causeLabel,
  formatRecovery,
} from '../../model/machineConnectionPolicy.ts';
import type { MachineState } from '../../state/appState.ts';
import { useAppState } from '../shell/appContext.ts';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

/** Entries newest first. */
export function newestFirst(log: readonly ConnectionLogEntry[]): ConnectionLogEntry[] {
  return [...log].reverse();
}

function when(at: number): string {
  const date = new Date(at);
  const today = new Date();
  const sameDay = date.toDateString() === today.toDateString();
  return sameDay
    ? date.toLocaleTimeString()
    : `${date.toLocaleDateString()} ${date.toLocaleTimeString()}`;
}

export function ConnectionLogDialog({
  machine,
  onDismiss,
}: {
  machine: MachineState;
  onDismiss: () => void;
}) {
  const titleId = useId();
  const close = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    close.current?.focus();
  }, []);
  const app = useAppState();
  // A machine change bumps the revision: re-read the log, so the dialog follows new drops.
  useStore(app.store, (state) => state.projectRevision);
  const entries = newestFirst(machine.connectionLog ?? []);

  return (
    <div
      className="sidebar-confirm-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onDismiss();
      }}
    >
      <div
        className="sidebar-confirm sidebar-sheet connection-log"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-testid="connection-log"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onDismiss();
          }
        }}
      >
        <h2 id={titleId} className="sidebar-confirm-title">
          Connection Log for {machine.machine.name}
        </h2>
        {entries.length === 0 ? (
          <p className="sidebar-confirm-message">
            No drops since PurePoint started. Drops and how long each took to recover are listed
            here.
          </p>
        ) : (
          <ol className="connection-log-list" aria-label="Drops, newest first">
            <QuietScrollLayer axis="both" as="li" />
            {entries.map((entry, index) => (
              <li key={`${String(entry.at)}-${String(index)}`} className="connection-log-entry">
                <div className="connection-log-heading">
                  <span className="connection-log-cause">{causeLabel(entry.cause)}</span>
                  <time className="connection-log-time" dateTime={new Date(entry.at).toISOString()}>
                    {when(entry.at)}
                  </time>
                </div>
                <div className="connection-log-message">{entry.message}</div>
                <div className="connection-log-recovery">
                  {entry.recoveredAfterMs === undefined
                    ? 'Not recovered yet'
                    : `Recovered after ${formatRecovery(entry.recoveredAfterMs)}`}
                </div>
              </li>
            ))}
          </ol>
        )}
        <div className="sidebar-confirm-buttons">
          <button type="button" data-default="true" ref={close} onClick={onDismiss}>
            Close
          </button>
        </div>
      </div>
    </div>
  );
}
