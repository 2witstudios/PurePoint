// Text put in a chat's message box from elsewhere: a simulator pane's Add to Chat (SIM-31, C5).
// It is added after what is typed there, on a line of its own, and never sent. A chat whose
// composer is on screen takes it at once; one that is not gets it as a handed draft when it
// opens (state/chatDraftHandoff.ts). Also when each chat's pane last had the focus, which is how
// a pane chooses among its workspace's chats.
import { draftAdding } from '../model/sim';
import { handDraftTo, handedDraft } from './chatDraftHandoff';

type Listener = (text: string) => void;

const listeners = new Map<string, Set<Listener>>();
const usedAt = new Map<string, number>();

/** Adds `text` to the message box of `agentId`'s chat, after what is typed there. */
export function addToChatDraft(agentId: string, text: string): void {
  const open = listeners.get(agentId);
  if (open !== undefined && open.size > 0) {
    for (const listener of open) listener(text);
    return;
  }
  handDraftTo(agentId, draftAdding(handedDraft(agentId) ?? '', text));
}

/** A composer takes what is added to its chat's message box. Returns the unsubscribe. */
export function onChatDraftAddition(agentId: string, listener: Listener): () => void {
  const set = listeners.get(agentId) ?? new Set<Listener>();
  set.add(listener);
  listeners.set(agentId, set);
  return () => {
    set.delete(listener);
    if (set.size === 0) listeners.delete(agentId);
  };
}

/** `agentId`'s chat pane has the focus now. */
export function noteChatUsed(agentId: string, now: number = Date.now()): void {
  usedAt.set(agentId, now);
}

/** When `agentId`'s chat pane last had the focus, or null. */
export function chatUsedAt(agentId: string): number | null {
  return usedAt.get(agentId) ?? null;
}
