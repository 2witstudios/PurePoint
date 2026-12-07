#!/usr/bin/env python3
"""Slow-rendering fake of Claude Code's input box, for delivery tests.

Knobs (env):
  READY_DELAY_MS    keystrokes are discarded and no box is drawn until this
                    elapses (models Claude still loading hooks / first render)
  PROCESS_DELAY_MS  each typed character becomes visible this long after it
                    arrives (models a loaded machine); Enter is handled
                    immediately on arrival, so it can submit a fragment
  SWALLOW_ENTER     number of leading Enter presses to ignore
  DROP_EVERY        drop every Nth printable character (models a TUI that
                    loses keystrokes, so typing never matches)
  DROP_ONLY         drop only the Nth printable character, once (models a
                    keystroke lost at the head of a long prompt)
  BOX_COLS          width of the box (default 60); a narrow pane
  CLEAR_LOG         file that receives a line each time Ctrl-U arrives
  SPINNER_MS        once typing starts, repaint a status line below the box
                    this often (models Claude Code's spinner while it works:
                    output that is not an echo)
  IGNORE_CTRL_U     ignore Ctrl-U, so clearing must fall back to Backspace
  NO_ECHO           submit turns without drawing them above the box (models
                    an echo the screen check cannot see)
  SWALLOW_CLEARS    a swallowed Enter also empties the box without submitting
                    (models another writer clearing it, e.g. a phone's Ctrl-U)
  BLANK_ON_ENTER    number of leading Enter presses that are ignored and
                    leave the screen without an input box (models Enter
                    landing mid-redraw, so the box cannot be read)
  PASTE_THRESHOLD   printable characters arriving in one read beyond this
                    many become a `[Pasted text #N]` placeholder instead of
                    text, as Claude Code does (it typed 256 bytes per read and
                    pasted 300 when measured on 2.1.337)
  RENDER_DELAY_MS   time each read takes to render before the next read
                    (models a busy TUI, so input written meanwhile coalesces)
  BOX_ROWS          the box shows at most this many text rows; longer input
                    scrolls and the top border reads `↑ N more`, as Claude
                    Code's box does
  DRAW_PER_READ     redraw once per read rather than once per character
  SUBMIT_LOG        file that receives one JSON line per submitted turn
  BOX_LOG           file overwritten with the box contents on every redraw
  HOLD_DRAW_FOR     when the box equals this text, log it before waiting
  BOX_DRAW_RELEASE  file the test creates to release that redraw

Arguments, for when the engine launches it as an agent (it builds the PTY's
environment itself, so the knobs above cannot reach it). Unknown arguments,
such as the agent flags the engine appends, are ignored:
  --ready-delay-ms N  same as READY_DELAY_MS
  --no-echo           same as NO_ECHO=1
  --knob NAME=VALUE   sets any knob above; may repeat
  --perf-dir DIR      per-agent files named by $PU_AGENT_ID: DIR/<id>.ready is
                      written once the box is first drawn, DIR/<id>.submits
                      receives the SUBMIT_LOG lines. Also switches to perf
                      drawing: the box spans the terminal's width so a 4KB
                      prompt fits on screen, only the transcript rows that fit
                      above the box are drawn, and typed characters are drawn
                      once per read rather than once per character, so a long
                      prompt measures the engine rather than this fake.
"""
import json, os, select, sys, termios, threading, time, tty


def arg(name):
    argv = sys.argv[1:]
    for i, a in enumerate(argv[:-1]):
        if a == name:
            return argv[i + 1]
    return None


for i, a in enumerate(sys.argv[1:-1], start=1):
    if a == "--knob":
        name, _, value = sys.argv[i + 1].partition("=")
        os.environ[name] = value

perf_dir = arg("--perf-dir")
agent_id = os.environ.get("PU_AGENT_ID", str(os.getpid()))
ready_log = os.path.join(perf_dir, agent_id + ".ready") if perf_dir else None

READY_DELAY = int(arg("--ready-delay-ms") or os.environ.get("READY_DELAY_MS", "0")) / 1000
PROCESS_DELAY = int(os.environ.get("PROCESS_DELAY_MS", "0")) / 1000
swallow = int(os.environ.get("SWALLOW_ENTER", "0"))
blank = int(os.environ.get("BLANK_ON_ENTER", "0"))
swallow_clears = os.environ.get("SWALLOW_CLEARS") == "1"
drop_every = int(os.environ.get("DROP_EVERY", "0"))
drop_only = int(os.environ.get("DROP_ONLY", "0"))
spinner = int(os.environ.get("SPINNER_MS", "0")) / 1000
no_echo = os.environ.get("NO_ECHO") == "1" or "--no-echo" in sys.argv
ignore_ctrl_u = os.environ.get("IGNORE_CTRL_U") == "1"
log_path = (
    os.path.join(perf_dir, agent_id + ".submits") if perf_dir else os.environ.get("SUBMIT_LOG")
)
box_log = os.environ.get("BOX_LOG")
hold_draw_for = os.environ.get("HOLD_DRAW_FOR")
box_draw_release = os.environ.get("BOX_DRAW_RELEASE")
paste_threshold = int(os.environ.get("PASTE_THRESHOLD", "0"))
render_delay = int(os.environ.get("RENDER_DELAY_MS", "0")) / 1000
box_rows = int(os.environ.get("BOX_ROWS", "0"))
draw_per_read = os.environ.get("DRAW_PER_READ") == "1"
pastes = 0
printable = 0
COLS = int(os.environ.get("BOX_COLS", "60"))
clear_log = os.environ.get("CLEAR_LOG")

