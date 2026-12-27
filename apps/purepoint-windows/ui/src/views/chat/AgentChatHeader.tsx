// The agent chat header and usage popover (Conversation.dc.html, States.dc.html; CHAT-4.2): the
// title and "Claude · project · branch", the status pill ("Ready" / "Working · 0:48"), the limit
// and shells chips, the cost, Triggers and ⋯, on one row at every width: items shorten by the header's own
// width and then move into ⋯, and only the title truncates (Swift `AgentChatHeaderBar`). Under
// the row, the context line: the bottom border, filled with the share of the context in use and
// marked where the agent compacts; it opens Usage. Each appears only with its data and capability
// (model/agentChatSession).
import { type ReactNode, type RefObject, useEffect, useRef, useState } from 'react';
import {
  type ContextBreakdownModel,
  headerOverflow,
  type LimitChipModel,
  limitChipText,
  type LimitRow,
  type McpRow,
} from '../../model/agentChatControls.ts';
import { formatTokens } from '../../model/agentChatFormat.ts';
import {
  type ChatStatus,
  type ContextLine,
  type HeaderTier,
  headerTier,
  type McpSummary,
  showsSecondaryChips,
  statusLabel,
  type UsageRow,
  type UsageSummary,
} from '../../model/agentChatSession.ts';
import {
  appsInUse,
  levelHeadline,
  NEVER_ASK,
  trustSentence,
  whyLevel,
} from '../../model/computerUse.ts';
import { roleEnforcement } from '../../model/roles.ts';
import type { ComputerLevel } from '../../protocol';
import type { ChatComputer } from '../../state/chatComputer.ts';
import { type ChatMenuItem, ChatIcon } from './agentChatParts.tsx';
import { AgentChatShells, type ShellsProps, ShellsList } from './AgentChatShells.tsx';
import { AgentChatTriggers, type TriggersProps } from './AgentChatTriggers.tsx';

/** The ring of a share of the context, `size` across. */
function ContextRing({
  percent,
  size,
  stroke,
  accent,
}: {
  percent: number;
  size: number;
  stroke: number;
  accent: boolean;
}) {
  const circumference = 2 * Math.PI * 14;
  const filled = (circumference * percent) / 100;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 36 36"
      aria-hidden="true"
      className="agent-chat-ring"
    >
      <circle
        cx="18"
        cy="18"
        r="14"
        fill="none"
        className="agent-chat-ring-track"
        strokeWidth={stroke}
      />
      <circle
        cx="18"
        cy="18"
        r="14"
        fill="none"
        className="agent-chat-ring-fill"
        data-accent={accent}
        strokeWidth={stroke}
        strokeDasharray={`${filled.toFixed(1)} ${circumference.toFixed(1)}`}
        strokeLinecap="round"
        transform="rotate(-90 18 18)"
      />
    </svg>
  );
}

export interface UsagePopoverData {
  readonly usage: UsageSummary | null;
  readonly model: string | null;
  readonly mcp: McpSummary | null;
  readonly account: string | null;
  readonly onCompact?: (() => void) | undefined;
  /** One row per usage-limit window (Limits). */
  readonly limits?: readonly LimitRow[];
  /** The amber chip beside Usage once a window warns; opens Usage at Limits. */
  readonly limitChip?: LimitChipModel | null;
  /** One row per MCP server, with Reconnect or Sign in. */
  readonly mcpRows?: readonly McpRow[];
  readonly onMcpAction?: ((row: McpRow) => Promise<void>) | undefined;
  /** Read the context breakdown when the popover opens (`context_breakdown`). */
  readonly loadBreakdown?: (() => Promise<ContextBreakdownModel | null>) | undefined;
}

/** Which part of Usage is open: all of it, or with focus on Limits. */
type UsageOpen = 'usage' | 'limits' | null;

/** The running shells, listed in Usage once the header has no room for their chip. */
type PopoverShells = ShellsProps | null;

