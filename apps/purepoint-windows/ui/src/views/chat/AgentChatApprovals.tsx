// Approval, question and plan cards (Approvals.dc.html; CHAT-4.2): "Run this command?" with the
// command, "Edit" with the diff preview, "{Tool}?", the agent's questions (and an MCP server's
// form) one per page, and a plan with "Start building" / "Keep planning". The buttons are the agent's own
// options: exactly one primary, Deny at the right (model/agentChatSession `approvalCard`).
import { useEffect, useId, useRef, useState } from 'react';
import {
  advancesOnPick,
  collectAnswers,
  pickChoice,
  questionCounter,
  questionShortcut,
  questionSteps,
} from '../../model/conversation.ts';
import { type McpQuestion, mcpQuestion, webResultDomain } from '../../model/agentChatItems.ts';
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
import { ChatIcon } from './agentChatParts.tsx';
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

function McpHeader({ id, mcp }: { id: string; mcp: McpQuestion }) {
  return (
    <>
      <div className="agent-chat-approval-title">
        <PurePointLogo size={22} />
        <span id={id}>{mcp.title}</span>
        <span className="agent-chat-server-chip">{mcp.server}</span>
      </div>
      {mcp.message !== null && <p className="agent-chat-approval-message">{mcp.message}</p>}
    </>
  );
}

/** How long a single-choice pick shows before the next page slides in. */
const ADVANCE_DELAY_MS = 200;

/**
 * The agent's questions, one per page (question-card-paginated, direction A): the question's
 * short header with "n of m" and a bar per question, the question and its options as plain
 * numbered rows with "Something else…" last, and Skip, Back and Next or Answer. A single-choice
 * pick moves on by itself; 1–9 picks, Enter goes on and Escape goes back. An MCP server's form
 * pages through its fields the same way, under the server's header, with Decline / Cancel and Send.
 * A secret answer (a password or key, Codex's isSecret) is masked.
 */
