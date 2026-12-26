// The labelled controls and the sheet the Agents & skills page is built from.
import { useEffect, useId, useRef, type ReactNode } from 'react';
import { Icon } from '../../theme/Icon.tsx';
import { QuietScroll } from '../scrollbar/QuietScroll.tsx';

export function TextInput({
  label,
  value,
  onChange,
  placeholder,
  list,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  /** The id of a `datalist` of suggestions. */
  list?: string;
}) {
  return (
    <label className="library-field">
      <span>{label}</span>
      <input
        type="text"
        className="library-input"
        placeholder={placeholder}
        value={value}
        spellCheck={false}
        list={list}
        onChange={(event) => {
          onChange(event.target.value);
        }}
      />
    </label>
  );
}

export function TextArea({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <label className="library-field">
      <span>{label}</span>
      <textarea
        className="library-input"
        rows={Math.min(6, Math.max(1, value.split('\n').length))}
        value={value}
        spellCheck={false}
        onChange={(event) => {
          onChange(event.target.value);
        }}
      />
    </label>
  );
}

export function NumberInput({
  label,
  value,
  onChange,
}: {
  label: string;
  value: number;
  onChange: (value: number) => void;
}) {
  // One saved by hand can be higher.
  const max = Math.max(8, value);
  return (
    <label className="library-field">
      <span>{label}</span>
      <input
        type="number"
        className="library-input"
        min={1}
        max={max}
        value={value}
        onChange={(event) => {
          const next = Number.parseInt(event.target.value, 10);
          if (Number.isFinite(next)) onChange(Math.min(max, Math.max(1, next)));
        }}
      />
    </label>
  );
}

export function Select({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: string;
  options: readonly { readonly value: string; readonly title: string }[];
  onChange: (value: string) => void;
}) {
  return (
    <label className="library-field">
      <span>{label}</span>
      <select
        className="library-input"
        value={value}
        onChange={(event) => {
          onChange(event.target.value);
        }}
      >
        {options.map((option) => (
          <option key={option.value} value={option.value}>
            {option.title}
          </option>
        ))}
      </select>
    </label>
  );
}

export function Checkbox({
  label,
  checked,
  onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="library-checkbox">
      <input
        type="checkbox"
        checked={checked}
        onChange={(event) => {
          onChange(event.target.checked);
        }}
      />
      <span>{label}</span>
    </label>
  );
}

/** A line about what was done, or why it was not, until it is dismissed. */
export function Notice({
  text,
  isError = false,
  onDismiss,
}: {
  text: string;
  isError?: boolean;
  onDismiss: () => void;
}) {
  return (
    <div className="library-notice" data-error={isError} role={isError ? 'alert' : 'status'}>
      {isError && <Icon name="exclamationmark.triangle.fill" size={12} />}
      <span>{text}</span>
      <button
        type="button"
        className="library-icon-button"
        aria-label="Dismiss"
        title="Dismiss"
        onClick={onDismiss}
      >
        <Icon name="xmark" size={12} />
      </button>
    </div>
  );
}

/**
 * A modal panel with a title, a form, and Cancel beside the button that submits it. Escape cancels;
 * Enter in a text field submits while `canSubmit`. Focus goes back to where it was.
 */
export function Sheet({
  title,
  canSubmit = true,
  submitTitle,
  isDestructive = false,
  error = null,
  onCancel,
  onSubmit,
  children,
}: {
  title: string;
  canSubmit?: boolean;
  submitTitle: string;
  isDestructive?: boolean;
  error?: string | null;
  /** Null: nothing to cancel, so there is only the one button. */
  onCancel: (() => void) | null;
  onSubmit: () => void;
  children?: ReactNode;
}) {
  const titleId = useId();
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const before = document.activeElement;
    panel.current?.querySelector<HTMLElement>('input, select, button')?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected) before.focus();
    };
  }, []);
  return (
    <div className="library-sheet-backdrop">
      <div
        className="library-sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        ref={panel}
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            (onCancel ?? onSubmit)();
          } else if (
            event.key === 'Enter' &&
            event.target instanceof HTMLInputElement &&
            canSubmit
          ) {
            event.preventDefault();
            onSubmit();
          }
        }}
      >
        <h2 id={titleId}>{title}</h2>
        {children !== undefined && (
          <QuietScroll className="library-sheet-form-host" axis="y">
            <div className="library-sheet-form">{children}</div>
          </QuietScroll>
        )}
        {error !== null && (
          <p className="library-error" role="alert">
            {error}
          </p>
        )}
        <div className="library-sheet-actions">
          {onCancel !== null && (
            <button type="button" className="library-button" onClick={onCancel}>
              Cancel
            </button>
          )}
          <button
            type="button"
            className="library-button"
            data-tone={isDestructive ? 'destructive' : 'primary'}
            disabled={!canSubmit}
            onClick={onSubmit}
          >
            {submitTitle}
          </button>
        </div>
      </div>
    </div>
  );
}
