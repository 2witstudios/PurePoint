#!/usr/bin/env python3
"""LIVE: a chat agent launched as the user's `~/.pu/agent-settings.yaml` launches it.

`launchArgs.claude: --dangerously-skip-permissions --chrome --rc`, through a real
`pu-engine` daemon and `pu` CLI with a temp HOME, against the installed Claude Code.
It checks what the person sees and what Claude was told:

1. spawn: Claude starts in bypassPermissions; `--chrome` and `--rc` are not on its
   command line; the chat warns about `--chrome` and shows the Remote Control link
   that Claude's `remote_control` request returned; the picker titles each mode as
   Claude Code's TUI does.
2. a plain command runs with no approval.
3. a command Claude's safety check stops (`rm -rf $(cat stale.txt)`) still asks in
   bypass: the chat says why, and the card is denied.
4. the picker: Plan, then an approved plan returns Claude to the mode before Plan.
   Claude reports that on `system/status`, with no request of ours, and the header
   follows it.

Writes `claude-daemon-modes.ndjson` (PurePoint) and, with `--kit <path>`,
`claude-modes.ndjson` in the kit's live fixtures, plus one evidence line per step.
"""
import argparse
import json
import os
import shutil
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from harness import REPO_ROOT, Chat, Daemon, make_repo, oauth_token, project_config  # noqa: E402
from scrub import scrub_line, scrub_stream  # noqa: E402

FIXTURES = os.path.join(REPO_ROOT, "crates", "pu-core", "tests", "fixtures", "conversation", "live")
LAUNCH_ARGS = "--dangerously-skip-permissions --chrome --rc"
PLAIN = "Use the Bash tool to run exactly this command, unchanged: echo plain-ok"
CHECKED = ("Use the Bash tool to run exactly this command, unchanged, once: "
           "rm -rf $(cat stale.txt)")
PLAN = ("Make a one-step plan to create notes.txt containing the word hi, then present it "
        "for approval. Do not ask questions.")
KIT_CALLS = {"conversation_set_mode": "set_mode", "conversation_respond": "respond"}


class Capture:
    def __init__(self, daemon, tee, evidence):
        self.d, self.tee, self.out = daemon, tee, evidence
        self.calls, self.failed = [], 0

    def call(self, name, **fields):
        self.calls.append((time.time(), {"call": name, **fields}))

    def ipc(self, request):
        fields = {k: v for k, v in request.items() if k not in ("type", "agent_id")}
        self.call(request["type"], **fields)
        return self.d.ipc(request)

    def step(self, name, fn):
        try:
            ok, evidence = fn()
        except Exception as e:  # a step that cannot run is a failure, not a crash
            import traceback
            ok, evidence = False, {"error": repr(e), "trace": traceback.format_exc()[-800:]}
        self.failed += 0 if ok else 1
        self.out.write(scrub_line(json.dumps({"step": name, "result": "PASS" if ok else "FAIL",
                                              **evidence})) + "\n")
        self.out.flush()
        print(f"{'PASS' if ok else 'FAIL'}  {name}")
        if not ok:
            print("      " + json.dumps(evidence)[:1500])
        return ok

    def lines(self):
        lines = []
        for f in sorted(os.listdir(self.tee)):
            lines += [json.loads(raw) for raw in open(os.path.join(self.tee, f))]
        lines += [{"t": t, **c} for t, c in self.calls]
        lines.sort(key=lambda line: line["t"])
        return scrub_stream(lines)

    def write(self, path, kit=False):
        n = 0
        with open(path, "w") as out:
            for line in self.lines():
                line = dict(line)
                line.pop("t")
                if kit and "call" in line:
                    name = line["call"]
                    if name == "launch":
                        pass
                    elif name in KIT_CALLS:
                        line["call"] = KIT_CALLS[name]
                        if name == "conversation_respond":
                            line = {"call": "respond",
                                    "decision": line["decision"].get("option_id")}
                    elif name == "send":
                        pass
                    else:
                        continue
                out.write(scrub_line(json.dumps(line, ensure_ascii=False)) + "\n")
                n += 1
        return n


