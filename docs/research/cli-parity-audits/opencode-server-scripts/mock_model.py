"""MOCK PROVIDER: a scripted OpenAI-compatible /v1/chat/completions server.

It answers by the newest user message and streams SSE chunks. A tool
result answers "ok". Every request body is appended to the log as JSON.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, LOG = int(sys.argv[1]), sys.argv[2]


def tool_names(body):
    return [t["function"]["name"] for t in body.get("tools", [])]


def pick(names, *wanted):
    return next((n for n in wanted if n in names), wanted[0])


def answer(body):
    msgs = body.get("messages", [])
    last = msgs[-1] if msgs else {}
    names = tool_names(body)
    if not names:  # title / summary helpers have no tools
        return {"text": "Live sidecar check"}
    if last.get("role") == "tool":
        return {"text": "ok"}
    content = last.get("content")
    text = content if isinstance(content, str) else " ".join(
        c.get("text", "") for c in content or [] if isinstance(c, dict))
    if "WRITE " in text:
        word = text.split("WRITE ", 1)[1].split()[0]  # the first word only
        return {"tool": pick(names, "write"), "args": {"path": "b.txt", "content": word}}
    if "SHELL " in text:
        cmd = text.split("SHELL ", 1)[1].splitlines()[0].strip()
        return {"tool": pick(names, "bash", "shell"), "args": {"command": cmd, "description": "Run it"}}
    return {"text": "ok"}


def chunks(reply, model):
    base = {"id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 0, "model": model}
    if "tool" in reply:
        yield {**base, "choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{
            "index": 0, "id": "call_mock", "type": "function",
            "function": {"name": reply["tool"], "arguments": json.dumps(reply["args"])}}]}}]}
        finish = "tool_calls"
    else:
        yield {**base, "choices": [{"index": 0, "delta": {"role": "assistant", "content": reply["text"]}}]}
        finish = "stop"
    yield {**base, "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
           "usage": {"prompt_tokens": 120, "completion_tokens": 8, "total_tokens": 128}}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        data = json.dumps({"object": "list", "data": [{"id": "mock-1", "object": "model"}]}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        reply = answer(body)
        with open(LOG, "a") as f:
            f.write(json.dumps({"path": self.path, "tools": tool_names(body),
                                "last": (body.get("messages") or [{}])[-1], "reply": reply}) + "\n")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for c in chunks(reply, body.get("model", "mock-1")):
            self.wfile.write(f"data: {json.dumps(c)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
