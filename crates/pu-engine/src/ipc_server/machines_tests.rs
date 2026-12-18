//! Virtual machine sockets (C41) against real peer engines.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use pu_core::protocol::{ErrorDetail, Request, Response};
use pu_transport::{Endpoint, PeerIdentity};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;
use crate::mesh::edge::{Limits, ListenConfig, Listener as MeshListener};
use crate::principal::NOT_GRANTED;
use crate::test_helpers::MeshComputer;

/// `computer` listening on loopback, and `caller` keeping its address.
async fn listen(computer: &MeshComputer, caller: &MeshComputer) -> MeshListener {
    let listener = MeshListener::start(
        computer.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    caller
        .store
        .add_peer(&computer.member_id, &address.to_string())
        .unwrap();
    listener
}

/// Serve `computer`'s virtual sockets until the handle is dropped.
fn serve_sockets(computer: &MeshComputer) -> VirtualSockets {
    VirtualSockets::start(
        computer.engine.clone(),
        Arc::new(Semaphore::new(64)),
        PeerIdentity::is_same_user,
    )
}

fn path(on: &MeshComputer, member: &str) -> PathBuf {
    socket_path(on.store.dir(), member)
}

#[cfg(unix)]
async fn until(what: &str, mut check: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never: {what}"));
}

/// Whether `path` is served: a client can connect (on Unix the socket
/// file must exist too; a Windows pipe has no file).
async fn served(path: &Path) -> bool {
    #[cfg(unix)]
    if !path.exists() {
        return false;
    }
    let Ok(endpoint) = Endpoint::for_socket(path) else {
        return false;
    };
    pu_transport::connect(&endpoint).await.is_ok()
}

/// Whether `path` is no longer served: on Unix its socket file is removed,
/// and on every platform its `machines/<member-id>/` directory.
async fn gone(path: &Path) -> bool {
    let dir_gone = !path.parent().unwrap().exists();
    dir_gone
        && if cfg!(unix) {
            !path.exists()
        } else {
            !served(path).await
        }
}

async fn until_served(what: &str, path: &Path, want: bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !(if want {
            served(path).await
        } else {
            gone(path).await
        }) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never: {what}"));
}

/// A client on a virtual socket.
struct Client {
    read: BufReader<pu_transport::ReadHalf>,
    write: pu_transport::WriteHalf,
}

impl Client {
    async fn connect(path: &Path) -> Self {
        let stream = pu_transport::connect(&Endpoint::for_socket(path).unwrap())
            .await
            .unwrap();
        let (read, write) = stream.into_split();
        Self {
            read: BufReader::new(read),
            write,
        }
    }

    async fn line(&mut self) -> Option<Response> {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(10), self.read.read_line(&mut line))
            .await
            .expect("no line");
        match read {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
        }
    }

    async fn send(&mut self, request: &Request) -> Response {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        self.write.write_all(&line).await.unwrap();
        self.line().await.expect("the connection closed")
    }
}

