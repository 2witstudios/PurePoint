import type { DaemonRequester } from './daemonConnection.ts';

const MAX_BYTES = 64 * 1024 * 1024;

/** Fetch a conversation item's image with the same bounds as the other chat clients. */
export async function readConversationImage(
  client: DaemonRequester,
  agentId: string,
  itemId: string,
  attachmentIndex: number,
  mime: string,
  signal: AbortSignal,
): Promise<string | null> {
  const response = await client.send({
    type: 'conversation_attachment_read',
    agent_id: agentId,
    item_id: itemId,
    attachment_index: attachmentIndex,
    offset: 0,
  });
  if (signal.aborted || response.type !== 'conversation_attachment_data') return null;
  const data = response.data_base64;
  // Base64 is four characters for every three bytes.
  if (data.length === 0 || (data.length / 4) * 3 > MAX_BYTES + 2) return null;
  return `data:${mime};base64,${data}`;
}
