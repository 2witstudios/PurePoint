use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::operations::{self, OpBegin, OpState};
use super::*;

fn open(home: &std::path::Path) -> EngineState {
    EngineState::open(home, "tree-sweep", None, Limits::default()).unwrap()
}

fn open_with(home: &std::path::Path, limits: Limits) -> EngineState {
    EngineState::open(home, "tree-sweep", None, limits).unwrap()
}

fn launch(agent: &str, op_id: Option<&str>, digest: &str) -> Launch {
    Launch {
        principal: "local".into(),
        op_id: op_id.map(str::to_string),
        kind: "spawn".into(),
        payload_digest: digest.into(),
        window_id: None,
        agent_id: agent.into(),
        source_commit: Some("abc123".into()),
    }
}

async fn new_run(state: &EngineState, agent: &str) -> String {
    match state.accept_launch(launch(agent, None, "d")).await.unwrap() {
        LaunchAccepted::New { run_id, .. } => run_id,
        other => panic!("expected a new run, got {other:?}"),
    }
}

fn is_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|rest| {
            rest.len() == 16
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        })
}

// --- C11: the database file, its placement and its schema ---

#[tokio::test]
async fn given_new_home_should_create_private_wal_database_with_current_schema() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let path = database_path(home.path());
    assert_eq!(state.path(), path);
    assert!(path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);
    }
    let (journal, synchronous, version) = state
        .call(|conn| {
            Ok((
                conn.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
                conn.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))?,
                conn.query_row("SELECT version FROM schema_version", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(journal, "wal");
    assert_eq!(synchronous, 2, "synchronous=FULL");
    assert_eq!(version, schema::CURRENT);
}

#[tokio::test]
async fn given_each_start_should_record_a_new_incarnation() {
    let home = tempfile::tempdir().unwrap();
    let first = open(home.path()).incarnation().clone();
    let second = open(home.path());
    assert!(
        is_id(&first.incarnation_id, "i"),
        "{}",
        first.incarnation_id
    );
    assert_ne!(first.incarnation_id, second.incarnation().incarnation_id);
    assert_eq!(second.incarnation().pid, std::process::id());
    let rows: Vec<(String, String)> = second
        .call(|conn| {
            let mut s = conn.prepare(
                "SELECT incarnation_id, lifetime_mechanism FROM incarnations ORDER BY started_at",
            )?;
            let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(_, mechanism)| mechanism == "tree-sweep"));
}

#[tokio::test]
async fn given_database_from_newer_daemon_should_refuse_it() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    state
        .call(|conn| Ok(conn.execute("UPDATE schema_version SET version = 99", [])?))
        .await
        .unwrap();
    drop(state);
    let error = EngineState::open(home.path(), "tree-sweep", None, Limits::default()).unwrap_err();
    assert!(
        matches!(error, StateError::NewerSchema { found: 99, .. }),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn given_database_path_is_a_symlink_should_refuse_it() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = home.path().join("elsewhere.db");
    std::fs::write(&elsewhere, b"").unwrap();
    let path = database_path(home.path());
    pu_core::private_fs::create_private_dir(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    let error = EngineState::open(home.path(), "tree-sweep", None, Limits::default()).unwrap_err();
    assert!(matches!(error, StateError::Io(_)), "{error}");
}

#[cfg(unix)]
#[test]
fn given_database_readable_by_others_should_refuse_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::tempdir().unwrap();
    drop(open(home.path()));
    let path = database_path(home.path());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let error = EngineState::open(home.path(), "tree-sweep", None, Limits::default()).unwrap_err();
    assert!(matches!(error, StateError::Io(_)), "{error}");
}

// --- C11: operations ---

#[tokio::test]
async fn given_repeated_launch_with_same_digest_should_return_receipt_without_new_run() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let first = state
        .accept_launch(launch("ag-1", Some("op-1"), "d1"))
        .await
        .unwrap();
    let LaunchAccepted::New { op_id, .. } = first else {
        panic!("{first:?}")
    };
    assert_eq!(op_id, "op-1");
    state
        .finish_operation(
            "local",
            "op-1",
            OpState::Completed,
            Some(json!({"agent": "ag-1"})),
        )
        .await
        .unwrap();

    let again = state
        .accept_launch(launch("ag-1", Some("op-1"), "d1"))
        .await
        .unwrap();
    let LaunchAccepted::Replay(receipt) = again else {
        panic!("{again:?}")
    };
    assert_eq!(receipt.state, OpState::Completed);
    assert_eq!(receipt.result, Some(json!({"agent": "ag-1"})));
    assert_eq!(state.live_runs().await.unwrap(), 1, "no second reservation");
}

#[tokio::test]
async fn given_repeated_op_id_with_different_digest_should_be_op_conflict() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    state
        .accept_launch(launch("ag-1", Some("op-1"), "d1"))
        .await
        .unwrap();
    let error = state
        .accept_launch(launch("ag-1", Some("op-1"), "d2"))
        .await
        .unwrap_err();
    assert!(matches!(error, StateError::OpConflict { .. }), "{error}");
    assert_eq!(error.code(), Some(codes::OP_CONFLICT));
}

