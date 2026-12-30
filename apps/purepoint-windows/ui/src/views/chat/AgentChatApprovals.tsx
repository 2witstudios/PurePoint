// Approval, question and plan cards (Approvals.dc.html; CHAT-4.2): "Run this command?" with the
// command, "Edit" with the diff preview, "{Tool}?", the agent's questions (and an MCP server's
// form) one per page, and a plan with "Start building" / "Keep planning". The buttons are the agent's own
// options: exactly one primary, Deny at the right (model/agentChatSession `approvalCard`).
import {
  type RefObject,
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import {
  QUESTION_ADVANCE_DELAY_MS,
  advancesOnPick,
  collectAnswers,
  pagerAcceptsTap,
  pagerAdvance,
  pagerCancelAdvance,
  pagerGo,
  pagerPicked,
  pickChoice,
  questionCounter,
  questionKeyAction,
  questionKeyLabel,
  questionSteps,
  startPager,
} from '../../model/conversation.ts';
import { type McpQuestion, mcpQuestion, webResultDomain } from '../../model/agentChatItems.ts';
import {
  type ApprovalButton,
  type ApprovalCard,
  approvalCard,
  approvalFileChange,
  bringsPlan,
  isPersonOnly,
  planSteps,
} from '../../model/agentChatSession.ts';
import { diffRowCounts, diffRows, relativeToRoot } from '../../model/agentChatTranscript.ts';
import type { Decision, Item, RuntimeRequest } from '../../protocol';
import type { PlanQuestion } from '../../services/conversationPlan.ts';
import { PAGE_WORDS } from '../../model/machinesPage.ts';
import { plainText } from '../../model/roles.ts';
import { PurePointLogo } from '../../theme/PurePointLogo.tsx';
import { DiffCounts, DiffLines } from './AgentChatCards.tsx';
import { ChatIcon } from './agentChatParts.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

function Buttons({
  buttons,
  disabled,
  locked,
  why,
  onDecide,
}: {
  buttons: readonly ApprovalButton[];
  disabled: boolean;
  /** Nothing can be allowed yet. */
  locked: boolean;
  /** The ID of the text that says why. */
  why?: string | undefined;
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
      disabled={disabled || (locked && button.role !== 'deny')}
      aria-describedby={button.role === 'deny' ? undefined : why}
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

/** How long an end of a title has to be in view, in the window in front, to have been seen. */
const SIGHT_MS = 500;
/** How much of its line has to be in view: all of it, but for what is lost in rounding. */
const WHOLE_LINE = 0.95;

function watchFront(changed: () => void): () => void {
  window.addEventListener('focus', changed);
  window.addEventListener('blur', changed);
  return () => {
    window.removeEventListener('focus', changed);
    window.removeEventListener('blur', changed);
  };
}

interface Ends {
  readonly first: boolean;
  readonly last: boolean;
}
const NEITHER: Ends = { first: false, last: false };

/** How often to look whether something covers the chat: nothing tells of it. */
const COVER_MS = 100;

/**
 * Whether something lies over `line` in a chat that is still laid out: Settings make it inert, and
 * a dialog such as Software Update, or the command palette, stands in front of all it isn't part of.
 */
function isCovered(line: HTMLElement | null): boolean {
  if (line === null || line.closest('[inert]') !== null) return true;
  const dialogs = document.querySelectorAll('[aria-modal="true"]');
  return [...dialogs].some((dialog) => !dialog.contains(line));
}

/** Tells `see` of `end` once the person has looked at its `line` for long enough. */
function useSettled(
  looks: boolean,
  line: RefObject<HTMLElement | null>,
  end: keyof Ends,
  see: (end: keyof Ends) => void,
) {
  useEffect(() => {
    if (!looks) return undefined;
    let seenFor = 0;
    const timer = window.setInterval(() => {
      seenFor = isCovered(line.current) ? 0 : seenFor + COVER_MS;
      if (seenFor < SIGHT_MS) return;
      window.clearInterval(timer);
      see(end);
    }, COVER_MS);
    return () => {
      window.clearInterval(timer);
    };
  }, [looks, line, end, see]);
}

interface TitleSight {
  readonly first: RefObject<HTMLSpanElement | null>;
  readonly last: RefObject<HTMLSpanElement | null>;
  /** Nothing about the title keeps it from being allowed. */
  readonly seen: boolean;
  /** The person has to scroll for it. */
  readonly missing: boolean;
}

/**
 * Whether the person has had the title of a question in view, its first line and its last: it says
 * who may do what, and a long name can say at its very end whose it is. The two needn't be in view
 * together, so a title higher than the chat can be read too. `question` is all that it says, so
 * with another word nothing of it was seen; null where nothing waits for this. The same rule as
 * on the Mac, iPhone and iPad (AgentChatTitleSight).
 */
function useTitleSight(question: string | null): TitleSight {
  const first = useRef<HTMLSpanElement>(null);
  const last = useRef<HTMLSpanElement>(null);
  // Null until it is known.
  const [inView, setInView] = useState<Ends | null>(null);
  const [saw, setSaw] = useState<Ends & { readonly of: string | null }>({ ...NEITHER, of: null });
  const isInFront = useSyncExternalStore(watchFront, () => document.hasFocus());

  useEffect(() => {
    if (question === null || first.current === null || last.current === null) return undefined;
    const top = first.current;
    const observer = new IntersectionObserver(
      (entries) => {
        setInView((current) => {
          const now = { ...(current ?? NEITHER) };
          for (const { target, isIntersecting, intersectionRatio } of entries) {
            now[target === top ? 'first' : 'last'] =
              isIntersecting && intersectionRatio >= WHOLE_LINE;
          }
          return now;
        });
      },
      { threshold: [0, WHOLE_LINE, 1] },
    );
    observer.observe(top);
    observer.observe(last.current);
    return () => {
      observer.disconnect();
      setInView(null);
    };
  }, [question]);

  const looksAt = (end: keyof Ends) => question !== null && isInFront && inView?.[end] === true;
  const see = useCallback(
    (end: keyof Ends) => {
      setSaw((current) => ({
        ...(current.of === question ? current : NEITHER),
        of: question,
        [end]: true,
      }));
    },
    [question],
  );
  useSettled(looksAt('first'), first, 'first', see);
  useSettled(looksAt('last'), last, 'last', see);

  const had = saw.of === question ? saw : NEITHER;
  return {
    first,
    last,
    seen: question === null || (had.first && had.last),
    missing:
      question !== null &&
      inView !== null &&
      !((had.first || inView.first) && (had.last || inView.last)),
  };
}

function CardTitle({ title, first, last }: { title: string } & Pick<TitleSight, 'first' | 'last'>) {
  return (
    <>
      <PurePointLogo size={22} />
      <span className="agent-chat-card-title">
        {title}
        <span ref={first} className="agent-chat-card-title-first" aria-hidden="true" />
        <span ref={last} className="agent-chat-card-title-last" aria-hidden="true" />
      </span>
    </>
  );
}

/** Tells the questions that their buttons moved. */
const Moved = createContext<() => void>(() => undefined);

/** Why nothing can be allowed: the title is out of view. It comes and goes above the buttons. */
function TitleHint({ id }: { id: string }) {
  const moved = useContext(Moved);
  const hint = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    moved();
    return moved;
  }, [moved]);
  // It pushes the buttons down: a chat that was at its end goes on to the end, so that they stay
  // in view.
  useLayoutEffect(() => {
    const element = hint.current;
    const chat = element?.closest('.agent-chat-scroll');
    if (!element || !chat) return;
    element.style.display = 'none';
    const wasAtEnd = chat.scrollHeight - chat.scrollTop - chat.clientHeight <= 1;
    element.style.display = '';
    if (wasAtEnd) chat.scrollTop = chat.scrollHeight;
  }, []);
  return (
    <div ref={hint} id={id} className="agent-chat-plan-hint" role="status">
      The question begins further up. Scroll up and read it before you allow it.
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
  title,
  mcp,
  disabled,
  onDecide,
}: {
  request: RuntimeRequest;
  /** The card's accessible name: the question, or the request's title for several. */
  title: string;
  /** An MCP server's form: its header, and Decline / Cancel / Send. */
  mcp: McpQuestion | null;
  disabled: boolean;
  onDecide: (decision: Decision) => void;
}) {
  const titleId = useId();
  const questions = request.questions ?? [];
  const [pager, setPager] = useState(startPager);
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

  const page = pager.page;
  const direction = pager.moved ? (pager.forward ? 'forward' : 'back') : null;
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

  // Keys stay with the card after a page change or a pick.
  const refocus = () => {
    card.current?.focus({ preventScroll: true });
  };
  const stopAdvance = () => {
    if (advance.current !== null) window.clearTimeout(advance.current);
    advance.current = null;
    setPager(pagerCancelAdvance);
  };
  const go = (target: number) => {
    stopAdvance();
    setPager((current) => pagerGo(current, target, questions.length));
    refocus();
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
    refocus();
    if (advance.current !== null) window.clearTimeout(advance.current);
    advance.current = null;
    setPager((current) => pagerPicked(current, question, questions.length));
    if (!advancesOnPick(question, page, questions.length)) return;
    advance.current = window.setTimeout(() => {
      advance.current = null;
      setPager((current) => pagerAdvance(current, questions.length, performance.now()));
    }, QUESTION_ADVANCE_DELAY_MS);
  };

  return (
    <div
      ref={card}
      className="agent-chat-approval agent-chat-question-card"
      data-testid="agent-chat-request"
      role="group"
      aria-label={mcp === null ? title : undefined}
      aria-labelledby={mcp === null ? undefined : titleId}
      tabIndex={-1}
      onKeyDown={(event) => {
        const inField = event.target instanceof HTMLInputElement;
        // Enter on a focused button presses that button.
        if (event.key === 'Enter' && !inField && event.target !== event.currentTarget) return;
        const action = questionKeyAction({
          key: event.key,
          modified: event.ctrlKey || event.metaKey || event.altKey,
          composing: event.nativeEvent.isComposing,
          inField,
          enabled: !disabled,
          canGoOn,
          page,
          optionCount: question?.options.length ?? 0,
        });
        if (action === null) return;
        event.preventDefault();
        if (action.kind === 'go-on') goOn();
        else if (action.kind === 'back') go(page - 1);
        else {
          const option = question?.options[action.index];
          if (option !== undefined) pick(option.label);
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
                    // The second click of a double-click lands on the next page: not a pick.
                    if (pagerAcceptsTap(pager, performance.now())) pick(option.label);
                  }}
                >
                  <span className="agent-chat-choice-key" aria-hidden="true">
                    {isPicked && question.multi_select ? '✓' : (questionKeyLabel(index) ?? '')}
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
                  onFocus={stopAdvance}
                  onChange={(event) => {
                    stopAdvance();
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

/** Calls `onSeen` once the last line of the list has been in view, inside every scroller. */
function PlanEnd({ onSeen }: { onSeen: () => void }) {
  const end = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (end.current === null) return;
    const observer = new IntersectionObserver((entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return;
      observer.disconnect();
      onSeen();
    });
    observer.observe(end.current);
    return () => {
      observer.disconnect();
    };
  }, [onSeen]);
  // In the last line, and read out after it, so that a screen reader comes by.
  return (
    <span ref={end} className="agent-chat-plan-end">
      <span className="agent-chat-sr-only">End of the list</span>
    </span>
  );
}

/**
 * The whole text of the line `line` of a plan, in a frame of its own: it is somebody's text, not
 * what will be done.
 */
function WholeText({ line, text }: { line: number; text: string }) {
  const [shown, setShown] = useState(false);
  const label = shown ? 'Hide the whole text' : 'Show the whole text';
  return (
    <>
      <button
        type="button"
        className="agent-chat-plan-unfold"
        aria-expanded={shown}
        aria-label={`${label} of line ${String(line)}`}
        onClick={() => {
          setShown(!shown);
        }}
      >
        {label}
      </button>
      {shown && <div className="agent-chat-plan-whole">{text}</div>}
    </>
  );
}

/**
 * PurePoint's own question with a whole plan: the lines as a numbered list in plain text, and
 * "Allow once" only once the last of them has been in view (a screen reader scrolls to what it
 * reads). The ways to say no work at once, also before the plan is here. A line with a longer text
 * behind it can be unfolded, which the yes doesn't wait for.
 */
function PlanQuestionCard({
  request,
  disabled,
  onDecide,
  loadPlan,
}: {
  request: RuntimeRequest;
  disabled: boolean;
  onDecide: (decision: Decision) => void;
  loadPlan: (requestId: string) => Promise<PlanQuestion | null>;
}) {
  const hintId = useId();
  const headingId = useId();
  // Undefined while it loads; null when it can't be had.
  const [asked, setAsked] = useState<PlanQuestion | null>();
  const [attempt, setAttempt] = useState(0);
  const [sawEnd, setSawEnd] = useState(false);
  const onSeen = useCallback(() => {
    setSawEnd(true);
  }, []);
  const has = asked != null;
  useEffect(() => {
    if (has) return;
    let over = false;
    const got = (question: PlanQuestion | null) => {
      if (!over) setAsked(question);
    };
    loadPlan(request.id).then(got, () => {
      got(null);
    });
    return () => {
      over = true;
    };
  }, [attempt, has, loadPlan, request.id]);

  // Until it is here, only the ways to say no: the request's own words are for apps that can't
  // show a plan.
  const card = approvalCard(asked?.request ?? request);
  const sight = useTitleSight(asked == null ? null : allOf(asked.request, card, asked.plan));
  const isTitleMissing = sawEnd && sight.missing;
  const hint =
    asked === undefined
      ? 'Loading…'
      : asked === null
        ? 'The question couldn’t be loaded.'
        : sawEnd
          ? null
          : 'There is more below. Scroll to the end to allow this.';
  return (
    <div className="agent-chat-approval" data-testid="agent-chat-request">
      <div className="agent-chat-approval-title">
        <CardTitle title={card.title} first={sight.first} last={sight.last} />
      </div>
      {has && (
        <>
          <div className="agent-chat-approval-detail">{(asked.request.detail ?? '').trim()}</div>
          <div id={headingId} className="agent-chat-plan-heading" role="heading" aria-level={3}>
            {`What it will do, in the tool's words (${String(asked.plan.length)})`}
          </div>
          <div
            className="agent-chat-plan-lines"
            role="region"
            aria-labelledby={headingId}
            tabIndex={0}
          >
            <QuietScrollLayer axis="y" />
            <ol>
              {asked.plan.map((line, index) => {
                const whole = asked.texts.find((text) => text.line === index + 1);
                return (
                  <li key={index}>
                    {line}
                    {index === asked.plan.length - 1 && <PlanEnd onSeen={onSeen} />}
                    {whole && <WholeText line={whole.line} text={whole.text} />}
                  </li>
                );
              })}
            </ol>
          </div>
        </>
      )}
      {hint !== null && (
        <div id={hintId} className="agent-chat-plan-hint" role="status">
          {hint}
          {asked === null && (
            <button
              type="button"
              className="agent-chat-approval-button"
              onClick={() => {
                setAsked(undefined);
                setAttempt((current) => current + 1);
              }}
            >
              Try again
            </button>
          )}
        </div>
      )}
      {isTitleMissing && <TitleHint id={hintId} />}
      <Buttons
        buttons={card.buttons}
        disabled={disabled}
        locked={!has || !sawEnd || !sight.seen}
        why={hint !== null || isTitleMissing ? hintId : undefined}
        onDecide={onDecide}
      />
    </div>
  );
}

/** A phone or machine that couldn't answer a question here, for the person to confirm (HAND-5.12). */
export interface ConfirmOffer {
  readonly id: string;
  readonly name: string;
  /** "Phone or tablet" or "Machine". */
  readonly kind: string;
  /** What agents did so that it is in, a sentence for each. */
  readonly notes: readonly string[];
  /** What confirming it lets it do, and when not to. */
  readonly means: string;
}

export interface Confirming {
  readonly offers: readonly ConfirmOffer[];
  /** By ID; null when it is confirmed, else why not. */
  readonly confirm: (id: string) => Promise<string | null>;
  /** The same for one that isn't theirs: it isn't offered again. */
  readonly notMine: (id: string) => Promise<string | null>;
}

/** Whom the person can confirm right here, to answer from there. */
function ConfirmOffers({ offers, confirm, notMine }: Confirming) {
  const [working, setWorking] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  if (offers.length === 0) return null;
  const say = (told: Promise<string | null>) => {
    setWorking(true);
    void told.then((refused) => {
      setFailure(refused);
      setWorking(false);
    });
  };
  return (
    <div className="agent-chat-approval agent-chat-confirm" data-testid="agent-chat-confirm">
      {offers.map(({ id, name, kind, notes, means }) => (
        <div key={id}>
          <p>{`“${plainText(name)}” can’t answer this for you until you confirm it here.`}</p>
          <small>{`${kind} · ${id}`}</small>
          {notes.map((note) => (
            <ReasonLine key={note} reason={note} />
          ))}
          <p>{means}</p>
          <div className="agent-chat-confirm-buttons">
            <button
              type="button"
              className="agent-chat-approval-button"
              aria-label={`It’s mine: ${plainText(name)}`}
              disabled={working}
              onClick={() => {
                say(confirm(id));
              }}
            >
              {PAGE_WORDS.confirmOne}
            </button>
            <button
              type="button"
              className="agent-chat-approval-button"
              aria-label={`Not mine: ${plainText(name)}`}
              disabled={working}
              onClick={() => {
                say(notMine(id));
              }}
            >
              {PAGE_WORDS.notMine}
            </button>
          </div>
        </div>
      ))}
      <ReasonLine reason={failure} />
    </div>
  );
}

/** How long a click after the buttons moved was still meant for what was there before. */
const SETTLE_MS = 500;

/**
 * The questions with their buttons. When another one of PurePoint's own takes the place of the last,
 * or an offer to confirm somebody or a hint moves the buttons, a click that comes right after it
 * doesn't count.
 */
export function SettledRequests({
  requests,
  offers,
  children,
}: {
  requests: readonly RuntimeRequest[];
  offers: readonly ConfirmOffer[];
  children: React.ReactNode;
}) {
  const own = requests.filter(isPersonOnly).map(({ id }) => id);
  const shown = own.length === 0 ? '' : JSON.stringify([own, offers.map(({ id }) => id)]);
  const last = useRef(shown);
  const changed = useRef(-SETTLE_MS);
  useLayoutEffect(() => {
    if (last.current === shown) return;
    if (last.current !== '') changed.current = performance.now();
    last.current = shown;
  }, [shown]);
  const moved = useCallback(() => {
    changed.current = performance.now();
  }, []);
  return (
    <div
      className="agent-chat-requests"
      onClickCapture={(event) => {
        if (performance.now() - changed.current >= SETTLE_MS) return;
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <Moved value={moved}>{children}</Moved>
    </div>
  );
}

/** All that a question says. */
function allOf(
  request: RuntimeRequest,
  { title, reason, buttons }: ApprovalCard,
  plan: readonly string[] = [],
): string {
  return JSON.stringify([
    request.id,
    title,
    reason,
    request.detail,
    buttons.map(({ label }) => label),
    plan,
  ]);
}

/** The safety check's reason under the heading: warning colour, wrapped, selectable. */
function ReasonLine({ reason }: { reason: string | null }) {
  return reason === null ? null : <p className="agent-chat-approval-reason">{reason}</p>;
}

/** An approval, question or plan the agent is waiting on, answered with its own options. */
export function AgentChatRequestCard({
  confirming,
  ...props
}: Parameters<typeof RequestCard>[0] & {
  /** Absent where the chat isn't this PC's. */
  confirming?: Confirming | undefined;
}) {
  return (
    <>
      <RequestCard {...props} />
      {confirming !== undefined && isPersonOnly(props.request) && <ConfirmOffers {...confirming} />}
    </>
  );
}

function RequestCard({
  request,
  items,
  root,
  isAnswering,
  onDecide,
  openUrl,
  loadPlan,
}: {
  request: RuntimeRequest;
  items: readonly Item[];
  root: string | null;
  isAnswering: boolean;
  onDecide: (decision: Decision) => void;
  /** Open an MCP server's sign-in page in the browser. */
  openUrl: (url: string) => void;
  /** Ask for the question with a plan that a request stands in for. */
  loadPlan: (requestId: string) => Promise<PlanQuestion | null>;
}) {
  const hintId = useId();
  const card = approvalCard(request);
  // Only for what the person alone can answer, and only where there is something to allow.
  const waits =
    isPersonOnly(request) &&
    !bringsPlan(request) &&
    card.buttons.some(({ role }) => role !== 'deny');
  const sight = useTitleSight(waits ? allOf(request, card) : null);
  if (bringsPlan(request)) {
    return (
      <PlanQuestionCard
        request={request}
        disabled={isAnswering}
        onDecide={onDecide}
        loadPlan={loadPlan}
      />
    );
  }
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
          <CardTitle title={card.title} first={sight.first} last={sight.last} />
          {change !== null && (
            <>
              <span className="agent-chat-mono" title={change.path}>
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
          detail !== '' && <pre className="agent-chat-approval-command">{detail}</pre>
        )}
        {sight.missing && <TitleHint id={hintId} />}
        <Buttons
          buttons={card.buttons}
          disabled={isAnswering}
          locked={!sight.seen}
          why={sight.missing ? hintId : undefined}
          onDecide={onDecide}
        />
      </div>
    );
  }
  if (card.kind === 'plan') {
    const steps = planSteps(detail);
    return (
      <div className="agent-chat-approval" data-testid="agent-chat-request">
        <div className="agent-chat-approval-title">
          <CardTitle title={card.title} first={sight.first} last={sight.last} />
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
        {sight.missing && <TitleHint id={hintId} />}
        <Buttons
          buttons={card.buttons}
          disabled={isAnswering}
          locked={!sight.seen}
          why={sight.missing ? hintId : undefined}
          onDecide={onDecide}
        />
      </div>
    );
  }
  return (
    <div className="agent-chat-approval" data-testid="agent-chat-request">
      <div className="agent-chat-approval-title">
        <CardTitle title={card.title} first={sight.first} last={sight.last} />
      </div>
      <ReasonLine reason={card.reason} />
      {detail !== '' &&
        (card.kind === 'command' ? (
          <pre className="agent-chat-approval-command">{detail}</pre>
        ) : (
          <div className="agent-chat-approval-detail">{detail}</div>
        ))}
      {sight.missing && <TitleHint id={hintId} />}
      <Buttons
        buttons={card.buttons}
        disabled={isAnswering}
        locked={!sight.seen}
        why={sight.missing ? hintId : undefined}
        onDecide={onDecide}
      />
    </div>
  );
}