fn refusal(response: &Response) -> (&str, ErrorDetail) {
    match response {
        Response::Error { code, detail, .. } => {
            (code, detail.as_deref().cloned().unwrap_or_default())
        }
        other => panic!("not an error: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_mesh_should_serve_each_other_computer_and_relay_requests_one_by_one() {
    let a = MeshComputer::create_read_only();
    let b = MeshComputer::join(&a, "b");
    let _a_listens = listen(&a, &b).await;
    let _sockets = serve_sockets(&b);
    let to_a = path(&b, &a.member_id);
    until_served("A's socket on B", &to_a, true).await;
    assert!(
        !served(&path(&b, &b.member_id)).await,
        "no socket for this computer"
    );
    // The transport binds, then makes the socket owner-only (its directory
    // is 0700 from the start), so wait for the mode rather than read it once.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        until("A's socket is owner-only", || {
            std::fs::metadata(&to_a).is_ok_and(|m| m.permissions().mode() & 0o777 == 0o600)
        })
        .await;
        let dir = std::fs::metadata(to_a.parent().unwrap()).unwrap();
        assert_eq!(
            dir.permissions().mode() & 0o777,
            0o700,
            "owner-only directory"
        );
    }

    let mut client = Client::connect(&to_a).await;
    // Health is A's, relayed: it names A's machine.
    match client.send(&Request::Health).await {
        Response::HealthReport { machine_id, .. } => {
            assert_eq!(machine_id.as_deref(), Some(a.member_id.as_str()))
        }
        other => panic!("{other:?}"),
    }
    // The same connection carries the next request: an admin request is
    // refused here, before any dial, and the connection stays open.
    let shutdown = client.send(&Request::Shutdown).await;
    let (code, detail) = refusal(&shutdown);
    assert_eq!(code, NOT_GRANTED);
    assert_eq!(detail.op.as_deref(), Some("shutdown"));
    assert_eq!(detail.member_id.as_deref(), Some(a.member_id.as_str()));
    let status = client.send(&Request::MeshStatus).await;
    assert_eq!(
        refusal(&status).0,
        NOT_GRANTED,
        "no Mesh* on a virtual socket"
    );
    // A refuses an operation outside B's grants, and says what it was.
    let kill = client
        .send(&Request::Kill {
            project_root: "/nonexistent".into(),
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        })
        .await;
    let (code, detail) = refusal(&kill);
    assert_eq!(code, NOT_GRANTED);
    assert_eq!(detail.op.as_deref(), Some("kill"));
    assert_eq!(detail.grant_hint, None, "B is no admin");
    // And still the connection answers.
    assert!(matches!(
        client.send(&Request::Health).await,
        Response::HealthReport { .. }
    ));
    // A garbled line is answered, not relayed.
    client.write.write_all(b"{not json\n").await.unwrap();
    let garbled = client.line().await.unwrap();
    assert_eq!(refusal(&garbled).0, "PARSE_ERROR");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_member_with_no_route_should_answer_peer_unreachable_per_request() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let _sockets = serve_sockets(&b);
    let to_a = path(&b, &a.member_id);
    until_served("A's socket on B", &to_a, true).await;

    let mut client = Client::connect(&to_a).await;
    let health = client.send(&Request::Health).await;
    let (code, detail) = refusal(&health);
    assert_eq!(code, crate::engine_state::codes::PEER_UNREACHABLE);
    assert_eq!(detail.member_id.as_deref(), Some(a.member_id.as_str()));
    // A second client is accepted meanwhile.
    let mut other = Client::connect(&to_a).await;
    assert_eq!(
        refusal(&other.send(&Request::Health).await).0,
        crate::engine_state::codes::PEER_UNREACHABLE
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_revoked_member_should_close_its_socket_with_revoked() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    // B learns C's roster entry.
    b.engine
        .apply_mesh_policy(&a.store.envelope().unwrap().unwrap())
        .await
        .unwrap();
    let _sockets = serve_sockets(&b);
    let to_c = path(&b, &c.member_id);
    until_served("C's socket on B", &to_c, true).await;
    let mut open = Client::connect(&to_c).await;

    let (envelope, _) = a
        .store
        .revoke(&c.member_id, "lost", None, unix_now())
        .unwrap();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();

    let last = open.line().await.expect("a closing line");
    let (code, detail) = refusal(&last);
    assert_eq!(code, crate::engine_state::codes::REVOKED);
    assert_eq!(detail.member_id.as_deref(), Some(c.member_id.as_str()));
    assert!(open.line().await.is_none(), "then the connection ends");
    until_served("C's socket removed", &to_c, false).await;
    assert!(served(&path(&b, &a.member_id)).await, "A's stays");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_this_computer_leaves_should_close_every_socket_with_not_in_mesh() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let _sockets = serve_sockets(&b);
    let to_a = path(&b, &a.member_id);
    until_served("A's socket on B", &to_a, true).await;
    let mut open = Client::connect(&to_a).await;

    let left = b
        .engine
        .handle_request(Request::MeshLeave { forget_root: false })
        .await;
    assert!(matches!(left, Response::MeshResult { .. }), "{left:?}");

    let last = open.line().await.expect("a closing line");
    assert_eq!(refusal(&last).0, crate::engine_state::codes::NOT_IN_MESH);
    until_served("A's socket removed", &to_a, false).await;
}

