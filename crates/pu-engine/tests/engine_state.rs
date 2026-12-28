//! Durable runs across a daemon crash (MESH-STATE, C11 and C12), with the real
//! `pu-engine` binary: a run the killed daemon left behind is swept and
//! reported `interrupted` by the next daemon before it serves anything.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use pu_core::protocol::{AgentStatusReport, Request, Response};
use pu_engine::engine_state::ProcessIdentity;
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn engine(home: &Path, socket: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu-engine"),
        home,
    ));
    command
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(socket)
        // macOS: every run starts responsible for itself (C14 Rev 2.2.6).
        .env(pu_engine::run_responsibility::ENV, "all")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn send(socket: &Path, request: &Request) -> std::io::Result<Response> {
    let stream = pu_transport::connect(&Endpoint::for_socket(socket)?).await?;
    let (reader, mut writer) = stream.into_split();
    let line = serde_json::to_string(request)? + "\n";
    writer.write_all(line.as_bytes()).await?;
    let mut reply = String::new();
    BufReader::new(reader).read_line(&mut reply).await?;
    Ok(serde_json::from_str(&reply)?)
}

async fn wait_healthy(socket: &Path, process: &mut tokio::process::Child) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            assert!(
                process.try_wait().unwrap().is_none(),
                "daemon exited before serving"
            );
            if let Ok(Response::HealthReport { .. }) = send(socket, &Request::Health).await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon never answered health");
}

async fn status(socket: &Path, root: &str, agent_id: &str) -> AgentStatusReport {
    match send(
        socket,
        &Request::Status {
            project_root: root.into(),
            agent_id: Some(agent_id.into()),
        },
    )
    .await
    .unwrap()
    {
        Response::AgentStatus(report) => report,
        other => panic!("expected AgentStatus, got {other:?}"),
    }
}

/// A long-running agent command that ignores its input.
fn long_command() -> &'static str {
    if cfg!(windows) {
        "ping -n 120 127.0.0.1"
    } else {
        "sleep 120"
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_with_a_running_agent_should_sweep_it_and_report_interrupted() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();

    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": long_command(),
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let before = status(&socket, &root, &agent_id).await;
    let run_id = before
        .run
        .run_id
        .clone()
        .expect("the spawn is a durable run");
    assert_eq!(before.run.lifecycle.as_deref(), Some("running"));
    let pid = before.pid.expect("the agent has a process");
    let identity = ProcessIdentity::capture(pid).expect("the agent is running");

    // The daemon dies abruptly: no teardown, no exit records.
    first.start_kill().unwrap();
    first.wait().await.unwrap();

    let mut second = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut second).await;
    // Reconciliation ran before the socket was bound: the run is already
    // settled and its process is gone.
    assert!(!identity.is_alive(), "the left run's process was stopped");
    let after = status(&socket, &root, &agent_id).await;
    assert_eq!(after.run.run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(after.run.lifecycle.as_deref(), Some("interrupted"));
}

/// Read pids that the agent's command wrote, one per file, once all exist.
#[cfg(unix)]
async fn wait_for_pids(files: &[std::path::PathBuf]) -> Vec<u32> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let pids: Vec<Option<u32>> = files
                .iter()
                .map(|file| std::fs::read_to_string(file).ok()?.trim().parse().ok())
                .collect();
            if pids.iter().all(Option::is_some) {
                return pids.into_iter().flatten().collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the agent's command never reported its processes")
}

/// Running: not exited, and not a zombie waiting to be reaped (Linux lists
/// one in /proc; the sidecar proof's sidecar is this process's own child).
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    ProcessIdentity::capture(pid).is_some_and(|identity| identity.is_alive())
        && pu_engine::guardian::table::snapshot()
            .iter()
            .any(|entry| entry.pid == pid && !entry.zombie)
}

