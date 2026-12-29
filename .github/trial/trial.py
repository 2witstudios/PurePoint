"""#815's steps in the app at /Applications/PurePoint.app, on a hosted Mac that is thrown away.

trial.py <driver> <prover> <build folder of thirdhand>. Prints each check, and fails if one did.
With SIGNED=1 the app is one that was signed for delivery, and what isn't it must be refused. A
development app's daemon asks nobody for a proof, so there the same must go through.
"""

import ctypes
import json
import os
import pathlib
import plistlib
import socket
import subprocess
import sys
import threading
import time

assert os.environ["RUNNER_ENVIRONMENT"] == "github-hosted"
DRIVE, PROVE, THIRDHAND = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
SIGNED = os.environ.get("SIGNED") == "1"
APP = "/Applications/PurePoint.app"
ID = "com.2witstudios.PurePoint"
PU = f"{APP}/Contents/MacOS/pu"
HERE = pathlib.Path(__file__).parent
REPO = HERE.parent.parent
OUT = pathlib.Path("/tmp/trial")
CALLS, ASKED = OUT / "calls.ndjson", OUT / "card-test.log"
OLD = pathlib.Path(os.environ["OLD_APP"])
PROJECT = pathlib.Path.home() / "trial-project"
LOG = pathlib.Path.home() / ".pu/daemon.log"
CASE = os.environ.get("CASE")
OLDV = os.environ.get("OLDV", "0.21.2")
CARD_TEST = pathlib.Path.home() / "card-test.py"
INTRODUCED = OUT / "introduced.txt"
MARK = "a line that v0.21 wrote"
failed, pictures = [], 0


def run(*command, ok=True, seconds=90):
    done = subprocess.run([str(c) for c in command], capture_output=True, text=True, timeout=seconds, cwd=PROJECT)
    if ok and done.returncode:
        raise RuntimeError(f"{command[0]} {command[1:4]}: {done.stdout}{done.stderr}")
    return done.stdout + (done.stderr if not ok else "")


def drive(*command, ok=True):
    return run(DRIVE, ID, *command, ok=ok).strip()


def there(what):
    return drive("show", what, ok=False)


def picture(name):
    global pictures
    pictures += 1
    subprocess.run(["screencapture", "-x", OUT / f"{pictures:02}-{name}.png"], check=False)


def check(said, good, more=""):
    print(("PASS " if good else "FAIL ") + said + (f"   {more}" if more and not good else ""), flush=True)
    if not good:
        failed.append(said)


def step(name, does):
    """Goes on after a failed step, with what was on the screen kept."""
    print(f"\n== {name}", flush=True)
    try:
        does()
    except Exception as error:  # noqa: BLE001
        check(name, False, str(error))
    picture(name.split()[0])
    (OUT / f"{pictures:02}-tree.txt").write_text(run(DRIVE, ID, "tree", ok=False))


def until(what, seconds=30):
    end = time.time() + seconds
    while time.time() < end:
        got = what()
        if got:
            return got
        time.sleep(0.3)
    raise RuntimeError("it took too long")


def calls():
    lines = CALLS.read_text().splitlines() if CALLS.exists() else []
    return [one for one in map(json.loads, lines) if "call" in one]


def ask(tool, arguments):
    """Has the agent call it; `answer` waits for what came back."""
    before = len(calls())
    run(PU, "send", agent, f"CALL {tool} {json.dumps(arguments, ensure_ascii=False)}")
    return lambda seconds=40: json.dumps(until(lambda: calls()[before:], seconds)[0], ensure_ascii=False)


def settings():
    if there("id=settings-close").startswith("not there"):
        drive("press", "AXButton:=Settings")
    drive("press", "id=settings-section-computerUse")
    drive("wait", "id=computer-use-never-ask", "30")


def close():
    drive("press", "id=settings-close")
    drive("gone", "id=settings-close")


def level():
    return run(PU, "computer")


SEND = {"says": ["Send “Hello” in Slack?"], "offers": ["once", "job", "always"], "mark": {"dev.purepoint/person-only": {
    "app": "Slack", "rule": {"what": "send", "app": "com.tinyspeck.slackmacgap", "app_name": "Slack"}}}}
