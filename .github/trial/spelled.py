import os, subprocess, sys
W = "engine::worktree_ops::tests::"
THREE = ["engine::read::tests::given_two_codex_processes_in_one_directory_should_bind_their_owned_rollouts",
         W + "given_a_child_spawn_is_registering_should_refuse_concurrent_parent_removal",
         W + "given_spawn_is_in_progress_should_remove_the_agent_it_registers"]
LINK = "mesh::link::tests::given_32_concurrent_splices_should_keep_the_hubs_status_within_c15"
at = os.path.join(os.environ["RUNNER_TEMP"], "t")
def env(name):
    e = {k: v for k, v in os.environ.items() if k.upper() != "PATH"}
    e[name] = os.environ["PATH"]
    return e
def run(form, tests, e):
    return subprocess.run([os.path.join(at, form + ".exe"), "--exact", *tests], env=e, capture_output=True, text=True, errors="replace")
def spelled():
    wrong = 0
    for name in ("Path", "PATH", "Path", "PATH"):
        e = env(name)
        out = subprocess.run([os.path.join(os.environ["SYSTEMROOT"], "System32", "cmd.exe"), "/d", "/c", "set path"], env=e, capture_output=True, text=True).stdout
        seen = [l.split("=")[0] for l in out.splitlines() if l.upper().startswith("PATH=")]
        wrong += seen != [name]
        for form in ("old", "new"):
            r = run(form, THREE, e)
            for l in r.stdout.splitlines():
                if l.startswith("test "): print("SPELLED", name, "seen", seen, form, l, flush=True)
    if wrong: sys.exit("the child did not see the spelling that was meant")
def alone():
    for form in ("old", "new"):
        red = 0
        for _ in range(20):
            r = run(form, [LINK], env("PATH"))
            if "1 passed" not in r.stdout: red += 1; print(r.stdout, r.stderr)
        print("ALONE", form, "red", red, "of 20", flush=True)
{"spelled": spelled, "alone": alone}[sys.argv[1]]()
