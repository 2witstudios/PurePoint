//! `pu daemon proxy` as a real process, the way an SSH exec channel runs it.
// Uses a /bin/sh fake engine and Unix sockets.
#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{PROTOCOL_VERSION, Request, Response};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// Stands in for pu-engine on PATH: any auto-start leaves a marker.
const FAKE_ENGINE: &str = "#!/bin/sh\ntouch \"$FAKE_ENGINE_MARKER\"\n";

struct Env {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    socket: PathBuf,
}

impl Env {
    fn new() -> Self {
        // Unix socket paths are limited to ~104 bytes; keep the root short.
        let tmp = tempfile::Builder::new()
            .prefix("pup")
            .tempdir_in("/tmp")
            .unwrap();
        let root = tmp.path().canonical().unwrap();
        std::fs::create_dir_all(root.join("h").join(".pu")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let engine = root.join("bin").join("pu-engine");
        std::fs::write(&engine, FAKE_ENGINE).unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        Env {
            socket: root.join("h").join(".pu").join("daemon.sock"),
            _tmp: tmp,
            root,
        }
    }

    fn engine_marker(&self) -> PathBuf {
        self.root.join("engine-started")
    }

    fn proxy(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .args(args)
            .args(["daemon", "proxy"])
            .current_dir(&self.root)
            .env("HOME", self.root.join("h"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("FAKE_ENGINE_MARKER", self.engine_marker())
            .env_remove("PU_PROJECT_ROOT")
            .env_remove("PU_AGENT_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

fn health_report() -> Response {
    Response::HealthReport {
        daemon_version: None,
        home_scope: None,
        pid: 4242,
        uptime_seconds: 7,
        protocol_version: PROTOCOL_VERSION,
        projects: vec!["/remote/project".into()],
        agent_count: 3,
        machine_id: None,
        machine_identity_error: None,
    }
}

/// A fake daemon speaking the real protocol: one JSON request line in, one
/// JSON response line out per line, until the client half-closes.
fn serve_fake_daemon(socket: &std::path::Path) -> tokio::task::JoinHandle<Vec<String>> {
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut lines = BufReader::new(reader).lines();
        let mut seen = Vec::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            let response = match serde_json::from_str::<Request>(&line) {
                Ok(Request::Health) => health_report(),
                _ => Response::Error {
                    code: "UNEXPECTED".into(),
                    message: line.clone(),
                    detail: None,
                },
            };
            let mut out = serde_json::to_string(&response).unwrap();
            out.push('\n');
            writer.write_all(out.as_bytes()).await.unwrap();
            seen.push(line);
        }
        seen
    })
}

#[tokio::test]
async fn given_health_line_should_emit_daemon_health_response_line() {
    // given
    let env = Env::new();
    let daemon = serve_fake_daemon(&env.socket);
    let mut child = env
        .proxy(&["--socket", env.socket.to_str().unwrap()])
        .spawn()
        .unwrap();

    // when
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    drop(stdin);
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("proxy did not exit")
        .unwrap();

    // then
    let mut expected = serde_json::to_string(&health_report()).unwrap();
    expected.push('\n');
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stderr, b"");
    assert_eq!(
        daemon.await.unwrap(),
        vec!["{\"type\":\"health\"}".to_string()]
    );
}

#[tokio::test]
async fn given_default_socket_should_relay_to_home_daemon() {
    // given: no --socket, so the daemon is found at ~/.pu/daemon.sock
    let env = Env::new();
    let daemon = serve_fake_daemon(&env.socket);
    let mut child = env.proxy(&[]).spawn().unwrap();

    // when
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    drop(stdin);
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .await
        .unwrap();
    let status = child.wait().await.unwrap();

    // then
    let reply: Response = serde_json::from_str(stdout.trim_end()).unwrap();
    assert!(matches!(reply, Response::HealthReport { pid: 4242, .. }));
    assert!(status.success());
    daemon.await.unwrap();
}

#[tokio::test]
async fn given_no_daemon_should_exit_nonzero_with_empty_stdout_and_not_start_one() {
    // given
    let env = Env::new();

    // when
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        env.proxy(&["--socket", env.socket.to_str().unwrap()])
            .output(),
    )
    .await
    .expect("proxy did not exit")
    .unwrap();

    // then
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(69));
    assert_eq!(output.stdout, b"");
    assert!(stderr.contains(env.socket.to_str().unwrap()), "{stderr}");
    assert!(stderr.contains("pu daemon start"), "{stderr}");
    assert!(!env.engine_marker().exists(), "proxy started a daemon");
    assert!(!env.socket.exists());
}

