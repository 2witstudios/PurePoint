#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{PROTOCOL_VERSION, Response};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

#[tokio::test]
async fn given_old_daemon_local_only_clean_should_refuse_without_falling_back() {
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
                    protocol_version: PROTOCOL_VERSION,
                    pid: 1,
                    uptime_seconds: 0,
                    projects: vec![],
                    agent_count: 0,
                })
                .unwrap(),
                "delete_worktree" => json!({
                    "type": "delete_worktree_result", "worktree_id": "wt-one",
                    "killed_agents": [], "branch_deleted": true,
                    "remote_deleted": true, "directory_removed": true
                }),
                _ => json!({
                    "type": "error", "code": "PARSE_ERROR",
                    "message": "unknown variant `delete_worktree_local`"
                }),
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
        tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"))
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
    assert!(!output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    assert_eq!(reply["code"], "NOT_SUPPORTED");
    assert_eq!(requests.try_recv().unwrap()["type"], "health");
    assert_eq!(
        requests.try_recv().unwrap(),
        json!({"type":"delete_worktree_local","project_root":root,"worktree_id":"wt-one"})
    );
    assert!(requests.try_recv().is_err());
}
