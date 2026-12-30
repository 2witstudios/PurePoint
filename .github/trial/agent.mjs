// A chat agent on Codex's protocol that runs the command it is sent, as an agent's shell would,
// and says what came out: RUN ["program", "argument", …]
import { execFile } from 'node:child_process';
import { createInterface } from 'node:readline';
if (process.argv.includes('--version')) { console.log('codex-cli 0.171.0'); process.exit(0); }
const send = (frame) => process.stdout.write(`${JSON.stringify(frame)}\n`);
let threadId = `trial-${process.pid}`, turns = 0;
createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined || method === undefined) return;
  if (method === 'thread/start' || method === 'thread/resume') {
    threadId = params?.threadId ?? threadId;
    return send({ id, result: { thread: { id: threadId, turns: [] }, model: 'trial' } });
  }
  if (method === 'account/read') return send({ id, result: { account: { type: 'apiKey' } } });
  if (method !== 'turn/start') return send({ id, result: { data: [] } });
  const turnId = `turn-${++turns}`;
  send({ id, result: { turn: { id: turnId, status: 'inProgress' } } });
  send({ method: 'turn/started', params: { threadId, turn: { id: turnId } } });
  const says = (text) => {
    send({ method: 'item/completed', params: { threadId, turnId, item: { id: `reply-${turns}`, type: 'agentMessage', text } } });
    send({ method: 'turn/completed', params: { threadId, turn: { id: turnId, status: 'completed' } } });
  };
  const run = /RUN (\[.*\])/s.exec(params.input?.map((it) => it.text ?? '').join('') ?? '');
  if (!run) return says('nothing to run');
  const [program, ...args] = JSON.parse(run[1]);
  execFile(program, args, { windowsHide: true, maxBuffer: 1 << 24 }, (error, out, err) => says(`RAN ${turns} exit ${error?.code ?? 0}\n${out}\n${err}`));
});
