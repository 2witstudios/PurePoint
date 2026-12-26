#!/usr/bin/env python3
"""Do models use PurePoint's tools well? (MCP-14; see README.md)

    cargo build -p pu-cli -p pu-engine
    evals/mcp/run.py --dry-run                  # no model: checks the cases
    evals/mcp/run.py --samples 5                # Claude Code, tools and CLI
    evals/mcp/run.py --harness codex --only wait-not-poll
"""
import argparse
import collections
import concurrent.futures
import datetime
import json
import os
import pathlib
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import threading
import time

from cases import CASES
from world import HERE, ROOT, Mcp, Run, World

SKILL = ROOT / "crates/pu-core/assets/skills/pu"
# What an agent in PurePoint is told about the CLI today.
CLI_NOTE = """# PurePoint workspace context

You are in PurePoint, in the project's root folder.

- `pu status` lists agents in your project. `pu read <agent-id>` reads an agent's conversation. \
`pu send <agent-id> "message"` sends a message to that agent.
- The `pu` skill has the CLI reference. Run CLI commands in the shell.
"""
# `pu` where a shell looks for a command, not in a text or a path.
RUNS_PU = re.compile(r"(?:^|[;&|(\n`]|\bdo|\bthen|\belse|\btimeout \S+)\s*pu\s")
# The longest one run may take, in seconds.
LIMIT = 420


def environment(world):
    """The person's, without what ties it to the chat this was started from."""
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("PU_", "CLAUDE", "CODEX_"))}
    return {**env, "PATH": f"{world.dir / 'bin'}:{env['PATH']}"}


def claude(world, prompt, arm, model):
    settings = {"sandbox": {
        "enabled": True, "autoAllowBashIfSandboxed": True, "failIfUnavailable": True,
        "allowUnsandboxedCommands": False,
        "network": {"allowUnixSockets": [str(world.socket)]},
        "filesystem": {"allowWrite": [str(world.dir)]}}}
    command = ["claude", "-p", prompt, "--output-format", "stream-json", "--verbose",
               "--no-session-persistence", "--setting-sources", "project", "--strict-mcp-config",
               "--permission-mode", "acceptEdits", "--settings", json.dumps(settings)]
    if model:
        command += ["--model", model]
    if arm == "tools":
        servers = {"mcpServers": {"purepoint": {
            "command": str(world.dir / "bin/pu-quiet"), "args": ["mcp"]}}}
        command += ["--mcp-config", json.dumps(servers), "--allowedTools", "mcp__purepoint"]
    else:
        shutil.copytree(SKILL, world.project / ".claude/skills/pu")
        command += ["--append-system-prompt", CLI_NOTE, "--allowedTools", "Skill"]
    seen = {"text": "", "calls": [], "model": model, "tokens": 0, "cost": 0,
            "error": True}  # until it says it is done
    for event in stream(command, world):
        if event.get("type") == "system" and event.get("subtype") == "init":
            seen["model"] = event["model"]
        elif event.get("type") == "assistant":
            for part in event["message"]["content"]:
                if part["type"] == "tool_use":
                    seen["calls"].append({"tool": part["name"], "arguments": part["input"]})
        elif event.get("type") == "result":
            usage = event["usage"]
            seen.update(text=event.get("result") or event.get("subtype", ""),
                        cost=event.get("total_cost_usd", 0), error=event.get("is_error", False),
                        tokens=sum(usage.get(key) or 0 for key in (
                            "input_tokens", "cache_creation_input_tokens",
                            "cache_read_input_tokens", "output_tokens")))
    return seen


