#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{PROTOCOL_VERSION, Response};
use pu_engine::test_isolation;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

async fn local_clean(local_reply: Value) -> std::process::Output {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonical().unwrap();
    let socket = root.join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (observed, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = client.into_split();
            let mut line = String::new();
            BufReader::new(reader).read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            let response = match request["type"].as_str().unwrap() {
                "health" => serde_json::to_value(Response::HealthReport {
                    daemon_version: None,
                    home_scope: None,
                    protocol_version: PROTOCOL_VERSION,
                    pid: 1,
                    uptime_seconds: 0,
                    projects: vec![],
                    agent_count: 0,
                    machine_id: None,
                    machine_identity_error: None,
                })
                .unwrap(),
                "delete_worktree" => json!({
                    "type": "delete_worktree_result", "worktree_id": "wt-one",
                    "killed_agents": [], "branch_deleted": true,
                    "remote_deleted": true, "directory_removed": true
                }),
                "delete_worktree_local" => local_reply.clone(),
                other => panic!("unexpected CLI request {other}"),
            };
            observed.send(request).unwrap();
            writer
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            test_isolation::home(),
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(&socket)
        .arg("--project")
        .arg(&root)
        .env("PU_ENGINE_PATH", root.join("no-engine"))
        .args(["clean", "--worktree", "wt-one", "--local-only", "--json"])
        .output(),
    )
    .await
    .unwrap()
    .unwrap();
    server.abort();
    let requests = std::iter::from_fn(|| requests.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0]["type"], "health");
    assert_eq!(
        requests[1],
        json!({"type":"delete_worktree_local","project_root":root,"worktree_id":"wt-one"})
    );
    output
}

#[tokio::test]
async fn given_old_daemon_local_only_clean_should_refuse_without_falling_back() {
    let output = local_clean(json!({
        "type": "error", "code": "PARSE_ERROR",
        "message": "unknown variant `delete_worktree_local`"
    }))
    .await;
    assert!(!output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    assert_eq!(reply["code"], "NOT_SUPPORTED");
}

#[tokio::test]
async fn given_a_removed_directory_and_manifest_error_should_report_partial_json_and_fail() {
    let error =
        "The directory was removed. Resolve the manifest error and retry the same removal option.";
    let expected = json!({
        "type": "delete_worktree_result", "worktree_id": "wt-one",
        "killed_agents": [], "branch_deleted": false, "remote_deleted": false,
        "directory_removed": true, "error": error
    });
    let output = local_clean(expected.clone()).await;
    assert!(!output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        expected
    );
}
