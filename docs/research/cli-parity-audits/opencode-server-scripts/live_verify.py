#!/usr/bin/env python3
"""LIVE end-to-end check of OpenCode's server actions through a real PurePoint daemon.

    python3 live_verify.py [--bin-dir target/debug] [--out evidence.ndjson] [--keep]

MOCK PROVIDER: the model is `mock_model.py`, a scripted OpenAI-compatible
chat-completions server, configured as OpenCode's only provider through an
isolated HOME/XDG config, so no account, quota or network is needed.
Everything between the model and the client is real: `opencode acp` and the
PurePoint-owned `opencode serve --stdio` sidecar (whatever `opencode` is on
PATH), the byo-agent-kit OpenCode driver, the pu-engine daemon (`--socket`
in a temp dir, HOME pointed at a temp dir so it shares nothing with the
daemon you use) and the `pu` CLI. The MCP server is `oauth_mcp.py`, a local
OAuth-protected MCP server, so the sign-in runs the real OAuth code flow.

Messages go through the CLI (`pu spawn`, `pu send`, `pu wait`). Conversation
actions, approvals and health have no CLI command for these, so they go to
the daemon socket as the apps send them (`conversation_action`,
`conversation_respond`, `agent_health`).

Every step prints PASS/FAIL and writes one evidence line. Exit status is the
number of failed steps.
"""
import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Daemon:
    def __init__(self, bin_dir, root, home):
        self.bin = bin_dir
        self.sock = os.path.join(root, "d.sock")
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("PU_", "XDG_", "OPENCODE"))}
        self.env.update(HOME=home, XDG_CONFIG_HOME=os.path.join(home, ".config"),
                        XDG_DATA_HOME=os.path.join(home, ".local", "share"),
                        XDG_STATE_HOME=os.path.join(home, ".local", "state"),
                        XDG_CACHE_HOME=os.path.join(home, ".cache"))
        self.log = open(os.path.join(root, "daemon.log"), "w")
        self.proc = subprocess.Popen([os.path.join(bin_dir, "pu-engine"), "--socket", self.sock],
                                     env=self.env, stdout=self.log, stderr=self.log)
        for _ in range(200):
            if os.path.exists(self.sock):
                return
            time.sleep(0.05)
        raise SystemExit("daemon did not start; see " + self.log.name)

    def cli(self, *args, cwd=None, timeout=180):
        out = subprocess.run([os.path.join(self.bin, "pu"), "--socket", self.sock, *args],
                             cwd=cwd, env=self.env, capture_output=True, text=True, timeout=timeout)
        return out.returncode, out.stdout.strip(), out.stderr.strip()

    def ipc(self, request, timeout=300):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout)
            s.connect(self.sock)
            s.sendall((json.dumps(request) + "\n").encode())
            data = b""
            while not data.endswith(b"\n"):
                chunk = s.recv(1 << 20)
                if not chunk:
                    break
                data += chunk
        return json.loads(data)

    def stop(self):
        self.proc.terminate()
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()