/// Review #6 on #545: an endpoint that cannot be bound is listed in mesh
/// status and tried again until it binds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_socket_that_cannot_bind_should_retry_it_and_show_it_in_mesh_status() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let to_a = path(&b, &a.member_id);
    // A file where the endpoint's directory goes.
    let blocker = to_a.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, "not a directory").unwrap();
    let unbound = || async {
        match b.engine.handle_request(Request::MeshStatus).await {
            Response::MeshResult {
                unbound_machine_sockets,
                ..
            } => unbound_machine_sockets.unwrap_or_default(),
            other => panic!("{other:?}"),
        }
    };
    let _sockets = serve_sockets(&b);
    tokio::time::timeout(Duration::from_secs(10), async {
        while unbound().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("mesh status never listed the unbound socket");
    let listed = unbound().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].member_id, a.member_id);
    assert!(!listed[0].error.is_empty());

    // With no mesh change, the retry binds it once it can.
    std::fs::remove_file(&blocker).unwrap();
    until_served("A's socket after the retry", &to_a, true).await;
    assert!(unbound().await.is_empty(), "no longer listed");
}

fn unix_now() -> i64 {
    super::now()
}

/// `SubscribeMesh` on the wire (ruling 8): `{type: snapshot, members}`
/// first, then `{type: event, …entry}`; any request ends the stream and
/// the connection goes back to request mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_subscribe_mesh_should_send_a_snapshot_then_whole_entry_events() {
    use crate::ipc_server::conn::IntoConn as _;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (server, client) = super::super::tests::pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, mut client_write) = client.into_conn();
    let engine = b.engine.clone();
    let line = serde_json::to_string(&Request::SubscribeMesh).unwrap();
    let served = tokio::spawn(async move {
        super::super::IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &tokio::sync::Notify::new(),
            &crate::principal::Principal::Local,
        )
        .await
    });
    let mut lines = BufReader::new(client_read);
    let mut next = async || {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(10), lines.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };

    let snapshot = next().await;
    assert_eq!(snapshot["type"], "snapshot", "{snapshot}");
    assert_eq!(snapshot["members"][0]["member_id"], a.member_id.as_str());
    assert!(snapshot["members"][0]["state"].is_null());
    let event = next().await;
    assert_eq!(event["type"], "event", "{event}");
    assert_eq!(event["member_id"], a.member_id.as_str());
    assert_eq!(event["state"], "unreachable");
    assert!(event["since"].is_i64());

    client_write
        .write_all(b"{\"type\":\"health\"}\n")
        .await
        .unwrap();
    let keep_open = tokio::time::timeout(Duration::from_secs(5), served)
        .await
        .unwrap()
        .unwrap();
    assert!(keep_open, "a request ends the stream, not the connection");
}

/// A peer can't watch this computer's mesh: `SubscribeMesh` is local only.
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_should_refuse_subscribe_mesh() {
    let (_, response, _) = crate::ipc_server::principal_tests::dispatch_on(
        Arc::new(Engine::new()),
        crate::test_helpers::unchecked_peer("m-peer"),
        &Request::SubscribeMesh,
    )
    .await;
    assert_eq!(refusal(&response).0, NOT_GRANTED);
}

