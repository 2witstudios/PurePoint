"""A scripted Responses-API server for driving the real codex app-server.

Each POST .../responses pops the next script entry. An entry is either a list
of SSE event dicts, or a dict {"status": int, "body": ..., "headers": {...}}
for an HTTP error, or {"events": [...], "headers": {...}} for SSE with extra
headers (rate-limit headers), or {"events": [...], "cut": True} to drop the
connection before response.completed.
Every request body is kept in .requests.

Every CODEX_HOME made by `home()` is cleaned up at exit: any process running
from it (the TUI starts a detached `codex app-server daemon pid-update-loop`
that outlives it and self-updates the global npm codex) is stopped. The exit
hook also warns about other leftover `cxhome-*` daemons and fails if
`codex --version` changed during the run.
"""
import atexit, json, shutil, signal, subprocess, sys, threading, time, os, tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Mock:
    def __init__(self):
        self.script = []
        self.requests = []
        self.default = None
        self.search = []
        # Optional: choose each reply from the request body (after `script`).
        self.respond = None
        srv = self
        lock = threading.Lock()

        class H(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *a):
                pass

            def do_GET(self):
                srv.requests.append({"method": "GET", "path": self.path})
                body = b'{"data":[],"models":[]}'
                self.send_response(200)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                n = int(self.headers.get("content-length") or 0)
                raw = self.rfile.read(n)
                try:
                    body = json.loads(raw)
                except Exception:
                    body = raw.decode("utf-8", "replace")
                with lock:
                    srv.requests.append({"method": "POST", "path": self.path, "body": body})
                    if self.path.endswith("/alpha/search"):
                        entry = {"status": 200, "body": srv.search.pop(0) if srv.search else {"output": "none", "results": []}}
                    elif srv.respond is not None and not srv.script:
                        entry = srv.respond(body)
                    else:
                        entry = srv.script.pop(0) if srv.script else srv.default
                if entry is None:
                    entry = {"status": 500, "body": {"error": {"message": "no script"}}}
                if isinstance(entry, list):
                    entry = {"events": entry}
                if "status" in entry:
                    b = json.dumps(entry.get("body", {})).encode()
                    self.send_response(entry["status"])
                    for k, v in entry.get("headers", {}).items():
                        self.send_header(k, v)
                    self.send_header("content-type", "application/json")
                    self.send_header("content-length", str(len(b)))
                    self.end_headers()
                    self.wfile.write(b)
                    return
                out = ""
                for ev in entry["events"]:
                    out += f"event: {ev['type']}\ndata: {json.dumps(ev)}\n\n"
                b = out.encode()
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                for k, v in entry.get("headers", {}).items():
                    self.send_header(k, v)
                if entry.get("cut"):
                    self.send_header("content-length", str(len(b) + 1000))
                    self.end_headers()
                    self.wfile.write(b)
                    self.wfile.flush()
                    self.close_connection = True
                    return
                self.send_header("content-length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}/v1"


CODEX_AT_START = None
HOMES = []


def codex_version():
    return subprocess.run(["codex", "--version"], capture_output=True, text=True).stdout.strip()


def codex_binary():
    """The platform binary under the npm `codex` wrapper. Run directly, Codex
    does not count as npm-managed (`CODEX_MANAGED_BY_NPM`, set by the
    wrapper), so nothing it starts can `npm install -g @openai/codex`."""
    wrapper = os.path.realpath(shutil.which("codex") or sys.exit("codex is not on PATH"))
    package = os.path.dirname(os.path.dirname(wrapper))
    for root, _, files in os.walk(os.path.join(package, "node_modules")):
        if "codex" in files and os.sep + "bin" in root and "vendor" in root:
            return os.path.join(root, "codex")
    sys.exit("no platform codex binary under " + package)


def processes_under(path):
    """PIDs whose command line runs from or names `path`."""
    out = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True).stdout
    forms = {path, os.path.realpath(path)}
    return [int(line.split(None, 1)[0]) for line in out.splitlines()
            if any(f in line for f in forms) and int(line.split(None, 1)[0]) != os.getpid()]


def stray_daemons():
    out = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True).stdout
    return [line.strip() for line in out.splitlines()
            if "/cxhome-" in line and "app-server" in line]


