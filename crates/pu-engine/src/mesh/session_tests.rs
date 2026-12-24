//! C22: the session handshake, admission and lifetime, between two real
//! engines in one mesh. The hello and lifetime tests run the session over
//! an in-memory stream; the listener tests run it over loopback TLS.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use pu_core::mesh::root::MemberCert;
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::edge::{Limits, ListenConfig, Listener};
use super::peer::{Hello, InboundLimits, InboundPeer, Outbound, PeerError, serve_inbound};
use super::route::{DialLimits, dial};
use super::sessions::{Caps, Direction};
use super::unix_now;
use crate::engine_state::codes::{CERT_EXPIRED, PEER_IDENTITY, PEER_VERSION, REVOKED};
use crate::principal::NOT_GRANTED;
use crate::test_helpers::MeshComputer;

fn cert_of(computer: &MeshComputer) -> MemberCert {
    computer.store.own_member(unix_now()).unwrap().unwrap()
}

/// `b` dials `a` over memory: `a` serves the inbound side for `peer`
/// (normally `b`'s certificate), `b` says `hello`.
async fn over_memory(
    a: &MeshComputer,
    b: &MeshComputer,
    peer: MemberCert,
    hello: Hello,
    limits: InboundLimits,
) -> (Result<Outbound, PeerError>, tokio::task::JoinHandle<()>) {
    over_memory_to(a, b, peer, cert_of(a), hello, limits).await
}

/// [`over_memory`], with `server` as the certificate `b` verified for `a`.
async fn over_memory_to(
    a: &MeshComputer,
    b: &MeshComputer,
    peer: MemberCert,
    server: MemberCert,
    hello: Hello,
    limits: InboundLimits,
) -> (Result<Outbound, PeerError>, tokio::task::JoinHandle<()>) {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let a_identity = a.engine.mesh_identity().unwrap();
    let guard = a
        .engine
        .mesh_sessions()
        .register_now(
            &peer.member_id,
            Direction::Inbound,
            "memory",
            unix_now(),
            Caps::default(),
        )
        .unwrap();
    let served = tokio::spawn(serve_inbound(
        a.engine.clone(),
        server_io,
        InboundPeer {
            cert: peer,
            address: "memory".into(),
        },
        Hello::ours(&a_identity),
        Some(guard),
        limits,
        None,
    ));
    let b_guard = b
        .engine
        .mesh_sessions()
        .register_now(
            &a.member_id,
            Direction::Outbound,
            "memory",
            unix_now(),
            Caps::default(),
        )
        .unwrap();
    let outbound = Outbound::start(
        std::sync::Arc::downgrade(&b.engine),
        client_io,
        server,
        hello,
        b_guard,
        Duration::from_secs(5),
        b.engine.mesh_budget().member(&a.member_id),
    )
    .await;
    (outbound, served)
}

fn hello_of(computer: &MeshComputer) -> Hello {
    Hello::ours(&computer.engine.mesh_identity().unwrap())
}

/// One request on a fresh channel; its first response line.
async fn call(session: &Outbound, request: &Request) -> Result<Response, PeerError> {
    let (read, mut write) = session.open().await?;
    let mut line = serde_json::to_vec(request).unwrap();
    line.push(b'\n');
    write.write_all(&line).await.unwrap();
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.unwrap();
    Ok(serde_json::from_str(&reply).unwrap())
}

fn status(root: &std::path::Path) -> Request {
    Request::Status {
        project_root: root.display().to_string(),
        agent_id: None,
    }
}

fn error_code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

#[tokio::test]
async fn given_a_hello_should_serve_default_reads_and_refuse_the_rest() {
    let a = MeshComputer::create_read_only();
    let b = MeshComputer::join(&a, "b");
    let (session, _served) =
        over_memory(&a, &b, cert_of(&b), hello_of(&b), Default::default()).await;
    let session = session.unwrap();
    assert_eq!(session.agreed.version, 2);
    assert_eq!(
        session.agreed.features,
        vec!["ops", "attach", "admins_added"]
    );
    let project = tempfile::tempdir().unwrap();

    let read = call(&session, &status(project.path())).await.unwrap();
    let admin = call(&session, &Request::Shutdown).await.unwrap();
    let kill = call(
        &session,
        &Request::Kill {
            project_root: project.path().display().to_string(),
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        },
    )
    .await
    .unwrap();

    assert_ne!(error_code(&read), Some(NOT_GRANTED), "{read:?}");
    assert_eq!(error_code(&admin), Some(NOT_GRANTED));
    assert_eq!(error_code(&kill), Some(NOT_GRANTED));
}

