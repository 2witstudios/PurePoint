#!/usr/bin/env python3
"""LIVE: a Claude chat agent starts with Claude Code Artifacts on.

In `-p` stream-json mode Claude Code's artifact gate answers `sdk_default_off`
unless `CLAUDE_CODE_ARTIFACT` is set, so the daemon sets it to 1 for Claude chats.
Through a real `pu-engine` daemon and `pu` CLI with a temp HOME, against the
installed Claude Code, one short Haiku turn each:

1. default: Claude is launched with CLAUDE_CODE_ARTIFACT=1 and its `system/init`
   lists `mcp__claude-artifacts__*` tools. The first turn's init shows the
   `claude-artifacts` server still `pending`; the second turn's lists its tools.
2. the person's own `CLAUDE_CODE_ARTIFACT=0` (in the daemon's login environment)
   reaches Claude unchanged, and no artifact tools load.

Nothing is published: the prompt only asks for a one-word reply. Writes one
evidence line per step to live-artifacts-evidence.ndjson.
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

PROMPT = "Reply with the single word ok. Do not use any tools."
PREFIX = "mcp__claude-artifacts__"


def run(bin_dir, user_value):
    root = os.path.realpath(tempfile.mkdtemp(prefix="pucl-"))
    os.environ["SCRUB_ROOT"] = root
    tee = os.path.join(root, "tee")
    os.makedirs(tee)
    extra = {"CLAUDE_CODE_OAUTH_TOKEN": oauth_token(), "CLAUDE_TEE_DIR": tee}
    if user_value is not None:
        extra["CLAUDE_CODE_ARTIFACT"] = user_value
    d = Daemon(bin_dir, root, extra)
    try:
        repo = make_repo(os.path.join(root, "m"), {"README.md": "artifacts\n"})
        d.cli("init", cwd=repo)
        with open(os.path.join(repo, ".pu", "config.yaml"), "w") as f:
            f.write(project_config("haiku"))
        code, out, err = d.cli("spawn", "--agent", "claude", "--chat", "--root", "--json",
                               PROMPT, cwd=repo)
        if code != 0:
            return {"spawn": [code, out, err]}
        chat = Chat(d, json.loads(out)["agent_id"])
        chat.settle(approve=False)
        # The artifact server is still connecting at the first turn's init
        # (`status: pending`), so its tools show from the next turn's.
        chat.send(PROMPT)
        chat.settle(approve=False)
        lines = [json.loads(raw) for f in sorted(os.listdir(tee))
                 for raw in open(os.path.join(tee, f))]
        launch = next(line for line in lines if line.get("call") == "launch")
        inits = [line["frame"] for line in lines if line.get("dir") == "in"
                 and line["frame"].get("type") == "system"
                 and line["frame"].get("subtype") == "init"]
        tools = [t for t in inits[-1].get("tools", []) if t.startswith(PREFIX)]
        d.cli("kill", "--agent", chat.agent, cwd=repo)
        time.sleep(1)
        return {"artifact_env": launch.get("artifact_env"), "claude_version":
                inits[-1].get("claude_code_version"), "inits": len(inits),
                "artifact_tools": len(tools), "examples": sorted(tools)[:5],
                "mcp_servers": [[s for s in init.get("mcp_servers", [])
                                 if "artifact" in s.get("name", "")] for init in inits]}
    finally:
        d.stop()
        shutil.rmtree(root, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=os.path.join(REPO_ROOT, "target", "debug"))
    ap.add_argument("--out", default=os.path.join(HERE, "live-artifacts-evidence.ndjson"))
    args = ap.parse_args()
    failed = 0
    with open(args.out, "w") as out:
        for name, user_value, check in [
            ("claude chat starts with Artifacts on", None,
             lambda e: e.get("artifact_env") == "1" and e.get("artifact_tools", 0) > 0),
            ("the person's CLAUDE_CODE_ARTIFACT=0 wins", "0",
             lambda e: e.get("artifact_env") == "0" and e.get("artifact_tools") == 0),
        ]:
            try:
                evidence = run(args.bin_dir, user_value)
            except Exception as e:  # a step that cannot run is a failure
                evidence = {"error": repr(e)}
            ok = check(evidence)
            failed += 0 if ok else 1
            out.write(scrub_line(json.dumps({"step": name, "result": "PASS" if ok else "FAIL",
                                             **evidence})) + "\n")
            print(f"{'PASS' if ok else 'FAIL'}  {name}  {json.dumps(evidence)[:600]}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
