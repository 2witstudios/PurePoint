#!/usr/bin/env python3
"""Check bounded Codex resume through a candidate daemon on a disposable socket."""

import argparse
import contextlib
import json
import os
from pathlib import Path
import shlex
import socket
import subprocess
import sys
import tempfile
import time
import uuid


NOTICE = "Earlier Codex history is available in the native session."


def provider():
    """Serve app-server history before and after simulated native activity."""
    extension = os.environ.get("PU_CODEX_HISTORY_CASE") == "extension"
    def reply(**frame):
        print(json.dumps(frame), flush=True)

    def thread(session_id, **fields):
        return {"thread": {"id": session_id, "cwd": os.getcwd(), **fields}}

    for line in sys.stdin:
        frame = json.loads(line)
        if "id" not in frame:
            continue
        request_id = frame["id"]
        method = frame.get("method")
        params = frame.get("params") or {}
        result = {}
        if method == "thread/start":
            marker = Path("provider-started")
            result = thread(uuid.uuid4().hex if marker.exists() else "archived")
            marker.touch()
        elif method == "thread/read":
            result = thread(params["threadId"])
        elif method == "thread/resume":
            result = thread(params["threadId"], historyMode="paginated")
        elif method == "thread/turns/list":
            assert params["sortDirection"] == "desc"
            page = int(params.get("cursor", "0"))
            end = 1100 + int(Path("external-advanced").exists()) - page * 100
            turns = []
            for number in range(end, end - 100, -1):
                # Matching text in a newer turn cannot identify the archived
                # checkpoint when the original native item is out of range.
                text_number = 1 if params["threadId"] == "archived" and number == 1100 else number
                items = [
                    {"id": f"user-{number}", "type": "userMessage",
                     "content": [{"type": "text", "text": f"question {text_number}"}]},
                    {"id": f"answer-{number}", "type": "agentMessage", "text": f"answer {text_number}"},
                ]
                if extension:
                    items.extend(
                        {"id": f"extra-{number}-{index}", "type": "agentMessage",
                         "text": f"extra {number} {index}"}
                        for index in range(3)
                    )
                turns.append({"id": f"turn-{number}", "items": items})
            result = {"data": turns, "nextCursor": str(page + 1)}
        elif method == "turn/start":
            reply(id=request_id, result={"turn": {"id": "turn-1"}})
            update = {"threadId": params["threadId"], "turnId": "turn-1"}
            reply(method="item/completed", params={
                **update, "item": {"id": "answer-1", "type": "agentMessage", "text": "answer 1"},
            })
            reply(method="turn/completed", params={
                **update, "turn": {"id": "turn-1", "status": "completed"},
            })
            continue
        reply(id=request_id, result=result)


def ipc(endpoint, operation, **fields):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(30)
        connection.connect(str(endpoint))
        connection.sendall((json.dumps({"type": operation, **fields}) + "\n").encode())
        with connection.makefile("rb") as reader:
            return json.loads(reader.readline())


def wait_for(read, ready):
    deadline = time.monotonic() + 20
    last = None
    while time.monotonic() < deadline:
        try:
            last = read()
            if ready(last):
                return last
        except (FileNotFoundError, ConnectionRefusedError):
            pass
        time.sleep(0.03)
    raise AssertionError(f"Fixture did not settle: {last}")


@contextlib.contextmanager
def daemon(engine, endpoint, repo, env):
    with (repo.parent / "daemon.log").open("ab") as log:
        process = subprocess.Popen(
            [engine, "--socket", endpoint], cwd=repo, env=env,
            stdin=subprocess.DEVNULL, stdout=log, stderr=log,
        )
        try:
            wait_for(lambda: ipc(endpoint, "health"), lambda response: response["type"] == "health_report")
            yield
        finally:
            if process.poll() is None:
                try:
                    ipc(endpoint, "shutdown")
                    process.wait(timeout=10)
                except (OSError, subprocess.TimeoutExpired):
                    process.kill()
                    process.wait()


def session_id(snapshot):
    return snapshot["thread"].get("native_session_id")


def check_window(snapshot, full, expected):
    assert session_id(full) == "external", full["thread"]
    transcript = [item["text"] for item in full["items"] if item["type"] != "notice"]
    assert len(full["items"]) == len(expected) + 1, len(full["items"])
    assert transcript == expected, (transcript[:2], transcript[-2:], len(transcript))
    page = snapshot(limit=400)
    assert len(page["items"]) == 400
    assert [item["text"] for item in page["items"] if item["type"] == "notice"] == [NOTICE]
    assert [item["text"] for item in page["items"] if item["type"] != "notice"] == expected[-399:]


