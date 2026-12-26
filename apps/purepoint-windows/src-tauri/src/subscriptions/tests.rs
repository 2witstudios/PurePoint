//! Subscriptions against a scripted fake daemon (event flow, reconnect, `BUSY`,
//! `daemon_lost`) and against the real `pu-engine.exe` built from this repo.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{WorkspaceAnswer, WorkspaceCommand, WorkspaceOutcome};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::*;

/// One connection's behaviour: read the subscribe line, write `lines`, then close or hold
/// the connection open (forwarding whatever the client writes).
#[derive(Clone)]
struct Script {
    lines: Vec<String>,
    close: bool,
    /// Close the connection once this is notified (instead of holding it).
    release: Option<Arc<tokio::sync::Notify>>,
}

fn hold(lines: &[&str]) -> Script {
    Script {
        lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        close: false,
        release: None,
    }
}

/// Write `lines`, then close when `release` is notified.
fn close_on(lines: &[&str], release: &Arc<tokio::sync::Notify>) -> Script {
    Script {
        release: Some(Arc::clone(release)),
        ..hold(lines)
    }
}

fn close(lines: &[&str]) -> Script {
    Script {
        close: true,
        ..hold(lines)
    }
}

/// A daemon on `socket` answering the n-th connection with `scripts[n]`; connections
/// past the end are closed at once. Every line a client writes arrives on the receiver.
fn fake_daemon(
    socket: &Path,
    scripts: Vec<Script>,
) -> (tokio::task::JoinHandle<()>, mpsc::UnboundedReceiver<String>) {
    let endpoint = pu_transport::Endpoint::for_socket(socket).unwrap();
    let mut listener = pu_transport::Listener::bind(&endpoint).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut scripts = scripts.into_iter();
        let mut connections = Vec::new();
        loop {
            let Ok((stream, _peer)) = listener.accept().await else {
                continue;
            };
            let script = scripts.next().unwrap_or_else(|| close(&[]));
            let tx = tx.clone();
            connections.push(tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let Ok(Some(first)) = lines.next_line().await else {
                    return;
                };
                let _ = tx.send(first.clone());
                for line in &script.lines {
                    // `AUTO` confirms whichever subscription the client asked for.
                    let line = match line.as_str() {
                        AUTO if first.contains("subscribe_workspace") => WORKSPACE_SUBSCRIBED,
                        AUTO => STATUS_SUBSCRIBED,
                        other => other,
                    };
                    let _ = write.write_all(format!("{line}\n").as_bytes()).await;
                }
                let _ = write.flush().await;
                if script.close {
                    return;
                }
                if let Some(release) = &script.release {
                    release.notified().await;
                    return;
                }
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(line);
                }
            }));
        }
    });
    (task, rx)
}

fn fast(policy: RetryPolicy) -> RetryPolicy {
    RetryPolicy {
        initial: Duration::from_millis(10),
        max: Duration::from_millis(40),
        ..policy
    }
}

fn fast_policies() -> Policies {
    Policies {
        status: fast(RetryPolicy::STATUS),
        status_refused: fast(RetryPolicy::STATUS_REFUSED),
        workspace: fast(RetryPolicy::WORKSPACE),
        projects: fast(RetryPolicy::PROJECTS),
    }
}

fn collector() -> (Emit, mpsc::UnboundedReceiver<SubscriptionEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.send(event);
    });
    (emit, rx)
}

async fn next(rx: &mut mpsc::UnboundedReceiver<SubscriptionEvent>) -> SubscriptionEvent {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("timed out waiting for an event")
        .expect("emitter dropped")
}

/// The next event's `subscription-state`, panicking on any other event.
async fn next_state(rx: &mut mpsc::UnboundedReceiver<SubscriptionEvent>) -> SubscriptionState {
    match next(rx).await {
        SubscriptionEvent::State(change) => change.state,
        other => panic!("expected a state change, got {other:?}"),
    }
}

/// Events until (and including) the first one matching `want`.
async fn until(
    rx: &mut mpsc::UnboundedReceiver<SubscriptionEvent>,
    want: impl Fn(&SubscriptionEvent) -> bool,
) -> SubscriptionEvent {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let event = rx.recv().await.expect("emitter dropped");
            if want(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for the event")
}

const AUTO: &str = "auto";
const STATUS_SUBSCRIBED: &str = r#"{"type":"status_subscribed"}"#;
const WORKSPACE_SUBSCRIBED: &str = r#"{"type":"workspace_subscribed"}"#;
const PROJECTS_SUBSCRIBED: &str = r#"{"type":"projects_subscribed"}"#;
const BUSY: &str = r#"{"type":"error","code":"BUSY","message":"too many connections"}"#;
const EMPTY_STATUS: &str = r#"{"type":"status_event","worktrees":[],"agents":[]}"#;

fn workspace_event(request_id: &str) -> String {
    format!(
        r#"{{"type":"workspace_event","project_root":"C:\\p","request_id":"{request_id}","caller":"ag-a","command":{{"action":"split_pane"}}}}"#
    )
}

fn retrying(state: &SubscriptionState) -> Option<u32> {
    match state {
        SubscriptionState::Retrying { attempt, .. } => Some(*attempt),
        _ => None,
    }
}

#[tokio::test]
async fn given_status_stream_should_emit_subscribed_then_status_events() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let (server, mut requests) = fake_daemon(
        &socket,
        vec![hold(&[STATUS_SUBSCRIBED, "{not json", EMPTY_STATUS])],
    );
    let (emit, mut events) = collector();
    let task = tokio::spawn(status::run(
        DaemonClient::local(&socket).unwrap(),
        "C:\\p".into(),
        fast(RetryPolicy::STATUS),
        fast(RetryPolicy::STATUS_REFUSED),
        emit,
    ));

    assert_eq!(
        requests.recv().await.unwrap(),
        r#"{"type":"subscribe_status","project_root":"C:\\p"}"#
    );
    match next(&mut events).await {
        SubscriptionEvent::State(change) => assert_eq!(
            change,
            StateChange {
                kind: SubscriptionKind::Status,
                project_root: Some("C:\\p".into()),
                state: SubscriptionState::Subscribed
            }
        ),
        other => panic!("{other:?}"),
    }
    // The unreadable line is skipped, as the Swift parse skips unknown replies.
    match next(&mut events).await {
        SubscriptionEvent::Status {
            project_root,
            worktrees,
            agents,
        } => {
            assert_eq!(project_root, "C:\\p");
            assert!(worktrees.is_empty() && agents.is_empty());
        }
        other => panic!("{other:?}"),
    }
    task.abort();
    server.abort();
}

