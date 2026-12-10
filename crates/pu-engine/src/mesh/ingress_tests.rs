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