PLAN = {"says": ["Replace the page?"], "offers": ["once"], "mark": {"dev.purepoint/person-only": {
    "app": "App Store Connect", "plan": [f"Line {n}" for n in range(1, 31)]}}}
ASKS = "card-test__only_the_person"


def straight(what, command):
    """Calls `look` of the MCP server `command` with nothing of PurePoint between."""
    lines = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {},
              "clientInfo": {"name": "trial", "version": "1"}}},
             {"jsonrpc": "2.0", "method": "notifications/initialized"},
             {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "look", "arguments": {}}}]
    began = time.time()
    server = subprocess.Popen([str(one) for one in command], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    server.stdin.write("".join(json.dumps(one) + "\n" for one in lines))
    server.stdin.flush()
    threading.Timer(35, server.kill).start()
    said = next((line for line in server.stdout if '"id":2' in line.replace(" ", "")), "NO ANSWER")
    server.kill()
    print(f"{what}, after {time.time() - began:.1f} s: {said[:500]}", flush=True)


def add_card_test():
    # The question is in the fixture, but not in its list, so an agent isn't offered it.
    listed = (REPO / "crates/pu-engine/tests/fixtures/fake_mcp.py").read_text().replace('tool("ask"),', 'tool("ask"), tool("only_the_person"),', 1)
    assert listed.count('tool("only_the_person")') == 1
    CARD_TEST.write_text(listed)
    print(run(PU, "tool", "add", "card-test", "--", "/usr/bin/python3", "-u",
              CARD_TEST, "--speaks", "new", "--computer", "--log", ASKED))


def before():
    """An entry from v0.21, as someone has who used thirdhand with it."""
    old = OLD / "Contents/MacOS/pu"
    print(run(old, "daemon", "start"))
    subprocess.run(["git", "init", "-q"], cwd=PROJECT, check=True)
    subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "start"], cwd=PROJECT, check=True)
    print(run(old, "init"))
    write_role("old", computer=False)
    print(run(old, "role", "approve", "old", "--yes"))
    print(run(old, "tool", "add", "thirdhand", "--bound", "true", "--", THIRDHAND / "thirdhand.app/Contents/MacOS/thirdhand", "mcp"))
    straight("thirdhand itself", [THIRDHAND / "thirdhand.app/Contents/MacOS/thirdhand", "mcp"])
    print(run(old, "tool", "list"))
    print(run(old, "daemon", "stop"))
    time.sleep(2)
    print("the log of v0.21:", oct(LOG.stat().st_mode), LOG.stat().st_size)
    with LOG.open("a") as log:
        log.write(MARK + "\n")


def start():
    global agent
    subprocess.run(["open", "-a", APP], check=True)
    until(lambda: "daemon_version" in run(PU, "health", "--json", ok=False), 60)
    print(run(PU, "health", "--json"))
    print(run("ps", "-axo", "pid,ppid,command", ok=False).split("PurePoint.app", 1)[-1][:200])
    check("a role approved in v0.21 stays approved", role("old")["approved"])
    log = LOG.read_text()
    check("the log of v0.21 is emptied", MARK not in log, log[:300])
    check("only its owner can read the log", LOG.stat().st_mode & 0o077 == 0, oct(LOG.stat().st_mode))
    node = subprocess.check_output(["which", "node"], text=True).strip()
    (PROJECT / ".pu/config.yaml").write_text(
        f'agents:\n  codex:\n    name: Codex\n    command: "{node} {HERE}/codex.mjs"\n    driver: codex\n    mode: chat\n')
    settings()
    # The first if thirdhand can't be held to a level, the second if it can.
    rows = ("id=computer-use-as-it-is", "id=computer-use-ask")
    until(lambda: any(not there(one).startswith("not there") for one in rows))
    shown = [there(one) for one in rows]
    print(shown, level())
    check("thirdhand from v0.21 stays on", any("[selected]" in one for one in shown), str(shown))
    check("nothing offers a restart", there("id=service-attached").startswith("not there"))
    print(level())
    close()
    spawned = run(PU, "spawn", "--root", "--agent", "codex", "--chat", "--json")
    print(spawned)
    said = json.loads(spawned)
    agent = said.get("agent_id") or said["agent"]["id"]
    drive("wait", "id=workspaceNameLabel", "30")
    drive("click", "id=workspaceNameLabel")
    time.sleep(3)
    print(run(DRIVE, ID, "tree", ok=False))