#[tokio::test]
async fn given_busy_daemon_status_should_retry_and_subscribe() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let (server, _requests) = fake_daemon(
        &socket,
        vec![
            close(&[BUSY]),
            close(&[BUSY]),
            hold(&[STATUS_SUBSCRIBED, EMPTY_STATUS]),
        ],
    );
    let (emit, mut events) = collector();
    let task = tokio::spawn(status::run(
        DaemonClient::local(&socket).unwrap(),
        "C:\\p".into(),
        fast(RetryPolicy::STATUS),
        fast(RetryPolicy::STATUS_REFUSED),
        emit,
    ));
    match next_state(&mut events).await {
        SubscriptionState::Retrying {
            attempt, message, ..
        } => {
            assert_eq!(attempt, 1);
            assert!(message.contains("connection limit"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(retrying(&next_state(&mut events).await), Some(2));
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert!(matches!(
        next(&mut events).await,
        SubscriptionEvent::Status { .. }
    ));
    task.abort();
    server.abort();
}

#[tokio::test]
async fn given_established_status_stream_dropping_should_report_daemon_lost_once() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let (server, _requests) = fake_daemon(
        &socket,
        vec![
            close(&[STATUS_SUBSCRIBED, EMPTY_STATUS]),
            hold(&[STATUS_SUBSCRIBED]),
        ],
    );
    let (emit, mut events) = collector();
    let task = tokio::spawn(status::run(
        DaemonClient::local(&socket).unwrap(),
        "C:\\p".into(),
        fast(RetryPolicy::STATUS),
        fast(RetryPolicy::STATUS_REFUSED),
        emit,
    ));
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert!(matches!(
        next(&mut events).await,
        SubscriptionEvent::Status { .. }
    ));
    // Even though the endpoint answers again, a dropped stream is a lost daemon.
    assert_eq!(next_state(&mut events).await, SubscriptionState::DaemonLost);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the loop ends after daemon_lost")
        .unwrap();
    assert!(events.try_recv().is_err(), "nothing after daemon_lost");
    server.abort();
}

#[tokio::test]
async fn given_no_daemon_status_should_report_daemon_lost_after_four_attempts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (emit, mut events) = collector();
    let task = tokio::spawn(status::run(
        DaemonClient::local(&tmp.path().join("none.sock")).unwrap(),
        "C:\\p".into(),
        fast(RetryPolicy::STATUS),
        fast(RetryPolicy::STATUS_REFUSED),
        emit,
    ));
    for attempt in 1..=3 {
        assert_eq!(retrying(&next_state(&mut events).await), Some(attempt));
    }
    assert_eq!(next_state(&mut events).await, SubscriptionState::DaemonLost);
    task.await.unwrap();
}

/// A relay answers an error while it can't reach the machine, and a daemon one when a status is
/// too large to send, leaving the connection open. Neither may end the stream for good.
#[tokio::test]
async fn given_a_refused_status_stream_should_open_it_again_until_it_delivers() {
    let no_route = r#"{"type":"error","code":"PEER_UNREACHABLE","message":"no route"}"#;
    let too_large = r#"{"type":"error","code":"REPLY_TOO_LARGE","message":"too large"}"#;
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    // More refusals than the failures that mean a lost daemon.
    let mut scripts = vec![hold(&[no_route]); 5];
    scripts.push(hold(&[STATUS_SUBSCRIBED, too_large]));
    scripts.push(hold(&[STATUS_SUBSCRIBED, EMPTY_STATUS]));
    let (server, _requests) = fake_daemon(&socket, scripts);
    let (emit, mut events) = collector();
    let task = tokio::spawn(status::run(
        DaemonClient::local(&socket).unwrap(),
        "C:\\p".into(),
        fast(RetryPolicy::STATUS),
        fast(RetryPolicy::STATUS_REFUSED),
        emit,
    ));
    for attempt in 1..=5 {
        assert_eq!(retrying(&next_state(&mut events).await), Some(attempt));
    }
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert_eq!(retrying(&next_state(&mut events).await), Some(6));
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert!(matches!(
        next(&mut events).await,
        SubscriptionEvent::Status { .. }
    ));
    task.abort();
    server.abort();
}

#[tokio::test]
async fn given_workspace_stream_dropping_should_reconnect_and_keep_emitting() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let first = workspace_event("w1");
    let second = workspace_event("w2");
    let (server, _requests) = fake_daemon(
        &socket,
        vec![
            close(&[WORKSPACE_SUBSCRIBED, &first]),
            close(&[BUSY]),
            hold(&[WORKSPACE_SUBSCRIBED, &second]),
        ],
    );
    let (emit, mut events) = collector();
    let task = tokio::spawn(workspace::run(
        DaemonClient::local(&socket).unwrap(),
        "C:\\p".into(),
        fast(RetryPolicy::WORKSPACE),
        emit,
        workspace::AnswerWriter::default(),
    ));
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    let request_id = |event: SubscriptionEvent| match event {
        SubscriptionEvent::Workspace {
            request_id,
            caller,
            command: WorkspaceCommand::SplitPane { .. },
            ..
        } => {
            assert_eq!(caller.as_deref(), Some("ag-a"));
            request_id
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(request_id(next(&mut events).await), "w1");
    assert_eq!(retrying(&next_state(&mut events).await), Some(1));
    assert_eq!(retrying(&next_state(&mut events).await), Some(2));
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert_eq!(request_id(next(&mut events).await), "w2");
    task.abort();
    server.abort();
}

#[tokio::test]
async fn given_no_daemon_workspace_should_give_up_after_twenty_retries() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (emit, mut events) = collector();
    let policy = RetryPolicy {
        initial: Duration::from_millis(1),
        max: Duration::from_millis(1),
        ..RetryPolicy::WORKSPACE
    };
    workspace::run(
        DaemonClient::local(&tmp.path().join("none.sock")).unwrap(),
        "C:\\p".into(),
        policy,
        emit,
        workspace::AnswerWriter::default(),
    )
    .await;
    for attempt in 1..=20 {
        assert_eq!(retrying(&next_state(&mut events).await), Some(attempt));
    }
    assert!(matches!(
        next_state(&mut events).await,
        SubscriptionState::Failed { .. }
    ));
}

#[tokio::test]
async fn given_project_subscriptions_should_write_answers_on_the_workspace_connection() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let (server, mut requests) = fake_daemon(&socket, vec![hold(&[AUTO]), hold(&[AUTO])]);
    let (emit, mut events) = collector();
    let subscriptions = Subscriptions::new(emit, fast_policies());
    let client = DaemonClient::local(&socket).unwrap();
    // The two connections race, so the fake confirms each by its subscribe line.
    subscriptions.start_project(&client, "C:\\p");
    assert_eq!(subscriptions.project_roots(), vec!["C:\\p".to_owned()]);
    let mut subscribed = Vec::new();
    while subscribed.len() < 2 {
        if let SubscriptionEvent::State(change) = next(&mut events).await {
            assert_eq!(change.state, SubscriptionState::Subscribed);
            subscribed.push(change.kind);
        }
    }
    let mut first = [
        requests.recv().await.unwrap(),
        requests.recv().await.unwrap(),
    ];
    first.sort();
    assert!(first[0].contains("subscribe_status") && first[1].contains("subscribe_workspace"));

    let answer = WorkspaceAnswer {
        outcome: WorkspaceOutcome::Applied,
        message: "Focused p1.".into(),
        snapshot: None,
        others: vec![],
    };
    assert!(
        subscriptions
            .answer_workspace("C:\\p", None, "w7", answer.clone())
            .await
    );
    let sent: serde_json::Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({"type": "answer_workspace", "project_root": "C:\\p",
            "request_id": "w7", "answer": {"outcome": "applied", "message": "Focused p1."}})
    );
    assert!(
        !subscriptions
            .answer_workspace("C:\\other", None, "w8", answer)
            .await
    );

    assert!(subscriptions.stop_project("C:\\p"));
    assert!(!subscriptions.stop_project("C:\\p"));
    assert!(subscriptions.project_roots().is_empty());
    server.abort();
}

