//! A daemon a test starts, however indirectly, dies with the test process
//! (MESH-ISSUE.74). A killed or timed-out test run once left about 214
//! auto-started daemons (and their guardians) running.
#![cfg(unix)]

use pu_engine::test_isolation;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn alive(pid: u32) -> bool {
    // A zombie is gone for this purpose: `ps` reports its state as Z.
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&output.stdout);
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

/// The guardians watching `daemon`.
fn guardians_of(daemon: u32) -> Vec<u32> {
    let output = Command::new("ps")
        .args(["-axo", "pid=,command="])
        .output()
        .unwrap();
    let needle = format!("guardian --daemon-pid {daemon} ");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Kills what a failing run would otherwise leave behind.
struct Reap(Vec<u32>);

impl Drop for Reap {
    fn drop(&mut self) {
        for pid in self.0.iter().filter(|&&pid| alive(pid)) {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

fn wait_until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what} within {limit:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn given_a_test_holder_killed_should_leave_no_daemon_it_auto_started() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("test.sock");
    let pid_file = Path::new(&format!("{}.pid", socket.display())).to_owned();
    let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
    assert!(
        engine.exists(),
        "{} is missing: run `cargo build -p pu-engine`",
        engine.display()
    );
    // `pu` refuses an engine its group can write, as a build under umask 0002
    // leaves it: run a copy with a mode of its own.
    let own_engine = home.path().join("pu-engine");
    std::fs::copy(&engine, &own_engine).unwrap();
    std::fs::set_permissions(&own_engine, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Stands in for a test process: it has `pu` auto-start a daemon (setsid,
    // so not its child), as a hook's `pu` does, then waits to be killed.
    let mut holder = test_isolation::program("sh", home.path())
        .args([
            "-c",
            r#"PU_DAEMON_PARENT_PID=$$ "$1" --socket "$2" daemon start >/dev/null 2>&1 || exit 1; exec sleep 600"#,
            "sh",
            env!("CARGO_BIN_EXE_pu"),
        ])
        .arg(&socket)
        .env("PU_ENGINE_PATH", &own_engine)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    wait_until(
        "the daemon wrote its pid file",
        Duration::from_secs(20),
        || pid_file.exists() || holder.try_wait().unwrap().is_some(),
    );
    assert!(
        holder.try_wait().unwrap().is_none(),
        "`pu daemon start` failed"
    );
    let daemon: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut reap = Reap(vec![daemon]);
    wait_until(
        "the daemon started its guardian",
        Duration::from_secs(10),
        || !guardians_of(daemon).is_empty(),
    );
    let guardians = guardians_of(daemon);
    reap.0.extend(&guardians);

    holder.kill().unwrap(); // SIGKILL: nothing in the holder runs on the way out.
    holder.wait().unwrap();

    // The daemon polls its parent every 2 s, then shuts down.
    wait_until("the daemon exited", Duration::from_secs(15), || {
        !alive(daemon)
    });
    wait_until("its guardian exited", Duration::from_secs(10), || {
        guardians.iter().all(|&pid| !alive(pid))
    });
}
