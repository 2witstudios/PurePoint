"""PurePoint's real daemon and thirdhand's real code, each where it is installed. For hosted machines alone.

  join.py new BUILD     thirdhand as it will be: a question in the chat, and whose yes counts
  join.py old           the published 0.3.2, which has to go on as before

BUILD holds thirdhand's vouching.exe: the shipped code, but what the person presses in its own window stands in a file."""
import ctypes, json, os, pathlib, shutil, subprocess, sys, tempfile, time
from ctypes import wintypes as t
if "GITHUB_ACTIONS" not in os.environ: sys.exit("only on a hosted machine: it writes where the person's programs are")
HERE, HOME = pathlib.Path(__file__).resolve().parent, pathlib.Path(os.environ["USERPROFILE"])
LOCAL, BUILT = HOME / "AppData/Local", pathlib.Path(os.environ["PU_BUILT"])
THIRDHAND, PLACE = LOCAL / "Programs/thirdhand/thirdhand.exe", LOCAL / "PurePoint"
ENGINE, APP, PU = PLACE / "pu-engine.exe", PLACE / "purepoint-windows.exe", PLACE / "pu.exe"
WORK = pathlib.Path(tempfile.mkdtemp(dir=HOME)); FOLDER = WORK / "says"; FOLDER.mkdir(); REPO = WORK / "repo"; REPO.mkdir()
new = sys.argv[1] == "new"

def run(*args, fails=False, seconds=60):
    p = subprocess.run([str(a) for a in args], cwd=REPO, capture_output=True, text=True, encoding="utf8", errors="replace", timeout=seconds, stdin=subprocess.DEVNULL)
    said = p.stdout + p.stderr
    if not fails: assert p.returncode == 0, f"{args}: {said}"
    return said
def until(what, does, seconds=30):
    end = time.time() + seconds
    while time.time() < end:
        got = does()
        if got: return got
        time.sleep(.2)
    raise AssertionError(f"never: {what}")
def ok(what): print("ok  ", what, flush=True)
def processes():
    out = run("powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process | Select ProcessId,ParentProcessId,ExecutablePath,CommandLine | ConvertTo-Json -Compress")
    return json.loads(out)
def relays(): return [p for p in processes() if (p["ExecutablePath"] or "").lower() == str(THIRDHAND).lower() and (p["CommandLine"] or "").strip().endswith(" mcp")]

def stamp(path):
    """The version that thirdhand.exe will say from 0.3.3 on, taken from another file if it says none yet."""
    v, k = ctypes.WinDLL("version"), ctypes.WinDLL("kernel32", use_last_error=True)
    if v.GetFileVersionInfoSizeW(str(path), None): return "its own"
    for f in ("LoadLibraryExW", "FindResourceW", "LoadResource", "LockResource", "BeginUpdateResourceW"): getattr(k, f).restype = ctypes.c_void_p
    module = ctypes.c_void_p(k.LoadLibraryExW(str(ENGINE), None, 2)); one, kind = ctypes.c_void_p(1), ctypes.c_void_p(16)
    k.FindResourceW.argtypes = [ctypes.c_void_p] * 3; found = ctypes.c_void_p(k.FindResourceW(module, one, kind)); assert found.value, "pu-engine.exe says no version"
    k.SizeofResource.argtypes = k.LoadResource.argtypes = [ctypes.c_void_p] * 2; k.LockResource.argtypes = [ctypes.c_void_p]
    size = k.SizeofResource(module, found); data = ctypes.string_at(k.LockResource(k.LoadResource(module, found)), size)
    k.UpdateResourceW.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, t.WORD, ctypes.c_char_p, t.DWORD]; k.EndUpdateResourceW.argtypes = [ctypes.c_void_p, t.BOOL]
    update = ctypes.c_void_p(k.BeginUpdateResourceW(str(path), False)); assert update.value
    assert k.UpdateResourceW(update, kind, one, 0, data, size) and k.EndUpdateResourceW(update, False), ctypes.get_last_error()
    assert v.GetFileVersionInfoSizeW(str(path), None); return "put in for this trial"

