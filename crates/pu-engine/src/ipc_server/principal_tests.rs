//! The operation boundary at IPC dispatch (MESH-OPS).

use super::tests::pair;
use super::*;
use crate::ipc_server::conn::IntoConn as _;
use crate::principal::NOT_GRANTED;

fn peer() -> Principal {
    crate::test_helpers::unchecked_peer("m-peer")
}

async fn dispatch_as(principal: Principal, request: &Request) -> (bool, Response, bool) {
    dispatch_on(Arc::new(Engine::new()), principal, request).await
}

pub(super) async fn dispatch_on(
    engine: Arc<Engine>,
    principal: Principal,
    request: &Request,
) -> (bool, Response, bool) {
    let shutdown = Arc::new(Notify::new());
    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, _client_write) = client.into_conn();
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
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let granted = mesh.peer("peer", &["health"]);
    let (keep_open, response, shut_down) = dispatch_on(engine, granted, &Request::Health).await;
    assert!(
        matches!(response, Response::HealthReport { .. }),
        "{response:?}"
    );
    assert!(keep_open);
    assert!(!shut_down);
}

/// C20: a revoked peer gets REVOKED for everything, before its grants are
/// looked at and before a streamed request (a clone) starts.
#[tokio::test(flavor = "current_thread")]
async fn given_a_revoked_peer_should_answer_revoked_and_clone_nothing() {
    let engine = Arc::new(Engine::new());
    engine.revoke_for_test("m-peer").await;
    let tmp = tempfile::TempDir::new().unwrap();
    let dest = tmp.path().join("clone");
    let granted = peer();
    let clone = Request::CloneProject {
        request_id: "r1".into(),
        remote_url: "https://example.invalid/repo.git".into(),
        dest_dir: dest.to_string_lossy().into_owned(),
    };
    let (_, response, _) = dispatch_on(engine.clone(), granted, &clone).await;
    assert!(
        matches!(&response, Response::Error { code, .. } if code == crate::engine_state::codes::REVOKED),
        "{response:?}"
    );
    assert!(!dest.exists(), "a revoked peer's clone wrote {dest:?}");

    // REVOKED wins over not_granted: an operation outside its grants, and an
    // admin request, answer REVOKED too.
    let ungranted = peer();
    for request in [Request::Health, Request::Shutdown] {
        let (_, response, shut_down) =
            dispatch_on(engine.clone(), ungranted.clone(), &request).await;
        assert!(
            matches!(&response, Response::Error { code, .. } if code == crate::engine_state::codes::REVOKED),
            "{request:?}: {response:?}"
        );
        assert!(!shut_down);
    }
    let direct = engine.handle_request_as(&ungranted, Request::Health).await;
    assert!(
        matches!(&direct, Response::Error { code, .. } if code == crate::engine_state::codes::REVOKED),
        "{direct:?}"
    );
}

/// C43: the target's refusal names the operation and itself, and never a
/// grant hint (only the caller's admin daemon may add one, ruling 7).
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_outside_its_grants_should_name_the_operation_and_this_computer() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let granted = mesh.peer("peer", &["health"]);
    let kill = Request::Kill {
        project_root: "/nonexistent".into(),
        target: pu_core::protocol::KillTarget::All,
        exclude: Vec::new(),
    };
    let (_, response, _) = dispatch_on(engine, granted, &kill).await;
    let Response::Error {
        code,
        detail: Some(detail),
        ..
    } = &response
    else {
        panic!("{response:?}");
    };
    assert_eq!(code, NOT_GRANTED);
    assert_eq!(detail.op.as_deref(), Some("kill"));
    assert_eq!(detail.member_id.as_deref(), Some(mesh.me.as_str()));
    assert_eq!(detail.grant_hint, None);
    assert_eq!(detail.whose, None);
}
