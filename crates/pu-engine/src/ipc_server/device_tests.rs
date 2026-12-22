//! C45 (R20, ruling 25): daemon connections bound to a device session.

use std::time::Duration;

use super::tests::pair;
use super::*;
use crate::engine_state::codes::REVOKED;
use crate::ipc_server::conn::IntoConn as _;
use crate::principal::NOT_GRANTED;
use pu_core::mesh::root::MemberKind;
use tokio::sync::watch;

struct Client {
    read: BufReader<conn::ConnReader>,
    write: conn::ConnWriter,
}

impl Client {
    async fn send(&mut self, request: &Request) {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        self.write.write_all(&line).await.unwrap();
    }

    /// The next response, or `None` once the daemon closed the connection.
    async fn next(&mut self) -> Option<Response> {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(5), self.read.read_line(&mut line))
            .await
            .expect("an answer or a close")
            .unwrap();
        (read > 0).then(|| serde_json::from_str(&line).unwrap())
    }

    async fn call(&mut self, request: &Request) -> Response {
        self.send(request).await;
        self.next().await.expect("an answer")
    }
}

/// A daemon connection on `engine`, served as the socket serves one.
async fn connect(engine: &Arc<Engine>) -> Client {
    let (server, client) = pair().await;
    tokio::spawn(IpcServer::handle_connection(
        server,
        engine.clone(),
        Arc::new(Notify::new()),
        FIRST_LINE_TIMEOUT,
    ));
    let (read, write) = client.into_conn();
    Client {
        read: BufReader::new(read),
        write,
    }
}

/// An engine in a test mesh, and a device session open on it for a device
/// granted `ops`: the session ID and the sender that closes it.
fn device_session(
    ops: &[&str],
) -> (
    crate::test_helpers::TestMesh,
    Arc<Engine>,
    crate::mesh::device::Open,
    watch::Sender<Option<String>>,
) {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new().with_push_dir(mesh.home.join("push")));
    mesh.install(&engine);
    let Principal::Peer(device) = mesh.member(MemberKind::Device, "phone", ops) else {
        unreachable!()
    };
    let (close, closed) = watch::channel(None);
    let open = engine
        .mesh_device_sessions()
        .open_now(device.cert, closed, 7, here());
    (mesh, engine, open, close)
}

fn code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

/// R20: a session this daemon doesn't hold open binds nothing: `REVOKED`,
/// and the connection closes.
#[tokio::test(flavor = "current_thread")]
async fn given_an_unknown_session_should_answer_revoked_and_close() {
    let (_mesh, engine, _open, _close) = device_session(&[]);
    let mut client = connect(&engine).await;

    let response = client
        .call(&Request::BindDeviceSession {
            session: "00".repeat(16),
        })
        .await;

    assert_eq!(code(&response), Some(REVOKED), "{response:?}");
    assert!(client.next().await.is_none(), "closed");
}

/// Ruling 25: on a bound connection `CheckGrant` answers by the device's
/// grants, with C43's detail when refused.
#[tokio::test(flavor = "current_thread")]
async fn given_a_bound_connection_should_check_the_devices_grants() {
    let (_mesh, engine, open, _close) = device_session(&["push_register"]);
    let mut client = connect(&engine).await;
    let bound = client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;
    assert!(matches!(bound, Response::Ok), "{bound:?}");

    let granted = client
        .call(&Request::CheckGrant {
            op: "push_register".into(),
            project_id: None,
            any_project: false,
        })
        .await;
    let refused = client
        .call(&Request::CheckGrant {
            op: "point_guard".into(),
            project_id: Some("p-elsewhere".into()),
            any_project: false,
        })
        .await;

    assert!(matches!(granted, Response::Ok), "{granted:?}");
    let Response::Error { code, detail, .. } = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(code, NOT_GRANTED);
    let detail = detail.as_ref().unwrap();
    assert_eq!(detail.op.as_deref(), Some("point_guard"));
    assert!(detail.member_id.is_some(), "{detail:?}");
    // Its grant covers every project, so it may see the project named.
    assert_eq!(detail.project_id.as_deref(), Some("p-elsewhere"));
}