/// The local stream never gives up on a refused subscribe (an error reply, an unparseable line or
/// another reply): it retries until the daemon subscribes it, like the Mac's.
#[tokio::test]
async fn given_the_local_projects_stream_refused_should_retry_until_subscribed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let (server, _requests) = fake_daemon(
        &socket,
        vec![
            hold(&[r#"{"type":"error","code":"INTERNAL","message":"not ready"}"#]),
            hold(&["not json"]),
            hold(&[STATUS_SUBSCRIBED]),
            hold(&[
                PROJECTS_SUBSCRIBED,
                r#"{"type":"projects_changed","projects":["C:\\a"]}"#,
            ]),
        ],
    );
    let (emit, mut events) = collector();
    let client = DaemonClient::local(&socket).unwrap();
    let task = tokio::spawn(projects::run(client, fast(RetryPolicy::PROJECTS), emit));
    for attempt in 1..=3 {
        assert_eq!(retrying(&next_state(&mut events).await), Some(attempt));
    }
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    match next(&mut events).await {
        SubscriptionEvent::Projects { projects, .. } => assert_eq!(projects, vec![r"C:\a"]),
        other => panic!("{other:?}"),
    }
    task.abort();
    server.abort();
}

#[tokio::test]
async fn given_projects_stream_should_resubscribe_after_a_restart() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("d.sock");
    let (server, mut requests) = fake_daemon(
        &socket,
        vec![
            close(&[
                PROJECTS_SUBSCRIBED,
                r#"{"type":"projects_changed","projects":["C:\\a"]}"#,
            ]),
            hold(&[
                PROJECTS_SUBSCRIBED,
                r#"{"type":"projects_changed","projects":["C:\\a","C:\\b"]}"#,
            ]),
        ],
    );
    let (emit, mut events) = collector();
    let subscriptions = Subscriptions::new(emit, fast_policies());
    let client = DaemonClient::local(&socket).unwrap();
    let (ran_tx, ran_rx) = tokio::sync::oneshot::channel();
    assert!(subscriptions.start_projects(&client, async move {
        let _ = ran_tx.send(());
    }));
    assert!(!subscriptions.start_projects(&client, async {}));
    ran_rx.await.unwrap();
    assert_eq!(
        requests.recv().await.unwrap(),
        r#"{"type":"subscribe_projects"}"#
    );

    let projects = |event: SubscriptionEvent| match event {
        SubscriptionEvent::Projects { projects, .. } => projects,
        other => panic!("{other:?}"),
    };
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert_eq!(projects(next(&mut events).await), vec!["C:\\a"]);
    assert_eq!(retrying(&next_state(&mut events).await), Some(1));
    assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
    assert_eq!(projects(next(&mut events).await), vec!["C:\\a", "C:\\b"]);

    assert!(subscriptions.stop_projects());
    assert!(!subscriptions.stop_projects());
    server.abort();
}

