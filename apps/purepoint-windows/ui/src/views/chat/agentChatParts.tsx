// Small pieces every part of the agent chat uses (CHAT-4.x):
// the design's icons, a clock that ticks only while something runs, lezer highlighting
// for code and diffs, the Copy button and the dropdown menus for mode and model.
import {
  Fragment,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useEffectEvent,
  useId,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { EditorLanguage } from '../../model/editorLanguage.ts';
import {
  type HighlightedLine,
  highlightLines,
  loadedLanguage,
  loadLanguage,
} from '../../services/codeHighlight.ts';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
// MARK: - Icons

type IconName =
  | 'bulb'
  | 'search'
  | 'chevronRight'
  | 'chevronDown'
  | 'copy'
  | 'check'
  | 'pencil'
  | 'filePlus'
  | 'trash'
  | 'spinner'
  | 'plus'
  | 'arrowUp'
  | 'stop'
  | 'shield'
  | 'clock'
  | 'close'
  | 'alert'
  | 'file'
  | 'image'
  | 'globe'
  | 'terminal'
  | 'list'
  | 'gauge'
  | 'sliders'
  | 'dots'
  | 'rewind'
  | 'fork'
  | 'bolt';

const PATHS: Record<IconName, ReactNode> = {
  bulb: (
    <path d="M9 18h6M10 21h4M12 3a6 6 0 0 0-4 10.5c.8.8 1 1.5 1 2.5h6c0-1 .2-1.7 1-2.5A6 6 0 0 0 12 3z" />
  ),
  search: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="M20 20l-3.5-3.5" />
    </>
  ),
  chevronRight: <path d="M9 6l6 6-6 6" />,
  chevronDown: <path d="M6 9l6 6 6-6" />,
  copy: (
    <>
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15V5a2 2 0 0 1 2-2h10" />
    </>
  ),
  check: <path d="M5 12l5 5L20 7" />,
  pencil: <path d="M4 20h4L19 9l-4-4L4 16z" />,
  filePlus: (
    <>
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M12 11v6M9 14h6" />
    </>
  ),
  trash: <path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13" />,
  spinner: <path d="M12 3a9 9 0 1 0 9 9" />,
  plus: <path d="M12 5v14M5 12h14" />,
  arrowUp: <path d="M12 19V5M5 12l7-7 7 7" />,
  stop: <rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" stroke="none" />,
  shield: <path d="M12 3l7 4v5c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V7z" />,
  clock: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 7v5l3 2" />
    </>
  ),
  close: <path d="M6 6l12 12M18 6L6 18" />,
  alert: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 8v5M12 16.5v.01" />
    </>
  ),
  file: (
    <>
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M14 3v4h4" />
    </>
  ),
  image: (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="M3 16l5-5 4 4 3-3 6 6" />
    </>
  ),
  globe: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M3 12h18M12 3c2.5 2.5 3.5 5.5 3.5 9s-1 6.5-3.5 9c-2.5-2.5-3.5-5.5-3.5-9s1-6.5 3.5-9z" />
    </>
  ),
  terminal: <path d="M5 7l5 5-5 5M12 17h7" />,
  list: <path d="M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01" />,
  gauge: (
    <>
      <path d="M4 18a8 8 0 1 1 16 0" />
      <path d="M12 18l4-6" />
    </>
  ),
  sliders: (
    <>
      <path d="M4 7h10M18 7h2M4 17h4M12 17h8" />
      <circle cx="16" cy="7" r="2" />
      <circle cx="10" cy="17" r="2" />
    </>
  ),
  dots: (
    <>
      <circle cx="5" cy="12" r="1.6" fill="currentColor" stroke="none" />
      <circle cx="12" cy="12" r="1.6" fill="currentColor" stroke="none" />
      <circle cx="19" cy="12" r="1.6" fill="currentColor" stroke="none" />
    </>
  ),
  rewind: (
    <>
      <path d="M4 12a8 8 0 1 0 2.4-5.7" />
      <path d="M4 4v4h4" />
    </>
  ),
  fork: (
    <>
      <circle cx="6" cy="5" r="2" />
      <circle cx="18" cy="5" r="2" />
      <circle cx="12" cy="19" r="2" />
      <path d="M6 7v1a3 3 0 0 0 3 3h6a3 3 0 0 0 3-3V7" />
      <path d="M12 11v6" />
    </>
  ),
  bolt: <path d="M13 2L5 13.5h6L10 22l9-12h-7z" fill="currentColor" stroke="none" />,
};

