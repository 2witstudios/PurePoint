//! The sidecar manager against a stub HTTP server and a fake
//! `opencode serve --stdio` (a shell script that prints the stub's URL, saves
//! the password it was given, and lives until its stdin closes).

use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use pu_core::opencode_server::{Request, ServerEvent};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::*;

#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub method: String,
    pub path: String,
    pub auth: Option<String>,
    pub body: String,
}

pub(crate) type Responder = Arc<dyn Fn(&Seen, usize) -> Reply + Send + Sync>;

pub(crate) enum Reply {
    Json(u16, &'static str),
    /// `Json`, after a pause in milliseconds.
    Slow(u64, u16, &'static str),
    Sse(Vec<&'static str>),
}

pub(crate) struct Stub {
    pub port: u16,
    pub seen: Arc<StdMutex<Vec<Seen>>>,
}

pub(crate) async fn stub(responder: Responder) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                return;
            };
            let log = Arc::clone(&log);
            let responder = Arc::clone(&responder);
            tokio::spawn(serve(socket, log, responder));
        }
    });
    Stub { port, seen }
}

async fn serve(mut socket: TcpStream, log: Arc<StdMutex<Vec<Seen>>>, responder: Responder) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let Ok(n) = socket.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path) = (
        first.next().unwrap_or_default().to_owned(),
        first.next().unwrap_or_default().to_owned(),
    );
    let mut auth = None;
    let mut length = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            match k.to_ascii_lowercase().as_str() {
                "authorization" => auth = Some(v.trim().to_owned()),
                "content-length" => length = v.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    while buf.len() < header_end + length {
        let Ok(n) = socket.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..]).into_owned();
    let request = Seen {
        method,
        path,
        auth,
        body,
    };
    let count = {
        let mut log = log.lock().unwrap();
        log.push(request.clone());
        log.iter().filter(|s| s.path == request.path).count()
    };
    let reply = match responder(&request, count) {
        Reply::Slow(ms, status, body) => {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Reply::Json(status, body)
        }
        other => other,
    };
    match reply {
        Reply::Slow(..) => unreachable!(),
        Reply::Json(status, body) => {
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
        Reply::Sse(frames) => {
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n")
                .await;
            for frame in frames {
                let _ = socket.write_all(frame.as_bytes()).await;
                let _ = socket.flush().await;
            }
            // End the stream: the client must reconnect.
        }
    }
}

/// A fake `opencode` that announces the stub, records its password and env,
/// then waits for stdin to close.
pub(crate) fn fake_launch(dir: &Path, port: u16, announce_host: &str) -> SidecarLaunch {
    let script = format!(
        r#"printf '%s' "$OPENCODE_PASSWORD" > "{dir}/password"; printf '%s' "$*" > "{dir}/args"; pwd -P > "{dir}/cwd"; echo '{{"url":"http://{announce_host}:{port}"}}'; exec cat > /dev/null"#,
        dir = dir.display()
    );
    SidecarLaunch {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script, "opencode".into()],
        env: vec![("PATH".into(), std::env::var("PATH").unwrap_or_default())],
        env_remove: Vec::new(),
        disclaim: false,
    }
}

fn info_ok() -> Responder {
    Arc::new(|_, _| {
        Reply::Json(
            200,
            r#"{"version":"2.1.3","pid":1,"urls":[],"paths":{"tmp":"/t"}}"#,
        )
    })
}

fn alive(pid: u32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
}

async fn wait_dead(pid: u32) -> bool {
    for _ in 0..100 {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn given_a_started_sidecar_should_call_it_with_its_own_password_over_loopback() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(info_ok()).await;
    let launch = fake_launch(dir.path(), stub.port, "127.0.0.1");

    // when
    let sidecar = Sidecar::start(dir.path(), &launch).await.unwrap();
    let info = sidecar.call(&Request::info(), CALL_TIMEOUT).await.unwrap();

    // then
    assert_eq!(info["version"], "2.1.3");
    let password = std::fs::read_to_string(dir.path().join("password")).unwrap();
    assert_eq!(password.len(), 43, "a fresh 32-byte password");
    let seen = stub.seen.lock().unwrap().clone();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].path, "/api/info");
    assert_eq!(
        seen[0].auth.as_deref(),
        Some(pu_core::opencode_server::basic_auth(&password).as_str())
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("args")).unwrap(),
        "serve --stdio --port 0"
    );
    assert_eq!(sidecar.url(), format!("http://127.0.0.1:{}", stub.port));
    assert!(
        !format!("{sidecar:?}").contains(&password),
        "Debug never shows the secret"
    );
    sidecar.shutdown().await;
}