#[test]
fn given_events_should_serialize_as_the_front_end_reads_them() {
    let status: SubscriptionEvent = SubscriptionEvent::Status {
        project_root: "C:\\p".into(),
        worktrees: vec![],
        agents: vec![],
    };
    assert_eq!(status.name(), "status-event");
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        serde_json::json!({"projectRoot": "C:\\p", "worktrees": [], "agents": []})
    );
    let workspace = SubscriptionEvent::Workspace {
        project_root: "C:\\p".into(),
        request_id: "w1".into(),
        caller: Some("ag-a".into()),
        workspace: None,
        command: WorkspaceCommand::Snapshot { all: false },
    };
    assert_eq!(workspace.name(), "workspace-event");
    assert_eq!(
        serde_json::to_value(&workspace).unwrap(),
        serde_json::json!({"projectRoot": "C:\\p", "requestId": "w1", "caller": "ag-a",
            "workspace": null, "command": {"action": "snapshot"}})
    );
    let projects = SubscriptionEvent::Projects {
        projects: vec!["C:\\p".into()],
        identities: None,
    };
    assert_eq!(projects.name(), "projects-changed");
    assert_eq!(
        serde_json::to_value(&projects).unwrap(),
        serde_json::json!({"projects": ["C:\\p"]})
    );
    let identified = SubscriptionEvent::Projects {
        projects: vec!["C:\\p".into()],
        identities: Some(vec![pu_core::protocol::ProjectIdentityEntry {
            project_root: "C:\\p".into(),
            identity: pu_core::protocol::ProjectGitIdentity {
                project_id: Some("g1".into()),
                ..Default::default()
            },
        }]),
    };
    assert_eq!(
        serde_json::to_value(&identified).unwrap(),
        serde_json::json!({"projects": ["C:\\p"],
            "identities": [{"project_root": "C:\\p", "project_id": "g1"}]})
    );
    let state = SubscriptionEvent::State(StateChange {
        kind: SubscriptionKind::Status,
        project_root: Some("C:\\p".into()),
        state: SubscriptionState::Retrying {
            attempt: 2,
            delay_ms: 1000,
            message: "m".into(),
        },
    });
    assert_eq!(state.name(), "subscription-state");
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        serde_json::json!({"kind": "status", "projectRoot": "C:\\p", "state": "retrying",
            "attempt": 2, "delayMs": 1000, "message": "m"})
    );
    let lost = SubscriptionEvent::State(StateChange {
        kind: SubscriptionKind::Projects,
        project_root: None,
        state: SubscriptionState::DaemonLost,
    });
    assert_eq!(
        serde_json::to_value(&lost).unwrap(),
        serde_json::json!({"kind": "projects", "projectRoot": null, "state": "daemon_lost"})
    );
}

#[test]
fn given_swift_timings_should_match_the_policies() {
    let status = RetryPolicy::STATUS;
    assert_eq!(
        (
            status.initial,
            status.max,
            status.max_retries,
            status.daemon_lost_after
        ),
        (
            Duration::from_millis(500),
            Duration::from_secs(5),
            None,
            Some(4)
        )
    );
    // 0.5 + 1 + 2 s of backoff before the fourth attempt fails: about 3.5 s.
    let mut retries = Retries::new(status);
    let mut waited = Duration::ZERO;
    for _ in 0..3 {
        assert!(retries.fail() && !retries.daemon_lost());
        waited += retries.backoff;
        retries.backoff = (retries.backoff * 2).min(status.max);
    }
    assert!(retries.fail() && retries.daemon_lost());
    assert_eq!(waited, Duration::from_millis(3500));
    assert_eq!(RetryPolicy::WORKSPACE.daemon_lost_after, None);
    assert_eq!(
        (RetryPolicy::PROJECTS.max, RetryPolicy::PROJECTS.max_retries),
        (Duration::from_secs(10), None)
    );
}

#[cfg(windows)]
mod real_daemon {
    use std::path::PathBuf;
    use std::process::Command;

    use pu_core::protocol::{KillTarget, Request, Response};
    use pu_core::types::AgentStatus;

    use super::*;
    use crate::daemon::lifecycle::{BinaryLocator, DaemonLifecycle};

    /// `target/debug` of the root workspace (`cargo build -p pu-engine -p pu-cli`).
    fn built(exe: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/debug")
            .join(exe);
        path.is_file()
            .then(|| pu_core::canon::canonicalize(&path).unwrap_or(path))
    }