function ContextBreakdown({ model }: { model: ContextBreakdownModel }) {
  return (
    <div className="agent-chat-usage-section">
      <div className="agent-chat-usage-section-title">Context</div>
      <div className="agent-chat-context-bar" role="img" aria-label={model.accessibleLabel}>
        {model.segments.map((segment) => (
          <i
            key={segment.name}
            data-style={segment.style}
            data-tone={segment.tone % 6}
            style={{ width: `${segment.share.toFixed(2)}%` }}
          />
        ))}
      </div>
      <div className="agent-chat-context-categories" aria-hidden="true">
        {model.segments.map((segment) => (
          <span key={segment.name} className="agent-chat-context-category">
            <span>
              <i
                className="agent-chat-context-swatch"
                data-style={segment.style}
                data-tone={segment.tone % 6}
              />
              {segment.name}
            </span>
            <span className="agent-chat-usage-value">{formatTokens(segment.tokens)}</span>
          </span>
        ))}
      </div>
    </div>
  );
}

function Limits({ rows, focus }: { rows: readonly LimitRow[]; focus: boolean }) {
  const heading = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (focus) heading.current?.focus();
  }, [focus]);
  return (
    <div className="agent-chat-usage-section" data-testid="agent-chat-limits">
      <div className="agent-chat-usage-section-title" ref={heading} tabIndex={-1}>
        Limits
      </div>
      {rows.map((row) => (
        <div key={row.id} className="agent-chat-limit" data-warning={row.warning}>
          <div className="agent-chat-usage-row">
            <span>{row.label}</span>
            {row.percent !== null && <span className="agent-chat-usage-value">{row.percent}%</span>}
          </div>
          {row.percent !== null && (
            <div
              className="agent-chat-limit-bar"
              role="meter"
              aria-label={row.label}
              aria-valuenow={row.percent}
              aria-valuemin={0}
              aria-valuemax={100}
            >
              <i style={{ width: `${String(row.percent)}%` }} />
            </div>
          )}
          {row.reset !== null && <div className="agent-chat-limit-reset">{row.reset}</div>}
        </div>
      ))}
    </div>
  );
}

