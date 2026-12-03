#!/usr/bin/env python3
"""Resume a disposable Point Guard ACP session across two pu-engine builds."""

import argparse
import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import uuid


READ_TOKEN = "1" * 64
WRITE_TOKEN = "2" * 64
IPC_TIMEOUT = 3
OPTIONS = [
    {"kind": "allow_once", "name": "Allow once", "optionId": "fixture/allow"},
    {"kind": "reject_once", "name": "Deny", "optionId": "fixture/deny"},
]


def adapter(storage):
    """A process speaking ACP with one native session persisted to disk."""
    pending = None

    def send(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    def update(kind, **fields):
        send(method="session/update", params={
            "sessionId": state["id"], "update": {"sessionUpdate": kind, **fields},
        })

    def reply_text(role, text):
        update(f"{role}_message_chunk", content={"type": "text", "text": text})

    def controls():
        return {"modes": {
            "currentModeId": state["mode"],
            "availableModes": [{"id": "ask", "name": "Ask"}, {"id": "review", "name": "Review"}],
        }}

    for line in sys.stdin:
        frame = json.loads(line)
        request_id = frame["id"]
        method = frame.get("method")
        params = frame.get("params", {})
        if method == "initialize":
            result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
        elif method == "session/new":
            state = {"id": uuid.uuid4().hex, "cwd": os.getcwd(), "mode": "ask", "history": []}
            with storage.open("x", encoding="utf-8") as native:
                json.dump(state, native)
            assert Path(params["cwd"]).samefile(state["cwd"]), params
            result = {"sessionId": state["id"], **controls()}
        elif method == "session/load":
            state = json.loads(storage.read_text(encoding="utf-8"))
            assert params["sessionId"] == state["id"], params
            assert Path(params["cwd"]).samefile(state["cwd"]) and Path.cwd().samefile(state["cwd"])
            for turn in state["history"]:
                reply_text("user", turn["prompt"])
                reply_text("agent", turn["reply"])
            result = controls()
        elif method == "session/set_mode":
            assert params["sessionId"] == state["id"], params
            state["mode"] = params["modeId"]
            storage.write_text(json.dumps(state), encoding="utf-8")
            result = {}
        elif method == "session/prompt":
            assert params["sessionId"] == state["id"], params
            prompt = params["prompt"][0]["text"]
            pending = (request_id, prompt)
            send(id="permission", method="session/request_permission", params={
                "sessionId": state["id"], "options": OPTIONS,
                "toolCall": {"toolCallId": "fixture-tool", "kind": "execute", "title": "Fixture approval"},
            })
            continue
        else:
            assert request_id == "permission" and pending is not None, frame
            outcome = frame["result"]["outcome"]
            assert outcome["outcome"] == "selected", outcome
            request_id, prompt = pending
            pending = None
            reply = f"Fixture response to {prompt}"
            state["history"].append({"prompt": prompt, "reply": reply, "option": outcome["optionId"]})
            storage.write_text(json.dumps(state), encoding="utf-8")
            reply_text("agent", reply)
            result = {"stopReason": "end_turn"}
        send(id=request_id, result=result)


def ipc(endpoint, operation, *, timeout=IPC_TIMEOUT, **fields):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(timeout)
        connection.connect(str(endpoint))
        connection.sendall((json.dumps({"type": operation, **fields}) + "\n").encode())
        with connection.makefile("rb") as reader:
            return json.loads(reader.readline())


def wait_for(read, ready):
    """Poll a read-only operation within the fixture readiness budget."""
    deadline = time.monotonic() + 15
    last = None
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            last = read(timeout=min(IPC_TIMEOUT, remaining))
        except (FileNotFoundError, ConnectionRefusedError, socket.timeout):
            pass
        else:
            if ready(last):
                return last
        time.sleep(0.03)
    raise AssertionError(f"Point Guard fixture did not settle: {last}")


@contextlib.contextmanager
def daemon(engine, endpoint, cwd, home):
    log_path = home / "engine.log"
    with log_path.open("wb") as log:
        process = subprocess.Popen(
            [engine, "--socket", endpoint], cwd=cwd,
            env={"PATH": os.environ["PATH"], "HOME": str(home), "SHELL": "/bin/sh"},
            stdin=subprocess.DEVNULL, stdout=log, stderr=log,
        )
        try:
            wait_for(lambda timeout: ipc(endpoint, "health", timeout=timeout),
                     lambda result: result["type"] == "health_report")
            yield
        except Exception:
            print(log_path.read_text(encoding="utf-8"), file=sys.stderr)
            raise
        finally:
            try:
                if process.poll() is None:
                    # Shutdown can close the socket before its reply is readable.
                    with contextlib.suppress(OSError, json.JSONDecodeError, UnicodeDecodeError):
                        ipc(endpoint, "shutdown")
            finally:
                try:
                    process.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def digest(token):
    return base64.b64encode(hashlib.sha3_256(token.encode()).digest()).decode()


def verify(baseline, candidate, root):
    endpoint = root / "daemon.sock"
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    native_store = cwd / "native-session.json"
    selected = str(uuid.uuid4())
    scope = "a" * 64
    store_dir = root / "point-guard-conversations"
    store = store_dir / scope / f"{selected}.json"
    authority = root / "daemon.sock.projects.point-guard.json"
    authority.touch(mode=0o600)
    authority.write_text(json.dumps({
        "read_authorization_hash": digest(READ_TOKEN),
        "write_authorization_hash": digest(WRITE_TOKEN),
        "backend_scope": scope,
        "selected": selected,
        "sessions": [selected],
        "cwd": str(cwd),
        "command": sys.executable,
        "args": [str(Path(__file__).resolve()), "--adapter", str(native_store)],
    }), encoding="utf-8")
    owner_selection = authority.read_bytes()

    def call(operation, token=WRITE_TOKEN, *, timeout=IPC_TIMEOUT, **fields):
        return ipc(endpoint, "point_guard_conversation", timeout=timeout, authorization=token, session=selected,
                   request={"type": operation, "agent_id": selected, **fields})

    def snapshot(*, timeout=IPC_TIMEOUT):
        return call("conversation_get", READ_TOKEN, timeout=timeout)["snapshot"]

    def outcome(prompt, choice, *, native=None, stale_request=None):
        bound = {"expected_session_id": native} if native else {}
        result = call("conversation_send", READ_TOKEN, text=prompt, **bound)
        assert result["code"] == "FORBIDDEN", result
        result = call("conversation_send", text=prompt, **bound)
        assert result["type"] == "conversation_sent", result
        waiting = wait_for(snapshot, lambda value: value["requests"])
        request, = waiting["requests"]
        options = [(option["id"], option["label"], option["kind"]) for option in request["options"]]
        assert options == [("fixture/allow", "Allow once", "allow_once"), ("fixture/deny", "Deny", "deny")], options

        def respond(token, request_id, option_id):
            return call("conversation_respond", token, request_id=request_id,
                        decision={"option_id": option_id})

        request_id = request["id"]
        if stale_request:
            assert request_id != stale_request
            refused = respond(WRITE_TOKEN, stale_request, choice)
            assert refused["code"] == "NOT_FOUND", refused
        refused = respond(READ_TOKEN, request_id, choice)
        assert refused["code"] == "FORBIDDEN", refused
        refused = respond(WRITE_TOKEN, request_id, "unknown/option")
        assert refused["code"] == "INVALID_ARGUMENT", refused
        answered = respond(WRITE_TOKEN, request_id, choice)
        assert answered["type"] == "ok", answered
        settled = wait_for(snapshot, lambda value: value["turn"]["status"] == "completed")
        return settled, request_id

    with daemon(baseline, endpoint, cwd, home):
        _, old_request = outcome("before extraction", "fixture/allow")
        mode = call("conversation_set_mode", mode="review")
        assert mode["type"] == "ok", mode
        before = wait_for(snapshot, lambda value: value["session"]["current_mode"] == "review")
    native = before["thread"]["native_session_id"]
    assert before["agent_id"] == selected and native
    saved_before = json.loads(store.read_text(encoding="utf-8"))
    assert saved_before["items"] == before["items"] and saved_before["agent_id"] == selected
    assert saved_before["thread"]["native_session_id"] == native
    native_before = json.loads(native_store.read_text(encoding="utf-8"))
    assert native_before["id"] == native and native_before["mode"] == "review"
    assert native_before["history"] == [
        {"prompt": "before extraction", "reply": "Fixture response to before extraction", "option": "fixture/allow"},
    ]
    native_inode = native_store.stat().st_ino

    with daemon(candidate, endpoint, cwd, home):
        restored = snapshot()
        assert restored["agent_id"] == selected and restored["thread"]["native_session_id"] == native
        assert restored["items"] == before["items"]
        assert restored["session"]["current_mode"] == "review"
        assert json.loads(store.read_text(encoding="utf-8")) == saved_before
        after, _ = outcome("after extraction", "fixture/deny", native=native, stale_request=old_request)
        assert after["agent_id"] == selected and after["thread"]["native_session_id"] == native
        assert after["session"]["current_mode"] == "review"
        assert after["items"][:len(before["items"])] == before["items"]
        assert [item["text"] for item in after["items"] if item["type"] in {"user_message", "assistant_message"}] == [
            "before extraction", "Fixture response to before extraction",
            "after extraction", "Fixture response to after extraction",
        ]

    assert list(store_dir.rglob("*.json")) == [store]
    assert authority.read_bytes() == owner_selection
    saved_after = json.loads(store.read_text(encoding="utf-8"))
    assert saved_after["items"] == after["items"] and saved_after["agent_id"] == selected
    assert saved_after["thread"]["native_session_id"] == native
    assert native_store.stat().st_ino == native_inode
    native_after = json.loads(native_store.read_text(encoding="utf-8"))
    assert native_after["id"] == native and native_after["mode"] == "review"
    assert native_after["history"] == [
        *native_before["history"],
        {"prompt": "after extraction", "reply": "Fixture response to after extraction", "option": "fixture/deny"},
    ]
    print("Point Guard resumed the same chat and native session with its history, authorization, approval options, and storage paths.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    if not __debug__:
        parser.error("The ACP upgrade check requires assertions. Remove -O and unset PYTHONOPTIMIZE.")
    parser.add_argument("--baseline", type=Path, help="pu-engine built before ACP extraction")
    parser.add_argument("--candidate", type=Path, help="pu-engine built with the extracted ACP package")
    parser.add_argument("--adapter", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.adapter:
        adapter(args.adapter)
        return
    if not args.baseline or not args.candidate:
        parser.error("--baseline and --candidate are required")
    baseline = args.baseline.resolve(strict=True)
    candidate = args.candidate.resolve(strict=True)
    if baseline.samefile(candidate):
        parser.error("--baseline and --candidate must point to different executables")
    with tempfile.TemporaryDirectory(prefix="pu-acp-upgrade-", dir="/tmp") as temporary:
        verify(baseline, candidate, Path(temporary).resolve())


if __name__ == "__main__":
    main()
