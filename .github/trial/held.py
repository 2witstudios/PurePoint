"""Adds one test that says what the shipped check answers while somebody else still holds a handle to a process that ended."""
p = "crates/pu-engine/src/callers/tests.rs"; s = open(p, encoding="utf8").read()
s += '''
#[cfg(windows)]
#[test]
fn trial_held_elsewhere() {
    use std::os::windows::io::AsHandle as _;
    let callers = Arc::new(Callers::default());
    for _ in 0..20 {
        let run = waits();
        let registered = callers.register(run.pid(), &Principal::Local);
        let elsewhere = run.0.as_handle().try_clone_to_owned().unwrap();
        drop(run);
        let while_held = registered.lives();
        drop(elsewhere);
        println!("HELD {while_held} FREED {}", registered.lives());
    }
}
'''
open(p, "w", encoding="utf8", newline="\n").write(s)
