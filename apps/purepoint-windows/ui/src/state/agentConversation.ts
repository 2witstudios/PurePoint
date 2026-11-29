// One chat agent's conversation as a pane shows it. The Windows backend has no conversation
// stream yet, so this polls `conversation_get`: quickly while a turn runs, slowly otherwise, and
// at once after anything the person does. (The macOS app follows `conversation_subscribe`.)
import { useCallback, useEffect, useRef, useState } from 'react';
import { isConversationRunning } from '../model/conversation.ts';
import type { Decision, Request, Snapshot } from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection.ts';

export const CONVERSATION_POLL_RUNNING_MS = 400;
export const CONVERSATION_POLL_IDLE_MS = 2500;

export interface AgentConversation {
  snapshot: Snapshot | null;
  /** Why the conversation cannot be shown or the last action failed. */
  error: string | null;
  /** Requests being answered, until the daemon confirms. */
  answering: ReadonlySet<string>;
  /** Submit a message. Resolves false when nothing was sent. */
  send: (text: string) => Promise<boolean>;
  interrupt: () => void;
  respond: (requestId: string, decision: Decision) => void;
}

function message(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return String(error);
}

export function useAgentConversation(
  agentId: string,
  client: DaemonRequester | null,
): AgentConversation {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [answering, setAnswering] = useState<ReadonlySet<string>>(new Set());
  const refreshRef = useRef<() => Promise<void>>(() => Promise.resolve());

  useEffect(() => {
    if (client === null) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let running = false;

    const refresh = async (): Promise<void> => {
      clearTimeout(timer);
      try {
        const response = await client.send({ type: 'conversation_get', agent_id: agentId });
        if (cancelled) return;
        if (response.type === 'conversation') {
          const next = response.snapshot;
          running = isConversationRunning(next);
          setSnapshot((previous) => (previous?.revision === next.revision ? previous : next));
          setAnswering((previous) => {
            const pending = new Set(next.requests.map((request) => request.id));
            const kept = [...previous].filter((id) => pending.has(id));
            return kept.length === previous.size ? previous : new Set(kept);
          });
          setError(null);
        } else if (response.type === 'error') {
          setError(response.message);
        }
      } catch (failure) {
        if (cancelled) return;
        setError(message(failure));
      }
      timer = setTimeout(
        () => void refresh(),
        running ? CONVERSATION_POLL_RUNNING_MS : CONVERSATION_POLL_IDLE_MS,
      );
    };
    refreshRef.current = refresh;
    void refresh();
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [agentId, client]);

  const perform = useCallback(
    async (request: Request): Promise<boolean> => {
      if (client === null) {
        setError('Not connected to PurePoint.');
        return false;
      }
      try {
        const response = await client.send(request);
        if (response.type === 'error') {
          setError(response.message);
          return false;
        }
        setError(null);
        await refreshRef.current();
        return true;
      } catch (failure) {
        setError(message(failure));
        return false;
      }
    },
    [client],
  );

  const send = useCallback(
    (text: string) => perform({ type: 'conversation_send', agent_id: agentId, text }),
    [agentId, perform],
  );
  const interrupt = useCallback(() => {
    void perform({ type: 'conversation_interrupt', agent_id: agentId });
  }, [agentId, perform]);
  const respond = useCallback(
    (requestId: string, decision: Decision) => {
      setAnswering((previous) => new Set(previous).add(requestId));
      void perform({
        type: 'conversation_respond',
        agent_id: agentId,
        request_id: requestId,
        decision,
      }).then((sent) => {
        if (sent) return;
        setAnswering((previous) => {
          const next = new Set(previous);
          next.delete(requestId);
          return next;
        });
      });
    },
    [agentId, perform],
  );

  return { snapshot, error, answering, send, interrupt, respond };
}