class Run:
    def __init__(self, daemon, repo, out, scrub, model_log):
        self.d, self.repo, self.out, self.scrub, self.model_log = daemon, repo, out, scrub, model_log
        self.agent = None
        self.failed = 0

    def snapshot(self):
        r = self.d.ipc({"type": "conversation_get", "agent_id": self.agent})
        return r.get("snapshot", r)

    def act(self, action, timeout=300):
        return self.d.ipc({"type": "conversation_action", "agent_id": self.agent, "action": action},
                          timeout)

    def settle(self, approve=None, timeout=240):
        """Wait for the turn to end. `approve` answers each permission request (an option id)."""
        end, asked = time.time() + timeout, []
        while time.time() < end:
            code, _, _ = self.d.cli("wait", self.agent, "--timeout", "60", timeout=70)
            if code == 3:
                for req in self.snapshot().get("requests", []):
                    asked.append(req)
                    self.d.ipc({"type": "conversation_respond", "agent_id": self.agent,
                                "request_id": req["id"], "decision": {"option_id": approve or "reject"}})
                continue
            return code, asked
        return 124, asked

    def send_and_settle(self, text, approve):
        self.d.cli("send", self.agent, text)
        return self.settle(approve)

    def file(self, name):
        path = os.path.join(self.repo, name)
        return open(path).read().strip() if os.path.exists(path) else None

    def model_calls(self):
        if not os.path.exists(self.model_log):
            return 0
        return sum(1 for _ in open(self.model_log))

    def step(self, name, fn):
        try:
            ok, evidence = fn()
        except Exception as e:  # a step that cannot run is a failure, not a crash
            ok, evidence = False, {"error": repr(e)}
        self.failed += 0 if ok else 1
        line = {"step": name, "result": "PASS" if ok else "FAIL", **evidence}
        self.out.write(self.scrub(json.dumps(line)) + "\n")
        self.out.flush()
        print(f"{'PASS' if ok else 'FAIL'}  {name}", flush=True)
        if not ok:
            print("      " + json.dumps(evidence)[:1200], flush=True)


def items_of(snap, kind):
    return [i for i in snap.get("items", []) if i.get("type") == kind]


def notices(snap):
    return [i.get("text") for i in items_of(snap, "notice")]


