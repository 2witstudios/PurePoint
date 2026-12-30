import os, subprocess, sys
G = "gate::tests::given_a_check_that_ends_by_itself_should_kill_what_it_left_running"
at = os.path.join(os.environ["RUNNER_TEMP"], "t")
how, turn, rounds = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
forms = ["main", "old", "new"]
count = {f: {"ran": 0, "output": 0, "outlived": 0, "other": 0} for f in forms}
for n in range(rounds):
    k = (n + turn) % 3
    for f in forms[k:] + forms[:k]:
        r = subprocess.run([os.path.join(at, f + ".exe"), *(["--exact", G] if how == "alone" else [])], capture_output=True, text=True, errors="replace")
        out = r.stdout + r.stderr
        c = count[f]
        if f"test {G} ... " not in out: sys.exit(f"{f}: the test did not run\n{out[-2000:]}")
        c["ran"] += 1
        if f"test {G} ... ok" not in out:
            # Its own panic: the head line names the test and the line of gate.rs.
            i = out.find(f"thread '{G}'"); why = out[i:i + 700] if i >= 0 else out[-700:]
            kind = "outlived" if "outlived" in why.split("failures:")[0] else "output" if "forked process" in why else "other"
            c[kind] += 1
            print("GATE WHY", how, n, f, kind, repr(why), flush=True)
        if how == "suite":
            print("GATE SUITE", n, f, [l for l in out.splitlines() if l.startswith("test result")], flush=True)
print("GATE COUNT", how, "turn", turn, count, flush=True)