def carried_over():
    try:
        said = ask("thirdhand__look", {})(60)
        print(said[:600])
        check("and works for agents as before", '"isError": true' not in said and '"code"' not in said, said)
    finally:
        print(CALLS.read_text()[-3000:])
        print(run(PU, "tool", "remove", "thirdhand"))


def first_look():
    add_card_test()
    settings()
    drive("wait", "id=computer-use-ask", "30")
    shown = there("id=computer-use-ask")
    check("Settings says Ask me first", "Ask me first" in shown and "[selected]" in shown, shown)
    check("the app is known to be PurePoint", there("id=app-proof-failure").startswith("not there"), there("id=app-proof-failure"))
    check("the service was started by the app", there("id=service-attached").startswith("not there"))
    close()


def levels():
    settings()
    drive("press", "id=computer-use-off")
    until(lambda: "[selected]" in there("id=computer-use-off"))
    check("Off is taken", there("id=computer-use-failure").startswith("not there"), there("id=computer-use-failure"))
    print(level())
    drive("press", "id=computer-use-ask")
    until(lambda: "[selected]" in there("id=computer-use-ask"))
    print(level())
    close()


def always():
    answer = ask(ASKS, SEND)
    drive("wait", "Hello", "30")
    picture("card")
    print(run(DRIVE, ID, "tree", ok=False))
    drive("press", "AXButton:Always")
    said = answer()
    check("the yes reaches the tool", "always" in said, said)
    settings()
    drive("wait", "Slack")
    print(level())
    picture("rule")
    drive("press", "AXButton:Remove")
    until(lambda: "Rules:" not in level())
    check("the rule is gone", True)
    close()


def plan():
    answer = ask(ASKS, PLAN)
    drive("wait", "=30., Line 30", "30")
    check("Allow once waits for the end of the plan", drive("enabled", "AXButton:=Allow once") == "false")
    check("Don't allow doesn't", drive("enabled", "AXButton:Don") == "true")
    drive("wheel", "=5., Line 5", "-60")
    until(lambda: drive("enabled", "AXButton:=Allow once") == "true", 10)
    drive("press", "AXButton:=Allow once")
    said = answer()
    check("the plan is allowed", "once" in said, said)


def less():
    answer = ask(ASKS, PLAN)
    drive("wait", "=30., Line 30", "30")
    settings()
    drive("press", "id=computer-use-off")
    said = answer()
    check("choosing less stops it", "limited what agents may do" in said, said)
    before = calls()[-1]["offered"]
    said = ask(ASKS, SEND)()
    # At Off the agent doesn't have it at all.
    check("Off: the agent has the tool no more", before and '"offered": false' in said and "Unknown tool" in said, said)
    drive("press", "id=computer-use-ask")
    until(lambda: "[selected]" in there("id=computer-use-ask"))
    close()
    check("the card is gone", there("=30., Line 30").startswith("not there"))


def never_ask():
    settings()
    drive("press", "id=computer-use-never-ask")
    drive("press", "AXButton:=Never Ask Me")
    drive("wait", "id=computer-use-never-ask-since")
    print(level())
    close()
    said = ask(ASKS, SEND)()
    check("Never ask me: a yes without a card", "once" in said or "always" in said or "job" in said, said)
    drive("wait", "Never asks")


def never_rule():
    settings()
    drive("press", "id=computer-rule-add")
    drive("wait", "id=computer-rule-save")
    picture("rule-sheet")
    print(run(DRIVE, ID, "tree", ok=False))
    drive("press", "AXRadioButton:Never")
    drive("press", "id=computer-rule-save")
    drive("gone", "id=computer-rule-save")
    print(level())
    said = ask(ASKS, SEND)()
    check("a Never holds", "A rule here says never to that" in said, said)
    drive("press", "AXButton:Remove")
    until(lambda: "Rules:" not in level())
    close()


