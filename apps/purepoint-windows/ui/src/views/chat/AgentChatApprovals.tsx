// Approval, question and plan cards (Approvals.dc.html; CHAT-4.2): "Run this command?" with the
// command, "Edit" with the diff preview, "{Tool}?", a question with its choices and "Something
// else…", and a plan with "Start building" / "Keep planning". The buttons are the agent's own
// options: exactly one primary, Deny at the right (model/agentChatSession `approvalCard`).
import { useId, useState } from 'react';
import { collectAnswers } from '../../model/conversation.ts';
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

function QuestionCard({
  request,
  title,
  mcp,
  disabled,
  onDecide,
}: {
  request: RuntimeRequest;
  title: string;
  /** An MCP server's form: its header, and Send / Decline / Cancel. */
  mcp: McpQuestion | null;
  disabled: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const titleId = useId();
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
    <div
      className="agent-chat-approval"
      data-testid="agent-chat-request"
      role={mcp === null ? undefined : 'group'}
      aria-labelledby={mcp === null ? undefined : titleId}
    >
      {mcp !== null && <McpHeader id={titleId} mcp={mcp} />}
      {questions.map((question, index) => (
        <fieldset key={question.id} className="agent-chat-question">
          <legend className="agent-chat-sr-only">{question.question}</legend>
          {mcp === null ? (
            <div className="agent-chat-approval-title" aria-hidden="true">
              {index === 0 && <PurePointLogo size={22} />}
              <span>{index === 0 ? title : question.question}</span>
            </div>
          ) : (
            <div className="agent-chat-field-label" aria-hidden="true">
              {question.header ?? question.question}
            </div>
          )}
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
              // A secret answer (a password or key, Codex's isSecret) is masked and never offered
              // to autofill; the transcript only records that it was answered.
              type={question.secret === true ? 'password' : 'text'}
              autoComplete={question.secret === true ? 'off' : undefined}
              spellCheck={question.secret === true ? false : undefined}
              aria-label={
                (mcp !== null || question.secret === true) && question.options.length === 0
                  ? (question.header ?? question.question)
                  : 'Something else'
              }
              placeholder={
                (mcp !== null || question.secret === true) && question.options.length === 0
                  ? undefined
                  : 'Something else…'
              }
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
          {mcp === null ? 'Answer' : 'Send'}
        </button>
        {mcp !== null && (
          <>
            <button
              type="button"
              className="agent-chat-approval-button"
              disabled={disabled}
              onClick={() => {
                onDecide({ option_id: 'decline' });
              }}
            >
              Decline
            </button>
            <span className="agent-chat-spacer" />
            <button
              type="button"
              className="agent-chat-approval-button"
              data-role="quiet"
              disabled={disabled}
              onClick={() => {
                onDecide({ option_id: 'cancel' });
              }}
            >
              Cancel
            </button>
          </>
        )}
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
    return (
      <QuestionCard
        request={request}
        title={card.title}
        mcp={mcp}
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