    fn run(command: &mut Command) {
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{command:?} failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn agent_status(event: &SubscriptionEvent, id: &str) -> Option<Option<AgentStatus>> {
        match event {
            SubscriptionEvent::Status { agents, .. } => {
                Some(agents.iter().find(|a| a.id == id).map(|a| a.status))
            }
            _ => None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_real_daemon_should_push_status_and_answer_workspace_commands() {
        let (Some(engine), Some(pu)) = (built("pu-engine.exe"), built("pu.exe")) else {
            eprintln!(
                "skipped: build pu-engine and pu first (`cargo build -p pu-engine -p pu-cli` at the repo root)"
            );
            return;
        };
        let home = tempfile::TempDir::new().unwrap();
        let home_path = pu_core::canon::canonicalize(home.path()).unwrap();
        let socket = home_path.join(".pu").join("daemon.sock");
        let env: Vec<(std::ffi::OsString, std::ffi::OsString)> = vec![
            ("HOME".into(), home_path.clone().into()),
            ("USERPROFILE".into(), home_path.clone().into()),
            ("PU_ENGINE_PATH".into(), engine.clone().into()),
        ];
        let lifecycle = DaemonLifecycle::new(
            &socket,
            BinaryLocator {
                dirs: vec![engine.parent().unwrap().to_path_buf()],
                home: None,
                explicit: None,
            },
        )
        .unwrap()
        .with_spawn_env(env.clone());
        let started = lifecycle.ensure_daemon().await;
        let log = || {
            std::fs::read_to_string(home_path.join(".pu").join("daemon.log")).unwrap_or_default()
        };
        started.unwrap_or_else(|e| panic!("{e}; daemon.log:\n{}", log()));
        let pid = lifecycle.launched_pid().unwrap();

        let repo = home_path.join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            run(pu_core::git_env::git()
                .args(args)
                .current_dir(&repo)
                .envs(env.clone()));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        let pu_cmd = |args: &[&str]| {
            run(Command::new(&pu)
                .args(args)
                .current_dir(&repo)
                .envs(env.clone()));
        };
        pu_cmd(&["init"]);
        let root = repo.to_string_lossy().into_owned();

        let (emit, mut events) = collector();
        let subscriptions = Subscriptions::new(emit, fast_policies());
        subscriptions.start_project(lifecycle.client(), &root);
        // The daemon sends a status snapshot on subscribe; the workspace stream confirms too.
        let (mut snapshot, mut workspace_up) = (false, false);
        while !(snapshot && workspace_up) {
            match next(&mut events).await {
                SubscriptionEvent::Status { .. } => snapshot = true,
                SubscriptionEvent::State(StateChange {
                    kind: SubscriptionKind::Workspace,
                    state: SubscriptionState::Subscribed,
                    ..
                }) => workspace_up = true,
                _ => {}
            }
        }

        let spawned = lifecycle
            .client()
            .request(&Request::Spawn {
                mode: None,
                prefer_chat: false,
                project_root: root.clone(),
                prompt: String::new(),
                agent: "terminal".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await
            .unwrap();
        let agent_id = match spawned {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("spawn failed: {other:?}; daemon.log:\n{}", log()),
        };
        let listed = until(&mut events, |e| {
            agent_status(e, &agent_id) == Some(Some(AgentStatus::Running))
        })
        .await;
        assert!(
            matches!(listed, SubscriptionEvent::Status { ref project_root, .. } if *project_root == root)
        );

        let killed = lifecycle
            .client()
            .request(&Request::Kill {
                project_root: root.clone(),
                target: KillTarget::Agent(agent_id.clone()),
                exclude: vec![],
            })
            .await
            .unwrap();
        assert!(!matches!(killed, Response::Error { .. }), "{killed:?}");
        until(&mut events, |e| {
            matches!(agent_status(e, &agent_id), Some(status) if status != Some(AgentStatus::Running))
        })
        .await;

        // An agent's workspace command reaches the app, and the app's answer reaches the agent.
        let agent = {
            let client = lifecycle.client().clone();
            let root = root.clone();
            tokio::spawn(async move {
                client
                    .request(&Request::Workspace {
                        project_root: root,
                        caller: Some("ag-a".into()),
                        workspace: None,
                        command: WorkspaceCommand::SplitPane {
                            pane: None,
                            side: pu_core::protocol::PaneSide::Below,
                        },
                    })
                    .await
            })
        };
        let event = until(&mut events, |e| {
            matches!(e, SubscriptionEvent::Workspace { .. })
        })
        .await;
        let SubscriptionEvent::Workspace {
            project_root,
            request_id,
            caller,
            command,
            ..
        } = event
        else {
            unreachable!()
        };
        assert_eq!(project_root, root);
        assert_eq!(caller.as_deref(), Some("ag-a"));
        assert!(matches!(command, WorkspaceCommand::SplitPane { .. }));
        let answer = WorkspaceAnswer {
            outcome: WorkspaceOutcome::Applied,
            message: "Split p0; new empty pane p1 is below.".into(),
            snapshot: None,
            others: vec![],
        };
        assert!(
            subscriptions
                .answer_workspace(&root, None, &request_id, answer.clone())
                .await
        );
        match agent.await.unwrap().unwrap() {
            Response::WorkspaceResult { answer: got } => assert_eq!(got, answer),
            other => panic!("{other:?}"),
        }

        assert!(subscriptions.stop_project(&root));
        lifecycle
            .client()
            .request(&Request::Shutdown)
            .await
            .unwrap();
        assert!(
            tokio::task::spawn_blocking(move || {
                crate::daemon::lifecycle::process::wait_exit(pid, Duration::from_secs(10))
            })
            .await
            .unwrap(),
            "daemon did not exit after Shutdown"
        );
    }
}

#[test]
fn given_a_machines_events_should_carry_its_id() {
    let remote = SubscriptionEvent::Remote(RemoteEvent::new(
        "6f1c2b3a-1111-4222-8333-944455556666",
        &SubscriptionEvent::Status {
            project_root: "/home/me/app".into(),
            worktrees: vec![],
            agents: vec![],
        },
    ));
    assert_eq!(remote.name(), "status-event");
    assert_eq!(
        serde_json::to_value(&remote).unwrap(),
        serde_json::json!({"machineId": "6f1c2b3a-1111-4222-8333-944455556666",
            "projectRoot": "/home/me/app", "worktrees": [], "agents": []})
    );
    let state = SubscriptionEvent::Remote(RemoteEvent::new(
        "m",
        &SubscriptionEvent::State(StateChange {
            kind: SubscriptionKind::Status,
            project_root: Some("/srv".into()),
            state: SubscriptionState::DaemonLost,
        }),
    ));
    assert_eq!(state.name(), "subscription-state");
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        serde_json::json!({"machineId": "m", "kind": "status", "projectRoot": "/srv",
            "state": "daemon_lost"})
    );
}

#[tokio::test]
async fn given_the_same_root_on_a_machine_should_keep_separate_subscriptions() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = DaemonClient::local(&tmp.path().join("none.sock")).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let subscriptions = Subscriptions::new(
        Arc::new(move |event| {
            let _ = tx.send(event);
        }),
        Policies::default(),
    );
    subscriptions.start_project(&client, "/srv/app");
    subscriptions.start_project_on(&client, "/srv/app", Some("M1"));
    assert_eq!(
        subscriptions.project_roots(),
        vec!["/srv/app".to_string(), "machine:m1:/srv/app".to_string()]
    );
    // The machine's streams report under its id.
    let tagged = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Some(SubscriptionEvent::Remote(remote)) => {
                    break remote.machine_id().unwrap_or_default().to_owned();
                }
                Some(_) => continue,
                None => panic!("events ended"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(tagged, "m1");
    assert!(subscriptions.stop_project_on("/srv/app", Some("m1")));
    assert!(!subscriptions.stop_project_on("/srv/app", Some("m1")));
    assert!(subscriptions.stop_project("/srv/app"));
}

/// A page reload: every project's streams and the projects list stop at once.
#[tokio::test]
async fn given_a_reload_should_stop_every_subscription() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = DaemonClient::local(&tmp.path().join("none.sock")).unwrap();
    let (emit, _events) = collector();
    let subscriptions = Subscriptions::new(emit, fast_policies());
    subscriptions.start_project(&client, r"C:\a");
    subscriptions.start_project(&client, r"C:\b");
    assert!(subscriptions.start_projects(&client, async {}));
    assert_eq!(subscriptions.project_roots().len(), 2);
    assert_eq!(subscriptions.stop_all(), 2);
    assert!(subscriptions.project_roots().is_empty());
    // The list stopped too, so following it starts again.
    assert!(!subscriptions.stop_projects());
    assert!(subscriptions.start_projects(&client, async {}));
    // A machine's projects list stops too.
    assert!(subscriptions.start_projects_on(&client, "m1"));
    assert_eq!(subscriptions.stop_all(), 0);
    assert!(!subscriptions.stop_projects_on("m1"));
}

// MARK: - Machine gates (MACH-014)

mod gated {
    use super::*;
    use crate::daemon::client::tests::gated_client;
    use crate::daemon::gate::MachineGate;
    use std::sync::atomic::Ordering;

    #[tokio::test]
    async fn given_machine_down_status_should_wait_without_connecting_then_subscribe() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let (server, _requests) = fake_daemon(&socket, vec![hold(&[STATUS_SUBSCRIBED])]);
        let gate = MachineGate::new("m1");
        let (client, connects) = gated_client(&socket, &gate);
        let (emit, mut events) = collector();
        let task = tokio::spawn(status::run(
            client,
            "/srv/app".into(),
            fast(RetryPolicy::STATUS),
            fast(RetryPolicy::STATUS_REFUSED),
            emit,
        ));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 0, "no attempt while down");
        assert!(events.try_recv().is_err(), "no retries while down");

        gate.set_open(true);
        assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
        assert_eq!(connects.load(Ordering::SeqCst), 1);
        task.abort();
        server.abort();
    }

    /// C16 on Windows: a machine's checkouts get their identity (upstream included) from its
    /// daemon's push, under the machine's id, and not before the machine is up.
    #[tokio::test]
    async fn given_a_machine_projects_stream_should_wait_while_down_then_push_identities_under_its_id()
     {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let (server, mut requests) = fake_daemon(
            &socket,
            vec![hold(&[
                PROJECTS_SUBSCRIBED,
                r#"{"type":"projects_changed","projects":["/srv/pp"],"identities":[{"project_root":"/srv/pp","project_id":"p-abcdefghijklmnop","current_branch":"main","upstream":{"upstream_ref":"origin/main","ahead":2,"behind":3}}]}"#,
            ])],
        );
        let gate = MachineGate::new("m1");
        let (client, connects) = gated_client(&socket, &gate);
        let (emit, mut events) = collector();
        let subscriptions = Subscriptions::new(emit, fast_policies());
        assert!(subscriptions.start_projects_on(&client, "M1"));
        assert!(!subscriptions.start_projects_on(&client, "m1"));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 0, "no attempt while down");
        assert!(events.try_recv().is_err(), "no retries while down");

        gate.set_open(true);
        assert_eq!(
            requests.recv().await.unwrap(),
            r#"{"type":"subscribe_projects"}"#
        );
        let pushed = until(&mut events, |event| {
            matches!(event, SubscriptionEvent::Remote(remote) if remote.name == PROJECTS_EVENT)
        })
        .await;
        let SubscriptionEvent::Remote(remote) = pushed else {
            unreachable!()
        };
        assert_eq!(remote.machine_id(), Some("m1"));
        let payload = serde_json::to_value(&remote).unwrap();
        assert_eq!(payload["projects"], serde_json::json!(["/srv/pp"]));
        assert_eq!(
            payload["identities"][0]["upstream"],
            serde_json::json!({"upstream_ref": "origin/main", "ahead": 2, "behind": 3})
        );

        assert!(subscriptions.stop_projects_on("M1"));
        assert!(!subscriptions.stop_projects_on("m1"));
        server.abort();
    }