/// Code review #5 on #545: an endpoint removed while a relayed line is
/// half written ends that line before its closing `Error`, so the client
/// can still read why.
#[tokio::test(flavor = "current_thread")]
async fn given_a_half_written_line_should_close_with_the_error_on_its_own_line() {
    let (server, client) = crate::ipc_server::tests::pair().await;
    let (_, write) = server.into_split();
    let mut writer = conn::ConnWriter::machine(write);
    assert!(writer.at_line_start());
    writer
        .write_all(b"{\"type\":\"output\",\"da")
        .await
        .unwrap();
    assert!(!writer.at_line_start());
    end(&mut writer, "m-x", REVOKED).await;
    drop(writer);

    let (read, _) = client.into_split();
    let mut lines = BufReader::new(read).lines();
    assert_eq!(
        lines.next_line().await.unwrap().as_deref(),
        Some("{\"type\":\"output\",\"da")
    );
    let last: Response = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(refusal(&last).0, REVOKED);
    assert_eq!(lines.next_line().await.unwrap(), None);

    // A whole line needs no newline of its own.
    let (server, client) = crate::ipc_server::tests::pair().await;
    let (_, write) = server.into_split();
    let mut writer = conn::ConnWriter::machine(write);
    writer.write_all(b"{}\n").await.unwrap();
    end(&mut writer, "m-x", REVOKED).await;
    drop(writer);
    let (read, _) = client.into_split();
    let mut lines = BufReader::new(read).lines();
    assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("{}"));
    assert!(
        lines
            .next_line()
            .await
            .unwrap()
            .unwrap()
            .contains("REVOKED")
    );
}

/// MESH-ISSUE.53: stopping the server removes every virtual socket and its
/// `machines/<member>/` directory, and the next start removes what a crash
/// left behind, a member no longer in the roster's included.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_stop_or_a_crash_should_leave_no_virtual_socket_behind() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let to_a = path(&b, &a.member_id);
    let sockets = serve_sockets(&b);
    until_served("A's socket on B", &to_a, true).await;
    drop(sockets);
    assert!(gone(&to_a).await, "a clean stop removes it");

    // A crash: the socket A had, and one for a computer that has since
    // left, are still on disk at the next start.
    let left = path(&b, "m-leftthemeshxyz");
    for stale in [&to_a, &left] {
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(stale, b"").unwrap();
    }
    let _sockets = serve_sockets(&b);
    assert!(gone(&left).await, "a member that left is removed at start");
    until_served("A's socket again", &to_a, true).await;
}

/// MESH-ISSUE.54: a `SubscribeMesh` client that stops reading is dropped
/// after a bounded write wait, rather than holding its connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_subscriber_that_stops_reading_should_be_dropped() {
    use crate::ipc_server::conn::IntoConn as _;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (server, client) = super::super::tests::pair().await;
    let (read, mut write) = server.into_conn();
    let engine = b.engine.clone();
    let line = serde_json::to_string(&Request::SubscribeMesh).unwrap();
    let served = tokio::spawn(async move {
        super::super::IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &tokio::sync::Notify::new(),
            &crate::principal::Principal::Local,
        )
        .await
    });
    // The client never reads. Each change is a large entry, so the
    // socket's buffer fills.
    let _client = client;
    let monitor = b.engine.mesh_monitor_for_test().clone();
    let member = a.member_id.clone();
    let flood = tokio::spawn(async move {
        for n in 0..10_000u32 {
            monitor.record_for_test(pu_core::protocol::MeshMemberState {
                member_id: member.clone(),
                state: Some("error".into()),
                error: Some(pu_core::protocol::MeshMemberError {
                    code: "X".into(),
                    message: format!("{n}{}", "x".repeat(64 * 1024)),
                }),
                ..Default::default()
            });
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let ended = tokio::time::timeout(Duration::from_secs(10), served).await;
    flood.abort();
    assert!(
        matches!(ended, Ok(Ok(false))),
        "the stalled stream ends: {ended:?}"
    );
}

/// A device joined to `admin`'s mesh, granted `ops` on `admin`: its
/// certificate as a session presents it.
fn device_on(admin: &MeshComputer, name: &str, ops: &[&str]) -> pu_core::mesh::root::MemberCert {
    use pu_core::identity::MachineIdentity as _;
    use pu_core::mesh::join::MeshJoinRequest;
    use pu_core::mesh::root::{MemberKind, from_pem, mesh_id_of_root, verify_member};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = crate::test_helpers::TestKey::generate();
    let request = MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), now)
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap();
    let (bundle, entry) = admin.store.sign_join(&request, now).unwrap();
    if !ops.is_empty() {
        admin
            .store
            .grant(
                pu_core::mesh::policy::Grant {
                    from: entry.id.clone(),
                    to: admin.member_id.clone(),
                    ops: ops.iter().map(|op| op.to_string()).collect(),
                    projects: None,
                    expires_at: None,
                },
                now,
            )
            .unwrap();
    }
    let root = from_pem("CERTIFICATE", &bundle.root_cert_pem).unwrap();
    let cert = from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap();
    verify_member(&root, &cert, &mesh_id_of_root(&root).unwrap(), now).unwrap()
}

