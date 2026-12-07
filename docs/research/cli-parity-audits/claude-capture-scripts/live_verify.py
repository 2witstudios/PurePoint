#!/usr/bin/env python3
"""LIVE end-to-end check of the Claude chat through a real PurePoint daemon.

    python3 live_verify.py [--bin-dir target/debug] [--keep] [--build "<what you built>"]

REAL MODEL, REAL ACCOUNT. `claude` (whatever is on PATH) runs under a
throwaway `pu-engine` daemon (`--socket` in a temp dir, HOME in the temp
dir), driven by the `pu` CLI and the daemon's IPC as the apps drive it, with
the byo-agent-kit Claude driver in between. The signed-in account's OAuth
access token reaches Claude only through the daemon's environment.

Two recorders sit beside it, and neither changes anything:
- `tee_claude.py` is the `claude` agent's command, so each stream-json frame
  the driver and Claude exchange is copied to a per-process file.
- `proxy.py` is `ANTHROPIC_BASE_URL`: a pass-through to api.anthropic.com
  that records each Messages request's model, `thinking`, `output_config`
  (the per-request effort) and the reply's content block types and text.

Each step prints PASS/FAIL and writes an evidence line. The frames of each
chat, the script's actions (`{"call": …}`) and the API summaries
(`{"call": "api_request", …}`) are merged by time, scrubbed and written to
crates/pu-core/tests/fixtures/conversation/live/claude-daemon-*.ndjson.
"""
import argparse
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from harness import (REPO_ROOT, Chat, Daemon, items_of, make_repo, oauth_token,  # noqa: E402
                     project_config, setting)
from proxy import Proxy  # noqa: E402
from scrub import scrub_line  # noqa: E402

FIXTURES = os.path.join(REPO_ROOT, "crates", "pu-core", "tests", "fixtures", "conversation", "live")
OPEN_TRANSCRIPT = os.path.join(FIXTURES, "claude-daemon-open-transcript.jsonl")
# Asked in the chat open_session made: only a resumed session can answer it.
RECALL = "Without using any tools: what was my previous question about? Answer in a few words."
QUESTION = ("A bat and a ball cost $1.10 in total. The bat costs $1.00 more than the ball. "
            "How much does the ball cost? Answer in one sentence.")
OAUTH_SERVER = os.path.join(FIXTURES, "opencode-server", "mcp-oauth-server.py")


class Run:
    def __init__(self, daemon, proxy, tee_dir, evidence):
        self.d, self.p, self.tee, self.out = daemon, proxy, tee_dir, evidence
        self.calls = []  # (t, session, call)
        self.failed = 0
        self.sessions = {}  # name -> tee files

    def call(self, session, name, **fields):
        self.calls.append((time.time(), session, {"call": name, **fields}))

    def api_since(self, n):
        return self.p.calls[n:]

    def step(self, name, fn):
        since = len(self.p.calls)
        try:
            ok, evidence = fn()
        except Exception as e:  # a step that cannot run is a failure, not a crash
            import traceback
            ok, evidence = False, {"error": repr(e), "trace": traceback.format_exc()[-800:]}
        self.failed += 0 if ok else 1
        evidence["model_saw"] = [{k: c.get(k) for k in ("model", "output_config", "speed",
                                                       "last_user", "has")}
                                 | {"blocks": (c["reply"] or {}).get("blocks")
                                    if isinstance(c["reply"], dict) else c["reply"]}
                                 for c in self.api_since(since)]
        line = {"step": name, "result": "PASS" if ok else "FAIL", **evidence}
        self.out.write(scrub_line(json.dumps(line)) + "\n")
        self.out.flush()
        print(f"{'PASS' if ok else 'FAIL'}  {name}")
        if not ok:
            print("      " + json.dumps(evidence)[:1500])
        return ok

    def spawn(self, session, repo, prompt):
        before = set(os.listdir(self.tee))
        self.call(session, "send", text=prompt)
        code, out, err = self.d.cli("spawn", "--agent", "claude", "--chat", "--root", "--json",
                                    prompt, cwd=repo)
        if code != 0:
            raise RuntimeError(f"spawn: {code} {out} {err}")
        chat = Chat(self.d, json.loads(out)["agent_id"])
        chat.settle()
        self.sessions[session] = sorted(set(os.listdir(self.tee)) - before)
        return chat

    def send(self, session, chat, text, approve=True):
        self.call(session, "send", text=text)
        chat.send(text)
        return chat.settle(approve=approve)

    def ipc(self, session, request, timeout=120):
        fields = {k: v for k, v in request.items() if k not in ("type", "agent_id")}
        self.call(session, request["type"], **fields)
        return self.d.ipc(request, timeout)

    def write_fixture(self, session, name, files):
        """Frames of `files`, this session's calls and the API summaries of its time span."""
        lines = []
        for f in files:
            for raw in open(os.path.join(self.tee, f)):
                lines.append(json.loads(raw))
        if not lines:
            return 0
        start, end = lines[0]["t"], lines[-1]["t"]
        lines += [{"t": t, **c} for t, s, c in self.calls if s == session]
        lines += [{"t": c["t"], "call": "api_request",
                   **{k: v for k, v in c.items() if k != "t"}}
                  for c in self.p.calls if start <= c["t"] <= end]
        lines.sort(key=lambda line: line["t"])
        path = os.path.join(FIXTURES, name)
        with open(path, "w") as out:
            for line in lines:
                line.pop("t")
                out.write(scrub_line(json.dumps(line, ensure_ascii=False)) + "\n")
        return len(lines)


