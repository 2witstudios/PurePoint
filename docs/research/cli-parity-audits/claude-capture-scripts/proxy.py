#!/usr/bin/env python3
"""A pass-through to the real Anthropic API that records what each request asked for.

    from proxy import Proxy; p = Proxy(log_path); p.url  ->  ANTHROPIC_BASE_URL

NOT a mock: every request goes to https://api.anthropic.com unchanged and the
reply streams back unchanged. Only a summary is recorded, one JSON line per
`/v1/messages` call: the model, `thinking`, `output_config` (the per-request
effort), `speed`, the last user text, and from the streamed reply the content
block types, the text, and `usage`. Headers (the OAuth token) and the system
prompt are never recorded.
"""
import http.client
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

UPSTREAM = "api.anthropic.com"
HOP = {"host", "connection", "accept-encoding", "content-length", "transfer-encoding",
       "keep-alive", "proxy-connection", "te", "upgrade"}


def user_texts(body):
    """The person's text blocks in the last user message: without Claude's
    `<system-reminder>`s and PurePoint's sender-context line."""
    for message in reversed(body.get("messages", [])):
        if message.get("role") != "user":
            continue
        content = message.get("content")
        if isinstance(content, str):
            return [content]
        texts = [c.get("text", "") for c in content or [] if c.get("type") == "text"
                 and not c.get("text", "").startswith(("<system-reminder>",
                                                       "PurePoint sender context"))]
        if texts:
            return texts
    return []


def summarize_stream(raw):
    """Content block types, text and usage from an SSE `messages` stream."""
    blocks, text, thinking_chars, usage = [], [], 0, {}
    for line in raw.decode("utf-8", "replace").splitlines():
        if not line.startswith("data:"):
            continue
        try:
            event = json.loads(line[5:])
        except ValueError:
            continue
        kind = event.get("type")
        if kind == "message_start":
            usage.update(event["message"].get("usage") or {})
        elif kind == "content_block_start":
            blocks.append(event["content_block"].get("type"))
        elif kind == "content_block_delta":
            delta = event.get("delta", {})
            if delta.get("type") == "text_delta":
                text.append(delta.get("text", ""))
            elif delta.get("type") == "thinking_delta":
                thinking_chars += len(delta.get("thinking", ""))
        elif kind == "message_delta":
            usage.update(event.get("usage") or {})
    return {"blocks": blocks, "text": "".join(text), "thinking_chars": thinking_chars,
            "usage": {k: v for k, v in usage.items() if isinstance(v, int)}}


class Proxy:
    def __init__(self, log_path):
        self.log = open(log_path, "a")
        self.lock = threading.Lock()
        self.calls = []
        proxy = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def forward(self):
                length = int(self.headers.get("content-length") or 0)
                body = self.rfile.read(length) if length else None
                headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP}
                upstream = http.client.HTTPSConnection(UPSTREAM, timeout=600)
                upstream.request(self.command, self.path, body=body, headers=headers)
                reply = upstream.getresponse()
                self.send_response(reply.status, reply.reason)
                for k, v in reply.getheaders():
                    if k.lower() not in HOP:
                        self.send_header(k, v)
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                raw = bytearray()
                while True:
                    chunk = reply.read1(65536)
                    if not chunk:
                        break
                    raw += chunk
                    self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk))
                    self.wfile.flush()
                self.wfile.write(b"0\r\n\r\n")
                upstream.close()
                if self.command == "POST" and self.path.split("?")[0] == "/v1/messages" and body:
                    proxy.record(json.loads(body), reply.status, bytes(raw))

            do_GET = do_POST = do_PUT = do_DELETE = forward

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def record(self, body, status, raw):
        line = {"t": time.time(), "status": status, "model": body.get("model"),
                "thinking": body.get("thinking"), "output_config": body.get("output_config"),
                "speed": body.get("speed"), "last_user": (user_texts(body) or [""])[0][:400],
                "has": self.has(body),
                "reply": summarize_stream(raw) if status == 200 else raw.decode("utf-8", "replace")[:400]}
        with self.lock:
            self.calls.append(line)
            self.log.write(json.dumps(line) + "\n")
            self.log.flush()

    markers = ()

    def has(self, body):
        """Which of `markers` the request holds, in its system prompt or its
        messages (where Claude puts an output style's reminder). Neither is
        recorded."""
        text = json.dumps([body.get("system", ""), body.get("messages", [])]).lower()
        return [m for m in self.markers if m.lower() in text]

    def stop(self):
        self.server.shutdown()
