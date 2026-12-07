#!/usr/bin/env python3
"""LIVE: a bypass-launched Claude chat does not stop on Claude's safety checks.

Claude Code 2.1.337 asks even in bypass permissions when its safety check
stops a command, and ignores its own waiver
(`CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS`) in `-p` mode. The daemon
opens a Claude chat launched in bypass with the kit's `allow_safety_checks`, so
the driver allows such an ask at once and says so. Through a real `pu-engine`
daemon and `pu` CLI with a temp HOME and `launchArgs.claude:
--dangerously-skip-permissions`, two short Haiku turns:

1. `rm -rf "$(dirname <tmp>/victim/x)"` (a target built from command output,
   which asked in bypass before: live_modes.py) runs with no card, the folder
   is gone, and the chat shows "Allowed in Bypass Permissions: <reason>".
2. Plan mode, then the same kind of command: Claude's plan mode does not run
   it, and nothing is allowed for it (the option holds only in bypass).

Writes one evidence line per step to live-safety-allow-evidence.ndjson.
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
from scrub import scrub_line  # noqa: E402

ASK = "Use the Bash tool to run exactly this command, unchanged, once: {}"


def notices(snap):
    return [(i.get("level"), i.get("text")) for i in snap.get("items", [])
            if i.get("type") == "notice"]


def pending(chat):
    return [r for r in chat.snapshot().get("requests", []) if r.get("status") == "pending"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=os.path.join(REPO_ROOT, "target", "debug"))
    ap.add_argument("--out", default=os.path.join(HERE, "live-safety-allow-evidence.ndjson"))
    args = ap.parse_args()

    root = os.path.realpath(tempfile.mkdtemp(prefix="pucl-"))
    os.environ["SCRUB_ROOT"] = root
    tee = os.path.join(root, "tee")
    os.makedirs(tee)
    home = os.path.join(root, "home")
    os.makedirs(os.path.join(home, ".pu"))
    with open(os.path.join(home, ".pu", "agent-settings.yaml"), "w") as f:
        f.write("launchArgs:\n  claude: --dangerously-skip-permissions\n")
    victim = os.path.join(root, "victim")
    os.makedirs(victim)
    open(os.path.join(victim, "x"), "w").close()
    d = Daemon(args.bin_dir, root, {"CLAUDE_CODE_OAUTH_TOKEN": oauth_token(),
                                    "CLAUDE_TEE_DIR": tee})
    failed = 0
    out = open(args.out, "w")

    def record(name, ok, evidence):
        nonlocal failed
        failed += 0 if ok else 1
        out.write(scrub_line(json.dumps({"step": name, "result": "PASS" if ok else "FAIL",
                                         **evidence})) + "\n")
        out.flush()
        print(f"{'PASS' if ok else 'FAIL'}  {name}  {json.dumps(evidence)[:900]}")

    chat = None
    try:
        repo = make_repo(os.path.join(root, "m"), {"README.md": "waiver\n",
                                                    "build-cache/x": "x\n"})
        d.cli("init", cwd=repo)
        with open(os.path.join(repo, ".pu", "config.yaml"), "w") as f:
            f.write(project_config("haiku"))

        # 1. a removal target built from command output
        first = ASK.format(f'rm -rf "$(dirname {victim}/x)"')
        code, o, err = d.cli("spawn", "--agent", "claude", "--chat", "--root", "--json",
                             first, cwd=repo)
        if code != 0:
            record("spawn", False, {"spawn": [code, o, err]})
            return
        chat = Chat(d, json.loads(o)["agent_id"])
        asked = []
        waited = chat.settle(approve=False)
        asked += pending(chat)
        launch = next(json.loads(raw) for f in sorted(os.listdir(tee))
                      for raw in open(os.path.join(tee, f)) if '"call": "launch"' in raw)
        snap = chat.snapshot()
        allowed = [t for level, t in notices(snap) if level == "warning"
                   and t.startswith("Allowed in Bypass Permissions: ")]
        record("rm on a command-substitution target runs unasked in bypass",
               not launch.get("waiver_env") and not asked and waited != 3
               and not os.path.exists(victim) and bool(allowed)
               and snap["session"].get("current_mode") == "bypassPermissions",
               {"allowed": allowed, "waiver_env": launch.get("waiver_env"),
                "permission_mode": launch["argv"][launch["argv"].index("--permission-mode") + 1],
                "asked": [(r.get("title"), r.get("reason")) for r in asked],
                "victim_removed": not os.path.exists(victim), "notices": notices(snap)})
        if asked:
            for r in asked:
                d.ipc({"type": "conversation_respond", "agent_id": chat.agent,
                       "request_id": r["id"], "decision": {"option_id": "deny"}})
            chat.settle(approve=False)

        # 2. in Plan the option does not hold
        before = len([1 for level, t in notices(snap) if level == "warning"
                      and t.startswith("Allowed in Bypass Permissions: ")])
        d.ipc({"type": "conversation_set_mode", "agent_id": chat.agent, "mode": "plan"})
        os.makedirs(victim)
        open(os.path.join(victim, "x"), "w").close()
        chat.send(ASK.format(f'rm -rf "$(dirname {victim}/x)"'))
        waited = chat.settle(approve=False, timeout=180)
        asked = pending(chat)
        for r in asked:
            d.ipc({"type": "conversation_respond", "agent_id": chat.agent,
                   "request_id": r["id"], "decision": {"option_id": "deny"}})
        if asked:
            chat.settle(approve=False)
        snap = chat.snapshot()
        after = len([1 for level, t in notices(snap) if level == "warning"
                     and t.startswith("Allowed in Bypass Permissions: ")])
        record("in Plan nothing is allowed for it", after == before
               and os.path.exists(victim)
               and snap["session"].get("current_mode") == "plan",
               {"asked": [(r.get("kind"), r.get("title"), r.get("reason")) for r in asked],
                "victim_kept": os.path.exists(victim),
                "current_mode": snap["session"].get("current_mode")})
    finally:
        if chat:
            d.cli("kill", "--agent", chat.agent, cwd=repo)
            time.sleep(1)
        d.stop()
        shutil.rmtree(root, ignore_errors=True)
        out.close()
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
