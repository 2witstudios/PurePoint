"""Shared pieces for driving Claude through a throwaway PurePoint daemon."""
import json
import os
import shutil
import socket
import subprocess
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))


def oauth_token():
    """The signed-in account's access token, for a Claude with a temp HOME.

    Passed only in the daemon's environment; never written to disk or logged.
    """
    raw = subprocess.run(["security", "find-generic-password", "-s", "Claude Code-credentials",
                          "-w"], capture_output=True, text=True, check=True).stdout
    return json.loads(raw)["claudeAiOauth"]["accessToken"]


class Daemon:
    """`pu-engine --socket <tmp>/d.sock` with HOME in the temp dir."""

    def __init__(self, bin_dir, root, extra_env):
        self.bin = bin_dir
        self.sock = os.path.join(root, "d.sock")
        self.home = os.path.join(root, "home")
        os.makedirs(self.home, exist_ok=True)
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("PU_", "CLAUDE", "ANTHROPIC_"))}
        self.env.update(HOME=self.home, **extra_env)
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
                             cwd=cwd, env=self.env, capture_output=True, text=True,
                             timeout=timeout)
        return out.returncode, out.stdout.strip(), out.stderr.strip()

    def ipc(self, request, timeout=120):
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


def make_repo(root, files):
    repo = os.path.join(root, "work")
    os.makedirs(repo)
    for path, text in files.items():
        full = os.path.join(repo, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w") as f:
            f.write(text)
    git = lambda *a: subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)
    git("init", "-q", "-b", "main")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "add", "-A")
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init")
    return repo


def project_config(model):
    """`.pu/config.yaml`: the `claude` agent runs through the frame recorder."""
    tee = os.path.join(HERE, "tee_claude.py")
    return (f"agents:\n  claude:\n    name: claude\n    command: {tee}\n"
            f"    mode: chat\n    model: {model}\n")


class Chat:
    def __init__(self, daemon, agent):
        self.d, self.agent = daemon, agent

    def snapshot(self):
        r = self.d.ipc({"type": "conversation_get", "agent_id": self.agent})
        return r.get("snapshot", r)

    def settle(self, timeout=240, approve=True):
        """Wait for the turn to end, approving anything Claude asks."""
        end = time.time() + timeout
        while time.time() < end:
            code, _, _ = self.d.cli("wait", self.agent, "--timeout", "60", timeout=80)
            if code == 3 and approve:
                self.d.cli("approve", self.agent)
                continue
            return code
        return 124

    def send(self, text):
        return self.d.cli("send", self.agent, text)


def items_of(snap, kind):
    return [i for i in snap.get("items", []) if i.get("type") == kind]


def setting(snap, sid):
    return next((s for s in snap.get("session", {}).get("settings", []) or [] if s["id"] == sid), {})
