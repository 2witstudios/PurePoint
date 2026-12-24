//! The real `pu-engine` binary: single instance, health over the platform
//! transport, and `--parent-pid`. Runs on every platform.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn engine(home: &Path, socket: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu-engine"),
        home,
    ));
    command
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn send(socket: &Path, request: &Request) -> std::io::Result<Response> {
    let stream = pu_transport::connect(&Endpoint::for_socket(socket)?).await?;
    let (reader, mut writer) = stream.into_split();
    let line = serde_json::to_string(request)? + "\n";
    writer.write_all(line.as_bytes()).await?;
    let mut reply = String::new();
    BufReader::new(reader).read_line(&mut reply).await?;
    Ok(serde_json::from_str(&reply)?)
}

async fn wait_healthy(socket: &Path, process: &mut tokio::process::Child) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(
                process.try_wait().unwrap().is_none(),
                "daemon exited before serving"
            );
            if let Ok(Response::HealthReport { .. }) = send(socket, &Request::Health).await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon never answered health");
}

/// A long-lived child to stand in for the app that launched the daemon.
fn sleeper() -> std::process::Child {
    #[cfg(windows)]
    let mut command = {
        let mut c = std::process::Command::new("ping");
        c.args(["-n", "60", "127.0.0.1"]);
        c
    };
    #[cfg(unix)]
    let mut command = {
        let mut c = std::process::Command::new("sleep");
        c.arg("60");
        c
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_running_daemon_second_instance_should_exit_with_already_running() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;

    let second = engine(home.path(), &socket).output().await.unwrap();
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("already running"), "{stderr}");
    // The first daemon keeps its endpoint.
    assert!(matches!(
        send(&socket, &Request::Health).await.unwrap(),
        Response::HealthReport { .. }
    ));

    send(&socket, &Request::Shutdown).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), first.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    assert!(!socket.with_extension("sock.pid").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_parent_pid_should_exit_within_two_seconds_of_parent_death() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let mut parent = sleeper();
    let mut daemon = engine(home.path(), &socket)
        .arg("--managed")
        .arg("--parent-pid")
        .arg(parent.id().to_string())
        .spawn()
        .unwrap();
    wait_healthy(&socket, &mut daemon).await;

    parent.kill().unwrap();
    parent.wait().unwrap();
    let died = Instant::now();
    // Unix polls every 2 s; Windows waits on the handle.
    let budget = if cfg!(windows) {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(5)
    };
    let status = tokio::time::timeout(budget, daemon.wait())
        .await
        .unwrap_or_else(|_| {
            panic!(
                "daemon still running {:?} after parent died",
                died.elapsed()
            )
        })
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_daemon_crash_should_reopen_running_chats_and_keep_delivering_held_work() {
    use pu_core::conversation::{Snapshot, TurnStatus};
    use pu_core::types::AgentMode;

    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let project_root = project.display().to_string();
    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: project_root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let fake = home.path().join("agent.sh");
    std::fs::write(&fake, r#"
while IFS= read -r frame; do
  printf '%s\n' "$frame" >> "$PU_AGENT_ID.input"
  case "$frame" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"native"}}' ;;
    *'"session/load"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"native"}}' ;;
    *'"session/prompt"'*)
      case "$frame" in
        *'in progress'*) ;;
        *) id=$(printf '%s\n' "$frame" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
           printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
      esac ;;
  esac
done
"#).unwrap();
    std::fs::write(project.join(".pu/config.yaml"), format!(
        "agents:\n  fake:\n    name: fake\n    command: /bin/sh {}\n    driver: acp\n    mode: chat\n",
        fake.display()
    )).unwrap();

    let request: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": project_root, "agent": "fake", "name": "Fake",
        "prompt": "", "root": true, "mode": AgentMode::Chat
    }))
    .unwrap();
    let spawn = || async {
        let Response::SpawnResult { agent_id, .. } = send(&socket, &request).await.unwrap() else {
            panic!("fake ACP should be recorded");
        };
        agent_id
    };
    let running = spawn().await;
    let stopped = spawn().await;
    let also_running = spawn().await;
    let input =
        |id: &str| std::fs::read_to_string(project.join(format!("{id}.input"))).unwrap_or_default();
    let store = project.join(format!(".pu/conversations/{running}.json"));
    let saved = || {
        std::fs::read(&store)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok())
    };

    wait_for(|| {
        input(&running).contains("session/new")
            && input(&stopped).contains("session/new")
            && input(&also_running).contains("session/new")
    })
    .await;
    let Response::SuspendResult { suspended } = send(
        &socket,
        &Request::Suspend {
            project_root,
            target: pu_core::protocol::SuspendTarget::Agent(stopped.clone()),
        },
    )
    .await
    .unwrap() else {
        panic!("stopped chat should suspend");
    };
    assert_eq!(suspended, std::slice::from_ref(&stopped));
    let stopped_frames = input(&stopped);
    for text in ["in progress", "queued before crash", "queued second"] {
        assert!(matches!(
            send(
                &socket,
                &Request::ConversationSend {
                    expected_session_id: None,
                    agent_id: running.clone(),
                    text: text.into(),
                    attachments: Vec::new(),
                    mentions: Vec::new(),
                }
            )
            .await
            .unwrap(),
            Response::ConversationSent { .. }
        ));
    }
    wait_for(|| saved().is_some_and(|s| s.is_running() && s.queued.len() == 2)).await;
    first.kill().await.unwrap();

    let mut restarted = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut restarted).await;
    // Wait for recovery without reading or subscribing to the chat.
    wait_for(|| {
        input(&running).contains("session/load") && input(&also_running).contains("session/load")
    })
    .await;
    let last_frame = |id: &str| {
        std::fs::metadata(project.join(format!("{id}.input")))
            .unwrap()
            .modified()
            .unwrap()
    };
    let a = last_frame(&running);
    let b = last_frame(&also_running);
    assert!(
        a.duration_since(b)
            .or_else(|_| b.duration_since(a))
            .unwrap()
            >= Duration::from_millis(500),
        "daemons should stagger restores"
    );

    wait_for(|| {
        saved().is_some_and(|s| {
            s.queued.is_empty()
                && s.turn
                    .as_ref()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
    })
    .await;
    let Response::Conversation { snapshot, .. } = send(
        &socket,
        &Request::ConversationGet {
            queue_preview: false,
            agent_id: running.clone(),
            limit: None,
            before_item_id: None,
        },
    )
    .await
    .unwrap() else {
        panic!("restored chat should have a snapshot");
    };
    assert_eq!(snapshot.thread.native_session_id.as_deref(), Some("native"));
    assert_eq!(
        snapshot.turn.as_ref().map(|t| t.status),
        Some(TurnStatus::Completed)
    );
    assert!(snapshot.queued.is_empty());
    send(&socket, &Request::Shutdown).await.unwrap();
    assert!(restarted.wait().await.unwrap().success());
    assert_eq!(input(&running).matches("session/new").count(), 1);
    let frames = input(&running);
    let prompts: Vec<_> = frames
        .lines()
        .filter(|frame| frame.contains("session/prompt"))
        .collect();
    assert_eq!(prompts.len(), 3);
    assert!(prompts[0].contains("in progress"));
    assert!(prompts[1].contains("queued before crash"));
    assert!(prompts[2].contains("queued second"));
    assert_eq!(input(&stopped), stopped_frames);
    assert_eq!(input(&also_running).matches("session/new").count(), 1);
    assert!(!input(&also_running).contains("session/prompt"));
}

#[cfg(unix)]
async fn wait_for(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("agent reached expected state");
}
