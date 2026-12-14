// The header's ⋯ menu (CP02; docs/design/cli-parity-brief.md round 1): Sessions…, Fork this chat,
// Rename…, Review…, Stats and Saved permissions, each only when the agent supports it
// (model/agentChatControls `moreMenu`). Sessions, Rename, Stats and Saved permissions open as
// popovers under ⋯; Open and Fork answer `spawned {agent_id}`, which opens that agent's chat in a
// new tab of the same worktree through the host.
import { useEffect, useRef, useState } from 'react';
import { type MoreAction, type MoreMenuItem, sessionRows } from '../../model/agentChatControls.ts';
import { formatCost, formatTokens } from '../../model/agentChatFormat.ts';
import type { ActionResult, SavedPermission, SessionStats } from '../../protocol';
import type { AgentConversation } from '../../state/agentConversation.ts';
import { ChatIcon, type ChatMenuItem, ChatMenuButton, ChatPopover } from './agentChatParts.tsx';

export interface MoreMenuProps {
  readonly items: readonly MoreMenuItem[];
  readonly runAction: AgentConversation['runAction'];
  /** This chat's native session, marked Current in Sessions. */
  readonly currentSessionId: string | undefined;
  /** This chat's title, for Rename and the fork announcement. */
  readonly title: string;
  readonly projectName: string | null;
  /** The agent's product name: "OpenCode will ask again". */
  readonly agent: string;
  /** Open an agent's chat as a new tab in this worktree. */
  readonly openAgent?: ((agentId: string) => void) | undefined;
  /** Review… opens the review picker (round 2); absent until it exists. */
  readonly onReview?: (() => void) | undefined;
  /** A turn runs: Review… waits, shown disabled with "After this turn" (decision 17). */
  readonly reviewWaits?: boolean | undefined;
  readonly announce: (text: string) => void;
  /**
   * What the header row has no room for at its width (Usage…, Plan, Background shells), first
   * and above a rule (model/agentChatControls `headerOverflow`).
   */
  readonly overflow?: readonly ChatMenuItem[] | undefined;
}

type Panel = Exclude<MoreAction, 'fork' | 'review'>;

type Loaded<T> =
  | { readonly state: 'loading' }
  | { readonly state: 'failed' }
  | { readonly state: 'loaded'; readonly value: T };

/** Run an action when the panel opens; the result, or failed. */
function useActionResult<T>(
  load: () => Promise<ActionResult | null>,
  pick: (result: ActionResult) => T | null,
): [Loaded<T>, () => void] {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: 'loading' });
  const [serial, setSerial] = useState(0);
  const loadRef = useRef(load);
  const pickRef = useRef(pick);
  useEffect(() => {
    loadRef.current = load;
    pickRef.current = pick;
  });
  useEffect(() => {
    let current = true;
    void loadRef.current().then((result) => {
      if (!current) return;
      const value = result === null ? null : pickRef.current(result);
      setLoaded(value === null ? { state: 'failed' } : { state: 'loaded', value });
    });
    return () => {
      current = false;
    };
  }, [serial]);
  return [
    loaded,
    () => {
      setSerial((value) => value + 1);
    },
  ];
}

