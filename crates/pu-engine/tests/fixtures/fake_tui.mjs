// Slow-rendering fake of Claude Code's input box, for delivery tests on
// Windows (ConPTY). Same behaviour and knobs as fake_tui.py, which needs
// termios:
//   READY_DELAY_MS    keystrokes are discarded and no box is drawn until this
//                     elapses (models Claude still loading hooks / first render)
//   PROCESS_DELAY_MS  each typed character becomes visible this long after it
//                     arrives (models a loaded machine); Enter is handled
//                     immediately on arrival, so it can submit a fragment
//   SWALLOW_ENTER     number of leading Enter presses to ignore
//   DROP_EVERY        drop every Nth printable character (models a TUI that
//                     loses keystrokes, so typing never matches)
//   IGNORE_CTRL_U     ignore Ctrl-U, so clearing must fall back to Backspace
//   NO_ECHO           submit turns without drawing them above the box (models
//                     an echo the screen check cannot see)
//   SWALLOW_CLEARS    a swallowed Enter also empties the box without submitting
//                     (models another writer clearing it, e.g. a phone's Ctrl-U)
//   BLANK_ON_ENTER    number of leading Enter presses that are ignored and
//                     leave the screen without an input box (models Enter
//                     landing mid-redraw, so the box cannot be read)
//   SUBMIT_LOG        file that receives one JSON line per submitted turn
//   BOX_LOG           file overwritten with the box contents on every redraw
//   HOLD_DRAW_FOR     when the box equals this text, log it before waiting
//   BOX_DRAW_RELEASE  file the test creates to release that redraw
import { appendFileSync, existsSync, writeFileSync } from 'node:fs';

const READY_DELAY = Number(process.env.READY_DELAY_MS ?? '0');
const PROCESS_DELAY = Number(process.env.PROCESS_DELAY_MS ?? '0');
let swallow = Number(process.env.SWALLOW_ENTER ?? '0');
let blank = Number(process.env.BLANK_ON_ENTER ?? '0');
const swallowClears = process.env.SWALLOW_CLEARS === '1';
const dropEvery = Number(process.env.DROP_EVERY ?? '0');
const ignoreCtrlU = process.env.IGNORE_CTRL_U === '1';
const noEcho = process.env.NO_ECHO === '1';
const logPath = process.env.SUBMIT_LOG;
const boxLog = process.env.BOX_LOG;
const holdDrawFor = process.env.HOLD_DRAW_FOR;
const boxDrawRelease = process.env.BOX_DRAW_RELEASE;
const drawWait = new Int32Array(new SharedArrayBuffer(4));
let printable = 0;
const COLS = 60;

const transcript = [];
const buf = [];
const pending = []; // [due time ms, char]
let ready = false;

const emit = (s) => process.stdout.write(s);

function draw() {
  const text = buf.join('');
  if (boxLog) writeFileSync(boxLog, text);
  if (text === holdDrawFor) {
    while (!existsSync(boxDrawRelease)) Atomics.wait(drawWait, 0, 0, 10);
  }
  const rows = ['\x1b[2J\x1b[H'];
  for (const t of transcript.slice(-8)) rows.push('\x1b[1m> ' + t + '\x1b[0m\r\n');
  rows.push('╭' + '─'.repeat(COLS - 2) + '╮\r\n');
  const chunks = [];
  for (let i = 0; i < text.length; i += COLS - 6) chunks.push(text.slice(i, i + COLS - 6));
  if (!chunks.length) chunks.push('');
  chunks.forEach((c, i) => {
    rows.push('│ ' + (i === 0 ? '>' : ' ') + ' ' + c.padEnd(COLS - 6) + ' │\r\n');
  });
  rows.push('╰' + '─'.repeat(COLS - 2) + '╯\r\n');
  emit(rows.join(''));
}

function submit(text) {
  if (logPath) appendFileSync(logPath, JSON.stringify(text) + '\n');
  if (!noEcho) transcript.push(text);
  buf.length = 0;
  draw();
}

process.stdin.setRawMode(true);
process.stdin.setEncoding('utf8');
emit('loading hooks...\r\n');

process.stdin.on('data', (data) => {
  // Not ready: drop every byte that arrives.
  if (!ready) return;
  for (const ch of data) {
    if (ch === '\r') {
      if (blank > 0) {
        blank -= 1;
        emit('\x1b[2J\x1b[Hredrawing...\r\n');
        continue;
      }
      if (swallow > 0) {
        swallow -= 1;
        if (swallowClears) {
          pending.length = 0;
          buf.length = 0;
          draw();
        }
        continue;
      }
      submit(buf.join(''));
    } else if (ch === '\x15') {
      if (ignoreCtrlU) continue;
      pending.length = 0;
      buf.length = 0;
      draw();
    } else if (ch === '\x7f' || ch === '\b') {
      if (buf.length) {
        buf.pop();
        draw();
      }
    } else if (ch >= ' ') {
      printable += 1;
      if (dropEvery && printable % dropEvery === 0) continue;
      if (PROCESS_DELAY) {
        const last = pending.length ? pending[pending.length - 1][0] : Date.now();
        pending.push([Math.max(last, Date.now()) + PROCESS_DELAY, ch]);
      } else {
        buf.push(ch);
        draw();
      }
    }
  }
});

setTimeout(() => {
  ready = true;
  draw();
  setInterval(() => {
    const now = Date.now();
    let changed = false;
    while (pending.length && pending[0][0] <= now) {
      buf.push(pending.shift()[1]);
      changed = true;
    }
    if (changed) draw();
  }, 2);
}, READY_DELAY);