def codex(world, prompt, arm, model):
    command = ["codex", "exec", "--json", "--ephemeral", "--ignore-user-config", "-C",
               str(world.project), "-s", "workspace-write",
               # Only the CLI needs the daemon's socket, which Codex counts as
               # the network. Any `pu` then gets this world's home and socket,
               # so that none can reach the person's daemon.
               "-c", f"sandbox_workspace_write.network_access={json.dumps(arm == 'cli')}",
               "-c", "allow_login_shell=false", "--disable", "shell_snapshot",
               "-c", f"sandbox_workspace_write.writable_roots={json.dumps([str(world.dir)])}"]
    for key, value in {**world.env, "PATH": environment(world)["PATH"]}.items():
        command += ["-c", f"shell_environment_policy.set.{key}={json.dumps(value)}"]
    if model:
        command += ["-m", model]
    if arm == "tools":
        for key, value in (("command", str(world.dir / "bin/pu-quiet")), ("args", ["mcp"]),
                           ("default_tools_approval_mode", "approve")):
            command += ["-c", f"mcp_servers.purepoint.{key}={json.dumps(value)}"]
    else:
        shutil.copytree(SKILL, world.project / ".agents/skills/pu")
        command += ["-c", f"developer_instructions={json.dumps(CLI_NOTE)}"]
    seen = {"text": "", "calls": [], "model": model or "default", "tokens": 0,
            "cost": 0, "error": True}  # until it says it is done
    for event in stream([*command, prompt], world):
        item = event.get("item", {})
        if event.get("type") == "item.completed":
            if item["type"] == "agent_message":
                seen["text"] = item["text"]
            elif item["type"] == "mcp_tool_call":
                seen["calls"].append({"tool": f"mcp__{item['server']}__{item['tool']}",
                                      "arguments": item.get("arguments")})
            elif item["type"] == "command_execution":
                shell = shlex.split(item["command"])  # /bin/zsh -lc '<command>'
                seen["calls"].append({"tool": "Bash", "arguments": {"command": shell[-1]}})
        elif event.get("type") == "turn.completed":
            usage = event["usage"]
            seen["tokens"] += usage["input_tokens"] + usage["output_tokens"]
            seen["error"] = False
        elif event.get("type") in ("error", "turn.failed"):
            seen.update(error=True, text=json.dumps(event))
    return seen


HARNESSES = {"claude": claude, "codex": codex}


def stream(command, world):
    """Run a harness and give its events, kept in the world as well."""
    with open(world.dir / "events.jsonl", "w") as kept, open(world.dir / "stderr", "w") as errors:
        process = subprocess.Popen(command, cwd=world.project, env=environment(world), text=True,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=errors)
        timer = threading.Timer(LIMIT, process.kill)
        timer.start()
        try:
            for line in process.stdout:
                kept.write(line)
                if line.startswith("{"):
                    yield json.loads(line)
        finally:
            timer.cancel()
            process.kill()
            process.wait()


def purepoint_calls(world, arm, calls):
    """The turns the model spent on PurePoint: calls of its tools, or shell
    commands that ran `pu`, however often each of them did."""
    if arm == "tools":
        prefix = "mcp__purepoint__"
        return [{**call, "tool": call["tool"].removeprefix(prefix)}
                for call in calls if call["tool"].startswith(prefix)]
    return [call for call in calls if call["tool"] == "Bash"
            and RUNS_PU.search(call["arguments"].get("command", ""))]


def judge(case, world, text, calls):
    world.settle()
    run = Run(world, text, calls)
    problems = list(case.check(run))
    if len(calls) > case.most_calls:
        problems.append(f"took {len(calls)} calls, more than {case.most_calls}")
    return problems


def once(case, arm, options):
    """One run of a case, in a world of its own."""
    world = World(options.pu)
    try:
        case.setup(world)
        world.ready()
        began = time.monotonic()
        prompt = case.ask.format(**{key: value for key, value in world.ids.items() if " " not in key})
        seen = HARNESSES[options.harness](world, prompt, arm, options.model)
        seconds = time.monotonic() - began
        calls = purepoint_calls(world, arm, seen["calls"])
        problems = judge(case, world, seen["text"], calls)
        if seen.get("error"):
            problems.insert(0, f"the harness failed or never finished: {seen['text'][:200]}")
        if arm == "tools" and world.calls.exists():
            problems.append("went round the tools, to the CLI")
        result = {"case": case.name, "arm": arm, "passed": not problems, "problems": problems,
                  "calls": len(calls), "tokens": seen["tokens"], "cost": round(seen["cost"], 4),
                  "seconds": round(seconds, 1), "model": seen["model"], "text": seen["text"],
                  "called": calls}
        if options.keep:
            name = f"{case.name}-{arm}-{world.dir.name}"
            shutil.copy(world.dir / "events.jsonl", options.keep / f"{name}.jsonl")
        return result
    finally:
        world.close()


def dry(case, options):
    """Without a model: the right way passes, the wrong way and doing nothing don't."""
    wrong = []
    ways = [("solve", case.solve), *((mistake.__name__, mistake) for mistake in case.mistakes),
            ("nothing", lambda world, mcp: "")]
    for way, act in ways:
        world = World(options.pu, pace=0.02)
        try:
            case.setup(world)
            world.ready()
            mcp = Mcp(world)
            text = act(world, mcp)
            mcp.close()
            problems = judge(case, world, text, mcp.calls)
        finally:
            world.close()
        if bool(problems) == (way == "solve"):
            wrong.append(f"{way}: {problems or 'passed'}")
    return wrong


