import type { Item, ToolCategory } from '../protocol';
import type { PiTranscriptRow } from './piChatDomain.ts';

const toolCategories: Readonly<Partial<Record<string, ToolCategory>>> = {
  read: 'read',
  grep: 'search',
  find: 'search',
  ls: 'search',
  bash: 'execute',
  edit: 'edit',
  write: 'edit',
};

/** Pure presentation for the v1 bridge's messages, after native tool/result reconciliation. */
export function piChatItems(rows: readonly PiTranscriptRow[], notices: readonly string[]): Item[] {
  const items: Item[] = [];
  for (const row of rows) {
    if (row.kind === 'activity') {
      for (const tool of row.tools) {
        const category = toolCategories[tool.name] ?? 'other';
        items.push({
          id: 'tool:' + tool.id,
          type: 'tool',
          status: tool.state === 'running' || tool.state === 'failed' ? tool.state : 'completed',
          name: tool.name,
          title: category === 'edit' ? '' : tool.name,
          category,
          input: '',
          output: tool.text,
        });
      }
      continue;
    }
    const { message } = row;
    if (message.role === 'notice') {
      items.push({
        id: row.id,
        type: 'notice',
        status: 'completed',
        level: 'info',
        text: message.text,
      });
    } else if (message.role === 'user' || message.text.trim() !== '') {
      items.push({
        id: row.id,
        type: message.role === 'user' ? 'user_message' : 'assistant_message',
        status: 'completed',
        text: message.text,
      });
    }
    if (message.error != null) {
      items.push({
        id: 'error:' + message.id,
        type: 'notice',
        status: 'failed',
        level: 'error',
        text: message.error,
      });
    }
  }
  for (const [index, text] of notices.entries()) {
    items.push({
      id: 'notice:' + String(index),
      type: 'notice',
      status: 'completed',
      level: 'info',
      text,
    });
  }
  return items;
}