    /// An older daemon that does not know `subscribe_projects` answers with an error: the
    /// machine's stream ends as failed after that one attempt (the front end's poll carries on).
    #[tokio::test]
    async fn given_an_older_daemon_refusing_subscribe_projects_should_end_without_retrying() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let refused = r#"{"type":"error","code":"PARSE_ERROR","message":"unknown variant `subscribe_projects`"}"#;
        let (server, _requests) = fake_daemon(
            &socket,
            vec![hold(&[refused]), hold(&[PROJECTS_SUBSCRIBED])],
        );
        let gate = MachineGate::new("m1");
        gate.set_open(true);
        let (client, connects) = gated_client(&socket, &gate);
        let (emit, mut events) = collector();
        let task = tokio::spawn(projects::run(client, fast(RetryPolicy::PROJECTS), emit));
        match next_state(&mut events).await {
            SubscriptionState::Failed { message } => {
                assert!(message.contains("subscribe_projects"), "{message}")
            }
            other => panic!("expected failed, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the loop ends")
            .unwrap();
        gate.confirm();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 1, "no retry");
        assert!(events.try_recv().is_err());
        server.abort();
    }

    /// A flapping link: each machine stream that subscribes and drops at once waits longer
    /// before the next attempt, and never more often than the machine's probes allow.
    #[tokio::test]
    async fn given_a_flapping_machine_projects_stream_should_back_off_each_reconnect() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let (server, _requests) = fake_daemon(
            &socket,
            vec![
                close(&[PROJECTS_SUBSCRIBED]),
                close(&[PROJECTS_SUBSCRIBED]),
                close(&[PROJECTS_SUBSCRIBED]),
            ],
        );
        let gate = MachineGate::new("m1");
        gate.set_open(true);
        let (client, connects) = gated_client(&socket, &gate);
        let (emit, mut events) = collector();
        let task = tokio::spawn(projects::run(client, fast(RetryPolicy::PROJECTS), emit));
        let mut delays = Vec::new();
        for attempt in 0..3 {
            assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
            match next_state(&mut events).await {
                SubscriptionState::Retrying { delay_ms, .. } => delays.push(delay_ms),
                other => panic!("expected retrying, got {other:?}"),
            }
            // The next attempt waits for a probe to reach the machine.
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert_eq!(
                connects.load(Ordering::SeqCst),
                attempt + 1,
                "waits for a probe"
            );
            if attempt < 2 {
                gate.confirm();
            }
        }
        assert_eq!(delays, vec![10, 20, 40]);
        assert_eq!(connects.load(Ordering::SeqCst), 3);
        task.abort();
        server.abort();
    }

    #[tokio::test]
    async fn given_a_failure_while_up_workspace_should_wait_for_the_next_probe() {
        let tmp = tempfile::TempDir::new().unwrap();
        let gate = MachineGate::new("m1");
        gate.set_open(true);
        let (client, connects) = gated_client(&tmp.path().join("none.sock"), &gate);
        let (emit, mut events) = collector();
        let task = tokio::spawn(workspace::run(
            client,
            "/srv/app".into(),
            fast(RetryPolicy::WORKSPACE),
            emit,
            workspace::AnswerWriter::default(),
        ));
        assert_eq!(retrying(&next_state(&mut events).await), Some(1));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 1, "waits for a probe");

        // A probe reached the daemon: one more attempt, then it waits again.
        gate.confirm();
        assert_eq!(retrying(&next_state(&mut events).await), Some(2));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 2);

        // The machine went down: nothing until it is back.
        gate.set_open(false);
        gate.confirm();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn given_workspace_subscribed_then_dropped_while_down_should_start_its_retries_again() {
        // given: a workspace stream one failure from giving up (max 1 retry), already failed once
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let release = Arc::new(tokio::sync::Notify::new());
        let (server, _requests) = fake_daemon(
            &socket,
            vec![close(&[BUSY]), close_on(&[WORKSPACE_SUBSCRIBED], &release)],
        );
        let gate = MachineGate::new("m1");
        gate.set_open(true);
        let (client, _connects) = gated_client(&socket, &gate);
        let (emit, mut events) = collector();
        let policy = RetryPolicy {
            max_retries: Some(1),
            ..fast(RetryPolicy::WORKSPACE)
        };
        let task = tokio::spawn(workspace::run(
            client,
            "/srv/app".into(),
            policy,
            emit,
            workspace::AnswerWriter::default(),
        ));
        assert_eq!(retrying(&next_state(&mut events).await), Some(1));
        gate.confirm();
        assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);

        // when: the machine goes down and the subscribed stream drops, then the machine is
        // back and the next attempt fails
        gate.set_open(false);
        release.notify_one();
        tokio::time::sleep(Duration::from_millis(100)).await;
        gate.set_open(true);

        // then: that failure is the first of a new count, not the one that gives up
        assert_eq!(retrying(&next_state(&mut events).await), Some(1));
        task.abort();
        server.abort();
    }

    #[test]
    fn given_a_failure_while_down_should_not_count() {
        let gate = MachineGate::new("m1");
        let tmp = tempfile::TempDir::new().unwrap();
        let (client, _) = gated_client(&tmp.path().join("none.sock"), &gate);
        let mut gated = Gated::new(&client);
        assert!(gated.is_remote());
        assert!(!gated.failure_counts());
        gate.set_open(true);
        assert!(gated.failure_counts());
        assert_eq!(gated.failed_at, Some(1));

        let mut local = Gated::new(&DaemonClient::local(&tmp.path().join("x.sock")).unwrap());
        assert!(!local.is_remote());
        assert!(local.failure_counts());
    }
}