/// P5b review #1: Point Guard chat acts across every project, so the bridge
/// asks its parts on no project. Manage limited to one project (its group
/// ops unscoped beside it, as `pu mesh grant --preset` splits them) answers
/// those for any project only: `point_guard` alone opens nothing. View for
/// the whole computer answers `point_guard` and `attach` on no project.
#[tokio::test(flavor = "current_thread")]
async fn given_manage_on_one_project_should_grant_chats_parts_only_in_that_project() {
    use pu_core::mesh::policy::{GROUP_OPS, presets};
    let project = "p-aaaaaaaaaaaaaaaa";
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new().with_push_dir(mesh.home.join("push")));
    mesh.install(&engine);
    let device = mesh.member(MemberKind::Device, "phone", &[]);
    let manage = presets::ops("manage").unwrap();
    let (groups, rest): (Vec<&str>, Vec<&str>) = manage
        .iter()
        .map(String::as_str)
        .partition(|op| GROUP_OPS.contains(op));
    assert!(groups.contains(&"point_guard"), "{groups:?}");
    mesh.grant(&device, &rest, Some(vec![project.into()]));
    mesh.grant(&device, &groups, None);
    let viewer = mesh.member(MemberKind::Device, "tablet", presets::VIEW);

    let check = |op: &str, any_project: bool| Request::CheckGrant {
        op: op.into(),
        project_id: None,
        any_project,
    };
    for (who, expect) in [
        // [point_guard, attach, input, create_worktree] on no project, then
        // attach for any project.
        (device, [true, false, false, false, true]),
        (viewer, [true, true, false, false, true]),
    ] {
        let Principal::Peer(peer) = who else {
            unreachable!()
        };
        let (_close, closed) = watch::channel(None);
        let open = engine
            .mesh_device_sessions()
            .open_now(peer.cert, closed, 7, here());
        let mut client = connect(&engine).await;
        let bound = client
            .call(&Request::BindDeviceSession {
                session: open.id.clone(),
            })
            .await;
        assert!(matches!(bound, Response::Ok), "{bound:?}");
        let mut answers = Vec::new();
        for request in [
            check("point_guard", false),
            check("attach", false),
            check("input", false),
            check("create_worktree", false),
            check("attach", true),
        ] {
            answers.push(matches!(client.call(&request).await, Response::Ok));
        }
        assert_eq!(answers, expect);
    }
}

/// R20: every request on a bound connection is the device's, checked as a
/// peer's: an admin request (binding again among them) is `not_granted`.
#[tokio::test(flavor = "current_thread")]
async fn given_a_bound_connection_should_refuse_what_the_device_may_not_call() {
    let (_mesh, engine, open, _close) = device_session(&[]);
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;

    let again = client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;
    let shutdown = client.call(&Request::Shutdown).await;
    let status = client.call(&Request::MeshStatus).await;

    assert_eq!(code(&again), Some(NOT_GRANTED), "{again:?}");
    assert_eq!(code(&shutdown), Some(NOT_GRANTED), "{shutdown:?}");
    assert_eq!(code(&status), Some(NOT_GRANTED), "{status:?}");
}

/// R20: when the session ends, its bound connections get a final
/// `REVOKED` and close.
#[tokio::test(flavor = "current_thread")]
async fn given_the_session_ending_should_close_its_bound_connections_with_revoked() {
    let (_mesh, engine, open, close) = device_session(&[]);
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;

    close.send_replace(Some(REVOKED.into()));

    let last = client.next().await.expect("a last line");
    assert_eq!(code(&last), Some(REVOKED), "{last:?}");
    assert!(client.next().await.is_none(), "closed");
}

/// R20: binding is the first request on a connection, or nothing.
#[tokio::test(flavor = "current_thread")]
async fn given_a_bind_after_another_request_should_refuse_it() {
    let (_mesh, engine, open, _close) = device_session(&[]);
    let mut client = connect(&engine).await;
    client.call(&Request::Health).await;

    let late = client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;

    assert_eq!(code(&late), Some("INVALID_ARGUMENT"), "{late:?}");
}