#[tokio::test]
async fn given_a_symlinked_worktree_should_run_in_and_report_the_canonical_path() {
    // given
    let real = tempfile::tempdir().unwrap();
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("wt");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    let stub = stub(info_ok()).await;

    // when
    let sidecar = Sidecar::start(&link, &fake_launch(real.path(), stub.port, "127.0.0.1"))
        .await
        .unwrap();

    // then
    let canonical = std::fs::canonicalize(real.path()).unwrap();
    assert_eq!(sidecar.directory(), canonical.to_string_lossy());
    assert_eq!(
        std::fs::read_to_string(real.path().join("cwd"))
            .unwrap()
            .trim(),
        canonical.to_string_lossy()
    );
    sidecar.shutdown().await;
}

#[tokio::test]
async fn given_a_non_loopback_announcement_should_refuse_to_use_it() {
    let dir = tempfile::tempdir().unwrap();
    let launch = SidecarLaunch {
        args: vec![
            "-c".into(),
            r#"echo '{"url":"http://0.0.0.0:9"}'; exit 0"#.into(),
        ],
        ..fake_launch(dir.path(), 9, "127.0.0.1")
    };
    let err = Sidecar::start(dir.path(), &launch).await.unwrap_err();
    assert!(matches!(err, SidecarError::NotReady(_)), "{err}");
}

#[tokio::test]
async fn given_a_booting_location_should_retry_503_until_it_answers() {
    // given: two 503s, then the answer
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(Arc::new(|_, n| {
        if n <= 2 {
            Reply::Json(503, r#"{"_tag":"ServiceUnavailableError","message":"Location plugins did not finish activating"}"#)
        } else {
            Reply::Json(200, r#"{"data":[]}"#)
        }
    }))
    .await;
    let sidecar = Sidecar::start(dir.path(), &fake_launch(dir.path(), stub.port, "127.0.0.1"))
        .await
        .unwrap();

    // when
    let body = sidecar
        .call(&Request::saved_permissions(None), CALL_TIMEOUT)
        .await
        .unwrap();

    // then
    assert_eq!(body["data"], serde_json::json!([]));
    assert_eq!(stub.seen.lock().unwrap().len(), 3);
    sidecar.shutdown().await;
}

#[tokio::test]
async fn given_an_error_answer_should_surface_its_tag_and_send_the_body() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(Arc::new(|_, _| {
        Reply::Json(
            409,
            r#"{"_tag":"SessionBusyError","sessionID":"ses_1","message":"Session is busy"}"#,
        )
    }))
    .await;
    let sidecar = Sidecar::start(dir.path(), &fake_launch(dir.path(), stub.port, "127.0.0.1"))
        .await
        .unwrap();

    // when
    let err = sidecar
        .call(&Request::revert_stage("ses_1", "msg_1", true), CALL_TIMEOUT)
        .await
        .unwrap_err();

    // then
    assert_eq!(err.tag(), Some("SessionBusyError"));
    assert_eq!(err.to_string(), "Session is busy");
    let seen = stub.seen.lock().unwrap()[0].clone();
    assert_eq!(
        (seen.method.as_str(), seen.path.as_str()),
        ("POST", "/api/session/ses_1/revert/stage")
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen.body).unwrap(),
        serde_json::json!({"messageID": "msg_1", "files": true})
    );
    sidecar.shutdown().await;
}