def again():
    settings()
    drive("press", "id=computer-use-never-ask")
    drive("gone", "id=computer-use-never-ask-since")
    close()
    answer = ask(ASKS, SEND)
    drive("wait", "Hello")
    drive("press", "AXButton:Don")
    said = answer()
    check("the card is back, and a no is a no", "and said no" in said, said)


def role(name):
    found = json.loads(run(PROVE, json.dumps({"type": "role_list", "project_root": str(PROJECT)})))
    return next(one for one in found["roles"] if one["name"] == name)


def write_role(name, computer=True):
    folder = PROJECT / ".pu/roles"
    folder.mkdir(exist_ok=True)
    (folder / f"{name}.yaml").write_text("description: For the trial\npermissions: [read]\n" + "computer:\n  level: ask\n" * computer)


def approve_in_settings(name):
    settings()
    drive("press", f"id=computer-role-look-{name}", "30")
    drive("wait", "id=computer-role-approve")
    picture("role")
    drive("press", "id=computer-role-approve")


def roles():
    write_role("one")
    check("a new role isn't approved", not role("one")["approved"])
    approve_in_settings("one")
    until(lambda: role("one")["approved"])
    check("the role is approved in the app", True)
    drive("gone", "id=computer-role-approve")
    close()


def trust():
    return json.loads(run(PROVE, '{"type": "computer_trust"}'))["trust"]


def refused(what, request):
    said = run(PROVE, json.dumps(request))
    print(said)
    last = json.loads(said.splitlines()[-1])
    ok = last.get("code") == "APP_ONLY" and bool((last.get("detail") or {}).get("unproven"))
    check(f"{what} from another program, with the right proof: " + ("refused" if SIGNED else "taken"), ok == SIGNED, said)


def asked():
    got = json.loads(run(PROVE, json.dumps({"type": "conversation_get", "agent_id": agent})))
    return next((one["id"] for one in (got.get("snapshot") or got)["requests"] if one["status"] == "pending"), None)


# What the daemon says to one that isn't the app.
NOT_THE_APP = "tell that it is the PurePoint app that asks"


def another_program():
    write_role("two")
    # Another question: one they said no to isn't asked again.
    answer = ask(ASKS, SEND | {"says": ["Send “Goodbye” in Slack?"]})
    wanted = until(asked)
    refused("An answer", {"type": "conversation_respond", "agent_id": agent, "request_id": wanted, "decision": {"option_id": "once"}})
    refused("A level", {"type": "computer_trust_set", "trust": "full"})
    refused("A role", {"type": "role_approve", "project_root": str(PROJECT), "name": "two", "digest": role("two")["digest"]})
    if SIGNED:
        check("nothing came of it", trust() == "ask" and not role("two")["approved"] and asked() == wanted)
        for command in (["computer", "full"], ["role", "approve", "two", "--yes"]):
            said = run(PU, *command, ok=False)
            check(f"pu {' '.join(command)} is refused", "can't be done in a terminal" in said and trust() == "ask" and not role("two")["approved"], said)
        drive("press", "AXButton:Don")
    print(answer())


def daemon():
    pid = json.loads(run(PU, "health", "--json"))["pid"]
    return pid, run("codesign", "-dv", f"+{pid}", ok=False)


