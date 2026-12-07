// The agent chat's banners (States.dc.html; CHAT-4.1): "Usage limit reached · resets at 4:00 PM"
// with "Notify me", failed messages with "Retry", and "Codex isn’t signed in" with "Sign in".
// Which ones show is model/agentChatSession `chatBanners`.
import { useState } from 'react';
import { formatResetTime } from '../../model/agentChatFormat.ts';
import type { ChatBanner } from '../../model/agentChatSession.ts';
import { PurePointLogo } from '../../theme/PurePointLogo.tsx';
import { ChatIcon } from './agentChatParts.tsx';

export interface BannerActions {
  /** Schedule the reset reminder; absent hides "Notify me". */
  readonly notify?: ((atMs: number) => void) | undefined;
  /** Whether the reminder for this reset is already set. */
  readonly notified?: ((atMs: number) => boolean) | undefined;
  readonly retry?: (() => void) | undefined;
  readonly signIn?: (() => void) | undefined;
}

function UsageLimitBanner({
  resetsAtMs,
  now,
  actions,
}: {
  resetsAtMs: number | null;
  now: number;
  actions: BannerActions;
}) {
  const [askedAt, setAskedAt] = useState<number | null>(null);
  const { notify } = actions;
  const set =
    resetsAtMs !== null && (askedAt === resetsAtMs || actions.notified?.(resetsAtMs) === true);
  return (
    <div className="agent-chat-banner" data-kind="usage" role="alert">
      <ChatIcon name="clock" size={18} />
      <span className="agent-chat-banner-text">
        {resetsAtMs === null
          ? 'Usage limit reached'
          : `Usage limit reached · resets at ${formatResetTime(resetsAtMs, now)}`}
      </span>
      {resetsAtMs !== null && notify !== undefined && !set && (
        <button
          type="button"
          className="agent-chat-banner-button"
          onClick={() => {
            setAskedAt(resetsAtMs);
            notify(resetsAtMs);
          }}
        >
          Notify me
        </button>
      )}
    </div>
  );
}

export function AgentChatBanners({
  banners,
  agent,
  now,
  actions,
}: {
  banners: readonly ChatBanner[];
  agent: string;
  now: number;
  actions: BannerActions;
}) {
  return (
    <>
      {banners.map((banner) => {
        switch (banner.kind) {
          case 'usageLimit':
            return (
              <UsageLimitBanner
                key="usage"
                resetsAtMs={banner.resetsAtMs}
                now={now}
                actions={actions}
              />
            );
          case 'retryAfterSignIn':
          case 'lostConnection':
            return (
              <div key={banner.kind} className="agent-chat-banner" data-kind="lost" role="alert">
                <ChatIcon name="alert" size={18} />
                <span className="agent-chat-banner-text">
                  {banner.kind === 'lostConnection'
                    ? `Lost connection to ${agent}`
                    : 'Message failed'}
                </span>
                {actions.retry !== undefined && (
                  <button
                    type="button"
                    className="agent-chat-banner-button"
                    onClick={actions.retry}
                  >
                    Retry
                  </button>
                )}
              </div>
            );
          case 'turnError':
            return (
              <div key="turn-error" className="agent-chat-banner" data-kind="lost" role="alert">
                <ChatIcon name="alert" size={18} />
                <span className="agent-chat-banner-text">{banner.message}</span>
                {actions.retry !== undefined && (
                  <button
                    type="button"
                    className="agent-chat-banner-button"
                    onClick={actions.retry}
                  >
                    Retry
                  </button>
                )}
              </div>
            );
          case 'signIn':
            return (
              <div key="signin" className="agent-chat-banner" data-kind="signin" role="alert">
                <PurePointLogo size={22} />
                <span className="agent-chat-banner-text">{agent} isn’t signed in</span>
                {actions.signIn !== undefined && (
                  <button
                    type="button"
                    className="agent-chat-banner-button"
                    onClick={actions.signIn}
                  >
                    Sign in
                  </button>
                )}
              </div>
            );
        }
      })}
    </>
  );
}