/// Ruling 25: a peer computer never gets a grant check answered; a local
/// client may call anything.
#[tokio::test(flavor = "current_thread")]
async fn given_check_grant_from_a_computer_should_answer_not_granted() {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let computer = mesh.peer("b", &["push_register"]);
    let check = Request::CheckGrant {
        op: "push_register".into(),
        project_id: None,
        any_project: false,
    };

    let (_, from_peer, _) =
        super::principal_tests::dispatch_on(engine.clone(), computer, &check).await;
    let (_, from_local, _) =
        super::principal_tests::dispatch_on(engine, Principal::Local, &check).await;

    assert_eq!(code(&from_peer), Some(NOT_GRANTED), "{from_peer:?}");
    assert!(matches!(from_local, Response::Ok), "{from_local:?}");
}

/// The audit lines written so far.
async fn audit_of(mesh: &crate::test_helpers::TestMesh, engine: &Engine) -> String {
    engine.flush_mesh_audit(Duration::from_secs(5)).await;
    std::fs::read_to_string(pu_core::mesh::store::mesh_dir(&mesh.home).join("audit.log"))
        .unwrap_or_default()
}

/// C45: a device has at most 32 requests running here, over all its
/// sessions and bound connections; past that, `PEER_BUSY`, audited.
#[tokio::test(flavor = "current_thread")]
async fn given_32_requests_running_should_tell_the_next_peer_busy() {
    let (mesh, engine, open, _close) = device_session(&["health"]);
    let bound = engine.mesh_device_sessions().get(&open.id).unwrap();
    // Another session of the same device shares the budget.
    let (_close_other, closed) = watch::channel(None);
    let other = engine
        .mesh_device_sessions()
        .open_now(bound.cert.clone(), closed, 8, here());
    let shared = engine.mesh_device_sessions().get(&other.id).unwrap();
    assert!(Arc::ptr_eq(&bound.in_flight, &shared.in_flight));
    let running = bound
        .in_flight
        .clone()
        .acquire_many_owned(crate::mesh::device::IN_FLIGHT as u32)
        .await
        .unwrap();
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: other.id.clone(),
        })
        .await;

    let busy = client.call(&Request::Health).await;
    drop(running);
    let health = client.call(&Request::Health).await;

    assert_eq!(
        code(&busy),
        Some(crate::engine_state::codes::PEER_BUSY),
        "{busy:?}"
    );
    assert!(
        matches!(health, Response::HealthReport { .. }),
        "{health:?}"
    );
    let audit = audit_of(&mesh, &engine).await;
    let member = &bound.cert.member_id;
    assert!(
        audit.contains(&format!("peer={member} session=8 op=health"))
            && audit.contains("outcome=error:PEER_BUSY"),
        "{audit}"
    );
}

/// C45: A's audit names the device for each request on a bound
/// connection, refused or not.
#[tokio::test(flavor = "current_thread")]
async fn given_a_bound_connection_should_audit_each_request_as_the_device() {
    let (mesh, engine, open, _close) = device_session(&["health"]);
    let member = engine
        .mesh_device_sessions()
        .get(&open.id)
        .unwrap()
        .cert
        .member_id;
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;

    client.call(&Request::Health).await;
    client.call(&Request::Shutdown).await;

    let audit = audit_of(&mesh, &engine).await;
    let health = audit
        .lines()
        .find(|line| line.contains("op=health"))
        .unwrap_or_else(|| panic!("{audit}"));
    assert!(
        health.contains(&format!(
            "peer={member} session=7 op=health project=- agent=- policy="
        )) && health.contains(" outcome=ok ms="),
        "{health}"
    );
    let refused = audit
        .lines()
        .find(|line| line.contains("op=shutdown"))
        .unwrap_or_else(|| panic!("{audit}"));
    assert!(
        refused.contains(&format!("peer={member}")) && refused.contains("outcome=not_granted"),
        "{refused}"
    );
}