def another_app():
    """The same app, but for its signature: made anew with none of the makers'."""
    write_role("three")
    before = daemon()
    print(before)
    subprocess.run(["pkill", "-9", "-x", "PurePoint"], check=True)
    subprocess.run(["codesign", "--force", "--sign", "-", APP], check=True)
    subprocess.run(["open", "-a", APP], check=True)
    until(lambda: "isn't running" not in run(DRIVE, ID, "tree", ok=False), 60)
    time.sleep(8)
    settings()
    after = daemon()
    if SIGNED:
        check("the daemon is still the signed one", "TeamIdentifier=M96WTV3CKX" in after[1], after[1])
        drive("wait", "id=app-proof-failure", "30")
        print(there("id=app-proof-failure"))
        drive("press", "id=computer-use-off")
        drive("wait", NOT_THE_APP, "30")
        check("a level from the copy without our signature is refused", trust() == "ask")
        # The words about the level can still stand there: the role's are one more.
        told = run(DRIVE, ID, "tree").count(NOT_THE_APP)
        approve_in_settings("three")
        until(lambda: run(DRIVE, ID, "tree").count(NOT_THE_APP) > told)
        check("a role from it is refused", not role("three")["approved"])
        picture("role-refused")
        drive("press", "AXButton:=Close")
        close()
        # It was started anew, with nothing open.
        drive("click", "id=workspaceNameLabel")
        ask(ASKS, SEND | {"says": ["Send “Later” in Slack?"]})
        wanted = until(asked)
        drive("wait", "Later", "30")
        drive("wait", "so the answer is no", "30")
        check("it offers no yes to a card", all(there(f"AXButton:{one}").startswith("not there") for one in ("Allow", "Always")))
        check("and the question still waits", asked() == wanted)
    else:
        drive("press", "id=computer-use-off")
        until(lambda: trust() == "off")


def clean_up():
    print(run(PU, "tool", "remove", "card-test"))


def in_applications():
    run(PU, "tool", "remove", "card-test")
    subprocess.run(["pkill", "-x", "thirdhand"], check=False)
    subprocess.run(["ditto", THIRDHAND / "thirdhand.app", "/Applications/thirdhand.app"], check=True)
    added = run(PU, "tool", "add", "thirdhand", "--", "/Applications/thirdhand.app/Contents/MacOS/thirdhand", "mcp", ok=False)
    print(added)
    said = ask("thirdhand__look", {})()
    print(said[:600])
    check("one of one's own in /Applications is refused", "it isn't signed as the one that was released" in added and '"offered": false' in said, added + said)
    settings()
    time.sleep(2)
    print(level())
    close()
    add_card_test()


def health():
    """Over the socket: `pu health` would start a daemon where none answers."""
    with socket.socket(socket.AF_UNIX) as line:
        line.settimeout(3)
        try:
            line.connect(str(pathlib.Path.home() / ".pu/daemon.sock"))
            line.sendall(b'{"type":"health"}\n')
            return json.loads(line.makefile().readline())
        except (OSError, ValueError):
            return {}


def runs(pid):
    return subprocess.run(["ps", "-p", str(pid)], capture_output=True).returncode == 0


def chat_of(one):
    got = json.loads(run(PROVE, json.dumps({"type": "conversation_get", "agent_id": one})))
    return got.get("snapshot") or got


def works():
    return CALLS.exists() and '"working"' in CALLS.read_text()


