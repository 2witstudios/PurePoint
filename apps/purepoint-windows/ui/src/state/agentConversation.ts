// One chat agent's conversation as a pane shows it. The Windows backend has no conversation
// stream yet, so this asks the daemon for what changed since the revision it holds
// (`conversation_poll`): quickly while a turn runs, slowly otherwise, and at once after anything
// the person does. Each answer is the events since then, folded with the same reducer the macOS
// app uses on its stream, or a whole snapshot when the daemon no longer holds that far back.
import { useCallback, useEffect, useRef, useState } from 'react';
import { applyConversationEvent, isConversationRunning } from '../model/conversation.ts';
import type { Attachment, Decision, Mention, Request, Snapshot } from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection.ts';

export const CONVERSATION_POLL_RUNNING_MS = 400;
export const CONVERSATION_POLL_IDLE_MS = 2500;
/** Newest items asked for; older ones are counted in `omitted_items`. */
export const CONVERSATION_ITEM_LIMIT = 400;

export interface AgentConversation {
  snapshot: Snapshot | null;
  /** Why the conversation cannot be shown or the last action failed. */
  error: string | null;
  /** Requests being answered, until the daemon confirms. */
  answering: ReadonlySet<string>;
  /**
   * Submit a message, with files uploaded by `attach_file` and files named with `@`.
   * It waits in `snapshot.queued` while a turn runs. Resolves false when nothing was sent.
   */
  send: (text: string, attachments?: Attachment[], mentions?: Mention[]) => Promise<boolean>;
  interrupt: () => void;
  respond: (requestId: string, decision: Decision) => void;
  /** Change the model (`capabilities.set_model`); the snapshot shows it once the agent confirms. */
  setModel: (model: string) => Promise<boolean>;
  /** Change the mode (`capabilities.set_mode`). */
  setMode: (mode: string) => Promise<boolean>;
  /** Hand a queued message to the agent now (`capabilities.steer`). */
  sendNow: (queuedId: string) => Promise<boolean>;
  /** Remove a queued message so it is never sent. */
  unqueue: (queuedId: string) => Promise<boolean>;
  /** Compact the conversation (`capabilities.compact`). */
  compact: () => Promise<boolean>;
  /** Send the last failed or stopped turn's message again. */
  retry: () => Promise<boolean>;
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
    let held: Snapshot | null = null;

    const refresh = async (): Promise<void> => {
      clearTimeout(timer);
      try {
        const response = await client.send(
          held === null
            ? { type: 'conversation_get', agent_id: agentId, limit: CONVERSATION_ITEM_LIMIT }
            : {
                type: 'conversation_poll',
                agent_id: agentId,
                after_revision: held.revision,
                limit: CONVERSATION_ITEM_LIMIT,
              },
        );
        if (cancelled) return;
        let next: Snapshot | null = null;
        if (response.type === 'conversation') {
          next = response.snapshot;
        } else if (response.type === 'conversation_updates' && held !== null) {
          next =
            response.events.length === 0
              ? held
              : {
                  ...response.events.reduce(applyConversationEvent, held),
                  revision: response.revision,
                };
        }
        if (next !== null) {
          const shown = next;
          held = shown;
          running = isConversationRunning(shown);
          setSnapshot((previous) => (previous?.revision === shown.revision ? previous : shown));
          setAnswering((previous) => {
            const pending = new Set(shown.requests.map((request) => request.id));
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
    (text: string, attachments: Attachment[] = [], mentions: Mention[] = []) =>
      perform({
        type: 'conversation_send',
        agent_id: agentId,
        text,
        // Left out when empty, so a text-only message reads as it always has.
        ...(attachments.length > 0 ? { attachments } : {}),
        ...(mentions.length > 0 ? { mentions } : {}),
      }),
    [agentId, perform],
  );
  const setModel = useCallback(
    (model: string) => perform({ type: 'conversation_set_model', agent_id: agentId, model }),
    [agentId, perform],
  );
  const setMode = useCallback(
    (mode: string) => perform({ type: 'conversation_set_mode', agent_id: agentId, mode }),
    [agentId, perform],
  );
  const sendNow = useCallback(
    (queuedId: string) =>
      perform({ type: 'conversation_steer', agent_id: agentId, queued_id: queuedId }),
    [agentId, perform],
  );
  const unqueue = useCallback(
    (queuedId: string) =>
      perform({ type: 'conversation_unqueue', agent_id: agentId, queued_id: queuedId }),
    [agentId, perform],
  );
  const compact = useCallback(
    () => perform({ type: 'conversation_compact', agent_id: agentId }),
    [agentId, perform],
  );
  const retry = useCallback(
    () => perform({ type: 'conversation_retry', agent_id: agentId }),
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

  return {
    snapshot,
    error,
    answering,
    send,
    interrupt,
    respond,
    setModel,
    setMode,
    sendNow,
    unqueue,
    compact,
    retry,
  };
}
