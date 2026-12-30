import { createInterface } from 'node:readline';

if (process.argv.includes('--version')) {
  console.log('codex-cli 0.171.0');
  process.exit(0);
}

const input = createInterface({ input: process.stdin });
let threadId = `fixture-thread-${process.pid}`;
let turns = 0;
const send = (frame) => process.stdout.write(`${JSON.stringify(frame)}\n`);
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
      send({
        method: 'item/completed',
        params: {
          threadId,
          turnId,
          item: {
            id: `fixture-reply-${turns}`,
            type: 'agentMessage',
            text: 'Saved chat fixture reply',
          },
        },
      });
      send({
        method: 'turn/completed',
        params: { threadId, turn: { id: turnId, status: 'completed' } },
      });
      break;
    }
    default:
      send({ id, result: { data: [] } });
  }
});