/** One of the design's line icons, decorative (the control it sits in carries the label). */
export function ChatIcon({
  name,
  size = 16,
  strokeWidth = 2,
  className,
}: {
  name: IconName;
  size?: number;
  strokeWidth?: number;
  className?: string;
}) {
  return (
    <svg
      className={className === undefined ? 'agent-chat-icon' : `agent-chat-icon ${className}`}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={strokeWidth}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {PATHS[name]}
    </svg>
  );
}

// MARK: - Time

/**
 * `Date.now()`, advancing once a second while `active` (a turn, command or subagent runs) so the
 * daemon-timed clocks tick; still otherwise.
 */
export function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    const tick = () => {
      setNow(Date.now());
    };
    const first = setTimeout(tick, 0);
    const timer = setInterval(tick, 1000);
    return () => {
      clearTimeout(first);
      clearInterval(timer);
    };
  }, [active]);
  return now;
}

// MARK: - Highlighting

/** `lines` highlighted in `language` once its grammar loads; null until then (plain text). */
export function useHighlightedLines(
  lines: readonly string[],
  language: EditorLanguage,
): HighlightedLine[] | null {
  const [grammar, setGrammar] = useState(() => loadedLanguage(language));
  const [grammarFor, setGrammarFor] = useState(language);
  if (grammarFor !== language) {
    setGrammarFor(language);
    setGrammar(loadedLanguage(language));
  }
  useEffect(() => {
    if (language === 'plaintext') return;
    let current = true;
    void loadLanguage(language).then((loaded) => {
      if (current) setGrammar(loaded);
    });
    return () => {
      current = false;
    };
  }, [language]);
  const key = lines.join('\n');
  return useMemo(
    () => (grammar === undefined || grammar === null ? null : highlightLines(lines, grammar)),
    // `key` stands for the lines' content.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key, grammar],
  );
}

/** One line's runs, coloured by `views/diff/highlight.css`. */
export function HighlightedText({
  text,
  tokens,
}: {
  text: string;
  tokens: HighlightedLine | null;
}) {
  if (tokens === null || tokens.length === 0) return <>{text}</>;
  return (
    <>
      {tokens.map((token, index) =>
        token.classes === '' ? (
          <span key={index}>{token.text}</span>
        ) : (
          <span key={index} className={token.classes}>
            {token.text}
          </span>
        ),
      )}
    </>
  );
}

// MARK: - Copy

/** Copy `text`; the icon turns into a check mark for two seconds. */
export function CopyButton({
  text,
  showLabel,
  className,
}: {
  text: string;
  showLabel: boolean;
  className: string;
}) {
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
      className={className}
      aria-label="Copy"
      data-copied={copied}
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
      <ChatIcon name={copied ? 'check' : 'copy'} size={13} />
      {showLabel && <span aria-hidden="true">Copy</span>}
    </button>
  );
}

// MARK: - Menus

export interface ChatMenuItem {
  readonly id: string;
  readonly label: string;
  readonly detail?: string;
  readonly selected?: boolean;
  /** Shown dimmed with its detail; choosing it does nothing. */
  readonly disabled?: boolean;
  /** Draw the detail on its own line under the label (rewind options). */
  readonly stacked?: boolean;
  /** A rule after this item, closing a group (the header's overflow items in ⋯). */
  readonly separatorAfter?: boolean;
  /** The accessibility label, when the label and detail do not read well together. */
  readonly accessibleLabel?: string;
  readonly onSelect: () => void;
}