#[tokio::test]
async fn given_a_hello_naming_another_member_should_refuse_the_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    // b's TLS identity, c's name in the hello.
    let (session, served) =
        over_memory(&a, &b, cert_of(&b), hello_of(&c), Default::default()).await;

    // The server refuses; the client hears a closing session.
    assert!(
        session.is_err() || {
            let session = session.unwrap();
            session.open().await.is_err()
        }
    );
    tokio::time::timeout(Duration::from_secs(2), served)
        .await
        .expect("the session should end")
        .unwrap();
    assert!(a.engine.mesh_sessions().list().is_empty());
}

#[test]
fn given_a_hello_naming_another_member_should_be_a_peer_identity_error() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let error = super::peer::negotiate(&hello_of(&a), &hello_of(&c), &cert_of(&b)).unwrap_err();
    assert_eq!(error.code, PEER_IDENTITY);
}

#[tokio::test]
async fn given_versions_2_against_1_should_end_with_peer_version() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut hello = hello_of(&b);
    hello.versions = vec![1];

    let (session, served) = over_memory(&a, &b, cert_of(&b), hello, Default::default()).await;

    assert_eq!(
        session.err().map(|e| e.code),
        Some(PEER_VERSION.to_string())
    );
    tokio::time::timeout(Duration::from_secs(2), served)
        .await
        .expect("the server should close the session")
        .unwrap();
}

/// Ruling 12 on #545: the server's certificate expiring under this side's
/// own timer is the peer's.
#[tokio::test]
async fn given_the_servers_certificate_expiring_should_say_it_is_the_peers() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut expiring = cert_of(&a);
    expiring.expires_at = unix_now() + 1;
    let (session, _served) = over_memory_to(
        &a,
        &b,
        cert_of(&b),
        expiring,
        hello_of(&b),
        Default::default(),
    )
    .await;
    let session = session.unwrap();
    assert_eq!(
        session
            .ended_within(Duration::from_secs(5))
            .await
            .as_deref(),
        Some(CERT_EXPIRED)
    );
    assert_eq!(session.expired_whose(), Some("peer"));
}

#[tokio::test]
async fn given_a_certificate_past_its_expiry_should_close_the_session_with_cert_expired() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut expiring = cert_of(&b);
    expiring.expires_at = unix_now() + 1;
    let (session, served) = over_memory(&a, &b, expiring, hello_of(&b), Default::default()).await;
    let session = session.unwrap();

    tokio::time::timeout(Duration::from_secs(5), served)
        .await
        .expect("the session should close at expiry")
        .unwrap();
    // The client heard why.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !session.is_closed() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the client never closed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(session.closing_code().as_deref(), Some(CERT_EXPIRED));
    // The server named it: the dialler's own certificate (ruling 12).
    assert_eq!(session.expired_whose(), Some("self"));
    assert_eq!(
        session.open().await.err().map(|e| e.code),
        Some(CERT_EXPIRED.to_string())
    );
}

#[tokio::test]
async fn given_no_hello_within_the_deadline_should_end_the_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let guard = a
        .engine
        .mesh_sessions()
        .register_now(
            &b.member_id,
            Direction::Inbound,
            "m",
            unix_now(),
            Caps::default(),
        )
        .unwrap();
    let served = tokio::spawn(serve_inbound(
        a.engine.clone(),
        server_io,
        InboundPeer {
            cert: cert_of(&b),
            address: "memory".into(),
        },
        hello_of(&a),
        Some(guard),
        InboundLimits {
            hello: Duration::from_millis(200),
            ..Default::default()
        },
        None,
    ));
    // A mux client that never opens the control channel.
    let (read, write) = tokio::io::split(client_io);
    let _mux = pu_transport::mux::MuxClient::handshake(read, write, Default::default())
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), served)
        .await
        .expect("the session should end without a hello")
        .unwrap();
}

fn loopback_config() -> ListenConfig {
    ListenConfig {
        port: 0,
        hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        limits: Limits::default(),
        rescan: Duration::from_secs(10),
    }
}

async fn listen(computer: &MeshComputer) -> (Listener, SocketAddr) {
    let listener = Listener::start(computer.engine.clone(), loopback_config(), None);
    let address = listener.bound().await[0];
    (listener, address)
}