def expected_window(last_turn, extension):
    items = []
    for number in range(last_turn - 999, last_turn + 1):
        items.extend([f"question {number}", f"answer {number}"])
        if extension:
            items.extend(f"extra {number} {index}" for index in range(3))
    return items[-4999:]


def check(engine, case):
    with tempfile.TemporaryDirectory(prefix="pu-codex-history-", dir="/tmp") as path:
        root = Path(path).resolve()
        home, repo = root / "home", root / "repo"
        home.mkdir()
        repo.mkdir()
        endpoint = root / "daemon.sock"
        adapter = root / "codex-fixture"
        adapter.write_text(
            f"#!/bin/sh\nexec {shlex.quote(sys.executable)} "
            f"{shlex.quote(str(Path(__file__).resolve()))} --provider\n"
        )
        adapter.chmod(0o755)
        env = {
            "PATH": os.environ["PATH"], "HOME": str(home), "SHELL": "/bin/sh",
            "PU_CODEX_HISTORY_CASE": case,
        }
        subprocess.run(["git", "init", "-q", repo], env=env, check=True)
        with daemon(engine, endpoint, repo, env):
            assert ipc(endpoint, "init", project_root=str(repo))["type"] == "init_result"
            (repo / ".pu/config.yaml").write_text(
                "agents:\n  codex:\n    name: Fixture\n"
                f"    command: {json.dumps(str(adapter))}\n    driver: codex\n    mode: chat\n"
            )
            agent = ipc(endpoint, "spawn", project_root=str(repo), agent="codex",
                        prompt="", root=True, mode="chat")["agent_id"]

            def snapshot(**fields):
                return ipc(endpoint, "conversation_get", agent_id=agent, **fields)["snapshot"]

            def submit(text, expected):
                return ipc(
                    endpoint, "conversation_submit", agent_id=agent,
                    request_id=uuid.uuid4().hex, expected_session_id=expected, text=text, ui=True,
                )

            initial = wait_for(snapshot, session_id)
            assert session_id(initial) == "archived", initial
            if case == "archived":
                submit("question 1", "archived")
                checkpoint = wait_for(
                    snapshot, lambda state: (state.get("turn") or {}).get("status") == "completed"
                )
                assert [item["text"] for item in checkpoint["items"]] == ["question 1", "answer 1"]
                assert submit("/new", "archived")["delivery"]["state"] == "completed"
                selected = snapshot()
                assert session_id(selected) != "archived"
        with daemon(engine, endpoint, repo, env):
            if case == "archived":
                refused = submit("/resume archived", session_id(selected))
                assert refused.get("delivery", {}).get("state") != "completed", refused
                assert "cannot be matched" in json.dumps(refused), refused
                unchanged = snapshot()
                assert session_id(unchanged) == session_id(selected), unchanged
                assert unchanged["items"] == selected["items"], unchanged
            else:
                assert submit("/resume external", "archived")["delivery"]["state"] == "completed"
                imported = snapshot()
                extension = case == "extension"
                check_window(snapshot, imported, expected_window(1100, extension))
                assert submit("/new", "external")["delivery"]["state"] == "completed"
                if extension:
                    (repo / "external-advanced").touch()
                assert submit("/resume external", session_id(snapshot()))["delivery"]["state"] == "completed"
                reopened = snapshot()
                if extension:
                    check_window(snapshot, reopened, expected_window(1101, True))
                    old_items = imported["items"][5:-1]
                    assert reopened["items"][:len(old_items)] == old_items
                else:
                    assert session_id(reopened) == "external"
                    assert reopened["items"] == imported["items"]
        if case == "extension":
            with daemon(engine, endpoint, repo, env):
                restored = snapshot()
                check_window(snapshot, restored, expected_window(1101, True))
                assert restored["items"] == reopened["items"]
        print(f"{case}: bounded Codex resume through daemon IPC passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path)
    parser.add_argument("--case", choices=("archived", "unarchived", "extension"))
    parser.add_argument("--provider", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.provider:
        provider()
    else:
        if args.engine is None:
            parser.error("--engine is required")
        for scenario in (args.case,) if args.case else ("archived", "unarchived", "extension"):
            check(args.engine.resolve(), scenario)
