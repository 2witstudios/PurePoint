// One chat agent's conversation as a pane shows it. The Windows backend has no conversation
// stream yet, so this asks the daemon for what changed since the revision it holds
// (`conversation_poll`): quickly while a turn runs, slowly otherwise, and at once after anything
// the person does. Each answer is the events since then, folded with the same reducer the macOS
// app uses on its stream, or a whole snapshot when the daemon no longer holds that far back.
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  applyConversationEvent,
  deliveryLabel,
  isConversationRunning,
  steeringLabel,
} from '../model/conversation.ts';
import { refusalText } from '../model/meshErrors.ts';
import type {
  ActionResult,
  Attachment,
  ConversationAction,
  Decision,
  Delivery,
  Mention,
  Request,
  Snapshot,
} from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection.ts';

export const CONVERSATION_POLL_RUNNING_MS = 400;
export const CONVERSATION_POLL_IDLE_MS = 2500;
/** Newest items asked for; older ones are counted in `omitted_items`. */
export const CONVERSATION_ITEM_LIMIT = 400;
const noRefresh = () => Promise.resolve();

export interface AgentConversation {
  snapshot: Snapshot | null;
  /** Why the conversation cannot be shown or the last action failed. */
  error: string | null;
  steeringFeedback: string | undefined;
  /** Requests being answered, until the daemon confirms. */
  answering: ReadonlySet<string>;
  /** Load the next older page. The callback runs immediately before the transcript is prepended. */
  loadOlder: (beforePrepend: () => void) => Promise<void>;
  /**
   * Submit a message, with files uploaded by `attach_file` and files named with `@`.
   * Resolves false when the daemon receipt could not be confirmed.
   */
  send: (
    text: string,
    attachments?: Attachment[],
    mentions?: Mention[],
    expectedTurnId?: string,
    followUpTurnId?: string,
    queueNext?: boolean,
  ) => Promise<boolean>;
  interrupt: () => void;
  /** Resolves false when the answer did not reach the agent. */
  respond: (requestId: string, decision: Decision) => Promise<boolean>;
  /** Change the model (`capabilities.set_model`); the snapshot shows it once the agent confirms. */
  setModel: (model: string) => Promise<boolean>;
  /** Change the mode (`capabilities.set_mode`). */
  setMode: (mode: string) => Promise<boolean>;
  /** Change the reasoning effort (`capabilities.set_effort`). */
  setEffort: (effort: string) => Promise<boolean>;
  /** Change a setting under ⚙ Options: a choice ID, or `"true"`/`"false"` for a toggle. */
  setSetting: (settingId: string, value: string) => Promise<boolean>;
  /**
   * Do or ask something of the agent's session (`conversation_action`). Resolves the agent's
   * answer, or null when it refused (the reason is in `error` unless `quiet`).
   */
  runAction: (action: ConversationAction, quiet?: boolean) => Promise<ActionResult | null>;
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
  directSend = false,
): AgentConversation {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [lastSteering, setLastSteering] = useState<{ agentId: string; receipt: Delivery } | null>(
    null,
  );
  const [answering, setAnswering] = useState<ReadonlySet<string>>(new Set());
  const refreshRef = useRef<() => Promise<void>>(noRefresh);
  const loadOlderRef = useRef<AgentConversation['loadOlder']>(noRefresh);

  useEffect(() => {
    if (client === null) return;
    const lifetime = new AbortController();
    const isCancelled = () => lifetime.signal.aborted;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let held: Snapshot | null = null;
    let inFlight: Promise<void> | null = null;
    let refreshAgain = false;
    let historyRequest: symbol | null = null;
    const needsRefresh = () => refreshAgain && !isCancelled();

    const publish = (shown: Snapshot) => {
      held = shown;
      setSnapshot(shown);
      setAnswering((previous) => {
        const pending = new Set(shown.requests.map((request) => request.id));
        const kept = [...previous].filter((id) => pending.has(id));
        return kept.length === previous.size ? previous : new Set(kept);
      });
    };

    const poll = async (): Promise<void> => {
      const baseRevision = held?.revision;
      try {
        const response = await client.send(
          baseRevision === undefined
            ? { type: 'conversation_get', agent_id: agentId, limit: CONVERSATION_ITEM_LIMIT }
            : {
                type: 'conversation_poll',
                agent_id: agentId,
                after_revision: baseRevision,
                limit: CONVERSATION_ITEM_LIMIT,
              },
        );
        if (isCancelled()) return;
        if (response.type === 'conversation') {
          if (response.snapshot.agent_id !== agentId) return;
          const latest = response.snapshot;
          // A full reply to this poll is authoritative. A daemon restart can restore
          // an earlier revision, or reach the same revision with different history.
          const recovered =
            held !== null &&
            (latest.revision <= held.revision ||
              latest.thread.native_session_id !== held.thread.native_session_id);
          if (recovered) historyRequest = null;
          const previous = recovered ? null : held;
          const first = latest.items[0]?.id;
          const overlap = previous?.items.findIndex((item) => item.id === first) ?? -1;
          if (previous !== null && overlap > 0) {
            // A resync returns a fresh tail. Keep the older prefix when the windows overlap.
            publish({
              ...latest,
              items: [...previous.items.slice(0, overlap), ...latest.items],
              omitted_items: Math.max(0, (latest.omitted_items ?? 0) - overlap),
            });
          } else {
            publish(latest);
          }
          setError(null);
        } else if (response.type === 'conversation_updates' && held !== null) {
          if (response.agent_id !== agentId || baseRevision !== held.revision) return;
          if (response.revision < held.revision) return;
          if (response.revision > held.revision) {
            publish({
              ...response.events.reduce(
                (current, event) => applyConversationEvent(current, event),
                held,
              ),
              revision: response.revision,
            });
          }
          setError(null);
        } else if (response.type === 'error') {
          setError(refusalText(response));
        }
      } catch (failure) {
        if (isCancelled()) return;
        setError(message(failure));
      }
    };

    const refresh = (): Promise<void> => {
      if (isCancelled()) return Promise.resolve();
      if (inFlight !== null) {
        // An action may have completed after the active poll was sent.
        refreshAgain = true;
        return inFlight;
      }
      clearTimeout(timer);
      inFlight = (async () => {
        do {
          refreshAgain = false;
          await poll();
        } while (needsRefresh());
      })().finally(() => {
        inFlight = null;
        if (!isCancelled()) {
          timer = setTimeout(
            () => void refresh(),
            isConversationRunning(held) ? CONVERSATION_POLL_RUNNING_MS : CONVERSATION_POLL_IDLE_MS,
          );
        }
      });
      return inFlight;
    };

    const loadOlder: AgentConversation['loadOlder'] = async (beforePrepend) => {
      if (
        isCancelled() ||
        historyRequest !== null ||
        held === null ||
        (held.omitted_items ?? 0) === 0
      )
        return;
      const before = held.items[0]?.id;
      if (before === undefined) return;
      const revision = held.revision;
      const pageRequest = Symbol();
      historyRequest = pageRequest;
      const isCurrentPage = () => !isCancelled() && historyRequest === pageRequest;
      try {
        const response = await client.send({
          type: 'conversation_get',
          agent_id: agentId,
          limit: CONVERSATION_ITEM_LIMIT,
          before_item_id: before,
        });
        if (!isCurrentPage() || held.items[0]?.id !== before) return;
        if (response.type === 'error') {
          setError(refusalText(response));
          return;
        }
        if (response.type !== 'conversation' || response.snapshot.agent_id !== agentId) return;
        const page = response.snapshot;
        if (
          page.thread.native_session_id !== held.thread.native_session_id ||
          page.revision < revision ||
          page.items.some((item) => item.id === before)
        )
          return;
        const present = new Set(held.items.map((item) => item.id));
        const older = page.items.filter((item) => !present.has(item.id));
        if (older.length > 0) beforePrepend();
        publish({
          ...held,
          items: [...older, ...held.items],
          omitted_items: page.omitted_items ?? 0,
        });
        setError(null);
      } catch (failure) {
        if (isCurrentPage()) setError(message(failure));
      } finally {
        if (isCurrentPage()) historyRequest = null;
      }
    };

    refreshRef.current = refresh;
    loadOlderRef.current = loadOlder;
    void refresh();
    return () => {
      lifetime.abort();
      clearTimeout(timer);
      refreshRef.current = noRefresh;
      loadOlderRef.current = noRefresh;
    };
  }, [agentId, client]);

  const loadOlder = useCallback<AgentConversation['loadOlder']>(
    (beforePrepend) => loadOlderRef.current(beforePrepend),
    [],
  );

  const perform = useCallback(
    async (request: Request, onStaleSession?: () => void): Promise<boolean> => {
      if (client === null) {
        setError('Not connected to PurePoint.');
        return false;
      }
      const refresh = refreshRef.current;
      try {
        let response = await client.send(request);
        if (refresh !== refreshRef.current) return false;
        const legacySubmit =
          request.type === 'conversation_submit' &&
          response.type === 'error' &&
          response.code === 'PARSE_ERROR' &&
          response.message.includes('unknown variant `conversation_submit`');
        if (legacySubmit) {
          const { agent_id, text, attachments, mentions, expected_session_id } = request;
          response = await client.send({
            type: 'conversation_send',
            agent_id,
            text,
            ...(expected_session_id === undefined ? {} : { expected_session_id }),
            ...(attachments === undefined ? {} : { attachments }),
            ...(mentions === undefined ? {} : { mentions }),
          });
          if (refresh !== refreshRef.current) return false;
        }
        if (response.type === 'error') {
          setError(refusalText(response));
          if (
            response.code === 'INVALID_STATE' &&
            response.message ===
              'This chat has switched sessions. Send again from the current session.'
          ) {
            onStaleSession?.();
          }
          return false;
        }
        if (
          (request.type === 'conversation_submit' ||
            request.type === 'conversation_submit_steered') &&
          !(
            legacySubmit &&
            response.type === 'conversation_sent' &&
            response.agent_id === request.agent_id
          ) &&
          (response.type !== 'conversation_receipt' ||
            response.agent_id !== request.agent_id ||
            response.delivery.request_id !== request.request_id)
        ) {
          setError('PurePoint sent an unexpected chat receipt.');
          return false;
        }
        if (
          request.type === 'conversation_steer_tracked' &&
          (response.type !== 'conversation_receipt' ||
            response.agent_id !== request.agent_id ||
            response.delivery.message_id !== request.queued_id)
        ) {
          setError('PurePoint sent an unexpected steering receipt.');
          return false;
        }
        if (
          response.type === 'conversation_receipt' &&
          (request.type === 'conversation_submit_steered' ||
            request.type === 'conversation_steer_tracked' ||
            response.delivery.steer_outcome === 'joined_running_turn' ||
            steeringLabel(response.delivery) !== undefined)
        ) {
          setLastSteering({ agentId: response.agent_id, receipt: response.delivery });
        } else if (request.type === 'conversation_submit' || request.type === 'conversation_send') {
          setLastSteering(null);
        }
        setError(
          response.type === 'conversation_receipt' ? (response.delivery.error ?? null) : null,
        );
        await refresh();
        return true;
      } catch (failure) {
        if (refresh === refreshRef.current) setError(message(failure));
        return false;
      }
    },
    [client],
  );

  const pendingSubmissions = useRef(
    new Map<
      string,
      {
        requestId: string;
        expectedSessionId: string;
        expectedTurnId: string | undefined;
        followUpTurnId: string | undefined;
      }
    >(),
  );
  const expectedSessionId = snapshot?.thread.native_session_id ?? '';
  const send = useCallback(
    async (
      text: string,
      attachments: Attachment[] = [],
      mentions: Mention[] = [],
      expectedTurnId?: string,
      followUpTurnId?: string,
      queueNext = false,
    ) => {
      const message = {
        agent_id: agentId,
        text,
        ...(attachments.length > 0 ? { attachments } : {}),
        ...(mentions.length > 0 ? { mentions } : {}),
      };
      if (directSend) {
        return (
          expectedTurnId === undefined &&
          perform({
            type: 'conversation_send',
            ...message,
            expected_session_id: expectedSessionId,
          })
        );
      }

      const submissionKey = (sessionId: string) =>
        JSON.stringify([
          agentId,
          sessionId,
          text,
          attachments,
          mentions,
          expectedTurnId !== undefined,
          queueNext,
        ]);
      const currentKey = submissionKey(expectedSessionId);
      // A lost first receipt can be retried after the bootstrap ID arrives.
      // Preserve the original binding, which also participates in its fingerprint.
      const pendingKey = [currentKey, submissionKey('')].find((key) =>
        pendingSubmissions.current.has(key),
      );
      const payload = pendingKey ?? currentKey;
      const pending = pendingSubmissions.current.get(payload) ?? {
        requestId: crypto.randomUUID(),
        expectedSessionId,
        expectedTurnId,
        followUpTurnId,
      };
      pendingSubmissions.current.set(payload, pending);
      const submission = {
        ...message,
        expected_session_id: pending.expectedSessionId,
        request_id: pending.requestId,
        ui: true,
      };
      const sent = await perform(
        pending.expectedTurnId === undefined
          ? {
              type: 'conversation_submit',
              ...submission,
              ...(pending.followUpTurnId === undefined
                ? {}
                : { follow_up_turn_id: pending.followUpTurnId }),
            }
          : {
              type: 'conversation_submit_steered',
              ...submission,
              expected_turn_id: pending.expectedTurnId,
            },
        () => pendingSubmissions.current.delete(payload),
      );
      if (sent) pendingSubmissions.current.delete(payload);
      return sent;
    },
    [agentId, directSend, expectedSessionId, perform],
  );
  const setModel = useCallback(
    (model: string) => perform({ type: 'conversation_set_model', agent_id: agentId, model }),
    [agentId, perform],
  );
  const setMode = useCallback(
    (mode: string) => perform({ type: 'conversation_set_mode', agent_id: agentId, mode }),
    [agentId, perform],
  );
  const setEffort = useCallback(
    (effort: string) => perform({ type: 'conversation_set_effort', agent_id: agentId, effort }),
    [agentId, perform],
  );
  const setSetting = useCallback(
    (settingId: string, value: string) =>
      perform({
        type: 'conversation_set_setting',
        agent_id: agentId,
        setting_id: settingId,
        value,
      }),
    [agentId, perform],
  );
  const runAction = useCallback(
    async (action: ConversationAction, quiet = false): Promise<ActionResult | null> => {
      if (client === null) {
        if (!quiet) setError('Not connected to PurePoint.');
        return null;
      }
      const refresh = refreshRef.current;
      try {
        const response = await client.send({
          type: 'conversation_action',
          agent_id: agentId,
          action,
        });
        if (refresh !== refreshRef.current) return null;
        if (response.type === 'error') {
          if (!quiet) setError(refusalText(response));
          return null;
        }
        const result: ActionResult | null =
          response.type === 'conversation_action_result' && response.agent_id === agentId
            ? response.result
            : response.type === 'ok'
              ? { type: 'ok' }
              : null;
        if (result === null) {
          if (!quiet) setError('PurePoint sent an unexpected answer.');
          return null;
        }
        if (!quiet) setError(null);
        void refresh();
        return result;
      } catch (failure) {
        if (!quiet && refresh === refreshRef.current) setError(message(failure));
        return null;
      }
    },
    [agentId, client],
  );
  const sendNow = useCallback(
    (queuedId: string) => {
      const target = { agent_id: agentId, queued_id: queuedId };
      const expected = snapshot?.turn?.id;
      return perform(
        directSend
          ? { type: 'conversation_steer', ...target }
          : {
              type: 'conversation_steer_tracked',
              ...target,
              ...(expected === undefined ? {} : { expected_turn_id: expected }),
            },
      );
    },
    [agentId, directSend, perform, snapshot?.turn?.id],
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
      return perform({
        type: 'conversation_respond',
        agent_id: agentId,
        request_id: requestId,
        decision,
      }).then((sent) => {
        if (sent) return true;
        setAnswering((previous) => {
          const next = new Set(previous);
          next.delete(requestId);
          return next;
        });
        return false;
      });
    },
    [agentId, perform],
  );

  const initialSteering = lastSteering?.agentId === agentId ? lastSteering.receipt : undefined;
  const latestSteering =
    initialSteering === undefined ? undefined : snapshot?.deliveries?.[initialSteering.request_id];
  const receipt =
    latestSteering?.steer_outcome === 'pending' && initialSteering?.steer_outcome !== 'pending'
      ? initialSteering
      : (latestSteering ?? initialSteering);
  return {
    snapshot,
    error,
    steeringFeedback: steeringLabel(receipt) ?? deliveryLabel(receipt),
    answering,
    loadOlder,
    send,
    interrupt,
    respond,
    setModel,
    setMode,
    setEffort,
    setSetting,
    runAction,
    sendNow,
    unqueue,
    compact,
    retry,
  };
}