/// Start the real daemon, launch `script` as an agent, wait for the pids it
/// writes to `marks/<name>`, kill the daemon with SIGKILL, and require every
/// one of those processes (and the agent) gone within `budget`; then restart
/// the daemon and require the run `interrupted`. Returns the run's
/// `lifetime_mechanism`.
#[cfg(unix)]
async fn prove_tree_dies_with_the_daemon(
    script: impl Fn(&Path) -> String,
    names: &[&str],
    budget: Duration,
) -> Option<String> {
    let (mechanism, left) = kill_daemon_under_a_run(script, names, budget, true).await;
    assert!(
        left.is_empty(),
        "still alive after the daemon died: {left:?}"
    );
    mechanism
}

/// The body of [`prove_tree_dies_with_the_daemon`]; returns the processes
/// that outlived `budget` (already killed) instead of failing on them.
#[cfg(unix)]
async fn kill_daemon_under_a_run(
    script: impl Fn(&Path) -> String,
    names: &[&str],
    budget: Duration,
    check_restart: bool,
) -> (Option<String>, Vec<u32>) {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let marks = home.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let command = format!("sh -c {}", shell_quote(&script(&marks)));

    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": command,
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let report = status(&socket, &root, &agent_id).await;
    let mechanism = report.run.lifetime_mechanism.clone();
    eprintln!("run mechanism: {mechanism:?}");
    let files: Vec<_> = names.iter().map(|name| marks.join(name)).collect();
    let mut pids = wait_for_pids(&files).await;
    pids.push(report.pid.expect("the agent has a process"));
    assert!(
        pids.iter().all(|pid| alive(*pid)),
        "the tree is up: {pids:?}"
    );

    // The guardian has scanned the run at least once (every 100 ms on
    // macOS, 500 ms elsewhere): a process that escapes before a run's first
    // scan is the documented gap, not what this proves.
    tokio::time::sleep(Duration::from_millis(600)).await;
    first.start_kill().unwrap();
    first.wait().await.unwrap();
    let killed = std::time::Instant::now();

    // No daemon is running: only the guardian can stop these.
    while pids.iter().any(|pid| alive(*pid)) && killed.elapsed() < budget {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
    for pid in &left {
        let name = pids
            .iter()
            .position(|p| p == pid)
            .and_then(|i| names.get(i))
            .unwrap_or(&"agent");
        eprintln!("outlived the daemon: {name} ({pid})");
    }
    // Clean up before anything can fail so nothing is left behind.
    for pid in &left {
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
    }
    if left.is_empty() {
        eprintln!("tree gone {:?} after the daemon died", killed.elapsed());
    }
    if check_restart && left.is_empty() {
        // The next daemon settles the run before it serves anything.
        let mut second = engine(home.path(), &socket).spawn().unwrap();
        wait_healthy(&socket, &mut second).await;
        let after = status(&socket, &root, &agent_id).await;
        assert_eq!(after.run.lifecycle.as_deref(), Some("interrupted"));
    }
    (mechanism, left)
}

/// `setsid` for the proofs' scripts (macOS has no `setsid` command).
#[cfg(unix)]
const SETSID: &str = r#"perl -MPOSIX -e "POSIX::setsid(); exec @ARGV""#;

/// The processes every Unix proof starts.
#[cfg(unix)]
const STUBBORN_TREE: [&str; 4] = ["child", "stubborn", "cleared_in_tree", "setsid_in_tree"];

/// The agent's script for the proofs, each process writing its pid: a direct
/// child; a descendant that ignores HUP and TERM; a descendant that cleared
/// its environment but stayed in the tree; and a `setsid` descendant, ignoring
/// HUP and TERM, whose parent (ignoring them too) stays alive.
#[cfg(unix)]
fn stubborn_tree(marks: &Path) -> String {
    format!(
        "sleep 120 & echo $! > {child}; \
         (trap '' HUP TERM; sleep 120 & echo $! > {stubborn}; wait) & \
         env -i /bin/sh -c 'echo $$ > {cleared}; exec /bin/sleep 120' & \
         (trap '' HUP TERM; {SETSID} /bin/sh -c 'trap \"\" HUP TERM; echo $$ > {setsid}; exec /bin/sleep 120' & wait) & ",
        child = marks.join("child").display(),
        stubborn = marks.join("stubborn").display(),
        cleared = marks.join("cleared_in_tree").display(),
        setsid = marks.join("setsid_in_tree").display(),
    )
}

/// A grandchild in a session of its own whose parent exits at once, so it
/// is no longer in the agent's tree, session or process group. With `clear`
/// it also drops its environment, `PU_RUN_ID` included.
#[cfg(unix)]
fn detached(marks: &Path, name: &str, clear: bool) -> String {
    format!(
        "({SETSID} {env}/bin/sh -c 'trap \"\" HUP TERM; echo $$ > {file}; exec /bin/sleep 120' &) ; ",
        env = if clear { "env -i " } else { "" },
        file = marks.join(name).display(),
    )
}

/// C14 proof (tree-sweep): with no daemon left to clean up, the guardian
/// kills the run's whole tree within 3 s: a direct child, a descendant in
/// the run's session that ignores HUP and TERM, and a double-forked
/// descendant in a session of its own (Linux: found by the run's marker;
/// macOS: by naming the run's root responsible, with the daemon's
/// `macos_responsibility` set to `all`, which also finds one that cleared its
/// environment).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_should_have_the_guardian_kill_the_whole_run_tree() {
    let macos = cfg!(target_os = "macos");
    let mut names = STUBBORN_TREE.to_vec();
    names.push("detached");
    if macos {
        names.push("cleared");
    }
    prove_tree_dies_with_the_daemon(
        |marks| {
            let mut script = stubborn_tree(marks) + &detached(marks, "detached", false);
            if macos {
                script += &detached(marks, "cleared", true);
            }
            script + "sleep 120"
        },
        &names,
        Duration::from_secs(3),
    )
    .await;
}