def _cleanup():
    for h in HOMES:
        for sig in (signal.SIGTERM, signal.SIGKILL):
            pids = processes_under(h)
            for pid in pids:
                try:
                    os.kill(pid, sig)
                except ProcessLookupError:
                    pass
            if pids:
                time.sleep(1)
    left = stray_daemons()
    if left:
        print("WARNING: leftover codex app-server daemons from other cxhome-* homes:", file=sys.stderr)
        for line in left:
            print("  " + line[:200], file=sys.stderr)
    if CODEX_AT_START and codex_version() != CODEX_AT_START:
        print(f"ERROR: codex changed from {CODEX_AT_START} to {codex_version()} during this run",
              file=sys.stderr)
        os._exit(99)


def home(mock, extra="", model="gpt-6.2-sol", sandbox="workspace-write", approval="never",
         features=None, provider_extra="", retries=0):
    global CODEX_AT_START
    h = tempfile.mkdtemp(prefix="cxhome-")
    if not HOMES:
        CODEX_AT_START = codex_version()
        atexit.register(_cleanup)
    HOMES.append(h)
    feats = ""
    if features:
        feats = "[features]\n" + "\n".join(f"{k} = {str(v).lower()}" for k, v in features.items()) + "\n\n"
    open(os.path.join(h, "config.toml"), "w").write(f'''
model = "{model}"
check_for_update_on_startup = false
approval_policy = "{approval}"
sandbox_mode = "{sandbox}"
model_provider = "mock_provider"
{extra}

{feats}[model_providers.mock_provider]
name = "Mock provider"
base_url = "{mock.url}"
wire_api = "responses"
request_max_retries = {retries}
stream_max_retries = {retries}
{provider_extra}
''')
    return h


# ---- event helpers (mirroring codex-rs/core/tests/common/responses.rs) ----
def created(i="resp-1"):
    return {"type": "response.created", "response": {"id": i}}


def completed(i="resp-1", tokens=100):
    return {"type": "response.completed", "response": {"id": i, "usage": {
        "input_tokens": tokens, "input_tokens_details": {"cached_tokens": 0},
        "output_tokens": 10, "output_tokens_details": {"reasoning_tokens": 5},
        "total_tokens": tokens + 10}}}


def message(i, text):
    return {"type": "response.output_item.done", "item": {
        "type": "message", "role": "assistant", "id": i,
        "content": [{"type": "output_text", "text": text}]}}


def message_added(i, text=""):
    return {"type": "response.output_item.added", "item": {
        "type": "message", "role": "assistant", "id": i,
        "content": [{"type": "output_text", "text": text}]}}


def text_delta(d):
    return {"type": "response.output_text.delta", "delta": d}


def reasoning(i, summary, content=()):
    item = {"type": "reasoning", "id": i,
            "summary": [{"type": "summary_text", "text": t} for t in summary],
            "encrypted_content": "ZW5j"}
    if content:
        item["content"] = [{"type": "reasoning_text", "text": t} for t in content]
    return {"type": "response.output_item.done", "item": item}


def reasoning_added(i):
    return {"type": "response.output_item.added", "item": {"type": "reasoning", "id": i, "summary": []}}


def summary_part_added(idx=0):
    return {"type": "response.reasoning_summary_part.added", "summary_index": idx}


def summary_delta(d, idx=0):
    return {"type": "response.reasoning_summary_text.delta", "delta": d, "summary_index": idx}


def fn_call(call_id, name, args):
    return {"type": "response.output_item.done", "item": {
        "type": "function_call", "call_id": call_id, "name": name,
        "arguments": json.dumps(args)}}


def custom_call(call_id, name, inp):
    return {"type": "response.output_item.done", "item": {
        "type": "custom_tool_call", "call_id": call_id, "name": name, "input": inp}}


def web_search(i, query, status="completed", action=None):
    return {"type": "response.output_item.done", "item": {
        "type": "web_search_call", "id": i, "status": status,
        "action": action or {"type": "search", "query": query}}}


def web_search_added(i):
    return {"type": "response.output_item.added", "item": {"type": "web_search_call", "id": i, "status": "in_progress"}}


def image_gen(i, prompt, b64, status="completed"):
    return {"type": "response.output_item.done", "item": {
        "type": "image_generation_call", "id": i, "status": status,
        "revised_prompt": prompt, "result": b64}}


def turn(*items, rid="resp-1", tokens=100):
    return [created(rid), *items, completed(rid, tokens)]
