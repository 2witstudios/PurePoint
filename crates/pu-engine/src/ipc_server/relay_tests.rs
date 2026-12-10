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

    let response = call(&b.engine, &a.member_id, Request::Shutdown).await;

    assert_eq!(code(&response), Some(PEER_UNREACHABLE), "{response:?}");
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
