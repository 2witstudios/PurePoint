//! `MeshPeerCall` through the local dispatch, to a real peer daemon.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use super::tests::pair;
use super::*;
use crate::engine_state::codes::PEER_UNREACHABLE;
use crate::ipc_server::conn::IntoConn as _;
use crate::mesh::edge::{Limits, ListenConfig, Listener};
use crate::principal::NOT_GRANTED;
use crate::test_helpers::MeshComputer;

/// Send `request` to `member` through `engine`'s local dispatch; the first
/// line relayed back.
async fn call(engine: &Arc<Engine>, member: &str, request: Request) -> Response {
    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, _client_write) = client.into_conn();
    let line = serde_json::to_string(&Request::MeshPeerCall {
        member: member.into(),
        request: Box::new(request),
    })
    .unwrap();
    let engine = engine.clone();
    let dispatch = tokio::spawn(async move {
        IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &Notify::new(),
            &Principal::Local,
        )
        .await
    });
    let mut reply = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        BufReader::new(client_read).read_line(&mut reply),
    )
    .await
    .expect("no reply")
    .unwrap();
    dispatch.abort();
    serde_json::from_str(&reply).unwrap()
}

fn code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

#[tokio::test]
async fn given_a_kept_address_should_relay_a_call_to_the_member_and_its_answer_back() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().display().to_string();

    // By roster name, a default read answered by A.
    let status = call(
        &b.engine,
        "a",
        Request::Status {
            project_root: root.clone(),
            agent_id: None,
        },
    )
    .await;
    // A mutation without a grant: A refuses it.
    let kill = call(
        &b.engine,
        &a.member_id,
        Request::Kill {
            project_root: root,
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        },
    )
    .await;

    assert_ne!(code(&status), Some(NOT_GRANTED), "{status:?}");
    assert!(code(&status) != Some(PEER_UNREACHABLE), "{status:?}");
    assert_eq!(code(&kill), Some(NOT_GRANTED));
    // Both calls used one outbound session.
    let outbound: Vec<_> = b
        .engine
        .mesh_sessions()
        .list()
        .into_iter()
        .filter(|s| s.direction == crate::mesh::sessions::Direction::Outbound)
        .collect();
    assert_eq!(outbound.len(), 1);
}

#[tokio::test]
async fn given_no_address_for_a_member_should_answer_peer_unreachable() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");

    let response = call(&b.engine, &a.member_id, Request::Health).await;

    assert_eq!(code(&response), Some(PEER_UNREACHABLE), "{response:?}");
}

/// C24 Rev 2.5.1 (a), (b): an admin request, and a nested call, are refused
/// here before any dial (no address is known, yet the answer is
/// `not_granted`, not `PEER_UNREACHABLE`).
#[tokio::test]
async fn given_an_admin_or_nested_call_should_refuse_it_locally_before_dialling() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");

    let shutdown = call(&b.engine, &a.member_id, Request::Shutdown).await;
    let revoke = call(
        &b.engine,
        &a.member_id,
        Request::MeshRevoke {
            member: b.member_id.clone(),
            reason: None,
        },
    )
    .await;
    let nested = call(
        &b.engine,
        &a.member_id,
        Request::MeshPeerCall {
            member: a.member_id.clone(),
            request: Box::new(Request::Health),
        },
    )
    .await;

    for response in [&shutdown, &revoke, &nested] {
        assert_eq!(code(response), Some(NOT_GRANTED), "{response:?}");
    }
    assert!(
        b.engine.mesh_sessions().list().is_empty(),
        "nothing was dialled"
    );
}

/// C24 Rev 2.5.1 (d): hanging up a relayed attach closes its channel, which
/// ends the attach on the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_local_hang_up_should_end_the_relayed_attach_on_the_member() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["attach"]);
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path())
        .unwrap()
        .display()
        .to_string();
    a.engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };

    // B's local client relays an attach and reads its first answer.
    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, client_write) = client.into_conn();
    let line = serde_json::to_string(&Request::MeshPeerCall {
        member: a.member_id.clone(),
        request: Box::new(Request::Attach {
            agent_id: agent_id.clone(),
            replay: None,
            client_id: None,
        }),
    })
    .unwrap();
    let engine = b.engine.clone();
    let dispatch = tokio::spawn(async move {
        IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &Notify::new(),
            &Principal::Local,
        )
        .await
    });
    let mut client_read = BufReader::new(client_read);
    let mut ready = String::new();
    client_read.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("attach_ready"), "{ready}");
    let audit = pu_core::mesh::store::mesh_dir(&a.home).join("audit.log");
    let attach_lines = || {
        std::fs::read_to_string(&audit)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains(" op=attach "))
            .count()
    };
    // The attach is still open on A: its audit line comes when it ends.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(attach_lines(), 0, "the attach ended early");

    drop(client_read);
    drop(client_write);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while attach_lines() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the hang-up never ended the attach on the member"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), dispatch).await;
    a.engine
        .handle_request(Request::Kill {
            project_root: root,
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_should_never_relay_a_call_onward() {
    let (_, response, _) = super::principal_tests::dispatch_on(
        Arc::new(Engine::new()),
        crate::test_helpers::unchecked_peer("m-peer"),
        &Request::MeshPeerCall {
            member: "m-other".into(),
            request: Box::new(Request::Shutdown),
        },
    )
    .await;
    assert_eq!(code(&response), Some(NOT_GRANTED));
}

/// MESH-ISSUE.30: a relayed stream whose channel ends cleanly a moment
/// before its session closes still ends with the session's code. The agent
/// exits (the attach channel's EOF reaches B first), then A revokes B
/// 150 ms later, inside the relay's wait.
///
/// Timed from the agent's exit, not from `Kill`'s answer (MESH-ISSUE.50):
/// `Kill` answers only after its manifest write, which on a slow Windows
/// disk can put the revocation past the relay's 500 ms wait. A session
/// closing that long after a clean end rightly isn't the stream's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_session_closing_just_after_a_stream_ends_should_still_relay_its_code() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["attach"]);
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path())
        .unwrap()
        .display()
        .to_string();
    a.engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };

    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, _client_write) = client.into_conn();
    let line = serde_json::to_string(&Request::MeshPeerCall {
        member: a.member_id.clone(),
        request: Box::new(Request::Attach {
            agent_id: agent_id.clone(),
            replay: None,
            client_id: None,
        }),
    })
    .unwrap();
    let engine = b.engine.clone();
    let _dispatch = tokio::spawn(async move {
        IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &Notify::new(),
            &Principal::Local,
        )
        .await
    });
    let mut client_read = BufReader::new(client_read);
    let mut ready = String::new();
    client_read.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("attach_ready"), "{ready}");

    // The process has exited when this returns: the attach channel ends now.
    a.engine
        .stop_agents_for_test(std::slice::from_ref(&agent_id))
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    a.engine.revoke_now(&b.member_id);

    let mut rest = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read_to_end(&mut client_read, &mut rest),
    )
    .await
    .expect("the relayed attach never ended")
    .unwrap();
    let rest = String::from_utf8_lossy(&rest);
    let last = rest
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let last: Response =
        serde_json::from_str(last).unwrap_or_else(|e| panic!("no closing line ({e}): {rest:?}"));
    assert_eq!(code(&last), Some("REVOKED"), "{last:?}");
}