def old_one_runs():
    """v0.21.2 in /Applications, its daemon started apart from the app, and an agent that has called a tool."""
    global agent, was, busy
    subprocess.run(["rm", "-rf", APP], check=True)
    subprocess.run(["ditto", OLD, APP], check=True)
    subprocess.run(["ditto", THIRDHAND / "thirdhand.app", "/Applications/thirdhand.app"], check=True)
    # The thirdhand of today doesn't listen for the introduction yet.
    name = "dev.purepoint.trial.listen"
    plist = pathlib.Path.home() / f"Library/LaunchAgents/{name}.plist"
    plist.parent.mkdir(exist_ok=True)
    INTRODUCED.unlink(missing_ok=True)
    plist.write_bytes(plistlib.dumps({"Label": name, "ProgramArguments": [os.environ["LISTEN"]], "RunAtLoad": True,
        "MachServices": {"dev.purepoint.thirdhand.introduce": True}, "StandardOutPath": str(INTRODUCED)}))
    subprocess.run(["launchctl", "bootout", f"gui/{os.getuid()}/{name}"], capture_output=True)
    subprocess.run(["launchctl", "bootstrap", f"gui/{os.getuid()}", str(plist)], check=True)
    if CASE == "sparkle-app":
        subprocess.run(["open", "-a", APP], check=True)
        until(health, 60)
    else:
        print(run(PU, "daemon", "start"))
    subprocess.run(["git", "init", "-q"], cwd=PROJECT, check=True)
    subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "start"], cwd=PROJECT, check=True)
    print(run(PU, "init"))
    write_role("old", computer=False)
    print(run(PU, "role", "approve", "old", "--yes"))
    node = subprocess.check_output(["which", "node"], text=True).strip()
    (PROJECT / ".pu/config.yaml").write_text(
        f'agents:\n  codex:\n    name: Codex\n    command: "{node} {HERE}/codex.mjs"\n    driver: codex\n    mode: chat\n')
    print(run(PU, "tool", "add", "plain", "--", "/usr/bin/python3", "-u", REPO / "crates/pu-engine/tests/fixtures/fake_mcp.py", "--speaks", "new"))
    subprocess.run(["open", "-a", APP], check=True)
    time.sleep(8)
    said = json.loads(run(PU, "spawn", "--root", "--agent", "codex", "--chat", "--json"))
    agent = said.get("agent_id") or said["agent"]["id"]
    time.sleep(3)
    answer = ask("plain__echo", {"text": "before"})()
    print(answer[:300])
    check(f"under v{OLDV} the agent works", '"offered": true' in answer and '"isError": true' not in answer, answer)
    said = json.loads(run(PU, "spawn", "--root", "--agent", "codex", "--chat", "--json"))
    busy = said.get("agent_id") or said["agent"]["id"]
    run(PU, "send", busy, "WORK for long")
    until(works, 20)
    check("another agent is in the middle of its work", works())
    was = health()
    print(was)
    check(f"the daemon is v{OLDV}'s", was.get("daemon_version") == OLDV, str(was))


def opened_over_it():
    # Quits the app as a logout does. It found the daemon there, so that one stays.
    subprocess.run(["pkill", "-TERM", "-x", "PurePoint"], check=True)
    until(lambda: subprocess.run(["pgrep", "-x", "PurePoint"], capture_output=True).returncode != 0)
    time.sleep(2)
    check("v0.21.2's daemon still runs, with its agent", runs(was["pid"]) and health().get("pid") == was["pid"]
          and "codex.mjs" in run("ps", "-axo", "command"), str(health()))
    subprocess.run(["rm", "-rf", APP], check=True)
    subprocess.run(["ditto", pathlib.Path.home() / "built/PurePoint.app", APP], check=True)
    check("and also after its app was replaced", runs(was["pid"]) and health().get("pid") == was["pid"])
    began = time.time()
    subprocess.run(["open", "-a", APP], check=True)
    replaced(began, 60)


def replaced(began, seconds):
    seen, end = [], time.time() + seconds
    while time.time() < end and health().get("daemon_version") != "0.22.0":
        state = (health().get("pid"), runs(was["pid"]), subprocess.run(["pgrep", "-x", "PurePoint"], capture_output=True, text=True).stdout.split())
        if not seen or seen[-1][1:] != state:
            seen.append((round(time.time() - began, 1), *state))
        time.sleep(0.1)
    print("who answers, does the old one run, the app:", seen)
    print("exits on the lock:", LOG.read_text().count("already running"))
    until(lambda: health().get("daemon_version") == "0.22.0", 1)
    now = health()
    print(f"after {time.time() - began:.1f} s:", now)
    time.sleep(3)
    check("the old daemon is gone", now["pid"] != was["pid"] and not runs(was["pid"]))
    found = [line.split(None, 2) for line in run("ps", "-axo", "pid=,ppid=,command=").splitlines() if "/pu-engine" in line]
    print(found)
    # Each daemon has a guardian, which is the same program.
    engines = [one for one in found if " guardian " not in one[2]]
    guardians = [one for one in found if " guardian " in one[2]]
    check("one daemon runs, the new one", [one[0] for one in engines] == [str(now["pid"])], str(found))
    check("and one guardian, its own", len(guardians) == 1 and f"--daemon-pid {now['pid']}" in guardians[0][2], str(found))
    check("it is the signed one", "TeamIdentifier=M96WTV3CKX" in daemon()[1])
    settings()
    check("the app started it", there("id=service-attached").startswith("not there"))
    check("it takes the app for PurePoint", there("id=app-proof-failure").startswith("not there"))
    close()
    until(lambda: INTRODUCED.exists() and "introduced" in INTRODUCED.read_text(), 70)
    told = INTRODUCED.read_text()
    print(told)
    app = run("pgrep", "-x", "PurePoint").split()
    check("the app introduced the new daemon, and no other", all(line == f"introduced by {app[0]}: {now['pid']} version 1" for line in told.splitlines()), told)