function QuestionCard({
  request,
  mcp,
  disabled,
  onDecide,
}: {
  request: RuntimeRequest;
  /** An MCP server's form: its header, and Decline / Cancel / Send. */
  mcp: McpQuestion | null;
  disabled: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const titleId = useId();
  const questions = request.questions ?? [];
  const [page, setPage] = useState(0);
  const [direction, setDirection] = useState<'forward' | 'back' | null>(null);
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const card = useRef<HTMLDivElement>(null);
  const advance = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (advance.current !== null) window.clearTimeout(advance.current);
    },
    [],
  );

  const question = questions[page];
  const isLast = page >= questions.length - 1;
  const answers = collectAnswers(request, picked, typed);
  const complete = questions.length > 0 && Object.keys(answers).length === questions.length;
  const pageAnswered = question !== undefined && answers[question.id] !== undefined;
  const canGoOn = !disabled && (isLast ? complete : pageAnswered);
  const counter = questionCounter(page, questions.length);
  const secret = question?.secret === true;
  // A form field's label, else the agent's question.
  const label =
    question === undefined
      ? ''
      : mcp !== null && (question.header ?? '') !== ''
        ? (question.header ?? '')
        : question.question;
  // A lone field of a form, or a secret, is labelled by its own question, not "Something else".
  const ownField =
    question !== undefined && question.options.length === 0 && (mcp !== null || secret);

  const go = (target: number) => {
    if (advance.current !== null) window.clearTimeout(advance.current);
    advance.current = null;
    if (target < 0 || target >= questions.length || target === page) return;
    setDirection(target > page ? 'forward' : 'back');
    setPage(target);
  };
  const goOn = () => {
    if (!canGoOn) return;
    if (isLast) onDecide({ answers });
    else go(page + 1);
  };
  const pick = (label: string) => {
    if (question === undefined || disabled) return;
    setPicked((current) => ({
      ...current,
      [question.id]: pickChoice(question, current[question.id] ?? [], label),
    }));
    if (!question.multi_select) setTyped((current) => ({ ...current, [question.id]: '' }));
    card.current?.focus();
    if (!advancesOnPick(question, page, questions.length)) return;
    if (advance.current !== null) window.clearTimeout(advance.current);
    const next = page + 1;
    advance.current = window.setTimeout(() => {
      advance.current = null;
      setDirection('forward');
      setPage(next);
    }, ADVANCE_DELAY_MS);
  };

  return (
    <div
      ref={card}
      className="agent-chat-approval agent-chat-question-card"
      data-testid="agent-chat-request"
      role={mcp === null ? undefined : 'group'}
      aria-labelledby={mcp === null ? undefined : titleId}
      tabIndex={-1}
      onKeyDown={(event) => {
        if (event.target instanceof HTMLInputElement) {
          if (event.key === 'Enter') goOn();
          return;
        }
        const index =
          question === undefined ? null : questionShortcut(event.key, question.options.length);
        if (index !== null && question !== undefined) {
          const option = question.options[index];
          if (option !== undefined) pick(option.label);
        } else if (event.key === 'Enter') {
          if (event.target !== event.currentTarget) return;
          event.preventDefault();
          goOn();
        } else if (event.key === 'Escape' && page > 0) {
          event.preventDefault();
          go(page - 1);
        }
      }}
    >
      <div className="agent-chat-question-head">
        <PurePointLogo size={20} />
        {mcp !== null ? (
          <>
            <span id={titleId} className="agent-chat-question-topic">
              {mcp.title}
            </span>
            <span className="agent-chat-server-chip">{mcp.server}</span>
          </>
        ) : (
          question !== undefined && (
            <span className="agent-chat-question-topic">
              {(question.header ?? '') === '' ? 'Question' : question.header}
            </span>
          )
        )}
        <span className="agent-chat-spacer" />
        {counter !== null && (
          <>
            <span className="agent-chat-question-count">{counter}</span>
            <span className="agent-chat-question-progress" aria-hidden="true">
              {questionSteps(questions, page, picked, typed).map((step, index) => (
                <i key={index} data-step={step} />
              ))}
            </span>
          </>
        )}
      </div>
      {mcp?.message != null && <p className="agent-chat-question-message">{mcp.message}</p>}
      {question !== undefined && (
        <div
          key={page}
          className="agent-chat-question-page"
          data-direction={direction ?? undefined}
        >
          <p className="agent-chat-question-text">{label}</p>
          {question.multi_select && (
            <p className="agent-chat-question-hint">Pick any that apply.</p>
          )}
          <div
            className="agent-chat-question-options"
            role={
              question.options.length === 0
                ? undefined
                : question.multi_select
                  ? 'group'
                  : 'radiogroup'
            }
            aria-label={question.options.length === 0 ? undefined : label}
          >
            {question.options.map((option, index) => {
              const isPicked = (picked[question.id] ?? []).includes(option.label);
              return (
                <button
                  key={option.label}
                  type="button"
                  className="agent-chat-choice"
                  role={question.multi_select ? 'checkbox' : 'radio'}
                  aria-checked={isPicked}
                  data-multi={question.multi_select}
                  disabled={disabled}
                  onClick={() => {
                    pick(option.label);
                  }}
                >
                  <span className="agent-chat-choice-key" aria-hidden="true">
                    {isPicked && question.multi_select ? '✓' : index < 9 ? index + 1 : ''}
                  </span>
                  <span className="agent-chat-choice-text">
                    <span className="agent-chat-choice-label">{option.label}</span>
                    {(option.description ?? '') !== '' && (
                      <span className="agent-chat-choice-detail">{option.description}</span>
                    )}
                  </span>
                </button>
              );
            })}
            {(question.allow_custom || question.options.length === 0) && (
              <label
                className="agent-chat-something-else"
                data-filled={(typed[question.id] ?? '').trim() !== ''}
              >
                <span className="agent-chat-choice-key" aria-hidden="true">
                  ✎
                </span>
                <input
                  // A secret answer is masked and never offered to autofill; the transcript
                  // only records that it was answered.
                  type={secret ? 'password' : 'text'}
                  autoComplete={secret ? 'off' : undefined}
                  spellCheck={secret ? false : undefined}
                  aria-label={ownField ? label : 'Something else'}
                  placeholder={ownField ? undefined : 'Something else…'}
                  value={typed[question.id] ?? ''}
                  disabled={disabled}
                  onChange={(event) => {
                    const value = event.target.value;
                    setTyped((current) => ({ ...current, [question.id]: value }));
                    if (!question.multi_select && value.trim() !== '') {
                      setPicked((current) => ({ ...current, [question.id]: [] }));
                    }
                  }}
                />
              </label>
            )}
          </div>
        </div>
      )}
      <div className="agent-chat-question-foot">
        {mcp === null ? (
          <button
            type="button"
            className="agent-chat-approval-button"
            data-role="deny"
            disabled={disabled}
            onClick={() => {
              onDecide({});
            }}
          >
            Skip
          </button>
        ) : (
          <>
            <button
              type="button"
              className="agent-chat-approval-button"
              data-role="deny"
              disabled={disabled}
              onClick={() => {
                onDecide({ option_id: 'decline' });
              }}
            >
              Decline
            </button>
            <button
              type="button"
              className="agent-chat-approval-button"
              data-role="deny"
              disabled={disabled}
              onClick={() => {
                onDecide({ option_id: 'cancel' });
              }}
            >
              Cancel
            </button>
          </>
        )}
        <span className="agent-chat-spacer" />
        {page > 0 && (
          <button
            type="button"
            className="agent-chat-approval-button"
            data-role="deny"
            disabled={disabled}
            onClick={() => {
              go(page - 1);
            }}
          >
            Back
          </button>
        )}
        <button
          type="button"
          className="agent-chat-approval-button"
          data-role="primary"
          disabled={!canGoOn}
          onClick={goOn}
        >
          {isLast ? (mcp === null ? 'Answer' : 'Send') : 'Next'}
        </button>
      </div>
    </div>
  );
}

