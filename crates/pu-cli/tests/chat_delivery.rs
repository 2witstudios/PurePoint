#![cfg(unix)]

use std::path::Path;
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_engine::test_isolation;
use pu_engine::{engine::Engine, ipc_server::IpcServer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const ACP_AGENT: &str = r#"
printf '%s' "$PU_RUN_ID" > "$PU_AGENT_ID.run"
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

/// Each `pu` call's budget. Above the engine's own bound on a first message,
/// which waits up to 20 s for the agent's background start
/// (`WAIT_FOR_BACKGROUND_START` in pu-engine's `chat.rs`), so a slow start is
/// not a failure here; equal to the CLI's own request timeout (MESH-ISSUE.69).
const CLI_BUDGET: Duration = Duration::from_secs(30);

async fn cli(socket: &Path, root: &Path, args: &[&str]) -> (i32, Value) {
    cli_of("", socket, root, args).await
}

/// As from a shell of the agent run `run_id`.
async fn cli_of(run_id: &str, socket: &Path, root: &Path, args: &[&str]) -> (i32, Value) {
    let output = tokio::time::timeout(
        CLI_BUDGET,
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
        .env("PU_RUN_ID", run_id)
        .output(),
    )
    .await
    .unwrap_or_else(|_| panic!("pu {args:?} did not finish within {CLI_BUDGET:?}"))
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
        let mut reader = BufReader::new(reader);
        let mut daemon = UnixStream::connect(&upstream).await.unwrap();
        let mut identified = false;
        let request = loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            daemon.write_all(line.as_bytes()).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["type"] != "identify" {
                break request;
            }
            identified = true;
        };
        let mut reply = String::new();
        BufReader::new(daemon).read_line(&mut reply).await.unwrap();
        if request["type"] == "conversation_submit" {
            assert!(identified);
            assert_eq!(request["follow_up"], true);
            assert!(request.get("follow_up_turn_id").is_none());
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
    let engine = Engine::with_project_registry(registry).unwrap();
    // Its agents have runs, which is how it knows them.
    engine.init_engine_state(&root.join("state")).await.unwrap();
    let server = IpcServer::bind(&socket, engine).unwrap();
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
    let target = spawned["agent_id"].as_str().unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "x"],
    ] {
        let mut git =
            tokio::process::Command::from(test_isolation::program("git", test_isolation::home()));
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let status = git.args(args).current_dir(&root).status().await.unwrap();
        assert!(status.success());
    }
    let sender = ["spawn", "--name", "managed-sender", "--agent", "test-agent"];
    let (status, sender) = cli(&socket, &root, &sender).await;
    assert_eq!(status, 0, "{sender:?}");
    let (sender, worktree) = (&sender["agent_id"], &sender["worktree_id"]);
    let manifest = pu_core::manifest::read_manifest(&root).unwrap();
    let path = &manifest.worktrees[worktree.as_str().unwrap()].path;
    let run_file = Path::new(path).join(format!("{}.run", sender.as_str().unwrap()));
    let started = tokio::time::Instant::now();
    let run = loop {
        match std::fs::read_to_string(&run_file) {
            Ok(run) if !run.is_empty() => break run,
            _ if started.elapsed() > CLI_BUDGET => panic!("the sender never started"),
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    let cli =
        async |socket: &Path, root: &Path, args: &[&str]| cli_of(&run, socket, root, args).await;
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
    assert_eq!(missing["state"], "uncertain");
    let request_id = missing["request_id"].as_str().unwrap();
    let (status, first) = cli(
        &socket,
        &root,
        &["send", target, "needs approval", "--request-id", request_id],
    )
    .await;
    assert_eq!(status, 0, "{first:?}");
    let (status, second) = cli(&socket, &root, &["send", target, "ordinary prompt"]).await;
    assert_eq!(status, 0, "{second:?}");
    assert_eq!(second["status"], "ok");
    assert_eq!(second["state"], "queued");
    assert_ne!(first["message_id"], second["message_id"]);
    let second_request_id = second["request_id"].as_str().unwrap();
    let (status, steered) = cli(
        &socket,
        &root,
        &[
            "send",
            target,
            "explicit steer",
            "--steer",
            "--request-id",
            "explicit-steer",
        ],
    )
    .await;
    assert_eq!(status, 0, "{steered:?}");
    assert_eq!(steered["state"], "queued");
    assert_eq!(steered["steer_outcome"], "queued_for_next_turn");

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
        &[
            "wait",
            target,
            "--request-id",
            second_request_id,
            "--timeout",
            "1",
        ],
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
    let (status, waited_steer) = cli(
        &socket,
        &root,
        &[
            "wait",
            target,
            "--request-id",
            "explicit-steer",
            "--timeout",
            "5",
        ],
    )
    .await;
    assert_eq!(status, 0, "{waited_steer:?}");
    assert_eq!(
        waited_steer["delivery"]["message_id"],
        steered["message_id"]
    );
    assert_eq!(waited_steer["delivery"]["turn_id"], steered["turn_id"]);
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
    assert_eq!(receipt["status"], "ok");
    assert_eq!(receipt["state"], "failed");
    assert_eq!(receipt["message_id"], first["message_id"]);
    let (status, history) = cli(&socket, &root, &["read", target]).await;
    assert_eq!(status, 0, "{history:?}");
    let user_records: Vec<_> = history["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["kind"] == "user")
        .collect();
    assert_eq!(user_records.len(), 3);
    assert_eq!(user_records[0]["text"], "needs approval");
    assert_eq!(user_records[1]["text"], "ordinary prompt");
    assert_eq!(user_records[2]["text"], "explicit steer");
    assert_eq!(
        user_records[0]["sender"],
        json!({
            "source": "managed_agent", "id": sender, "name": "managed-sender", "worktree_id": worktree
        })
    );
    let (status, _) = cli(&socket, &root, &["kill", "--agent", target]).await;
    assert_eq!(status, 0);
    server.abort();
}

// This peer speaks the daemon's newline-delimited wire protocol. Script the
// exact requests so unexpected fallback or a second mutation fails the test.
async fn wire_cli(args: &[&str], script: &[(&str, Value)]) -> std::process::Output {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let health = (
        "health",
        json!({
            "type": "health_report", "protocol_version": pu_core::protocol::PROTOCOL_VERSION, "pid": 1,
            "uptime_seconds": 0, "projects": [], "agent_count": 1,
        }),
    );
    let mut replies = std::iter::once(&health).chain(script);
    let child = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        temp.path(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(socket)
    .args(args)
    .kill_on_drop(true)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    let result = async {
        let mut command = Box::pin(child.wait_with_output());
        loop {
            tokio::select! {
                output = &mut command => {
                    assert_eq!(replies.next(), None, "missing IPC request for {args:?}");
                    return output.unwrap();
                }
                connection = listener.accept() => {
                    let (stream, _) = connection.unwrap();
                    let (reader, mut writer) = stream.into_split();
                    let mut line = String::new();
                    BufReader::new(reader).read_line(&mut line).await.unwrap();
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let (expected, reply) = replies.next()
                        .unwrap_or_else(|| panic!("unexpected request: {request}"));
                    assert_eq!(request["type"], *expected);
                    if *expected == "conversation_submit" {
                        assert_eq!(
                            request.get("follow_up").and_then(Value::as_bool),
                            (!args.contains(&"--queue")).then_some(true)
                        );
                    }
                    let mut reply = reply.clone();
                    if *expected == "conversation_submit" && reply["type"] == "conversation_receipt" {
                        assert!(request["request_id"].is_string());
                        reply["delivery"]["request_id"] = request["request_id"].clone();
                    }
                    writer.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), result)
        .await
        .expect("scripted CLI completed")
}

fn unknown_route(route: &str) -> Value {
    json!({
        "type": "error", "code": "PARSE_ERROR",
        "message": format!("unknown variant `{route}`, expected one of `health`, `conversation_send`, `input` at line 1 column 2"),
    })
}

#[tokio::test]
async fn given_a_legacy_v17_daemon_should_label_untracked_chat_and_refuse_exact_operations() {
    let submit = ("conversation_submit", unknown_route("conversation_submit"));
    let send = (
        "conversation_send",
        json!({"type": "conversation_sent", "agent_id": "ag-chat", "turn_id": "legacy-turn"}),
    );
    let output = wire_cli(
        &["send", "ag-chat", "hello"],
        &[submit.clone(), send.clone()],
    )
    .await;
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("untracked"), "{text}");
    let output = wire_cli(
        &["send", "ag-chat", "hello", "--json"],
        &[submit.clone(), send],
    )
    .await;
    assert!(output.status.success(), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "ok");
    assert_eq!(value["state"], "untracked");
    assert_eq!(value["turn_id"], "legacy-turn");
    assert!(value.get("request_id").is_none());

    let explicit = wire_cli(
        &[
            "send",
            "ag-chat",
            "hello",
            "--request-id",
            "exact",
            "--json",
        ],
        &[submit],
    )
    .await;
    let wait = wire_cli(
        &["wait", "ag-chat", "--request-id", "exact", "--json"],
        &[(
            "conversation_delivery",
            unknown_route("conversation_delivery"),
        )],
    )
    .await;
    for output in [explicit, wait] {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["code"], "TRACKED_DELIVERY_UNSUPPORTED");
    }
}

#[tokio::test]
async fn given_queue_option_should_request_a_distinct_next_turn() {
    let output = wire_cli(
        &["send", "ag-chat", "after this turn", "--queue", "--json"],
        &[("conversation_submit", json!({
            "type": "conversation_receipt", "agent_id": "ag-chat", "requests": [],
            "delivery": { "state": "queued", "acknowledged": false, "message_id": "message-1", "turn_id": "turn-1" },
        }))],
    ).await;
    assert!(output.status.success(), "{output:?}");
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["turn_id"], "turn-1");
    assert_eq!(receipt["state"], "queued");
}

#[tokio::test]
async fn given_an_inbox_receipt_should_finish_wait_without_a_receiving_turn() {
    let output = wire_cli(
        &["wait", "ag-chat", "--request-id", "inbox", "--json"],
        &[(
            "conversation_delivery",
            json!({
                "type": "conversation_receipt", "agent_id": "ag-chat", "requests": [],
                "delivery": {
                    "request_id": "inbox", "state": "accepted", "acknowledged": true,
                    "native_inbox_accepted": true, "message_id": "user-1", "turn_id": "reserved",
                },
            }),
        )],
    )
    .await;
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["state"], "handed_off");
    assert_eq!(result["delivery"]["state"], "accepted");
    assert!(result["delivery"].get("accepted_turn_id").is_none());
}

#[tokio::test]
async fn given_receipt_states_should_display_the_observed_delivery_and_exact_ids() {
    for (state, acknowledged, expected) in [
        ("queued", false, "Queued"),
        ("starting", false, "Awaiting agent acknowledgement"),
        ("accepted", true, "Accepted"),
        ("completed", true, "Completed"),
        ("failed", false, "Failed"),
        ("interrupted", true, "Interrupted"),
        ("withdrawn", false, "Withdrawn"),
        ("uncertain", false, "Delivery unknown"),
    ] {
        let output = wire_cli(
            &["send", "ag-chat", "hello", "--request-id", "exact"],
            &[("conversation_submit", json!({
                "type": "conversation_receipt", "agent_id": "ag-chat", "requests": [],
                "delivery": { "state": state, "acknowledged": acknowledged, "message_id": "message-1", "turn_id": "turn-1" },
            }))],
        )
        .await;
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.starts_with(expected), "{text}");
        assert!(text.contains("request exact"), "{text}");
        assert!(text.contains("message message-1"), "{text}");
        assert!(text.contains("turn turn-1"), "{text}");
    }
}

