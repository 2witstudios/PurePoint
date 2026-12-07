#!/usr/bin/env python3
"""Run `claude` with the daemon's arguments, recording the stream-json frames.

PurePoint's `claude` agent is pointed at this file (`command` in the temp
project's `.pu/config.yaml`), so the daemon and the kit driver run exactly as
they do for the real binary; this only copies each line it passes along to
$CLAUDE_TEE_DIR/<start>-<pid>.ndjson as {"dir":"out"|"in","frame":…}.
"""
import json
import os
import signal
import subprocess
import sys
import threading
import time

args = sys.argv[1:]
real = os.environ.get("CLAUDE_REAL_BIN", "claude")
if "--input-format" not in args:
    os.execvp(real, [real, *args])  # `--version` and other probes

log = open(os.path.join(os.environ["CLAUDE_TEE_DIR"],
                        f"{time.time():.3f}-{os.getpid()}.ndjson"), "a", buffering=1)
lock = threading.Lock()
# How the daemon launched Claude (`--resume <id>`, `--fork-session`, …).
# `CLAUDE_CODE_ARTIFACT` (the daemon sets it) and the bypass removal waiver (it does not).
log.write(json.dumps({"call": "launch", "argv": ["claude", *args],
                      "artifact_env": os.environ.get("CLAUDE_CODE_ARTIFACT"),
                      "waiver_env": os.environ.get(
                          "CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS"),
                      "t": time.time()}) + "\n")


def record(direction, line):
    try:
        frame = json.loads(line)
    except ValueError:
        return
    with lock:
        log.write(json.dumps({"dir": direction, "frame": frame, "t": time.time()}) + "\n")


# `live_modes.py --real-login`: Claude with the signed-in account's own HOME and
# Keychain login (Remote Control refuses a token-only login), while the daemon
# keeps its temp HOME.
env = dict(os.environ)
if env.get("CLAUDE_TEE_REAL_HOME"):
    env["HOME"] = env.pop("CLAUDE_TEE_REAL_HOME")
    env.pop("CLAUDE_CODE_OAUTH_TOKEN", None)
child = subprocess.Popen([real, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)
for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
    signal.signal(sig, lambda n, _f: child.send_signal(n))


def pump_in():
    for line in sys.stdin.buffer:
        record("out", line)
        try:
            child.stdin.write(line)
            child.stdin.flush()
        except BrokenPipeError:
            break
    try:
        child.stdin.close()
    except BrokenPipeError:
        pass


threading.Thread(target=pump_in, daemon=True).start()
for line in child.stdout:
    record("in", line)
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
sys.exit(child.wait())
