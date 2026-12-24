// The pieces Settings › Machines & devices is built from: a titled card with label and value rows,
// a disclosure, a Copy button, and the dialog frame its sheets share.
import { type ReactNode, useEffect, useId, useState } from 'react';

export function Card({
  title,
  action,
  children,
  testId,
}: {
  title: string;
  /** A link at the title's right (Customize…). */
  action?: ReactNode;
  children: ReactNode;
  testId?: string;
}) {
  return (
    <section className="machines-card" aria-label={title} data-testid={testId}>
      <h3 className="machines-card-title">
        <span>{title}</span>
        {action}
      </h3>
      {children}
    </section>
  );
}

/** A card's row: a label, its value with an optional small line, and a button. */
export function Fact({
  label,
  children,
  note,
  mono = false,
  action,
}: {
  label: string;
  children: ReactNode;
  note?: string | undefined;
  mono?: boolean;
  action?: ReactNode;
}) {
  return (
    <div className="machines-fact">
      <span className="machines-fact-label">{label}</span>
      <div className="machines-fact-value">
        <span className={mono ? 'settings-mono' : undefined}>{children}</span>
        {note !== undefined && <small>{note}</small>}
      </div>
      {action}
    </div>
  );
}

/** Folded detail (HTML `details`). */
export function Disclosure({
  title,
  children,
  testId,
}: {
  title: string;
  children: ReactNode;
  testId?: string;
}) {
  return (
    <details className="machines-disclosure" data-testid={testId}>
      <summary>{title}</summary>
      {children}
    </details>
  );
}

export function CopyButton({ text, label = 'Copy' }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => {
      setCopied(false);
    }, 2000);
    return () => {
      clearTimeout(timer);
    };
  }, [copied]);
  return (
    <button
      type="button"
      className="settings-button"
      onClick={() => {
        void navigator.clipboard.writeText(text).then(
          () => {
            setCopied(true);
          },
          (error: unknown) => {
            console.error('PurePoint: copying failed', error);
          },
        );
      }}
    >
      {copied ? 'Copied' : label}
    </button>
  );
}

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled)';

/**
 * A small modal: its title, its body and its buttons. Escape and a click outside cancel it. Tab
 * stays inside, and closing it gives the focus back to what opened it.
 */
export function Dialog({
  title,
  description,
  testId,
  onCancel,
  children,
}: {
  title: string;
  /** Its first paragraph, which a screen reader says with the title. */
  description?: string;
  testId: string;
  /** Null when it can only be finished (the recovery key is on screen). */
  onCancel: (() => void) | null;
  children: ReactNode;
}) {
  const describedBy = useId();
  const [opener] = useState(() => document.activeElement);
  useEffect(
    () => () => {
      // Unless something else took it, such as the dialog that follows this one.
      if (document.activeElement !== document.body && document.activeElement !== null) return;
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    },
    [opener],
  );
  return (
    <div
      className="sidebar-confirm-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onCancel?.();
      }}
    >
      <div
        className="sidebar-confirm machines-dialog"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        aria-describedby={description === undefined ? undefined : describedBy}
        data-testid={testId}
        tabIndex={-1}
        ref={(dialog) => {
          // A field with autoFocus keeps it; else the dialog takes it, so Escape reaches it. So it
          // does from a button that just went or was turned off.
          const focused = document.activeElement;
          if (dialog === null) return;
          if (!dialog.contains(focused) || focused?.matches(':disabled') === true) dialog.focus();
        }}
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel?.();
          }
          if (event.key !== 'Tab') return;
          const stops = [...event.currentTarget.querySelectorAll<HTMLElement>(FOCUSABLE)];
          const leaving = event.shiftKey ? stops[0] : stops.at(-1);
          const atEdge =
            document.activeElement === leaving ||
            (event.shiftKey && document.activeElement === event.currentTarget);
          if (stops.length > 0 && !atEdge) return;
          event.preventDefault();
          (event.shiftKey ? stops.at(-1) : stops[0])?.focus();
        }}
      >
        <h2 className="sidebar-confirm-title">{title}</h2>
        {description !== undefined && (
          <p id={describedBy} className="sidebar-confirm-message">
            {description}
          </p>
        )}
        {children}
      </div>
    </div>
  );
}

/** How long a button stays off once what it does changed: longer than a double click. */
const SETTLE_MS = 1000;

/**
 * False for a moment after `meaning` changes, so that a press meant for what a button did before
 * can't confirm what it does now. An empty one needs no such care.
 */
export function useSettled(meaning: string): boolean {
  const [settled, setSettled] = useState(meaning);
  useEffect(() => {
    if (settled === meaning) return;
    const timer = setTimeout(
      () => {
        setSettled(meaning);
      },
      meaning === '' ? 0 : SETTLE_MS,
    );
    return () => {
      clearTimeout(timer);
    };
  }, [meaning, settled]);
  return meaning === '' || settled === meaning;
}

/** A dialog's Cancel and its default button. */
export function DialogButtons({
  confirm,
  disabled = false,
  busy = false,
  onConfirm,
  onCancel,
}: {
  confirm: string;
  disabled?: boolean;
  /**
   * Its answer is awaited: a second press does nothing. Unlike `disabled` it keeps the focus, so
   * Escape still reaches the dialog and not Settings under it.
   */
  busy?: boolean;
  onConfirm: () => void;
  onCancel: (() => void) | null;
}) {
  return (
    <div className="sidebar-confirm-buttons">
      {onCancel !== null && (
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
      )}
      <button
        type="button"
        data-default="true"
        disabled={disabled && !busy}
        aria-disabled={busy || undefined}
        onKeyDown={(event) => {
          // A held Enter presses it once.
          if (event.key === 'Enter' && event.repeat) event.preventDefault();
        }}
        onClick={() => {
          if (!busy) onConfirm();
        }}
      >
        {confirm}
      </button>
    </div>
  );
}
