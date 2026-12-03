#![cfg(unix)]

use std::path::Path;
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_engine::{engine::Engine, ipc_server::IpcServer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const ACP_AGENT: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1}}" ;;
    *'"session/new"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"test-session\"}}" ;;
    *'"session/prompt"'*'approval'*)
      pending=$id
      echo '{"jsonrpc":"2.0","id":"approve-test","method":"session/request_permission","params":{"sessionId":"test-session","toolCall":{"toolCallId":"t1","kind":"execute","title":"pwd"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}' ;;
    *'"approve-test"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$pending,\"result\":{\"stopReason\":\"max_tokens\"}}" ;;
    *'"session/prompt"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

async fn cli(socket: &Path, root: &Path, args: &[&str]) -> (i32, Value) {
    let output = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"))
            .arg("--socket")
            .arg(socket)
            .arg("--project")
            .arg(root)
            .args(args)
            .arg("--json")
            .env("PU_AGENT_ID", "ag-sender")
            .output(),
    )
    .await
    .expect("CLI completed")
    .unwrap();
    let status = output.status.code().unwrap();
    let response = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{args:?}: {error}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (status, response)
}

/// Forward requests normally, dropping the first submission reply after
/// the isolated daemon produced its durable receipt.
async fn drop_receipt(listener: UnixListener, upstream: std::path::PathBuf) {
    loop {
        let (client, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = client.into_split();
        let mut request = String::new();
        BufReader::new(reader)
            .read_line(&mut request)
            .await
            .unwrap();
        let mut daemon = UnixStream::connect(&upstream).await.unwrap();
        daemon.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        BufReader::new(daemon).read_line(&mut reply).await.unwrap();
        let request: Value = serde_json::from_str(&request).unwrap();
        if request["type"] == "conversation_submit" {
            let receipt: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(receipt["type"], "conversation_receipt");
            return;
        }
        writer.write_all(reply.as_bytes()).await.unwrap();
    }
}

#[tokio::test]
async fn given_managed_send_receipts_should_track_distinct_turns_and_expose_sender_and_limits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonical().unwrap();
    let socket = root.join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let server =
        IpcServer::bind(&socket, Engine::with_project_registry(registry).unwrap()).unwrap();
    let server = tokio::spawn(async move { server.run().await.unwrap() });
    assert_eq!(cli(&socket, &root, &["init"]).await.0, 0);
    let script = root.join("agent.sh");
    std::fs::write(&script, ACP_AGENT).unwrap();
    std::fs::write(
        root.join(".pu/config.yaml"),
        format!(
            "agents:\n  test-agent:\n    name: test-agent\n    command: /bin/sh {}\n    driver: acp\n    mode: chat\n",
            script.display()
        ),
    )
    .unwrap();
    let (status, spawned) = cli(
        &socket,
        &root,
        &["spawn", "--root", "--agent", "test-agent"],
    )
    .await;
    assert_eq!(status, 0, "{spawned:?}");
    let target = spawned["agent_id"].as_str().unwrap();
    pu_core::manifest::update_manifest(&root, |mut manifest| {
        let entry = serde_json::from_value(json!({
            "id": "wt-sender", "name": "sender-worktree", "path": root,
            "branch": "pu/sender", "status": "active", "createdAt": "2026-10-10T00:00:00Z",
            "agents": {"ag-sender": {
                "id": "ag-sender", "name": "Managed sender", "agentType": "codex",
                "status": "running", "startedAt": "2026-10-10T00:00:00Z",
            }}
        }))
        .unwrap();
        manifest.worktrees.insert("wt-sender".into(), entry);
        manifest
    })
    .unwrap();
    let interrupted_socket = root.join("drop.sock");
    let listener = UnixListener::bind(&interrupted_socket).unwrap();
    let proxy = tokio::spawn(drop_receipt(listener, socket.clone()));
    let (status, missing) = cli(
        &interrupted_socket,
        &root,
        &["send", target, "needs approval"],
    )
    .await;
    proxy.await.unwrap();
    assert_ne!(status, 0);
    assert_eq!(missing["status"], "unknown");
    let request_id = missing["request_id"].as_str().unwrap();
    let (status, first) = cli(
        &socket,
        &root,
        &["send", target, "needs approval", "--request-id", request_id],
    )
    .await;
    assert_eq!(status, 0, "{first:?}");
    let (status, second) = cli(
        &socket,
        &root,
        &["send", target, "ordinary prompt", "--request-id", "second"],
    )
    .await;
    assert_eq!(status, 0, "{second:?}");
    assert_eq!(second["state"], "queued");
    assert_ne!(first["message_id"], second["message_id"]);

    let (status, wait) = cli(
        &socket,
        &root,
        &["wait", target, "--request-id", request_id, "--timeout", "5"],
    )
    .await;
    assert_eq!(status, 3, "{wait:?}");
    assert_eq!(wait["delivery"]["state"], "accepted");
    assert_eq!(wait["requests"][0]["turn_id"], first["turn_id"]);
    let (status, wait) = cli(
        &socket,
        &root,
        &["wait", target, "--request-id", "second", "--timeout", "1"],
    )
    .await;
    assert_eq!(status, 124, "{wait:?}");
    assert_eq!(wait["delivery"]["state"], "queued");

    assert_eq!(cli(&socket, &root, &["approve", target]).await.0, 0);
    let turn_id = second["turn_id"].as_str().unwrap();
    let (status, wait) = cli(
        &socket,
        &root,
        &["wait", target, "--turn", turn_id, "--timeout", "5"],
    )
    .await;
    assert_eq!(status, 0, "{wait:?}");
    let (status, wait) = cli(
        &socket,
        &root,
        &["wait", target, "--request-id", request_id],
    )
    .await;
    assert_eq!(status, 1, "{wait:?}");
    assert_eq!(wait["delivery"]["stop_reason"], "max_tokens");

    let (status, receipt) = cli(
        &socket,
        &root,
        &["send", target, "needs approval", "--request-id", request_id],
    )
    .await;
    assert_eq!(status, 0, "{receipt:?}");
    assert_eq!(receipt["message_id"], first["message_id"]);
    let (status, history) = cli(&socket, &root, &["read", target]).await;
    assert_eq!(status, 0, "{history:?}");
    let user_records: Vec<_> = history["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["kind"] == "user")
        .collect();
    assert_eq!(user_records.len(), 2);
    assert_eq!(user_records[0]["text"], "needs approval");
    assert_eq!(
        user_records[0]["sender"],
        json!({
            "source": "managed_agent", "id": "ag-sender", "name": "Managed sender", "worktree_id": "wt-sender"
        })
    );
    let (status, _) = cli(&socket, &root, &["kill", "--agent", target]).await;
    assert_eq!(status, 0);
    server.abort();
}

#[tokio::test]
async fn given_claude_asks_before_streaming_should_wait_for_the_receiving_turn_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonical().unwrap();
    let socket = root.join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let server =
        IpcServer::bind(&socket, Engine::with_project_registry(registry).unwrap()).unwrap();
    let server = tokio::spawn(async move { server.run().await.unwrap() });
    assert_eq!(cli(&socket, &root, &["init"]).await.0, 0);
    let script = root.join("agent.sh");
    std::fs::write(
        &script,
        r#"
while IFS= read -r line; do
  case "$line" in
    *'"request_id":"pu-init"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"pu-init","response":{}}}' ;;
    *'needs approval'*)
      echo '{"type":"control_request","request_id":"first-permission","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"pwd"}}}' ;;
    *'needs an answer'*)
      echo '{"type":"control_request","request_id":"first-question","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Continue?","options":[{"label":"Yes"}]}]}}}' ;;
    *'"type":"control_response"'*)
      echo '{"type":"result","subtype":"success","is_error":false}' ;;
  esac