# --- what is installed
for at in (ENGINE, APP, PU): assert not at.exists(), at
PLACE.mkdir(parents=True, exist_ok=True)
shutil.copy(BUILT / "pu-engine.exe", ENGINE); shutil.copy(BUILT / "pu.exe", PU)
# In the app's place: a program that asks the daemon for what the app would.
shutil.copy(BUILT / "pu.exe", APP)
left = []
if new:
    THIRDHAND.parent.mkdir(parents=True, exist_ok=True); shutil.copy(pathlib.Path(sys.argv[2]) / "vouching.exe", THIRDHAND)
    print("thirdhand's version:", stamp(THIRDHAND)); (FOLDER / "says").write_text("yes")
    left.append(subprocess.Popen([THIRDHAND, "serve", FOLDER], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
left.append(subprocess.Popen([sys.argv[-1] + "/contract-form.exe", WORK / "form"]))
log = open(WORK / "daemon.log", "w")
left.append(subprocess.Popen([ENGINE], stdin=subprocess.DEVNULL, stdout=log, stderr=log))
try:
    until("the daemon answers", lambda: "PurePoint" in run(PU, "daemon", "status", fails=True) or "running" in run(PU, "daemon", "status", fails=True).lower())
    for line in (["init", "-q"], ["config", "user.email", "trial@example.invalid"], ["config", "user.name", "Trial"], ["commit", "-q", "--allow-empty", "-m", "first"]): run("git", *line)
    run(PU, "init"); shutil.copy(HERE / "agent.mjs", REPO / ".pu/agent.mjs"); node = shutil.which("node").replace("\\", "/")
    (REPO / ".pu/config.yaml").write_text(f"agents:\n  trial:\n    name: Trial\n    command: {json.dumps(chr(34) + node + chr(34) + ' .pu/agent.mjs')}\n    driver: codex\n    mode: chat\n")
    run(PU, "tool", "add", "hand", "--", THIRDHAND, "mcp")

    said = run(PU, "computer", "ask", fails=True); assert "can't be done in a terminal" in said, said; ok("the level is refused to a program that isn't the app")
    run(APP, "computer", "ask"); ok("and taken from the one in the app's place")

    spawned = run(PU, "spawn", "--root", "--agent", "trial", "--chat", "--json"); agent = next(v for v in json.loads(spawned[spawned.index("{"):]).values() if isinstance(v, str) and v.startswith("ag-"))
    def asks(args): run(PU, "send", agent, "RUN " + json.dumps([str(PU), "tool", "call", "hand__look", json.dumps(args)]))
    def reads(): return run(PU, "read", agent)
    def approve(program=PU): return run(program, "approve", agent, fails=True)
    asks({}); first = until("the agent has looked at what is open", lambda: (r := reads()) and "RAN 1 " in r and r, 90)
    assert "RAN 1 exit 0" in first, first; ok("the agent reaches thirdhand")
    print(first[-1500:])

    if new:
        assert not relays(), "`thirdhand mcp` was started"; ok("the daemon joined it and started no `thirdhand mcp`")
        asks({"app": "contract-form"})
        refused = until("the question is in the chat", lambda: (a := approve()) and "can't be done in a terminal" in a and a, 60); print(refused)
        ok("the question is in the agent's chat, and a terminal can't say yes to it")
        assert (FOLDER / "asked").read_text("utf8").count("\n") == 1; ok("thirdhand asked once whether PurePoint may answer")
        out, bat = WORK / "task.txt", WORK / "task.cmd"
        bat.write_text(f'@cd /d "{REPO}"\r\n@"{PU}" approve {agent} > "{out}" 2>&1\r\n@echo done >> "{out}"\r\n')
        run("schtasks", "/create", "/f", "/tn", "pu-trial", "/sc", "once", "/st", "00:00", "/it", "/tr", str(bat)); run("schtasks", "/run", "/tn", "pu-trial")
        task = until("the scheduled task ran", lambda: out.exists() and "done" in (r := out.read_text("utf8", "replace")) and r); print(task)
        assert "can't be done in a terminal" in task, task; assert "RAN 2 " not in reads(); ok("a scheduled task can't either, and nothing was done")
        # The same program elsewhere, by the app's name.
        copy = WORK / "purepoint-windows.exe"; shutil.copy(APP, copy); told = approve(copy); assert "isn't the one that is installed" in told, told; assert "RAN 2 " not in reads(); ok("nor a copy of the app elsewhere")
        said = run(APP, "approve", agent); print(said)
        done = until("the agent has the answer", lambda: (r := reads()) and "RAN 2 " in r and r, 60); assert "RAN 2 exit 0" in done, done; print(done[-1500:]); ok("a yes from the app's place counts, and the step was done")
    else:
        assert relays(), "`thirdhand mcp` wasn't started"; ok("0.3.2 is started as its entry says")
        asks({"app": "contract-form"}); time.sleep(12)
        assert "RAN 2 " not in reads(), "nobody was asked"; told = approve(); print(told); assert "can't be done in a terminal" not in told, "the question is in the chat"
        ok("its question waits in its own window, and none is in the chat")
        done = until("nobody answered it", lambda: (r := reads()) and "RAN 2 " in r and r, 90); print(done[-1500:]); ok("without an answer the agent hears so")
    print("all fine")
except BaseException:
    log.flush(); print((WORK / "daemon.log").read_text("utf8", "replace")[-6000:]); raise
finally:
    subprocess.run(["schtasks", "/delete", "/f", "/tn", "pu-trial"], capture_output=True); subprocess.run([THIRDHAND, "quit"], capture_output=True, timeout=30)
    for p in left: p.kill()