#[test]
fn given_a_projects_push_should_read_only_its_identities() {
    use crate::daemon::client::parse;
    use pu_core::protocol::{ProjectGitIdentity, ProjectIdentityEntry, Response};
    let identities = |line: &[u8]| match parse(line) {
        Ok(Response::ProjectsChanged { identities, .. }) => identities,
        other => panic!("not a projects push: {other:?}"),
    };
    let push = br#"{"type":"projects_changed","projects":["/a"],"identities":[{"project_root":"/a","project_id":"g"}]}"#;
    assert_eq!(
        identities(push),
        Some(vec![ProjectIdentityEntry {
            project_root: "/a".into(),
            identity: ProjectGitIdentity {
                project_id: Some("g".into()),
                ..Default::default()
            },
        }])
    );
    let alias =
        br#"{"type":"projects_changed","projects":["/a"],"entries":[{"project_root":"/a"}]}"#;
    assert_eq!(identities(alias), None);
    assert_eq!(
        identities(br#"{"type":"projects_changed","projects":["/a"]}"#),
        None
    );
}

/// An answer naming a simulator tab, as `show_sim` gives one.
fn simulator_answer() -> WorkspaceAnswer {
    serde_json::from_value(serde_json::json!({
        "outcome": "applied",
        "message": "Opened the simulator as t1.",
        "snapshot": {"id": "ws-ag-a", "name": "a", "on_screen": true, "panes": [
            {"id": 0, "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0, "focused": true,
             "tabs": [{"id": 1, "shown": true, "content": "simulator", "title": "Simulator",
                       "sim_id": "S1"}]}]}
    }))
    .unwrap()
}

/// The next line the client wrote, failing rather than waiting for one that never comes.
async fn line(requests: &mut mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(Duration::from_secs(10), requests.recv())
        .await
        .expect("the client wrote nothing more")
        .expect("the fake daemon stopped")
}

/// A daemon from before simulators (protocol 27) ends the workspace stream at a word it can't
/// read, so it is sent a simulator tab as a page; one that knows them gets it as it is. The
/// daemon is asked once per connection, and only when an answer names a simulator.
#[tokio::test]
async fn given_a_simulator_tab_should_name_it_only_to_a_daemon_that_knows_it() {
    for (version, content) in [(26, "page"), (27, "simulator")] {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let health = format!(
            r#"{{"type":"health_report","pid":1,"uptime_seconds":1,"protocol_version":{version},"projects":[],"agent_count":0}}"#
        );
        let (server, mut requests) = fake_daemon(
            &socket,
            vec![hold(&[WORKSPACE_SUBSCRIBED]), close(&[health.as_str()])],
        );
        let (emit, mut events) = collector();
        let writer = workspace::AnswerWriter::default();
        let task = tokio::spawn(workspace::run(
            DaemonClient::local(&socket).unwrap(),
            "C:\\p".into(),
            fast(RetryPolicy::WORKSPACE),
            emit,
            writer.clone(),
        ));
        assert_eq!(next_state(&mut events).await, SubscriptionState::Subscribed);
        assert!(
            requests
                .recv()
                .await
                .unwrap()
                .contains("subscribe_workspace")
        );

        // An answer without one asks nothing.
        let plain = WorkspaceAnswer {
            outcome: WorkspaceOutcome::Applied,
            message: "Focused p0.".into(),
            snapshot: None,
            others: vec![],
        };
        assert!(writer.answer("C:\\p", "w1", plain).await);
        assert!(
            requests
                .recv()
                .await
                .unwrap()
                .contains(r#""request_id":"w1""#)
        );

        for request_id in ["w2", "w3"] {
            assert!(writer.answer("C:\\p", request_id, simulator_answer()).await);
        }
        let lines: Vec<String> = [
            line(&mut requests).await,
            line(&mut requests).await,
            line(&mut requests).await,
        ]
        .into();
        // Asked once, for both answers.
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.contains(r#""type":"health""#))
                .count(),
            1
        );
        for line in lines.iter().filter(|l| l.contains("answer_workspace")) {
            let sent: serde_json::Value = serde_json::from_str(line).unwrap();
            let tab = &sent["answer"]["snapshot"]["panes"][0]["tabs"][0];
            assert_eq!(tab["content"], content, "protocol {version}");
            assert_eq!(tab["title"], "Simulator");
            assert_eq!(
                tab.get("sim_id").is_some(),
                version >= 27,
                "protocol {version}"
            );
        }
        task.abort();
        server.abort();
    }
}
