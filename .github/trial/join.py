"""PurePoint's real daemon and thirdhand's real code, each where it is installed. For hosted machines alone.

  join.py new BUILD     a release of PurePoint: a question in the chat, and whose yes counts
  join.py below BUILD   a release from before thirdhand's SINCE: its questions come in thirdhand's window
  join.py marked BUILD  a build that is marked as a trial, whatever its number: the same
  join.py edited BUILD  the entry gets the installed one's path while an agent runs, as in the app
  join.py finished BUILD  the thirdhand.exe that is given out: it asks for its yes in its window, nobody here can say it, and nothing is done
  join.py before BUILD  that one with the published PurePoint 0.22.2, which is never offered the chat
  join.py phone BUILD   a phone of the mesh answers: whose yes counts, straight and through another machine
  join.py old BUILD     with the published 0.3.2, which has to go on as before

BUILD holds thirdhand's vouching.exe: the shipped code, but what the person presses in its own window stands in a file."""
import ctypes, ctypes.wintypes as w, json, os, pathlib, re, shutil, subprocess, sys, tempfile, threading, time
if "GITHUB_ACTIONS" not in os.environ: sys.exit("only on a hosted machine: it writes where the person's programs are")
HERE, HOME = pathlib.Path(__file__).resolve().parent, pathlib.Path(os.environ["USERPROFILE"])
LOCAL, BUILT = HOME / "AppData/Local", pathlib.Path(os.environ["PU_BUILT"])
THIRDHAND, PLACE = LOCAL / "Programs/thirdhand/thirdhand.exe", LOCAL / "PurePoint"
ENGINE, APP, PU = PLACE / "pu-engine.exe", PLACE / "purepoint-windows.exe", PLACE / "pu.exe"
WORK = pathlib.Path(tempfile.mkdtemp(dir=HOME)); FOLDER = WORK / "says"; FOLDER.mkdir(); REPO = WORK / "repo"; REPO.mkdir()
mode = sys.argv[1]; joins, given = mode not in ("old", "before"), mode in ("old", "before", "finished"); BUILT = BUILT / "engines" / (mode if mode in ("below", "marked", "before") else "new"); SAYS = WORK / "says.exe"
# Why the question isn't in the chat, in thirdhand's words.
WHY = {"below": os.environ.get("WHY_BELOW", ""), "marked": os.environ.get("WHY_MARKED", ""), "finished": "PurePoint may ask you in its chat only once you have allowed that in thirdhand's own window", "before": "thirdhand can't tell that this program speaks for you"}
# Nothing of the trial's reaches either program by its environment.
for name in [n for n in os.environ if re.match(r"(PU|SUM|THIRDHAND|PUREPOINT|WHY)(_|$)", n.upper())]: del os.environ[name]
# Every question that thirdhand's own window ever held, read from outside: the whole question is its name.
HEADING, SHOWN, u, k = "Let PurePoint answer for you from now on?", {}, ctypes.WinDLL("user32"), ctypes.WinDLL("kernel32")
u.FindWindowExW.restype = w.HWND; u.FindWindowExW.argtypes = [w.HWND, w.HWND, w.LPCWSTR, w.LPCWSTR]; u.GetWindowTextW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
u.IsWindowVisible.argtypes = [w.HWND]; u.GetWindowThreadProcessId.argtypes = [w.HWND, ctypes.POINTER(w.DWORD)]
k.OpenProcess.restype = w.HANDLE; k.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, ctypes.POINTER(w.DWORD)]; k.CloseHandle.argtypes = [w.HANDLE]
def whose(h):
    of, name, size = w.DWORD(), ctypes.create_unicode_buffer(1024), w.DWORD(1024); u.GetWindowThreadProcessId(h, ctypes.byref(of)); p = k.OpenProcess(0x1000, False, of.value)
    if not p: return ""
    k.QueryFullProcessImageNameW(p, 0, name, ctypes.byref(size)); k.CloseHandle(p); return name.value
