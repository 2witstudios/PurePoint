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
        .handle_request(spawn(&root, "o-same", "sleep 30"))
        .await;
    let second = engine
        .handle_request(spawn(&root, "o-same", "sleep 30"))
        .await;
    assert_eq!(agent_of(&first), agent_of(&second));
    let manifest = pu_core::manifest::read_manifest(std::path::Path::new(&root)).unwrap();
    assert_eq!(manifest.all_agents().len(), 1, "one launch");

    // The same ID for another request is a conflict, not a launch.
    let other = engine
        .handle_request(spawn(&root, "o-same", "sleep 31"))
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
