use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use super::*;
use crate::engine_state::Limits;

async fn engine_with_project() -> (Engine, String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new();
    engine
        .init_engine_state_with(&tmp.path().join("home"), Limits::default())
        .await
        .unwrap();
    let root = root.to_string_lossy().to_string();
    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    (engine, root, tmp)
}

fn spawn(root: &str, op_id: &str, command: &str) -> Request {
    serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "",
        "root": true, "command": command, "op_id": op_id,
    }))
    .unwrap()
}

fn agent_of(response: &Response) -> String {
    match response {
        Response::SpawnResult { agent_id, .. } => agent_id.clone(),
        other => panic!("expected SpawnResult, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn given_one_op_id_twice_should_launch_once_and_answer_both_the_same() {
    let (engine, root, _tmp) = engine_with_project().await;
    let first = engine
        .handle_request(spawn(&root, "o-same", &waits(30)))
        .await;
    let second = engine
        .handle_request(spawn(&root, "o-same", &waits(30)))
        .await;
    assert_eq!(agent_of(&first), agent_of(&second));
    let manifest = pu_core::manifest::read_manifest(std::path::Path::new(&root)).unwrap();
    assert_eq!(manifest.all_agents().len(), 1, "one launch");

    // The same ID for another request is a conflict, not a launch.
    let other = engine
        .handle_request(spawn(&root, "o-same", &waits(31)))
        .await;
    assert!(
        matches!(&other, Response::Error { code, .. } if code == "OP_CONFLICT"),
        "{other:?}"
    );
    // A failed launch keeps its answer too.
    let bad: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "no-such-agent", "prompt": "x",
        "root": true, "op_id": "o-bad",
    }))
    .unwrap();
    let failed = engine.handle_request(bad.clone()).await;
    assert_eq!(
        serde_json::to_value(&failed).unwrap(),
        serde_json::to_value(engine.handle_request(bad).await).unwrap()
    );
    engine
        .kill_all_sessions(std::time::Duration::from_secs(1))
        .await;
}

/// MESH-ISSUE.76: every request enters the dispatcher once, a launch with
/// an operation ID included (it used to enter twice, `launch_once` calling
/// back into it, doubling the stack a launch needs), and a repeat answered
/// from its receipt. Runs on a test thread's default stack.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_launch_should_pass_through_dispatch_once() {
    use std::sync::atomic::Ordering::SeqCst;
    let (engine, root, _tmp) = engine_with_project().await;
    let before = engine.dispatches.load(SeqCst);
    let first = engine
        .handle_request(spawn(&root, "o-once", &waits(30)))
        .await;
    assert!(!matches!(first, Response::Error { .. }), "{first:?}");
    assert_eq!(
        engine.dispatches.load(SeqCst) - before,
        1,
        "an op-ID launch"
    );

    let again = engine
        .handle_request(spawn(&root, "o-once", &waits(30)))
        .await;
    assert_eq!(agent_of(&first), agent_of(&again));
    assert_eq!(
        engine.dispatches.load(SeqCst) - before,
        2,
        "a repeat, answered from its receipt"
    );

    let plain: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "",
        "root": true, "command": waits(30),
    }))
    .unwrap();
    let plain = engine.handle_request(plain).await;
    assert!(!matches!(plain, Response::Error { .. }), "{plain:?}");
    assert_eq!(
        engine.dispatches.load(SeqCst) - before,
        3,
        "a launch without one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn given_a_launch_cut_short_by_a_restart_should_answer_unknown_and_not_run_it() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    {
        let engine = Engine::new();
        engine
            .init_engine_state_with(&home, Limits::default())
            .await
            .unwrap();
        // Accepted, never answered: as a daemon that died mid-launch left it.
        engine
            .engine_state()
            .unwrap()
            .begin_launch_request("local", "o-cut", "launch:spawn", "digest")
            .await
            .unwrap();
    }
    let engine = Engine::new();
    engine
        .init_engine_state_with(&home, Limits::default())
        .await
        .unwrap();
    let op = engine
        .engine_state()
        .unwrap()
        .operation("local", "o-cut")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(op.state, crate::engine_state::OpState::Unknown);
}