#[tokio::test]
async fn given_a_shutdown_should_end_the_server_process() {
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(info_ok()).await;
    let sidecar = Sidecar::start(dir.path(), &fake_launch(dir.path(), stub.port, "127.0.0.1"))
        .await
        .unwrap();
    let pid = sidecar.pid().unwrap();
    assert!(alive(pid));

    sidecar.shutdown().await;

    assert!(wait_dead(pid).await, "closing stdin stops the server");
    assert!(matches!(
        sidecar.call_once(&Request::info(), CALL_TIMEOUT).await,
        Err(SidecarError::Exited)
    ));
}

#[tokio::test]
async fn given_a_peers_chat_and_a_local_one_in_one_worktree_should_keep_their_sidecars_apart() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let sidecars = Sidecars::default();

    // when
    sidecars.retain(dir.path(), false);
    sidecars.retain(dir.path(), true);

    // then: one slot each, so neither reuses a sidecar attributed otherwise
    let health = sidecars.health().await;
    let slots: Vec<_> = health.iter().map(|h| (h.disclaim, h.users)).collect();
    assert_eq!(slots, [(false, 1), (true, 1)]);
    sidecars.release(dir.path(), true).await;
    let health = sidecars.health().await;
    assert_eq!(health.len(), 1);
    assert!(!health[0].disclaim);
}

#[tokio::test]
async fn given_chats_in_one_worktree_should_share_one_sidecar_and_stop_it_after_the_last() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(info_ok()).await;
    let launch = fake_launch(dir.path(), stub.port, "127.0.0.1");
    let sidecars = Sidecars::default();
    sidecars.retain(dir.path(), false);
    sidecars.retain(dir.path(), false);

    // when
    let a = sidecars.get(dir.path(), &launch).await.unwrap();
    let b = sidecars.get(dir.path(), &launch).await.unwrap();

    // then
    assert!(Arc::ptr_eq(&a, &b));
    let pid = a.pid().unwrap();
    sidecars.release(dir.path(), false).await;
    assert!(alive(pid), "one chat still uses it");
    let health = sidecars.health().await;
    assert_eq!(health.len(), 1);
    assert!(health[0].running);
    assert_eq!(health[0].users, 1);
    sidecars.release(dir.path(), false).await;
    assert!(wait_dead(pid).await, "the last chat stops it");
    assert!(sidecars.health().await.is_empty());
}

#[tokio::test]
async fn given_a_dead_sidecar_should_restart_it_on_the_next_use() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(info_ok()).await;
    let launch = fake_launch(dir.path(), stub.port, "127.0.0.1");
    let sidecars = Sidecars::default();
    sidecars.retain(dir.path(), false);
    let first = sidecars.get(dir.path(), &launch).await.unwrap();
    let first_pid = first.pid().unwrap();

    // when: the server dies under us
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(first_pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let mut gone = false;
    for _ in 0..100 {
        if !first.healthy().await {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "the killed sidecar is seen as down");
    let second = sidecars.get(dir.path(), &launch).await.unwrap();

    // then
    assert_ne!(second.pid(), Some(first_pid));
    assert!(second.healthy().await);
    sidecars.shutdown_all().await;
    assert!(wait_dead(second.pid().unwrap()).await);
}

#[tokio::test]
async fn given_a_failed_start_should_report_it_in_health() {
    let dir = tempfile::tempdir().unwrap();
    let sidecars = Sidecars::default();
    sidecars.retain(dir.path(), false);
    let launch = SidecarLaunch {
        command: "/nonexistent/opencode".into(),
        args: Vec::new(),
        env: Vec::new(),
        env_remove: Vec::new(),
        disclaim: false,
    };
    assert!(sidecars.get(dir.path(), &launch).await.is_err());
    let health = sidecars.health().await;
    assert!(!health[0].running);
    assert!(
        health[0]
            .last_error
            .as_deref()
            .unwrap()
            .contains("could not start")
    );
}

#[tokio::test]
async fn given_the_event_stream_drops_should_reconnect_and_announce_it() {
    // given: each connection sends `server.connected` and one event, then closes
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(Arc::new(|seen, _| {
        if seen.path == "/api/event" {
            Reply::Sse(vec![
                "data: {\"type\":\"server.connected\",\"data\":{}}\n\n",
                "data: heartbeat\n\n",
                "data: {\"type\":\"session.renamed\",\"data\":{\"sessionID\":\"ses_1\",\"title\":\"T\"}}\n\n",
            ])
        } else {
            Reply::Json(200, "{}")
        }
    }))
    .await;
    let sidecar = Sidecar::start(dir.path(), &fake_launch(dir.path(), stub.port, "127.0.0.1"))
        .await
        .unwrap();

    // when
    let mut events = sidecar.subscribe();
    let mut got = Vec::new();
    while got.len() < 4 {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("events keep coming")
            .expect("stream open");
        got.push(event);
    }

    // then
    let renamed = ServerEvent::Renamed {
        session_id: "ses_1".into(),
        title: "T".into(),
    };
    assert_eq!(
        got,
        [
            ServerEvent::Connected,
            renamed.clone(),
            ServerEvent::Connected,
            renamed
        ]
    );
    let auth = stub.seen.lock().unwrap()[0].auth.clone();
    assert!(auth.unwrap().starts_with("Basic "));
    sidecar.shutdown().await;
    // and the stream ends once the sidecar stops
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while events.recv().await.is_some() {}
    })
    .await;
    assert!(end.is_ok());
}

