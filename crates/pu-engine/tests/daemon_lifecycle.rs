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

/// MESH-ISSUE.108: a program the killed daemon was starting still holds its
/// lock. Exiting as "already running" would leave the machine without one.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_killed_daemons_lock_still_held_the_next_should_wait_and_start() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    first.kill().await.unwrap();
    let lock = std::fs::File::open(home.path().join(".pu/daemon.sock.lock")).unwrap();
    // A program the daemon was starting as it was killed can hold it a moment longer.
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(error) = lock.try_lock() {
        let held = matches!(error, std::fs::TryLockError::WouldBlock);
        assert!(held && Instant::now() < deadline, "{error}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut next = engine(home.path(), &socket).spawn().unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(next.try_wait().unwrap().is_none(), "it waits for the lock");
    drop(lock);
    wait_healthy(&socket, &mut next).await;
    next.kill().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_log_that_cannot_be_emptied_should_say_so_and_start() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    // Nothing that can be emptied.
    std::fs::create_dir_all(home.path().join(".pu/daemon.log")).unwrap();
    let mut daemon = engine(home.path(), &socket).spawn().unwrap();
    let mut said = BufReader::new(daemon.stderr.take().unwrap()).lines();
    let first = async {
        while let Some(line) = said.next_line().await.unwrap() {
            if line.contains("isn't as it should be") {
                return true;
            }
        }
        false
    };
    let first = tokio::time::timeout(Duration::from_secs(10), first).await;
    assert!(first.expect("it says so"));
    tokio::spawn(async move { while let Ok(Some(_)) = said.next_line().await {} });
    wait_healthy(&socket, &mut daemon).await;
    daemon.kill().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_older_log_should_empty_it_at_the_first_start_only() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let log = home.path().join(".pu/daemon.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "older\n").unwrap();
    let start = || {
        let held = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        engine(home.path(), &socket).stderr(held).spawn().unwrap()
    };
    let read = || std::fs::read_to_string(&log).unwrap();
    // One that fails before it is the daemon of this home changes nothing.
    let lock = home.path().join(".pu/daemon.sock.lock");
    let fails = async || {
        std::fs::create_dir(&lock).unwrap();
        assert!(!start().wait().await.unwrap().success());
        std::fs::remove_dir(&lock).unwrap();
        let said = read();
        assert!(said.contains("failed to take daemon lock"), "{said}");
        said
    };
    let runs = async || {
        let mut daemon = start();
        wait_healthy(&socket, &mut daemon).await;
        daemon.kill().await.unwrap();
        read()
    };
    // Nor does one beside it, on a socket of its own.
    let beside = home.path().join(".pu/beside.sock");
    let mut daemon = engine(home.path(), &beside).spawn().unwrap();
    wait_healthy(&beside, &mut daemon).await;
    daemon.kill().await.unwrap();
    assert!(fails().await.starts_with("older\n"));
    let first = runs().await;
    assert!(!first.contains("older\n"), "{first}");
    assert_eq!(first.matches("emptied the daemon's log").count(), 1);
    // Its beginning cut off, and begun by a start that fails.
    std::fs::remove_file(&lock).unwrap();
    std::fs::write(&log, "").unwrap();
    let begun = fails().await;
    let then = runs().await;
    assert!(then.starts_with(&begun), "{then}");
    assert!(!then.contains("emptied the daemon's log"), "{then}");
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
async fn wait_for(condition: impl FnMut() -> bool) {
    wait_up_to(Duration::from_secs(10), condition).await;
}

#[cfg(unix)]
async fn wait_up_to(limit: Duration, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(limit, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("agent reached expected state");
}

/// How a daemon ends, for [`check_after`].
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Debug)]
enum End {
    Shutdown,
    Restart,
    ParentGone,
    Crash,
}

/// Run the real daemon with a chat whose check is running, end the daemon,
/// and require everything the check started to end too.
#[cfg(unix)]
async fn check_after(end: End) {
    use pu_engine::engine_state::ProcessIdentity;
    use tokio::io::AsyncReadExt;

    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let mut parent = sleeper();
    let mut command = engine(home.path(), &socket);
    if end == End::ParentGone {
        command.args(["--managed", "--parent-pid", &parent.id().to_string()]);
    }
    let mut daemon = command.spawn().unwrap();
    wait_healthy(&socket, &mut daemon).await;
    let ask = async |request: serde_json::Value| {
        let request = serde_json::from_value(request).unwrap();
        send(&socket, &request).await.unwrap()
    };
    ask(serde_json::json!({"type": "init", "project_root": root})).await;
    std::fs::write(
        project.join(".pu/config.yaml"),
        "agents:\n  fake:\n    name: fake\n    command: cat\n    driver: acp\n    mode: chat\n",
    )
    .unwrap();
    let spawned = ask(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "fake", "prompt": "", "root": true,
    }))
    .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}");
    };
    let added = ask(serde_json::json!({
        "type": "agent_trigger_add", "project_root": root, "agent_id": agent_id,
        "triggers": [{"event": "turn_finished", "repeat": "until_passes", "action": {
            "kind": "run",
            "command": "sleep 90 & echo $! >> ids; echo $$ >> ids; echo run >> runs; wait",
        }}],
    }))
    .await;
    assert!(matches!(added, Response::AgentTriggers(_)), "{added:?}");
    wait_for(|| project.join("runs").exists()).await;
    let ids = std::fs::read_to_string(project.join("ids")).unwrap();
    let started: Vec<_> = ids
        .lines()
        .filter_map(|id| ProcessIdentity::capture(id.parse().unwrap()))
        .collect();
    assert_eq!(started.len(), 2, "{ids}");
    if end == End::Crash {
        // The guardian reads what the daemon owns every 500 ms.
        tokio::time::sleep(Duration::from_millis(1200)).await;
    }

    match end {
        End::Shutdown => drop(send(&socket, &Request::Shutdown).await),
        End::Restart => drop(send(&socket, &Request::DaemonRestart).await),
        End::ParentGone => {
            parent.kill().unwrap();
            parent.wait().unwrap();
        }
        End::Crash => daemon.start_kill().unwrap(),
    }
    // A restarted daemon keeps its process.
    if end != End::Restart {
        let ended = tokio::time::timeout(Duration::from_secs(15), daemon.wait()).await;
        ended.expect("the daemon ends").unwrap();
    }
    let alive = || started.iter().any(ProcessIdentity::is_alive);
    let until = Instant::now() + Duration::from_secs(10);
    while alive() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let left = alive();
    if left {
        for id in &started {
            unsafe { libc::kill(-(id.pid() as i32), libc::SIGKILL) };
            unsafe { libc::kill(id.pid() as i32, libc::SIGKILL) };
        }
    }
    let _ = parent.kill();
    let _ = parent.wait();
    assert!(!left, "the check outlived the daemon: {end:?}");
    if end == End::Restart {
        // The new daemon runs it again, and its own stop ends that one.
        // A loaded Mac has taken over 20 s to start it; this is not about speed.
        let until = Instant::now() + Duration::from_secs(60);
        let runs = || std::fs::read_to_string(project.join("runs")).unwrap();
        while runs().lines().count() < 2 {
            if Instant::now() >= until {
                // Which step it stopped at: what the daemon said, and the trigger.
                let _ = daemon.start_kill();
                let mut said = String::new();
                let mut stderr = daemon.stderr.take().unwrap();
                let read = stderr.read_to_string(&mut said);
                let _ = tokio::time::timeout(Duration::from_secs(5), read).await;
                let saved = std::fs::read_to_string(project.join(".pu/manifest-v2.json"));
                panic!("the check didn't run again\n{said}\n{saved:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        send(&socket, &Request::Shutdown).await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(15), daemon.wait()).await;
        ended.expect("the daemon ends").unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_shutdown_should_end_a_running_check() {
    check_after(End::Shutdown).await;
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_restart_should_end_a_running_check_and_run_it_once_more() {
    check_after(End::Restart).await;
}

#[cfg(unix)]
#[tokio::test]
async fn given_the_app_is_gone_should_end_a_running_check() {
    check_after(End::ParentGone).await;
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_crash_should_have_the_guardian_end_a_running_check() {
    check_after(End::Crash).await;
}