function McpServers({
  rows,
  onAction,
}: {
  rows: readonly McpRow[];
  onAction: ((row: McpRow) => Promise<void>) | undefined;
}) {
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  return (
    <div className="agent-chat-mcp-rows">
      {rows.map((row) => {
        const working = busy.has(row.name);
        return (
          <div key={row.name} className="agent-chat-mcp-row">
            <span className="agent-chat-dot" data-tone={working ? 'warning' : row.tone} />
            <span className="agent-chat-mcp-name">{row.name}</span>
            <span className="agent-chat-mcp-status">{working ? 'Connecting…' : row.status}</span>
            {row.action !== null && onAction !== undefined && (
              <button
                type="button"
                className="agent-chat-outline-button agent-chat-small-button"
                aria-label={row.action.accessibleLabel}
                disabled={working}
                onClick={() => {
                  setBusy((previous) => new Set(previous).add(row.name));
                  void onAction(row).finally(() => {
                    setBusy((previous) => {
                      const next = new Set(previous);
                      next.delete(row.name);
                      return next;
                    });
                  });
                }}
              >
                {row.action.label}
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}

function Row({ row }: { row: UsageRow }) {
  return (
    <div className="agent-chat-usage-row">
      <span>{row.label}</span>
      <span className="agent-chat-usage-value">{row.value}</span>
    </div>
  );
}

/** The usage popover: context used, the token rows and cost, model, MCP, account, Compact now. */
export function UsagePopover({
  data,
  onClose,
  focusLimits = false,
  shells = null,
}: {
  data: UsagePopoverData;
  onClose: () => void;
  focusLimits?: boolean;
  shells?: PopoverShells;
}) {
  const { usage, model, mcp, account, onCompact, loadBreakdown } = data;
  const limits = data.limits ?? [];
  const servers = data.mcpRows ?? [];
  const details = model !== null || mcp !== null || account !== null;
  const [breakdown, setBreakdown] = useState<ContextBreakdownModel | null>(null);
  useEffect(() => {
    if (loadBreakdown === undefined) return;
    let current = true;
    void loadBreakdown().then((model) => {
      if (current) setBreakdown(model);
    });
    return () => {
      current = false;
    };
  }, [loadBreakdown]);
  return (
    <div
      className="agent-chat-popover agent-chat-usage"
      role="dialog"
      aria-label={usage?.label ?? 'Usage'}
      data-testid="agent-chat-usage"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation();
          onClose();
        }
      }}
    >
      {usage !== null && (
        <div className="agent-chat-usage-head">
          {usage.percent !== null && (
            <ContextRing percent={usage.percent} size={40} stroke={4} accent />
          )}
          <div>
            <div className="agent-chat-usage-headline">{usage.headline}</div>
            <div className="agent-chat-usage-caption">{usage.caption}</div>
          </div>
        </div>
      )}
      {breakdown !== null && <ContextBreakdown model={breakdown} />}
      {usage !== null && usage.rows.length > 0 && (
        <div className="agent-chat-usage-rows">
          {usage.rows.map((row) => (
            <Row key={row.label} row={row} />
          ))}
        </div>
      )}
      {limits.length > 0 && <div className="agent-chat-usage-divider" />}
      {limits.length > 0 && <Limits rows={limits} focus={focusLimits} />}
      {shells !== null && shells.shells.length > 0 && (
        <>
          <div className="agent-chat-usage-divider" />
          <div className="agent-chat-usage-section">
            <div className="agent-chat-usage-section-title">Background shells</div>
            <ShellsList {...shells} />
          </div>
        </>
      )}
      {details && <div className="agent-chat-usage-divider" />}
      {details && (
        <div className="agent-chat-usage-rows">
          {model !== null && <Row row={{ label: 'Model', value: model }} />}
          {mcp !== null && (
            <div className="agent-chat-usage-row">
              <span>MCP</span>
              <span className="agent-chat-usage-value">
                <span className="agent-chat-dot" data-health={mcp.health} />
                {mcp.text}
              </span>
            </div>
          )}
          {servers.length > 0 && <McpServers rows={servers} onAction={data.onMcpAction} />}
          {account !== null && <Row row={{ label: 'Account', value: account }} />}
        </div>
      )}
      {onCompact !== undefined && (
        <button
          type="button"
          className="agent-chat-outline-button agent-chat-compact"
          onClick={() => {
            onClose();
            onCompact();
          }}
        >
          Compact now
        </button>
      )}
    </div>
  );
}

/**
 * The Limit chip ("Limit 87%", "87%", then the clock alone) and, without a context line, a plain
 * Usage chip; the usage popover opens under them.
 */
function UsageAnchor({
  data,
  tier,
  open,
  openFrom,
  close,
  showUsageChip,
  shells,
  line,
}: {
  data: UsagePopoverData;
  tier: HeaderTier;
  open: UsageOpen;
  /** Open (or, given null, close) the popover, returning focus to `trigger` when it closes. */
  openFrom: (open: UsageOpen, trigger: HTMLElement | null) => void;
  /** Close it; `returnFocus` moves focus back to what opened it. */
  close: (returnFocus: boolean) => void;
  showUsageChip: boolean;
  shells: PopoverShells;
  /** The context line, which opens the popover from outside the anchor. */
  line: RefObject<HTMLButtonElement | null>;
}) {
  const anchor = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (open === null) return;
    const outside = (event: MouseEvent) => {
      const target = event.target as Node;
      if (!anchor.current?.contains(target) && !line.current?.contains(target)) close(false);
    };
    document.addEventListener('mousedown', outside);
    return () => {
      document.removeEventListener('mousedown', outside);
    };
  }, [open, close, line]);
  const { usage, limitChip } = data;
  const toggle = (which: 'usage' | 'limits', element: HTMLElement) => {
    openFrom(open === which ? null : which, element);
  };
  const chipText = limitChip == null ? null : limitChipText(limitChip, tier);
  return (
    <span className="agent-chat-menu-anchor agent-chat-usage-anchor" ref={anchor}>
      {limitChip != null && (
        <button
          type="button"
          className="agent-chat-context agent-chat-limit-chip"
          aria-label={limitChip.accessibleLabel}
          aria-expanded={open === 'limits'}
          aria-haspopup="dialog"
          onClick={(event) => {
            toggle('limits', event.currentTarget);
          }}
          onKeyDown={(event) => {
            if (event.key !== 'ArrowDown' || open === 'limits') return;
            event.preventDefault();
            openFrom('limits', event.currentTarget);
          }}
        >
          <ChatIcon name="clock" size={13} />
          {chipText !== null && <span aria-hidden="true">{chipText}</span>}
        </button>
      )}
      {showUsageChip && (
        <button
          type="button"
          className="agent-chat-context"
          aria-label={usage?.label ?? 'Usage'}
          aria-expanded={open === 'usage'}
          aria-haspopup="dialog"
          onClick={(event) => {
            toggle('usage', event.currentTarget);
          }}
          onKeyDown={(event) => {
            if (event.key !== 'ArrowDown' || open === 'usage') return;
            event.preventDefault();
            openFrom('usage', event.currentTarget);
          }}
        >
          <span aria-hidden="true">{usage?.badge ?? 'Usage'}</span>
        </button>
      )}
      {open !== null && (
        <UsagePopover
          data={data}
          focusLimits={open === 'limits'}
          shells={shells}
          onClose={() => {
            close(true);
          }}
        />
      )}
    </span>
  );
}

/** Every chat that shows this has its agent on this PC. */
const COMPUTER = 'this PC';

/** How much the agent may do with the apps here; it opens what that means, and why. */
function ComputerLevelChip({
  title,
  level,
  neverAsks,
  chip,
  open,
  setOpen,
  openSettings,
}: {
  /** What `levelHeadline` says. */
  title: string;
  /** Null where there is none to promise. */
  level: ComputerLevel | null;
  neverAsks: boolean;
  /** False where the row has no room: ⋯ opens it then. */
  chip: boolean;
  open: boolean;
  setOpen: (open: boolean) => void;
  openSettings: (() => void) | undefined;
}) {
  const anchor = useRef<HTMLSpanElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    popover.current?.focus();
    const outside = (event: MouseEvent) => {
      if (!anchor.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener('mousedown', outside);
    return () => {
      document.removeEventListener('mousedown', outside);
    };
  }, [open, setOpen]);
  return (
    <span className="agent-chat-menu-anchor" ref={anchor}>
      {chip && (
        <button
          ref={button}
          type="button"
          className="agent-chat-context"
          aria-label={`Apps on ${COMPUTER}: ${title}`}
          aria-haspopup="dialog"
          aria-expanded={open}
          onClick={() => {
            setOpen(!open);
          }}
        >
          {title}
        </button>
      )}
      {open && (
        <div
          ref={popover}
          className="agent-chat-popover agent-chat-level"
          role="dialog"
          aria-label={`Apps on ${COMPUTER}`}
          tabIndex={-1}
          onKeyDown={(event) => {
            if (event.key !== 'Escape') return;
            event.stopPropagation();
            setOpen(false);
            button.current?.focus();
          }}
        >
          <strong>{title}</strong>
          {level !== null && (
            <>
              {/* "Agents ask you" isn't so while nothing does. */}
              {(!neverAsks || level.trust !== 'ask') && (
                <p>{trustSentence(level.trust, COMPUTER)}</p>
              )}
              <p className="agent-chat-level-why">{whyLevel(level, COMPUTER)}</p>
            </>
          )}
          {neverAsks && (
            <>
              <p>{NEVER_ASK.means}</p>
              <p className="agent-chat-level-why">{NEVER_ASK.details(COMPUTER)}</p>
            </>
          )}
          {openSettings !== undefined && (
            <button
              type="button"
              className="agent-chat-outline-button agent-chat-small-button"
              onClick={() => {
                setOpen(false);
                openSettings();
              }}
            >
              Computer use settings…
            </button>
          )}
        </div>
      )}
    </span>
  );
}

export function StatusPill({ status, tier = 'full' }: { status: ChatStatus; tier?: HeaderTier }) {
  const label = statusLabel(status, tier);
  return (
    <span
      className="agent-chat-status"
      data-kind={status.kind}
      data-dot-only={label === null ? true : undefined}
      role="status"
      aria-label={status.accessibleLabel}
    >
      {status.spinner ? (
        <span className="agent-chat-status-spinner" aria-hidden="true" />
      ) : (
        <span className="agent-chat-status-dot" aria-hidden="true" />
      )}
      {label !== null && <span aria-hidden="true">{label}</span>}
    </span>
  );
}

/**
 * The header's bottom border with a context window: a 2px track, the fill (pulsing while the agent
 * compacts) and a red mark where the agent compacts. Its click target is taller than the line.
 */
function ContextLineButton({
  line,
  expanded,
  onOpen,
  buttonRef,
}: {
  line: ContextLine;
  expanded: boolean;
  onOpen: (element: HTMLElement) => void;
  buttonRef: RefObject<HTMLButtonElement | null>;
}) {
  return (
    <button
      ref={buttonRef}
      type="button"
      className="agent-chat-context-line"
      data-testid="agent-chat-context-line"
      data-tone={line.tone}
      title={line.helpText}
      aria-label={line.accessibleLabel}
      aria-haspopup="dialog"
      aria-expanded={expanded}
      onClick={(event) => {
        onOpen(event.currentTarget);
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowDown' || expanded) return;
        event.preventDefault();
        onOpen(event.currentTarget);
      }}
    >
      <span className="agent-chat-context-line-track" aria-hidden="true" />
      <span
        className="agent-chat-context-line-fill"
        aria-hidden="true"
        style={{ width: `${(line.fraction * 100).toFixed(2)}%` }}
      />
      {line.mark !== null && (
        <span
          className="agent-chat-context-line-mark"
          aria-hidden="true"
          style={{
            left: `clamp(0px, calc(${(line.mark * 100).toFixed(2)}% - 1px), calc(100% - 2px))`,
          }}
        />
      )}
    </button>
  );
}

/** The header's width tier, from its own width; full until measured. */
function useHeaderTier() {
  const element = useRef<HTMLElement>(null);
  const [tier, setTier] = useState<HeaderTier>('full');
  useEffect(() => {
    const target = element.current;
    if (target === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (rect !== undefined) setTier(headerTier(rect.width));
    });
    observer.observe(target);
    return () => {
      observer.disconnect();
    };
  }, []);
  return { element, tier };
}

export function AgentChatHeader({
  title,
  subtitle,
  role = null,
  computer,
  openComputerUse,
  status,
  usage,
  cost,
  contextLine,
  shells,
  triggers = null,
  more,
}: {
  title: string;
  subtitle: string;
  /** The role the agent is held to; null when it may do everything. */
  role?: string | null;
  /** What it may do with the apps here, and which it is using. */
  computer?: ChatComputer | undefined;
  /** Show Settings › Computer use. */
  openComputerUse?: (() => void) | undefined;
  status: ChatStatus;
  usage: UsagePopoverData | null;
  cost: string | null;
  /** The bottom border's fill and mark; null keeps a plain border. */
  contextLine: ContextLine | null;
  /** The running background shells, when any run. */
  shells?: ShellsProps | null;
  /** The chat's triggers; null when they can't be read (no project). */
  triggers?: TriggersProps | null;
  /**
   * The ⋯ menu, given the items the row has no room for (first in the menu); null when there is
   * nothing to offer.
   */
  more?: (overflow: readonly ChatMenuItem[]) => ReactNode;
}) {
  const { element, tier } = useHeaderTier();
  const [open, setOpen] = useState<UsageOpen>(null);
  const [levelOpen, setLevelOpen] = useState(false);
  const line = useRef<HTMLButtonElement>(null);
  const trigger = useRef<HTMLElement | null>(null);
  const [close] = useState(() => (returnFocus: boolean) => {
    setOpen(null);
    if (returnFocus) trigger.current?.focus();
  });
  const openFrom = (value: UsageOpen, element: HTMLElement | null) => {
    if (value === null) {
      close(false);
      return;
    }
    trigger.current = element;
    setOpen(value);
  };
  const secondary = showsSecondaryChips(tier);
  // At Off it doesn't have them, and there is nothing to say.
  const level = computer?.level?.trust === 'off' ? null : (computer?.level ?? null);
  const neverAsks = computer?.neverAsks ?? false;
  const headline = levelHeadline(level, neverAsks);
  const using = computer?.using ?? [];
  const runningShells = shells != null && shells.shells.length > 0 ? shells : null;
  const overflow: ChatMenuItem[] = headerOverflow({
    tier,
    contextPercent: usage?.usage?.percent ?? null,
    cost,
    // The plan chip sits above the composer on Windows at every width, never in the header.
    plan: null,
    shellCount: runningShells?.shells.length ?? 0,
    triggers: triggers?.triggers.counts ?? null,
  })
    .filter((item) => item.kind !== 'usage' || usage !== null)
    .map((item) => ({
      id: `overflow-${item.kind}`,
      label: item.title,
      ...(item.detail === null ? {} : { detail: item.detail }),
      accessibleLabel: item.accessibleLabel,
      onSelect: () => {
        // ⋯ has taken focus back by now: Esc in what opens returns to it.
        const opener =
          document.activeElement instanceof HTMLElement ? document.activeElement : null;
        if (item.kind === 'triggers') {
          trigger.current = opener;
          triggers?.triggers.setOpen(true);
        } else openFrom('usage', opener);
      },
    }));
  if (headline !== null && !secondary) {
    overflow.unshift({
      id: 'overflow-computer',
      label: `Apps on ${COMPUTER}`,
      detail: headline,
      onSelect: () => {
        setLevelOpen(true);
      },
    });
  }
  const bar = (
    <header
      className="agent-chat-header"
      ref={element}
      data-tier={tier}
      data-context-line={contextLine !== null ? true : undefined}
    >
      <div className="agent-chat-header-title">
        <div className="agent-chat-title-row">
          <div className="agent-chat-title">{title}</div>
          {role !== null && (
            <span className="agent-chat-role" title={roleEnforcement(role)}>
              <span className="agent-chat-role-word">Role: </span>
              {role}
            </span>
          )}
        </div>
        {subtitle !== '' && <div className="agent-chat-subtitle">{subtitle}</div>}
      </div>
      {/* Sized to their words on one line: the title gives way, never these. */}
      <div className="agent-chat-header-controls">
        {headline !== null && (
          <ComputerLevelChip
            title={headline}
            level={level}
            neverAsks={neverAsks}
            chip={secondary}
            open={levelOpen}
            setOpen={setLevelOpen}
            openSettings={openComputerUse}
          />
        )}
        <StatusPill status={status} tier={tier} />
        {secondary && runningShells !== null && (
          <AgentChatShells {...runningShells} short={tier !== 'full'} />
        )}
        {usage !== null && (
          <UsageAnchor
            data={usage}
            tier={tier}
            open={open}
            openFrom={openFrom}
            close={close}
            showUsageChip={contextLine === null && secondary}
            shells={secondary ? null : runningShells}
            line={line}
          />
        )}
        {secondary && cost !== null && <span className="agent-chat-cost">{cost}</span>}
        {triggers !== null && (
          <AgentChatTriggers
            {...triggers}
            chip={secondary}
            short={tier !== 'full'}
            returnFocus={trigger}
          />
        )}
        {more?.(overflow)}
      </div>
      {contextLine !== null && (
        <ContextLineButton
          line={contextLine}
          expanded={open === 'usage'}
          buttonRef={line}
          onOpen={(element) => {
            openFrom('usage', element);
          }}
        />
      )}
    </header>
  );
  return (
    <>
      {bar}
      {/* Always there, so that a screen reader hears what comes into it. */}
      <div className="agent-chat-in-use" role="status">
        {using.length > 0 && <span>{`Using ${appsInUse(using, COMPUTER)}`}</span>}
      </div>
    </>
  );
}
