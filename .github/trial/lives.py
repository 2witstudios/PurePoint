import os, re, subprocess, sys
T = "callers::tests::given_a_registered_process_should_know_whether_it_still_runs"
at = os.path.join(os.environ["RUNNER_TEMP"], "t"); how, rounds = sys.argv[1], int(sys.argv[2])
env = {k: v for k, v in os.environ.items() if k.upper() != "PATH"}; env["PATH"] = os.environ["PATH"]
args = {"alone": ["--exact", T], "beside": ["callers::", "ipc_server::", "win_proc::", "own_tools::thirdhand", "engine_state::process_identity"]}[how]
count = {f: {"ran": 0, "red": 0} for f in ("main", "new")}; others = {}
for n in range(rounds):
    for f in ("main", "new") if n % 2 else ("new", "main"):
        r = subprocess.run([os.path.join(at, f + ".exe"), *args], env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
        out = r.stdout + r.stderr
        if f"test {T} ... " not in out: sys.exit(f"{f}: it did not run\n{out[-2000:]}")
        count[f]["ran"] += 1
        for name in re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M):
            if name == T: count[f]["red"] += 1
            else: others[(f, name)] = others.get((f, name), 0) + 1
            i = out.find(f"thread '{name}'"); print("LIVES RED", n, f, name, repr(out[i:i + 260]), flush=True)
print("LIVES COUNT", how, count, others, flush=True)
