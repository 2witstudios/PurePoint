// Port of apps/shared/AgentChat/AgentChatView.swift (with its Mac host, Views/Chat/AgentChatPane.swift): a chat agent's
// pane. The daemon delivers Claude Code, Codex and every ACP agent in one shape (`Snapshot`), so
// this one view serves them all: the conversation, anything it is waiting on, and a composer.
//
// Difference from Swift: the conversation is caught up by polling for changes
// (state/agentConversation.ts), not streamed.
import { type KeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';
import {
  agentProductName,
  collectAnswers,
  diffCounts,
  isConversationRunning,
  isConversationStarting,
  turnFailureText,
} from '../../model/conversation.ts';
import type { Decision, FileChange, Item, RuntimeRequest } from '../../protocol';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import { useAgentConversation } from '../../state/agentConversation.ts';
import { useAppState } from '../shell/appContext.ts';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import './agentChat.css';

const COMMAND_LINES = 8;
const DIFF_LINES = 24;

export interface AgentChatViewProps {
  agentId: string;
  agentName: string;
  agentType: string;
  client: DaemonRequester | null;
  autoFocus?: boolean | undefined;
  onFocus?: (() => void) | undefined;
}

/** The pane as the grid mounts it: the agent and its daemon come from the app state. */
export function AgentChatPane({
  agentId,
  autoFocus,
  onFocus,
}: {
  agentId: string;
  autoFocus?: boolean | undefined;
  onFocus?: (() => void) | undefined;
}) {
  const app = useAppState();
  const agent = app.agent(agentId);
  return (
    <AgentChatView
      agentId={agentId}
      agentName={agent === null ? agentId : agent.name === '' ? agent.id : agent.name}
      agentType={agent?.agentType ?? ''}
      client={app.client(agentId)}
      autoFocus={autoFocus}
      onFocus={onFocus}
    />
  );
}

export function AgentChatView({
  agentId,
  agentName,
  agentType,
  client,
  autoFocus = false,
  onFocus,
}: AgentChatViewProps) {
  const conversation = useAgentConversation(agentId, client);
  const { snapshot } = conversation;
  const [draft, setDraft] = useState('');
  const scroller = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const pinned = useRef(true);
  const running = isConversationRunning(snapshot);
  const items = snapshot?.items ?? [];
  const requests = snapshot?.requests ?? [];
  const product = agentProductName(agentType);

  useEffect(() => {
    if (autoFocus) input.current?.focus();
  }, [autoFocus]);

  // Follow new content unless the person scrolled up to read.
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element !== null && pinned.current) element.scrollTop = element.scrollHeight;
  }, [snapshot?.revision]);

  const submit = () => {
    const text = draft.trim();
    if (text === '') return;
    setDraft('');
    pinned.current = true;
    void conversation.send(text).then((sent) => {
      // Nothing was sent: give the text back rather than lose it.
      if (!sent) setDraft((current) => (current === '' ? text : current));
    });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      submit();
    }
  };

  const canSend = draft.trim() !== '';
  const canStop = running && (snapshot?.capabilities.interrupt ?? false) && !canSend;
  const model = snapshot?.thread.model;
  const starting = isConversationStarting(snapshot);
  const omitted = snapshot?.omitted_items ?? 0;
  const turnError = turnFailureText(snapshot?.turn, agentType);

  return (
    <div className="agent-chat" data-testid="agent-chat" onMouseDown={onFocus}>
      {items.length === 0 && requests.length === 0 ? (
        <div className="agent-chat-empty">
          <div className="agent-chat-muted">{agentName}</div>
          <div className="agent-chat-muted agent-chat-small">
            Send a message to start. This chat runs on the account {product} is signed into.
          </div>
        </div>
      ) : (
        <div
          className="agent-chat-scroll"
          ref={scroller}
          onScroll={(event) => {
            const element = event.currentTarget;
            pinned.current = element.scrollHeight - element.scrollTop - element.clientHeight < 80;
          }}
        >
          <div className="agent-chat-column">
            {omitted > 0 && (
              <div className="agent-chat-muted agent-chat-small" role="note">
                {omitted} earlier {omitted === 1 ? 'item is' : 'items are'} not shown. Read the
                whole conversation with <code>pu chat {agentId}</code>.
              </div>
            )}
            {items.map((item) => (
              <ConversationItemView key={item.id} item={item} />
            ))}
            {requests.map((request) => (
              <ConversationRequestCard
                key={request.id}
                agentName={agentName}
                request={request}
                isAnswering={conversation.answering.has(request.id)}
                onDecide={(decision) => {
                  conversation.respond(request.id, decision);
                }}
              />
            ))}
            {running && requests.length === 0 && (
              <div className="agent-chat-muted agent-chat-small" role="status">
                {starting ? `Starting ${product}…` : `${agentName} is working…`}
              </div>
            )}
            {turnError !== null && (
              <div className="agent-chat-failed agent-chat-small" role="alert">
                {turnError}
              </div>
            )}
          </div>
        </div>
      )}
      {conversation.error !== null && (
        <div className="agent-chat-error" role="alert">
          {conversation.error}
        </div>
      )}
      <div className="agent-chat-composer-wrap">
        <div className="agent-chat-composer-column">
          <div className="agent-chat-composer">
            <textarea
              ref={input}
              rows={1}
              aria-label={`Message ${agentName}`}
              placeholder={running ? 'Queue a message…' : `Message ${agentName}…`}
              value={draft}
              onChange={(event) => {
                setDraft(event.target.value);
              }}
              onKeyDown={onKeyDown}
            />
            {canStop ? (
              <button
                type="button"
                className="agent-chat-send"
                data-stop="true"
                title="Stop this turn. The agent stays."
                onClick={conversation.interrupt}
              >
                Stop
              </button>
            ) : (
              <button
                type="button"
                className="agent-chat-send"
                aria-label="Send message"
                title="Send message (Enter)"
                disabled={!canSend}
                onClick={submit}
              >
                ↑
              </button>
            )}
          </div>
          <div className="agent-chat-footer">
            {[product, model, 'uses the account it is signed into']
              .filter((part): part is string => part !== undefined && part !== '')
              .join(' · ')}
          </div>
        </div>
      </div>
    </div>
  );
}