#[tokio::test]
async fn given_a_listener_should_admit_a_member_over_tls_and_serve_its_requests() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;

    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let read = call(&session, &status(project.path())).await.unwrap();

    assert_ne!(error_code(&read), Some(NOT_GRANTED), "{read:?}");
    let inbound = a.engine.mesh_sessions().list();
    assert_eq!(inbound.len(), 1);
    assert_eq!(inbound[0].member_id, b.member_id);
    assert_eq!(inbound[0].direction, Direction::Inbound);
    let outbound = b.engine.mesh_sessions().list();
    assert_eq!(outbound[0].member_id, a.member_id);
    assert_eq!(outbound[0].direction, Direction::Outbound);
}

#[tokio::test]
async fn given_a_candidate_answering_as_another_member_should_skip_it_for_the_next() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let (_a_listener, a_address) = listen(&a).await;
    let (_c_listener, c_address) = listen(&c).await;

    // c answers first in the list; b expects a.
    let session = dial(
        &b.engine,
        &a.member_id,
        &[c_address, a_address],
        DialLimits::default(),
    )
    .await
    .unwrap();
    assert_eq!(session.member_id, a.member_id);

    // With only the wrong candidate, the dial names the identity problem.
    let error = dial(&b.engine, &a.member_id, &[c_address], DialLimits::default())
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, PEER_IDENTITY, "{error}");
}

#[tokio::test]
async fn given_a_revoked_member_should_close_its_session_within_a_second_and_refuse_it_again() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();

    let started = std::time::Instant::now();
    a.engine.revoke_for_test(&b.member_id).await;
    while !session.is_closed() {
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the session outlived the revocation"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    assert_eq!(session.closing_code().as_deref(), Some(REVOKED));
    assert_eq!(
        session.open().await.err().map(|e| e.code),
        Some(REVOKED.to_string())
    );
    // The next connect fails at the policy step.
    assert!(
        dial(&b.engine, &a.member_id, &[address], DialLimits::default())
            .await
            .is_err()
    );
    // And the server never registered it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(a.engine.mesh_sessions().list().is_empty());
}

#[tokio::test]
async fn given_a_revoked_server_should_refuse_to_open_a_session_to_it() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    b.engine.revoke_for_test(&a.member_id).await;

    let error = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .err()
        .unwrap();

    assert_eq!(error.code, REVOKED);
}

/// Run `land` once, at the next registration on `computer`: after its
/// policy check admitted the member and before the session is counted.
fn at_next_registration(computer: &MeshComputer, land: impl Fn() + Send + Sync + 'static) {
    let fired = std::sync::atomic::AtomicBool::new(false);
    computer
        .engine
        .mesh_sessions()
        .set_before_register(move || {
            if !fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                land();
            }
        });
}

/// Review #4: a revocation landing between the server's policy check and
/// its registration still wins: no session is registered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_revocation_racing_an_inbound_admission_should_register_nothing() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    let (engine, member) = (a.engine.clone(), b.member_id.clone());
    at_next_registration(&a, move || engine.revoke_now(&member));

    let dialled = dial(&b.engine, &a.member_id, &[address], DialLimits::default()).await;

    assert!(dialled.is_err(), "the revoked member got a session");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// Review #4: the same race on the dialling side.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_revocation_racing_an_outbound_dial_should_refuse_it_with_revoked() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    let (engine, member) = (b.engine.clone(), a.member_id.clone());
    at_next_registration(&b, move || engine.revoke_now(&member));

    let error = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .err()
        .expect("a session to a revoked member was opened");

    assert_eq!(error.code, REVOKED, "{error}");
    assert!(b.engine.mesh_sessions().list().is_empty());
}

