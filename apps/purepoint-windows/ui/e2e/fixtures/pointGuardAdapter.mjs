import { createInterface } from 'node:readline';

const sessionId = 'point-guard-acp-fixture';
const write = (frame) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n');
const update = (content) =>
  write({
    method: 'session/update',
    params: { sessionId, update: { sessionUpdate: 'agent_message_chunk', content } },
  });

for await (const line of createInterface({ input: process.stdin })) {
  const { id, method } = JSON.parse(line);
  if (id === undefined) continue;
  switch (method) {
    case 'initialize':
      write({ id, result: { protocolVersion: 1, agentCapabilities: {} } });
      break;
    case 'session/new':
      write({ id, result: { sessionId } });
      break;
    case 'session/prompt':
      update({ type: 'text', text: 'Fixture reply: streamed from the loopback provider.' });
      write({ id, result: { stopReason: 'end_turn' } });
      break;
    default:
      write({ id, error: { code: -32601, message: 'Method not found' } });
  }
}