def watch():
    while True:
        h = None
        while h := u.FindWindowExW(None, h, "thirdhand question", None):
            words = ctypes.create_unicode_buffer(4096)
            if u.IsWindowVisible(h) and u.GetWindowTextW(h, words, 4096) and words.value not in SHOWN: SHOWN[words.value] = whose(h); print("in thirdhand's window:", json.dumps(words.value), flush=True)
        time.sleep(.1)
threading.Thread(target=watch, daemon=True).start()
def offered(): return [of for q, of in SHOWN.items() if q.startswith(HEADING)]
def others(): return [of for q, of in SHOWN.items() if not q.startswith(HEADING)]
def installed(of): return all(o.lower() == str(THIRDHAND).lower() for o in of)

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
def relays(of=THIRDHAND): return [p for p in processes() if (p["ExecutablePath"] or "").lower() == str(of).lower() and (p["CommandLine"] or "").strip().endswith(" mcp")]

def believed(how):
    """Only a PurePoint that thirdhand trusts by its place, its pipe and its version comes this far."""
    import hashlib
    print("BELIEVED", its_version(ENGINE), "sha256", hashlib.sha256(ENGINE.read_bytes()).hexdigest(), "by thirdhand", its_version(THIRDHAND), "sha256", hashlib.sha256(THIRDHAND.read_bytes()).hexdigest() + ":", how, flush=True)
def its_version(path):
    """What thirdhand.exe says of itself. Without it PurePoint takes it for an old one."""
    said = run("powershell", "-NoProfile", "-Command", f"(Get-Item '{path}').VersionInfo.FileVersionRaw.ToString()").strip(); assert said and said != "0.0.0.0", "thirdhand.exe says no version"; return said

