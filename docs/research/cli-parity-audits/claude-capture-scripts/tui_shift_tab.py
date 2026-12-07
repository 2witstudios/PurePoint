#!/usr/bin/env python3
"""LIVE: what Shift+Tab does in Claude Code's own TUI.

    python3 tui_shift_tab.py [--out <fixture>] [-- <extra claude flags>]

Runs the interactive `claude` in a pseudo-terminal (temp HOME seeded past
onboarding, the folder trust prompt and the bypass warning, the signed-in account's token in
the environment), presses Shift+Tab and reads the permission-mode line in
the footer after each press. No message is sent, so no model turn runs.

Writes one {"call": …} line per observation: the launch, then for each
press {"call":"key","key":"shift+tab"} and {"call":"screen","mode":…,
"footer":…}.
"""
import argparse
import json
import os
import pty
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from harness import REPO_ROOT, oauth_token  # noqa: E402

FIXTURE = os.path.join(REPO_ROOT, "crates", "pu-core", "tests", "fixtures", "conversation", "live",
                       "claude-tui-shift-tab.ndjson")
# The footer's words for each mode (2.1.33x); `default` shows none of them.
MODES = [("accept edits on", "acceptEdits"), ("plan mode on", "plan"),
         ("bypass permissions on", "bypassPermissions"), ("auto mode on", "auto"),
         ("don't ask on", "dontAsk")]
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[()][A-Z0-9]|\x1b[=>]")


def read(fd, seconds):
    out = b""
    end = time.time() + seconds
    while time.time() < end:
        ready, _, _ = select.select([fd], [], [], 0.1)
        if ready:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            out += chunk
    return out.decode("utf-8", "replace")


def mode_of(screen):
    """The mode named by the last footer drawn in `screen`."""
    text = ANSI.sub(" ", screen)
    found = [(text.rfind(words), mode) for words, mode in MODES if words in text]
    hint = text.rfind("shift+tab to cycle")
    if not found:
        return "default", ""
    at, mode = max(found)
    # A later redraw without any mode words means the footer went back to default.
    if hint > at + 40 and not any(w in text[hint - 60:hint] for w, _ in MODES):
        return "default", ""
    return mode, " ".join(text[at:at + 60].split())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=FIXTURE)
    ap.add_argument("--presses", type=int, default=5)
    ap.add_argument("flags", nargs="*")
    args = ap.parse_args()
    root = tempfile.mkdtemp(prefix="pucl-tui-", dir="/tmp")
    home, work = os.path.join(root, "home"), os.path.join(root, "work")
    os.makedirs(home)
    os.makedirs(work)
    subprocess.run(["git", "init", "-q"], cwd=work, check=True)
    real_work = os.path.realpath(work)
    with open(os.path.join(home, ".claude.json"), "w") as f:
        json.dump({"hasCompletedOnboarding": True, "theme": "dark",
                   # Past the one-time Bypass Permissions warning, as after
                   # someone accepted it once.
                   "bypassPermissionsModeAccepted": True,
                   "projects": {p: {"hasTrustDialogAccepted": True,
                                    "hasCompletedProjectOnboarding": True}
                                for p in {work, real_work}}}, f)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC_", "PU_"))}
    env.update(HOME=home, CLAUDE_CODE_OAUTH_TOKEN=oauth_token(), TERM="xterm-256color",
               COLUMNS="160", LINES="40")
    version = subprocess.run(["claude", "--version"], capture_output=True, text=True).stdout.strip()
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe("claude", ["claude", "--model", "haiku", *args.flags], env)
    lines = [{"call": "launch", "argv": ["claude", "--model", "haiku", *args.flags],
              "version": version, "terminal": "pty 160x40"}]
    try:
        screen = read(fd, 12)
        mode, footer = mode_of(screen)
        lines.append({"call": "screen", "mode": mode, "footer": footer})
        for _ in range(args.presses):
            lines.append({"call": "key", "key": "shift+tab"})
            os.write(fd, b"\x1b[Z")
            screen = read(fd, 2.5)
            mode, footer = mode_of(screen)
            lines.append({"call": "screen", "mode": mode, "footer": footer})
    finally:
        os.kill(pid, 9)
        os.waitpid(pid, 0)
        shutil.rmtree(root, ignore_errors=True)
    with open(args.out, "w") as f:
        for line in lines:
            f.write(json.dumps(line) + "\n")
    print("\n".join(json.dumps(line) for line in lines))


if __name__ == "__main__":
    main()
