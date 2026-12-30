import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

if (process.argv.includes('--version')) {
  console.log('codex-cli 0.171.0');
  process.exit(0);
}

const input = createInterface({ input: process.stdin });
let threadId = `fixture-thread-${process.pid}`;
let turns = 0;
/** How to start PurePoint's tools, as the daemon tells Codex. */
let purepoint;
const send = (frame) => process.stdout.write(`${JSON.stringify(frame)}\n`);

/** Call one of PurePoint's tools, as Codex does, and give the text it answers with. */
function callTool(params) {
  return new Promise((resolve) => {
    const server = spawn(purepoint.command, purepoint.args, {
      env: { ...process.env, ...purepoint.env },
      stdio: ['pipe', 'pipe', 'ignore'],
      windowsHide: true,
    });
    const say = (frame) => server.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`);
    server.on('error', (error) => resolve(String(error)));
    createInterface({ input: server.stdout }).on('line', (line) => {
      const { id, result, error } = JSON.parse(line);
      if (id === 1) {
        say({ method: 'notifications/initialized' });
        say({ id: 2, method: 'tools/call', params });
      } else if (id === 2) {
        resolve(result?.content?.[0]?.text ?? JSON.stringify(error ?? result));
        server.stdin.end();
      }
    });
    const clientInfo = { name: 'codex', version: '1' };
    const hello = { protocolVersion: '2025-11-25', capabilities: {}, clientInfo };
    say({ id: 1, method: 'initialize', params: hello });
  });
}
input.on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  // The answer to a question ends the turn that asked it.
  if (method === undefined) {
    const turn = { id: `fixture-turn-${turns}`, status: 'completed' };
    send({ method: 'turn/completed', params: { threadId, turn } });
    return;
  }
  switch (method) {
    case 'thread/start':
    case 'thread/resume':
      threadId = params?.threadId ?? threadId;
      purepoint = params?.config?.['mcp_servers.purepoint'] ?? purepoint;
      send({ id, result: { thread: { id: threadId, turns: [] }, model: 'fixture-model' } });
      break;
    case 'account/read':
      send({ id, result: { account: { type: 'apiKey' } } });
      break;
    case 'turn/start': {
      turns += 1;
      const turnId = `fixture-turn-${turns}`;
      send({ id, result: { turn: { id: turnId, status: 'inProgress' } } });
      send({ method: 'turn/started', params: { threadId, turn: { id: turnId } } });
      // "ASK [frame, …]" sends these frames, the last of which is a question.
      const asks = /^ASK (\[.*\])$/s.exec(params.input?.[0]?.text ?? '');
      if (asks !== null) {
        const frames = JSON.parse(asks[1]);
        const last = frames.length - 1;
        frames.forEach((frame, index) => {
          send({
            ...frame,
            ...(index === last ? { id: `fixture-question-${turns}` } : {}),
            params: { threadId, turnId, ...frame.params },
          });
        });
        break;
      }
      const reply = (text) => {
        const item = { id: `fixture-reply-${turnId}`, type: 'agentMessage', text };
        send({ method: 'item/completed', params: { threadId, turnId, item } });
        const turn = { id: turnId, status: 'completed' };
        send({ method: 'turn/completed', params: { threadId, turn } });
      };
      // "CALL {name, arguments}" calls that tool of PurePoint, and says what it answered.
      const calls = /^CALL (\{.*\})$/s.exec(params.input?.[0]?.text ?? '');
      if (calls === null) reply('Saved chat fixture reply');
      else void callTool(JSON.parse(calls[1])).then((said) => reply(`The tool said: ${said}`));
      break;
    }
    default:
      send({ id, result: { data: [] } });
  }
});