/**
 * A button that opens a list of choices above or below it. ↑/↓ move, Enter chooses, Esc closes
 * and returns focus to the button.
 */
export function ChatMenuButton({
  label,
  title,
  className,
  anchorClassName,
  children,
  items,
  placement = 'below',
  align = 'start',
  buttonRef,
  buttonData,
}: {
  /** The accessibility label; the visible content is `children`. */
  label?: string | undefined;
  /** A heading at the top of the menu, which also names it: "Effort · Opus 5.5". */
  title?: string | undefined;
  className: string;
  /** Classes for the wrapper the menu anchors to, after `agent-chat-menu-anchor`. */
  anchorClassName?: string | undefined;
  children: ReactNode;
  items: readonly ChatMenuItem[];
  placement?: 'above' | 'below';
  align?: 'start' | 'end';
  buttonRef?: RefObject<HTMLButtonElement | null>;
  /** `data-*` and `aria-disabled` for the button (the mode chip's flash and refusal). */
  buttonData?: Readonly<Record<`data-${string}`, string | boolean | undefined>> & {
    readonly 'aria-disabled'?: boolean | undefined;
  };
}) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const ownButton = useRef<HTMLButtonElement>(null);
  const button = buttonRef ?? ownButton;
  const list = useRef<HTMLDivElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open) return;
    list.current?.focus();
    const close = (event: MouseEvent) => {
      const target = event.target as Node;
      if (!list.current?.contains(target) && !button.current?.contains(target)) setOpen(false);
    };
    document.addEventListener('mousedown', close);
    return () => {
      document.removeEventListener('mousedown', close);
    };
  }, [open, button]);

  const choose = (item: ChatMenuItem | undefined) => {
    if (item === undefined || item.disabled === true) return;
    setOpen(false);
    button.current?.focus();
    item.onSelect();
  };

  const onKeyDown = (event: KeyboardEvent) => {
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        setActive((index) => Math.min(items.length - 1, index + 1));
        break;
      case 'ArrowUp':
        event.preventDefault();
        setActive((index) => Math.max(0, index - 1));
        break;
      case 'Home':
        event.preventDefault();
        setActive(0);
        break;
      case 'End':
        event.preventDefault();
        setActive(Math.max(0, items.length - 1));
        break;
      case 'Enter':
      case ' ':
        event.preventDefault();
        choose(items[active]);
        break;
      case 'Escape':
        event.preventDefault();
        setOpen(false);
        button.current?.focus();
        break;
      case 'Tab':
        setOpen(false);
        break;
    }
  };

  return (
    <span
      className={
        anchorClassName === undefined
          ? 'agent-chat-menu-anchor'
          : `agent-chat-menu-anchor ${anchorClassName}`
      }
    >
      <button
        ref={button}
        type="button"
        className={className}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        {...buttonData}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowDown' || open) return;
          event.preventDefault();
          setActive(
            Math.max(
              0,
              items.findIndex((item) => item.selected === true),
            ),
          );
          setOpen(true);
        }}
        onClick={() => {
          setActive(
            Math.max(
              0,
              items.findIndex((item) => item.selected === true),
            ),
          );
          setOpen((value) => !value);
        }}
      >
        {children}
      </button>
      {open && (
        <div
          ref={list}
          id={id}
          role="menu"
          tabIndex={-1}
          className="agent-chat-menu"
          data-placement={placement}
          data-align={align}
          aria-label={title ?? label}
          aria-activedescendant={`${id}-${String(active)}`}
          onKeyDown={onKeyDown}
        >
          <QuietScrollLayer axis="y" />
          {title !== undefined && (
            <div className="agent-chat-menu-title" aria-hidden="true">
              {title}
            </div>
          )}
          {items.map((item, index) => (
            <Fragment key={item.id}>
              <div
                id={`${id}-${String(index)}`}
                role={item.selected === undefined ? 'menuitem' : 'menuitemradio'}
                aria-label={item.accessibleLabel}
                aria-checked={item.selected}
                aria-disabled={item.disabled === true ? true : undefined}
                className="agent-chat-menu-row"
                data-active={index === active}
                data-stacked={item.stacked === true ? true : undefined}
                onMouseEnter={() => {
                  setActive(index);
                }}
                onMouseDown={(event) => {
                  event.preventDefault();
                }}
                onClick={() => {
                  choose(item);
                }}
              >
                <span className="agent-chat-menu-check" aria-hidden="true">
                  {item.selected === true && <ChatIcon name="check" size={13} strokeWidth={2.4} />}
                </span>
                <span className="agent-chat-menu-label">{item.label}</span>
                {item.detail !== undefined && item.detail !== '' && (
                  <span className="agent-chat-menu-detail">{item.detail}</span>
                )}
              </div>
              {item.separatorAfter === true && index < items.length - 1 && (
                <div className="agent-chat-menu-separator" role="separator" />
              )}
            </Fragment>
          ))}
        </div>
      )}
    </span>
  );
}