fd = sys.stdin.fileno()
tty.setraw(fd)
perf = perf_dir is not None
if perf:
    COLS, ROWS = os.get_terminal_size(fd)
out = sys.stdout


def emit(s):
    out.write(s)
    out.flush()


transcript = []
buf = []
lock = threading.Lock()


def draw():
    text = "".join(buf)
    if box_log:
        with open(box_log, "w") as f:
            f.write(text)
    if text == hold_draw_for:
        while not os.path.exists(box_draw_release):
            time.sleep(0.01)
    rows = ["\x1b[2J\x1b[H"]
    chunks = [text[i:i + COLS - 6] for i in range(0, len(text), COLS - 6)] or [""]
    if perf:
        # Only what fits: the last row stays free so the box never scrolls.
        room = ROWS - 1 - (len(chunks) + 2)
        lines = []
        for t in transcript:
            echo = "> " + t
            lines += [echo[i:i + COLS] for i in range(0, len(echo), COLS)]
        for line in lines[len(lines) - room:] if room > 0 else []:
            rows.append("\x1b[1m" + line + "\x1b[0m\r\n")
    else:
        for t in transcript[-8:]:
            rows.append("\x1b[1m> " + t + "\x1b[0m\r\n")
    hidden = len(chunks) - box_rows if box_rows and len(chunks) > box_rows else 0
    if hidden:
        label = " ↑ %d more " % hidden
        rows.append("╭" + label + "─" * (COLS - 2 - len(label)) + "╮\r\n")
    else:
        rows.append("╭" + "─" * (COLS - 2) + "╮\r\n")
    for i, c in enumerate(chunks[hidden:], start=hidden):
        mark = ">" if i == 0 else " "
        rows.append("│ " + mark + " " + c.ljust(COLS - 6) + " │\r\n")
    rows.append("╰" + "─" * (COLS - 2) + "╯\r\n")
    emit("".join(rows))


def submit(text):
    if log_path:
        with open(log_path, "a") as f:
            f.write(json.dumps(text) + "\n")
    if not no_echo:
        transcript.append(text)
    buf.clear()
    draw()


start = time.time()
emit("loading hooks...\r\n")
# Not ready: drop every byte that arrives.
while time.time() - start < READY_DELAY:
    r, _, _ = select.select([fd], [], [], 0.01)
    if r:
        os.read(fd, 4096)
draw()
if ready_log:
    with open(ready_log, "w") as f:
        f.write(str(os.getpid()))

pending = []  # (due_time, char)


def applier():
    while True:
        time.sleep(0.002)
        changed = False
        with lock:
            now = time.time()
            while pending and pending[0][0] <= now:
                buf.append(pending.pop(0)[1])
                changed = True
            if changed:
                draw()


threading.Thread(target=applier, daemon=True).start()


def spin():
    frames = "|/-\\"
    n = 0
    while not printable:
        time.sleep(0.005)
    while True:
        time.sleep(spinner)
        n += 1
        with lock:
            # Saves and restores the cursor, so the box is left as drawn.
            emit("\x1b7\x1b[999;1H" + frames[n % 4] + " working\x1b8")


if spinner:
    threading.Thread(target=spin, daemon=True).start()

while True:
    data = os.read(fd, 4096)
    if not data:
        break
    typed = False
    if render_delay:
        time.sleep(render_delay)
        # Whatever arrived while rendering is read together, as one paste.
        while select.select([fd], [], [], 0)[0]:
            more = os.read(fd, 4096)
            if not more:
                break
            data += more
    text = data.decode("utf-8", "replace")
    if paste_threshold and sum(c >= " " for c in text) > paste_threshold:
        pastes += 1
        with lock:
            buf.extend("[Pasted text #%d]" % pastes)
            draw()
        continue
    for ch in text:
        with lock:
            if ch == "\r":
                if blank > 0:
                    blank -= 1
                    emit("\x1b[2J\x1b[Hredrawing...\r\n")
                    continue
                if swallow > 0:
                    swallow -= 1
                    if swallow_clears:
                        pending.clear()
                        buf.clear()
                        draw()
                    continue
                submit("".join(buf))
            elif ch == "\x15":
                if clear_log:
                    with open(clear_log, "a") as f:
                        f.write("clear\n")
                if ignore_ctrl_u:
                    continue
                pending.clear()
                buf.clear()
                draw()
            elif ch == "\x7f":
                if buf:
                    buf.pop()
                    draw()
            elif ch >= " ":
                printable += 1
                if drop_every and printable % drop_every == 0:
                    continue
                if printable == drop_only:
                    continue
                if PROCESS_DELAY:
                    last = pending[-1][0] if pending else time.time()
                    pending.append((max(last, time.time()) + PROCESS_DELAY, ch))
                elif perf or draw_per_read:
                    buf.append(ch)
                    typed = True
                else:
                    buf.append(ch)
                    draw()
    if typed:
        with lock:
            draw()
