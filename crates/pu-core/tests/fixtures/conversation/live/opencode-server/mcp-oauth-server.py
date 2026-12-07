"""A minimal OAuth-protected MCP server for a live sign-in check.

One process on 127.0.0.1 is both:
- the MCP endpoint (POST /mcp, streamable HTTP, JSON replies), which
  answers 401 with RFC 9728 `resource_metadata` until it sees a token it
  issued;
- the authorization server (RFC 8414 metadata, RFC 7591 registration,
  /authorize that approves at once, /token with PKCE S256).

Every request is appended to the log file as one JSON line.
"""
import base64
import hashlib
import json
import secrets
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlparse

PORT = int(sys.argv[1])
LOG = sys.argv[2]
BASE = f"http://127.0.0.1:{PORT}"
CLIENTS, CODES, TOKENS = {}, {}, set()


def log(entry):
    with open(LOG, "a") as f:
        f.write(json.dumps(entry) + "\n")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body=None, headers=()):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        for k, v in headers:
            self.send_header(k, v)
        if body is not None:
            self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        log({"t": time.time(), "method": self.command, "path": urlparse(self.path).path, "status": status})

    def body(self):
        n = int(self.headers.get("content-length") or 0)
        return self.rfile.read(n).decode() if n else ""

    def do_GET(self):
        url = urlparse(self.path)
        if url.path.startswith("/.well-known/oauth-protected-resource"):
            return self.reply(200, {"resource": f"{BASE}/mcp", "authorization_servers": [BASE]})
        if url.path.startswith("/.well-known/oauth-authorization-server") or url.path.startswith(
            "/.well-known/openid-configuration"
        ):
            return self.reply(200, {
                "issuer": BASE,
                "authorization_endpoint": f"{BASE}/authorize",
                "token_endpoint": f"{BASE}/token",
                "registration_endpoint": f"{BASE}/register",
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none", "client_secret_post"],
            })
        if url.path == "/authorize":
            q = {k: v[0] for k, v in parse_qs(url.query).items()}
            if q.get("client_id") not in CLIENTS:
                return self.reply(400, {"error": "invalid_client"})
            code = secrets.token_urlsafe(16)
            CODES[code] = (q.get("code_challenge"), q["redirect_uri"])
            target = q["redirect_uri"] + "?" + urlencode({"code": code, "state": q.get("state", "")})
            return self.reply(302, None, [("location", target)])
        if url.path == "/mcp":
            return self.reply(405, {"error": "no stream"})
        return self.reply(404, {"error": "not found"})

    def do_POST(self):
        url = urlparse(self.path)
        raw = self.body()
        if url.path == "/register":
            meta = json.loads(raw or "{}")
            client_id = "client-" + secrets.token_hex(4)
            CLIENTS[client_id] = meta
            return self.reply(201, {"client_id": client_id, **meta})
        if url.path == "/token":
            form = {k: v[0] for k, v in parse_qs(raw).items()}
            if form.get("grant_type") == "authorization_code":
                challenge, _ = CODES.pop(form.get("code"), (None, None))
                verifier = form.get("code_verifier", "")
                digest = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
                if challenge is None or digest != challenge:
                    return self.reply(400, {"error": "invalid_grant"})
            elif form.get("grant_type") != "refresh_token":
                return self.reply(400, {"error": "unsupported_grant_type"})
            token = "tok-" + secrets.token_hex(8)
            TOKENS.add(token)
            return self.reply(200, {"access_token": token, "token_type": "Bearer", "expires_in": 3600,
                                    "refresh_token": "ref-" + secrets.token_hex(8)})
        if url.path == "/mcp":
            auth = self.headers.get("authorization", "")
            if not auth.startswith("Bearer ") or auth[7:] not in TOKENS:
                return self.reply(401, {"error": "unauthorized"}, [(
                    "www-authenticate",
                    f'Bearer resource_metadata="{BASE}/.well-known/oauth-protected-resource"',
                )])
            msg = json.loads(raw)
            method, rid = msg.get("method"), msg.get("id")
            if rid is None:
                return self.reply(202)
            if method == "initialize":
                result = {"protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"),
                          "capabilities": {"tools": {}},
                          "serverInfo": {"name": "oauth-demo", "version": "1.0.0"}}
            elif method == "tools/list":
                result = {"tools": [{"name": "ping", "description": "Answers pong.",
                                     "inputSchema": {"type": "object", "properties": {}}}]}
            elif method == "tools/call":
                result = {"content": [{"type": "text", "text": "pong"}]}
            else:
                result = {}
            return self.reply(200, {"jsonrpc": "2.0", "id": rid, "result": result},
                              [("mcp-session-id", "s-1")])
        return self.reply(404, {"error": "not found"})

    def do_DELETE(self):
        return self.reply(200, {})


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
