// The agent chat header and usage popover (Conversation.dc.html, States.dc.html; CHAT-4.2): the
// logo, title and "Claude · project · branch", the status pill ("Ready" / "Working · 0:48"), the
// context ring that opens the usage popover, the cost and More options. Each appears only with its
// data and capability (model/agentChatSession).
import { useEffect, useRef, useState } from 'react';
import type {
  ChatStatus,
  McpSummary,
  UsageRow,
  UsageSummary,
} from '../../model/agentChatSession.ts';
import { type ChatMenuItem, ChatIcon, ChatLogo, ChatMenuButton } from './agentChatParts.tsx';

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
  readonly usage: UsageSummary;
  readonly model: string | null;
  readonly mcp: McpSummary | null;
  readonly account: string | null;
  readonly onCompact?: (() => void) | undefined;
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
export function UsagePopover({ data, onClose }: { data: UsagePopoverData; onClose: () => void }) {
  const { usage, model, mcp, account, onCompact } = data;
  const details = model !== null || mcp !== null || account !== null;
  return (
    <div
      className="agent-chat-popover agent-chat-usage"
      role="dialog"
      aria-label={usage.label}
      data-testid="agent-chat-usage"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <div className="agent-chat-usage-head">
        {usage.percent !== null && (
          <ContextRing percent={usage.percent} size={40} stroke={4} accent />
        )}
        <div>
          <div className="agent-chat-usage-headline">{usage.headline}</div>
          <div className="agent-chat-usage-caption">context used</div>
        </div>
      </div>
      {usage.rows.length > 0 && (
        <div className="agent-chat-usage-rows">
          {usage.rows.map((row) => (
            <Row key={row.label} row={row} />
          ))}
        </div>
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
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const button = useRef<HTMLButtonElement>(null);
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
  const { usage } = data;
  return (
    <span className="agent-chat-menu-anchor" ref={anchor}>
      <button
        ref={button}
        type="button"
        className="agent-chat-context"
        aria-label={usage.label}
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => {
          setOpen((value) => !value);
        }}
      >
        {usage.percent !== null && (
          <ContextRing percent={usage.percent} size={16} stroke={5} accent={false} />
        )}
        <span aria-hidden="true">{usage.badge}</span>
      </button>
      {open && (
        <UsagePopover
          data={data}
          onClose={() => {
            setOpen(false);
            button.current?.focus();
          }}
        />
      )}
    </span>
  );
}

export function StatusPill({ status }: { status: ChatStatus }) {
  return (
    <span className="agent-chat-status" data-kind={status.kind}>
      <span className="agent-chat-status-dot" />
      {status.label}
    </span>
  );
}

export function AgentChatHeader({
  title,
  subtitle,
  status,
  usage,
  cost,
  moreItems,
}: {
  title: string;
  subtitle: string;
  status: ChatStatus;
  usage: UsagePopoverData | null;
  cost: string | null;
  moreItems: readonly ChatMenuItem[];
}) {
  return (
    <header className="agent-chat-header">
      <div className="agent-chat-header-title">
        <ChatLogo size={28} />
        <div className="agent-chat-header-text">
          <div className="agent-chat-title">{title}</div>
          {subtitle !== '' && <div className="agent-chat-subtitle">{subtitle}</div>}
        </div>
      </div>
      <div className="agent-chat-header-controls">
        <StatusPill status={status} />
        {usage !== null && <UsageButton data={usage} />}
        {cost !== null && <span className="agent-chat-cost">{cost}</span>}
        {moreItems.length > 0 && (
          <ChatMenuButton
            label="More options"
            className="agent-chat-icon-button agent-chat-more"
            items={moreItems}
            align="end"
          >
            <ChatIcon name="more" size={18} />
          </ChatMenuButton>
        )}
      </div>
    </header>
  );
}