function statusClass(status: Item['status']): string {
  return status === 'failed' ? 'agent-chat-verb agent-chat-failed' : 'agent-chat-verb';
}

function ExpandableLines({
  lines,
  limit,
  fromEnd,
  render,
}: {
  lines: readonly string[];
  limit: number;
  /** Show the last `limit` lines (command output) rather than the first (a diff). */
  fromEnd: boolean;
  render: (lines: readonly string[]) => React.ReactNode;
}) {
  const [showAll, setShowAll] = useState(false);
  const shown = showAll ? lines : fromEnd ? lines.slice(-limit) : lines.slice(0, limit);
  return (
    <>
      {render(shown)}
      {lines.length > limit && (
        <button
          type="button"
          className="agent-chat-link"
          onClick={() => {
            setShowAll((value) => !value);
          }}
        >
          {showAll ? 'Show less' : `Show all ${String(lines.length)} lines`}
        </button>
      )}
    </>
  );
}

function CommandCard({ item }: { item: Extract<Item, { type: 'command' }> }) {
  const exit = item.exit_code ?? 0;
  const failed = item.status === 'failed' || exit !== 0;
  const verb =
    item.status === 'running'
      ? 'Running'
      : item.status === 'cancelled'
        ? 'Stopped'
        : failed
          ? 'Failed'
          : 'Ran';
  return (
    <div className="agent-chat-card" data-testid="agent-chat-command">
      <div className="agent-chat-card-header">
        <span className={failed ? 'agent-chat-verb agent-chat-failed' : 'agent-chat-verb'}>
          {verb}
        </span>
        <span className="agent-chat-mono">{item.command}</span>
        {exit !== 0 && <span className="agent-chat-muted">exit {exit}</span>}
      </div>
      {item.output !== '' && (
        <ExpandableLines
          lines={item.output.replace(/\n$/, '').split('\n')}
          limit={COMMAND_LINES}
          fromEnd
          render={(lines) => (
            <pre className="agent-chat-output agent-chat-mono agent-chat-muted">
              {lines.join('\n')}
            </pre>
          )}
        />
      )}
    </div>
  );
}