#[tokio::test]
async fn given_local_launch_without_op_id_should_get_daemon_generated_one() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let accepted = state
        .accept_launch(launch("ag-1", None, "d"))
        .await
        .unwrap();
    let LaunchAccepted::New { op_id, run_id } = accepted else {
        panic!("{accepted:?}")
    };
    assert!(is_id(&op_id, "o"), "{op_id}");
    assert!(is_id(&run_id, "r"), "{run_id}");
    let op = state.operation("local", &op_id).await.unwrap().unwrap();
    assert_eq!(op.state, OpState::Accepted);
    assert_eq!(op.kind, "spawn");
}

#[test]
fn given_write_in_closed_or_unknown_window_should_be_rejected() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    state
        .call_blocking(|conn| {
            let window = operations::open_window(conn, "m-peer", 1_000, 500)?;
            // Open: accepted.
            let fresh = operations::begin(
                conn,
                "m-peer",
                Some("a"),
                "k",
                "d",
                Some(&window),
                1_200,
                10,
            )?;
            assert!(matches!(fresh, OpBegin::Fresh { .. }));
            // Another principal cannot use it.
            let other = operations::begin(
                conn,
                "m-other",
                Some("b"),
                "k",
                "d",
                Some(&window),
                1_200,
                10,
            );
            assert!(matches!(other, Err(StateError::WindowClosed { .. })));
            // Closed: rejected.
            let late = operations::begin(
                conn,
                "m-peer",
                Some("c"),
                "k",
                "d",
                Some(&window),
                1_500,
                10,
            );
            let late = late.unwrap_err();
            assert!(matches!(late, StateError::WindowClosed { .. }));
            assert_eq!(late.code(), Some(codes::OP_WINDOW_CLOSED));
            // Compacted away: still rejected.
            operations::compact(conn, 10_000)?;
            let gone = operations::begin(
                conn,
                "m-peer",
                Some("d"),
                "k",
                "d",
                Some(&window),
                1_200,
                10,
            );
            assert!(matches!(gone, Err(StateError::WindowClosed { .. })));
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn given_expired_receipts_should_compact_only_settled_ones_not_owning_capacity() {
    let home = tempfile::tempdir().unwrap();
    let limits = Limits {
        receipt_ttl: Duration::ZERO,
        ..Limits::default()
    };
    let state = open_with(home.path(), limits);
    // Settled, run released: evicted.
    state
        .accept_launch(launch("ag-1", Some("done"), "d"))
        .await
        .unwrap();
    let done_run = state
        .agent_control("ag-1")
        .await
        .unwrap()
        .unwrap()
        .run_id
        .unwrap();
    state.mark_failed(&done_run, "test").await.unwrap();
    state
        .finish_operation("local", "done", OpState::Failed, None)
        .await
        .unwrap();
    // Settled but its run still holds capacity: kept.
    state
        .accept_launch(launch("ag-2", Some("live"), "d"))
        .await
        .unwrap();
    state
        .finish_operation("local", "live", OpState::Completed, None)
        .await
        .unwrap();
    // Accepted and unknown: never evicted.
    state
        .accept_launch(launch("ag-3", Some("pending"), "d"))
        .await
        .unwrap();
    state
        .accept_launch(launch("ag-4", Some("unsure"), "d"))
        .await
        .unwrap();
    state
        .finish_operation("local", "unsure", OpState::Unknown, None)
        .await
        .unwrap();

    state.compact().await.unwrap();
    assert!(state.operation("local", "done").await.unwrap().is_none());
    for kept in ["live", "pending", "unsure"] {
        assert!(
            state.operation("local", kept).await.unwrap().is_some(),
            "{kept}"
        );
    }
}

// --- C12: launch steps, capacity and release ---

#[tokio::test]
async fn given_max_runs_live_should_refuse_with_capacity_and_record_nothing() {
    let home = tempfile::tempdir().unwrap();
    let state = open_with(
        home.path(),
        Limits {
            max_runs: 2,
            ..Limits::default()
        },
    );
    let first = new_run(&state, "ag-1").await;
    new_run(&state, "ag-2").await;
    let error = state
        .accept_launch(launch("ag-3", Some("op-3"), "d"))
        .await
        .unwrap_err();
    assert!(
        matches!(error, StateError::Capacity { live: 2, max: 2 }),
        "{error}"
    );
    assert_eq!(error.code(), Some(codes::CAPACITY));
    assert!(state.operation("local", "op-3").await.unwrap().is_none());
    assert!(state.agent_control("ag-3").await.unwrap().is_none());

    // An exit releases its reservation in the same transaction.
    state.mark_starting(&first).await.unwrap();
    let identity = ProcessIdentity::capture(std::process::id()).unwrap();
    state.mark_running(&first, identity).await.unwrap();
    state.mark_exited(&first, json!({"code": 0})).await.unwrap();
    assert_eq!(state.live_runs().await.unwrap(), 1);
    new_run(&state, "ag-3").await;
}

#[tokio::test]
async fn given_launch_steps_should_record_each_stage_and_mirror_lifecycle() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let run_id = new_run(&state, "ag-1").await;
    let control = state.agent_control("ag-1").await.unwrap().unwrap();
    assert_eq!(control.run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(control.lifecycle, "accepted");
    assert_eq!(control.controller_kind, "local");

    state.record_worktree(&run_id, "/tmp/wt").await.unwrap();
    state.mark_starting(&run_id).await.unwrap();
    let identity = ProcessIdentity::capture(std::process::id()).unwrap();
    let running = state.mark_running(&run_id, identity.clone()).await.unwrap();
    assert_eq!(running.stage, RunStage::Running);
    assert_eq!(running.process_identity, Some(identity));
    assert_eq!(running.worktree_path.as_deref(), Some("/tmp/wt"));
    assert!(running.worktree_created_by_op);
    assert!(running.holds_reservation);
    assert_eq!(running.incarnation_id, state.incarnation().incarnation_id);
    assert_eq!(running.lifetime_mechanism, "tree-sweep");
    assert_eq!(
        state
            .agent_control("ag-1")
            .await
            .unwrap()
            .unwrap()
            .lifecycle,
        "running"
    );

    let exited = state
        .mark_exited(&run_id, json!({"code": 3}))
        .await
        .unwrap();
    assert_eq!(exited.stage, RunStage::Exited);
    assert!(!exited.holds_reservation);
    assert_eq!(exited.exit_status, Some(json!({"code": 3})));
}

#[tokio::test]
async fn given_out_of_order_step_should_be_refused() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let run_id = new_run(&state, "ag-1").await;
    let identity = ProcessIdentity::capture(std::process::id()).unwrap();
    let error = state.mark_running(&run_id, identity).await.unwrap_err();
    assert!(
        matches!(
            error,
            StateError::Transition {
                from: RunStage::Accepted,
                to: RunStage::Running,
                ..
            }
        ),
        "{error}"
    );
    state.mark_starting(&run_id).await.unwrap();
    let error = state.record_worktree(&run_id, "/late").await.unwrap_err();
    assert!(matches!(error, StateError::UnknownRun(_)), "{error}");
    assert!(matches!(
        state.mark_starting("r-missing").await,
        Err(StateError::UnknownRun(_))
    ));
}

#[tokio::test]
async fn given_resume_should_create_a_new_run_and_point_control_at_it() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let first = new_run(&state, "ag-1").await;
    state.mark_failed(&first, "test").await.unwrap();
    let second = new_run(&state, "ag-1").await;
    assert_ne!(first, second);
    let control = state.agent_control("ag-1").await.unwrap().unwrap();
    assert_eq!(control.run_id.as_deref(), Some(second.as_str()));
    // A late update to the old run does not touch the agent's lifecycle.
    assert_eq!(control.lifecycle, "accepted");
}