fn kill() -> Request {
    Request::Kill {
        project_root: "/nonexistent".into(),
        target: pu_core::protocol::KillTarget::All,
        exclude: Vec::new(),
    }
}

/// MESH-AGG: a connection on B's socket for A, bound to a device session B
/// holds, reaches A as the device: A runs what the device and B may both
/// do there, refuses the rest, and the connection ends with the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_bound_device_session_should_reach_another_computer_as_the_device() {
    let a = MeshComputer::create_read_only();
    let b = MeshComputer::join(&a, "b");
    let phone = device_on(&a, "phone", &["kill"]);
    let tablet = device_on(&a, "tablet", &["health"]);
    // B is granted kill on A, and takes A's policy (which lists the devices).
    a.grant(&b, &["kill"]);
    let _a_listens = listen(&a, &b).await;
    let _sockets = serve_sockets(&b);
    let to_a = path(&b, &a.member_id);
    until_served("A's socket on B", &to_a, true).await;
    let here = crate::mesh::device::Where {
        since: 0,
        address: "127.0.0.1:1".into(),
        via_hub: None,
    };
    let (close_phone, closed) = tokio::sync::watch::channel(None);
    let phone_session = b
        .engine
        .mesh_device_sessions()
        .open_now(phone, closed, 1, here.clone());
    let (_close_tablet, closed) = tokio::sync::watch::channel(None);
    let tablet_session = b
        .engine
        .mesh_device_sessions()
        .open_now(tablet, closed, 2, here);

    let mut as_phone = Client::connect(&to_a).await;
    let bound = as_phone
        .send(&Request::BindDeviceSession {
            session: phone_session.id.clone(),
        })
        .await;
    assert!(matches!(bound, Response::Ok), "{bound:?}");
    let allowed = as_phone.send(&kill()).await;
    assert!(
        !matches!(&allowed, Response::Error { code, .. } if code == NOT_GRANTED),
        "the phone and B may both kill on A: {allowed:?}"
    );
    let check = as_phone
        .send(&Request::CheckGrant {
            op: "kill".into(),
            project_id: None,
            any_project: false,
        })
        .await;
    assert!(
        matches!(check, Response::Ok),
        "A answers for the phone: {check:?}"
    );

    let mut as_tablet = Client::connect(&to_a).await;
    as_tablet
        .send(&Request::BindDeviceSession {
            session: tablet_session.id.clone(),
        })
        .await;
    let refused = as_tablet.send(&kill()).await;
    assert_eq!(
        refusal(&refused).0,
        NOT_GRANTED,
        "the tablet may not kill on A"
    );

    close_phone.send(Some("REVOKED".into())).unwrap();
    let ended = as_phone.line().await.expect("a last line");
    assert_eq!(refusal(&ended).0, crate::engine_state::codes::REVOKED);
    assert!(as_phone.line().await.is_none(), "closed");
}