def ends_with_its_app():
    """Whether a daemon that the app started is there after the app: once quit, once crashed."""
    for version, app in ((OLDV, OLD), ("0.22.0", OUT / "new.app")):
        if not app.exists():
            print(f"no {version} kept")
            continue
        for how, signal in (("quit", "-TERM"), ("crashed", "-KILL")):
            subprocess.run(["pkill", "-9", "-x", "PurePoint"])
            subprocess.run(["pkill", "-9", "-x", "pu-engine"])
            time.sleep(2)
            subprocess.run(["rm", "-rf", APP], check=True)
            subprocess.run(["ditto", app, APP], check=True)
            subprocess.run(["open", "-a", APP], check=True)
            now = until(health, 60)
            time.sleep(4)
            parent = run("ps", "-o", "ppid=", "-p", str(now["pid"])).strip()
            subprocess.run(["pkill", signal, "-x", "PurePoint"])
            time.sleep(6)
            print(f"AFTER THE APP {version} {how}: started by the app: {parent == '1' and 'no' or 'yes'}, the daemon still runs: {runs(now['pid'])}")


def older_app_too():
    """v0.21.2 opened over a daemon of v0.21.1 whose app was moved and deleted, as Sparkle does."""
    subprocess.run(["pkill", "-9", "-x", "PurePoint"])
    subprocess.run(["pkill", "-9", "-x", "pu-engine"])
    time.sleep(2)
    subprocess.run(["rm", "-rf", APP], check=True)
    subprocess.run(["ditto", OLD, APP], check=True)
    print(run(PU, "daemon", "start"))
    old = health()
    aside = OUT.parent / "aside.app"
    subprocess.run(["mv", APP, aside], check=True)
    subprocess.run(["ditto", pathlib.Path.home() / "built/PurePoint.app", APP], check=True)
    subprocess.run(["rm", "-rf", aside], check=True)
    print("v0.21.2 over", old["daemon_version"], "in", APP, run("defaults", "read", f"{APP}/Contents/Info", "CFBundleShortVersionString").strip())
    subprocess.run(["open", "-a", APP], check=True)
    time.sleep(40)
    now = health()
    print(f"EARLIER UPDATES: after 40 s {now.get('daemon_version')} answers, the old one still runs: {runs(old['pid'])}")


def ways_out():
    """What gets somebody out of it when the new app didn't replace the old daemon."""
    path = ctypes.create_string_buffer(4096)
    size = ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidpath(was["pid"], path, 4096)
    print("proc_pidpath of the old daemon:", size, path.value)
    print(run("ps", "-axo", "pid,ppid,command", ok=False).count("pu-engine"), run("lsof", "-p", str(was["pid"]), "-a", "-d", "txt", ok=False)[:600])
    if health().get("pid") != was["pid"]:
        return print("it was replaced")

    def anew(what, then):
        subprocess.run(["pkill", "-TERM", "-x", "PurePoint"])
        time.sleep(2)
        then()
        with open(OUT / f"app-{what}.txt", "w") as said:
            subprocess.Popen([f"{APP}/Contents/MacOS/PurePoint"], stdout=said, stderr=said, env=os.environ | {"NSUnbufferedIO": "YES"})
        end = time.time() + 25
        while time.time() < end and health().get("daemon_version") != "0.22.0":
            time.sleep(0.5)
        print(f"WAY OUT {what}: {health()}")
        print([line for line in (OUT / f"app-{what}.txt").read_text().splitlines() if "[Daemon]" in line][:12])
        return health().get("daemon_version") == "0.22.0"

    if not anew("quit-and-open", lambda: None):
        anew("pu-daemon-stop", lambda: print(run(PU, "daemon", "stop", ok=False)))


