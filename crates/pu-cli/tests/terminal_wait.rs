//! `pu wait` on a terminal started with a command (MESH-RUN.3).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_engine::test_isolation;
use pu_engine::{engine::Engine, ipc_server::IpcServer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

/// Each `pu` call's budget, equal to the CLI's own request timeout.
const CLI_BUDGET: Duration = Duration::from_secs(30);

fn pu(socket: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ));
    command
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(socket)
        .kill_on_drop(true);
    command
}

struct Daemon {
    _temp: tempfile::TempDir,
    root: PathBuf,
    socket: PathBuf,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Daemon {
    async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonical().unwrap();
        let socket = root.join("test.sock");
        let registry = pu_core::paths::project_registry_path(&socket);
        let server =
            IpcServer::bind(&socket, Engine::with_project_registry(registry).unwrap()).unwrap();
        let server = tokio::spawn(async move { server.run().await.unwrap() });
        let daemon = Self {
            _temp: temp,
            root,
            socket,
            server,
        };
        assert_eq!(daemon.pu(&["init"]).await.0, 0);
        daemon
    }

    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = pu(&self.socket);
        command
            .arg("--project")
            .arg(&self.root)
            .args(args)
            .arg("--json");
        command
    }

    async fn pu(&self, args: &[&str]) -> (i32, Value) {
        let output = tokio::time::timeout(CLI_BUDGET, self.command(args).output())
            .await
            .unwrap_or_else(|_| panic!("pu {args:?} did not finish within {CLI_BUDGET:?}"))
            .unwrap();
        let reply = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{args:?}: {error}; stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code().unwrap(), reply)
    }

    /// A terminal in the project, running `command` or the login shell.
    async fn terminal(&self, command: Option<&str>) -> String {
        let mut args = vec!["spawn", "--root", "--agent", "terminal"];
        if let Some(command) = command {
            args.extend(["--command", command]);
        }
        let (status, spawned) = self.pu(&args).await;
        assert_eq!(status, 0, "{spawned:?}");
        spawned["agent_id"].as_str().unwrap().to_owned()
    }
}

/// A command that runs until the test creates `gate`, then exits with `code`.
fn gated(gate: &Path, code: i32) -> String {
    format!(
        "while [ ! -e {} ]; do sleep 0.05; done; exit {code}",
        gate.display()
    )
}

#[tokio::test]
async fn given_a_running_command_should_return_its_exit_code_once_it_ends() {
    let daemon = Daemon::start().await;
    let gate = daemon.root.join("gate");
    let agent = daemon.terminal(Some(&gated(&gate, 7))).await;

    let (status, waited) = daemon.pu(&["wait", &agent, "--timeout", "1"]).await;
    assert_eq!(status, 124, "{waited:?}");
    assert_eq!(waited["state"], "timeout");

    std::fs::write(&gate, "").unwrap();
    let (status, waited) = daemon.pu(&["wait", &agent, "--timeout", "20"]).await;
    assert_eq!(status, 7, "{waited:?}");
    assert_eq!(waited["state"], "exited");
    assert_eq!(waited["exit_code"], 7);
}

#[tokio::test]
async fn given_a_command_that_succeeded_should_exit_zero() {
    let daemon = Daemon::start().await;
    let agent = daemon.terminal(Some("true")).await;

    let (status, waited) = daemon.pu(&["wait", &agent, "--timeout", "20"]).await;

    assert_eq!(status, 0, "{waited:?}");
    assert_eq!(waited["state"], "exited");
}

/// The kill races the exit it causes, so the daemon's replies are scripted:
/// the terminal is running, its machine is out of reach for a moment, then
/// the terminal is gone.
#[tokio::test]
async fn given_a_terminal_removed_during_the_wait_should_report_it_stopped() {
    wait_ends_as_stopped(json!({
        "type": "error", "code": "AGENT_NOT_FOUND", "message": "no active session",
    }))
    .await;
}

/// Suspended and resumed between two looks: a shell again, whose command
/// never finished.
#[tokio::test]
async fn given_a_terminal_resumed_as_a_shell_during_the_wait_should_report_it_stopped() {
    let mut shell = running_build();
    shell.as_object_mut().unwrap().remove("command");
    wait_ends_as_stopped(shell).await;
}

fn running_build() -> Value {
    json!({
        "type": "agent_status", "id": "ag-one", "name": "build",
        "agent_type": "terminal", "status": "running", "pid": 1,
        "exit_code": null, "idle_seconds": 0, "worktree_id": null,
        "started_at": "2026-12-23T00:00:00Z", "command": "make",
    })
}

async fn wait_ends_as_stopped(last: Value) {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let mut asked = 0;
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = client.into_split();
            let mut line = String::new();
            BufReader::new(reader).read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            let reply = match request["type"].as_str().unwrap() {
                "health" => json!({
                    "type": "health_report",
                    "protocol_version": pu_core::protocol::PROTOCOL_VERSION,
                    "pid": 1, "uptime_seconds": 0, "projects": [], "agent_count": 1,
                }),
                "conversation_subscribe" => json!({
                    "type": "error", "code": "NOT_A_CHAT", "message": "runs in a terminal",
                }),
                "status" => {
                    asked += 1;
                    match asked {
                        1 => running_build(),
                        2 => json!({
                            "type": "error", "code": "PEER_UNREACHABLE", "message": "no route",
                        }),
                        3 => json!({
                            "type": "error", "code": "ANSWER_LOST", "message": "lost",
                        }),
                        _ => last.clone(),
                    }
                }
                other => panic!("unexpected request {other}"),
            };
            writer
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });

    let output = tokio::time::timeout(
        CLI_BUDGET,
        pu(&socket)
            .args(["wait", "ag-one", "--timeout", "20", "--json"])
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    server.abort();

    let waited: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    assert_eq!(output.status.code(), Some(2), "{waited:?}");
    assert_eq!(waited["state"], "stopped");
}

/// A shell has no end to wait for, so it is refused at once rather than
/// holding the caller.
#[tokio::test]
async fn given_a_shell_without_a_command_should_refuse_to_wait() {
    let daemon = Daemon::start().await;
    let agent = daemon.terminal(None).await;

    let output = tokio::time::timeout(CLI_BUDGET, daemon.command(&["wait", &agent]).output())
        .await
        .expect("the wait was refused at once")
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("NOT_A_CHAT"), "{stderr}");
}

/// A suspended command is not run again: what resumes is a shell.
#[tokio::test]
async fn given_a_suspended_command_should_resume_as_a_shell_with_nothing_to_wait_for() {
    let daemon = Daemon::start().await;
    let agent = daemon.terminal(Some("sleep 300")).await;
    for verb in ["bench", "play"] {
        let output = daemon.command(&[verb, &agent]).output().await.unwrap();
        assert!(output.status.success(), "{verb}: {output:?}");
    }

    let output = tokio::time::timeout(CLI_BUDGET, daemon.command(&["wait", &agent]).output())
        .await
        .expect("the wait was refused at once")
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("NOT_A_CHAT"), "{stderr}");
}