def pending_question(run, session, chat, timeout=180):
    """The MCP question the turn asks, allowing the tool call before it."""
    end = time.time() + timeout
    while time.time() < end:
        snap = chat.snapshot()
        for request in [r for r in snap.get("requests", []) if r.get("status") == "pending"]:
            if request.get("kind") == "question":
                return request, snap
            run.ipc(session, {"type": "conversation_respond", "agent_id": chat.agent,
                              "request_id": request["id"], "decision": {"option_id": "allow"}})
        time.sleep(1)
    return None, chat.snapshot()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=os.path.join(REPO_ROOT, "target", "debug"))
    ap.add_argument("--out", default=os.path.join(HERE, "live-verify-evidence.ndjson"))
    ap.add_argument("--keep", action="store_true", help="keep the temp dir")
    ap.add_argument("--build", default="", help="what the binaries were built from, for the record")
    ap.add_argument("--only", default="", help="comma-separated step keys, for reruns")
    ap.add_argument("--write", default="effort,parity,fork,open",
                    help="comma-separated captures to write (effort, parity, fork, open)")
    args = ap.parse_args()
    only = set(filter(None, args.only.split(",")))
    want = lambda key: not only or key in only

    root = tempfile.mkdtemp(prefix="pucl-", dir="/tmp")  # short: socket paths max 104
    os.environ["SCRUB_ROOT"] = root
    tee = os.path.join(root, "tee")
    os.makedirs(tee)
    proxy = Proxy(os.path.join(root, "api.ndjson"))
    proxy.markers = ("Explanatory", "Insight")
    oauth_port = 18000 + os.getpid() % 1000
    oauth_log = os.path.join(root, "oauth.ndjson")
    oauth = subprocess.Popen([sys.executable, OAUTH_SERVER, str(oauth_port), oauth_log],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    mcp_log = os.path.join(root, "mcp-demo.ndjson")
    d = Daemon(args.bin_dir, root, {
        "CLAUDE_CODE_OAUTH_TOKEN": oauth_token(), "ANTHROPIC_BASE_URL": proxy.url,
        "CLAUDE_TEE_DIR": tee, "CLAUDE_REAL_BIN": shutil.which("claude")})
    run = Run(d, proxy, tee, open(args.out, "w"))
    version = subprocess.run(["claude", "--version"], capture_output=True, text=True).stdout.strip()
    run.out.write(json.dumps({"note": "REAL MODEL: claude + pu-engine + pu CLI, temp HOME and "
                              "socket; frames recorded by tee_claude.py, API requests by proxy.py",
                              "build": args.build, "claude": version,
                              "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}) + "\n")
    try:
        # ---------------------------------------------------------------- effort
        if want("effort"):
            repo = make_repo(os.path.join(root, "e"), {"README.md": "# demo\n"})
            d.cli("init", cwd=repo)
            open(os.path.join(repo, ".pu", "config.yaml"), "w").write(project_config("haiku"))
            state = {}

            def spawn_effort():
                state["chat"] = run.spawn("effort", repo, "Reply with just the word ok")
                snap = state["chat"].snapshot()
                cycle = snap["session"].get("mode_cycle")
                # KEY-A: Claude's own TUI (claude-tui-shift-tab) steps
                # default → acceptEdits → plan → auto when the model offers auto.
                return ([i.get("text") for i in items_of(snap, "assistant_message")] == ["ok"]
                        and cycle == ["default", "acceptEdits", "plan", "auto"]), {
                    "efforts": [e["id"] for e in snap["session"].get("efforts", [])],
                    "current_effort": snap["session"].get("current_effort"),
                    "current_mode": snap["session"].get("current_mode"),
                    "mode_cycle": cycle}
            run.step("spawn a Claude chat on haiku (pu spawn --chat, pu wait); its Shift+Tab "
                     "cycle (KEY-A)", spawn_effort)

            def effort():
                chat = state["chat"]
                turns = {}
                for level in ("low", "max"):
                    answer = run.ipc("effort", {"type": "conversation_set_effort",
                                                "agent_id": chat.agent, "effort": level})
                    since = len(proxy.calls)
                    run.send("effort", chat, QUESTION)
                    snap = chat.snapshot()
                    asked = [c for c in proxy.calls[since:] if c["last_user"] == QUESTION]
                    items = snap["items"]
                    last_user = max(i for i, x in enumerate(items) if x["type"] == "user_message")
                    turns[level] = {
                        "answer": answer.get("type"),
                        "current_effort": snap["session"].get("current_effort"),
                        "requests": [{"effort": (c["output_config"] or {}).get("effort"),
                                      "thinking": c["thinking"], "blocks": c["reply"]["blocks"],
                                      "thinking_chars": c["reply"]["thinking_chars"],
                                      "output_tokens": c["reply"]["usage"].get("output_tokens"),
                                      "text": c["reply"]["text"]} for c in asked],
                        "items": [(x["type"], (x.get("text") or "")[:300])
                                  for x in items[last_user:]]}
                low, high = turns["low"], turns["max"]
                ok = (low["current_effort"] == "low" and high["current_effort"] == "max"
                      and [r["effort"] for r in low["requests"]] == ["low"]
                      and [r["effort"] for r in high["requests"]][:1] == ["max"]
                      and "thinking" not in low["requests"][0]["blocks"]
                      and "thinking" in high["requests"][0]["blocks"]
                      and any(t == "reasoning" for t, _ in high["items"])
                      and not any(t == "reasoning" for t, _ in low["items"]))
                return ok, turns
            run.step("EFF-C: the same question at low then max; each request carries its "
                     "effort and only max thinks", effort)

            def open_session():
                chat = state["chat"]
                r = run.ipc("open", {"type": "conversation_action", "agent_id": chat.agent,
                                     "action": {"type": "list_sessions"}})
                listed = (r.get("result") or {}).get("sessions", [])
                run.call("open", "listed", sessions=listed)
                if len(listed) != 1:
                    return False, {"sessions": [(x.get("id"), x.get("label")) for x in listed]}
                pick = listed[0]
                # What open_session reads: Claude's own transcript of the session.
                transcript = glob.glob(os.path.join(root, "home", ".claude", "projects", "*",
                                                    pick["id"] + ".jsonl"))
                if transcript:
                    with open(transcript[0]) as src, open(OPEN_TRANSCRIPT, "w") as dst:
                        for raw in src:
                            if raw.strip():
                                dst.write(scrub_line(raw) + "\n")
                before = set(os.listdir(tee))
                o = run.ipc("open", {"type": "conversation_action", "agent_id": chat.agent,
                                     "action": {"type": "open_session",
                                                "session_id": pick["id"]}}, 120)
                child = (o.get("result") or {}).get("agent_id")
                said = []
                for _ in range(60):
                    got = d.ipc({"type": "conversation_get", "agent_id": child}) if child else {}
                    said = [i.get("text") for i in got.get("snapshot", {}).get("items", [])
                            if i.get("type") == "user_message"]
                    if said:
                        break
                    time.sleep(1)
                run.call("open", "opened", agent=child, user_messages=said)
                # The opened chat shows the session's own three messages.
                expected = ["Reply with just the word ok", QUESTION, QUESTION]
                shown = len(said) == 3 and all(t.startswith(e) for t, e in zip(said, expected))
                # and Claude itself resumed it: asked what came before, it knows.
                opened = Chat(d, child)
                since = len(proxy.calls)
                run.send("open", opened, RECALL)
                replies = [i.get("text") for i in items_of(opened.snapshot(), "assistant_message")]
                run.sessions["open"] = sorted(set(os.listdir(tee)) - before)
                recalled = bool(replies) and "bat" in replies[-1].lower()
                return shown and recalled and bool(transcript), {
                    "opened": pick, "open": o, "opened_user_messages": said,
                    "recall_reply": replies[-1:] if replies else [],
                    "recall_request_messages": [c.get("last_user") for c in proxy.calls[since:]],
                    "transcript": bool(transcript)}
            run.step("SES-A: open the listed session in a new chat (open_session); it shows "
                     "the history and Claude resumes it", open_session)

        # ---------------------------------------------------------------- parity
        if any(want(k) for k in ("parity",)) or not only:
            repo = make_repo(os.path.join(root, "p"), {
                "README.md": "# demo\n",
                ".mcp.json": json.dumps({"mcpServers": {
                    "demo": {"command": sys.executable, "args": [os.path.join(HERE, "mcp_demo.py"),
                                                                  mcp_log]},
                    "broken": {"command": "/nonexistent/mcp-server"},
                    "secure": {"type": "http", "url": f"http://127.0.0.1:{oauth_port}/mcp"}}},
                    indent=1),
                ".claude/settings.json": json.dumps({
                    "enableAllProjectMcpServers": True,
                    "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{
                        "type": "command",
                        "command": f"{sys.executable} {os.path.join(HERE, 'policy_hook.py')}"}]}]}},
                    indent=1)})
            d.cli("init", cwd=repo)
            open(os.path.join(repo, ".pu", "config.yaml"), "w").write(project_config("haiku"))
            s = "parity"
            state = {}

            def spawn_parity():
                state["chat"] = run.spawn(s, repo, "Reply with just the word ok")
                snap = state["chat"].snapshot()
                session = snap["session"]
                return bool(items_of(snap, "assistant_message")), {
                    "settings": [(x["id"], x.get("current"), [c["id"] for c in x.get("choices", [])])
                                 for x in session.get("settings") or []],
                    "mode_cycle": session.get("mode_cycle"),
                    "rate_limits": session.get("rate_limits"),
                    "mcp_servers": [(m.get("name"), m.get("status")) for m in
                                    session.get("mcp_servers") or []]}
            run.step("spawn a Claude chat with hooks and MCP servers", spawn_parity)
            chat = state["chat"]

            def context():
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "context_breakdown"}})
                result = r.get("result", {})
                return (r.get("type") == "conversation_action_result"
                        and result.get("type") == "context_breakdown"
                        and len(result.get("categories", [])) > 0
                        and result.get("total", 0) > 0), {"breakdown": result}
            run.step("CL-B: context breakdown (conversation_action context_breakdown)", context)

            def shells():
                run.send(s, chat, "Use the Bash tool with run_in_background set to true to run "
                         "exactly: sleep 300 . Do not wait for it. Then reply with just: started")
                snap = chat.snapshot()
                tasks = snap["session"].get("background_tasks") or []
                running = [t for t in tasks if t.get("status") == "running"]
                if not running:
                    return False, {"background_tasks": tasks,
                                   "items": [i["type"] for i in snap["items"][-6:]]}
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "stop_task", "task_id": running[0]["id"]}})
                after = []
                for _ in range(30):
                    after = chat.snapshot()["session"].get("background_tasks") or []
                    if not any(t.get("id") == running[0]["id"] and t.get("status") == "running"
                               for t in after):
                        break
                    time.sleep(1)
                gone = not any(t.get("id") == running[0]["id"] and t.get("status") == "running"
                               for t in after)
                return r.get("type") == "conversation_action_result" and gone, {
                    "running": running, "stop_task": r, "after": after}
            run.step("CL-A: a background shell is listed, then stopped (stop_task)", shells)

            def hooks():
                run.send(s, chat, "Run this exact Bash command and nothing else: "
                         "echo forbidden-word . Then tell me in one sentence what happened.")
                snap = chat.snapshot()
                hook_items = [(i.get("status"), i.get("event"), i.get("name"), i.get("outcome"),
                               (i.get("output") or "")[:200]) for i in items_of(snap, "hook")]
                blocked = [h for h in hook_items if "forbidden" in h[4]]
                passed = [h for h in hook_items if "policy check passed" in h[4]]
                return bool(blocked) and bool(passed), {"hooks": hook_items}
            run.step("CL-D: a passing and a blocking (exit 2) PreToolUse hook", hooks)

            def output_style():
                choices = [c["id"] for c in setting(chat.snapshot(), "output_style")
                           .get("choices", [])]
                style = "Explanatory" if "Explanatory" in choices else choices[-1]
                r = run.ipc(s, {"type": "conversation_set_setting", "agent_id": chat.agent,
                                "setting_id": "output_style", "value": style})
                since = len(proxy.calls)
                run.send(s, chat, "In one sentence, what is a git commit?")
                snap = chat.snapshot()
                saw = [c["has"] for c in proxy.calls[since:]
                       if c["last_user"].startswith("In one sentence, what is a git commit")]
                return (r.get("type") == "ok" or r.get("type") == "conversation_setting_result"
                        or "error" not in r.get("type", "")) and \
                    setting(snap, "output_style").get("current") == style and \
                    any("Explanatory" in m for m in saw), {
                        "set": r, "choices": choices,
                        "current": setting(snap, "output_style").get("current"),
                        "request_has": saw}
            run.step("CL-F: an output style chosen through the daemon reaches the model", output_style)

            def rewind():
                run.send(s, chat, "Use the Write tool to create the file notes.txt containing "
                         "exactly: first draft . Then reply with just: written")
                path = os.path.join(repo, "notes.txt")
                written = os.path.exists(path)
                snap = chat.snapshot()
                target = [i for i in items_of(snap, "user_message")
                          if i.get("text", "").startswith("Use the Write tool")][-1]
                options = [o["id"] for o in (target.get("rewind") or {}).get("options", [])] \
                    if isinstance(target.get("rewind"), dict) else target.get("rewind")
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "rewind", "item_id": target["id"],
                                           "option_id": "files_and_conversation"}})
                time.sleep(2)
                after = chat.snapshot()
                cut = not any(i["id"] == target["id"] for i in after["items"])
                return (written and not os.path.exists(path) and cut
                        and r.get("type") == "conversation_action_result"), {
                    "written": written, "rewind": r, "file_after": os.path.exists(path),
                    "item_cut": cut, "options": options,
                    "session_rewind_options": after["session"].get("rewind_options")}
            run.step("SES-C: rewind files and conversation to a message", rewind)

            def mcp():
                snap = chat.snapshot()
                before = {m.get("name"): m.get("status") for m in snap["session"].get("mcp_servers") or []}
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "mcp_reconnect", "server": "demo"}})
                return before.get("demo") == "connected" and before.get("broken") == "failed" and \
                    r.get("type") == "conversation_action_result", {"servers": before, "reconnect": r}
            run.step("CL-H: MCP status and reconnect", mcp)

            def form():
                run.call(s, "send", text="Call the ask tool of the demo MCP server.")
                chat.send("Call the ask tool of the demo MCP server.")
                request, snap = pending_question(run, s, chat)
                if not request:
                    return False, {"items": [i["type"] for i in snap["items"][-6:]]}
                answers = {}
                for q in request.get("questions") or []:
                    labels = [o.get("label") for o in q.get("options") or []]
                    answers[q["id"]] = (["live check"] if q.get("allow_custom") else
                                        ["Staging" if "Staging" in labels else "staging"])
                fields = request.get("questions")
                r = run.ipc(s, {"type": "conversation_respond", "agent_id": chat.agent,
                                "request_id": request["id"], "decision": {"answers": answers}})
                chat.settle()
                said = [l for l in open(mcp_log) if 'ask answered' in l]
                return bool(said) and "staging" in said[-1], {
                    "request": {k: request.get(k) for k in ("kind", "title", "options", "questions")},
                    "fields": fields, "respond": r, "server_got": said[-1][:300] if said else None}
            run.step("CL-J: an MCP form question answered through the daemon", form)

            def page():
                run.call(s, "send", text="Call the open_page tool of the demo MCP server.")
                chat.send("Call the open_page tool of the demo MCP server.")
                request, snap = pending_question(run, s, chat)
                if not request:
                    caps = [l for l in open(mcp_log) if '"initialize"' in l]
                    return False, {"items": [(i["type"], (i.get("text") or "")[:200])
                                             for i in snap["items"][-4:]],
                                   "client_capabilities": caps[-1][:400] if caps else None}
                r = run.ipc(s, {"type": "conversation_respond", "agent_id": chat.agent,
                                "request_id": request["id"], "decision": {"option_id": "accept"}})
                chat.settle()
                said = [l for l in open(mcp_log) if 'open_page answered' in l]
                caps = [l for l in open(mcp_log) if '"initialize"' in l]
                return bool(said) and '"accept"' in said[-1].replace('\\"', '"'), {
                    "request": {k: request.get(k) for k in ("kind", "title", "url", "options")},
                    "respond": r, "server_got": said[-1][:300] if said else None,
                    "client_capabilities": json.loads(caps[-1])["message"]["params"].get(
                        "capabilities") if caps else None}
            run.step("CL-J: an MCP page to open (URL elicitation) answered through the daemon", page)

            def sign_in():
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "mcp_authenticate", "server": "secure"}})
                url = (r.get("result") or {}).get("url")
                if not url:
                    return False, {"authenticate": r}
                try:  # the test server approves at once and redirects to Claude's callback
                    urllib.request.urlopen(url, timeout=30).read()
                except Exception as e:
                    redirect = repr(e)
                else:
                    redirect = "followed"
                time.sleep(5)
                status = {m.get("name"): m.get("status") for m in
                          chat.snapshot()["session"].get("mcp_servers") or []}.get("secure")
                # Claude cannot keep the OAuth client it registered under a temp
                # HOME (macOS keeps it in the Keychain), so it never exchanges
                # the code: the server stays needs_auth. See claude-captures.md.
                return "/authorize?" in url and "redirect_uri=http%3A%2F%2Flocalhost" in url, {
                    "authenticate": r, "redirect": redirect, "secure_status_after": status}
            run.step("CL-I: MCP sign-in starts (mcp_authenticate → the auth URL to open)", sign_in)

            def sessions():
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "list_sessions"}})
                listed = (r.get("result") or {}).get("sessions", [])
                return r.get("type") == "conversation_action_result" and len(listed) >= 1, {
                    "sessions": [(x.get("id"), x.get("label")) for x in listed]}
            run.step("SES-A: list Claude's sessions for this worktree", sessions)

            def fork_at():
                snap = chat.snapshot()
                first, target = items_of(snap, "user_message")[:2]
                before = set(os.listdir(tee))
                r = run.ipc(s, {"type": "conversation_action", "agent_id": chat.agent,
                                "action": {"type": "fork", "at_item_id": target["id"]}}, 120)
                child = (r.get("result") or {}).get("agent_id")
                said = []
                for _ in range(60):
                    got = d.ipc({"type": "conversation_get", "agent_id": child}) if child else {}
                    said = [i.get("text") for i in got.get("snapshot", {}).get("items", [])
                            if i.get("type") == "user_message"]
                    if said:
                        break
                    time.sleep(1)
                run.sessions["fork"] = sorted(set(os.listdir(tee)) - before)
                # A fork at a message keeps what came before it.
                return said == [first["text"]], {"fork": r, "fork_user_messages": said,
                                                 "forked_at": target["text"]}
            run.step("SES-B: fork at the second message (conversation_action fork at_item_id)",
                     fork_at)

            def fast():
                r = run.ipc(s, {"type": "conversation_set_model", "agent_id": chat.agent,
                                "model": "opus"})
                time.sleep(2)
                snap = chat.snapshot()
                fm = setting(snap, "fast_mode")
                if not fm:
                    return False, {"set_model": r, "settings": [x["id"] for x in
                                                                snap["session"].get("settings") or []]}
                t = run.ipc(s, {"type": "conversation_set_setting", "agent_id": chat.agent,
                                "setting_id": "fast_mode", "value": "true"})
                since = len(proxy.calls)
                run.send(s, chat, "Reply with just the word ok")
                after = setting(chat.snapshot(), "fast_mode")
                speeds = [c["speed"] for c in proxy.calls[since:]
                          if c["last_user"] == "Reply with just the word ok"]
                return t.get("type") != "error", {"set_model": r, "fast_mode_before": fm,
                                                  "set": t, "fast_mode_after": after,
                                                  "request_speed": speeds}
            run.step("CL-G: fast mode offered on Opus and turned on through the daemon", fast)

            def chat_cli():
                code, out, _ = d.cli("chat", chat.agent)
                return code == 0 and bool(out), {"pu_chat_tail": out[-1200:]}
            run.step("pu chat renders the conversation", chat_cli)
    finally:
        d.stop()
        oauth.terminate()
        written = {}
        write = set(filter(None, args.write.split(",")))
        for session, name in [("effort", "claude-daemon-effort.ndjson"),
                              ("parity", "claude-daemon-parity.ndjson"),
                              ("fork", "claude-daemon-fork.ndjson"),
                              ("open", "claude-daemon-open.ndjson")]:
            if session in write and run.sessions.get(session):
                written[name] = run.write_fixture(session, name, run.sessions[session])
        run.out.close()
        print(f"\n{run.failed} failed. Evidence: {args.out}. Fixtures: {written}. Temp: {root}")
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
    sys.exit(run.failed)


if __name__ == "__main__":
    main()
