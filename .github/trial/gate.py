import os, subprocess, sys
G = "gate::tests::given_a_check_that_ends_by_itself_should_kill_what_it_left_running"
at = os.path.join(os.environ["RUNNER_TEMP"], "t")
def run(form, *args):
    return subprocess.run([os.path.join(at, form + ".exe"), *args], capture_output=True, text=True, errors="replace")
how, forms = sys.argv[1], sys.argv[2].split(",")
if how == "alone":
    red = dict.fromkeys(forms, 0)
    for n in range(25):
        for f in forms if n % 2 else forms[::-1]:
            r = run(f, "--exact", G)
            if "1 passed" not in r.stdout:
                red[f] += 1
                print("WHY", f, [l for l in r.stdout.splitlines() if "left:" in l], flush=True)
    print("GATE ALONE red of 25:", red, flush=True)
else:
    for f in forms:
        r = run(f)
        print("GATE SUITE", f, [l for l in r.stdout.splitlines() if l.startswith("test " + G) or l.startswith("test result")], [l[:260] for l in r.stdout.splitlines() if "left:" in l and "fork" in l], flush=True)