// --- C12: restart reconciliation ---

#[derive(Default)]
struct FakeSweeper {
    alive: Mutex<Vec<String>>,
    dirty: Mutex<Vec<String>>,
    swept: Mutex<Vec<String>>,
}

impl RunSweeper for FakeSweeper {
    fn sweep(&self, run: &RunRecord) -> SweepOutcome {
        self.swept.lock().unwrap().push(run.run_id.clone());
        if self.alive.lock().unwrap().contains(&run.run_id) {
            SweepOutcome::Uncertain("still running".into())
        } else {
            SweepOutcome::Confirmed
        }
    }

    fn remove_worktree_if_pristine(&self, run: &RunRecord) -> WorktreeOutcome {
        if self.dirty.lock().unwrap().contains(&run.run_id) {
            WorktreeOutcome::Kept("has changes".into())
        } else {
            WorktreeOutcome::Removed
        }
    }
}

#[tokio::test]
async fn given_restart_should_reconcile_each_stage_per_c12() {
    let home = tempfile::tempdir().unwrap();
    let before = open_with(
        home.path(),
        Limits {
            max_runs: 5,
            ..Limits::default()
        },
    );
    let identity = ProcessIdentity::capture(std::process::id()).unwrap();
    // accepted, worktree clean -> failed, removed
    let clean = new_run(&before, "ag-clean").await;
    before.record_worktree(&clean, "/wt/clean").await.unwrap();
    // accepted, worktree with work -> failed, kept
    let dirty = new_run(&before, "ag-dirty").await;
    before.record_worktree(&dirty, "/wt/dirty").await.unwrap();
    // starting, gone -> interrupted
    let starting = new_run(&before, "ag-starting").await;
    before.mark_starting(&starting).await.unwrap();
    // running, gone -> interrupted
    let gone = new_run(&before, "ag-gone").await;
    before.mark_starting(&gone).await.unwrap();
    before.mark_running(&gone, identity.clone()).await.unwrap();
    // running, still alive -> unknown, keeps capacity
    let alive = new_run(&before, "ag-alive").await;
    before.mark_starting(&alive).await.unwrap();
    before.mark_running(&alive, identity).await.unwrap();
    drop(before);

    let after = open_with(
        home.path(),
        Limits {
            max_runs: 5,
            ..Limits::default()
        },
    );
    assert_eq!(after.live_runs().await.unwrap(), 5);
    // Capacity stays reserved until reconciliation releases it.
    let full = after
        .accept_launch(launch("ag-mine", None, "d"))
        .await
        .unwrap_err();
    assert!(matches!(full, StateError::Capacity { .. }), "{full}");

    let sweeper = Arc::new(FakeSweeper::default());
    sweeper.alive.lock().unwrap().push(alive.clone());
    sweeper.dirty.lock().unwrap().push(dirty.clone());
    let report = after.reconcile(sweeper.clone()).await.unwrap();

    // Runs created in the same millisecond come back in run-id order, and run
    // ids are random, so compare these as sets rather than by creation order.
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    assert_eq!(
        sorted(report.failed.clone()),
        sorted(vec![clean.clone(), dirty.clone()])
    );
    assert_eq!(
        sorted(report.interrupted.clone()),
        sorted(vec![starting.clone(), gone.clone()])
    );
    assert_eq!(report.unknown.len(), 1);
    assert_eq!(report.unknown[0].0, alive);
    assert_eq!(report.worktrees_removed, vec!["/wt/clean".to_string()]);
    assert_eq!(
        report.worktrees_kept,
        vec![("/wt/dirty".to_string(), "has changes".to_string())]
    );
    // Accepted runs are never swept: there is provably no process.
    let swept = sweeper.swept.lock().unwrap().clone();
    assert!(!swept.contains(&clean) && !swept.contains(&dirty));

    let failed = after.run(&clean).await.unwrap().unwrap();
    assert_eq!(failed.stage, RunStage::Failed);
    assert_eq!(
        failed.exit_status,
        Some(json!({"failed": reconcile::INTERRUPTED_BEFORE_LAUNCH}))
    );
    for id in [&starting, &gone] {
        let run = after.run(id).await.unwrap().unwrap();
        assert_eq!(run.stage, RunStage::Interrupted);
        assert!(!run.holds_reservation);
    }
    let unknown = after.run(&alive).await.unwrap().unwrap();
    assert_eq!(unknown.stage, RunStage::Unknown);
    assert!(
        unknown.holds_reservation,
        "an unknown run keeps its reservation"
    );
    assert_eq!(after.live_runs().await.unwrap(), 1);
    assert_eq!(
        after
            .agent_control("ag-alive")
            .await
            .unwrap()
            .unwrap()
            .lifecycle,
        "unknown"
    );

    // A second restart sweeps the unknown run again but never releases it.
    sweeper.alive.lock().unwrap().clear();
    let report = after.reconcile(sweeper.clone()).await.unwrap();
    assert!(report.failed.is_empty() && report.interrupted.is_empty());
    assert_eq!(report.unknown.len(), 1);
    assert_eq!(
        after.run(&alive).await.unwrap().unwrap().stage,
        RunStage::Unknown
    );

    // A recover without --mark-interrupted releases it only once the sweep
    // confirms it gone.
    sweeper.alive.lock().unwrap().push(alive.clone());
    let kept = after
        .recover("ag-alive", false, sweeper.clone())
        .await
        .unwrap();
    assert_eq!(
        kept,
        vec![(
            alive.clone(),
            SweepOutcome::Uncertain("still running".into()),
            false
        )]
    );
    assert_eq!(
        after.run(&alive).await.unwrap().unwrap().stage,
        RunStage::Unknown
    );
    assert_eq!(after.live_runs().await.unwrap(), 1);
    sweeper.alive.lock().unwrap().clear();

    // Only the explicit recover releases it, after a sweep.
    let outcomes = after
        .recover_mark_interrupted("ag-alive", sweeper.clone())
        .await
        .unwrap();
    assert_eq!(outcomes, vec![(alive.clone(), SweepOutcome::Confirmed)]);
    let released = after.run(&alive).await.unwrap().unwrap();
    assert_eq!(released.stage, RunStage::Interrupted);
    assert!(!released.holds_reservation);
    assert_eq!(after.live_runs().await.unwrap(), 0);
}

