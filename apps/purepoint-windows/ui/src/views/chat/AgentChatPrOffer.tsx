// Above the composer once a chat opens a pull request (docs/product/triggers.md): follow it, or
// not. Nothing is added without the click, and the daemon offers each pull request once.
import { useState } from 'react';
import { subscriptionDrafts } from '../../model/agentChatTriggers.ts';
import type { ChatTriggers } from '../../state/chatTriggers.ts';
import { ChatIcon } from './agentChatParts.tsx';

export function AgentChatPrOffer({
  triggers: { offer, triggers, error, busy, change },
  onAnswered,
}: {
  triggers: ChatTriggers;
  /** The offer was taken or dismissed, so the bar is leaving with the focus. */
  onAnswered: (announcement: string) => void;
}) {
  const [refused, setRefused] = useState(false);
  if (offer === null) return null;
  const pullRequest = `PR #${String(offer.number)}`;
  const answer = async (request: Parameters<typeof change>[0], announcement: string) => {
    if (busy) return;
    const changed = await change(request);
    setRefused(!changed);
    if (changed) onAnswered(announcement);
  };
  return (
    <section className="agent-chat-pr-offer" aria-label={`${pullRequest} opened`}>
      <div className="agent-chat-pr-offer-row">
        <span title={offer.title}>
          {pullRequest}
          <span className="agent-chat-pr-offer-opened"> opened</span>
        </span>
        <button
          type="button"
          className="trigger-button trigger-primary"
          onClick={() => {
            void answer(
              { type: 'agent_trigger_add', triggers: subscriptionDrafts(triggers ?? []) },
              `Subscribed to ${pullRequest}`,
            );
          }}
        >
          Subscribe to PR events
        </button>
        <button
          type="button"
          className="agent-chat-pr-offer-dismiss"
          aria-label="Dismiss"
          onClick={() => {
            void answer({ type: 'agent_pr_offer_dismiss' }, 'Dismissed');
          }}
        >
          <ChatIcon name="close" size={13} />
        </button>
      </div>
      {refused && error !== null && (
        <p className="trigger-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
