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
  IGNORE_CTRL_U     ignore Ctrl-U, so clearing must fall back to Backspace
  NO_ECHO           submit turns without drawing them above the box (models
                    an echo the screen check cannot see)
  SWALLOW_CLEARS    a swallowed Enter also empties the box without submitting
                    (models another writer clearing it, e.g. a phone's Ctrl-U)
  BLANK_ON_ENTER    number of leading Enter presses that are ignored and
                    leave the screen without an input box (models Enter
                    landing mid-redraw, so the box cannot be read)
  SUBMIT_LOG        file that receives one JSON line per submitted turn
  BOX_LOG           file overwritten with the box contents on every redraw
  HOLD_DRAW_FOR     when the box equals this text, log it before waiting
  BOX_DRAW_RELEASE  file the test creates to release that redraw
"""
import json, os, select, sys, termios, threading, time, tty

READY_DELAY = int(os.environ.get("READY_DELAY_MS", "0")) / 1000
PROCESS_DELAY = int(os.environ.get("PROCESS_DELAY_MS", "0")) / 1000
swallow = int(os.environ.get("SWALLOW_ENTER", "0"))
blank = int(os.environ.get("BLANK_ON_ENTER", "0"))
swallow_clears = os.environ.get("SWALLOW_CLEARS") == "1"
drop_every = int(os.environ.get("DROP_EVERY", "0"))
no_echo = os.environ.get("NO_ECHO") == "1"
ignore_ctrl_u = os.environ.get("IGNORE_CTRL_U") == "1"
log_path = os.environ.get("SUBMIT_LOG")
box_log = os.environ.get("BOX_LOG")
hold_draw_for = os.environ.get("HOLD_DRAW_FOR")
box_draw_release = os.environ.get("BOX_DRAW_RELEASE")
printable = 0
COLS = 60

fd = sys.stdin.fileno()
tty.setraw(fd)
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
    for t in transcript[-8:]:
        rows.append("\x1b[1m> " + t + "\x1b[0m\r\n")
    rows.append("╭" + "─" * (COLS - 2) + "╮\r\n")
    chunks = [text[i:i + COLS - 6] for i in range(0, len(text), COLS - 6)] or [""]
    for i, c in enumerate(chunks):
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

while True:
    data = os.read(fd, 4096)
    if not data:
        break
    for ch in data.decode("utf-8", "replace"):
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
                if PROCESS_DELAY:
                    last = pending[-1][0] if pending else time.time()
                    pending.append((max(last, time.time()) + PROCESS_DELAY, ch))
                else:
                    buf.append(ch)
                    draw()