/// C14 proof (Rev 2.2.5): the OpenCode sidecar is not a run and takes no
/// capacity, but it is daemon-owned under the same lifetime. A real sidecar,
/// recorded the way the daemon records it, and a child of it that ignores
/// HUP and TERM die within 3 s of the daemon, killed by the real guardian.
/// The stand-in daemon is a plain process: a sidecar starts only behind an
/// OpenCode chat, which this test cannot run. The sidecar's stdin stays open
/// (the test holds it), so only the guardian can end it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_should_have_the_guardian_kill_its_opencode_sidecar() {
    use pu_engine::engine_state::{EngineState, Limits};
    use pu_engine::opencode_sidecar::{SidecarLaunch, Sidecars};

    let home = TempDir::new().unwrap();
    let marks = home.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let worktree = home.path().join("worktree");
    std::fs::create_dir(&worktree).unwrap();
    let state = EngineState::open(home.path(), "tree-sweep", None, Limits::default()).unwrap();
    let sidecars = Sidecars::default();
    sidecars.record_in(state.clone());

    let child_mark = marks.join("sidecar_child");
    let script = format!(
        "(trap '' HUP TERM; sleep 120 & echo $! > {child}; wait) & \
         echo '{{\"url\":\"http://127.0.0.1:9\"}}'; trap '' HUP TERM; exec cat > /dev/null",
        child = child_mark.display(),
    );
    let launch = SidecarLaunch {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script, "opencode".into()],
        env: vec![("PATH".into(), std::env::var("PATH").unwrap_or_default())],
        env_remove: Vec::new(),
        disclaim: pu_engine::run_responsibility::local_runs_disclaim(),
    };
    let sidecar = sidecars.get(&worktree, &launch).await.unwrap();
    let sidecar_pid = sidecar.pid().unwrap();
    let owned = state.owned_processes().await.unwrap();
    assert_eq!(owned.len(), 1, "{owned:?}");
    assert_eq!(owned[0].1, "opencode_sidecar");
    let mut pids = wait_for_pids(&[child_mark]).await;
    pids.push(sidecar_pid);
    assert!(pids.iter().all(|pid| alive(*pid)), "{pids:?}");

    let mut daemon = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let args = pu_engine::guardian::Args {
        daemon_pid: daemon.id(),
        database: state.path().to_path_buf(),
        incarnation_id: state.incarnation().incarnation_id.clone(),
    };
    let mut guardian =
        test_isolation::program(env!("CARGO_BIN_EXE_pu-engine"), test_isolation::home())
            .args(args.to_command_line())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
    // The guardian reads the database as it starts and then every 500 ms.
    tokio::time::sleep(Duration::from_millis(700)).await;
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let killed = std::time::Instant::now();
    while pids.iter().any(|pid| alive(*pid)) && killed.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
    for pid in &left {
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
    }
    let _ = guardian.wait();
    assert!(left.is_empty(), "outlived the daemon: {left:?} of {pids:?}");
    eprintln!("sidecar gone {:?} after the daemon died", killed.elapsed());

    // A sidecar the daemon shuts down itself is no longer tracked.
    sidecar.shutdown().await;
    assert!(state.owned_processes().await.unwrap().is_empty());
}

