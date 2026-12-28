// A modal sheet with a title and Done (SwiftUI `.sheet`): the mesh invite sheet and the Point
// Guard chat's sheets use it.
import { type ReactNode, useLayoutEffect, useRef } from 'react';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
import './modalSheet.css';

/** A modal sheet with a title and Done (Escape closes it). */
export function ModalSheet({
  title,
  onDone,
  children,
  testId,
  width = 620,
  doneTitle = 'Done',
  closesOutside = true,
}: {
  title: string;
  onDone: () => void;
  children: ReactNode;
  testId?: string;
  width?: number;
  doneTitle?: string;
  /** Whether a click beside it closes it too. */
  closesOutside?: boolean;
}) {
  const sheet = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    sheet.current?.focus();
  }, []);
  return (
    <div
      className="modal-sheet-backdrop"
      onPointerDown={(event) => {
        if (closesOutside && event.target === event.currentTarget) onDone();
      }}
    >
      <div
        ref={sheet}
        tabIndex={-1}
        className="modal-sheet"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid={testId}
        style={{ width }}
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onDone();
          }
        }}
      >
        <div className="modal-sheet-header">
          <h2>{title}</h2>
          <button type="button" className="modal-sheet-done" onClick={onDone}>
            {doneTitle}
          </button>
        </div>
        <div className="modal-sheet-body">
          <QuietScrollLayer axis="both" />
          {children}
        </div>
      </div>
    </div>
  );
}
