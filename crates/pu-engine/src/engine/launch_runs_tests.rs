use std::path::Path;
use std::time::Duration;

use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use super::*;
use crate::engine_state::RunStage;

struct Project {
    engine: Engine,
    root: String,
    _tmp: TempDir,
}

async fn project(limits: Option<Limits>) -> Project {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let home = tmp.path().join("home");
    let engine = Engine::new();
    if let Some(limits) = limits {
        let report = engine.init_engine_state_with(&home, limits).await.unwrap();
        assert!(report.is_empty(), "{report:?}");
    }
    let root = root.to_string_lossy().to_string();
    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    Project {
        engine,
        root,
        _tmp: tmp,
    }
}

fn spawn_command(root: &str, command: &str) -> Request {
    serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": command,
    }))
    .unwrap()
}

async fn report(
    engine: &Engine,
    root: &str,
    agent_id: &str,
) -> pu_core::protocol::AgentStatusReport {
    match engine
        .handle_request(Request::Status {
            project_root: root.into(),
            agent_id: Some(agent_id.into()),
        })
        .await
    {
        Response::AgentStatus(report) => report,
        other => panic!("expected AgentStatus, got {other:?}"),
    }
}

async fn wait_for_stage(state: &EngineState, run_id: &str, stage: RunStage) -> RunRecord {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let run = state.run(run_id).await.unwrap().unwrap();
            if run.stage == stage {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run_id} never became {stage}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn given_engine_state_should_record_a_spawn_as_a_running_run_until_it_exits() {
    let project = project(Some(Limits::default())).await;
    let spawned = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };

    let status = report(&project.engine, &project.root, &agent_id).await;
    let run_id = status.run.run_id.clone().expect("status names the run");
    assert!(run_id.starts_with("r-"), "{run_id}");
    assert_eq!(status.run.lifecycle.as_deref(), Some("running"));
    assert_eq!(
        status.run.lifetime_mechanism.as_deref(),
        Some(lifetime_mechanism())
    );
    assert_eq!(status.run.control_epoch, Some(0));
    assert_eq!(status.run.session_revision, Some(0));
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(
        json["run_id"],
        run_id.as_str(),
        "the C11 fields are flat: {json}"
    );

    let state = project.engine.engine_state().unwrap().clone();
    let run = state.run(&run_id).await.unwrap().unwrap();
    assert_eq!(run.stage, RunStage::Running);
    assert!(run.holds_reservation);
    assert_eq!(run.agent_id, agent_id);
    assert!(
        run.process_identity
            .is_some_and(|identity| identity.is_alive())
    );
    assert_eq!(state.live_runs().await.unwrap(), 1);

    let killed = project
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "kill", "project_root": project.root,
                "target": {"agent": agent_id},
            }))
            .unwrap(),
        )
        .await;
    assert!(matches!(killed, Response::KillResult { .. }), "{killed:?}");
    let exited = wait_for_stage(&state, &run_id, RunStage::Exited).await;
    assert!(
        !exited.holds_reservation,
        "an exit releases the reservation"
    );
    assert_eq!(state.live_runs().await.unwrap(), 0);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_engine_state_should_give_the_process_its_run_id() {
    let project = project(Some(Limits::default())).await;
    let spawned = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            "sh -c 'echo RUN=$PU_RUN_ID; exec cat'",
        ))
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let run_id = report(&project.engine, &project.root, &agent_id)
        .await
        .run
        .run_id
        .unwrap();
    let buffer = project
        .engine
        .get_attach_handles(&agent_id)
        .await
        .unwrap()
        .0;
    let marker = format!("RUN={run_id}");
    tokio::time::timeout(Duration::from_secs(20), async {
        while !String::from_utf8_lossy(&buffer.read_from(0).0).contains(&marker) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "no {marker} in {:?}",
            String::from_utf8_lossy(&buffer.read_from(0).0)
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn given_max_runs_live_should_refuse_a_spawn_with_capacity() {
    let project = project(Some(Limits {
        max_runs: 1,
        ..Limits::default()
    }))
    .await;
    let first = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    assert!(matches!(first, Response::SpawnResult { .. }), "{first:?}");

    let second = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    let Response::Error { code, .. } = &second else {
        panic!("{second:?}")
    };
    assert_eq!(code, crate::engine_state::codes::CAPACITY);
    let agents = pu_core::manifest::read_manifest(Path::new(&project.root))
        .unwrap()
        .all_agents()
        .len();
    assert_eq!(agents, 1, "nothing was launched for the refused spawn");
}

/// P0 gate A3: a `running` record that cannot be written (disk full) does
/// not leak the run's capacity: the process is killed, the run is recorded
/// `failed` with its pid, and the next spawn gets the slot.
#[tokio::test(flavor = "multi_thread")]
async fn given_mark_running_fails_should_record_the_run_failed_and_free_its_capacity() {
    let project = project(Some(Limits {
        max_runs: 1,
        ..Limits::default()
    }))
    .await;
    let state = project.engine.engine_state().unwrap().clone();
    state
        .faults
        .mark_running
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let first = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    assert!(matches!(first, Response::Error { .. }), "{first:?}");

    tokio::time::timeout(Duration::from_secs(10), async {
        while state.live_runs().await.unwrap() != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the failed run released its capacity");
    let (stage, status): (String, String) = state
        .call(|conn| {
            Ok(conn.query_row(
                "SELECT stage, exit_status FROM runs ORDER BY created_at DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(stage, "failed");
    assert!(
        status.contains("pid") && status.contains("killed"),
        "{status}"
    );

    let second = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    assert!(matches!(second, Response::SpawnResult { .. }), "{second:?}");
}

/// The same for one that is over at once, perhaps before it was identified.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_a_run_over_at_once_should_kill_what_it_left_too() {
    let project = project(Some(Limits::default())).await;
    for turn in 0..10 {
        let mark = Path::new(&project.root).join(format!("left-{turn}.pid"));
        let command = format!(
            "sh -c 'trap \"\" HUP TERM; sleep 120 & echo $! > {}'",
            mark.display()
        );
        let spawned = project
            .engine
            .handle_request(spawn_command(&project.root, &command))
            .await;
        let Response::SpawnResult { agent_id, .. } = spawned else {
            panic!("{spawned:?}")
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let run = report(&project.engine, &project.root, &agent_id).await.run;
                if run.lifecycle.as_deref() == Some("exited") {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the run exited");
        let left = std::fs::read_to_string(&mark).unwrap();
        let left: i32 = left.trim().parse().unwrap();
        // SAFETY: signal 0 only asks; the other ends a process this test made.
        let survived = unsafe { libc::kill(left, 0) } == 0 && !crate::os::is_zombie(left);
        if survived {
            unsafe { libc::kill(left, libc::SIGKILL) };
        }
        assert!(!survived, "what run {turn} left outlived it");
    }
}

/// P0 gate A2 (C14 Rev 2.2.6 for every run): a run whose root exits
/// normally while a backgrounded child lives has that child killed before
/// the run is recorded `exited` and its capacity released.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_a_run_exits_normally_should_kill_its_backgrounded_child_before_releasing_it() {
    let project = project(Some(Limits::default())).await;
    let mark = Path::new(&project.root).join("child.pid");
    let command = format!(
        "sh -c 'trap \"\" HUP TERM; sleep 120 & echo $! > {}; sleep 1; exit 0'",
        mark.display()
    );
    let spawned = project
        .engine
        .handle_request(spawn_command(&project.root, &command))
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let child: i32 = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(&mark)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the child started");
    let alive = |pid: i32| {
        crate::engine_state::ProcessIdentity::capture(pid as u32)
            .is_some_and(|identity| identity.is_alive())
            && crate::guardian::table::snapshot()
                .iter()
                .any(|entry| entry.pid == pid as u32 && !entry.zombie)
    };
    assert!(alive(child));
    let alive_when_exited = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let run = report(&project.engine, &project.root, &agent_id).await.run;
            if run.lifecycle.as_deref() == Some("exited") {
                return alive(child);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the run exited");
    let survived = alive(child);
    if survived {
        unsafe { libc::kill(child, libc::SIGKILL) };
    }
    assert!(
        !alive_when_exited,
        "the run was released while its child lived"
    );
    assert!(!survived, "the backgrounded child outlived its run");
}

#[tokio::test(flavor = "multi_thread")]
async fn given_guardian_down_should_refuse_a_spawn_and_launch_nothing() {
    let project = project(Some(Limits::default())).await;
    project.engine.guardian.set_for_test(true, true);

    let refused = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    let Response::Error { code, .. } = &refused else {
        panic!("{refused:?}")
    };
    assert_eq!(code, crate::engine_state::codes::GUARDIAN_DOWN);
    let agents = pu_core::manifest::read_manifest(Path::new(&project.root))
        .unwrap()
        .all_agents()
        .len();
    assert_eq!(agents, 0, "nothing was launched while the guardian is down");

    project.engine.guardian.set_for_test(true, false);
    let accepted = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    assert!(
        matches!(accepted, Response::SpawnResult { .. }),
        "{accepted:?}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_a_guardian_that_keeps_dying_should_restart_it_once_then_refuse_launches() {
    let project = project(Some(Limits::default())).await;
    // A "guardian" that rejects its arguments and exits at once, twice.
    let starts = project._tmp.path().join("starts");
    let script = project._tmp.path().join("guardian.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho x >> {}\nexit 1\n", starts.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    project.engine.start_guardian(script).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !project.engine.guardian.is_down() {
        assert!(
            std::time::Instant::now() < deadline,
            "the guardian never went down"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Down for good only after the one restart also died.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(project.engine.guardian.is_down());
    let started = std::fs::read_to_string(&starts).unwrap().lines().count();
    assert_eq!(started, 2, "started once and restarted once");

    let refused = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    let Response::Error { code, .. } = &refused else {
        panic!("{refused:?}")
    };
    assert_eq!(code, crate::engine_state::codes::GUARDIAN_DOWN);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_no_engine_state_should_spawn_as_before_without_run_fields() {
    let project = project(None).await;
    let spawned = project
        .engine
        .handle_request(spawn_command(
            &project.root,
            crate::test_helpers::ECHO_COMMAND,
        ))
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let status = report(&project.engine, &project.root, &agent_id).await;
    assert_eq!(status.run, AgentRunState::default());
    let json = serde_json::to_value(&status).unwrap();
    for field in [
        "run_id",
        "control_epoch",
        "session_revision",
        "lifecycle",
        "lifetime_mechanism",
    ] {
        assert!(json.get(field).is_none(), "{field} in {json}");
    }
    // Left running, it keeps its output reader, and so this test, waiting.
    project.engine.kill_agents(&[agent_id]).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_restart_after_a_crash_should_kill_the_left_run_and_mark_it_interrupted() {
    use std::os::unix::process::CommandExt as _;

    let home = TempDir::new().unwrap();
    // A run a crashed daemon left running: its own session, like a PTY agent.
    let mut child = std::process::Command::new("sleep");
    child.arg("60");
    // SAFETY: setsid(2) is async-signal-safe.
    unsafe {
        child.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = child.spawn().unwrap();
    let identity = ProcessIdentity::capture(child.id()).unwrap();
    // Reap it when it dies, as init would for an orphan.
    let reaper = std::thread::spawn(move || child.wait());
    let run_id = {
        let before = EngineState::open(home.path(), "none", None, Limits::default()).unwrap();
        let LaunchAccepted::New { run_id, .. } = before
            .accept_launch(Launch {
                principal: "local".into(),
                op_id: None,
                kind: "spawn".into(),
                payload_digest: "d".into(),
                window_id: None,
                agent_id: "ag-left".into(),
                source_commit: None,
            })
            .await
            .unwrap()
        else {
            unreachable!()
        };
        before.mark_starting(&run_id).await.unwrap();
        before
            .mark_running(&run_id, identity.clone())
            .await
            .unwrap();
        run_id
    };

    let engine = Engine::new();
    let report = engine.init_engine_state(home.path()).await.unwrap();
    assert_eq!(report.interrupted, vec![run_id.clone()], "{report:?}");
    assert!(!identity.is_alive(), "the left process was killed first");
    reaper.join().unwrap().unwrap();
    let state = engine.engine_state().unwrap();
    let run = state.run(&run_id).await.unwrap().unwrap();
    assert_eq!(run.stage, RunStage::Interrupted);
    assert!(!run.holds_reservation);
    assert_eq!(
        engine.run_state("ag-left").lifecycle.as_deref(),
        Some("interrupted")
    );
}

/// Whether our child `pid` is still running: neither exited nor stopped.
#[cfg(unix)]
fn running(pid: u32) -> bool {
    let mut status = 0;
    // SAFETY: `status` outlives the call; WNOHANG never blocks.
    let changed = unsafe {
        libc::waitpid(
            pid as libc::pid_t,
            &mut status,
            libc::WNOHANG | libc::WUNTRACED,
        )
    };
    changed == 0
}

/// Regression (the session-kill bug): a run identified before its setsid
/// recorded the daemon's group and session, here the test runner's. Neither
/// the sweep nor reconcile may signal anything in the caller's group or
/// session: not a bystander there, and not the recorded root either.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_a_run_recorded_with_the_callers_group_and_session_should_signal_neither() {
    use crate::guardian::sweep;

    // Both inherit the test runner's process group and session.
    let mut root = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let mut bystander = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let identity = ProcessIdentity::capture(root.id()).unwrap();
    let ProcessIdentity::Unix {
        pid,
        start_time,
        pgid,
        sid,
        ..
    } = identity.clone()
    else {
        unreachable!()
    };
    let caller = sweep::own_ids();
    assert!(
        caller.contains(&pgid) && caller.contains(&sid),
        "{caller:?}"
    );

    // The sweep, as the daemon and the guardian run it.
    let tree = sweep::RunTree {
        root: Some((pid, start_time)),
        pgid: Some(pgid),
        sid: Some(sid),
        ..sweep::RunTree::new("r-callers")
    };
    let left = crate::guardian::kill_runs(&[tree], sweep::current_uid(), &caller);
    assert!(left.is_empty(), "the root is not a member: {left:?}");
    assert!(running(root.id()), "the sweep signalled the root");
    assert!(running(bystander.id()), "the sweep signalled a bystander");

    // Reconcile, on the next start, of a run recorded with that identity.
    let home = TempDir::new().unwrap();
    let run_id = {
        let before = EngineState::open(home.path(), "none", None, Limits::default()).unwrap();
        let LaunchAccepted::New { run_id, .. } = before
            .accept_launch(Launch {
                principal: "local".into(),
                op_id: None,
                kind: "spawn".into(),
                payload_digest: "d".into(),
                window_id: None,
                agent_id: "ag-callers".into(),
                source_commit: None,
            })
            .await
            .unwrap()
        else {
            unreachable!()
        };
        before.mark_starting(&run_id).await.unwrap();
        before.mark_running(&run_id, identity).await.unwrap();
        run_id
    };
    let engine = Engine::new();
    let report = engine.init_engine_state(home.path()).await.unwrap();
    assert!(running(root.id()), "reconcile signalled the root");
    assert!(running(bystander.id()), "reconcile signalled a bystander");
    let run = engine
        .engine_state()
        .unwrap()
        .run(&run_id)
        .await
        .unwrap()
        .unwrap();
    // Its recorded root is alive and was refused: the run stays unknown,
    // never confirmed gone.
    assert_eq!(run.stage, RunStage::Unknown, "{report:?}");
    assert!(
        report.unknown.iter().any(|(id, _)| *id == run_id),
        "{report:?}"
    );

    for child in [&mut root, &mut bystander] {
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn given_recover_run_should_release_unknown_runs_and_free_their_capacity() {
    let home = TempDir::new().unwrap();
    // A run a crashed daemon left starting, with no process recorded: where
    // the sweep cannot search for its marker (macOS) the restart leaves it
    // unknown, holding capacity.
    let run_id = {
        let before = EngineState::open(home.path(), "none", None, Limits::default()).unwrap();
        let LaunchAccepted::New { run_id, .. } = before
            .accept_launch(Launch {
                principal: "local".into(),
                op_id: None,
                kind: "spawn".into(),
                payload_digest: "d".into(),
                window_id: None,
                agent_id: "ag-left".into(),
                source_commit: None,
            })
            .await
            .unwrap()
        else {
            unreachable!()
        };
        before.mark_starting(&run_id).await.unwrap();
        run_id
    };
    let engine = Engine::new();
    let report = engine.init_engine_state(home.path()).await.unwrap();
    let left_unknown = report.unknown.iter().any(|(id, _)| *id == run_id);
    assert_eq!(left_unknown, cfg!(target_os = "macos"), "{report:?}");

    let recovered = engine
        .handle_request(Request::RecoverRun {
            agent_id: "ag-left".into(),
            mark_interrupted: true,
        })
        .await;
    let Response::RecoverRunResult { agent_id, runs } = recovered else {
        panic!("{recovered:?}")
    };
    assert_eq!(agent_id, "ag-left");
    assert_eq!(runs.len(), usize::from(left_unknown));
    assert!(
        runs.iter()
            .all(|run| run.lifecycle == "interrupted" && run.run_id == run_id)
    );
    let state = engine.engine_state().unwrap();
    let run = state.run(&run_id).await.unwrap().unwrap();
    assert_eq!(run.stage, RunStage::Interrupted);
    assert!(!run.holds_reservation);
    assert_eq!(state.live_runs().await.unwrap(), 0, "its capacity is free");

    // Nothing left to recover.
    let again = engine
        .handle_request(Request::RecoverRun {
            agent_id: "ag-left".into(),
            mark_interrupted: false,
        })
        .await;
    assert!(matches!(again, Response::RecoverRunResult { runs, .. } if runs.is_empty()));
}

#[test]
fn given_run_with_no_recorded_process_should_be_confirmed_only_where_its_marker_is_searchable() {
    let run = RunRecord {
        run_id: "r-x".into(),
        agent_id: "ag-x".into(),
        op_id: "o-x".into(),
        incarnation_id: "i-x".into(),
        stage: RunStage::Starting,
        source_commit: None,
        worktree_path: None,
        worktree_created_by_op: false,
        process_identity: None,
        lifetime_mechanism: "none".into(),
        holds_reservation: true,
        exit_status: None,
        created_at: 0,
        updated_at: 0,
    };
    // Linux searches environments for PU_RUN_ID and finds nothing; Windows'
    // job ended the run; macOS cannot search, so it cannot confirm.
    let confirmed = LocalSweeper.sweep(&run) == SweepOutcome::Confirmed;
    assert_eq!(confirmed, !cfg!(target_os = "macos"));
}

// --- Pristine worktree removal ---

fn git(dir: &Path, args: &[&str]) -> String {
    let output = pu_core::git_env::git()
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repository with one commit and a worktree at that commit.
fn repo_with_worktree() -> (TempDir, std::path::PathBuf, String) {
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let worktree = tmp.path().join("wt");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "pu/x",
            &worktree.to_string_lossy(),
        ],
    );
    (tmp, worktree, base)
}

#[test]
fn given_clean_worktree_at_its_base_should_remove_it() {
    let (_tmp, worktree, base) = repo_with_worktree();
    assert_eq!(
        remove_pristine_worktree(&worktree, Some(&base)),
        WorktreeOutcome::Removed
    );
    assert!(!worktree.exists());
}

#[test]
fn given_worktree_with_changes_or_commits_should_keep_it() {
    let (_tmp, worktree, base) = repo_with_worktree();
    std::fs::write(worktree.join("b.txt"), "b").unwrap();
    assert!(matches!(
        remove_pristine_worktree(&worktree, Some(&base)),
        WorktreeOutcome::Kept(why) if why.contains("uncommitted")
    ));
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "two"]);
    assert!(matches!(
        remove_pristine_worktree(&worktree, Some(&base)),
        WorktreeOutcome::Kept(why) if why.contains("commits beyond")
    ));
    assert!(matches!(
        remove_pristine_worktree(&worktree, None),
        WorktreeOutcome::Kept(why) if why.contains("not recorded")
    ));
    assert!(worktree.exists());
}

#[test]
fn given_worktree_that_was_never_created_should_count_as_removed() {
    let tmp = TempDir::new().unwrap();
    assert_eq!(
        remove_pristine_worktree(&tmp.path().join("never"), Some("abc")),
        WorktreeOutcome::Removed
    );
}

/// P0 gate C5: `cgroup` is recorded only once this incarnation's base
/// exists; a base that cannot be made records `tree-sweep`, the mechanism
/// its runs actually get.
#[cfg(unix)]
#[test]
fn given_a_cgroup_base_that_cannot_be_made_should_record_tree_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let (delegation, mechanism) =
        super::choose_lifetime(Some(dir.path().join("missing").join("own")), "i-test");
    assert!(delegation.is_none());
    assert_eq!(mechanism, "tree-sweep");
    let (delegation, mechanism) = super::choose_lifetime(None, "i-test");
    assert!(delegation.is_none());
    assert_eq!(mechanism, "tree-sweep");
    // Where a base can be made (Linux), it is recorded as `cgroup`.
    let (delegation, mechanism) = super::choose_lifetime(Some(dir.path().to_path_buf()), "i-test");
    assert_eq!(
        mechanism == crate::guardian::cgroup::MECHANISM,
        delegation.is_some()
    );
    if let Some(delegation) = delegation {
        assert!(delegation.base().is_dir());
    }
}