/// Review #4: a leave landing between the policy check and the
/// registration wins too, on both sides.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_leave_racing_a_registration_should_register_nothing_either_side() {
    use crate::engine_state::codes::NOT_IN_MESH;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let (_a_listener, a_address) = listen(&a).await;
    let (_b_listener, b_address) = listen(&b).await;
    let leave = |engine: std::sync::Arc<crate::engine::Engine>| {
        move || {
            let engine = engine.clone();
            // The leave is async: run it to the end on its own runtime
            // while this registration waits.
            let left = std::thread::spawn(move || {
                tokio::runtime::Runtime::new()
                    .unwrap()
                    .block_on(engine.handle_request(Request::MeshLeave { forget_root: false }))
            })
            .join()
            .unwrap();
            assert!(matches!(left, Response::MeshResult { .. }), "{left:?}");
        }
    };

    // Inbound: b leaves while admitting c.
    at_next_registration(&b, leave(b.engine.clone()));
    let inbound = dial(&c.engine, &b.member_id, &[b_address], DialLimits::default()).await;

    assert!(inbound.is_err(), "a session opened to a computer that left");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(b.engine.mesh_sessions().list().is_empty());

    // Outbound: c leaves while dialling a.
    at_next_registration(&c, leave(c.engine.clone()));
    let outbound = dial(&c.engine, &a.member_id, &[a_address], DialLimits::default()).await;

    assert_eq!(
        outbound.err().map(|e| e.code),
        Some(NOT_IN_MESH.to_string())
    );
    assert!(c.engine.mesh_sessions().list().is_empty());
}

/// Review #4: a cached route is reused only while its member is admitted:
/// a revocation that has landed, before its close has run, already refuses
/// the next request's route.
#[tokio::test]
async fn given_a_revocation_landed_before_its_close_should_not_reuse_the_route() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    let routes = b.engine.mesh_routes();
    let first = routes
        .route(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    assert!(!first.session.is_closed());

    b.engine.mark_revoked(&a.member_id);
    let again = routes
        .route(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await;

    assert_eq!(again.err().map(|e| e.code), Some(REVOKED.to_string()));
    assert!(first.session.is_closed(), "the refused route was closed");
}

/// MESH-ISSUE.54: the last dial records each candidate it skipped and why,
/// the monitor shows them, and a member's address comes from a direct
/// session whichever side dialled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_skipped_candidates_should_list_them_and_the_members_address() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let (_a_listens, a_address) = listen(&a).await;
    let (_c_listens, c_address) = listen(&c).await;
    // A candidate that hangs up at once, on every platform (a closed port
    // takes seconds to be refused on Windows, and the race would be over).
    let hangs_up = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let closed = hangs_up.local_addr().unwrap();
    let _hangs_up = tokio::spawn(async move {
        while let Ok((stream, _)) = hangs_up.accept().await {
            drop(stream);
        }
    });
    b.engine
        .mesh_routes()
        .route(
            &b.engine,
            &a.member_id,
            &[closed, c_address, a_address],
            DialLimits::default(),
        )
        .await
        .unwrap();
    let skipped = |candidate: SocketAddr, skipped: &str| pu_core::protocol::TriedRoute {
        candidate: candidate.to_string(),
        skipped: skipped.into(),
        route: Some("direct".into()),
    };
    let expected = vec![
        skipped(closed, "unreachable"),
        skipped(c_address, "identity"),
    ];
    assert_eq!(
        b.engine.mesh_routes().tried(&a.member_id),
        Some(expected.clone())
    );

    let entry = super::monitor::probe(&b.engine, &a.member_id).await;
    assert_eq!(entry.state.as_deref(), Some("ok"), "{entry:?}");
    assert_eq!(entry.tried, Some(expected));
    assert_eq!(entry.address, Some(a_address.to_string()));
    // A has only B's inbound session, and still knows B's address.
    let inbound = a.engine.mesh_member_address(&b.member_id);
    let session = a
        .engine
        .mesh_sessions()
        .list()
        .into_iter()
        .find(|s| s.member_id == b.member_id)
        .unwrap();
    assert_eq!(session.direction, Direction::Inbound);
    assert_eq!(inbound, Some(session.address));
}

/// MESH-ISSUE.54: why a candidate was skipped.
#[test]
fn given_a_failed_candidate_should_name_why_it_was_skipped() {
    for (code, message, skipped) in [
        (PEER_IDENTITY, "x", "identity"),
        (REVOKED, "x", "rule"),
        (CERT_EXPIRED, "x", "rule"),
        (PEER_VERSION, "x", "version"),
        (
            "PEER_UNREACHABLE",
            "1.2.3.4:1: no handshake within 5s",
            "timeout",
        ),
        (
            "PEER_UNREACHABLE",
            "1.2.3.4:1: connection refused",
            "unreachable",
        ),
    ] {
        assert_eq!(
            super::route::skip_reason(&PeerError::new(code, message)),
            skipped,
            "{code}: {message}"
        );
    }
}
