#!/usr/bin/env python3
"""LIVE end-to-end check of the Codex chat through a real PurePoint daemon.

    python3 live_verify.py [--bin-dir target/debug] [--out evidence.ndjson] [--keep]

MOCK PROVIDER: the real `codex app-server` (whatever `codex` is on PATH)
talks to a scripted Responses API (mock.py) through an isolated CODEX_HOME,
so no account, quota or network is needed. Everything between the model and
the client is real: codex app-server, the byo-agent-kit Codex driver, the
pu-engine daemon (`--socket` in a temp dir, with HOME pointed at a temp
dir so it shares nothing with the daemon you use), and the `pu` CLI.

Messages go through the CLI (`pu spawn`, `pu send`, `pu wait`,
`pu approve`, `pu chat`). Settings, mode and conversation actions have no
CLI command, so they go to the daemon socket as the apps send them
(`conversation_set_setting`, `conversation_set_mode`,
`conversation_set_effort`, `conversation_action`, `conversation_compact`).

Every step prints PASS/FAIL and writes one evidence line: the request, the
daemon's answer, the relevant snapshot fields and what the mock model
received. Exit status is the number of failed steps.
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
sys.path.insert(0, HERE)
from mock import Mock, fn_call, home, message, turn  # noqa: E402

REPO_ROOT = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
PLAN = ("<proposed_plan>\n# Test add()\n\n1. Keep add() returning a + b\n"
        "2. Add tests/test_app.py\n</proposed_plan>")
PATCH = ("*** Begin Patch\n*** Add File: tests/test_app.py\n+from src.app import add\n+\n+\n"
         "+def test_add():\n+    assert add(2, 3) == 5\n*** End Patch")
REVIEW = json.dumps({
    "findings": [{"title": "[P1] add() subtracts", "body": "`add` returns `a - b`.",
                  "confidence_score": 0.9, "priority": 1,
                  "code_location": {"absolute_file_path": "src/app.py",
                                    "line_range": {"start": 2, "end": 2}}}],
    "overall_correctness": "patch is incorrect", "overall_explanation": "add() is broken.",
    "overall_confidence_score": 0.9})
NOW = int(time.time())
LIMITS = {"x-codex-primary-used-percent": "85", "x-codex-primary-window-minutes": "300",
          "x-codex-primary-reset-at": str(NOW + 3600),
          "x-codex-secondary-used-percent": "41", "x-codex-secondary-window-minutes": "10080",
          "x-codex-secondary-reset-at": str(NOW + 86400 * 3)}


def last_user_text(body):
    for entry in reversed(body.get("input", [])):
        if entry.get("type") == "message" and entry.get("role") == "user":
            return " ".join(c.get("text", "") for c in entry.get("content", []))
    return ""


# The commands Codex's TUI has and the driver refuses, naming the equivalent
# (kit `NATIVE_EQUIVALENTS`).
# `/clear` is not among them here: the host runs it as `/new` before the
# driver sees it (pu-engine `chat_sessions.rs`), as Codex's TUI starts a new chat.
REFUSED = ["fork", "side", "btw", "permissions", "diff", "status", "usage", "init",
           "cd", "archive", "delete", "export", "copy", "mention", "quit", "exit", "approve",
           "worktree", "mcp", "skills", "agents", "subagents", "warnings", "recap"]
# The rest of Codex 0.173's TUI commands: no PurePoint equivalent, so refused
# as "not available in PurePoint" with the reason (kit `NOT_IN_PUREPOINT`).
NOT_IN_PUREPOINT = ["presets", "daybreak", "ide", "keymap", "vim", "setup-default-sandbox",
                    "experimental", "memories", "import", "hooks", "app", "config",
                    "debug-config", "voice", "raw", "tui", "daemon", "rc", "remote", "pwd", "cwd",
                    "title", "statusline", "theme", "pets", "pet", "apps", "plugins", "logout",
                    "feedback", "ps", "stop", "clean", "rollout", "test-approval", "debug-m-drop",
                    "debug-m-update"]
QUESTION = {"questions": [{"id": "lang", "header": "Language",
                           "question": "Which language should the tests use?",
                           "options": [{"label": "pytest (Recommended)", "description": "Use pytest"},
                                       {"label": "unittest", "description": "Use the stdlib"}]}]}
SEARCH = {"output": "Result: Codex app-server docs at https://example.com/docs", "results": [
    {"type": "text_result", "ref_id": "turn0search0", "url": "https://example.com/docs",
     "title": "Codex app-server docs", "snippet": "JSON-RPC protocol reference"},
    {"type": "text_result", "ref_id": "turn0search1", "url": "https://example.org/guide",
     "title": "Guide"}]}
SEEN = {"retry": 0}
RETRY_PAUSE = 4  # seconds the reconnect waits, so the retrying activity can be read


def last_call(body):
    calls = [e for e in body.get("input", []) if e.get("type") == "function_call"]
    return calls[-1] if calls else {}


def web_run(call_id, query):
    return {"type": "response.output_item.done",
            "item": {"type": "function_call", "call_id": call_id, "namespace": "web",
                     "name": "run", "arguments": json.dumps({"search_query": [{"q": query}]})}}


def respond(body):
    """The mock model: answer by what the request asks."""
    text = json.dumps(body)
    last = body.get("input", [{}])[-1]
    if last.get("type") == "function_call_output":
        name = last_call(body).get("name")
        if name == "request_user_input":
            return {"events": turn(message("qa", "Using " + json.dumps(last.get("output")))),
                    "headers": LIMITS}
        if name == "run":
            return {"events": turn(message("wr", "The docs are at https://example.com/docs.")),
                    "headers": LIMITS}
        return {"events": turn(message("done", "Added the test.")), "headers": LIMITS}
    user = last_user_text(body)
    if user.startswith("Ask me first"):
        return {"events": turn(fn_call("q1", "request_user_input", QUESTION)), "headers": LIMITS}
    if user.startswith("Search the web"):
        return {"events": turn(web_run("ws1", "codex app-server docs")), "headers": LIMITS}
    if user.startswith("Retry me"):
        SEEN["retry"] += 1
        if SEEN["retry"] == 1:  # the stream drops before response.completed
            return {"events": [{"type": "response.created", "response": {"id": "r-cut"}}], "cut": True,
                    "headers": LIMITS}
        time.sleep(RETRY_PAUSE)
        return {"events": turn(message("rt", "after reconnect")), "headers": LIMITS}
    if user.startswith("Hit the limit"):
        return {"status": 429,
                "headers": {**LIMITS, "x-codex-primary-used-percent": "100",
                            "x-codex-rate-limit-reached-type": "rate_limit_reached"},
                "body": {"error": {"type": "usage_limit_reached",
                                   "message": "You've hit your usage limit.", "plan_type": "plus",
                                   "resets_at": NOW + 3600, "resets_in_seconds": 3600}}}
    if "overall_correctness" in text:
        return {"events": turn(message("rv", REVIEW)), "headers": LIMITS}
    if user.startswith("Implement the plan."):
        call = fn_call("ap1", "exec_command", {"cmd": "apply_patch <<'EOF'\n" + PATCH + "\nEOF\n"})
        return {"events": turn(call), "headers": LIMITS}
    if user.startswith("Plan "):
        return {"events": turn(message("pm", PLAN)), "headers": LIMITS}
    return {"events": turn(message("m", "ok")), "headers": LIMITS}


class Daemon:
    def __init__(self, bin_dir, root, codex_home):
        self.bin = bin_dir
        self.root = root
        self.sock = os.path.join(root, "d.sock")
        self.home = os.path.join(root, "home")
        os.makedirs(self.home)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("PU_")}
        self.env.update(HOME=self.home, CODEX_HOME=codex_home)
        self.log = open(os.path.join(root, "daemon.log"), "w")
        self.proc = subprocess.Popen([os.path.join(bin_dir, "pu-engine"), "--socket", self.sock],
                                     env=self.env, stdout=self.log, stderr=self.log)
        for _ in range(200):
            if os.path.exists(self.sock):
                return
            time.sleep(0.05)
        raise SystemExit("daemon did not start; see " + self.log.name)

    def cli(self, *args, cwd=None, timeout=120):
        out = subprocess.run([os.path.join(self.bin, "pu"), "--socket", self.sock, *args],
                             cwd=cwd, env=self.env, capture_output=True, text=True,
                             timeout=timeout)
        return out.returncode, out.stdout.strip(), out.stderr.strip()

    def ipc(self, request, timeout=60):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout)
            s.connect(self.sock)
            s.sendall((json.dumps(request) + "\n").encode())
            data = b""
            while not data.endswith(b"\n"):
                chunk = s.recv(65536)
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
    def __init__(self, daemon, mock, out, scrub):
        self.d, self.m, self.out, self.scrub = daemon, mock, out, scrub
        self.agent = None
        self.failed = 0

    def snapshot(self):
        r = self.d.ipc({"type": "conversation_get", "agent_id": self.agent})
        return r.get("snapshot", r)

    def settle(self, timeout=90):
        """Wait for the turn to end, approving anything Codex asks."""
        end = time.time() + timeout
        while time.time() < end:
            code, _, _ = self.d.cli("wait", self.agent, "--timeout", "30", timeout=40)
            if code == 3:
                self.d.cli("approve", self.agent)
                continue
            return code
        return 124

    def model_requests(self, since):
        return [q["body"] for q in self.m.requests[since:]
                if q["method"] == "POST" and isinstance(q["body"], dict)]

    def step(self, name, fn):
        since = len(self.m.requests)
        try:
            ok, evidence = fn()
        except Exception as e:  # a step that cannot run is a failure, not a crash
            ok, evidence = False, {"error": repr(e)}
        self.failed += 0 if ok else 1
        bodies = self.model_requests(since)
        evidence["model_saw"] = [{
            "last_user": last_user_text(b)[:160],
            "service_tier": b.get("service_tier"),
            "reasoning": b.get("reasoning"),
            "plan_mode": "Plan Mode" in json.dumps(b.get("input", [])),
        } for b in bodies]
        line = {"step": name, "result": "PASS" if ok else "FAIL", **evidence}
        self.out.write(self.scrub(json.dumps(line)) + "\n")
        self.out.flush()
        print(f"{'PASS' if ok else 'FAIL'}  {name}")
        if not ok:
            print("      " + json.dumps(evidence)[:600])


def items_of(snap, kind):
    return [i for i in snap.get("items", []) if i.get("type") == kind]


def setting(snap, sid):
    return next((s for s in snap.get("session", {}).get("settings", []) if s["id"] == sid), {})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=os.path.join(REPO_ROOT, "target", "debug"))
    ap.add_argument("--out", default=os.path.join(REPO_ROOT, "crates", "pu-core", "tests", "fixtures",
                                                    "conversation", "live", "codex-daemon-live-verify.ndjson"))
    ap.add_argument("--keep", action="store_true", help="keep the temp dir")
    ap.add_argument("--build", default="", help="what the binaries were built from, for the record")
    args = ap.parse_args()

    root = tempfile.mkdtemp(prefix="pulv-", dir="/tmp")  # short: socket paths max 104
    m = Mock()
    m.respond = respond
    m.search.append(SEARCH)
    codex_home = home(m, approval="on-request", retries=2, extra='web_search = "live"',
                      provider_extra="supports_standalone_web_search = true",
                      features={"goals": True})
    repo = os.path.join(root, "repo")
    os.makedirs(os.path.join(repo, "src"))
    open(os.path.join(repo, "src", "app.py"), "w").write("def add(a, b):\n    return a + b\n")
    git = lambda *a: subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)
    git("init", "-q", "-b", "main")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "add", "-A")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init")
    git("checkout", "-qb", "feature")
    open(os.path.join(repo, "src", "app.py"), "w").write("def add(a, b):\n    return a - b\n")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qam", "Change add")

    d = Daemon(args.bin_dir, root, codex_home)
    def scrub(text):
        for path, name in [("/private" + root, "$TMP"), (root, "$TMP"), (codex_home, "$CODEX_HOME"),
                           (os.path.realpath(codex_home), "$CODEX_HOME"), (os.path.expanduser("~"), "~")]:
            text = text.replace(path, name)
        return text
    run = Run(d, m, open(args.out, "w"), scrub)
    run.out.write(json.dumps({"note": "MOCK PROVIDER: real codex app-server + pu-engine + pu CLI; "
                              "scripted Responses API", "build": args.build, "codex": subprocess.run(
                                  ["codex", "--version"], capture_output=True, text=True
                              ).stdout.strip(), "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}) + "\n")
    try:
        def spawn():
            code, out, err = d.cli("init", cwd=repo)
            code, out, err = d.cli("spawn", "--agent", "codex", "--chat", "--root", "--json",
                                   "Say hi", cwd=repo)
            run.agent = json.loads(out)["agent_id"] if code == 0 else None
            if not run.agent:
                return False, {"spawn": [code, out, err]}
            run.settle()
            snap = run.snapshot()
            replies = [i.get("text") for i in items_of(snap, "assistant_message")]
            return "ok" in replies, {"agent": run.agent, "replies": replies,
                                     "settings": [s["id"] for s in snap["session"].get("settings", [])],
                                     "mode_cycle": snap["session"].get("mode_cycle")}
        run.step("spawn a Codex chat and run its first turn (pu spawn --chat, pu wait)", spawn)

        def limits():
            snap = run.snapshot()
            windows = snap["session"].get("rate_limits") or []
            ok = len(windows) == 2 and any(w.get("status") == "warning" for w in windows)
            return ok, {"rate_limits": windows}
        run.step("VIS-B: both usage windows, the 85% one warning", limits)

        def settings():
            answers = [d.ipc({"type": "conversation_set_setting", "agent_id": run.agent,
                              "setting_id": sid, "value": v})
                       for sid, v in [("service_tier", "priority"),
                                      ("reasoning_summary", "detailed"),
                                      ("sandbox", "workspace-write")]]
            answers.append(d.ipc({"type": "conversation_set_effort", "agent_id": run.agent,
                                  "effort": "high"}))
            d.cli("send", run.agent, "settings turn")
            run.settle()
            snap = run.snapshot()
            body = run.model_requests(0)[-1]
            ok = (body.get("service_tier") == "priority"
                  and (body.get("reasoning") or {}).get("summary") == "detailed"
                  and (body.get("reasoning") or {}).get("effort") == "high"
                  and setting(snap, "sandbox").get("current") == "workspace-write")
            return ok, {"answers": answers,
                        "now": {s: setting(snap, s).get("current")
                                for s in ("service_tier", "reasoning_summary", "sandbox")},
                        "current_effort": snap["session"].get("current_effort")}
        run.step("CX-A/E/F + effort: settings reach the next model request", settings)

        def slash():
            d.cli("send", run.agent, "/fast")
            run.settle()
            snap = run.snapshot()
            off = setting(snap, "service_tier").get("current")
            d.cli("send", run.agent, "/rename Live check")
            run.settle()
            snap = run.snapshot()
            sent = [last_user_text(b) for b in run.model_requests(0)]
            ok = off == "default" and snap["session"].get("title") == "Live check" and \
                not any(t.startswith("/") for t in sent)
            return ok, {"after_fast": off, "title": snap["session"].get("title"),
                        "commands": [c["name"] for c in snap["session"].get("commands", [])]}
        run.step("CX-I: /fast and /rename run as controls, never as model text", slash)

        def typed():
            since = len(run.m.requests)
            seen = {}
            # An active goal makes Codex keep working on it, turn after turn,
            # so the step clears it again at once (`/goal clear`, typed too).
            for text in ["/model gpt-6.2-sol", "/goal Ship the add() test", "/goal clear",
                         "/compact", "/review Check the error handling"]:
                before = len(run.snapshot()["items"])
                code, out, err = d.cli("send", "--json", run.agent, text)
                run.settle()
                snap = run.snapshot()
                try:
                    receipt = json.loads(out)
                except ValueError:
                    receipt = {"raw": out, "stderr": err}
                seen[" ".join(text.split()[:2]) if text.startswith("/goal clear") else text.split()[0]] = {
                    "state": receipt.get("state"), "error": receipt.get("error"),
                    "added": [(i.get("type"), i.get("level"), (i.get("text") or "")[:80])
                              for i in snap["items"][before:]],
                    "goal": snap["session"].get("goal"), "turn": (snap.get("turn") or {}).get("status")}
            sent = [last_user_text(b) for b in run.model_requests(since)]
            # Codex's own goal prompt is not the typed text.
            sent = [t for t in sent if not t.startswith("<codex_internal_context")]
            added = lambda k: [a[0] for a in seen[k]["added"]]
            banners = [a[2] for a in seen["/review"]["added"] if a[0] == "notice"]
            ok = (all(v["state"] != "failed" for v in seen.values())
                  and not any(t.lstrip().startswith("/") for t in sent)
                  and ((seen["/goal"]["goal"] or {}).get("current") or {}).get("objective")
                  == "Ship the add() test"
                  and not (seen["/goal clear"]["goal"] or {}).get("current")
                  and "compaction" in added("/compact")
                  and "Code review started: Check the error handling" in banners)
            return ok, {"commands": seen, "model_got": [t[:80] for t in sent]}
        run.step("CX-I: /model, /goal, /compact and /review typed as text run natively, never as model text", typed)

        def plan():
            a = d.ipc({"type": "conversation_set_mode", "agent_id": run.agent, "mode": "plan"})
            d.cli("send", run.agent, "Plan a test for add()")
            run.settle()
            snap = run.snapshot()
            proposals = items_of(snap, "plan_proposal")
            if not proposals:
                return False, {"set_mode": a, "items": [i.get("type") for i in snap["items"]]}
            r = d.ipc({"type": "conversation_action", "agent_id": run.agent,
                       "action": {"type": "implement_plan", "item_id": proposals[-1]["id"]}})
            run.settle()
            snap = run.snapshot()
            diffs = items_of(snap, "turn_diff")
            ok = (r.get("type") == "conversation_action_result"
                  and snap["session"].get("current_mode") != "plan" and bool(diffs)
                  and os.path.exists(os.path.join(repo, "tests", "test_app.py")))
            return ok, {"set_mode": a, "implement_plan": r,
                        "mode_after": snap["session"].get("current_mode"),
                        "mode_cycle": snap["session"].get("mode_cycle"),
                        "turn_diff_files": [f.get("path") for f in
                                            (diffs[-1].get("changes") or [])] if diffs else []}
        run.step("CX-C + CX-B: Plan mode, plan proposal, implement_plan, turn diff", plan)

        def review():
            r = d.ipc({"type": "conversation_action", "agent_id": run.agent,
                       "action": {"type": "review",
                                  "target": {"type": "base_branch", "branch": "main"}}}, 90)
            run.settle()
            snap = run.snapshot()
            asked = [i.get("text") for i in items_of(snap, "user_message")]
            ok = r.get("type") == "conversation_action_result" and \
                "Review the changes against main" in asked
            return ok, {"review": r, "user_messages": asked[-2:],
                        "last_items": [i.get("type") for i in snap["items"][-4:]]}
        run.step("CX-D: review against a base branch (conversation_action review)", review)

        def compact():
            r = d.ipc({"type": "conversation_compact", "agent_id": run.agent})
            run.settle()
            snap = run.snapshot()
            return bool(items_of(snap, "compaction")), {
                "compact": r, "turn": snap.get("turn"), "queued": snap.get("queued"),
                "activity": snap["session"].get("activity"),
                "last_items": [(i.get("type"), i.get("status"), (i.get("text") or "")[:80])
                               for i in snap["items"][-3:]]}
        run.step("compact (conversation_compact → compaction item)", compact)

        def rewind():
            snap = run.snapshot()
            users = [i for i in items_of(snap, "user_message") if i.get("rewind")]
            target = users[-1]
            r = d.ipc({"type": "conversation_action", "agent_id": run.agent,
                       "action": {"type": "rewind", "item_id": target["id"],
                                  "option_id": "conversation"}})
            after = run.snapshot()
            gone = not any(i["id"] == target["id"] for i in after["items"])
            kept = os.path.exists(os.path.join(repo, "tests", "test_app.py"))
            # The next turn's model input no longer holds the rewound turns.
            since = len(run.m.requests)
            d.cli("send", run.agent, "after the rewind")
            run.settle()
            history = json.dumps(run.model_requests(since)[-1].get("input", []))
            forgotten = target.get("text", "") not in history and "after the rewind" in history
            ok = r.get("type") == "conversation_action_result" and gone and kept and forgotten
            return ok, {"rewind": r, "rewound_to": target.get("text"),
                        "item_removed": gone, "files_kept": kept,
                        "model_history_forgot_it": forgotten,
                        "options": snap["session"].get("rewind_options")}
        run.step("SES-D: rewind the conversation to a message (files kept)", rewind)

        def fork():
            r = d.ipc({"type": "conversation_action", "agent_id": run.agent,
                       "action": {"type": "fork"}}, 90)
            child = (r.get("result") or {}).get("agent_id")
            if not child:
                return False, {"fork": r}
            items = []
            for _ in range(60):
                got = d.ipc({"type": "conversation_get", "agent_id": child})
                items = got.get("snapshot", {}).get("items", [])
                if items:
                    break
                time.sleep(0.5)
            said = [i.get("text") for i in items if i.get("type") == "user_message"]
            _, chat, _ = d.cli("chat", child)
            return "Say hi" in said, {"fork": r, "fork_history_user_messages": said,
                                      "fork_thread": got.get("snapshot", got).get("thread"),
                                      "fork_turn": got.get("snapshot", {}).get("turn"),
                                      "pu_chat_fork": chat[-600:]}
        run.step("SES-B: fork the session (conversation_action fork → new chat)", fork)

        def refused():
            before_items = len(run.snapshot()["items"])
            since = len(run.m.requests)
            answers = {}
            for name in REFUSED + NOT_IN_PUREPOINT:
                # A receipt exits 0; its `state` is the outcome (REQ-CLI-008).
                code, out, err = d.cli("send", "--json", run.agent, f"/{name}")
                try:
                    receipt = json.loads(out)
                except ValueError:
                    receipt = {"raw": out, "stderr": err}
                answers[name] = {"exit": code, "state": receipt.get("state"),
                                 "error": receipt.get("error"), "receipt": receipt}
            snap = run.snapshot()
            added = snap["items"][before_items:]
            # The chat keeps one warning per refusal, naming the equivalent.
            expected = [f"Not sent: \u201c/{n}\u201d. {a['error']}" for n, a in answers.items()]
            prefix = lambda n: (f"/{n} is a Codex terminal command, not available in PurePoint: "
                                if n in NOT_IN_PUREPOINT else f"/{n} is a Codex terminal command. ")
            ok = (all(a["exit"] == 0 and a["state"] == "failed"
                      and (a["error"] or "").startswith(prefix(n))
                      for n, a in answers.items())
                  and not run.model_requests(since)
                  and [(i.get("type"), i.get("level"), i.get("text")) for i in added]
                  == [("notice", "warning", t) for t in expected])
            return ok, {"refused": {n: {"state": a["state"], "error": a["error"]}
                                    for n, a in answers.items()},
                        "shown": [i.get("text") for i in added]}
        run.step(f"CX-I: all {len(REFUSED + NOT_IN_PUREPOINT)} Codex TUI commands the driver neither runs nor leaves to the host are refused (equivalent, or not available in PurePoint with the reason), nothing sent", refused)

        def plan_slash():
            since = len(run.m.requests)
            d.cli("send", run.agent, "/plan sketch it")
            run.settle()
            snap = run.snapshot()
            bodies = run.model_requests(since)
            # The host appends its sender-context part after the user's text.
            ok = (snap["session"].get("current_mode") == "plan" and len(bodies) == 1
                  and last_user_text(bodies[0]).startswith("sketch it")
                  and "/plan" not in last_user_text(bodies[0])
                  and "Plan Mode" in json.dumps(bodies[0].get("input", [])))
            return ok, {"mode_after": snap["session"].get("current_mode"),
                        "model_got": [last_user_text(b) for b in bodies]}
        run.step("CX-I + CX-C: /plan <request> enters Plan and sends only the request", plan_slash)

        def question():
            d.cli("send", run.agent, "Ask me first")
            pending = []
            for _ in range(120):
                snap = run.snapshot()
                pending = [r for r in snap.get("requests", []) if r.get("status") == "pending"]
                if pending:
                    break
                time.sleep(0.25)
            if not pending:
                return False, {"requests": run.snapshot().get("requests")}
            card = pending[0]
            r = d.ipc({"type": "conversation_respond", "agent_id": run.agent,
                       "request_id": card["id"],
                       "decision": {"answers": {"lang": ["pytest (Recommended)"]}}})
            run.settle()
            snap = run.snapshot()
            outputs = [e.get("output") for b in run.model_requests(0) for e in b.get("input", [])
                       if e.get("type") == "function_call_output"]
            got = any("pytest (Recommended)" in json.dumps(o) for o in outputs)
            replies = [i.get("text") for i in items_of(snap, "assistant_message")]
            still = [x for x in snap.get("requests", []) if x.get("status") == "pending"]
            ok = (len(pending) == 1 and card.get("kind") == "question"
                  and r.get("type") != "error" and got and not still
                  and any((t or "").startswith("Using") for t in replies))
            back = d.ipc({"type": "conversation_set_mode", "agent_id": run.agent,
                          "mode": "accept_edits"})
            return ok, {"card": {k: card.get(k) for k in ("kind", "title", "questions")},
                        "open_cards": len(pending), "respond": r,
                        "model_got_answer": got, "reply": replies[-1:],
                        "questions_in_transcript": [
                            {k: i.get(k) for k in ("outcome", "summary")}
                            for i in items_of(snap, "question")],
                        "mode_back": back}
        run.step("VIS-G: a Codex question (request_user_input) answered through the daemon", question)

        def search():
            d.cli("send", run.agent, "Search the web for the codex docs")
            run.settle()
            snap = run.snapshot()
            found = items_of(snap, "web_search")
            hits = (found[-1].get("results") or []) if found else []
            ok = bool(found) and [h.get("url") for h in hits][:2] == [
                "https://example.com/docs", "https://example.org/guide"]
            return ok, {"web_search": found[-1:] if found else snap["items"][-3:]}
        run.step("CX-G: web-search results through the daemon", search)

        def reviews():
            open(os.path.join(repo, "src", "app.py"), "a").write("\n# uncommitted\n")
            seen = {}
            for target in [{"type": "uncommitted"},
                           {"type": "custom", "instructions": "Check the error handling"}]:
                r = d.ipc({"type": "conversation_action", "agent_id": run.agent,
                           "action": {"type": "review", "target": target}}, 90)
                run.settle()
                snap = run.snapshot()
                notices = [i.get("text") for i in items_of(snap, "notice")]
                seen[target["type"]] = {"answer": r, "turn": (snap.get("turn") or {}).get("status"),
                                        "banners": [n for n in notices if "Code review" in (n or "")][-2:]}
            ok = (seen["uncommitted"]["banners"] == ["Code review started: current changes",
                                                     "Code review finished"]
                  and seen["custom"]["banners"] == [
                      "Code review started: Check the error handling", "Code review finished"]
                  and all(v["turn"] == "completed" for v in seen.values()))
            return ok, seen
        run.step("CX-D: uncommitted and custom reviews through the daemon", reviews)

        def retry():
            d.cli("send", run.agent, "Retry me")
            seen = []
            end = time.time() + 30
            while time.time() < end:
                snap = run.snapshot()
                act = snap["session"].get("activity")
                if act and act not in seen:
                    seen.append(act)
                if (snap.get("turn") or {}).get("status") in ("completed", "failed"):
                    break
                time.sleep(0.2)
            run.settle()
            snap = run.snapshot()
            replies = [i.get("text") for i in items_of(snap, "assistant_message")]
            ok = any("retry" in json.dumps(a).lower() for a in seen) and \
                replies[-1:] == ["after reconnect"] and snap["session"].get("activity") is None
            return ok, {"activities_seen": seen, "reply": replies[-1:],
                        "activity_after": snap["session"].get("activity")}
        run.step("VIS-C: a dropped stream shows a retrying activity, then the reply", retry)

        def limit():
            d.cli("send", run.agent, "Hit the limit")
            run.settle()
            snap = run.snapshot()
            turn_ = snap.get("turn") or {}
            notices = [(i.get("level"), i.get("text")) for i in items_of(snap, "notice")]
            windows = snap["session"].get("rate_limits") or []
            ok = (turn_.get("status") == "failed" and turn_.get("failure") == "usage_limit"
                  and bool(turn_.get("retry_at_ms"))
                  and any(level == "error" and "usage limit" in (text or "")
                          for level, text in notices[-2:]))
            return ok, {"turn": turn_, "last_notices": notices[-2:], "rate_limits": windows}
        run.step("VIS-E + VIS-A: a usage limit fails the turn as a usage limit", limit)

        def chat_cli():
            code, out, _ = d.cli("chat", run.agent)
            return code == 0 and bool(out), {"pu_chat_tail": out[-800:]}
        run.step("pu chat renders the conversation", chat_cli)
    finally:
        d.stop()
        run.out.close()
        print(f"\n{run.failed} failed. Evidence: {args.out}. Temp: {root}")
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
    sys.exit(run.failed)


if __name__ == "__main__":
    main()
