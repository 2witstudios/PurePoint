#![cfg(unix)]

//! `pu effort`, `pu mode`, `pu setting`, `pu sessions`, `pu redo` and `pu action`
//! against an isolated daemon and a stand-in ACP agent.

use std::path::Path;
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_engine::test_isolation;
use pu_engine::{engine::Engine, ipc_server::IpcServer};
use serde_json::Value;

const ACP_AGENT: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true,\"sessionCapabilities\":{\"list\":{}}}}}" ;;
    *'"session/list"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessions\":[{\"sessionId\":\"ses_here\",\"cwd\":\"$PWD\",\"title\":\"Fix the parser\"},{\"sessionId\":\"ses_away\",\"cwd\":\"/elsewhere\",\"title\":\"Other\"}]}}" ;;
    *'"session/new"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_here\",\"modes\":{\"currentModeId\":\"default\",\"availableModes\":[{\"id\":\"default\",\"name\":\"Ask\"},{\"id\":\"bypassPermissions\",\"name\":\"Bypass\"}]}}}" ;;
    *'"session/set_mode"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}" ;;
    *'"session/prompt"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

async fn cli(socket: &Path, root: &Path, args: &[&str]) -> (i32, Value) {
    let output = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            test_isolation::home(),
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(socket)
        .arg("--project")
        .arg(root)
        .args(args)
        .arg("--json")
        .output(),
    )
    .await
    .expect("CLI completed")
    .unwrap();
    let status = output.status.code().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let response = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (status, response)
}

#[tokio::test]
async fn given_a_chat_agent_should_drive_its_controls_from_the_cli() {
    // given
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
        &["spawn", "--root", "--name", "Fake", "--agent", "test-agent"],
    )
    .await;
    assert_eq!(status, 0, "{spawned:?}");
    let agent = spawned["agent_id"].as_str().unwrap();

    // when / then: the agent's own sessions in this worktree only
    let (status, sessions) = cli(&socket, &root, &["sessions", agent]).await;
    assert_eq!(status, 0, "{sessions:?}");
    assert_eq!(sessions["result"]["type"], "sessions");
    let listed = sessions["result"]["sessions"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{sessions:?}");
    assert_eq!(listed[0]["id"], "ses_here");
    assert_eq!(listed[0]["label"], "Fix the parser");

    // an action the agent does not offer is refused, not emulated
    let (status, redo) = cli(&socket, &root, &["redo", agent]).await;
    assert_ne!(status, 0);
    assert_eq!(redo["code"], "NOT_SUPPORTED", "{redo:?}");
    let (status, _) = cli(&socket, &root, &["action", agent, r#"{"type":"teleport"}"#]).await;
    assert_ne!(status, 0);

    // nothing to choose is shown as empty lists
    let (status, efforts) = cli(&socket, &root, &["effort", agent]).await;
    assert_eq!(status, 0, "{efforts:?}");
    assert_eq!(efforts["efforts"], Value::Array(Vec::new()));

    // A chat that asks before each command is moved on by
    // changing its permission mode, not by approving one prompt at a time.
    let (status, modes) = cli(&socket, &root, &["mode", agent]).await;
    assert_eq!(status, 0, "{modes:?}");
    assert_eq!(modes["current_mode"], "default", "{modes:?}");
    assert_eq!(modes["modes"][1]["id"], "bypassPermissions", "{modes:?}");
    let (status, set) = cli(&socket, &root, &["mode", agent, "bypassPermissions"]).await;
    assert_eq!(status, 0, "{set:?}");
    assert_eq!(set["mode"], "bypassPermissions", "{set:?}");
    // The agent's answer sets it: asked again until it has.
    let mut modes = Value::Null;
    for _ in 0..50 {
        modes = cli(&socket, &root, &["mode", agent]).await.1;
        if modes["current_mode"] == "bypassPermissions" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(modes["current_mode"], "bypassPermissions", "{modes:?}");
    let (status, _) = cli(&socket, &root, &["mode", agent, "teleport"]).await;
    assert_ne!(status, 0, "a mode the agent does not offer is refused");

    let (status, settings) = cli(&socket, &root, &["setting", agent]).await;
    assert_eq!(status, 0, "{settings:?}");
    assert_eq!(settings["settings"], Value::Array(Vec::new()));
    let (status, set) = cli(&socket, &root, &["setting", agent, "fast_mode", "true"]).await;
    assert_ne!(status, 0);
    assert_eq!(set["code"], "NOT_SUPPORTED", "{set:?}");

    server.abort();
}