#[tokio::test]
async fn given_real_daemon_should_relay_its_health_report() {
    // given
    let env = Env::new();
    let registry = pu_core::paths::project_registry_path(&env.socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&env.socket, engine).unwrap();
    tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let mut child = env
        .proxy(&["--socket", env.socket.to_str().unwrap()])
        .spawn()
        .unwrap();

    // when
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    drop(stdin);
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("proxy did not exit")
        .unwrap();

    // then
    let stdout = String::from_utf8(output.stdout).unwrap();
    let reply: Response = serde_json::from_str(stdout.trim_end()).unwrap();
    assert!(
        matches!(reply, Response::HealthReport { protocol_version, .. } if protocol_version == PROTOCOL_VERSION),
        "{stdout}"
    );
    assert_eq!(stdout.matches('\n').count(), 1);
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
}

// --- `pu daemon proxy --mux` -------------------------------------------------

use pu_transport::mux::{ClientConfig, MuxClient, OpenError};

fn spawn_engine(env: &Env) {
    let registry = pu_core::paths::project_registry_path(&env.socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&env.socket, engine).unwrap();
    tokio::spawn(async move {
        server.run().await.unwrap();
    });
}

fn spawn_mux(env: &Env) -> tokio::process::Child {
    let mut command = env.proxy(&["--socket", env.socket.to_str().unwrap()]);
    command.arg("--mux").kill_on_drop(true);
    command.spawn().unwrap()
}

async fn mux_session(child: &mut tokio::process::Child) -> MuxClient {
    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        MuxClient::handshake(stdout, stdin, ClientConfig::default()),
    )
    .await
    .expect("no mux hello")
    .unwrap()
}

#[tokio::test]
async fn given_real_daemon_mux_should_carry_health_on_several_channels() {
    // given
    let env = Env::new();
    spawn_engine(&env);
    let mut child = spawn_mux(&env);
    let client = mux_session(&mut child).await;

    // when: several channels open at once, each sending health
    let mut channels = Vec::new();
    for _ in 0..4 {
        channels.push(client.open().await.unwrap());
    }
    for (_, writer) in &mut channels {
        writer.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    }
    let mut replies = Vec::new();
    for (reader, _) in &mut channels {
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            BufReader::new(reader).read_line(&mut line),
        )
        .await
        .expect("no health report")
        .unwrap();
        replies.push(line);
    }

    // then
    assert_eq!(replies.len(), 4);
    for line in &replies {
        let reply: Response = serde_json::from_str(line.trim_end()).unwrap();
        assert!(
            matches!(reply, Response::HealthReport { protocol_version, .. } if protocol_version == PROTOCOL_VERSION),
            "{line}"
        );
    }
    drop(channels);
    client.close();
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("relay did not exit after stdin closed")
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr, b"");
}

#[tokio::test]
async fn given_no_daemon_mux_should_refuse_channels_and_not_start_one() {
    // given
    let env = Env::new();
    let mut child = spawn_mux(&env);
    let client = mux_session(&mut child).await;

    // when
    let first = client.open().await;
    let second = client.open().await;

    // then
    assert!(
        matches!(&first, Err(OpenError::NoDaemon(_))),
        "{:?}",
        first.err()
    );
    assert!(matches!(second, Err(OpenError::NoDaemon(_))));
    assert!(!client.is_closed(), "the relay ended the session");
    client.close();
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("relay did not exit")
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(!env.engine_marker().exists(), "relay started a daemon");
    assert!(!env.socket.exists());
}

#[tokio::test]
async fn given_wrong_client_version_mux_should_exit_1_with_only_hello_on_stdout() {
    // given
    let env = Env::new();
    let mut child = spawn_mux(&env);

    // when
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"PUMUX 2\n").await.unwrap();
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("relay did not exit")
        .unwrap();

    // then
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"PUMUX 1\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("version 2"), "{stderr}");
}

#[tokio::test]
async fn given_stdin_closed_after_hello_mux_should_exit_0() {
    // given
    let env = Env::new();
    let mut child = spawn_mux(&env);

    // when
    drop(child.stdin.take());
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("relay did not exit")
        .unwrap();

    // then
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"PUMUX 1\n");
    assert_eq!(output.stderr, b"");
}
