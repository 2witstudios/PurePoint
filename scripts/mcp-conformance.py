#!/usr/bin/env python3
"""Run MCP's official conformance suite against `pu mcp` (MCP-13).

    cargo build -p pu-cli -p pu-engine && scripts/mcp-conformance.py

The suite only speaks HTTP, so this carries each request to the program's
stdin and its answer back. Only the scenarios about what `pu mcp` offers are
run: the rest need resources, prompts, questions or the suite's own tools, or
test HTTP itself. Needs `npx`. Run it before each stage of the epic merges.
"""
import http.server
import json
import os
import pathlib
import queue
import re
import subprocess
import sys
import tempfile
import threading
import uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
PU = ROOT / "target/debug/pu"
SUITE = "@modelcontextprotocol/conformance@0.2.0"
SCENARIOS = {
    "2025-06-18": ["server-initialize", "tools-list"],
    "2025-11-25": ["server-initialize", "tools-list"],
    "2026-07-28": ["server-stateless", "tools-list", "caching"],
}


SUBSCRIPTION = "io.modelcontextprotocol/subscriptionId"

# Checks that need something `pu mcp` does not have, so they can't pass.
NOT_FOR_US = {
    "sep-2549-prompts-list-caching-hints": "it has no prompts",
    "sep-2549-resources-list-caching-hints": "it has no resources",
    "sep-2549-resources-templates-list-caching-hints": "it has no resources",
    "sep-2575-http-server-header-mismatch-400": "stdio has no headers",
    "sep-2575-http-server-method-not-found-404-initialize":
        "it also serves the older versions, which open with `initialize`",
    "sep-2575-server-rejects-undeclared-capability": "no tool of its needs one",
    "sep-2575-missing-capability-http-400": "no tool of its needs one",
    "sep-2575-http-server-no-independent-requests-on-stream": "needs the suite's own tool",
    "sep-2575-server-no-log-without-loglevel": "needs the suite's own tool",
}


class Program:
    """One `pu mcp`."""

    def __init__(self):
        self.process = subprocess.Popen(
            [PU, "--socket", SOCKET, "mcp"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=HOME, env=ENV,
        )
        self.lock, self.waiting, self.next = threading.Lock(), {}, 0
        self.streams = {}
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            message = json.loads(line)
            meta = message.get("params", {}).get("_meta", {})
            if stream := self.streams.get(meta.get(SUBSCRIPTION)):
                stream.put(message)
            elif stream := self.streams.pop(message.get("id"), None):
                stream.put(message)
            elif waiting := self.waiting.pop(message.get("id"), None):
                waiting["answer"] = message
                waiting["done"].set()

    def write(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def ask(self, request):
        """Clients choose the same IDs, so each request gets one of its own."""
        with self.lock:
            self.next += 1
            own, waiting = self.next, {"done": threading.Event()}
            self.waiting[own] = waiting
            self.write({**request, "id": own})
        if not waiting["done"].wait(30):
            raise TimeoutError(request)
        return {**waiting["answer"], "id": request["id"]}


    def listen(self, request):
        """What comes for a subscription, ending with its answer."""
        with self.lock:
            self.next += 1
            own, stream = self.next, queue.Queue()
            self.streams[own] = stream
            self.write({**request, "id": own})
        try:
            while True:
                try:
                    message = stream.get(timeout=1)
                except queue.Empty:
                    yield None
                    continue
                if message.get("id") == own:
                    yield {**message, "id": request["id"]}
                    return
                message["params"]["_meta"][SUBSCRIPTION] = request["id"]
                yield message
        finally:
            self.streams.pop(own, None)
            self.write({"jsonrpc": "2.0", "method": "notifications/cancelled",
                        "params": {"requestId": own}})


class Bridge(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    sessions = {}

    def log_message(self, *_):
        pass

    def reply(self, status, body=None, headers=()):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def stream(self, messages):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        self.close_connection = True
        try:
            for message in messages:
                # A comment, which finds out whether anybody still listens.
                sent = f"data: {json.dumps(message)}\n\n" if message else ":\n\n"
                self.wfile.write(sent.encode())
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            messages.close()

    def do_GET(self):
        self.reply(405)

    do_DELETE = do_GET

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers["content-length"])))
        session, headers = self.headers.get("mcp-session-id"), []
        if message.get("method") == "initialize":
            session = str(uuid.uuid4())
            headers = [("mcp-session-id", session)]
        program = self.sessions.setdefault(session, None) or Program()
        self.sessions[session] = program
        if "id" not in message:
            program.write(message)
            return self.reply(202)
        if message.get("method") == "subscriptions/listen":
            return self.stream(program.listen(message))
        answer = program.ask(message)
        code = answer.get("error", {}).get("code")
        # Over HTTP these errors also have a status of their own.
        status = {-32601: 404, -32602: 400, -32022: 400, -32021: 400}.get(code, 200)
        if session is not None:
            status = 200
        self.reply(status, answer, headers)


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Bridge)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/mcp"
    failed = []
    for version, scenarios in SCENARIOS.items():
        for scenario in scenarios:
            print(f"== {version} {scenario}", flush=True)
            run = ["npx", "--yes", SUITE, "server", "--url", url,
                   "--spec-version", version, "--scenario", scenario]
            done = subprocess.run(run, capture_output=True, text=True)
            text = re.sub(r"\x1b\[\d+m", "", done.stdout)
            checks = re.findall(r"^\S+Z \[(\S+) *\] (\w+) +(.*)$", text, re.M)
            if not checks:
                sys.exit(f"no checks were run:\n{text}{done.stderr}")
            for check, result, about in checks:
                reason = NOT_FOR_US.get(check) if result == "FAILURE" else None
                print(f"{'N/A' if reason else result:8} {check}: {reason or about}")
                if result == "FAILURE" and not reason:
                    failed.append(f"{version} {check}")
    print("failed: " + ", ".join(failed) if failed else "all passed")
    return bool(failed)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pu-conf-") as HOME:
        SOCKET = os.path.join(HOME, "conf.sock")
        ENV = {k: v for k, v in os.environ.items() if not k.startswith("PU_")}
        # A home and a daemon of its own, which ends with this script.
        ENV.update(HOME=HOME, USERPROFILE=HOME, PU_DAEMON_PARENT_PID=str(os.getpid()),
                   PU_ENGINE_PATH=str(PU.with_name("pu-engine")))
        sys.exit(main())
