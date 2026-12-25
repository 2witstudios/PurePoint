// One chat's triggers (docs/product/triggers.md). The header counts them from the agent's status;
// the list is read when the popover opens or the status offers a pull request's events, and again
// whenever the status reports a newer revision.
// The daemon that owns the chat answers every change with the whole list, so nothing is guessed.
import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  type TriggerCounts,
  triggerCounts,
  type TriggerDraft,
} from '../model/agentChatTriggers.ts';
import { refusalText } from '../model/meshErrors.ts';
import type {
  PullRequestLink,
  Response,
  TemplateInfo,
  Trigger,
  TriggerPreset,
  TriggerSummary,
  TriggerSwitch,
} from '../protocol';
import { type DaemonRequester, describeRequestError } from '../services/daemonConnection.ts';

type TriggersReply = Extract<Response, { type: 'agent_triggers' }>;

export type TriggerChange =
  | { readonly type: 'agent_trigger_add'; readonly triggers: TriggerDraft[] }
  | { readonly type: 'agent_trigger_add_preset'; readonly name: string }
  | {
      readonly type: 'agent_trigger_update';
      readonly trigger_id: string;
      readonly trigger: TriggerDraft;
    }
  | {
      readonly type: 'agent_trigger_set';
      readonly trigger_id: string;
      readonly state: TriggerSwitch;
    }
  | { readonly type: 'agent_trigger_remove'; readonly trigger_id: string }
  | { readonly type: 'agent_pr_subscribe' }
  | { readonly type: 'agent_pr_offer_dismiss' };

export interface ChatTriggers {
  readonly counts: TriggerCounts;
  /** Null until the list is read. */
  readonly triggers: readonly Trigger[] | null;
  readonly pullRequest: PullRequestLink | null;
  /** The pull request whose events the chat is offered, until the person answers. */
  readonly offer: PullRequestLink | null;
  readonly prompts: readonly TemplateInfo[];
  readonly presets: readonly TriggerPreset[];
  /** Why the last request failed. */
  readonly error: string | null;
  /** A change is on its way; the views ignore another until it is answered. */
  readonly busy: boolean;
  /** The popover opened or closed: the list, prompts and presets are read while it is open. */
  readonly open: boolean;
  readonly setOpen: (open: boolean) => void;
  /** Send a change; resolves false when the daemon refused it (the reason is in `error`). */
  readonly change: (change: TriggerChange) => Promise<boolean>;
  readonly dismissError: () => void;
}

const NO_COUNTS: TriggerCounts = { on: 0, paused: 0 };

interface Scope {
  readonly agentId: string;
  readonly client: DaemonRequester;
  readonly projectRoot: string;
}

/** Every trigger request answers the chat's whole list; throws with the daemon's reason. */
async function askTriggers(
  { agentId, client, projectRoot }: Scope,
  body: TriggerChange | { readonly type: 'agent_triggers_get' },
): Promise<TriggersReply> {
  const response = await client.send({ ...body, project_root: projectRoot, agent_id: agentId });
  if (response.type === 'agent_triggers') return response;
  throw new Error(response.type === 'error' ? refusalText(response) : 'Unexpected reply');
}

/** The chat's triggers, or null when there is no project to ask about. */
export function useChatTriggers(
  agentId: string,
  client: DaemonRequester | null,
  projectRoot: string | null,
  summary: TriggerSummary | null,
): ChatTriggers | null {
  const scope = useMemo(
    () => (client === null || projectRoot === null ? null : { agentId, client, projectRoot }),
    [agentId, client, projectRoot],
  );
  const [held, setHeld] = useState<{ scope: Scope | null; reply: TriggersReply } | null>(null);
  const [library, setLibrary] = useState<{
    prompts: readonly TemplateInfo[];
    presets: readonly TriggerPreset[];
  }>({ prompts: [], presets: [] });
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  const reply = held !== null && held.scope === scope ? held.reply : null;

  // Replies can cross: an older list never replaces a newer one.
  const accept = useCallback(
    (next: TriggersReply) => {
      setHeld((previous) =>
        previous?.scope === scope && previous.reply.revision > next.revision
          ? previous
          : { scope, reply: next },
      );
      setError(null);
    },
    [scope],
  );
  const refuse = useCallback((failure: unknown) => {
    setError(describeRequestError(failure));
  }, []);

  const revision = summary?.revision ?? 0;
  const offered = summary?.offer_pr_events ?? false;
  const stale =
    (open || offered) &&
    (reply === null || reply.revision < revision || (offered && !reply.offer_pr_events));
  useEffect(() => {
    if (!stale || scope === null) return;
    askTriggers(scope, { type: 'agent_triggers_get' }).then(accept, refuse);
  }, [stale, revision, scope, accept, refuse]);

  useEffect(() => {
    if (!open || scope === null) return;
    let current = true;
    const { client: daemon, projectRoot: project_root } = scope;
    void Promise.allSettled([
      daemon.send({ type: 'list_templates', project_root }),
      daemon.send({ type: 'list_trigger_presets', project_root }),
    ]).then(([templates, presets]) => {
      if (!current) return;
      setLibrary({
        prompts:
          templates.status === 'fulfilled' && templates.value.type === 'template_list'
            ? templates.value.templates
            : [],
        presets:
          presets.status === 'fulfilled' && presets.value.type === 'trigger_presets'
            ? presets.value.presets
            : [],
      });
    });
    return () => {
      current = false;
    };
  }, [open, scope]);

  if (scope === null) return null;
  return {
    counts:
      reply !== null && reply.revision >= revision
        ? triggerCounts(reply.triggers)
        : (summary ?? NO_COUNTS),
    triggers: reply?.triggers ?? null,
    pullRequest: reply?.pull_request ?? null,
    // The status can withdraw it before the answer comes: the bar, and the focus in it, stay until then.
    offer: (offered || busy) && reply?.offer_pr_events ? reply.pull_request : null,
    ...library,
    error,
    busy,
    open,
    setOpen,
    change: async (body) => {
      setBusy(true);
      try {
        accept(await askTriggers(scope, body));
        return true;
      } catch (failure) {
        refuse(failure);
        return false;
      } finally {
        setBusy(false);
      }
    },
    dismissError: () => {
      setError(null);
    },
  };
}
