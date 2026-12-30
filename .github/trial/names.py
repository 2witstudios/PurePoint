import os, re, subprocess, sys
at = os.path.join(os.environ["RUNNER_TEMP"], "t")
for n, f in enumerate(sys.argv[1].split(",")):
    # As cargo does: the name is PATH, or three tests fail that have nothing to do with this.
    env = {k: v for k, v in os.environ.items() if k.upper() != "PATH"}; env["PATH"] = os.environ["PATH"]
    r = subprocess.run([os.path.join(at, f + ".exe")], env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
    out = r.stdout + r.stderr
    print("SUITE", n, f, [l for l in out.splitlines() if l.startswith("test result")], flush=True)
    for name in re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M):
        i = out.find(f"thread '{name}'"); print("RED", n, f, name, repr(out[i:i + 600]) if i >= 0 else "", flush=True)
