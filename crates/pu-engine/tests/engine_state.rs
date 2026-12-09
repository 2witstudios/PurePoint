//! Durable runs across a daemon crash (MESH-STATE, C11 and C12), with the real
//! `pu-engine` binary: a run the killed daemon left behind is swept and
//! reported `interrupted` by the next daemon before it serves anything.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use pu_core::protocol::{AgentStatusReport, Request, Response};
use pu_engine::engine_state::ProcessIdentity;
use pu_transport::Endpoint;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn engine(home: &Path, socket: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu-engine"));
    command
        .arg("--socket")
        .arg(socket)
        .env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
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
    tokio::time::timeout(Duration::from_secs(20), async {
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

async fn status(socket: &Path, root: &str, agent_id: &str) -> AgentStatusReport {
    match send(
        socket,
        &Request::Status {
            project_root: root.into(),
            agent_id: Some(agent_id.into()),
        },
    )
    .await
    .unwrap()
    {
        Response::AgentStatus(report) => report,
        other => panic!("expected AgentStatus, got {other:?}"),
    }
}

/// A long-running agent command that ignores its input.
fn long_command() -> &'static str {
    if cfg!(windows) {
        "ping -n 120 127.0.0.1"
    } else {
        "sleep 120"
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_with_a_running_agent_should_sweep_it_and_report_interrupted() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();

    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": long_command(),
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let before = status(&socket, &root, &agent_id).await;
    let run_id = before
        .run
        .run_id
        .clone()
        .expect("the spawn is a durable run");
    assert_eq!(before.run.lifecycle.as_deref(), Some("running"));
    let pid = before.pid.expect("the agent has a process");
    let identity = ProcessIdentity::capture(pid).expect("the agent is running");

    // The daemon dies abruptly: no teardown, no exit records.
    first.start_kill().unwrap();
    first.wait().await.unwrap();

    let mut second = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut second).await;
    // Reconciliation ran before the socket was bound: the run is already
    // settled and its process is gone.
    assert!(!identity.is_alive(), "the left run's process was stopped");
    let after = status(&socket, &root, &agent_id).await;
    assert_eq!(after.run.run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(after.run.lifecycle.as_deref(), Some("interrupted"));
}

/// Read pids that the agent's command wrote, one per file, once all exist.
#[cfg(unix)]
async fn wait_for_pids(files: &[std::path::PathBuf]) -> Vec<u32> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let pids: Vec<Option<u32>> = files
                .iter()
                .map(|file| std::fs::read_to_string(file).ok()?.trim().parse().ok())
                .collect();
            if pids.iter().all(Option::is_some) {
                return pids.into_iter().flatten().collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the agent's command never reported its processes")
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    ProcessIdentity::capture(pid).is_some_and(|identity| identity.is_alive())
}

/// C14 proof: with no daemon left to clean up, the guardian kills the run's
/// whole tree within 3 s (tree-sweep): a direct child, a descendant in the
/// run's session that ignores HUP and TERM and, where the run's marker is
/// searchable (Linux), a double-forked descendant in a session of its own.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_should_have_the_guardian_kill_the_whole_run_tree() {
    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let marks = home.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let child = marks.join("child");
    let stubborn = marks.join("stubborn");
    let detached = marks.join("detached");
    let detach = cfg!(target_os = "linux");

    // The agent: a direct child; a descendant ignoring HUP and TERM in the
    // agent's session; on Linux, a setsid'd grandchild whose parent exits.
    let mut script = format!(
        "sleep 120 & echo $! > {child}; \
         (trap '' HUP TERM; sleep 120 & echo $! > {stubborn}; wait) & ",
        child = child.display(),
        stubborn = stubborn.display(),
    );
    if detach {
        script += &format!(
            "(setsid sh -c 'trap \"\" HUP TERM; echo $$ > {detached}; exec sleep 120' &) ; ",
            detached = detached.display(),
        );
    }
    script += "sleep 120";
    let command = format!("sh -c {}", shell_quote(&script));

    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": command,
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let report = status(&socket, &root, &agent_id).await;
    eprintln!("run mechanism: {:?}", report.run.lifetime_mechanism);
    let mut files = vec![child, stubborn];
    if detach {
        files.push(detached);
    }
    let mut pids = wait_for_pids(&files).await;
    pids.push(report.pid.expect("the agent has a process"));
    assert!(
        pids.iter().all(|pid| alive(*pid)),
        "the tree is up: {pids:?}"
    );

    first.start_kill().unwrap();
    first.wait().await.unwrap();
    let killed = std::time::Instant::now();

    // No daemon is running: only the guardian can stop these.
    let deadline = Duration::from_secs(3);
    while pids.iter().any(|pid| alive(*pid)) && killed.elapsed() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
    // Clean up before asserting so a failure leaves nothing behind.
    for pid in &left {
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
    }
    assert!(
        left.is_empty(),
        "still alive {:?} after the daemon died: {left:?}",
        killed.elapsed()
    );
    eprintln!("tree gone {:?} after the daemon died", killed.elapsed());
}

#[cfg(unix)]
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// C14 proof on Windows: the agent's kill-on-close job dies with the daemon,
/// taking a process the agent started on its own with it, within 2 s.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_killed_should_have_the_job_kill_the_whole_run_tree() {
    use base64::Engine as _;

    let home = TempDir::new().unwrap();
    let socket = home.path().join(".pu").join("daemon.sock");
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.display().to_string();
    let mark = home.path().join("child");

    let script = format!(
        "$p = Start-Process -FilePath ping -ArgumentList '-n','120','127.0.0.1' \
         -PassThru -WindowStyle Hidden; \
         Set-Content -Encoding ascii -Path '{}' -Value $p.Id; Start-Sleep 120",
        mark.display()
    );
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let command = format!(
        "powershell -NoProfile -NonInteractive -EncodedCommand {}",
        base64::engine::general_purpose::STANDARD.encode(utf16)
    );

    let mut first = engine(home.path(), &socket).spawn().unwrap();
    wait_healthy(&socket, &mut first).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: root.clone()
            }
        )
        .await
        .unwrap(),
        Response::InitResult { .. }
    ));
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal",
        "prompt": "", "root": true, "command": command,
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = send(&socket, &spawn).await.unwrap() else {
        panic!("spawn failed");
    };
    let report = status(&socket, &root, &agent_id).await;
    eprintln!("run mechanism: {:?}", report.run.lifetime_mechanism);
    let child: u32 = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(&mark)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the agent's command never reported its child");
    let pids = [report.pid.expect("the agent has a process"), child];
    let alive = |pid: u32| ProcessIdentity::capture(pid).is_some_and(|id| id.is_alive());
    assert!(
        pids.iter().all(|pid| alive(*pid)),
        "the tree is up: {pids:?}"
    );

    first.start_kill().unwrap();
    first.wait().await.unwrap();
    let killed = std::time::Instant::now();
    while pids.iter().any(|pid| alive(*pid)) && killed.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
    assert!(
        left.is_empty(),
        "still alive after the daemon died: {left:?}"
    );
    eprintln!("tree gone {:?} after the daemon died", killed.elapsed());
}