/// P0 gate C4: a sidecar the daemon shuts down keeps its process record until
/// it is reaped or killed, so a daemon that dies mid-shutdown leaves the
/// record for the guardian and the next daemon. This sidecar ignores stdin
/// closing and TERM, so only the kill after the grace ends it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sidecar_shutting_down_should_keep_its_record_until_it_is_gone() {
    use pu_engine::engine_state::{EngineState, Limits};
    use pu_engine::opencode_sidecar::{SidecarLaunch, Sidecars};

    let home = TempDir::new().unwrap();
    let worktree = home.path().join("worktree");
    std::fs::create_dir(&worktree).unwrap();
    let state = EngineState::open(home.path(), "tree-sweep", None, Limits::default()).unwrap();
    let sidecars = Sidecars::default();
    sidecars.record_in(state.clone());
    let launch = SidecarLaunch {
        command: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "echo '{\"url\":\"http://127.0.0.1:9\"}'; trap '' HUP TERM; \
             while :; do sleep 1; done"
                .into(),
            "opencode".into(),
        ],
        env: vec![("PATH".into(), std::env::var("PATH").unwrap_or_default())],
        env_remove: Vec::new(),
        disclaim: pu_engine::run_responsibility::local_runs_disclaim(),
    };
    let sidecar = sidecars.get(&worktree, &launch).await.unwrap();
    let pid = sidecar.pid().unwrap();
    assert_eq!(state.owned_processes().await.unwrap().len(), 1);

    let stopping = tokio::spawn({
        let sidecar = sidecar.clone();
        async move { sidecar.shutdown().await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(alive(pid), "the sidecar outlives stdin closing");
    assert_eq!(
        state.owned_processes().await.unwrap().len(),
        1,
        "the record stays while the sidecar lives"
    );
    stopping.await.unwrap();
    assert!(!alive(pid), "shutdown killed the sidecar");
    assert!(state.owned_processes().await.unwrap().is_empty());
}

/// C14 Rev 2.2.6: chats and sidecars start through `pu-engine
/// responsible-exec`, which becomes the program in place (same pid) and
/// responsible for itself.
#[cfg(target_os = "macos")]
#[test]
fn given_responsible_exec_should_become_the_program_in_place_responsible_for_itself() {
    becomes_the_program(&["responsible-exec", "--"]);
    becomes_the_program(&["responsible-exec", "--or-nothing", "--"]);
}

#[cfg(target_os = "macos")]
fn becomes_the_program(how: &[&str]) {
    let mut child =
        test_isolation::program(env!("CARGO_BIN_EXE_pu-engine"), test_isolation::home())
            .args(how)
            .args(["sleep", "30"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
    let pid = child.id();
    // The trampoline starts the daemon binary first; wait for the exec.
    let started = std::time::Instant::now();
    let deadline = started + Duration::from_secs(5);
    let mut responsible = None;
    while std::time::Instant::now() < deadline {
        responsible = pu_engine::guardian::responsibility::responsible_for(pid);
        if responsible == Some(pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("responsible for itself after {:?}", started.elapsed());
    let running = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        running,
        "the program replaced the trampoline and kept running"
    );
    assert_eq!(responsible, Some(pid));
}

/// C14 proof (cgroup): in a delegated cgroup v2, the run's leaf takes
/// everything with it within 2 s, including a double-forked descendant that
/// cleared its environment. Skipped, by name, where no cgroup is delegated.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_delegated_cgroup_and_daemon_killed_should_kill_the_whole_run_leaf() {
    if pu_engine::guardian::cgroup::delegated().is_none() {
        eprintln!(
            "skipped given_delegated_cgroup_and_daemon_killed_should_kill_the_whole_run_leaf: \
             this process's cgroup is not delegated"
        );
        return;
    }
    let mechanism = prove_tree_dies_with_the_daemon(
        |marks| {
            stubborn_tree(marks)
                + &detached(marks, "detached", false)
                + &detached(marks, "cleared", true)
                + "sleep 120"
        },
        &[&STUBBORN_TREE[..], &["detached", "cleared"]].concat(),
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(mechanism.as_deref(), Some("cgroup"));
}

/// The daemon's cgroup base lasts as long as the daemon: with its last run
/// ended, another still starts. Once the daemon is killed, the guardian
/// removes the base. Skipped, by name, where no cgroup is delegated.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_the_last_run_ended_in_a_delegated_cgroup_should_start_another() {
    use pu_engine::guardian::cgroup;
    if cgroup::delegated().is_none() {
        eprintln!(
            "skipped given_the_last_run_ended_in_a_delegated_cgroup_should_start_another: \
             this process's cgroup is not delegated"
        );
        return;
    }
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let mut daemon = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut daemon).await;
    let init = Request::Init {
        project_root: root.clone(),
    };
    assert!(matches!(
        send(&socket, &init).await.unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": long_command(),
    }))
    .unwrap();
    let start = async || match send(&socket, &spawn).await.unwrap() {
        Response::SpawnResult { agent_id, .. } => status(&socket, &root, &agent_id).await,
        other => panic!("the run did not start: {other:?}"),
    };

    let first = start().await;
    assert_eq!(first.run.lifetime_mechanism.as_deref(), Some("cgroup"));
    let pid = first.pid.expect("the agent has a process");
    let Some(ProcessIdentity::Unix { cgroup: path, .. }) = ProcessIdentity::capture(pid) else {
        panic!("the agent is not running");
    };
    let leaf = cgroup::leaf_of(path.as_deref(), first.run.run_id.as_deref().unwrap())
        .expect("the run is in its leaf");
    let base = leaf.parent().unwrap().to_path_buf();

    // Its process is killed, not the agent, so that its status says when the
    // daemon has finished cleaning up after the run.
    // SAFETY: a signal to the agent this test started.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    tokio::time::timeout(Duration::from_secs(15), async {
        while status(&socket, &root, &first.id)
            .await
            .run
            .lifecycle
            .as_deref()
            == Some("running")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run never settled");
    assert!(!leaf.exists(), "the ended run's leaf is removed");
    assert!(base.is_dir(), "the live daemon's base stays");
    start().await;

    daemon.start_kill().unwrap();
    daemon.wait().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while base.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the guardian left its dead daemon's base behind");
}

/// The macOS gap (C14, Rev 2.2.4), measured, not gated: a descendant that
/// double-forks, calls `setsid` and whose parent exits at once. With
/// `macos_responsibility` off it can escape before the guardian's
/// fork-triggered rescan; with the run responsible for itself (here, `all`;
/// MESH-ISSUE.12, Rev 2.2.6) it should never escape. Reports the rate.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "reports the macOS double-fork escape rate; run with --ignored"]
async fn macos_fast_double_fork_escape_rate() {
    const TRIES: usize = 10;
    let mut escaped = 0;
    for _ in 0..TRIES {
        let (_, left) = kill_daemon_under_a_run(
            |marks| detached(marks, "detached", false) + "sleep 120",
            &["detached"],
            Duration::from_secs(3),
            false,
        )
        .await;
        escaped += usize::from(!left.is_empty());
    }
    eprintln!("macOS fast double-fork escapes: {escaped} of {TRIES}");
}

/// C14 Rev 2.2.6 (macOS, `macos_responsibility` = `all`): a run's root that
/// exits normally while a detached escapee lives. macOS then reports the
/// escapee responsible for itself, so the daemon sweeps the members it
/// learned while the root lived before it records the run exited: when the
/// run reads `exited` (its capacity released), the escapee is already gone.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_root_exits_normally_should_sweep_its_escapees_before_the_run_is_exited() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let marks = home.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let script = detached(&marks, "detached", false) + "sleep 2; exit 0";
    let command = format!("sh -c {}", shell_quote(&script));

    let mut daemon = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut daemon).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": command,
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let escapee = wait_for_pids(&[marks.join("detached")]).await[0];
    let before = status(&socket, &root, &agent_id).await;
    assert_eq!(before.run.lifecycle.as_deref(), Some("running"));
    assert!(alive(escapee), "the escapee is up while the root lives");

    let lifecycle = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let report = status(&socket, &root, &agent_id).await;
            if report.run.lifecycle.as_deref() != Some("running") {
                // Read before anything else can stop it.
                return (report.run.lifecycle, alive(escapee));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let survived = alive(escapee);
    if survived {
        unsafe { libc::kill(escapee as i32, libc::SIGKILL) };
    }
    let (lifecycle, alive_when_settled) = lifecycle.expect("the run never settled");
    assert_eq!(lifecycle.as_deref(), Some("exited"));
    assert!(
        !alive_when_settled,
        "the run was exited (capacity released) while its escapee lived"
    );
    assert!(!survived, "the escapee outlived its run");
}

#[cfg(unix)]
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// C14 proof on Windows: the agent's kill-on-close job dies with the daemon,
/// taking with it, within 2 s, a process the agent started and an orphaned
/// grandchild; the restarted daemon reports the run interrupted.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_should_have_the_job_kill_the_whole_run_tree() {
    use base64::Engine as _;

    fn encoded(script: &str) -> String {
        let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        base64::engine::general_purpose::STANDARD.encode(utf16)
    }
    /// Start a hidden `ping` that lasts two minutes and write its pid to `mark`.
    fn start_ping(mark: &Path) -> String {
        format!(
            "$p = Start-Process -FilePath ping -ArgumentList '-n','120','127.0.0.1' \
             -PassThru -WindowStyle Hidden; \
             Set-Content -Encoding ascii -Path '{}' -Value $p.Id; ",
            mark.display()
        )
    }

    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let child = home.path().join("child");
    let orphan = home.path().join("orphan");

    // A direct child, and a grandchild whose parent (a second PowerShell)
    // exits at once, so it is in no process tree the daemon could walk.
    let intermediate = encoded(&start_ping(&orphan));
    let script = format!(
        "{}Start-Process -FilePath powershell -WindowStyle Hidden -ArgumentList \
         '-NoProfile','-NonInteractive','-EncodedCommand','{intermediate}'; \
         Start-Sleep 120",
        start_ping(&child)
    );
    let command = format!(
        "powershell -NoProfile -NonInteractive -EncodedCommand {}",
        encoded(&script)
    );

    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": command,
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let report = status(&socket, &root, &agent_id).await;
    eprintln!("run mechanism: {:?}", report.run.lifetime_mechanism);
    let read = |mark: &Path| {
        std::fs::read_to_string(mark)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
    };
    let (child, orphan) = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let (Some(child), Some(orphan)) = (read(child.as_path()), read(orphan.as_path())) {
                return (child, orphan);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the agent's command never reported its processes");
    let pids = [report.pid.expect("the agent has a process"), child, orphan];
    let alive = |pid: u32| ProcessIdentity::capture(pid).is_some_and(|id| id.is_alive());
    assert!(
        pids.iter().all(|pid| alive(*pid)),
        "the tree is up: {pids:?}"
    );

    first.start_kill().unwrap();
    first.wait().await.unwrap();
    let killed = std::time::Instant::now();
    while pids.iter().any(|pid| alive(*pid)) && killed.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
    assert!(
        left.is_empty(),
        "still alive after the daemon died: {left:?}"
    );
    eprintln!("tree gone {:?} after the daemon died", killed.elapsed());

    // The next daemon settles the run before it serves anything.
    let mut second = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut second).await;
    let after = status(&socket, &root, &agent_id).await;
    assert_eq!(after.run.lifecycle.as_deref(), Some("interrupted"));
}
