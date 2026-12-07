"""Minimal scripted codex app-server client that records every frame.

Usage from a driver script:
    s = Session(cwd, log_path, plan=False)
    s.init()
    r = s.req("thread/start", {...})
    s.turn({...})            # sends turn/start, waits for turn/completed
"""
import json, os, subprocess, threading, queue, time, sys


class Session:
    def __init__(self, cwd, log_path, experimental=True, env=None, answer=None):
        self.cwd = cwd
        self.log = open(log_path, "w")
        self.q = queue.Queue()
        self.next_id = 0
        self.frames = []
        self.answer = answer or (lambda s, f: None)
        self.proc = subprocess.Popen(
            ["codex", "app-server"], cwd=cwd, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=open(log_path + ".stderr", "w"),
            text=True, bufsize=1, env=env or os.environ.copy())
        self.experimental = experimental
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        for line in self.proc.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                f = json.loads(line)
            except Exception:
                continue
            self._rec("in", f)
            self.q.put(f)
        self.q.put(None)

    def _rec(self, d, f):
        self.log.write(json.dumps({"dir": d, "frame": f}) + "\n")
        self.log.flush()

    def call(self, desc):
        self.log.write(json.dumps({"call": desc}) + "\n")
        self.log.flush()

    def send(self, f):
        self._rec("out", f)
        self.proc.stdin.write(json.dumps(f) + "\n")
        self.proc.stdin.flush()

    def notify(self, method, params=None):
        f = {"method": method}
        if params is not None:
            f["params"] = params
        self.send(f)

    def req_async(self, method, params):
        self.next_id += 1
        self.send({"id": self.next_id, "method": method, "params": params})
        return self.next_id

    def pump(self, until, timeout=180):
        """Read frames until until(frame) is truthy. Answers server requests."""
        end = time.time() + timeout
        while time.time() < end:
            try:
                f = self.q.get(timeout=max(0.1, end - time.time()))
            except queue.Empty:
                break
            if f is None:
                raise RuntimeError("app-server exited")
            self.frames.append(f)
            if "method" in f and "id" in f:
                reply = self.answer(self, f)
                if reply is not None:
                    self.send({"id": f["id"], "result": reply})
            if until(f):
                return f
        raise TimeoutError("timed out")

    def req(self, method, params, timeout=120):
        i = self.req_async(method, params)
        return self.pump(lambda f: f.get("id") == i and "method" not in f, timeout)

    def drain(self, secs):
        try:
            self.pump(lambda f: False, secs)
        except TimeoutError:
            pass

    def init(self):
        p = {"clientInfo": {"name": "purepoint", "title": "PurePoint", "version": "0.0.0"}}
        if self.experimental:
            p["capabilities"] = {"experimentalApi": True}
        r = self.req("initialize", p)
        self.notify("initialized")
        return r

    def turn(self, params, timeout=300, method="turn/start"):
        r = self.req(method, params)
        if "error" in r:
            return r, None
        tid = params.get("threadId")
        done = self.pump(lambda f: f.get("method") == "turn/completed"
                         and f["params"].get("threadId") == tid, timeout)
        return r, done

    def close(self):
        try:
            self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.wait(5)
        except Exception:
            self.proc.kill()
        self.log.close()


def mkrepo(path):
    import shutil
    if os.path.exists(path):
        shutil.rmtree(path)
    os.makedirs(path + "/src")
    open(path + "/README.md", "w").write("# Scratch\n\nA scratch repo.\n")
    open(path + "/src/app.py", "w").write("def add(a, b):\n    return a + b\n\n\nprint(add(2, 3))\n")
    subprocess.run("git init -q -b main && git add -A && git -c user.name=t -c user.email=t@example.com commit -qm init",
                   shell=True, cwd=path, check=True)
    return path