/// A launch for another computer keeps that origin on the agent, so every
/// later start of it (a resume, a reopened chat, a fork) disclaims macOS
/// responsibility as the first did (C14 Rev 2.2.6), and a peer's resume of
/// a local agent makes it one.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_launch_for_another_computer_should_keep_that_origin_on_the_agent() {
    let (engine, root, _tmp) = engine_with_project().await;
    // As a request's preparation would (dispatch_spawn comes after it).
    let root = pu_core::canon::canonicalize(std::path::Path::new(&root))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let terminal = |command: &str| -> Request {
        serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "",
            "root": true, "command": command,
        }))
        .unwrap()
    };
    let local = agent_of(
        &engine
            .dispatch_spawn(terminal(&waits(30)), None, LaunchedBy::Local.into())
            .await,
    );
    let remote = agent_of(
        &engine
            .dispatch_spawn(terminal(&waits(31)), None, peer("m-bravo").into())
            .await,
    );
    let origin = |id: &str| {
        let manifest = pu_core::manifest::read_manifest(std::path::Path::new(&root)).unwrap();
        manifest
            .all_agents()
            .into_iter()
            .find(|agent| agent.id == id)
            .unwrap()
            .launched_by
            .clone()
    };
    assert_eq!(origin(&local), LaunchedBy::Local);
    assert_eq!(origin(&remote), peer("m-bravo"));

    let suspended = engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "suspend", "project_root": root, "target": {"agent": local},
            }))
            .unwrap(),
        )
        .await;
    assert!(
        matches!(suspended, Response::SuspendResult { .. }),
        "{suspended:?}"
    );
    let resumed = engine.handle_resume(&root, &local, peer("m-charlie")).await;
    assert!(
        matches!(resumed, Response::ResumeResult { .. }),
        "{resumed:?}"
    );
    assert_eq!(
        origin(&local),
        peer("m-charlie"),
        "a peer's resume makes it that peer's launch"
    );
}

/// A command that runs for `secs` seconds, on this platform.
fn waits(secs: u32) -> String {
    if cfg!(windows) {
        format!("powershell.exe -NoProfile -NonInteractive -Command Start-Sleep {secs}")
    } else {
        format!("sleep {secs}")
    }
}

fn peer(member: &str) -> LaunchedBy {
    LaunchedBy::Peer {
        member: member.into(),
    }
}

/// MESH-ISSUE.12: under the default `remote` policy, every path a peer can
/// reach that starts a process disclaims macOS responsibility, and a local
/// launch doesn't. PTY runs are checked on the live process (responsible
/// for itself or not); chat hosts by the launch every chat start builds.
/// Home, swarm and nested launches all go through `handle_spawn`, as the
/// spawn checked here does; a swarm's spawns carry its caller.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_peers_launch_should_disclaim_on_every_path_that_starts_a_process() {
    let (engine, root, _tmp) = engine_with_project().await;
    let root = pu_core::canon::canonicalize(std::path::Path::new(&root))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let terminal = |command: &str| -> Request {
        serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "",
            "root": true, "command": command,
        }))
        .unwrap()
    };
    let bravo = peer("m-bravo");
    let disclaimed = crate::run_responsibility::disclaims(&bravo);
    assert_eq!(disclaimed, cfg!(target_os = "macos"));
    assert!(!crate::run_responsibility::disclaims(&LaunchedBy::Local));

    // spawn, as a peer and (the control) locally
    let spawned = agent_of(
        &engine
            .dispatch_spawn(terminal(&waits(30)), None, bravo.clone().into())
            .await,
    );
    let local = agent_of(
        &engine
            .dispatch_spawn(terminal(&waits(31)), None, LaunchedBy::Local.into())
            .await,
    );
    // a shell
    let shell = agent_of(
        &engine
            .handle_spawn_shell(&root, &crate::test_helpers::unchecked_peer("m-bravo"))
            .await,
    );
    // a peer's resume of an agent first launched here
    let resumed = agent_of(
        &engine
            .dispatch_spawn(terminal(&waits(32)), None, LaunchedBy::Local.into())
            .await,
    );
    let suspended = engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "suspend", "project_root": root, "target": {"agent": resumed},
            }))
            .unwrap(),
        )
        .await;
    assert!(
        matches!(suspended, Response::SuspendResult { .. }),
        "{suspended:?}"
    );
    let answer = engine.handle_resume(&root, &resumed, bravo.clone()).await;
    assert!(
        matches!(answer, Response::ResumeResult { .. }),
        "{answer:?}"
    );

    for (agent, peer_launched) in [
        (&spawned, true),
        (&local, false),
        (&shell, true),
        (&resumed, true),
    ] {
        let pid = engine
            .sessions
            .lock()
            .await
            .get(agent.as_str())
            .unwrap()
            .pid;
        program_started(pid).await;
        assert_eq!(
            self_responsible(pid),
            peer_launched && disclaimed,
            "{agent} (pid {pid}, a peer's: {peer_launched})"
        );
    }

    // chat hosts: a spawn, a reopen and a fork all build the launch from the
    // agent's entry, so the origin recorded there decides.
    let cfg = pu_core::types::default_agents()
        .shift_remove("claude")
        .unwrap();
    for (launched_by, want) in [(bravo.clone(), disclaimed), (LaunchedBy::Local, false)] {
        let mut entry: pu_core::types::AgentEntry = serde_json::from_value(serde_json::json!({
            "id": "ag-chat", "name": "chat", "agentType": "claude", "status": "running",
            "startedAt": "2026-01-01T00:00:00Z", "suspended": false,
        }))
        .unwrap();
        entry.launched_by = launched_by;
        let launch = engine
            .chat_launch(&root, &cfg, &entry, &root, None, &[])
            .await
            .unwrap_or_else(|_| panic!("the chat launches"));
        assert_eq!(launch.disclaim, want, "{:?}", entry.launched_by);
    }
    // a fork of a peer's chat is the peer's, whoever asks
    assert_eq!(bravo.and(&LaunchedBy::Local), bravo);
    assert_eq!(LaunchedBy::Local.and(&bravo), bravo);

    // a swarm's spawns carry its caller
    let params = crate::engine::definitions::swarm_defs::swarm_spawn_params(
        &root,
        "wt-1",
        "swarm-0".into(),
        String::new(),
        "terminal".into(),
        None,
        bravo.clone().into(),
    );
    assert_eq!(params.launched_by.by, bravo);
}

