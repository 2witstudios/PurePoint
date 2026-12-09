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