/**
 * An MCP server's page to open (URL elicitation): "Open sign-in page", then "Waiting for sign-in
 * in your browser…" with "Open again", and the agent's own Done / Decline / Cancel.
 */
function SignInCard({
  request,
  mcp,
  disabled,
  onDecide,
  openUrl,
}: {
  request: RuntimeRequest;
  mcp: McpQuestion;
  disabled: boolean;
  onDecide: (decision: Decision) => void;
  openUrl: (url: string) => void;
}) {
  const titleId = useId();
  const [opened, setOpened] = useState(false);
  const url = request.url ?? '';
  const options = request.options ?? [];
  const done = options.find((option) => option.id === 'accept');
  const decline = options.find((option) => option.id === 'decline');
  const cancel = options.find((option) => option.id === 'cancel');
  const open = () => {
    openUrl(url);
    setOpened(true);
  };
  const choose = (id: string) => {
    onDecide({ option_id: id });
  };
  return (
    <div
      className="agent-chat-approval"
      data-testid="agent-chat-request"
      role="group"
      aria-labelledby={titleId}
    >
      <McpHeader id={titleId} mcp={mcp} />
      {opened ? (
        <div className="agent-chat-sign-in-wait" role="status">
          <span className="agent-chat-status-spinner" aria-hidden="true" />
          Waiting for sign-in in your browser…
        </div>
      ) : (
        <div className="agent-chat-url-box" title={url}>
          <ChatIcon name="globe" size={14} />
          <span>{webResultDomain(url)}</span>
        </div>
      )}
      <div className="agent-chat-approval-buttons">
        {opened && done !== undefined && (
          <button
            type="button"
            className="agent-chat-approval-button"
            data-role="primary"
            disabled={disabled}
            onClick={() => {
              choose(done.id);
            }}
          >
            {done.label}
          </button>
        )}
        <button
          type="button"
          className="agent-chat-approval-button"
          data-role={opened ? undefined : 'primary'}
          disabled={disabled}
          onClick={open}
        >
          {opened ? 'Open again' : 'Open sign-in page'}
        </button>
        {decline !== undefined && (
          <button
            type="button"
            className="agent-chat-approval-button"
            disabled={disabled}
            onClick={() => {
              choose(decline.id);
            }}
          >
            {decline.label}
          </button>
        )}
        <span className="agent-chat-spacer" />
        {cancel !== undefined && (
          <button
            type="button"
            className="agent-chat-approval-button"
            data-role="quiet"
            disabled={disabled}
            onClick={() => {
              choose(cancel.id);
            }}
          >
            {cancel.label}
          </button>
        )}
      </div>
    </div>
  );
}

/** An approval, question or plan the agent is waiting on, answered with its own options. */

/** The safety check's reason under the heading: warning colour, wrapped, selectable. */
function ReasonLine({ reason }: { reason: string | null }) {
  return reason === null ? null : <p className="agent-chat-approval-reason">{reason}</p>;
}
export function AgentChatRequestCard({
  request,
  items,
  root,
  isAnswering,
  onDecide,
  openUrl,
}: {
  request: RuntimeRequest;
  items: readonly Item[];
  root: string | null;
  isAnswering: boolean;
  onDecide: (decision: Decision) => void;
  /** Open an MCP server's sign-in page in the browser. */
  openUrl: (url: string) => void;
}) {
  const mcp = mcpQuestion(request);
  if (mcp?.kind === 'url') {
    return (
      <SignInCard
        request={request}
        mcp={mcp}
        disabled={isAnswering}
        onDecide={onDecide}
        openUrl={openUrl}
      />
    );
  }
  const card = approvalCard(request);
  if (card.kind === 'question') {
    return <QuestionCard request={request} mcp={mcp} disabled={isAnswering} onDecide={onDecide} />;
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
        <ReasonLine reason={card.reason} />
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
        <ReasonLine reason={card.reason} />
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
      <ReasonLine reason={card.reason} />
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