done
"#,
    )
    .unwrap();
    std::fs::write(
        root.join(".pu/config.yaml"),
        format!(
            "agents:\n  test-claude:\n    name: test-claude\n    command: /bin/sh {}\n    driver: claude\n    mode: chat\n",
            script.display(),
        ),
    )
    .unwrap();
    let (status, spawned) = cli(
        &socket,
        &root,
        &["spawn", "--root", "--agent", "test-claude"],
    )
    .await;
    assert_eq!(status, 0, "{spawned:?}");
    let target = spawned["agent_id"].as_str().unwrap();
    let (status, first) = cli(
        &socket,
        &root,
        &["send", target, "needs approval", "--request-id", "first"],
    )
    .await;
    assert_eq!(status, 0, "{first:?}");
    let (status, second) = cli(
        &socket,
        &root,
        &["send", target, "needs an answer", "--request-id", "second"],
    )
    .await;
    assert_eq!(status, 0, "{second:?}");

    let (status, blocked) = cli(
        &socket,
        &root,
        &["wait", target, "--request-id", "first", "--timeout", "2"],
    )
    .await;
    assert_eq!(status, 3, "{blocked:?}");
    assert_eq!(blocked["delivery"]["state"], "accepted");
    assert_eq!(blocked["requests"][0]["kind"], "command");
    assert_eq!(blocked["requests"][0]["turn_id"], first["turn_id"]);
    let (status, queued) = cli(
        &socket,
        &root,
        &["wait", target, "--request-id", "second", "--timeout", "1"],
    )
    .await;
    assert_eq!(status, 124, "{queued:?}");
    assert_eq!(queued["delivery"]["state"], "queued");
    assert_eq!(queued["requests"], json!([]));

    assert_eq!(cli(&socket, &root, &["approve", target]).await.0, 0);
    let (status, blocked) = cli(
        &socket,
        &root,
        &["wait", target, "--request-id", "second", "--timeout", "2"],
    )
    .await;
    assert_eq!(status, 3, "{blocked:?}");
    assert_eq!(blocked["delivery"]["state"], "accepted");
    assert_eq!(blocked["requests"][0]["kind"], "question");
    assert_eq!(blocked["requests"][0]["turn_id"], second["turn_id"]);
    assert_eq!(
        cli(
            &socket,
            &root,
            &["wait", target, "--request-id", "first", "--timeout", "2"]
        )
        .await
        .0,
        0
    );
    assert_eq!(cli(&socket, &root, &["kill", "--agent", target]).await.0, 0);
    server.abort();
}