def summary(results):
    """Per case and arm: how many passed, and what it took."""
    groups = collections.defaultdict(list)
    for result in results:
        groups[result["case"], result["arm"]].append(result)
    rows = []
    for (case, arm), runs in groups.items():
        rows.append({
            "case": case, "arm": arm, "passed": sum(run["passed"] for run in runs), "runs": len(runs),
            **{key: round(statistics.mean(run[key] for run in runs), 3)
               for key in ("calls", "tokens", "cost", "seconds")},
            "problems": sorted({problem for run in runs for problem in run["problems"]})})
    return rows


def report(rows):
    print(f"\n{'case':22}{'arm':7}{'passed':8}{'calls':>6}{'tokens':>9}{'cost':>8}{'time':>7}")
    for row in rows:
        print(f"{row['case']:22}{row['arm']:7}{row['passed']}/{row['runs']:<6}{row['calls']:6.1f}"
              f"{row['tokens']:9.0f}{row['cost']:8.3f}{row['seconds']:6.0f}s")
        for problem in row["problems"]:
            print(f"{'':10}{problem[:150]}")
    good = True
    share = {}
    for arm in dict.fromkeys(row["arm"] for row in rows):
        mine = [row for row in rows if row["arm"] == arm]
        passed, runs = sum(row["passed"] for row in mine), sum(row["runs"] for row in mine)
        share[arm] = passed / runs
        print(f"\n{arm}: {passed}/{runs} passed, ${sum(row['cost'] * row['runs'] for row in mine):.2f}, "
              f"{statistics.mean(row['tokens'] for row in mine):.0f} tokens and "
              f"{statistics.mean(row['calls'] for row in mine):.1f} calls a run")
    weak = [row["case"] for row in rows if row["arm"] == "tools" and row["passed"] < 0.8 * row["runs"]]
    if weak:
        good = False
        print("below 4 in 5 with the tools: " + ", ".join(weak))
    if share.get("tools", 1) < share.get("cli", 0):
        good = False
        print("the tools do worse than the CLI")
    return good


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("--dry-run", action="store_true", help="check the cases, without a model")
    parser.add_argument("--harness", choices=HARNESSES, default="claude")
    parser.add_argument("--model", help="default: the harness's own")
    parser.add_argument("--arm", choices=["tools", "cli"], action="append", help="default: both")
    parser.add_argument("--only", action="append", help="a case's name; may be repeated")
    parser.add_argument("--samples", type=int, default=1, help="runs of each case and arm")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--pu", type=pathlib.Path, default=ROOT / "target/debug/pu",
                        help="another build, to compare its tool texts")
    parser.add_argument("--keep", type=pathlib.Path, help="a folder for the transcripts")
    parser.add_argument("--save", action="store_true", help="write the results to results/")
    options = parser.parse_args()
    options.pu = options.pu.resolve()
    cases = [case for case in CASES if not options.only or case.name in options.only]
    if unknown := set(options.only or ()) - {case.name for case in cases}:
        parser.error(f"no such case: {', '.join(sorted(unknown))}")
    if options.keep:
        options.keep.mkdir(parents=True, exist_ok=True)
    pool = concurrent.futures.ThreadPoolExecutor(options.jobs)
    if options.dry_run:
        bad = False
        for case, wrong in zip(cases, pool.map(lambda case: dry(case, options), cases)):
            print(f"{'BAD' if wrong else 'ok':4}{case.name} ({case.kind})", *wrong, sep="\n    " if wrong else "")
            bad |= bool(wrong)
        return bad
    jobs = [pool.submit(once, case, arm, options) for _ in range(options.samples)
            for case in cases for arm in options.arm or ("tools", "cli")]
    results = []
    for job in concurrent.futures.as_completed(jobs):
        results.append(result := job.result())
        print(f"{'ok' if result['passed'] else 'NO':3}{result['case']} {result['arm']} "
              f"{result['calls']} calls {result['seconds']}s", flush=True)
    order = {case.name: at for at, case in enumerate(cases)}
    results.sort(key=lambda result: (order[result["case"]], result["arm"] == "cli"))
    rows = summary(results)
    good = report(rows)
    if options.save:
        version = subprocess.run([options.harness, "--version"], capture_output=True, text=True).stdout.strip()
        model = results[0]["model"]
        day = datetime.date.today().isoformat()
        path = HERE / "results" / f"{day}-{options.harness}-{model}.json".replace("/", "-").replace("[", "-").replace("]", "")
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps({"date": day, "harness": version, "model": model,
                                    "samples": options.samples, "passed": good, "cases": rows}, indent=1) + "\n")
        print(f"saved {path}")
    return not good


if __name__ == "__main__":
    sys.exit(main())
