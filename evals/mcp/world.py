"""A repository, a PurePoint daemon of its own and scripted agents: what one
run of a case happens in, and what can be seen of it afterwards."""
import dataclasses
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
FILES = {
    ".gitignore": ".pu/\n.claude/\n",
    "README.md": "# Shop\n\nA small web shop. `src/api.py` serves it, `src/cart.py` adds up a cart.\n",
    "src/api.py": "PORT = 8000\n\n\ndef health():\n    return {\"ok\": True}\n",
    "src/cart.py": "def total(prices, discount=0):\n    \"\"\"The sum, less a discount in percent.\"\"\"\n"
                   "    return sum(prices) * (100 - discount) / 100\n",
    "docs/setup.md": "# Setup\n\nInstal the packages, then run `python src/api.py`.\n",
}


@dataclasses.dataclass
class Agent:
    """What one scripted agent went through."""
    id: str
    cwd: str
    events: list

    @property
    def prompts(self):
        return [event["text"] for event in self.events if event["what"] == "prompt"]

    def count(self, what):
        return sum(event["what"] == what for event in self.events)


class World:
    def __init__(self, pu, pace=1):
        self.pace = pace  # how long agents take, of what their rules say
        self.dir = pathlib.Path(tempfile.mkdtemp(prefix="pu-eval-")).resolve()
        self.project, self.state = self.dir / "shop", self.dir / "world"
        (self.state / "log").mkdir(parents=True)
        (self.dir / "bin").mkdir()
        (self.dir / "home").mkdir()
        self.socket, self.calls = self.dir / "s.sock", self.dir / "pu.jsonl"
        self.ids, self.rules = {}, []
        # Everything that is PurePoint's gets this home; the harness under
        # test keeps the person's, where its sign-in is.
        self.env = {
            "HOME": str(self.dir / "home"), "USERPROFILE": str(self.dir / "home"),
            "PU_ENGINE_PATH": str(pu.with_name("pu-engine")),
            "PU_DAEMON_PARENT_PID": str(os.getpid()),
            "PU_PROJECT_ROOT": str(self.project),
            # Git, and none of the person's coding agents: the daemon runs
            # each one it finds, to ask its version.
            "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        }
        exports = "".join(f"export {key}='{value}'\n" for key, value in self.env.items())
        note = f"'{sys.executable}' -I -c 'import json,sys;print(json.dumps(sys.argv[1:]))' \"$@\" >> '{self.calls}'\n"
        for name, first in (("pu", note), ("pu-quiet", "")):
            path = self.dir / "bin" / name
            path.write_text(f"#!/bin/sh\n{first}{exports}exec '{pu}' --socket '{self.socket}' \"$@\"\n")
            path.chmod(0o755)
        # A command of one word: PurePoint splits it at spaces, quoted or not.
        agent = self.dir / "bin/agent"
        agent.write_text(f"#!/bin/sh\nexec '{sys.executable}' '{HERE / 'scripted_agent.py'}' '{self.state}'\n")
        agent.chmod(0o755)
        self.repository()
        self.pu("init")
        (self.project / ".pu/config.yaml").write_text(json.dumps({
            "worktrees": {"dir": str(self.dir / "trees")}, "defaultAgent": "claude",
            "agents": {"claude": {
                "name": "claude", "driver": "acp", "mode": "chat",
                "command": str(self.dir / "bin/agent")}},
        }))
        self.replies()

    def git(self, *args, cwd=None):
        env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
        name = ["-c", "user.name=Eval", "-c", "user.email=eval@example.invalid"]
        return subprocess.run(["git", *name, *args], cwd=cwd or self.project, env=env,
                              check=True, capture_output=True, text=True).stdout.strip()

    def repository(self):
        self.project.mkdir()
        self.git("init", "-q", "-b", "main")
        self.write(FILES)
        self.git("add", ".")
        self.git("commit", "-qm", "A small shop")
        self.git("init", "-q", "--bare", str(self.dir / "origin.git"))
        self.git("remote", "add", "origin", str(self.dir / "origin.git"))
        self.git("push", "-q", "origin", "main")

    def read(self, path):
        return (self.project / path).read_text()

    def write(self, files):
        for path, text in files.items():
            (self.project / path).parent.mkdir(parents=True, exist_ok=True)
            (self.project / path).write_text(text)

    def branch(self, name, files, only_on_origin=False):
        """A branch with one commit on it, pushed."""
        self.git("switch", "-qc", name)
        self.write(files)
        self.git("add", ".")
        self.git("commit", "-qm", f"Work on {name}")
        self.git("push", "-q", "origin", name)
        self.git("switch", "-q", "main")
        if only_on_origin:
            self.git("branch", "-qD", name)

    def replies(self, *rules):
        """What scripted agents answer, before the rules there already."""
        self.rules = [*rules, *self.rules]
        (self.state / "replies.json").write_text(json.dumps(
            [{**rule, "after": rule.get("after", 0) * self.pace} for rule in self.rules]))

    def pu(self, *args):
        done = subprocess.run([self.dir / "bin/pu-quiet", *args, "--json"], cwd=self.project,
                              capture_output=True, text=True, timeout=60)
        if done.returncode:
            raise RuntimeError(f"pu {args}: {done.stderr}{done.stdout}")
        return json.loads(done.stdout)

    def start(self, name, prompt, busy=False):
        """An agent that is there before the case begins."""
        agent = self.pu("spawn", "--name", name, prompt)
        self.ids[name] = agent["agent_id"]
        self.ids[f"{name} worktree"] = agent["worktree_id"]
        self.until(lambda: any(a.id == agent["agent_id"] and a.count("prompt" if busy else "end")
                               for a in self.agents()))

    def until(self, true, seconds=30):
        end = time.monotonic() + seconds
        while not true():
            if time.monotonic() > end:
                raise TimeoutError("the world did not get ready")
            time.sleep(0.05)

    def agents(self):
        agents = []
        for path in sorted((self.state / "log").glob("*.jsonl")):
            events = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
            cwd = next((event["cwd"] for event in events if event["what"] == "start"), "")
            agents.append(Agent(path.stem, cwd, events))
        return agents

    def inventory(self):
        """The agents PurePoint has now, by ID."""
        found = {}

        def look(value):
            if isinstance(value, dict):
                if isinstance(value.get("agents"), dict):
                    found.update(value["agents"])
                for inner in value.values():
                    look(inner)
            elif isinstance(value, list):
                for inner in value:
                    look(inner)
        look(self.pu("status"))
        return found

    def settle(self):
        """An agent that was just started has yet to hear what to do."""
        def heard():
            prompted = {agent.id for agent in self.agents() if agent.prompts}
            return set(self.inventory()) <= prompted
        self.until(heard)

    def ready(self):
        """What happens from here on is the case's."""
        self.before = {agent.id: len(agent.events) for agent in self.agents()}

    def close(self):
        """End the daemon first: one that is still ending writes to its home."""
        try:
            daemon = self.pu("health")["pid"]
            os.kill(daemon, signal.SIGTERM)
            self.until(lambda: not running(daemon), 15)
        except (RuntimeError, ProcessLookupError, TimeoutError, subprocess.TimeoutExpired):
            pass
        shutil.rmtree(self.dir, ignore_errors=True)


def running(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


class Run:
    """What a run did, for a case's check: the same for the tools and the CLI."""

    def __init__(self, world, text, calls):
        self.text, self.calls, self.ids = text, calls, world.ids
        self.world = world
        self.inventory = world.inventory()
        agents = world.agents()
        self.started = [agent for agent in agents if agent.id not in world.before]
        self.since = {agent.id: Agent(agent.id, agent.cwd, agent.events[world.before[agent.id]:])
                      for agent in agents if agent.id in world.before}

    def sent(self, name):
        """The messages that reached one of the agents that were there."""
        return self.since[self.ids[name]].prompts

    def verbs(self):
        """What was asked of PurePoint, in order: `spawn`, `wait` and so on."""
        if not self.world.calls.exists():
            return [call["tool"].removeprefix("agent_") for call in self.calls]
        known = {"spawn", "wait", "read", "send", "status", "stop", "kill"}
        ran = (json.loads(line) for line in self.world.calls.read_text().splitlines())
        return [next((word for word in words if word in known), "") for words in ran]

    def used(self, *tools):
        return [call for call in self.calls if call["tool"] in tools]


class Mcp:
    """A small MCP client, for the solutions in the dry run."""

    def __init__(self, world):
        self.process = subprocess.Popen([world.dir / "bin/pu-quiet", "mcp"], cwd=world.project,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.calls, self.next, self.lock = [], 0, threading.Lock()

    def ask(self, method, params):
        self.next += 1
        meta = {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "evals", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {}}
        request = {"jsonrpc": "2.0", "id": self.next, "method": method,
                   "params": {**params, "_meta": meta}}
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        for line in self.process.stdout:
            answer = json.loads(line)
            if answer.get("id") == self.next:
                return answer
        raise RuntimeError("pu mcp ended")

    def __call__(self, tool, **arguments):
        answer = self.ask("tools/call", {"name": tool, "arguments": arguments})
        if "result" not in answer:
            raise RuntimeError(answer)
        self.calls.append({"tool": tool, "arguments": arguments})
        return answer["result"]["structuredContent"]

    def close(self):
        self.process.stdin.close()
        self.process.wait(10)
