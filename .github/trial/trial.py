"""#815's steps in the app at /Applications/PurePoint.app, on a hosted Mac that is thrown away.

trial.py <driver> <build folder of thirdhand>. Prints each check, and fails if one did.
"""

import json
import os
import pathlib
import subprocess
import sys
import time

assert os.environ["RUNNER_ENVIRONMENT"] == "github-hosted"
DRIVE, THIRDHAND = sys.argv[1], pathlib.Path(sys.argv[2])
APP = "/Applications/PurePoint.app"
ID = "com.2witstudios.PurePoint"
PU = f"{APP}/Contents/MacOS/pu"
HERE = pathlib.Path(__file__).parent
REPO = HERE.parent.parent
OUT = pathlib.Path("/tmp/trial")
CALLS, ASKED = OUT / "calls.ndjson", OUT / "card-test.log"
PROJECT = pathlib.Path.home() / "trial-project"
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
        drive("press", "AXMenuItem:Settings")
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


def start():
    global agent
    subprocess.run(["open", "-a", APP], check=True)
    until(lambda: "daemon_version" in run(PU, "health", "--json", ok=False), 60)
    print(run(PU, "health", "--json"))
    print(run("ps", "-axo", "pid,ppid,command", ok=False).split("PurePoint.app", 1)[-1][:200])
    subprocess.run(["git", "init", "-q"], cwd=PROJECT, check=True)
    subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "start"], cwd=PROJECT, check=True)
    print(run(PU, "init"))
    node = subprocess.check_output(["which", "node"], text=True).strip()
    (PROJECT / ".pu/config.yaml").write_text(
        f'agents:\n  codex:\n    name: Codex\n    command: "{node} {HERE}/codex.mjs"\n    driver: codex\n    mode: chat\n')
    print(run(PU, "tool", "add", "card-test", "--", "/usr/bin/python3", "-u",
              REPO / "crates/pu-engine/tests/fixtures/fake_mcp.py", "--speaks", "new", "--computer", "--log", ASKED))
    settings()
    drive("wait", "id=computer-use-ask", "30")
    shown = there("id=computer-use-ask")
    check("Settings says Ask me first", "Ask me first" in shown and "[selected]" in shown, shown)
    check("the app is known to be PurePoint", there("id=app-proof-failure").startswith("not there"), there("id=app-proof-failure"))
    check("the service was started by the app", there("id=service-attached").startswith("not there"))
    close()
    spawned = run(PU, "spawn", "--root", "--agent", "codex", "--chat", "--json")
    print(spawned)
    said = json.loads(spawned)
    agent = said.get("agent_id") or said["agent"]["id"]
    time.sleep(3)
    print(run(DRIVE, ID, "tree", ok=False))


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
    until(lambda: "slack" not in level().lower())
    check("the rule is gone", True)
    close()


def plan():
    answer = ask(ASKS, PLAN)
    drive("wait", "Line 30", "30")
    check("Allow once waits for the end of the plan", drive("enabled", "AXButton:=Allow once") == "false")
    check("Don't allow doesn't", drive("enabled", "AXButton:Don") == "true")
    drive("wheel", "Line 5", "-60")
    until(lambda: drive("enabled", "AXButton:=Allow once") == "true", 10)
    drive("press", "AXButton:=Allow once")
    said = answer()
    check("the plan is allowed", "once" in said, said)


def less():
    answer = ask(ASKS, PLAN)
    drive("wait", "Line 30", "30")
    settings()
    drive("press", "id=computer-use-off")
    said = answer()
    check("choosing less stops it", "Stopped: agents may do less" in said, said)
    said = ask(ASKS, SEND)()
    check("Off: the tool can't be called", '"isError": true' in said or "code" in said, said)
    drive("press", "id=computer-use-ask")
    until(lambda: "[selected]" in there("id=computer-use-ask"))
    close()
    check("the card is gone", there("Line 30").startswith("not there"))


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
    check("a Never holds", "rule" in said and "never" in said.lower(), said)
    drive("press", "AXButton:Remove")
    until(lambda: "never" not in level().lower().replace("never ask", ""))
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
    check("the card is back, and a no is a no", "decline" in said or "refus" in said.lower() or "said no" in said.lower(), said)


def clean_up():
    print(run(PU, "tool", "remove", "card-test"))


def old_thirdhand():
    print(run(PU, "tool", "add", "thirdhand", "--", THIRDHAND / "thirdhand.app/Contents/MacOS/thirdhand", "mcp"))
    settings()
    drive("wait", "id=computer-use-as-it-is", "30")
    print(level())
    picture("today-s-thirdhand")
    close()
    said = ask("thirdhand__look", {})()
    check("a thirdhand of today elsewhere works as before", '"isError": true' not in said and '"code"' not in said, said)
    print(said[:600])


def in_applications():
    run(PU, "tool", "remove", "thirdhand")
    subprocess.run(["pkill", "-x", "thirdhand"], check=False)
    subprocess.run(["ditto", THIRDHAND / "thirdhand.app", "/Applications/thirdhand.app"], check=True)
    print(run(PU, "tool", "add", "thirdhand", "--", "/Applications/thirdhand.app/Contents/MacOS/thirdhand", "mcp"))
    said = ask("thirdhand__look", {})()
    print(said[:600])
    check("one of one's own in /Applications is refused", '"isError": true' in said or '"code"' in said, said)
    settings()
    time.sleep(2)
    print(level())
    close()


PROJECT.mkdir()
step("1 start", start)
if "agent" in globals():
    step("1b levels", levels)
    step("2 always", always)
    step("3 plan", plan)
    step("4 less", less)
    step("5 never-ask", never_ask)
    step("6 never-rule", never_rule)
    step("8 again", again)
    step("10 clean-up", clean_up)
    step("11 thirdhand-elsewhere", old_thirdhand)
    step("12 thirdhand-in-Applications", in_applications)
print("\nFAILED: " + "; ".join(failed) if failed else "\nALL PASSED")
sys.exit(bool(failed))
