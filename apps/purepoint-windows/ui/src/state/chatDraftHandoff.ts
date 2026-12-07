// A draft handed to a chat that is about to open (SES-B "Fork from here"): the forked chat holds
// the conversation before the message, and the message waits in its composer. The chat reads
// the draft when it mounts and clears it once shown.

const drafts = new Map<string, string>();

/** Leave `text` for the chat of `agentId` to show in its composer when it opens. */
export function handDraftTo(agentId: string, text: string): void {
  drafts.set(agentId, text);
}

/** The draft left for `agentId`, if any; it stays until `clearHandedDraft`. */
export function handedDraft(agentId: string): string | null {
  return drafts.get(agentId) ?? null;
}

export function clearHandedDraft(agentId: string): void {
  drafts.delete(agentId);
}
