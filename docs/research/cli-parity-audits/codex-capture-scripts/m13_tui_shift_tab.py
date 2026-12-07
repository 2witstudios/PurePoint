"""KEY-A: what Codex's own TUI does on Shift+Tab, observed in a pseudo-terminal.

    python3 m13_tui_shift_tab.py <out.txt>

Runs `codex` (the TUI, `--no-alt-screen`, 120x40) in a throwaway trusted git
repo with an isolated CODEX_HOME on the scripted provider (mock.py). No
model turn is sent: the mock only answers start-up. The update check is off
(`check_for_update_on_startup = false`): the TUI's update prompt takes
keystrokes and runs `npm install -g @openai/codex`, which an earlier version
of this script triggered and then killed half-way. It opens a new chat
from the agent command center (`n`), types `x`, presses Shift+Tab (ESC [ Z)
three times and types `y`, then writes the text the TUI drew after each key,
with terminal control sequences removed.
"""
import fcntl, os, pty, re, select, shutil, struct, subprocess, sys, tempfile, termios, time
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from mock import Mock, home  # noqa: E402

out_path = sys.argv[1]
m = Mock()
h = home(m, extra="check_for_update_on_startup = false")
version = subprocess.run(["codex", "--version"], capture_output=True, text=True).stdout.strip()
repo = os.path.join(os.path.realpath(tempfile.mkdtemp(prefix="cxtui-")), "repo")
os.makedirs(repo)
subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
open(os.path.join(h, "config.toml"), "a").write(f'\n[projects."{repo}"]\ntrust_level = "trusted"\n')
codex = shutil.which("codex") or sys.exit("codex is not on PATH")
pid, fd = pty.fork()
if pid == 0:
    os.chdir(repo)
    os.environ.update(CODEX_HOME=h, TERM="xterm-256color", COLUMNS="120", LINES="40")
    os.execv(codex, [codex, "--no-alt-screen"])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
buf = b""


def pump(secs):
    global buf
    end = time.time() + secs
    while time.time() < end:
        if select.select([fd], [], [], 0.1)[0]:
            try:
                data = os.read(fd, 65536)
            except OSError:
                return
            buf += data
            if b"\x1b[6n" in data:  # cursor position query
                os.write(fd, b"\x1b[1;1R")


def text(raw):
    t = raw.decode("utf-8", "replace")
    t = re.sub(r"\x1b\][^\x07\x1b]*(\x07|\x1b\\)", "", t)
    t = re.sub(r"\x1b\[[0-9;?<>=$]*[A-Za-z~]", " ", t)
    t = re.sub(r"\x1b[78=>]", "", t)
    t = t.replace(repo, "/work").replace(os.path.realpath(h), "$CODEX_HOME")
    # Redraws can split the temp path; scrub whatever is left of it.
    t = re.sub(r"/(?:private/)?(?:var/folders|tmp)/[^·\[]*?repo\b", "/work", t)
    return "\n".join(re.sub(r"[ \t]+", " ", l).strip() for l in t.splitlines() if l.strip(" │"))


steps = []
pump(8)
for label, key, wait in [("n (new chat)", b"n", 8), ("x", b"x", 2), ("Shift+Tab", b"\x1b[Z", 2),
                         ("Shift+Tab", b"\x1b[Z", 2), ("Shift+Tab", b"\x1b[Z", 2), ("y", b"y", 2)]:
    start = len(buf)
    try:
        os.write(fd, key)
    except OSError:
        sys.exit("codex exited:\n" + text(buf)[-1500:])
    pump(wait)
    steps.append((label, text(buf[start:])))
os.write(fd, b"\x03")
pump(1)
os.write(fd, b"\x03")
pump(1)
try:
    os.kill(pid, 9)
except ProcessLookupError:
    pass
after = subprocess.run(["codex", "--version"], capture_output=True, text=True).stdout.strip()
if after != version:
    sys.exit(f"codex changed from {version} to {after} during the run")
with open(out_path, "w") as f:
    f.write(f"# KEY-A: Codex TUI Shift+Tab, {version}, {time.strftime('%Y-%m-%d')}. MOCK PROVIDER home; "
            "no model turn sent.\n# Each block: the key pressed, then the text the TUI drew in "
            "response (control sequences removed).\n")
    for label, drawn in steps:
        f.write(f"\n## key: {label}\n{drawn}\n")
print(open(out_path).read())
