//! C25/C26: peer ingress over a real session between two engines.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use pu_core::protocol::{KillTarget, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::edge::{Limits, ListenConfig, Listener};
use super::peer::{Outbound, PeerError};
use super::route::{DialLimits, dial};
use crate::engine_state::codes::PEER_BUSY;
use crate::principal::NOT_GRANTED;
use crate::test_helpers::MeshComputer;

async fn listen(computer: &MeshComputer, limits: Limits) -> (Listener, SocketAddr) {
    let listener = Listener::start(
        computer.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits,
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    (listener, address)
}

async fn send_line(session: &Outbound, line: &[u8]) -> Result<String, PeerError> {
    let (read, mut write) = session.open().await?;
    write.write_all(line).await.unwrap();
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.unwrap();
    Ok(reply)
}

async fn call(session: &Outbound, request: &Request) -> Response {
    let mut line = serde_json::to_vec(request).unwrap();
    line.push(b'\n');
    serde_json::from_str(&send_line(session, &line).await.unwrap()).unwrap()
}

fn code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

fn kill(root: &std::path::Path) -> Request {
    Request::Kill {
        project_root: root.display().to_string(),
        target: KillTarget::All,
        exclude: Vec::new(),
    }
}

/// The audit lines written so far (they are written off the request path).
async fn audit_lines(computer: &MeshComputer, until: impl Fn(&str) -> bool) -> String {
    let path = pu_core::mesh::store::mesh_dir(&computer.home).join("audit.log");
    for _ in 0..200 {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if until(&text) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    std::fs::read_to_string(&path).unwrap_or_default()
}

#[tokio::test]
async fn given_a_grant_should_allow_the_operation_on_the_same_session_and_audit_it() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let secret = project.path().join("secret-path-text");
    std::fs::create_dir_all(&secret).unwrap();

    let before = call(&session, &kill(&secret)).await;
    a.grant(&b, &["kill"]);
    let after = call(&session, &kill(&secret)).await;
    let shutdown = call(&session, &Request::Shutdown).await;

    assert_eq!(code(&before), Some(NOT_GRANTED));
    assert_ne!(code(&after), Some(NOT_GRANTED), "{after:?}");
    assert_eq!(code(&shutdown), Some(NOT_GRANTED));
    let log = audit_lines(&a, |text| text.matches(" op=").count() >= 3).await;
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" op=")).collect();
    assert_eq!(lines.len(), 3, "{log}");
    let peer = format!("peer={} ", b.member_id);
    assert!(lines[0].contains(&peer), "{}", lines[0]);
    assert!(lines[0].contains(" op=kill "), "{}", lines[0]);
    assert!(lines[0].contains(" outcome=not_granted "), "{}", lines[0]);
    assert!(
        lines[0].contains(" project=- agent=- policy="),
        "{}",
        lines[0]
    );
    // Authorized: the request reached the operation (an uninitialized
    // project here).
    assert!(
        lines[1].contains(" outcome=error:NOT_INITIALIZED "),
        "{}",
        lines[1]
    );
    assert!(lines[2].contains(" op=shutdown "), "{}", lines[2]);
    assert!(!log.contains("secret-path-text"), "{log}");
    assert!(
        log.lines()
            .any(|l| l.contains("event=open") && l.contains(&peer) && l.contains("outcome=ok")),
        "{log}"
    );
}

#[tokio::test]
async fn given_a_line_over_one_mib_should_answer_frame_too_large() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();

    // The server answers and closes the channel while the upload is still
    // going, so write and read at once.
    let (read, mut write) = session.open().await.unwrap();
    let upload = tokio::spawn(async move {
        let mut line = vec![b'x'; 1024 * 1024 + 1];
        line.push(b'\n');
        let _ = write.write_all(&line).await;
    });
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.unwrap();
    upload.abort();

    let response: Response = serde_json::from_str(&reply).unwrap();
    assert_eq!(code(&response), Some("FRAME_TOO_LARGE"));
    // The session lives on for the next request.
    let project = tempfile::tempdir().unwrap();
    let status = call(
        &session,
        &Request::Status {
            project_root: project.path().display().to_string(),
            agent_id: None,
        },
    )
    .await;
    assert_ne!(code(&status), Some(NOT_GRANTED));
}