/// #585 gate (arch 7): a bound request the daemon answers with an error is
/// audited with that error, as a computer's is, not as `ok`.
#[tokio::test(flavor = "current_thread")]
async fn given_a_bound_request_answered_with_an_error_should_audit_that_error() {
    let (mesh, engine, open, _close) = device_session(&["push_register"]);
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;
    let member = engine
        .mesh_device_sessions()
        .get(&open.id)
        .unwrap()
        .cert
        .member_id;
    // Its own device ID (C2.1), with a label the registry refuses.
    let mut device =
        crate::push::registry::tests::registration(&crate::principal::device_push_id(&member));
    device.label = " ".into();

    let response = client.call(&Request::PushRegister { device }).await;

    assert_eq!(code(&response), Some("PUSH_INVALID"), "{response:?}");
    let audit = audit_of(&mesh, &engine).await;
    let line = audit
        .lines()
        .find(|line| line.contains("op=push_register"))
        .unwrap_or_else(|| panic!("{audit}"));
    assert!(line.contains(" outcome=error:PUSH_INVALID "), "{line}");
}

/// #585 gate (code 2, arch 9): a session that ends while a response line is
/// half written finishes that line before its `REVOKED`, so the bridge
/// reads the close as a line of its own.
#[tokio::test(flavor = "current_thread")]
async fn given_a_session_ending_mid_line_should_finish_the_line_before_revoked() {
    use tokio::io::AsyncReadExt as _;
    let (server, client) = pair().await;
    let (server_read, write) = server.into_conn();
    let mut writer = write.into_device();
    writer
        .write_all(b"{\"type\":\"output\",\"data\":\"cut")
        .await
        .unwrap();

    device::close(&mut writer, REVOKED, false).await;
    // The session ends whole. On Windows a named pipe's halves share one
    // handle, so the client sees the end only once both are gone.
    drop(writer);
    drop(server_read);

    let (mut read, _write) = client.into_conn();
    let mut text = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        read.read_to_string(&mut text),
    )
    .await
    .expect("the client sees the session end")
    .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[0], r#"{"type":"output","data":"cut"#);
    let closed: Response = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(code(&closed), Some(REVOKED), "{closed:?}");
}

/// Ruling 3 (#585 gate, direction c): the bridge asks whether a device may
/// call an op in any project, for what it shows (View or Control,
/// management). A grant limited to one project counts; one not held
/// doesn't.
#[tokio::test(flavor = "current_thread")]
async fn given_a_grant_in_one_project_should_answer_any_project_by_it() {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new().with_push_dir(mesh.home.join("push")));
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    mesh.grant(&phone, &["attach"], Some(vec!["p-one".into()]));
    mesh.install(&engine);
    let Principal::Peer(device) = phone else {
        unreachable!()
    };
    let (_close, closed) = watch::channel(None);
    let open = engine
        .mesh_device_sessions()
        .open_now(device.cert, closed, 7, here());
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;
    let check = |op: &str, any_project| Request::CheckGrant {
        op: op.into(),
        project_id: None,
        any_project,
    };

    let unscoped = client.call(&check("attach", false)).await;
    let anywhere = client.call(&check("attach", true)).await;
    let not_held = client.call(&check("input", true)).await;

    assert_eq!(code(&unscoped), Some(NOT_GRANTED), "{unscoped:?}");
    assert!(matches!(anywhere, Response::Ok), "{anywhere:?}");
    assert_eq!(code(&not_held), Some(NOT_GRANTED), "{not_held:?}");
}

/// A direct session from loopback, opened at 0.
fn here() -> crate::mesh::device::Where {
    crate::mesh::device::Where {
        since: 0,
        address: "127.0.0.1:1".into(),
        via_hub: None,
    }
}