def by_sparkle():
    """From the feed that everybody has, through Sparkle's own windows."""
    print("the parent of the daemon:", run("ps", "-o", "ppid=,command=", "-p", str(was["pid"])))
    drive("press", "AXMenuItem:Check for Updates")
    drive("wait", "AXButton:=Install Update", "60")
    picture("found")
    print(run(DRIVE, ID, "tree", ok=False)[:3000])
    check("it offers 0.22.0", not there("0.22.0").startswith("not there"), there("0.22.0"))
    drive("press", "AXButton:=Install Update")
    drive("wait", "AXButton:=Install and Relaunch", "180")
    picture("ready")
    check("until then v0.21.2 runs on", health().get("pid") == was["pid"])
    began = time.time()
    drive("press", "AXButton:=Install and Relaunch")
    replaced(began, 120)
    said = run("defaults", "read", f"{APP}/Contents/Info", "CFBundleShortVersionString").strip()
    check("0.22.0 is in Applications", said == "0.22.0", said)
    check("macOS accepts it", "accepted" in run("spctl", "-a", "-vv", APP, ok=False))


def as_before():
    check("the role approved in v0.21.2 stays approved", role("old")["approved"])
    listed = run(PU, "status", "--json")
    check("the agent is in the list", agent in listed, listed)
    kept = json.dumps(json.loads(run(PROVE, json.dumps({"type": "conversation_get", "agent_id": agent}))))
    check("with its chat from before", "plain__echo" in kept, kept[:400])
    drive("wait", "id=workspaceNameLabel", "30")
    drive("click", "id=workspaceNameLabel")
    drive("wait", "plain__echo", "30")
    answer = ask("plain__echo", {"text": "after"})()
    print(answer[:300])
    check("and goes on: it answers and has its tools", '"offered": true' in answer and '"isError": true' not in answer, answer)
    global agent
    first, agent = agent, busy
    check("the one that worked is in the list", busy in listed, listed)
    print("it is now:", json.dumps(chat_of(busy))[:700])
    check("with what it was told", "WORK for long" in json.dumps(chat_of(busy)))
    answer = ask("plain__echo", {"text": "after"})()
    check("and it goes on when it is written to", '"offered": true' in answer and '"isError": true' not in answer, answer)
    agent = first
    settings()
    drive("press", "id=computer-use-ask")
    until(lambda: "[selected]" in there("id=computer-use-ask"))
    check("a level chosen in the app is taken", trust() == "ask")
    close()
    print(LOG.read_text()[-3000:])


PROJECT.mkdir()
if CASE in ("sparkle-app", "sparkle-cli"):
    step("1 v0.21.2-runs", old_one_runs)
    step("2 by-sparkle", by_sparkle)
    step("2b ways-out", ways_out)
    subprocess.run(["ditto", APP, OUT / "new.app"], check=True)
    step("3 as-before", as_before)
    step("4 ends-with-its-app", ends_with_its_app)
    step("5 older-app-too", older_app_too)
    subprocess.run(["rm", "-rf", OUT / "new.app"])
elif CASE == "takeover":
    step("1 v0.21.2-runs", old_one_runs)
    step("2 opened-over-it", opened_over_it)
    step("3 as-before", as_before)
else:
    step("0 before", before)
    step("0a start", start)
    if "agent" in globals():
        step("0b carried-over", carried_over)
        step("1 first-look", first_look)
        step("1b levels", levels)
        step("2 always", always)
        step("3 plan", plan)
        step("4 less", less)
        step("5 never-ask", never_ask)
        step("6 never-rule", never_rule)
        step("8 again", again)
        step("9a roles", roles)
        step("9b another-program", another_program)
        step("11 thirdhand-in-Applications", in_applications)
        run(PU, "tool", "remove", "thirdhand", ok=False)
        step("12 another-app", another_app)
        step("13 clean-up", clean_up)
print("\nFAILED: " + "; ".join(failed) if failed else "\nALL PASSED")
sys.exit(bool(failed))