#[tokio::test]
async fn given_legacy_terminal_or_other_submit_error_should_only_fall_back_when_safe() {
    let not_chat = json!({"type": "error", "code": "NOT_A_CHAT", "message": "terminal agent"});
    let output = wire_cli(
        &["send", "ag-pty", "hello", "--no-enter", "--json"],
        &[
            ("conversation_submit", unknown_route("conversation_submit")),
            ("conversation_send", not_chat.clone()),
            ("input", json!({"type": "ok"})),
        ],
    )
    .await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"status": "ok", "agent_id": "ag-pty"})
    );

    for (args, reply) in [
        (
            &["send", "ag-chat", "hello", "--json"][..],
            unknown_route("some_other_route"),
        ),
        (
            &["send", "ag-chat", "hello", "--json"][..],
            json!({"type": "error", "code": "REQUEST_CONFLICT", "message": "different payload"}),
        ),
        (
            &["send", "ag-pty", "hello", "--request-id", "exact", "--json"][..],
            not_chat,
        ),
    ] {
        let output = wire_cli(args, &[("conversation_submit", reply.clone())]).await;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["code"], reply["code"]);
    }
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
        &[
            "spawn",
            "--root",
            "--name",
            "Fake",
            "--agent",
            "test-claude",
        ],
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