/// C46 "After joining": a bound connection answers `MeshPolicyGet` with the
/// signed policy in force, whatever the device's grants, so the device can
/// refresh to a newer one (and checks it itself, C19); audited as the
/// device's. A peer computer still can't call it.
#[tokio::test(flavor = "current_thread")]
async fn given_a_bound_connection_should_answer_the_signed_policy() {
    let (mesh, engine, open, _close) = device_session(&[]);
    let member = engine
        .mesh_device_sessions()
        .get(&open.id)
        .unwrap()
        .cert
        .member_id;
    let mut client = connect(&engine).await;
    client
        .call(&Request::BindDeviceSession {
            session: open.id.clone(),
        })
        .await;

    let from_device = client.call(&Request::MeshPolicyGet).await;
    let from_local = engine.handle_request(Request::MeshPolicyGet).await;
    // Presence (C47's routes) answers as it does locally: here there is no
    // hub, so the same HUB_UNREACHABLE, not not_granted.
    let presence = client.call(&Request::MeshPresence).await;
    let local_presence = engine.handle_request(Request::MeshPresence).await;
    assert_eq!(
        serde_json::to_value(&presence).unwrap(),
        serde_json::to_value(&local_presence).unwrap()
    );
    assert_eq!(
        code(&presence),
        Some(crate::engine_state::codes::HUB_UNREACHABLE),
        "{presence:?}"
    );
    let (_, from_peer, _) = super::principal_tests::dispatch_on(
        engine.clone(),
        mesh.peer("b", &["health"]),
        &Request::MeshPolicyGet,
    )
    .await;

    let (
        Response::MeshPolicyResult {
            envelope, version, ..
        },
        Response::MeshPolicyResult {
            envelope: local,
            version: local_version,
            ..
        },
    ) = (&from_device, &from_local)
    else {
        panic!("{from_device:?} {from_local:?}");
    };
    assert_eq!(
        serde_json::to_value(envelope).unwrap(),
        serde_json::to_value(local).unwrap()
    );
    assert_eq!(version, local_version);
    assert_eq!(code(&from_peer), Some(NOT_GRANTED), "{from_peer:?}");
    let audit = audit_of(&mesh, &engine).await;
    assert!(
        audit.lines().any(|line| line
            .contains(&format!("peer={member} session=7 op=mesh_policy_get"))
            && line.contains(" outcome=ok ")),
        "{audit}"
    );
}

/// A browser stream checks each frame that drives the tab as its own
/// `browser` operation, so `browser_attach` alone (View) only watches: an
/// acknowledged frame is all it sends unchecked.
#[test]
fn given_a_browser_stream_frame_should_check_all_but_an_ack_as_driving() {
    use pu_core::protocol::BrowserOp;
    assert!(!super::streams::drives_tab(&BrowserOp::FrameAck {
        tab_id: None,
        seq: 1
    }));
    for op in [
        r#"{"action":"click","ref":"e1"}"#,
        r#"{"action":"type","text":"x"}"#,
        r#"{"action":"resize","width":10,"height":10}"#,
        r#"{"action":"navigate","url":"https://example.com"}"#,
        r#"{"action":"control","driver":"human"}"#,
    ] {
        let op: BrowserOp = serde_json::from_str(op).unwrap();
        assert!(super::streams::drives_tab(&op), "{op:?}");
    }
}

/// One `AsDevice` request from `relay` on a peer channel (MESH-AGG): the
/// first line it answers.
async fn as_device(
    engine: &Arc<Engine>,
    relay: Principal,
    device: &str,
    request: Request,
) -> Response {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let served = tokio::spawn(IpcServer::serve_peer_channel(ours, engine.clone(), relay));
    let (read, mut write) = tokio::io::split(theirs);
    let mut line = serde_json::to_vec(&Request::AsDevice {
        device: device.into(),
        request: Box::new(request),
    })
    .unwrap();
    line.push(b'\n');
    write.write_all(&line).await.unwrap();
    let mut reply = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        BufReader::new(read).read_line(&mut reply),
    )
    .await
    .expect("an answer")
    .unwrap();
    drop(write);
    let _ = served.await;
    serde_json::from_str(&reply).unwrap()
}

fn kill() -> Request {
    Request::Kill {
        project_root: "/nonexistent".into(),
        target: pu_core::protocol::KillTarget::All,
        exclude: Vec::new(),
    }
}

fn member_id(principal: &Principal) -> String {
    principal.peer_member_id().unwrap().to_string()
}