/// Wait until `pid` is its own program. Between the fork and that, it is a
/// copy of this process, which disclaims only as it becomes the program.
async fn program_started(pid: u32) {
    #[cfg(target_os = "macos")]
    {
        let program = |pid: u32| {
            let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            // SAFETY: writes at most `path`'s length into it.
            let len = unsafe {
                libc::proc_pidpath(pid as _, path.as_mut_ptr().cast(), path.len() as u32)
            };
            path[..len.max(0) as usize].to_vec()
        };
        let ours = program(std::process::id());
        let started = async {
            while [&ours[..], b""].contains(&&program(pid)[..]) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), started)
            .await
            .unwrap_or_else(|_| panic!("{pid} never became its program"));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = pid;
}

/// Whether macOS holds `pid` responsible for itself (it disclaimed);
/// always false elsewhere.
fn self_responsible(pid: u32) -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
        }
        // SAFETY: a plain query by process ID.
        let responsible = unsafe { responsibility_get_pid_responsible_for_pid(pid as libc::pid_t) };
        responsible == pid as libc::pid_t
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        false
    }
}

/// R2: a worktree created for another computer starts at an exact commit;
/// a local one, a paired device's, or a request that creates no worktree,
/// needs none.
#[test]
fn given_a_peers_worktree_without_a_base_commit_should_be_refused() {
    let bravo = peer("m-bravo");
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let refused = |by: &LaunchedBy, creates: bool, commit: Option<&str>| {
        Engine::refuse_unpinned(by, creates, commit).map(|response| match response {
            Response::Error { code, .. } => code,
            other => panic!("{other:?}"),
        })
    };
    assert_eq!(
        refused(&bravo, true, None).as_deref(),
        Some("INVALID_ARGUMENT")
    );
    match Engine::refuse_unpinned(&bravo, true, None) {
        Some(Response::Error { message, .. }) => {
            assert!(message.starts_with("base_commit is missing"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(refused(&bravo, true, Some(sha)), None);
    assert_eq!(refused(&bravo, false, None), None);
    assert_eq!(refused(&LaunchedBy::Local, true, None), None);
    // A paired phone has no checkout: this computer's branch is its base.
    assert_eq!(refused(&peer("d-phone"), true, None), None);
}