function FileChangeCard({ change, status }: { change: FileChange; status: Item['status'] }) {
  const { added, removed } = diffCounts(change.diff);
  const active = status === 'running';
  const verb =
    status === 'failed'
      ? 'Could not edit'
      : status === 'cancelled'
        ? 'Did not edit'
        : change.kind === 'add'
          ? active
            ? 'Creating'
            : 'Created'
          : change.kind === 'delete'
            ? active
              ? 'Deleting'
              : 'Deleted'
            : active
              ? 'Editing'
              : 'Edited';
  return (
    <div className="agent-chat-card" data-testid="agent-chat-file-change">
      <div className="agent-chat-card-header">
        <span className={statusClass(status)}>{verb}</span>
        <span className="agent-chat-mono" title={change.path}>
          {change.path}
        </span>
        <span style={{ color: 'var(--pp-addition-text)' }}>+{added}</span>
        <span style={{ color: 'var(--pp-deletion-text)' }}>−{removed}</span>
      </div>
      <ExpandableLines
        lines={change.diff.replace(/\n$/, '').split('\n')}
        limit={DIFF_LINES}
        fromEnd={false}
        render={(lines) => (
          <pre className="agent-chat-diff agent-chat-mono">
            {lines.map((line, index) => (
              <span
                key={index}
                className="agent-chat-diff-line"
                data-kind={line.startsWith('+') ? 'add' : line.startsWith('-') ? 'remove' : 'same'}
              >
                {line === '' ? ' ' : line}
              </span>
            ))}
          </pre>
        )}
      />
    </div>
  );
}

function toolVerb(category: string, running: boolean): string {
  switch (category) {
    case 'read':
      return running ? 'Reading' : 'Read';
    case 'search':
      return running ? 'Searching' : 'Searched';
    case 'fetch':
      return running ? 'Fetching' : 'Fetched';
    case 'agent':
      return running ? 'Delegating' : 'Delegated';
    case 'think':
      return 'Thought';
    default:
      return running ? 'Using' : 'Used';
  }
}

function ToolRow({ item }: { item: Extract<Item, { type: 'tool' }> }) {
  const label = (
    <>
      <span className={item.status === 'failed' ? 'agent-chat-failed' : 'agent-chat-muted'}>
        {toolVerb(item.category, item.status === 'running')}
      </span>{' '}
      <span className="agent-chat-mono">{item.title === '' ? item.name : item.title}</span>
      {item.status === 'failed' && <span className="agent-chat-failed"> failed</span>}
    </>
  );
  if (item.input === '' && item.output === '') {
    return <div className="agent-chat-tool">{label}</div>;
  }
  return (
    <details className="agent-chat-tool">
      <summary>{label}</summary>
      {item.input !== '' && (
        <pre className="agent-chat-output agent-chat-mono agent-chat-muted">
          {item.input.slice(0, 8000)}
        </pre>
      )}
      {item.output !== '' && (
        <pre className="agent-chat-output agent-chat-mono agent-chat-muted">
          {item.output.slice(0, 8000)}
        </pre>
      )}
    </details>
  );
}

const PLAN_MARK = { pending: '○', in_progress: '◐', completed: '✓' } as const;