/// MESH-AGG: a computer relaying for a device runs the request when the
/// device and the computer may both make it.
#[tokio::test(flavor = "current_thread")]
async fn given_a_device_and_its_relay_both_granted_should_run_the_request() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["kill"]);
    let studio = mesh.peer("studio", &["kill"]);

    let response = as_device(&engine, studio, &member_id(&phone), kill()).await;

    assert_ne!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// MESH-AGG: the device gets no more through a computer than the computer
/// has here.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relay_without_the_grant_should_refuse_the_device() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["kill"]);
    let studio = mesh.peer("studio", &["health"]);

    let response = as_device(&engine, studio, &member_id(&phone), kill()).await;

    assert_eq!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// MESH-AGG: the computer gets no more by naming a device than the device
/// has here.
#[tokio::test(flavor = "current_thread")]
async fn given_a_device_without_the_grant_should_refuse_its_relay() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["health"]);
    let studio = mesh.peer("studio", &["kill"]);

    let response = as_device(&engine, studio, &member_id(&phone), kill()).await;

    assert_eq!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// MESH-AGG: only a device in the signed roster can be named; a computer
/// can't be passed off as one.
#[tokio::test(flavor = "current_thread")]
async fn given_a_member_that_is_not_a_device_should_refuse() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let other = mesh.peer("mini", &["kill"]);
    let studio = mesh.peer("studio", &["kill"]);

    let unknown = as_device(&engine, studio.clone(), "d-nosuchdevice", kill()).await;
    let computer = as_device(&engine, studio, &member_id(&other), kill()).await;

    assert_eq!(code(&unknown), Some(NOT_GRANTED), "{unknown:?}");
    assert_eq!(code(&computer), Some(NOT_GRANTED), "{computer:?}");
}

/// MESH-AGG: a grant check a computer relays answers for the device.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relayed_grant_check_should_answer_for_the_device() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["push_register"]);
    let studio = mesh.peer("studio", &[]);
    let check = |op: &str| Request::CheckGrant {
        op: op.into(),
        project_id: None,
        any_project: false,
    };

    let granted = as_device(
        &engine,
        studio.clone(),
        &member_id(&phone),
        check("push_register"),
    )
    .await;
    let refused = as_device(&engine, studio, &member_id(&phone), check("kill")).await;

    assert!(matches!(granted, Response::Ok), "{granted:?}");
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
}

/// MESH-AGG: `AsDevice` is only a relaying computer's: a local client and
/// a device itself are refused.
#[tokio::test(flavor = "current_thread")]
async fn given_as_device_from_a_local_client_or_device_should_refuse() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["kill"]);
    let wrapped = Request::AsDevice {
        device: member_id(&phone),
        request: Box::new(kill()),
    };

    let (_, local, _) =
        super::principal_tests::dispatch_on(engine.clone(), Principal::Local, &wrapped).await;
    let from_device = as_device(&engine, phone.clone(), &member_id(&phone), kill()).await;

    assert_eq!(code(&local), Some(NOT_GRANTED), "{local:?}");
    assert_eq!(code(&from_device), Some(NOT_GRANTED), "{from_device:?}");
}

/// MESH-AGG: the relaying computer rides with the device on every check, a
/// stream's frames included (they are checked the same way): a computer
/// that may only watch can't type by naming a device that may.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relay_that_may_only_watch_should_refuse_typing_for_a_device_that_may() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["attach", "input"]);
    let studio = mesh.peer("studio", &["attach"]);
    let Principal::Peer(relay) = &studio else {
        unreachable!()
    };
    let device = super::device::relayed_device(&engine, relay, &member_id(&phone)).unwrap();
    let typing = Request::Input {
        agent_id: "ag-x".into(),
        data: b"ls".to_vec(),
        submit: false,
        cancel_on_disconnect: false,
    };

    let refused = engine
        .authorize_request(&Principal::Peer(device.clone()), &typing)
        .await;
    let alone = engine
        .authorize_request(
            &Principal::Peer(crate::principal::PeerContext::new(device.cert)),
            &typing,
        )
        .await;

    assert_eq!(refused.err().as_deref().and_then(code), Some(NOT_GRANTED));
    assert!(alone.is_ok(), "the phone alone may type");
}
