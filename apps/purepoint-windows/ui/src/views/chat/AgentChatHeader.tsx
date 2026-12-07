// The agent chat header and usage popover (Conversation.dc.html, States.dc.html; CHAT-4.2): the
// title and "Claude · project · branch", the status pill ("Ready" / "Working · 0:48"), the
// usage button with context ring and the cost. Each appears only with its
// data and capability (model/agentChatSession).
import { type ReactNode, useEffect, useRef, useState } from 'react';
import type {
  ContextBreakdownModel,
  LimitChipModel,
  LimitRow,
  McpRow,
} from '../../model/agentChatControls.ts';
import { formatTokens } from '../../model/agentChatFormat.ts';
import type {
  ChatStatus,
  McpSummary,
  UsageRow,
  UsageSummary,
} from '../../model/agentChatSession.ts';
import { ChatIcon } from './agentChatParts.tsx';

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
}: {
  data: UsagePopoverData;
  onClose: () => void;
  focusLimits?: boolean;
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
            <div className="agent-chat-usage-caption">context used</div>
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

function UsageButton({ data }: { data: UsagePopoverData }) {
  const [open, setOpen] = useState<'usage' | 'limits' | null>(null);
  const anchor = useRef<HTMLSpanElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (open === null) return;
    const close = (event: MouseEvent) => {
      if (!anchor.current?.contains(event.target as Node)) setOpen(null);
    };
    document.addEventListener('mousedown', close);
    return () => {
      document.removeEventListener('mousedown', close);
    };
  }, [open]);
  const { usage, limitChip } = data;
  return (
    <span className="agent-chat-menu-anchor agent-chat-usage-anchor" ref={anchor}>
      {limitChip != null && (
        <button
          type="button"
          className="agent-chat-context agent-chat-limit-chip"
          aria-label={limitChip.accessibleLabel}
          aria-expanded={open === 'limits'}
          aria-haspopup="dialog"
          onClick={() => {
            setOpen((value) => (value === 'limits' ? null : 'limits'));
          }}
          onKeyDown={(event) => {
            if (event.key !== 'ArrowDown' || open === 'limits') return;
            event.preventDefault();
            setOpen('limits');
          }}
        >
          <ChatIcon name="clock" size={13} />
          <span aria-hidden="true">{limitChip.label}</span>
        </button>
      )}
      <button
        ref={button}
        type="button"
        className="agent-chat-context"
        aria-label={usage?.label ?? 'Usage'}
        aria-expanded={open === 'usage'}
        aria-haspopup="dialog"
        onClick={() => {
          setOpen((value) => (value === 'usage' ? null : 'usage'));
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowDown' || open === 'usage') return;
          event.preventDefault();
          setOpen('usage');
        }}
      >
        {usage !== null && usage.percent !== null && (
          <ContextRing percent={usage.percent} size={16} stroke={5} accent={false} />
        )}
        <span aria-hidden="true">{usage?.badge ?? 'Usage'}</span>
      </button>
      {open !== null && (
        <UsagePopover
          data={data}
          focusLimits={open === 'limits'}
          onClose={() => {
            setOpen(null);
            button.current?.focus();
          }}
        />
      )}
    </span>
  );
}

export function StatusPill({ status }: { status: ChatStatus }) {
  return (
    <span
      className="agent-chat-status"
      data-kind={status.kind}
      role="status"
      aria-label={status.accessibleLabel}
    >
      {status.spinner ? (
        <span className="agent-chat-status-spinner" aria-hidden="true" />
      ) : (
        <span className="agent-chat-status-dot" aria-hidden="true" />
      )}
      <span aria-hidden="true">{status.label}</span>
    </span>
  );
}

export function AgentChatHeader({
  title,
  subtitle,
  status,
  usage,
  cost,
  shells,
  more,
}: {
  title: string;
  subtitle: string;
  status: ChatStatus;
  usage: UsagePopoverData | null;
  cost: string | null;
  /** The background shells chip, when shells run. */
  shells?: ReactNode;
  /** The ⋯ menu, when the agent offers anything for it. */
  more?: ReactNode;
}) {
  return (
    <header className="agent-chat-header">
      <div className="agent-chat-header-title">
        <div className="agent-chat-title">{title}</div>
        {subtitle !== '' && <div className="agent-chat-subtitle">{subtitle}</div>}
      </div>
      <div className="agent-chat-header-controls">
        <StatusPill status={status} />
        {shells}
        {usage !== null && <UsageButton data={usage} />}
        {cost !== null && <span className="agent-chat-cost">{cost}</span>}
        {more}
      </div>
    </header>
  );
}