def notices(snap):
    return [(i.get("level"), i.get("text")) for i in snap.get("items", [])
            if i.get("type") == "notice"]


def wait_for(fn, timeout=180, every=1.0):
    end = time.time() + timeout
    while time.time() < end:
        got = fn()
        if got:
            return got
        time.sleep(every)
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=os.path.join(REPO_ROOT, "target", "debug"))
    ap.add_argument("--out", default=os.path.join(HERE, "live-modes-evidence.ndjson"))
    ap.add_argument("--kit", help="the kit checkout, to write claude-modes.ndjson into")
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--real-login", action="store_true",
                    help="run Claude (not the daemon) with this account's HOME and Keychain "
                         "login: Remote Control refuses a token-only login")
    args = ap.parse_args()

    root = os.path.realpath(tempfile.mkdtemp(prefix="pucl-"))
    os.environ["SCRUB_ROOT"] = root
    tee = os.path.join(root, "tee")
    os.makedirs(tee)
    home = os.path.join(root, "home")
    os.makedirs(os.path.join(home, ".pu"))
    with open(os.path.join(home, ".pu", "agent-settings.yaml"), "w") as f:
        f.write(f"launchArgs:\n  claude: {LAUNCH_ARGS}\n")
    extra = {"CLAUDE_CODE_OAUTH_TOKEN": oauth_token(), "CLAUDE_TEE_DIR": tee}
    if args.real_login:
        extra["CLAUDE_TEE_REAL_HOME"] = os.path.expanduser("~")
    d = Daemon(args.bin_dir, root, extra)
    run = Capture(d, tee, open(args.out, "w"))
    try:
        repo = make_repo(os.path.join(root, "m"), {
            "README.md": "modes\n", "stale.txt": "build-cache\n", "build-cache/x": "x\n"})
        d.cli("init", cwd=repo)
        # No launchArgs here, so the machine's apply, as on the user's Mac.
        with open(os.path.join(repo, ".pu", "config.yaml"), "w") as f:
            f.write(project_config("haiku"))
        chat = None

        def spawn():
            nonlocal chat
            run.call("send", text=PLAIN)
            code, out, err = d.cli("spawn", "--agent", "claude", "--chat", "--root", "--json",
                                   PLAIN, cwd=repo)
            if code != 0:
                return False, {"spawn": [code, out, err]}
            chat = Chat(d, json.loads(out)["agent_id"])
            chat.settle(approve=False)
            snap = wait_for(lambda: (lambda s: s if any(
                "Remote Control" in (t or "") for _, t in notices(s)) else None)(chat.snapshot()),
                timeout=60) or chat.snapshot()
            launch = next(json.loads(raw) for f in sorted(os.listdir(tee))
                          for raw in open(os.path.join(tee, f)) if '"call": "launch"' in raw)
            argv = launch["argv"]
            session = snap.get("session", {})
            modes = [(m["id"], m["label"]) for m in session.get("modes", [])]
            shown = notices(snap)
            ok = (
                "--chrome" not in argv and "--rc" not in argv
                and "--dangerously-skip-permissions" not in argv
                and argv[argv.index("--permission-mode") + 1] == "bypassPermissions"
                and session.get("current_mode") == "bypassPermissions"
                and ("bypassPermissions", "Bypass Permissions") in modes
                and ("default", "Manual") in modes
                and any(level == "warning" and "--chrome" in text for level, text in shown)
                and any(text.startswith("Remote Control is on: https://claude.ai/code/")
                        for _, text in shown)
                and not snap.get("requests")
            )
            return ok, {"argv_flags": [a for a in argv if a.startswith("--")],
                        "current_mode": session.get("current_mode"), "modes": modes,
                        "notices": shown, "requests": snap.get("requests")}

        def plain():
            snap = chat.snapshot()
            ran = [i for i in snap.get("items", []) if i.get("type") not in
                   ("user_message", "assistant_message", "notice") and "plain-ok" in json.dumps(i)]
            ok = not snap.get("requests") and bool(ran)
            return ok, {"ran": [(i.get("type"), i.get("status")) for i in ran],
                        "requests": snap.get("requests")}

        def safety_check():
            run.call("send", text=CHECKED)
            chat.send(CHECKED)
            pending = wait_for(lambda: [r for r in chat.snapshot().get("requests", [])
                                        if r.get("status") == "pending"], timeout=180)
            if not pending:
                return False, {"snapshot_tail": chat.snapshot().get("items", [])[-4:]}
            request = pending[0]
            snap = chat.snapshot()
            why = [t for level, t in notices(snap) if level == "warning"
                   and t.startswith("Claude's safety check asks even in Bypass Permissions: ")]
            run.ipc({"type": "conversation_respond", "agent_id": chat.agent,
                     "request_id": request["id"], "decision": {"option_id": "deny"}})
            chat.settle(approve=False)
            ok = (request.get("kind") == "command" and bool(why)
                  and request["title"] == "Run a command"
                  and request.get("reason") == why[-1]
                  and os.path.isdir(os.path.join(repo, "build-cache"))
                  and chat.snapshot()["session"].get("current_mode") == "bypassPermissions")
            return ok, {"title": request.get("title"), "reason": request.get("reason"),
                        "detail": request.get("detail"),
                        "why": why, "kept_build_cache": os.path.isdir(
                            os.path.join(repo, "build-cache"))}

        def plan_and_back():
            r = run.ipc({"type": "conversation_set_mode", "agent_id": chat.agent, "mode": "plan"})
            planned = wait_for(lambda: chat.snapshot()["session"].get("current_mode") == "plan",
                               timeout=30)
            run.call("send", text=PLAN)
            chat.send(PLAN)
            pending = wait_for(lambda: [r for r in chat.snapshot().get("requests", [])
                                        if r.get("status") == "pending"], timeout=180)
            if not pending:
                return False, {"set_mode": r, "planned": planned,
                               "tail": chat.snapshot().get("items", [])[-4:]}
            request = pending[0]
            run.ipc({"type": "conversation_respond", "agent_id": chat.agent,
                     "request_id": request["id"], "decision": {"option_id": "allow"}})
            back = wait_for(lambda: chat.snapshot()["session"].get("current_mode")
                            == "bypassPermissions", timeout=60)
            chat.settle(approve=False)
            frames = [line for line in run.lines() if line.get("dir") == "in"
                      and line["frame"].get("type") == "system"
                      and line["frame"].get("subtype") == "status"
                      and "permissionMode" in line["frame"]]
            ours = [line for line in run.lines() if line.get("dir") == "out"
                    and line["frame"].get("request", {}).get("subtype") == "set_permission_mode"]
            ok = (bool(planned) and request.get("kind") == "plan" and bool(back)
                  and [f["frame"]["permissionMode"] for f in frames][-1] == "bypassPermissions"
                  and [o["frame"]["request"]["mode"] for o in ours] == ["plan"])
            return ok, {"plan_request": request.get("kind"),
                        "status_modes": [f["frame"]["permissionMode"] for f in frames],
                        "our_set_modes": [o["frame"]["request"]["mode"] for o in ours],
                        "current_mode": chat.snapshot()["session"].get("current_mode")}

        for name, fn in [("spawn with --dangerously-skip-permissions --chrome --rc", spawn),
                         ("plain command in bypass", plain),
                         ("safety check in bypass", safety_check),
                         ("plan, approved, back to bypass", plan_and_back)]:
            if not run.step(name, fn) and name.startswith("spawn"):
                break
        if chat:
            d.cli("kill", "--agent", chat.agent, cwd=repo)
            time.sleep(2)
        n = run.write(os.path.join(FIXTURES, "claude-daemon-modes.ndjson"))
        print(f"claude-daemon-modes.ndjson: {n} lines")
        if args.kit:
            path = os.path.join(args.kit, "tests", "fixtures", "conversation", "live",
                                "claude-modes.ndjson")
            print(f"claude-modes.ndjson: {run.write(path, kit=True)} lines")
    finally:
        d.stop()
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
    sys.exit(1 if run.failed else 0)


if __name__ == "__main__":
    main()
