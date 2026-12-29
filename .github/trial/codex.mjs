// A Codex app server without a model: a turn "CALL <tool> <json>" calls that tool of PurePoint's own
// MCP server, as the daemon handed it to this chat, and says what came back.
import { spawn } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

if (process.argv.includes('--version')) {
  console.log('codex-cli 0.172.0');
  process.exit(0);
}
const LOG = process.env.TRIAL_LOG ?? '/tmp/trial/calls.ndjson';
const log = (entry) => appendFileSync(LOG, `${JSON.stringify(entry)}\n`);
const send = (frame) => process.stdout.write(`${JSON.stringify(frame)}\n`);
let threadId = `trial-${process.pid}`;
let turns = 0;
let tools = null;

function connect(server) {
  const child = spawn(server.command, server.args, { env: { ...process.env, ...server.env }, stdio: ['pipe', 'pipe', 'inherit'] });
  child.on('exit', (code) => log({ mcp: 'ended', code }));
  const waiting = new Map();
  let next = 0;
  const write = (frame) => child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`);
  createInterface({ input: child.stdout }).on('line', (line) => {
    const message = JSON.parse(line);
    if (message.method && message.id !== undefined) write({ id: message.id, error: { code: -32601, message: 'no' } });
    else if (waiting.has(message.id)) waiting.get(message.id)(message);
  });
  const ask = (method, params) => new Promise((done) => {
    next += 1;
    waiting.set(next, done);
    write({ id: next, method, params });
  });
  const ready = ask('initialize', {
    protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'trial', version: '1' },
  }).then((said) => { write({ method: 'notifications/initialized' }); return said; });
  return { ready, ask };
}

async function turn(text) {
  // Works for long, as an agent does that is in the middle of something, and doesn't end when it is asked to.
  if (text.includes('WORK for long') && tools) {
    process.on('SIGTERM', () => log({ asked_to_end: process.pid }));
    log({ working: process.pid });
    return new Promise((done) => setTimeout(() => done('Worked'), 1_200_000));
  }
  const [, name, json] = /CALL (\S+) (\{.*\})/.exec(text) ?? [];
  if (!name) return 'Nothing to call';
  // The short session that names the chat has none. The sender's own line comes after ours, so `.` stays on it.
  if (!tools) return 'Trial';
  const late = (what, seconds) => new Promise((_, no) => setTimeout(() => no(new Error(`${what} took ${seconds} s`)), seconds * 1000));
  log({ asked: name });
  await Promise.race([tools.ready, late('opening the tools', 30)]);
  log({ opened: name });
  const offered = (await tools.ask('tools/list', {})).result?.tools?.map((tool) => tool.name) ?? [];
  log({ listed: offered.filter((one) => one.includes('__')) });
  // So that one that never answers doesn't hold up all that comes after it.
  const said = await Promise.race([tools.ask('tools/call', { name, arguments: JSON.parse(json) }), late(name, name.startsWith('thirdhand') ? 35 : 120)])
    .catch((error) => ({ error: { code: 'NO_ANSWER', message: String(error) } }));
  log({ call: name, offered: offered.includes(name), others: offered.filter((one) => one.includes('__')), said: said.result ?? said.error });
  return `RESULT ${JSON.stringify(said.result ?? said.error)}`;
}

createInterface({ input: process.stdin }).on('line', async (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  if (method === 'thread/start' || method === 'thread/resume') {
    threadId = params?.threadId ?? threadId;
    const given = Object.entries(params?.config ?? {}).filter(([key]) => key.startsWith('mcp_servers'));
    log({ pid: process.pid, method, given: given.map(([key, one]) => [key, one.command, one.args]) });
    const [server] = given.map(([key, one]) => (key === 'mcp_servers' ? Object.values(one)[0] : one));
    if (server && !tools) tools = connect(server);
    send({ id, result: { thread: { id: threadId, turns: [] }, model: 'trial' } });
  } else if (method === 'account/read') {
    send({ id, result: { account: { type: 'apiKey' } } });
  } else if (method === 'turn/start') {
    turns += 1;
    const turnId = `turn-${turns}`;
    send({ id, result: { turn: { id: turnId, status: 'inProgress' } } });
    send({ method: 'turn/started', params: { threadId, turn: { id: turnId } } });
    const words = (params.input ?? []).map((one) => one.text ?? '').join('\n');
    const text = await turn(words).catch((error) => `RESULT failed: ${error}`);
    send({ method: 'item/completed', params: { threadId, turnId, item: { id: `reply-${turns}`, type: 'agentMessage', text } } });
    send({ method: 'turn/completed', params: { threadId, turn: { id: turnId, status: 'completed' } } });
  } else {
    send({ id, result: { data: [] } });
  }
});
