"""What a phone may answer on this PC, with the published files (HAND-5.19). Part of join.py, whose names it uses.

This PC is a machine of a mesh. Another daemon on this hosted machine, "relay", with a home of its own, is the mesh's
admin: it let this PC in and the phone too. So nobody at this PC has said yet that either is theirs."""
import json, os, queue, shutil, subprocess, threading, time


def rows(j):
    WORK, APP, SAYS, PU, ENGINE = j["WORK"], j["APP"], j["SAYS"], j["PU"], j["ENGINE"]
    ok, until, reads, cards, asks, agent = j["ok"], j["until"], j["reads"], j["cards"], j["asks"], j["agent"]
    PHONE = j["BUILT"] / "phone.exe"
    pressed = lambda: j["PRESSED"].read_text().count("Go") if j["pressed"]() else 0

    # --- the other machine
    home = WORK / "relay"; (home / ".pu").mkdir(parents=True); (home / ".pu/agent-settings.yaml").write_text("meshPort: 0\n")
    engine = home / "pu-engine.exe"; shutil.copy(ENGINE, engine)
    env = os.environ | {"USERPROFILE": str(home), "HOME": str(home), "PU_MACHINE_KEY": "file", "PU_MESH_HOSTS": "127.0.0.1", "PU_MESH_DISCOVERY": "off", "PU_COMPUTER_NAME": "relay"}
    log = open(WORK / "relay.log", "w")
    j["left"].append(subprocess.Popen([engine, "--socket", home / ".pu/daemon.sock"], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log))
    def raw(program, request, env=None, may_fail=False):
        p = subprocess.run([str(program), "raw", json.dumps(request)], capture_output=True, text=True, encoding="utf8", errors="replace", env=env, timeout=60)
        said = json.loads(p.stdout) if p.stdout.strip() else {"type": "error", "message": p.stderr}
        assert may_fail or said["type"] != "error", (request, said); return said
    there = lambda request, **more: raw(SAYS, request, env, **more)
    here = lambda request, **more: raw(APP, request, **more)
    until("the other machine's daemon answers", lambda: there({"type": "health"}, may_fail=True)["type"] != "error")
    relay = there({"type": "mesh_create", "name": "trial"})["mesh"]["member_id"]
    listens = lambda ask: until("it listens", lambda: ask({"type": "mesh_status"})["listening"])[0]
    relay_at = listens(there)

    # --- this PC joins, by its app, and the phone joins there
    code = until("a code for this PC", lambda: there({"type": "mesh_invite", "for": "computer"}, may_fail=True).get("payload"))
    pc = here({"type": "mesh_join", "code": code})["joining"]["member_id"]; there({"type": "mesh_approve", "member": pc})
    until("this PC is in the mesh", lambda: here({"type": "mesh_status"}).get("mesh")); pc_at = listens(here)
    there({"type": "mesh_peer_add", "member": pc, "address": pc_at}); here({"type": "mesh_peer_add", "member": relay, "address": relay_at})
    invite = until("an invite for the phone", lambda: there({"type": "mesh_invite", "for": "device"}, may_fail=True).get("payload"))
    kept = WORK / "phone.json"
    joins = subprocess.Popen([PHONE, "enroll", kept, relay_at, "Pocket"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf8")
    joins.stdin.write(invite + "\n"); joins.stdin.flush()
    pending = json.loads(joins.stdout.readline()); assert pending["type"] == "join_pending", pending; phone = pending["member_id"]
    there({"type": "mesh_approve", "member": phone}); assert json.loads(joins.stdout.readline())["type"] == "join_approved"; joins.wait(30)
    version = there({"type": "mesh_policy_get"})["version"]; until("this PC knows the phone", lambda: here({"type": "mesh_policy_get"}, may_fail=True).get("version") == version)
    names = {phone: "Pocket", relay: "relay"}
    def list_here(): return [names[it] for it in here({"type": "mesh_status"}).get("known") or []]
    assert list_here() == [], list_here(); ok(f"the phone (Pocket, {phone[:10]}) and the other machine (relay) were let in there: this PC lists neither as confirmed")

    # --- the phone's connections
    def connects(address, computer):
        p = subprocess.Popen([PHONE, "serve", kept, address, computer], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf8", bufsize=1)
        j["left"].append(p); said = queue.Queue()
        threading.Thread(target=lambda: [said.put(line) for line in p.stdout], daemon=True).start()
        def ask(request, word=None):
            p.stdin.write(json.dumps({"request": request} | ({"until": word} if word else {})) + "\n"); p.stdin.flush()
            return json.loads(said.get(timeout=60))
        hello = json.loads(said.get(timeout=60)); assert hello["type"] == "device_hello" and hello["machine"] == computer and hello["member_id"] == phone, hello
        return ask, hello
    direct, hello = connects(pc_at, pc); print("the phone at this PC:", json.dumps(hello)); assert not hello.get("via_hub"), hello
    at_relay, _ = connects(relay_at, relay)
    def through(request, word=None): return at_relay({"type": "mesh_peer_call", "member": pc, "request": request}, word)

    # --- a question, and what the phone sees and says
    count = [1]
    def press():
        """The agent wants to press the button: thirdhand's question comes in the chat."""
        count[0] += 1; asks({"app": "one-button", "steps": [{"do": "click", "target": "Go"}]}, "act"); return until("its question is in the chat", cards, 60)
    def over(): return f"RAN {count[0]} " in reads()
    def sees(way, card):
        streamed = way({"type": "conversation_subscribe", "agent_id": agent}, card[0]["id"]); assert streamed["type"] != "error" and card[0]["id"] in json.dumps(streamed), streamed
        got = way({"type": "conversation_get", "agent_id": agent}); shown = [r for r in got["snapshot"]["requests"]]; assert shown == card, (got, card)
    def says(way, card, option): return way({"type": "conversation_respond", "agent_id": agent, "request_id": card[0]["id"], "decision": {"option_id": option}})
    def once(card): return next(o["id"] for o in card[0]["options"] if o["kind"] == "allow_once")
    def refused(way, card, *who):
        before = pressed()
        for option in [o["id"] for o in card[0]["options"] if o["id"] != "no"]:
            said = says(way, card, option); assert said.get("code") == "NOT_CONFIRMED" and all(w in said["message"] for w in who), (option, said)
        print("the refusal:", said["message"]); time.sleep(3); assert cards() == card and not over() and pressed() == before, "it counted"
    def no(way, card):
        before = pressed(); said = says(way, card, "no"); assert said["type"] != "error", said
        until("the agent hears the no", over, 60); assert f"RAN {count[0]} exit 1" in reads() and cards() == [] and pressed() == before, reads()[-900:]
    def yes(way, card):
        """It may ask more than once for one press: each is answered from the phone."""
        before, given = pressed(), []
        def answered():
            for one in cards():
                if one["id"] not in given: sees(way, [one]); said = says(way, [one], once([one])); assert said["type"] != "error", said; given.append(one["id"])
            return over()
        until("the press is over", answered, 90); assert f"RAN {count[0]} exit 0" in reads() and pressed() == before + 1, (pressed(), reads()[-900:])
        print("yeses from the phone:", len(given))
    def in_the_window(): assert not j["SHOWN"] and j["asked"]() == 1, (j["SHOWN"], j["asked"]())
    def confirm(*members):
        for it in members: here({"type": "mesh_confirm", "members": [it]})
    def not_mine(it): here({"type": "mesh_not_mine", "member": it})
    j["one_button"](); time.sleep(3)

    print("PHONE ROW 1: not confirmed on this PC", flush=True)
    card = press(); print(json.dumps(card, indent=1)); assert len(card) == 1 and card[0]["id"].startswith("person:"), card
    sees(direct, card); ok("1: the question reaches the phone, the same as in the chat here")
    told = direct({"type": "conversation_computer", "agent_id": agent}); assert "Confirm Pocket" in (told.get("confirm_first") or ""), told; ok("1: the phone is told to be confirmed first: " + told["confirm_first"])
    refused(direct, card, "Confirm Pocket"); ok("1: each of its yeses, and its “Never”, is refused with NOT_CONFIRMED, the question stays open, and nothing is done")
    assert here({"type": "mesh_status"}).get("tried") == [phone]; no(direct, card); ok("1: its “Don't allow” counts: the agent hears the no, and nothing is done")

    print("PHONE ROW 2: confirmed on this PC, from the app's place", flush=True)
    confirm(phone); assert list_here() == ["Pocket"], list_here(); told = direct({"type": "conversation_computer", "agent_id": agent}); assert not told.get("confirm_first"), told
    yes(direct, press()); ok("2: the phone's yes counts, and thirdhand pressed the button, once"); in_the_window(); ok("2: no question ever stood in thirdhand's own window")

    print("PHONE ROW 3: through another machine of the mesh", flush=True)
    card = press(); sees(through, card); ok("3: the question reaches the phone through the other machine")
    refused(through, card, "Confirm relay"); ok("3: with the phone confirmed and the other machine not, it is refused, and nothing is done"); no(through, card); ok("3: its “Don't allow” counts that way too")
    confirm(relay); assert sorted(list_here()) == ["Pocket", "relay"]; yes(through, press()); ok("3: with both confirmed its yes counts, and the button is pressed, once")
    not_mine(phone); assert list_here() == ["relay"]; card = press(); refused(through, card, "Confirm Pocket"); ok("3: with the other machine confirmed and the phone not, it is refused, and nothing is done")

    print("PHONE ROW 4: taken off the list again", flush=True)
    refused(direct, card, "Confirm Pocket"); ok("4: the phone, connected to this PC itself, is refused too, and nothing is done"); no(direct, card)
    not_mine(relay); assert list_here() == []; ok("4: the list is empty again")

    print("PHONE ROW 5: the mesh's hub passes the phone's own connection on", flush=True)
    there({"type": "mesh_hub_set", "member": relay, "addresses": [relay_at]}); until("this PC is linked to the hub", lambda: (here({"type": "mesh_status"}).get("hub") or {}).get("linked"), 60)
    by_hub, hello = connects(relay_at, pc); assert hello.get("via_hub") == relay, hello
    card = press(); refused(by_hub, card, "Confirm Pocket"); ok("5: not confirmed, it is refused that way too"); no(by_hub, card)
    confirm(phone); assert list_here() == ["Pocket"]; yes(by_hub, press()); ok("5: confirmed, its yes counts, though the hub isn't confirmed: it can't read or change what the phone says")
    in_the_window(); ok("no question ever stood in thirdhand's own window; what the trial's file said yes to there, once: " + j["HEADING"])
    print("the button was pressed", pressed(), "times, for", 3, "yeses to a press"); assert pressed() == 3
