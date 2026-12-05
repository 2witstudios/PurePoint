import { useEffect, useMemo, useState, type ReactNode } from 'react';
import type { Request, Response } from '../../protocol';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import type { PiChatModel } from '../../state/piChat.ts';
import { isLoopbackUrl } from '../../model/browser.ts';
import type { JsonValue } from '../../model/piChatDomain.ts';
import { AgentChatView } from './AgentChatView.tsx';
import { PointGuardConversationLayout } from './PointGuardConversationLayout.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

interface PointGuardSelection {
  readonly session: string;
  readonly sessions: string[];
  readonly label: string;
  readonly cwd: string;
}

function selection(value: JsonValue): PointGuardSelection | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const { session, sessions, label, cwd } = value;
  if (typeof session !== 'string' || typeof label !== 'string' || typeof cwd !== 'string')
    return null;
  return {
    session,
    label,
    cwd,
    sessions: Array.isArray(sessions) ? sessions.filter((id) => typeof id === 'string') : [],
  };
}

export function usePointGuardSelection(chat: PiChatModel, connected: boolean, endpoint: string) {
  const [current, setCurrent] = useState<{
    endpoint: string;
    selection: PointGuardSelection;
  } | null>(null);
  useEffect(() => {
    if (!connected) return;
    const lifetime = new AbortController();
    const disposed = () => lifetime.signal.aborted;
    let timer: ReturnType<typeof setTimeout>;
    let hadAcp = false;
    const refresh = async () => {
      try {
        const value = await chat.pointGuardRequest('point_guard_state');
        const selected = selection(value);
        if (disposed()) return;
        if (hadAcp && selected === null) await chat.refreshPointGuardNative();
        hadAcp = selected !== null;
        if (!disposed()) setCurrent(selected === null ? null : { endpoint, selection: selected });
      } catch {
        // Native-only bridge versions predate this discovery request.
      } finally {
        if (!disposed()) timer = setTimeout(() => void refresh(), 2000);
      }
    };
    void refresh();
    return () => {
      lifetime.abort();
      clearTimeout(timer);
    };
  }, [chat, connected, endpoint]);
  return connected && current?.endpoint === endpoint ? current.selection : null;
}

function requester(chat: Pick<PiChatModel, 'pointGuardRequest'>, session: string): DaemonRequester {
  return {
    async send(request: Request): Promise<Response> {
      const { type, ...fields } = request;
      if (request.type === 'attach_file') {
        return (await chat.pointGuardRequest('point_guard_attach', {
          session,
          uploadId: request.upload_id,
          name: request.name,
          offset: request.offset ?? 0,
          data: request.data_base64,
          done: request.done ?? false,
        })) as unknown as Response;
      }
      if (!type.startsWith('conversation_'))
        return {
          type: 'error',
          code: 'NOT_SUPPORTED',
          message: 'This operation is unavailable in Point Guard.',
        };
      return (await chat.pointGuardRequest(type.replace(/^conversation_/, 'point_guard_'), {
        ...(fields as Record<string, JsonValue>),
        session,
      })) as unknown as Response;
    },
  };
}

export function AcpPointGuardChat({
  chat,
  selection: selected,
  compact,
  expanded,
  onToggle,
  isFocused,
  endpoint = '',
  tabBar,
}: {
  chat: Pick<PiChatModel, 'pointGuardRequest'>;
  selection: PointGuardSelection;
  compact: boolean;
  expanded: boolean;
  onToggle: () => void;
  isFocused: boolean;
  endpoint?: string;
  tabBar?: ReactNode;
}) {
  const client = useMemo(() => requester(chat, selected.session), [chat, selected.session]);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const change = async (next?: string) => {
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      await chat.pointGuardRequest(next === undefined ? 'point_guard_new' : 'point_guard_select', {
        session: selected.session,
        ...(next === undefined ? {} : { selected: next }),
      });
      if (compact && expanded) onToggle();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setPending(false);
    }
  };

  return (
    <div className="pg-chat" data-testid="acp-point-guard">
      <PointGuardConversationLayout
        compact={compact}
        expanded={expanded}
        onToggle={onToggle}
        tabBar={tabBar}
        actions={
          <button
            className="pg-text-icon-button"
            type="button"
            disabled={pending}
            onClick={() => void change()}
          >
            New chat
          </button>
        }
        sidebar={
          <div className="pg-conversation-list">
            <QuietScrollLayer axis="both" />
            {selected.sessions.map((id, index) => (
              <button
                key={id}
                className="pg-conversation-row"
                type="button"
                aria-current={id === selected.session}
                disabled={pending || id === selected.session}
                onClick={() => void change(id)}
              >
                {id === selected.session
                  ? 'Current conversation'
                  : `Conversation ${String(selected.sessions.length - index)}`}
              </button>
            ))}
          </div>
        }
      >
        <div className="pg-chat-content">
          {error !== null && (
            <div className="agent-chat-error" role="alert">
              {error}
            </div>
          )}
          <AgentChatView
            key={selected.session}
            agentId={selected.session}
            agentType=""
            agentName={selected.label}
            client={client}
            directSend
            autoFocus={isFocused}
            host={{
              root: selected.cwd,
              allowRetry: false,
              machineIdentity: isLoopbackUrl(endpoint.replace(/^ws/, 'http')) ? 'local' : null,
            }}
          />
        </div>
      </PointGuardConversationLayout>
    </div>
  );
}