# --- what is installed
for at in (ENGINE, APP, PU): assert not at.exists(), at
PLACE.mkdir(parents=True, exist_ok=True)
shutil.copy(BUILT / "pu-engine.exe", ENGINE); shutil.copy(BUILT / "pu.exe", PU)
# In the app's place: a program that asks the daemon for what the app would.
shutil.copy(BUILT / "says.exe", APP); shutil.copy(BUILT / "says.exe", SAYS)
import hashlib
print("ROW", mode, "pu-engine.exe says", subprocess.run(["powershell", "-NoProfile", "-Command", f"$v = (Get-Item '{ENGINE}').VersionInfo; $v.FileVersionRaw.ToString() + ', marked as a trial: ' + $v.IsPreRelease"], capture_output=True, text=True).stdout.strip(), "sha256", hashlib.sha256(ENGINE.read_bytes()).hexdigest(), "in", ENGINE, "| of PurePoint or thirdhand in the environment:", [n for n in os.environ if re.match(r"(PU|THIRDHAND|PUREPOINT)(_|$)", n.upper())], flush=True)
left = []
if given: assert THIRDHAND.exists()  # PurePoint starts it itself
else:
    THIRDHAND.parent.mkdir(parents=True, exist_ok=True); shutil.copy(pathlib.Path(sys.argv[2]) / "vouching.exe", THIRDHAND)
    print("thirdhand's version:", its_version(THIRDHAND)); (FOLDER / "says").write_text("yes")
    left.append(subprocess.Popen([THIRDHAND, "serve", FOLDER], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    pipe = "thirdhand-" + re.search(r"S-1-5-[\d-]+", run("whoami", "/user"))[0]; until("thirdhand serves its pipe", lambda: pipe in os.listdir("\\\\.\\pipe\\"))
FORM = WORK / "form"; left.append(subprocess.Popen([sys.argv[-1] + "/contract-form.exe", FORM]))
# A window with one button: what the form shows makes a question that is too long for a chat.
ONE, PRESSED = WORK / "one-button.exe", WORK / "pressed"
def one_button():
    code = """using System; using System.IO; using System.Windows.Forms;
class One { [STAThread] static void Main(string[] a) { var f = new Form { Text = "One button", Width = 320, Height = 160 }; var b = new Button { Text = "Go", Left = 20, Top = 20 }; b.Click += (s, e) => File.AppendAllText(a[0], "Go\\n"); f.Controls.Add(b); Application.Run(f); } }"""
    (WORK / "one.cs").write_text(code)
    run("powershell", "-NoProfile", "-Command", f"Add-Type -Path '{WORK / 'one.cs'}' -ReferencedAssemblies System.Windows.Forms -OutputType WindowsApplication -OutputAssembly '{ONE}'")
    left.append(subprocess.Popen([ONE, PRESSED]))
def pressed(): return PRESSED.exists()
log = open(WORK / "daemon.log", "w")
# A hosted machine has no TPM, where a PC keeps the key it needs for a mesh: there it stands in a file. The one setting of the trial's.
mesh = {"PU_MACHINE_KEY": "file"} if mode == "phone" else {}
if mesh: print("the daemon's own setting here, for want of a TPM:", mesh)
left.append(subprocess.Popen([ENGINE], env=os.environ | mesh, stdin=subprocess.DEVNULL, stdout=log, stderr=log))
try:
    until("the daemon answers", lambda: "PurePoint" in run(PU, "daemon", "status", fails=True) or "running" in run(PU, "daemon", "status", fails=True).lower())
    for line in (["init", "-q"], ["config", "user.email", "trial@example.invalid"], ["config", "user.name", "Trial"], ["commit", "-q", "--allow-empty", "-m", "first"]): run("git", *line)
    run(PU, "init"); shutil.copy(HERE / "agent.mjs", REPO / ".pu/agent.mjs"); node = shutil.which("node").replace("\\", "/")
    (REPO / ".pu/config.yaml").write_text(f"agents:\n  trial:\n    name: Trial\n    command: {json.dumps(chr(34) + node + chr(34) + ' .pu/agent.mjs')}\n    driver: codex\n    mode: chat\n")
    # The entry before the person changes it: the same program in another folder. It doesn't start beside the installed one.
    OTHER = WORK / "before/thirdhand.exe"
    if mode == "edited": OTHER.parent.mkdir(); shutil.copy(THIRDHAND, OTHER)
    added = run(PU, "tool", "add", "hand", "--", OTHER if mode == "edited" else THIRDHAND, "mcp", fails=mode == "edited"); assert "Added hand" in added, added

    if mode != "before": said = run(SAYS, "level", "ask"); assert "APP_ONLY" in said, said; ok("the level is refused to a program that isn't the app")
    said = run(APP, "level", "ask"); assert '"error"' not in said and "ask" in said, said; ok("and taken from the one in the app's place"); print("the level is now:", said.strip()[:300])

    spawned = run(PU, "spawn", "--root", "--agent", "trial", "--chat", "--json"); agent = next(v for v in json.loads(spawned[spawned.index("{"):]).values() if isinstance(v, str) and v.startswith("ag-"))
    def asks(args, tool="look"): run(PU, "send", agent, "RUN " + json.dumps([str(PU), "tool", "call", "hand__" + tool, json.dumps(args)]))
    def reads(): return run(PU, "read", agent)
    def cards(): return json.loads(run(APP, "cards", agent))
    def asked(): return (FOLDER / "asked").read_text("utf8").count("\n") if (FOLDER / "asked").exists() else 0
    asks({}); first = until("the agent has looked at what is open", lambda: (r := reads()) and "RAN 1 " in r and r, 180)
    if mode == "edited":
        print(first[-900:]); assert "RAN 1 exit 0" not in first, "the entry as it was works"; ok("the agent runs, and its tool fails with the entry as it was")
        assert asked() == 0; before = [p["ProcessId"] for p in processes() if "agent.mjs" in (p["CommandLine"] or "")]; assert before
        saved = run(APP, "save", "hand", THIRDHAND); assert '"error"' not in saved, saved; print(saved[:900])
        until("the one from before has ended", lambda: not relays(OTHER)); ok("saved, and nothing runs from the folder before")
        listed = until("its tools are listed without a call", lambda: (r := run(PU, "tool", "list", "--json")) and "look" in r and r, 60); print(listed[-1500:])
        time.sleep(10); assert asked() == 0; ok("PurePoint lists its tools by itself, and thirdhand has asked nothing")
    else: assert "RAN 1 exit 0" in first, first; ok("the agent reaches thirdhand")
    print(first[-1500:])

    if mode == "finished":
        assert offered() and installed(offered()), SHOWN; ok(f"thirdhand's own window asked: {HEADING}"); believed("the thirdhand.exe that is given out asks whether it may answer")
        assert not others(), SHOWN
    if joins: assert not relays(), "`thirdhand mcp` was started"; ok("the daemon joined it and started no `thirdhand mcp`")
    else: assert relays(), "`thirdhand mcp` wasn't started"; ok("`thirdhand mcp` is started, as its entry says")
    if mode != "phone": asks({"app": "contract-form"})
    if mode == "edited":
        card = until("the question is in the chat", cards, 60); print(json.dumps(card, indent=1)); assert len(card) == 1 and card[0]["id"].startswith("person:"), card
        assert asked() == 1; ok("the running agent's next look: thirdhand asked once whether PurePoint may answer, and then the card is in the chat")
        assert before == [p["ProcessId"] for p in processes() if "agent.mjs" in (p["CommandLine"] or "")], "the agent was started again"; ok("the agent wasn't started again")
        once = next(o for o in card[0]["options"] if o["kind"] == "allow_once"); print("the buttons:", [o["label"] for o in card[0]["options"]])
        told = run(APP, "answer", agent, card[0]["id"], once["id"]); assert '"error"' not in told, told
        done = until("the agent has the answer", lambda: (r := reads()) and "RAN 2 " in r and r, 60); assert "RAN 2 exit 0" in done, done; print(done[-900:]); ok("with the yes from the app's place the window was read"); believed("its question is in the chat, and the app's yes there counts")
        assert not SHOWN and asked() == 1, (SHOWN, asked()); ok("no question ever stood in thirdhand's own window")
    elif mode == "phone":
        from phone import rows; rows(globals())
    elif mode == "new":
        card = until("the question is in the chat", cards, 60); print(json.dumps(card, indent=1)); assert len(card) == 1 and card[0]["id"].startswith("person:"), card
        once = next(o["id"] for o in card[0]["options"] if o["kind"] == "allow_once"); yes = ("answer", agent, card[0]["id"], once)
        ok("the question is in the agent's chat"); assert "RAN 2 " not in reads(); ok("nothing is done before the yes there"); assert asked() == 1; ok("thirdhand asked once whether PurePoint may answer")
        def refused(told, *words): assert "APP_ONLY" in told and all(w in told for w in words), told; assert cards() == card and "RAN 2 " not in reads(), "it counted"
        told = run(SAYS, *yes); print(told); refused(told); ok("a yes from a program that isn't the app is refused")
        out, bat = WORK / "task.txt", WORK / "task.cmd"
        bat.write_text(f'@"{SAYS}" {" ".join(yes)} > "{out}" 2>&1\r\n@echo done >> "{out}"\r\n')
        run("schtasks", "/create", "/f", "/tn", "pu-trial", "/sc", "once", "/st", "00:00", "/it", "/tr", str(bat)); run("schtasks", "/run", "/tn", "pu-trial")
        task = until("the scheduled task ran", lambda: out.exists() and "done" in (r := out.read_text("utf8", "replace")) and r); print(task); refused(task); ok("and so is one from a scheduled task")
        print(run("icacls", SAYS))  # mkdtemp's own rights, for which PurePoint trusts no program there
        copy = HOME / "elsewhere/purepoint-windows.exe"; copy.parent.mkdir(); shutil.copy(APP, copy); print(run("icacls", copy)); told = run(copy, *yes); print(told); refused(told, "isn't the one that is installed"); ok("and one from a copy of the app elsewhere")
        told = run(APP, *yes); assert '"error"' not in told, told
        done = until("the agent has the answer", lambda: (r := reads()) and "RAN 2 " in r and r, 60); assert "RAN 2 exit 0" in done, done; print(done[-1500:]); ok("a yes from the app's place counts, and the window was read"); believed("its question is in the chat, and the app's yes there counts")
        one_button(); time.sleep(3); asks({"app": "one-button", "steps": [{"do": "click", "target": "Go"}]}, "act"); card = until("a press is asked about in the chat", cards, 60); print(json.dumps(card, indent=1))
        def allow(program): return run(program, "answer", agent, card[0]["id"], next(o["id"] for o in card[0]["options"] if o["kind"] == "allow_once"))
        told = allow(SAYS); assert "APP_ONLY" in told, told; time.sleep(4); assert not pressed() and "RAN 3 " not in reads(); ok("without the person's yes the button isn't pressed")
        def allowed():
            global card
            if card := cards(): allow(APP)
            return "RAN 3 " in reads()
        until("the press is over", allowed, 60); print(reads()[-900:]); assert pressed() and PRESSED.read_text() == "Go\n", "not pressed once"; ok("with the yes from the app's place it is")
        assert not SHOWN and asked() == 1, (SHOWN, asked()); ok("no question ever stood in thirdhand's own window; the only thing the trial's file said yes to there, once: " + HEADING)
    else:
        since = time.time(); told = until("the chat says that the question is in the window", lambda: (r := reads().split("RUN [")[-1]) and "has a question on" in r and r, 30); print(told)
        while time.time() < since + 10: assert cards() == [], "the question is in the chat"; time.sleep(.5)
        # The trial's thirdhand says no there at once, and the published one waits for the person.
        assert not given or "RAN 2 " not in reads(), "nobody was asked"; ok("its question is in thirdhand's window, and none in the chat")
        if mode in WHY: assert WHY[mode] and WHY[mode] in told, told; ok("for its reason")
        if mode in ("finished", "before"): assert others() and installed(others()), SHOWN; ok("read there from outside")
        if mode != "finished": assert asked() == 0 and not offered(), SHOWN; ok("nobody was asked to let PurePoint answer")
        done = until("nobody answered it", lambda: (r := reads()) and "RAN 2 " in r and r, 180); assert "RAN 2 exit 1" in done, done; print(done[-900:]); ok("without a yes there the agent hears so, and nothing was done")
        if mode == "finished":
            one_button(); time.sleep(3); asks({"app": "one-button", "steps": [{"do": "click", "target": "Go"}]}, "act")
            until("nobody answered the press either", lambda: "RAN 3 " in reads(), 180); print(reads()[-900:]); assert "RAN 3 exit 1" in reads() and not pressed() and cards() == []; ok("and a button isn't pressed without a yes")
            assert len(offered()) == 1; ok("it asked once whether PurePoint may answer")
    print("all fine")
except BaseException:
    try: print("the chat:", reads()[-3000:], "\nthe cards:", cards())
    except BaseException as e: print("the chat can't be read:", e)
    log.flush()
    if (WORK / "relay.log").exists(): print("the other machine's log:", (WORK / "relay.log").read_text("utf8", "replace")[-3000:])
    print((WORK / "daemon.log").read_text("utf8", "replace")[-6000:]); raise
finally:
    subprocess.run(["schtasks", "/delete", "/f", "/tn", "pu-trial"], capture_output=True); subprocess.run([THIRDHAND, "quit"], capture_output=True, timeout=30)
    for p in left: p.kill()