def wait_for(what, check, seconds):
    end = time.time() + seconds
    while time.time() < end:
        value = check()
        if value:
            return value
        time.sleep(1)
    raise TimeoutError(f"timed out waiting for {what}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=os.path.join(REPO_ROOT, "target", "debug"))
    ap.add_argument("--out", default=os.path.join(HERE, "live-verify-evidence.ndjson"))
    ap.add_argument("--keep", action="store_true", help="keep the temp dir")
    ap.add_argument("--build", default="", help="what the binaries were built from, for the record")
    args = ap.parse_args()

    # Canonical (no /tmp symlink), so OpenCode records file snapshots for undo.
    root = os.path.realpath(tempfile.mkdtemp(prefix="pulvoc-", dir="/tmp"))
    home, repo = os.path.join(root, "home"), os.path.join(root, "repo")
    os.makedirs(os.path.join(home, ".config", "opencode"))
    os.makedirs(repo)
    model_port, mcp_port = free_port(), free_port()
    model_log, mcp_log = os.path.join(root, "model.log"), os.path.join(root, "mcp.log")
    helpers = [
        subprocess.Popen([sys.executable, os.path.join(HERE, "mock_model.py"), str(model_port), model_log]),
        subprocess.Popen([sys.executable, os.path.join(HERE, "oauth_mcp.py"), str(mcp_port), mcp_log]),
    ]
    config = {
        "$schema": "https://opencode.ai/config.json",
        "model": "mock/mock-1", "small_model": "mock/mock-1", "autoupdate": False,
        "provider": {"mock": {"npm": "@ai-sdk/openai-compatible", "name": "Mock",
                              "options": {"baseURL": f"http://127.0.0.1:{model_port}/v1", "apiKey": "mock"},
                              "models": {"mock-1": {"name": "Mock 1"}}}},
        "permission": {"bash": "ask"},
        "mcp": {"oauthdemo": {"type": "remote", "url": f"http://127.0.0.1:{mcp_port}/mcp"}},
    }
    json.dump(config, open(os.path.join(home, ".config", "opencode", "opencode.json"), "w"), indent=1)
    open(os.path.join(repo, "README.md"), "w").write("live check\n")
    git = lambda *a: subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)
    git("init", "-q", "-b", "main")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "add", "-A")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init")

    d = Daemon(args.bin_dir, root, home)

    def scrub(text):
        for path, name in [(root, "$TMP"), ("/private" + root, "$TMP"), (os.path.expanduser("~"), "~"),
                           (str(model_port), "$MODEL_PORT"), (str(mcp_port), "$MCP_PORT")]:
            text = text.replace(path, name)
        return text

    run = Run(d, repo, open(args.out, "w"), scrub, model_log)
    run.out.write(json.dumps({
        "note": "MOCK PROVIDER: real opencode acp + opencode serve --stdio sidecar + pu-engine + pu CLI; "
                "scripted chat-completions model (mock_model.py); local OAuth MCP server (oauth_mcp.py)",
        "build": args.build,
        "opencode": subprocess.run(["opencode", "--version"], capture_output=True, text=True).stdout.strip(),
        "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}) + "\n")
    state = {}
    try:
        def spawn():
            d.cli("init", cwd=repo)
            code, out, err = d.cli("spawn", "--agent", "opencode", "--chat", "--root", "--json",
                                   "WRITE one", cwd=repo)
            run.agent = json.loads(out)["agent_id"] if code == 0 else None
            if not run.agent:
                return False, {"spawn": [code, out, err]}
            run.settle()
            # The route re-reads the session after the turn ends.
            snap = wait_for("re-read", lambda: (lambda s: s if s["session"].get("title") else None)(
                run.snapshot()), 60)
            state["native"] = (snap.get("thread") or {}).get("native_session_id")
            return run.file("b.txt") == "one", {
                "agent": run.agent, "native_session_id": state["native"], "b.txt": run.file("b.txt"),
                "title": snap["session"].get("title"), "usage": snap["session"].get("usage"),
                "rewind_options": snap["session"].get("rewind_options"),
                "mcp_servers": snap["session"].get("mcp_servers")}
        run.step("spawn an OpenCode chat (pu spawn --chat) whose turn writes b.txt=one", spawn)

        def second():
            d.cli("send", run.agent, "WRITE two")
            run.settle()
            snap = run.snapshot()
            prompts = [i for i in items_of(snap, "user_message")]
            return run.file("b.txt") == "two" and len(prompts) == 2, {
                "b.txt": run.file("b.txt"),
                "prompts": [(p.get("text"), bool(p.get("rewind"))) for p in prompts]}
        run.step("a second turn overwrites b.txt=two", second)

        def undo():
            snap = run.snapshot()
            state["before"] = [i["id"] for i in snap["items"]]
            target = items_of(snap, "user_message")[-1]
            state["target"] = target["id"]
            r = run.act({"type": "rewind", "item_id": target["id"], "option_id": "undo"})
            after = run.snapshot()
            ids = [i["id"] for i in after["items"]]
            gone = target["id"] not in ids
            ok = r.get("type") == "conversation_action_result" and gone and run.file("b.txt") == "one"
            return ok, {"undo": r, "b.txt": run.file("b.txt"), "items": [len(state["before"]), len(ids)],
                        "prompt_removed": gone, "notices": notices(after)[-1:],
                        "redo_offered": after["session"].get("redo")}
        run.step("OC-G/SES-E: undo the last turn (rewind option undo) restores b.txt and hides the turn", undo)

        def redo():
            r = run.act({"type": "redo"})
            after = run.snapshot()
            ids = [i["id"] for i in after["items"]]
            back = all(i in ids for i in state["before"])
            ok = r.get("type") == "conversation_action_result" and back and run.file("b.txt") == "two"
            return ok, {"redo": r, "b.txt": run.file("b.txt"), "items": len(ids),
                        "all_items_back": back, "notices": notices(after)[-1:]}
        run.step("OC-G/SES-E: redo restores the turn and b.txt=two", redo)

        def rename():
            r = run.act({"type": "rename", "title": "Renamed through the daemon"})
            title = wait_for("title", lambda: (run.snapshot()["session"].get("title") ==
                                               "Renamed through the daemon") or None, 30)
            return r.get("type") == "conversation_action_result" and title, {
                "rename": r, "title": run.snapshot()["session"].get("title")}
        run.step("OC-I/VIS-F: rename patches the title and the snapshot shows it", rename)

        def stats():
            r = run.act({"type": "stats"}, 300)
            result = r.get("result") or {}
            ok = r.get("type") == "conversation_action_result" and bool(result)
            return ok, {"stats": r}
        run.step("OC-J: stats (project-scoped, tools=detail)", stats)

        def always():
            code, asked = run.send_and_settle("SHELL echo hi > c.txt", "always")
            return run.file("c.txt") == "hi" and len(asked) == 1, {
                "asked": [{k: q.get(k) for k in ("kind", "title", "options")} for q in asked],
                "c.txt": run.file("c.txt"), "wait_exit": code}
        run.step("a shell command asks; answering 'always' saves a rule", always)

        def saved():
            r = run.act({"type": "saved_permissions"})
            state["saved"] = r
            echo = [p for p in _rules(r) if p.get("pattern") == "echo *"]
            return r.get("type") == "conversation_action_result" and len(echo) == 1, {
                "saved_permissions": r}
        run.step("OC-L: saved_permissions lists the 'always' rule", saved)

        def no_ask():
            code, asked = run.send_and_settle("SHELL echo again >> c.txt", None)
            return not asked and "again" in (run.file("c.txt") or ""), {
                "asked": len(asked), "c.txt": run.file("c.txt")}
        run.step("the saved rule lets the next echo run without asking", no_ask)

        def revoke():
            rule_id = next(p["id"] for p in _rules(state["saved"]) if p.get("pattern") == "echo *")
            r = run.act({"type": "revoke_permission", "id": rule_id})
            again = run.act({"type": "saved_permissions"})
            return r.get("type") == "conversation_action_result" and \
                all(p["id"] != rule_id for p in _rules(again)), {"revoke": r, "saved_after": again}
        run.step("OC-L: revoke_permission removes the rule", revoke)

        def asks_again():
            code, asked = run.send_and_settle("SHELL echo third >> c.txt", "once")
            return len(asked) == 1, {"asked": len(asked), "c.txt": run.file("c.txt")}
        run.step("after revoking, the next echo asks again", asks_again)

        def mcp_needs_auth():
            servers = wait_for("mcp status", lambda: run.snapshot()["session"].get("mcp_servers"), 60)
            demo = [s for s in servers if s.get("name") == "oauthdemo"]
            return bool(demo) and demo[0].get("status") == "needs_auth", {"mcp_servers": servers}
        run.step("OC-K: the re-read shows the OAuth MCP server needing sign-in", mcp_needs_auth)

        def sign_in():
            r = run.act({"type": "mcp_authenticate", "server": "oauthdemo"}, 60)
            url = (r.get("result") or {}).get("url")
            if not url:
                return False, {"mcp_authenticate": r}
            location = subprocess.run(["curl", "-s", "-o", "/dev/null", "-w", "%{redirect_url}", url],
                                      capture_output=True, text=True).stdout
            callback = subprocess.run(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", location],
                                      capture_output=True, text=True).stdout
            connected = wait_for("connected", lambda: [
                s for s in run.snapshot()["session"].get("mcp_servers") or []
                if s.get("name") == "oauthdemo" and s.get("status") == "connected"], 120)
            done = wait_for("notice", lambda: [n for n in notices(run.snapshot())
                                               if n and n.startswith("Signed in")], 30)
            return bool(connected), {"mcp_authenticate": {**r, "result": {**r["result"], "url": "<auth url>"}},
                                     "callback": location.split("?")[0], "callback_status": callback,
                                     "mcp_servers": run.snapshot()["session"].get("mcp_servers"),
                                     "notice": done[-1]}
        run.step("OC-K: mcp_authenticate, the browser completes OAuth, the server goes connected", sign_in)

        def reconnect():
            before = sum(1 for _ in open(mcp_log))
            r = run.act({"type": "mcp_reconnect", "server": "oauthdemo"}, 60)
            after = [json.loads(line) for line in open(mcp_log)][before:]
            servers = run.snapshot()["session"].get("mcp_servers")
            ok = r.get("type") == "conversation_action_result" and any(
                e["path"] == "/mcp" and e["status"] == 200 for e in after)
            return ok, {"mcp_reconnect": r, "mcp_server_saw": [(e["method"], e["path"], e["status"])
                                                               for e in after][:8],
                        "mcp_servers": servers}
        run.step("OC-K: mcp_reconnect reconnects the server (it sees a fresh initialize)", reconnect)

        def health():
            h = d.ipc({"type": "agent_health", "project_root": repo})
            rows = [c for c in h.get("companions", []) if c.get("agent_id") == run.agent]
            row = rows[0] if rows else {}
            ok = row.get("running") and row.get("loopback") and row.get("port") and \
                row.get("last_refresh_ms") and not row.get("last_error")
            code, doctor, _ = d.cli("doctor", cwd=repo)
            return bool(ok), {"companions": rows,
                              "pu_doctor": [l for l in doctor.splitlines() if "sidecar" in l.lower()
                                            or "opencode" in l.lower()]}
        run.step("OC-F: agent_health and pu doctor report the running loopback sidecar", health)

        def kill():
            r = d.ipc({"type": "kill", "project_root": repo, "target": {"agent": run.agent}})
            time.sleep(5)
            left = subprocess.run(["pgrep", "-f", "serve --stdio"], capture_output=True, text=True).stdout.split()
            mine = [p for p in left if repo in subprocess.run(["lsof", "-a", "-p", p, "-d", "cwd", "-Fn"],
                                                              capture_output=True, text=True).stdout]
            h = d.ipc({"type": "agent_health", "project_root": repo})
            return not mine and not h.get("companions"), {"kill": r.get("type"), "sidecars_left_in_repo": len(mine),
                                                          "companions_after": h.get("companions", [])}
        run.step("OC-F: killing the agent stops its sidecar", kill)

        def raw_stats():
            frame = raw_server(d.env, repo, state["native"])
            tools = ((frame.get("stats") or {}).get("data") or {}).get("tools") or {}
            return tools.get("mode") == "detail" and bool(tools.get("usage")), frame
        run.step("OC-J: the raw stats?tools=detail frame the route parses (direct opencode serve, same store)",
                 raw_stats)
    finally:
        d.stop()
        for h in helpers:
            h.terminate()
        run.out.close()
        print(f"\n{run.failed} failed. Evidence: {args.out}. Temp: {root}")
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
    sys.exit(run.failed)


def raw_server(env, repo, native):
    """Start our own `opencode serve --stdio` on the run's store and read the frames the route reads."""
    import base64
    import secrets
    import urllib.request
    password = secrets.token_urlsafe(32)  # never written to the evidence
    proc = subprocess.Popen(["opencode", "serve", "--stdio", "--port", "0"], cwd=repo,
                            env={**env, "OPENCODE_PASSWORD": password},
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    try:
        url = json.loads(proc.stdout.readline())["url"]
        auth = "Basic " + base64.b64encode(f"opencode:{password}".encode()).decode()

        def get(path):
            for _ in range(60):  # 503 while the location's plugins start
                try:
                    req = urllib.request.Request(url + path, headers={"authorization": auth})
                    with urllib.request.urlopen(req, timeout=240) as r:
                        return json.loads(r.read())
                except urllib.error.HTTPError as e:
                    if e.code != 503:
                        raise
                    time.sleep(2)
            raise TimeoutError(path)

        session = get(f"/api/session/{native}")
        project = (session.get("data") or session).get("projectID")
        path = f"/api/experimental/session/stats?tools=detail&project={project}"
        return {"request": "GET " + path.replace(project, "<projectID>"), "stats": get(path)}
    finally:
        proc.stdin.close()
        proc.wait(20)


def _rules(reply):
    result = reply.get("result") or {}
    return result.get("rules") or []


if __name__ == "__main__":
    main()
