// The plan panel (Conversation.dc.html; CHAT-4.2): "Plan", "3 of 5", the progress bar and each
// step done, active or to do. Beside the transcript when the pane is wide enough for both; else a
// "Plan · 3 of 5" chip above the composer that opens it as a popover (CHATUI-008).
import { useEffect, useRef, useState } from 'react';
import type { PlanProgress, PlanStepState } from '../../model/agentChatTranscript.ts';
import { ChatIcon } from './agentChatParts.tsx';

/** Transcript 720 + gap 32 + panel 240 + padding 48: below this the panel becomes a chip. */
export const PLAN_PANEL_MIN_WIDTH = 1040;

function StepMark({ state }: { state: PlanStepState }) {
  switch (state) {
    case 'done':
      return <ChatIcon name="check" size={16} strokeWidth={2.4} className="agent-chat-plan-done" />;
    case 'active':
      return (
        <svg
          width="16"
          height="16"
          viewBox="0 0 24 24"
          aria-hidden="true"
          className="agent-chat-plan-active"
        >
          <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="2.4" />
          <circle cx="12" cy="12" r="3" fill="currentColor" />
        </svg>
      );
    case 'todo':
      return (
        <svg
          width="16"
          height="16"
          viewBox="0 0 24 24"
          aria-hidden="true"
          className="agent-chat-plan-todo"
        >
          <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="2" />
        </svg>
      );
  }
}

const STATE_LABEL: Record<PlanStepState, string> = {
  done: 'done',
  active: 'in progress',
  todo: 'to do',
};

export function PlanPanel({ plan }: { plan: PlanProgress }) {
  const share = plan.total === 0 ? 0 : (plan.done / plan.total) * 100;
  return (
    <div className="agent-chat-plan" data-testid="agent-chat-plan">
      <div className="agent-chat-plan-head">
        <span className="agent-chat-plan-title">Plan</span>
        <span className="agent-chat-meta">
          {plan.done} of {plan.total}
        </span>
      </div>
      <div
        className="agent-chat-plan-bar"
        role="progressbar"
        aria-label="Plan"
        aria-valuemin={0}
        aria-valuemax={plan.total}
        aria-valuenow={plan.done}
      >
        <div className="agent-chat-plan-bar-fill" style={{ width: `${String(share)}%` }} />
      </div>
      <ol className="agent-chat-plan-steps">
        {plan.steps.map((step, index) => (
          <li key={index} className="agent-chat-plan-step" data-state={step.state}>
            <StepMark state={step.state} />
            <span>
              {step.text}
              <span className="agent-chat-sr-only"> ({STATE_LABEL[step.state]})</span>
            </span>
          </li>
        ))}
      </ol>
    </div>
  );
}

/** "Plan · 3 of 5", opening the panel above it. */
export function PlanChip({ plan }: { plan: PlanProgress }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (event: MouseEvent) => {
      if (!anchor.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener('mousedown', close);
    return () => {
      document.removeEventListener('mousedown', close);
    };
  }, [open]);
  return (
    <span className="agent-chat-menu-anchor" ref={anchor}>
      <button
        type="button"
        className="agent-chat-chip"
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => {
          setOpen((value) => !value);
        }}
      >
        <ChatIcon name="list" size={13} />
        Plan · {plan.done} of {plan.total}
      </button>
      {open && (
        <div
          className="agent-chat-popover agent-chat-plan-popover"
          role="dialog"
          aria-label="Plan"
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.stopPropagation();
              setOpen(false);
            }
          }}
        >
          <PlanPanel plan={plan} />
        </div>
      )}
    </span>
  );
}