/// LIVE: the real `opencode serve` through this manager. Run with
/// `cargo test -p pu-engine --lib opencode_sidecar -- --ignored`.
#[tokio::test]
#[ignore = "needs the real opencode CLI"]
async fn live_given_real_opencode_should_start_authenticate_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let launch = SidecarLaunch {
        command: "opencode".into(),
        args: Vec::new(),
        env: std::env::vars().collect(),
        env_remove: Vec::new(),
        disclaim: false,
    };
    let sidecar = Sidecar::start(dir.path(), &launch).await.unwrap();
    assert!(sidecar.url().starts_with("http://127.0.0.1:"));
    let info = sidecar.call(&Request::info(), CALL_TIMEOUT).await.unwrap();
    assert!(info["version"].as_str().unwrap().starts_with('2'));
    let unauthenticated = reqwest::get(format!("{}/api/info", sidecar.url()))
        .await
        .unwrap();
    assert_eq!(unauthenticated.status().as_u16(), 401);
    let saved = sidecar
        .call(&Request::saved_permissions(None), CALL_TIMEOUT)
        .await
        .unwrap();
    assert!(saved["data"].is_array());
    let mut events = sidecar.subscribe();
    let first = tokio::time::timeout(Duration::from_secs(30), events.recv())
        .await
        .unwrap();
    assert_eq!(first, Some(ServerEvent::Connected));
    let pid = sidecar.pid().unwrap();
    sidecar.shutdown().await;
    assert!(wait_dead(pid).await);
}

#[tokio::test]
async fn given_a_server_that_ignores_stdin_should_end_it_and_what_it_started() {
    // given: a server that starts a child (an MCP or language server) and
    // keeps running after stdin closes.
    let dir = tempfile::tempdir().unwrap();
    let stub = stub(info_ok()).await;
    let script = format!(
        r#"sleep 600 & echo $! > "{dir}/child"; echo '{{"url":"http://127.0.0.1:{port}"}}'; exec sleep 600"#,
        dir = dir.path().display(),
        port = stub.port
    );
    let launch = SidecarLaunch {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script, "opencode".into()],
        env: vec![("PATH".into(), std::env::var("PATH").unwrap_or_default())],
        env_remove: Vec::new(),
        disclaim: false,
    };
    let sidecar = Sidecar::start(dir.path(), &launch).await.unwrap();
    let pid = sidecar.pid().unwrap();
    let child: u32 = std::fs::read_to_string(dir.path().join("child"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(child));

    // when
    sidecar.shutdown().await;

    // then
    assert!(wait_dead(pid).await, "the server is forced to stop");
    assert!(wait_dead(child).await, "its process group goes with it");
}