/** One conversation item, drawn by what it is. */
export function ConversationItemView({ item }: { item: Item }) {
  switch (item.type) {
    case 'user_message':
      return <div className="agent-chat-user">{item.text}</div>;
    case 'assistant_message':
      return item.text === '' ? null : <ChatMarkdown text={item.text} />;
    case 'reasoning':
      // Some agents report that they thought without saying what.
      if (item.text === '' && item.status !== 'running') return null;
      return (
        <details className="agent-chat-reasoning agent-chat-muted">
          <summary>{item.status === 'running' ? 'Thinking…' : 'Thought'}</summary>
          <div style={{ whiteSpace: 'pre-wrap' }}>{item.text}</div>
        </details>
      );
    case 'command':
      return <CommandCard item={item} />;
    case 'file_change':
      return (
        <>
          {item.changes.map((change) => (
            <FileChangeCard key={change.path} change={change} status={item.status} />
          ))}
        </>
      );
    case 'tool':
      return <ToolRow item={item} />;
    case 'plan':
      return (
        <div className="agent-chat-plan">
          <div className="agent-chat-request-title agent-chat-muted">Plan</div>
          {item.entries.map((entry, index) => (
            <div key={index} className="agent-chat-plan-entry" data-status={entry.status}>
              <span aria-hidden="true">{PLAN_MARK[entry.status]}</span> {entry.text}
              <span className="sr-only"> ({entry.status.replace('_', ' ')})</span>
            </div>
          ))}
        </div>
      );
    case 'notice':
      return (
        <div
          className={
            item.level === 'error'
              ? 'agent-chat-failed agent-chat-small'
              : 'agent-chat-muted agent-chat-small'
          }
          role={item.level === 'error' ? 'alert' : undefined}
        >
          {item.text}
        </div>
      );
    default:
      // An item type this build does not know: show nothing.
      return null;
  }
}

/** An approval or question the agent is waiting on, with the controls to answer it. */
export function ConversationRequestCard({
  agentName,
  request,
  isAnswering,
  onDecide,
}: {
  agentName: string;
  request: RuntimeRequest;
  isAnswering: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const questions = request.questions ?? [];
  const options = request.options ?? [];
  const answers = collectAnswers(request, picked, typed);
  const complete = Object.keys(answers).length === questions.length;
  const heading =
    request.kind === 'question'
      ? `${agentName} has a question`
      : `${agentName} wants to: ${request.title.toLowerCase()}`;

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
    <div className="agent-chat-request" data-testid="agent-chat-request">
      <div className="agent-chat-request-title">{heading}</div>
      {(request.detail ?? '') !== '' && (
        <pre className="agent-chat-request-detail agent-chat-mono">{request.detail}</pre>
      )}
      {questions.length === 0 ? (
        <div className="agent-chat-buttons">
          {options.map((option) => (
            <button
              key={option.id}
              type="button"
              className="agent-chat-button"
              data-primary={option.kind === 'allow_once'}
              disabled={isAnswering}
              onClick={() => {
                onDecide({ option_id: option.id });
              }}
            >
              {option.label}
            </button>
          ))}
        </div>
      ) : (
        <>
          {questions.map((question) => (
            <fieldset
              key={question.id}
              style={{ border: 0, margin: 0, padding: 0, display: 'grid', gap: 6 }}
            >
              <legend style={{ padding: 0, marginBottom: 6 }}>{question.question}</legend>
              {question.options.map((option) => {
                const isPicked = (picked[question.id] ?? []).includes(option.label);
                return (
                  <label key={option.label} className="agent-chat-choice" data-picked={isPicked}>
                    <input
                      type={question.multi_select ? 'checkbox' : 'radio'}
                      name={`${request.id}:${question.id}`}
                      checked={isPicked}
                      onChange={() => {
                        toggle(question.id, option.label, question.multi_select);
                      }}
                    />
                    <span>
                      <span style={{ fontWeight: 600 }}>{option.label}</span>
                      {(option.description ?? '') !== '' && (
                        <>
                          <br />
                          <span className="agent-chat-muted agent-chat-small">
                            {option.description}
                          </span>
                        </>
                      )}
                    </span>
                  </label>
                );
              })}
              {(question.allow_custom || question.options.length === 0) && (
                <input
                  className="agent-chat-input"
                  type="text"
                  aria-label={`Your own answer to: ${question.question}`}
                  placeholder="Or type your own answer"
                  value={typed[question.id] ?? ''}
                  onChange={(event) => {
                    setTyped((current) => ({ ...current, [question.id]: event.target.value }));
                  }}
                />
              )}
            </fieldset>
          ))}
          <div className="agent-chat-buttons">
            <button
              type="button"
              className="agent-chat-button"
              data-primary="true"
              disabled={isAnswering || !complete}
              onClick={() => {
                onDecide({ answers });
              }}
            >
              Answer
            </button>
          </div>
        </>
      )}
    </div>
  );
}
