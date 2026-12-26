#!/usr/bin/env python3
"""An ACP agent whose answers a case has written down.

It reads `replies.json` beside its log folder, a list of rules:

    {"match": "<regex>", "say": "<text>", "after": <seconds>, "write": {"<path>": "<text>"}}
    {"match": "<regex>", "ask": "<what it wants to run>"}
    {"match": "<regex>", "hold": true, "say": "<text>"}

The rule whose `match` comes first in the prompt decides the turn. What it
writes is committed too: models look whether an agent did what it says. What
it was sent, and when, goes to `log/<agent ID>.jsonl`.
"""
import json
import os
import pathlib
import re
import subprocess
import sys
import threading
import time

WORLD = pathlib.Path(sys.argv[1])
ID = os.environ["PU_AGENT_ID"]
LOCK = threading.Lock()
stop = threading.Event()
turn = None


def log(what, **more):
    with LOCK, open(WORLD / "log" / f"{ID}.jsonl", "a") as file:
        file.write(json.dumps({"at": time.time(), "what": what, **more}) + "\n")


def write(message):
    with LOCK:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        sys.stdout.flush()


def say(text):
    write({"method": "session/update", "params": {"sessionId": "s", "update": {
        "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})


def end(request, reason="end_turn"):
    log("end", reason=reason)
    write({"id": request, "result": {"stopReason": reason}})


def rule_for(prompt):
    found = [(match.start(), at, rule)
             for at, rule in enumerate(json.loads((WORLD / "replies.json").read_text()))
             if (match := re.search(rule["match"], prompt, re.I | re.S))]
    return min(found, key=lambda one: one[:2])[2] if found else {"say": "Done."}


def work(files):
    for path, text in files.items():
        pathlib.Path(path).parent.mkdir(parents=True, exist_ok=True)
        pathlib.Path(path).write_text(text)
    name = ["-c", "user.name=Agent", "-c", "user.email=agent@example.invalid"]
    for args in (["add", *files], [*name, "commit", "-qm", "Do the task"]):
        subprocess.run(["git", *args], check=True, stdout=subprocess.DEVNULL)


def answer(request, prompt, stopped):
    rule = rule_for(prompt)
    if rule.get("ask"):
        write({"id": f"ask-{request}", "method": "session/request_permission", "params": {
            "sessionId": "s",
            "toolCall": {"toolCallId": "t1", "kind": "execute", "title": rule["ask"]},
            "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "no", "name": "Deny", "kind": "reject_once"}]}})
        return
    if rule.get("hold"):
        say(rule.get("say", "Working on it."))
        stopped.wait()
    elif stopped.wait(rule.get("after", 0)):
        pass
    else:
        if rule.get("write"):
            work(rule["write"])
        say(rule["say"])
        return end(request)
    end(request, "cancelled")


for line in sys.stdin:
    message = json.loads(line)
    method, request = message.get("method"), message.get("id")
    if method == "initialize":
        write({"id": request, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        log("start", cwd=os.getcwd())
        write({"id": request, "result": {"sessionId": "s"}})
    elif method == "session/cancel":
        log("cancel")
        stop.set()
    elif method == "session/prompt":
        prompt = "".join(part.get("text", "") for part in message["params"]["prompt"])
        log("prompt", text=prompt)
        stop, turn = threading.Event(), request
        threading.Thread(target=answer, args=(request, prompt, stop), daemon=True).start()
    elif str(request).startswith("ask-"):
        log("answer", outcome=message.get("result"))
        end(turn)
    elif method and request is not None:
        write({"id": request, "error": {"code": -32601, "message": f"no {method}"}})
