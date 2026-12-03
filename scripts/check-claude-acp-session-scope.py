#!/usr/bin/env python3
"""Exercise Claude ACP resume scope with release binaries and an isolated daemon."""

import argparse
import http.server
import json
import os
from pathlib import Path
import shlex
import socket
import subprocess
import tempfile
import threading
import time
import uuid


class Inference(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        message = {
            "id": "msg_" + uuid.uuid4().hex,
            "type": "message",
            "role": "assistant",
            "model": request["model"],
            "content": [],
            "stop_reason": None,
            "stop_sequence": None,
            "usage": {"input_tokens": 10, "output_tokens": 4},
        }
        text = "Fixture assistant response."
        frames = [
            {"type": "message_start", "message": message},
            {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
            {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}},
            {"type": "content_block_stop", "index": 0},
            {
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": None},
                "usage": {"output_tokens": 4},
            },
            {"type": "message_stop"},
        ]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for frame in frames:
            self.wfile.write(f"event: {frame['type']}\ndata: {json.dumps(frame)}\n\n".encode())


def ipc(endpoint, operation, **fields):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(30)
        connection.connect(str(endpoint))
        connection.sendall((json.dumps({"type": operation, **fields}) + "\n").encode())
        with connection.makefile("rb") as reader:
            return json.loads(reader.readline())


def wait_for(read, ready):
    deadline = time.monotonic() + 25
    last = None
    while time.monotonic() < deadline:
        try:
            last = read()
            if ready(last):
                return last
        except (FileNotFoundError, ConnectionRefusedError):
            pass
        time.sleep(0.05)
    raise AssertionError(f"Fixture did not settle: {last}")


def snapshot(endpoint, agent):
    return ipc(endpoint, "conversation_get", agent_id=agent)["snapshot"]


def submit(endpoint, agent, session, text):
    return ipc(
        endpoint, "conversation_submit", agent_id=agent, request_id=uuid.uuid4().hex,
        expected_session_id=session, text=text, ui=True,
    )


def session_id(shown):
    return shown["thread"].get("native_session_id")


def start_chat(endpoint, directory, adapter, prompt):
    directory.mkdir(exist_ok=True)
    result = ipc(endpoint, "init", project_root=str(directory))
    assert result["type"] == "init_result", result
    command = json.dumps(shlex.join([str(adapter)]))
    (directory / ".pu" / "config.yaml").write_text(
        "agents:\n  claude-acp:\n    name: Claude ACP fixture\n"
        f"    command: {command}\n    driver: acp\n    mode: chat\n",
        encoding="utf-8",
    )
    result = ipc(
        endpoint, "spawn", project_root=str(directory), root=True,
        agent="claude-acp", prompt="", mode="chat",
    )
    assert result["type"] == "spawn_result", result
    agent = result["agent_id"]
    native = session_id(wait_for(lambda: snapshot(endpoint, agent), session_id))
    receipt = submit(endpoint, agent, native, prompt)
    assert receipt["type"] == "conversation_receipt", receipt
    shown = wait_for(
        lambda: snapshot(endpoint, agent),
        lambda value: (value.get("turn") or {}).get("status") == "completed",
    )
    assert any(item.get("text") == "Fixture assistant response." for item in shown["items"]), shown
    return agent, shown


def verify(root, endpoint, adapter, env):
    repo = root / "fixture-repo"
    subprocess.run(["git", "init", "-q", repo], check=True, env=env)
    git = ["git", "-C", repo]
    subprocess.run(
        [*git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Fixture", "--allow-empty"],
        check=True, env=env,
    )
    for name in ("source", "destination"):
        subprocess.run([*git, "worktree", "add", "--detach", "-q", root / name], check=True, env=env)
    _, source = start_chat(endpoint, root / "source", adapter, "Message in the source worktree.")
    destination = root / "destination"
    agent, before = start_chat(endpoint, destination, adapter, "Message in the current worktree.")
    foreign = session_id(source)
    selected = session_id(before)
    assert foreign != selected
    rejected = submit(endpoint, agent, selected, f"/resume {foreign}")
    assert rejected["delivery"]["state"] == "failed", rejected
    after = snapshot(endpoint, agent)
    assert session_id(after) == selected
    assert after["items"] == before["items"]

    trace = destination / ".pu" / "conversations" / f"{agent}.frames.ndjson"
    frames = [json.loads(line) for line in trace.read_text(encoding="utf-8").splitlines()]
    writes = [entry["frame"] for entry in frames if entry["dir"] == "out"]
    assert any(frame.get("method") == "session/list" for frame in writes), writes
    assert all(
        frame.get("method") != "session/load" or frame.get("params", {}).get("sessionId") != foreign
        for frame in writes
    ), writes
    fresh = submit(endpoint, agent, selected, "/new")
    assert fresh["delivery"]["state"] == "completed", fresh
    fresh_id = session_id(snapshot(endpoint, agent))
    assert fresh_id != selected
    resumed = submit(endpoint, agent, fresh_id, f"/resume {selected}")
    assert resumed["delivery"]["state"] == "completed", resumed
    restored = snapshot(endpoint, agent)
    assert session_id(restored) == selected
    assert restored["items"] == before["items"]
    print("Claude ACP refused foreign load, preserved the selected history and resumed it from the correct worktree.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", required=True, type=Path)
    parser.add_argument("--claude-acp", required=True, type=Path)
    parser.add_argument("--claude", required=True, type=Path)
    args = parser.parse_args()
    engine, adapter, claude = (path.resolve(strict=True) for path in (args.engine, args.claude_acp, args.claude))
    with tempfile.TemporaryDirectory(prefix="pu-acp-scope-", dir="/tmp") as temporary:
        root = Path(temporary).resolve()
        home = root / "home"
        home.mkdir()
        endpoint = root / "daemon.sock"
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Inference) as inference:
            threading.Thread(target=inference.serve_forever, daemon=True).start()
            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "SHELL": "/bin/sh",
                "CLAUDE_CONFIG_DIR": str(home / "claude"),
                "CLAUDE_CODE_EXECUTABLE": str(claude),
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "ANTHROPIC_MODEL": "claude-haiku-5-5",
                "ANTHROPIC_API_KEY": "fixture",
                "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{inference.server_port}",
            }
            with (root / "engine.log").open("wb") as log:
                daemon = subprocess.Popen(
                    [engine, "--socket", endpoint], cwd=root, env=env,
                    stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                )
                try:
                    wait_for(lambda: ipc(endpoint, "health"), lambda result: result["type"] == "health_report")
                    verify(root, endpoint, adapter, env)
                finally:
                    if daemon.poll() is None:
                        try:
                            ipc(endpoint, "shutdown")
                            daemon.wait(timeout=8)
                        except (OSError, subprocess.TimeoutExpired):
                            daemon.kill()
                            daemon.wait()


if __name__ == "__main__":
    main()
