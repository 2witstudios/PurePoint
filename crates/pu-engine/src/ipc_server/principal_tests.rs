//! The operation boundary at IPC dispatch (MESH-OPS).

use super::tests::pair;
use super::*;
use crate::principal::{NOT_GRANTED, PeerContext};

fn peer() -> Principal {
    Principal::Peer(PeerContext {
        machine_id: "m-peer".into(),
        grants: [crate::principal::ALL_PLAIN_OPERATIONS.to_string()].into(),
    })
}

async fn dispatch_as(principal: Principal, request: &Request) -> (bool, Response, bool) {
    let engine = Arc::new(Engine::new());
    let shutdown = Arc::new(Notify::new());
    let (server, client) = pair().await;
    let (read, mut write) = server.into_split();
    let (client_read, _client_write) = client.into_split();
    let line = serde_json::to_string(request).unwrap();
    let keep_open = IpcServer::dispatch_request_as(
        &line,
        &mut BufReader::new(read),
        &mut Vec::new(),
        &mut write,
        &engine,
        &shutdown,
        &principal,
    )
    .await;
    let mut reply = String::new();
    BufReader::new(client_read)
        .read_line(&mut reply)
        .await
        .unwrap();
    let response: Response = serde_json::from_str(&reply).unwrap();
    // `notify_one` stores a permit, so a shutdown requested above completes at once.
    let shut_down = tokio::time::timeout(std::time::Duration::from_millis(50), shutdown.notified())
        .await
        .is_ok();
    (keep_open, response, shut_down)
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_shutdown_should_answer_not_granted_and_keep_the_daemon_running() {
    let (keep_open, response, shut_down) = dispatch_as(peer(), &Request::Shutdown).await;
    assert!(
        matches!(&response, Response::Error { code, .. } if code == NOT_GRANTED),
        "{response:?}"
    );
    assert!(keep_open, "a refused request leaves the connection open");
    assert!(!shut_down, "a peer must not shut the daemon down");
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_local_shutdown_should_still_shut_down() {
    let (keep_open, response, shut_down) = dispatch_as(Principal::Local, &Request::Shutdown).await;
    assert!(matches!(response, Response::ShuttingDown), "{response:?}");
    assert!(!keep_open);
    assert!(shut_down);
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_operation_should_be_dispatched() {
    let (keep_open, response, shut_down) = dispatch_as(peer(), &Request::Health).await;
    assert!(
        matches!(response, Response::HealthReport { .. }),
        "{response:?}"
    );
    assert!(keep_open);
    assert!(!shut_down);
}
