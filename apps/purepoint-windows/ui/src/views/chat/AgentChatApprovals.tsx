// Approval, question and plan cards (Approvals.dc.html; CHAT-4.2): "Run this command?" with the
// command, "Edit" with the diff preview, "{Tool}?", a question with its choices and "Something
// else…", and a plan with "Start building" / "Keep planning". The buttons are the agent's own
// options: exactly one primary, Deny at the right (model/agentChatSession `approvalCard`).
import { useState } from 'react';
import { collectAnswers } from '../../model/conversation.ts';
import {
  type ApprovalButton,
  approvalCard,
  approvalFileChange,
  planSteps,
} from '../../model/agentChatSession.ts';
import { diffRowCounts, diffRows, relativeToRoot } from '../../model/agentChatTranscript.ts';
import type { Decision, Item, RuntimeRequest } from '../../protocol';
import { PurePointLogo } from '../../theme/PurePointLogo.tsx';
import { DiffCounts, DiffLines } from './AgentChatCards.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

function Buttons({
  buttons,
  disabled,
  onDecide,
}: {
  buttons: readonly ApprovalButton[];
  disabled: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const allow = buttons.filter((button) => button.role !== 'deny');
  const deny = buttons.filter((button) => button.role === 'deny');
  const render = (button: ApprovalButton) => (
    <button
      key={button.option.id}
      type="button"
      className="agent-chat-approval-button"
      data-role={button.role}
      disabled={disabled}
      onClick={() => {
        onDecide({ option_id: button.option.id });
      }}
    >
      {button.label}
    </button>
  );
  return (
    <div className="agent-chat-approval-buttons">
      {allow.map(render)}
      <span className="agent-chat-spacer" />
      {deny.map(render)}
    </div>
  );
}

function QuestionCard({
  request,
  title,
  disabled,
  onDecide,
}: {
  request: RuntimeRequest;
  title: string;
  disabled: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const questions = request.questions ?? [];
  const answers = collectAnswers(request, picked, typed);
  const complete = questions.length > 0 && Object.keys(answers).length === questions.length;

  const toggle = (questionId: string, label: string, multi: boolean) => {
    setPicked((current) => {
      const chosen = current[questionId] ?? [];
      const next = chosen.includes(label)
        ? chosen.filter((value) => value !== label)
        : multi
          ? [...chosen, label]
          : [label];
      return { ...current, [questionId]: next };
    });
  };

  return (
    <div className="agent-chat-approval" data-testid="agent-chat-request">
      {questions.map((question, index) => (
        <fieldset key={question.id} className="agent-chat-question">
          <legend className="agent-chat-sr-only">{question.question}</legend>
          <div className="agent-chat-approval-title" aria-hidden="true">
            {index === 0 && <PurePointLogo size={22} />}
            <span>{index === 0 ? title : question.question}</span>
          </div>
          {question.options.map((option) => {
            const isPicked = (picked[question.id] ?? []).includes(option.label);
            return (
              <label key={option.label} className="agent-chat-choice" data-picked={isPicked}>
                <input
                  type={question.multi_select ? 'checkbox' : 'radio'}
                  name={`${request.id}:${question.id}`}
                  checked={isPicked}
                  disabled={disabled}
                  onChange={() => {
                    toggle(question.id, option.label, question.multi_select);
                  }}
                />
                <span className="agent-chat-choice-text">
                  <span className="agent-chat-choice-label">{option.label}</span>
                  {(option.description ?? '') !== '' && (
                    <span className="agent-chat-choice-detail">{option.description}</span>
                  )}
                </span>
              </label>
            );
          })}
          {(question.allow_custom || question.options.length === 0) && (
            <input
              className="agent-chat-something-else"
              type="text"
              aria-label="Something else"
              placeholder="Something else…"
              value={typed[question.id] ?? ''}
              disabled={disabled}
              onChange={(event) => {
                setTyped((current) => ({ ...current, [question.id]: event.target.value }));
              }}
            />
          )}
        </fieldset>
      ))}
      <div className="agent-chat-approval-buttons">
        <button
          type="button"
          className="agent-chat-approval-button"
          data-role="primary"
          disabled={disabled || !complete}
          onClick={() => {
            onDecide({ answers });
          }}
        >
          Answer
        </button>
      </div>
    </div>
  );
}

/** An approval, question or plan the agent is waiting on, answered with its own options. */
export function AgentChatRequestCard({
  request,
  items,
  root,
  isAnswering,
  onDecide,
}: {
  request: RuntimeRequest;
  items: readonly Item[];
  root: string | null;
  isAnswering: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const card = approvalCard(request);
  if (card.kind === 'question') {
    return (
      <QuestionCard
        request={request}
        title={card.title}
        disabled={isAnswering}
        onDecide={onDecide}
      />
    );
  }
  const detail = (request.detail ?? '').trim();
  if (card.kind === 'edit') {
    const change = approvalFileChange(request, items);
    const rows = change === null ? [] : diffRows(change);
    const counts = diffRowCounts(rows);
    return (
      <div
        className="agent-chat-approval agent-chat-approval-edit"
        data-testid="agent-chat-request"
      >
        <div className="agent-chat-approval-title">
          <PurePointLogo size={22} />
          <span>{card.title}</span>
          {change !== null && (
            <>
              <span className="agent-chat-mono agent-chat-ellipsis" title={change.path}>
                {relativeToRoot(change.path, root)}
              </span>
              <DiffCounts added={counts.added} removed={counts.removed} />
            </>
          )}
        </div>
        {change !== null && rows.length > 0 ? (
          <div className="agent-chat-approval-diff">
            <QuietScrollLayer axis="y" />
            <DiffLines rows={rows.slice(0, 400)} path={change.path} />
          </div>
        ) : (
          detail !== '' && (
            <pre className="agent-chat-approval-command">
              <QuietScrollLayer axis="x" />
              {detail}
            </pre>
          )
        )}
        <Buttons buttons={card.buttons} disabled={isAnswering} onDecide={onDecide} />
      </div>
    );
  }
  if (card.kind === 'plan') {
    const steps = planSteps(detail);
    return (
      <div className="agent-chat-approval" data-testid="agent-chat-request">
        <div className="agent-chat-approval-title">
          <PurePointLogo size={22} />
          <span>{card.title}</span>
        </div>
        {steps === null ? (
          detail !== '' && (
            <div className="agent-chat-approval-plan">
              <ChatMarkdown text={detail} />
            </div>
          )
        ) : (
          <ol className="agent-chat-approval-steps">
            {steps.map((step, index) => (
              <li key={index}>
                <ChatMarkdown text={step} />
              </li>
            ))}
          </ol>
        )}
        <Buttons buttons={card.buttons} disabled={isAnswering} onDecide={onDecide} />
      </div>
    );
  }
  return (
    <div className="agent-chat-approval" data-testid="agent-chat-request">
      <div className="agent-chat-approval-title">
        <PurePointLogo size={22} />
        <span>{card.title}</span>
      </div>
      {detail !== '' &&
        (card.kind === 'command' ? (
          <pre className="agent-chat-approval-command">
            <QuietScrollLayer axis="x" />
            {detail}
          </pre>
        ) : (
          <div className="agent-chat-approval-detail">{detail}</div>
        ))}
      <Buttons buttons={card.buttons} disabled={isAnswering} onDecide={onDecide} />
    </div>
  );
}
