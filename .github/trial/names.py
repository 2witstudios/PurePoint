import os, re, subprocess, sys
at = os.path.join(os.environ["RUNNER_TEMP"], "t")
for n, f in enumerate(sys.argv[1].split(",")):
    # As gate.py did in 52801832917: its own environment and stdin, passed on.
    r = subprocess.run([os.path.join(at, f + ".exe")], capture_output=True, text=True, errors="replace")
    out = r.stdout + r.stderr
    print("SUITE", n, f, [l for l in out.splitlines() if l.startswith("test result")], flush=True)
    for name in re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M):
        i = out.find(f"thread '{name}'"); print("RED", n, f, name, repr(out[i:i + 600]) if i >= 0 else "", flush=True)
