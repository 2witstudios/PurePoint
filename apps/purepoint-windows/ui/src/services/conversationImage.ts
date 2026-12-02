import type { DaemonRequester } from './daemonConnection.ts';

const CHUNK_BYTES = 512 * 1024;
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
  const chunks: string[] = [];
  const isAborted = () => signal.aborted;
  let offset = 0;
  while (!isAborted()) {
    const response = await client.send({
      type: 'conversation_attachment_read',
      agent_id: agentId,
      item_id: itemId,
      attachment_index: attachmentIndex,
      offset,
    });
    if (isAborted() || response.type !== 'conversation_attachment_data') return null;
    const chunk = atob(response.data_base64);
    if (chunk.length > Math.min(CHUNK_BYTES, MAX_BYTES - offset)) return null;
    chunks.push(chunk);
    offset += chunk.length;
    if (response.done) {
      return offset === 0 ? null : `data:${mime};base64,${btoa(chunks.join(''))}`;
    }
    if (chunk.length === 0) return null;
  }
  return null;
}