#[tokio::test]
async fn given_the_in_flight_limit_should_refuse_the_next_channel_with_peer_busy() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let limits = Limits {
        member_in_flight: 2,
        ..Limits::default()
    };
    let (_listener, address) = listen(&a, limits).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();

    // Two channels that send nothing hold their requests open.
    let first = session.open().await.unwrap();
    let _second = session.open().await.unwrap();
    let third = session.open().await;

    assert_eq!(third.err().map(|e| e.code), Some(PEER_BUSY.to_string()));
    drop(first);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match session.open().await {
            Ok(_) => break,
            Err(error) => {
                assert_eq!(error.code, PEER_BUSY);
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the slot never freed"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

#[tokio::test]
async fn given_the_member_session_cap_should_tell_the_next_session_peer_busy() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let limits = Limits {
        member_sessions: 2,
        ..Limits::default()
    };
    let (_listener, address) = listen(&a, limits).await;

    let _one = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let _two = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let three = dial(&b.engine, &a.member_id, &[address], DialLimits::default()).await;

    // The third gets its hello answered, then PEER_BUSY on control.
    let error = match three {
        Err(error) => error,
        Ok(session) => {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while !session.is_closed() {
                assert!(tokio::time::Instant::now() < deadline, "never closed");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            session.open().await.err().unwrap()
        }
    };
    assert_eq!(error.code, PEER_BUSY, "{error}");
    assert_eq!(a.engine.mesh_sessions().inbound(), 2);
}

fn kill_grant(b: &MeshComputer, a: &MeshComputer, project: &str) -> pu_core::mesh::policy::Grant {
    pu_core::mesh::policy::Grant {
        from: b.member_id.clone(),
        to: a.member_id.clone(),
        ops: vec!["kill".into()],
        projects: Some(vec![project.into()]),
        expires_at: None,
    }
}

/// C26: authorization reads the policy in force at each request, so a
/// later policy narrowing the grant to another project refuses the next
/// request on the same live session.
#[tokio::test]
async fn given_a_policy_narrowing_the_grant_to_another_project_should_refuse_on_the_same_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = pu_core::canon::CanonicalPath::canonical(dir.path()).unwrap();
    a.engine
        .set_project_id_for_test(&project.display().to_string(), "p-one");

    a.store
        .grant(kill_grant(&b, &a, "p-one"), super::unix_now())
        .unwrap();
    let allowed = call(&session, &kill(&project)).await;

    let mut narrowed = a.store.policy().unwrap().unwrap().next(super::unix_now());
    narrowed.grants = vec![kill_grant(&b, &a, "p-two")];
    let envelope = narrowed.sign(&a.store.root().unwrap().unwrap()).unwrap();
    a.engine.apply_mesh_policy(&envelope).await.unwrap();
    let refused = call(&session, &kill(&project)).await;

    assert_ne!(code(&allowed), Some(NOT_GRANTED), "{allowed:?}");
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
    assert!(!session.is_closed(), "the same session carried both");
}

/// C25: the global inbound cap, N allowed and N+1 closed before TLS.
#[tokio::test]
async fn given_the_global_session_cap_should_close_the_next_connection_before_tls() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let limits = Limits {
        sessions: 2,
        ..Limits::default()
    };
    let (_listener, address) = listen(&a, limits).await;

    let _one = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let _two = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let three = dial(&b.engine, &a.member_id, &[address], DialLimits::default()).await;

    assert_eq!(
        three.err().map(|e| e.code),
        Some(crate::engine_state::codes::PEER_UNREACHABLE.to_string())
    );
    assert_eq!(a.engine.mesh_sessions().inbound(), 2);
}

/// C25: the per-source rate, N new sessions a minute allowed and the next
/// closed before TLS, even once the earlier ones have ended.
#[tokio::test]
async fn given_the_source_rate_should_close_the_next_connection_before_tls() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let limits = Limits {
        new_per_minute: 2,
        ..Limits::default()
    };
    let (_listener, address) = listen(&a, limits).await;

    for _ in 0..2 {
        let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
            .await
            .unwrap();
        session.close();
    }
    let third = dial(&b.engine, &a.member_id, &[address], DialLimits::default()).await;

    assert_eq!(
        third.err().map(|e| e.code),
        Some(crate::engine_state::codes::PEER_UNREACHABLE.to_string())
    );
}

/// C25: a burst of 1000 handshakes from one source is shed without
/// queueing, and the daemon's local requests stay within C15's 50 ms p99.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_burst_of_1000_handshakes_should_keep_local_requests_within_c15() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a, Limits::default()).await;
    let burst = tokio::spawn(async move {
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(100));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..1000 {
            let permit = gate.clone().acquire_owned().await.unwrap();
            tasks.spawn(async move {
                let _permit = permit;
                if let Ok(mut tcp) = tokio::net::TcpStream::connect(address).await {
                    // Not a TLS hello: the handshake fails or the source is
                    // already over its rate.
                    let _ = tcp.write_all(b"\x16\x03\x01\x00\x05hello").await;
                    let mut sink = Vec::new();
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        tokio::io::AsyncReadExt::read_to_end(&mut tcp, &mut sink),
                    )
                    .await;
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    });

    let mut samples = Vec::new();
    while !burst.is_finished() {
        let started = std::time::Instant::now();
        let response = a.engine.handle_request(Request::Health).await;
        samples.push(started.elapsed());
        assert!(
            matches!(response, Response::HealthReport { .. }),
            "{response:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    burst.await.unwrap();

    samples.sort();
    assert!(samples.len() >= 10, "{} samples", samples.len());
    let p99 = samples[(samples.len() * 99).div_ceil(100) - 1];
    assert!(p99 <= Duration::from_millis(50), "p99 {p99:?}");
    assert_eq!(a.engine.mesh_sessions().inbound(), 0);
}