#[tokio::test]
async fn given_runs_of_current_incarnation_should_not_reconcile_them() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let run_id = new_run(&state, "ag-1").await;
    let report = state
        .reconcile(Arc::new(FakeSweeper::default()))
        .await
        .unwrap();
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(
        state.run(&run_id).await.unwrap().unwrap().stage,
        RunStage::Accepted
    );
}

// --- Process identity ---

#[test]
fn given_live_process_should_capture_identity_that_is_alive() {
    let identity = ProcessIdentity::capture(std::process::id()).expect("own identity");
    assert_eq!(identity.pid(), std::process::id());
    assert!(identity.is_alive());
}

#[test]
fn given_same_pid_with_other_start_time_should_not_be_alive() {
    let mut identity = ProcessIdentity::capture(std::process::id()).unwrap();
    match &mut identity {
        ProcessIdentity::Unix { start_time, .. } => *start_time += 1,
        ProcessIdentity::Windows { creation_time, .. } => *creation_time += 1,
    }
    assert!(!identity.is_alive(), "a pid match alone never counts");
}

#[test]
fn given_exited_child_should_not_be_alive() {
    #[cfg(unix)]
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
        .spawn()
        .unwrap();
    let identity = ProcessIdentity::capture(child.id()).expect("child identity");
    assert!(identity.is_alive());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!identity.is_alive());
}

