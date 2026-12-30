import os, pathlib, re, subprocess, sys, tempfile, time
G = "gate::tests::given_a_check_that_ends_by_itself_should_kill_what_it_left_running"
at = os.path.join(os.environ["RUNNER_TEMP"], "t"); how, turns = sys.argv[1], sys.argv[2].split(",")
# The control: with nobody who ends it, the same command does leave the file.
d = pathlib.Path(tempfile.mkdtemp()); git = pathlib.Path(os.environ["ProgramFiles"]) / "Git/bin/bash.exe"
subprocess.run([git, "-c", "(sleep 2; touch outlived) & echo done; exit 0"], cwd=d, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(10); print("CONTROL the file is there without a kill:", (d / "outlived").exists(), flush=True)
count = {}
env = {k: v for k, v in os.environ.items() if k.upper() != "PATH"}; env["PATH"] = os.environ["PATH"]
for n, f in enumerate(turns):
    args = ["--exact", G, "--nocapture"] if how == "alone" else ["--show-output"]
    r = subprocess.run([os.path.join(at, f + ".exe"), *args], env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
    out = r.stdout + r.stderr; seen = re.search(r"SEEN \[.*", out)
    if not seen: sys.exit(f"{f}: the test noted nothing\n{out[-3000:]}")
    kind = "survived" if "SURVIVED [" in out else "output" if "ONLY THE OUTPUT [" in out else "green"
    count.setdefault(f, {}).setdefault(kind, 0); count[f][kind] += 1
    print("OUT", how, n, f, kind, seen[0][:500], [l for l in out.splitlines() if l.startswith("test result")], flush=True)
print("OUT COUNT", how, count, flush=True)
