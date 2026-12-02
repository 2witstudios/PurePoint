// The conversation controls the redesigned agent chat calls (CHAT-4.x). CHAT-2.5 adds them to
// `useAgentConversation` (state/agentConversation.ts) with these exact names; until it lands the
// chat codes against this interface and finds each action on the conversation it is given. An
// action the conversation does not have yet is absent here, and its control is not drawn — the
// same rule as a capability the agent lacks (CHATUI-004).
import type { AgentConversation } from './agentConversation.ts';

/** A file uploaded with `attach_file`, already on the daemon's disk (pu-core `Attachment`). */
export interface ConversationAttachment {
  readonly path: string;
  /** Its media type, such as `image/png`. */
  readonly mime: string;
}

/** A file the person named with `@` (pu-core `Mention`). */
export interface ConversationMention {
  readonly path: string;
}

export interface AgentConversationControls {
  /** Send a message with images and mentions. Resolves false when nothing was sent. */
  send(
    text: string,
    attachments: readonly ConversationAttachment[],
    mentions: readonly ConversationMention[],
  ): Promise<boolean>;
  setModel(model: string): void;
  setMode(mode: string): void;
  /** Send a queued message into the running turn now (`conversation_steer`). */
  sendNow(queuedId: string): void;
  /** Drop a queued message (`conversation_unqueue`). */
  unqueue(queuedId: string): void;
  compact(): void;
  /** Resend the last failed turn's message (`conversation_retry`). */
  retry(): void;
}

export type AvailableControls = Partial<Omit<AgentConversationControls, 'send'>> & {
  /**
   * Send text, and the images and mentions when the conversation takes them. Always present:
   * today's text-only `send` ignores the extra arguments, and mentions are in the text as `@path`.
   */
  send: AgentConversationControls['send'];
  /** Whether `send` delivers attachments (the CHAT-2.5 conversation): the attach control. */
  sendsAttachments: boolean;
};

const ACTIONS = ['setModel', 'setMode', 'sendNow', 'unqueue', 'compact', 'retry'] as const;

/** The controls `conversation` has; an action it lacks is left out. */
export function availableControls(conversation: AgentConversation): AvailableControls {
  const source = conversation as unknown as Record<string, unknown>;
  const found: Record<string, unknown> = {};
  for (const name of ACTIONS) {
    const value = source[name];
    if (typeof value === 'function') found[name] = value;
  }
  const send = conversation.send as unknown as AgentConversationControls['send'];
  // The conversation that takes attachments is the one that also has the other CHAT-2.5 actions.
  const sendsAttachments = typeof source.retry === 'function';
  return { ...(found as Partial<AgentConversationControls>), send, sendsAttachments };
}