#[test]
fn given_identity_json_should_match_c11_shape() {
    let unix = ProcessIdentity::Unix {
        pid: 7,
        start_time: 99,
        pgid: 7,
        sid: 1,
        cgroup: None,
    };
    assert_eq!(
        serde_json::to_value(&unix).unwrap(),
        json!({"pid": 7, "start_time": 99, "pgid": 7, "sid": 1})
    );
    let windows = ProcessIdentity::Windows {
        pid: 7,
        creation_time: 5,
    };
    assert_eq!(
        serde_json::to_value(&windows).unwrap(),
        json!({"pid": 7, "creation_time": 5})
    );
    for identity in [unix, windows] {
        let back: ProcessIdentity =
            serde_json::from_value(serde_json::to_value(&identity).unwrap()).unwrap();
        assert_eq!(back, identity);
    }
}

#[test]
fn given_new_id_should_be_prefix_and_16_base32() {
    for prefix in ["i", "r", "w"] {
        let id = new_id(prefix);
        assert!(is_id(&id, prefix), "{id}");
    }
    assert_ne!(new_id("r"), new_id("r"));
}

#[test]
fn given_c15_codes_should_be_the_contract_strings() {
    assert_eq!(
        [
            codes::CAPACITY,
            codes::OP_CONFLICT,
            codes::OP_WINDOW_CLOSED,
            codes::STALE_EPOCH,
            codes::STALE_RUN,
            codes::STALE_WRITER,
            codes::STALE_REVISION,
            codes::SEQ_GAP,
            codes::SEQ_CONFLICT,
            codes::GUARDIAN_DOWN,
        ],
        [
            "CAPACITY",
            "OP_CONFLICT",
            "OP_WINDOW_CLOSED",
            "STALE_EPOCH",
            "STALE_RUN",
            "STALE_WRITER",
            "STALE_REVISION",
            "SEQ_GAP",
            "SEQ_CONFLICT",
            "GUARDIAN_DOWN",
        ]
    );
}