// MARK: - Popovers

/**
 * A dialog anchored under (or above) its trigger: the first control inside takes focus, Esc or a
 * click outside closes it, and Esc returns focus to the trigger (`onClose(true)`).
 */
export function ChatPopover({
  label,
  className,
  onClose,
  children,
  placement = 'below',
  align = 'end',
  initialFocus,
  testId,
}: {
  label: string;
  className?: string;
  onClose: (returnFocus: boolean) => void;
  children: ReactNode;
  placement?: 'above' | 'below';
  align?: 'start' | 'end';
  /** A selector for the control to focus first; the first focusable one otherwise. */
  initialFocus?: string;
  testId?: string;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const closeFromOutside = useEffectEvent(() => {
    onClose(false);
  });
  useEffect(() => {
    const element = panel.current;
    if (element === null) return;
    const target =
      (initialFocus === undefined ? null : element.querySelector<HTMLElement>(initialFocus)) ??
      element.querySelector<HTMLElement>(
        'input, select, button:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ) ??
      element;
    target.focus();
    const outside = (event: MouseEvent) => {
      const anchor = element.parentElement;
      if (!(anchor ?? element).contains(event.target as Node)) closeFromOutside();
    };
    document.addEventListener('mousedown', outside);
    return () => {
      document.removeEventListener('mousedown', outside);
    };
  }, [initialFocus]);
  return (
    <div
      ref={panel}
      className={className === undefined ? 'agent-chat-popover' : `agent-chat-popover ${className}`}
      role="dialog"
      aria-label={label}
      tabIndex={-1}
      data-placement={placement}
      data-align={align}
      data-testid={testId}
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          onClose(true);
        }
      }}
    >
      {children}
    </div>
  );
}

// MARK: - Announcements

/**
 * A polite live region for what a control did ("Mode: Plan", "Stopped cargo watch"): screen
 * readers read each announcement, the same text twice included.
 */
export function useAnnouncer(): {
  readonly announce: (text: string) => void;
  readonly region: ReactNode;
} {
  const [message, setMessage] = useState<{ text: string; serial: number }>({
    text: '',
    serial: 0,
  });
  const announce = useMemo(
    () => (text: string) => {
      setMessage((previous) => ({ text, serial: previous.serial + 1 }));
    },
    [],
  );
  const region = (
    <div
      className="agent-chat-sr-only"
      role="status"
      aria-live="polite"
      data-testid="agent-chat-announcement"
    >
      <span key={message.serial}>{message.text}</span>
    </div>
  );
  return { announce, region };
}