function Sessions({
  props,
  close,
}: {
  props: MoreMenuProps;
  close: (returnFocus: boolean) => void;
}) {
  const { runAction, openAgent, announce } = props;
  const [loaded] = useActionResult(
    () => runAction({ type: 'list_sessions' }, true),
    (result) => (result.type === 'sessions' ? result.sessions : null),
  );
  const [busy, setBusy] = useState(false);
  const spawn = async (action: Parameters<typeof runAction>[0], announcement: string) => {
    setBusy(true);
    const result = await runAction(action);
    setBusy(false);
    if (result?.type !== 'spawned') return;
    openAgent?.(result.agent_id);
    announce(announcement);
    close(false);
  };
  const rows = loaded.state === 'loaded' ? sessionRows(loaded.value, props.currentSessionId) : [];
  return (
    <>
      <div className="agent-chat-popover-title">Sessions</div>
      {loaded.state === 'failed' && <div className="agent-chat-popover-empty">Unavailable</div>}
      {loaded.state === 'loaded' && rows.length === 0 && (
        <div className="agent-chat-popover-empty">None</div>
      )}
      {rows.length > 0 && (
        <ul className="agent-chat-popover-list" aria-label="Sessions">
          {rows.map((row) => {
            const title = row.current ? props.title : row.title;
            return (
              <li key={row.id} className="agent-chat-session-row">
                <span className="agent-chat-session-title">
                  {title}
                  {row.current && <span className="agent-chat-current-tag">Current</span>}
                </span>
                {row.age !== null && <span className="agent-chat-session-age">{row.age}</span>}
                {!row.current && openAgent !== undefined && (
                  <button
                    type="button"
                    className="agent-chat-outline-button agent-chat-small-button"
                    aria-label={row.age === null ? `Open ${title}` : `Open ${title}, ${row.age}`}
                    disabled={busy}
                    onClick={() => {
                      void spawn(
                        { type: 'open_session', session_id: row.id },
                        `Opened “${title}” in a new tab`,
                      );
                    }}
                  >
                    Open
                  </button>
                )}
                {row.current && props.items.some((item) => item.id === 'fork') && (
                  <button
                    type="button"
                    className="agent-chat-outline-button agent-chat-small-button"
                    aria-label={`Fork ${title}`}
                    disabled={busy}
                    onClick={() => {
                      void spawn({ type: 'fork' }, `Forked “${title}” into a new tab`);
                    }}
                  >
                    Fork
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </>
  );
}

function Rename({ props, close }: { props: MoreMenuProps; close: (returnFocus: boolean) => void }) {
  const [name, setName] = useState(props.title);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    const title = name.trim();
    if (title === '' || busy) return;
    setBusy(true);
    const result = await props.runAction({ type: 'rename', title });
    setBusy(false);
    if (result === null) return;
    props.announce(`Renamed to “${title}”`);
    close(true);
  };
  return (
    <form
      className="agent-chat-rename"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
    >
      <div className="agent-chat-popover-title">Rename</div>
      <input
        className="agent-chat-text-field"
        aria-label="Chat name"
        value={name}
        onChange={(event) => {
          setName(event.target.value);
        }}
      />
      <div className="agent-chat-popover-actions">
        <button
          type="button"
          className="agent-chat-outline-button agent-chat-small-button"
          onClick={() => {
            close(true);
          }}
        >
          Cancel
        </button>
        <button
          type="submit"
          className="agent-chat-primary-button agent-chat-small-button"
          disabled={busy || name.trim() === ''}
        >
          Rename
        </button>
      </div>
    </form>
  );
}

function StatRows({ rows }: { rows: readonly (readonly [string, string | undefined])[] }) {
  const shown = rows.filter((row): row is readonly [string, string] => row[1] !== undefined);
  if (shown.length === 0) return null;
  return (
    <>
      {shown.map(([label, value]) => (
        <div key={label} className="agent-chat-usage-row">
          <span>{label}</span>
          <span className="agent-chat-usage-value">{value}</span>
        </div>
      ))}
    </>
  );
}

const count = (value: number | undefined) =>
  value === undefined ? undefined : value.toLocaleString();

function Stats({ props }: { props: MoreMenuProps }) {
  const [loaded] = useActionResult<SessionStats>(
    () => props.runAction({ type: 'stats' }, true),
    (result) => (result.type === 'stats' ? result.stats : null),
  );
  const heading = [
    'Stats',
    props.projectName,
    loaded.state === 'loaded' ? loaded.value.period : null,
  ]
    .filter((part): part is string => part != null && part !== '')
    .join(' · ');
  if (loaded.state !== 'loaded') {
    return (
      <>
        <div className="agent-chat-popover-title">{heading}</div>
        {loaded.state === 'failed' && <div className="agent-chat-popover-empty">Unavailable</div>}
      </>
    );
  }
  const stats = loaded.value;
  const tokens = stats.tokens;
  const tools = [...(stats.tools ?? [])].sort((a, b) => b.calls - a.calls).slice(0, 6);
  return (
    <>
      <div className="agent-chat-popover-title">{heading}</div>
      <div className="agent-chat-stat-grid">
        {(
          [
            ['Sessions', stats.sessions],
            ['Messages', stats.messages],
            ['Days', stats.days],
          ] as const
        )
          .filter(([, value]) => value !== undefined)
          .map(([label, value]) => (
            <div key={label}>
              <b>{count(value)}</b>
              <span>{label}</span>
            </div>
          ))}
      </div>
      {(tokens !== undefined || stats.cost !== undefined) && (
        <div className="agent-chat-usage-section">
          <div className="agent-chat-usage-section-title">Tokens</div>
          <StatRows
            rows={[
              ['Input', tokens === undefined ? undefined : formatTokens(tokens.input_tokens)],
              ['Output', tokens === undefined ? undefined : formatTokens(tokens.output_tokens)],
              [
                'Reasoning',
                tokens === undefined || tokens.reasoning_tokens === 0
                  ? undefined
                  : formatTokens(tokens.reasoning_tokens),
              ],
              [
                'Cache read · write',
                tokens === undefined
                  ? undefined
                  : `${formatTokens(tokens.cache_read_tokens)} · ${formatTokens(tokens.cache_write_tokens)}`,
              ],
              [
                'Cost',
                stats.cost === undefined
                  ? undefined
                  : formatCost(stats.cost.amount, stats.cost.currency),
              ],
            ]}
          />
        </div>
      )}
      {(stats.models ?? []).length > 0 && (
        <div className="agent-chat-usage-section">
          <div className="agent-chat-usage-section-title">Models</div>
          <StatRows
            rows={(stats.models ?? []).map((model) => [
              model.model,
              model.messages === undefined ? undefined : count(model.messages),
            ])}
          />
        </div>
      )}
      {tools.length > 0 && (
        <div className="agent-chat-usage-section">
          <div className="agent-chat-usage-section-title">Tools</div>
          <StatRows
            rows={tools.map((tool) => [
              tool.name,
              tool.failures === undefined || tool.failures === 0
                ? count(tool.calls)
                : `${count(tool.calls) ?? ''} · ${count(tool.failures) ?? ''} failed`,
            ])}
          />
        </div>
      )}
    </>
  );
}

function SavedPermissions({ props }: { props: MoreMenuProps }) {
  const [loaded, reload] = useActionResult<SavedPermission[]>(
    () => props.runAction({ type: 'saved_permissions' }, true),
    (result) => (result.type === 'saved_permissions' ? result.rules : null),
  );
  const [revoked, setRevoked] = useState<ReadonlySet<string>>(new Set());
  const rules =
    loaded.state === 'loaded' ? loaded.value.filter((rule) => !revoked.has(rule.id)) : [];
  const title = ['Saved permissions', props.projectName]
    .filter((part): part is string => part !== null && part !== '')
    .join(' · ');
  return (
    <>
      <div className="agent-chat-popover-title">{title}</div>
      {loaded.state === 'failed' && <div className="agent-chat-popover-empty">Unavailable</div>}
      {loaded.state === 'loaded' && rules.length === 0 && (
        <div className="agent-chat-popover-empty">None saved.</div>
      )}
      {rules.length > 0 && (
        <ul className="agent-chat-popover-list" aria-label="Saved permissions">
          {rules.map((rule) => (
            <li key={rule.id} className="agent-chat-permission-row">
              <span className="agent-chat-permission-kind">{rule.permission}</span>
              <code className="agent-chat-permission-pattern">{rule.pattern}</code>
              <button
                type="button"
                className="agent-chat-outline-button agent-chat-small-button"
                aria-label={`Revoke ${rule.permission} ${rule.pattern}`}
                onClick={() => {
                  void props
                    .runAction({ type: 'revoke_permission', id: rule.id })
                    .then((result) => {
                      if (result === null) return;
                      setRevoked((previous) => new Set(previous).add(rule.id));
                      props.announce(
                        `Revoked ${rule.permission} ${rule.pattern}. ${props.agent} will ask again`,
                      );
                      reload();
                    });
                }}
              >
                Revoke
              </button>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

const PANEL_LABEL: Record<Panel, string> = {
  sessions: 'Sessions',
  rename: 'Rename',
  stats: 'Stats',
  saved_permissions: 'Saved permissions',
};

/** ⋯ and the popovers it opens. Hidden by the caller when `items` and `overflow` are empty. */
export function AgentChatMoreMenu(props: MoreMenuProps) {
  const [panel, setPanel] = useState<Panel | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const { runAction, openAgent, announce } = props;
  const fork = async () => {
    const result = await runAction({ type: 'fork' });
    if (result?.type !== 'spawned') return;
    openAgent?.(result.agent_id);
    announce(`Forked “${props.title}” into a new tab`);
  };
  const items = props.items
    .filter((item) => item.id !== 'review' || props.onReview !== undefined)
    .map((item) => ({
      id: item.id,
      label: item.label,
      ...(item.id === 'review' && props.reviewWaits === true
        ? { disabled: true, detail: 'After this turn' }
        : {}),
      onSelect: () => {
        switch (item.id) {
          case 'fork':
            void fork();
            break;
          case 'review':
            props.onReview?.();
            break;
          default:
            setPanel(item.id);
        }
      },
    }));
  const overflow = props.overflow ?? [];
  const entries: ChatMenuItem[] = [
    ...overflow.map((item, index) =>
      index === overflow.length - 1 ? { ...item, separatorAfter: true } : item,
    ),
    ...items,
  ];
  const close = (returnFocus: boolean) => {
    setPanel(null);
    if (returnFocus) button.current?.focus();
  };
  return (
    <span className="agent-chat-menu-anchor">
      <ChatMenuButton
        label="More options"
        className="agent-chat-icon-button agent-chat-more"
        items={entries}
        align="end"
        buttonRef={button}
      >
        <ChatIcon name="dots" size={18} />
      </ChatMenuButton>
      {panel !== null && (
        <ChatPopover
          label={PANEL_LABEL[panel]}
          className={`agent-chat-more-panel agent-chat-more-${panel}`}
          testId={`agent-chat-${panel}`}
          onClose={close}
        >
          {panel === 'sessions' && <Sessions props={props} close={close} />}
          {panel === 'rename' && <Rename props={props} close={close} />}
          {panel === 'stats' && <Stats props={props} />}
          {panel === 'saved_permissions' && <SavedPermissions props={props} />}
        </ChatPopover>
      )}
    </span>
  );
}