#[tokio::test]
async fn given_takeover_should_durably_advance_epoch_and_revision() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    new_run(&state, "ag-1").await;
    let first = state
        .take_control("ag-1", "host", Some("m-peer"))
        .await
        .unwrap();
    assert_eq!((first.control_epoch, first.session_revision), (1, 1));
    assert_eq!(first.controller_kind, "host");
    assert_eq!(first.controller_id.as_deref(), Some("m-peer"));
    assert_eq!(
        first.lifecycle, "accepted",
        "a takeover leaves the run alone"
    );
    let second = state.take_control("ag-1", "local", None).await.unwrap();
    assert_eq!((second.control_epoch, second.session_revision), (2, 2));
    drop(state);
    let reopened = open(home.path());
    let control = reopened.agent_control("ag-1").await.unwrap().unwrap();
    assert_eq!(
        (control.control_epoch, control.controller_kind.as_str()),
        (2, "local")
    );
    // An agent with no run yet still gets a control row.
    let chat = reopened
        .take_control("ag-chat", "local", None)
        .await
        .unwrap();
    assert_eq!((chat.control_epoch, chat.run_id), (1, None));
}

/// C20 / P1 gate C5: a revocation fails only deliveries that have not
/// started writing. One already writing is left to settle with what it
/// typed, and one the fence reached first cannot start.
#[tokio::test]
async fn given_a_revocation_should_fence_only_deliveries_that_have_not_started() {
    let home = tempfile::tempdir().unwrap();
    let state = open(home.path());
    let peer = "peer:m-peer";
    let writing = state.begin_delivery(peer, "ag-1", "one").await.unwrap();
    let waiting = state.begin_delivery(peer, "ag-1", "two").await.unwrap();
    assert!(state.start_delivery(peer, &writing).await.unwrap());

    let fenced = state
        .fail_accepted_operations(
            peer,
            json!({ "outcome": "not_delivered", "code": "REVOKED" }),
        )
        .await
        .unwrap();
    assert_eq!(fenced, vec![waiting.clone()]);
    let op = state.operation(peer, &writing).await.unwrap().unwrap();
    assert_eq!(
        op.state,
        OpState::Accepted,
        "a delivery writing is not marked unwritten"
    );
    // The fenced one can no longer start.
    assert!(!state.start_delivery(peer, &waiting).await.unwrap());
    // The writing one settles with what it typed.
    state
        .finish_delivery(
            peer,
            &writing,
            OpState::Failed,
            json!({ "outcome": "partial", "written_bytes": 2, "reason": "REVOKED" }),
        )
        .await
        .unwrap();
    let op = state.operation(peer, &writing).await.unwrap().unwrap();
    assert_eq!(op.result.unwrap()["outcome"], "partial");
}

/// P0 gate A7 (C15 Rev 2.2.7): the capacity limits come from the daemon's
/// `daemonLimits` setting; an unset or zero value keeps the default.
#[test]
fn given_daemon_limits_in_settings_should_apply_them_over_the_defaults() {
    let settings: pu_core::config::GlobalAgentSettings = serde_json::from_value(
        json!({"daemonLimits": {"maxRuns": 3, "opWindowSecs": 60, "receiptTtlSecs": 0}}),
    )
    .unwrap();
    let limits = Limits::from_settings(&settings.daemon_limits);
    assert_eq!(limits.max_runs, 3);
    assert_eq!(limits.op_window, Duration::from_secs(60));
    assert_eq!(limits.receipt_ttl, Limits::default().receipt_ttl);
    assert_eq!(
        Limits::from_settings(&Default::default()),
        Limits::default()
    );
}

/// P0 gate C2: engine state is per daemon socket. A second daemon on another
/// socket in the same directory has its own database and never settles the
/// first one's runs; a second opener of the same state is refused.
#[tokio::test]
async fn given_two_daemons_on_different_sockets_should_never_touch_each_others_runs() {
    let dir = tempfile::tempdir().unwrap();
    let first_dir = state_dir_for_socket(&dir.path().join("daemon.sock"));
    let second_dir = state_dir_for_socket(&dir.path().join("dev.sock"));
    assert_ne!(first_dir, second_dir);

    let first = open(&first_dir);
    let run_id = new_run(&first, "ag-first").await;

    let second = open(&second_dir);
    let report = second
        .reconcile(Arc::new(FakeSweeper::default()))
        .await
        .unwrap();
    assert!(report.is_empty(), "{report:?}");
    assert!(second.run(&run_id).await.unwrap().is_none());
    assert_eq!(
        first.run(&run_id).await.unwrap().unwrap().stage,
        RunStage::Accepted,
        "the other daemon left this run alone"
    );

    let again = EngineState::open(&first_dir, "tree-sweep", None, Limits::default()).unwrap_err();
    assert!(matches!(again, StateError::Locked(_)), "{again}");
    drop(first);
    let reopened = open(&first_dir);
    assert!(reopened.run(&run_id).await.unwrap().is_some());
}

#[tokio::test]
async fn given_a_released_state_should_open_for_the_next_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let state = open(dir.path());
    // What a child has between fork and exec: the same open file.
    let _inherited = state.lock.0.try_clone().unwrap();

    state.release();

    open(dir.path());
}

/// P0 gate C3: a daemon start compacts expired receipts before it serves.
#[tokio::test]
async fn given_expired_receipts_should_compact_them_at_startup() {
    let home = tempfile::tempdir().unwrap();
    let limits = Limits {
        receipt_ttl: Duration::ZERO,
        ..Limits::default()
    };
    let state = open_with(home.path(), limits);
    state
        .accept_launch(launch("ag-1", Some("done"), "d"))
        .await
        .unwrap();
    let run_id = state
        .agent_control("ag-1")
        .await
        .unwrap()
        .unwrap()
        .run_id
        .unwrap();
    state.mark_failed(&run_id, "test").await.unwrap();
    state
        .finish_operation("local", "done", OpState::Failed, None)
        .await
        .unwrap();
    assert!(state.operation("local", "done").await.unwrap().is_some());
    drop(state);

    let restarted = open_with(home.path(), limits);
    assert!(
        restarted
            .operation("local", "done")
            .await
            .unwrap()
            .is_none()
    );
}
