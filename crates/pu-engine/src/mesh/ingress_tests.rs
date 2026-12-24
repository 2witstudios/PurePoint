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
    let a = MeshComputer::create_read_only();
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
    // Authorized: the request reached the engine, which refuses a peer's
    // root this computer never registered (R2 bridge contract 4).
    assert!(
        lines[1].contains(" outcome=error:PROJECT_NOT_REGISTERED "),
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

/// V7: a member with no room left in its budget has its next channel wait,
/// never refused; another member is served meanwhile.
#[tokio::test]
async fn given_a_member_out_of_budget_should_open_its_next_channel_when_room_comes_back() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let other = dial(&c.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let budget = a.engine.mesh_budget();
    let member = budget.member(&b.member_id);
    let taken = member.exhaust();

    let waiting = tokio::time::timeout(Duration::from_millis(200), session.open()).await;
    let served = other.open().await;
    drop(taken);
    let opened = tokio::time::timeout(Duration::from_secs(5), session.open()).await;

    assert!(waiting.is_err(), "{:?}", waiting.map(|r| r.err()));
    assert!(served.is_ok(), "{:?}", served.err());
    assert!(matches!(opened, Ok(Ok(_))));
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
    let envelope = a.store.sign(&narrowed).unwrap();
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

/// Sample local `Health` requests while `burst` runs, and until at least
/// `MIN_SAMPLES` were taken inside it: the burst repeats until the sampler
/// says stop, so every sample is taken under load. Returns the p99.
async fn p99_under<F, Fut>(engine: &std::sync::Arc<crate::engine::Engine>, burst: F) -> Duration
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    const MIN_SAMPLES: usize = 50;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rounds = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let running = {
        let (stop, rounds) = (stop.clone(), rounds.clone());
        tokio::spawn(async move {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                burst().await;
                rounds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        })
    };
    let mut samples = Vec::new();
    while samples.len() < MIN_SAMPLES || rounds.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        let started = std::time::Instant::now();
        let response = engine.handle_request(Request::Health).await;
        samples.push(started.elapsed());
        assert!(
            matches!(response, Response::HealthReport { .. }),
            "{response:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    running.await.unwrap();
    samples.sort();
    samples[(samples.len() * 99).div_ceil(100) - 1]
}

/// `count` connections to `address`, `parallel` at a time, each running
/// `one` to the end.
async fn connections<F, Fut>(address: SocketAddr, count: usize, parallel: usize, one: F)
where
    F: Fn(tokio::net::TcpStream) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(parallel));
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..count {
        let permit = gate.clone().acquire_owned().await.unwrap();
        let one = one.clone();
        tasks.spawn(async move {
            let _permit = permit;
            if let Ok(tcp) = tokio::net::TcpStream::connect(address).await {
                let _ = tokio::time::timeout(Duration::from_secs(5), one(tcp)).await;
            }
        });
    }
    while tasks.join_next().await.is_some() {}
}

/// C25: a burst of 1000 handshakes from one source is shed without
/// queueing, and the daemon's local requests stay within C15's 50 ms p99.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_burst_of_1000_handshakes_should_keep_local_requests_within_c15() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a, Limits::default()).await;

    let p99 = p99_under(&a.engine, move || {
        connections(address, 1000, 100, |mut tcp| async move {
            // Not a TLS hello: the handshake fails or the source is
            // already over its rate.
            let _ = tcp.write_all(b"\x16\x03\x01\x00\x05hello").await;
            let mut sink = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut tcp, &mut sink).await;
        })
    })
    .await;

    assert!(p99 <= Duration::from_millis(50), "p99 {p99:?}");
    assert_eq!(a.engine.mesh_sessions().inbound(), 0);
}

/// A TLS 1.3 client that checks the server is `a` and offers no
/// certificate: the server signs its half of every handshake before it
/// learns the client has nothing.
fn anonymous_client(a: &MeshComputer) -> tokio_rustls::TlsConnector {
    let identity = a.engine.mesh_identity().unwrap();
    // Any TLS 1.3 provider: only the server's profile is under test.
    #[allow(deprecated)]
    let mut config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(std::sync::Arc::new(super::verify::ServerVerifier {
        trust: identity.trust.clone(),
        expected: a.member_id.clone(),
    }))
    .with_no_client_auth();
    config.alpn_protocols = vec![super::ALPN_PEER.to_vec()];
    tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
}

/// Review #3: a burst of real handshakes from many sources (no source is
/// over its rate) holds at most the session cap of handshakes at once,
/// sheds the rest before TLS, and keeps local requests within C15.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_handshake_burst_from_many_sources_should_bound_handshakes_and_keep_c15() {
    let a = MeshComputer::create();
    let limits = Limits {
        sessions: 4,
        // Each connection stands for its own source: none is over its rate.
        new_per_minute: usize::MAX,
        ..Limits::default()
    };
    let (_listener, address) = listen(&a, limits).await;
    let connector = anonymous_client(&a);
    let name = rustls::pki_types::ServerName::try_from(super::server_name(&a.member_id)).unwrap();
    let signed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let p99 = {
        let signed = signed.clone();
        p99_under(&a.engine, move || {
            let (connector, name, signed) = (connector.clone(), name.clone(), signed.clone());
            connections(address, 1000, 200, move |tcp| {
                let (connector, name, signed) = (connector.clone(), name.clone(), signed.clone());
                async move {
                    // The server's certificate arrives once it has signed;
                    // the client is then refused for having no certificate.
                    let mut tls = match connector.connect(name, tcp).await {
                        Ok(tls) => tls,
                        Err(_) => return,
                    };
                    signed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let mut sink = Vec::new();
                    let _ = tokio::io::AsyncReadExt::read_to_end(&mut tls, &mut sink).await;
                }
            })
        })
        .await
    };

    assert!(p99 <= Duration::from_millis(50), "p99 {p99:?}");
    assert!(
        signed.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "some handshakes reached the server's signature"
    );
    let audit = audit_lines(&a, |text| text.contains("PEER_BUSY:handshakes")).await;
    assert!(
        audit.contains("PEER_BUSY:handshakes"),
        "the handshakes over the cap were shed before TLS:\n{audit}"
    );
    assert_eq!(a.engine.mesh_sessions().inbound(), 0);
}

/// Credentials for a new member of `a`'s mesh of `kind`, issued by its root.
fn member_of(a: &MeshComputer, kind: pu_core::mesh::root::MemberKind) -> super::edge::Credentials {
    use pu_core::identity::MachineIdentity as _;
    let key = crate::test_helpers::TestKey::generate();
    let spki = key.public_key_spki().to_vec();
    let root = a.store.root().unwrap().unwrap();
    super::edge::Credentials {
        cert_der: root.issue(kind, &spki).unwrap(),
        member_id: pu_core::mesh::root::member_id_from_spki(kind, &spki),
        key,
    }
}

/// Complete a TLS handshake to `a` at `address` as `me`, offering `alpn`,
/// and read what the server sends until it closes.
async fn handshake_to(
    a: &MeshComputer,
    address: SocketAddr,
    me: &super::edge::Credentials,
    alpn: Vec<Vec<u8>>,
) -> Vec<u8> {
    let trust = a.engine.mesh_identity().unwrap().trust;
    let mut config =
        super::edge::client_config(&trust, me, &a.member_id, super::edge::system_clock()).unwrap();
    config.alpn_protocols = alpn;
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from(super::server_name(&a.member_id)).unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
        .connect(name, tcp)
        .await
        .expect("the TLS handshake itself completes");
    let mut received = Vec::new();
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read_to_end(&mut tls, &mut received),
    )
    .await
    .expect("the server closed the connection");
    received
}

/// Review #5: a client that offers no ALPN completes TLS (rustls lets it)
/// but gets no session: `pu-peer/2` is required, never assumed.
#[tokio::test]
async fn given_a_client_offering_no_alpn_should_refuse_its_session() {
    use pu_core::mesh::root::MemberKind;
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a, Limits::default()).await;
    let me = member_of(&a, MemberKind::Computer);

    let received = handshake_to(&a, address, &me, Vec::new()).await;

    assert!(received.is_empty(), "no hello: {received:?}");
    let audit = audit_lines(&a, |text| text.contains("outcome=error:alpn")).await;
    assert!(audit.contains("alpn=- outcome=error:alpn"), "{audit}");
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// Review #5: `pu-peer/2` is between computers: a device's certificate,
/// valid in the mesh, gets no session on it. Since C45 (ruling 21) it fails
/// in the handshake itself.
#[tokio::test]
async fn given_a_device_certificate_should_refuse_its_session() {
    use pu_core::mesh::root::MemberKind;
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a, Limits::default()).await;
    let device = member_of(&a, MemberKind::Device);

    let received = handshake_to(&a, address, &device, vec![super::ALPN_PEER.to_vec()]).await;

    assert!(received.is_empty(), "no hello: {received:?}");
    let audit = audit_lines(&a, |text| text.contains("NotValidForName")).await;
    assert!(
        audit.contains("event=refuse") && audit.contains("outcome=error:handshake:"),
        "{audit}"
    );
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// A TLS server for `me` in `a`'s mesh with `alpn` on a loopback port,
/// accepting one connection and holding it open.
async fn tls_server(
    a: &MeshComputer,
    me: super::edge::Credentials,
    alpn: Vec<Vec<u8>>,
) -> SocketAddr {
    let trust = a.engine.mesh_identity().unwrap().trust;
    let mut config = super::edge::server_config(&trust, &me, super::edge::system_clock()).unwrap();
    config.alpn_protocols = alpn;
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        if let Ok(tls) = acceptor.accept(tcp).await {
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(tls);
        }
    });
    address
}

/// Review #5, the dialling side: a server that selects no ALPN is
/// PEER_VERSION, not a session.
#[tokio::test]
async fn given_a_server_selecting_no_alpn_should_refuse_it_with_peer_version() {
    use pu_core::mesh::root::MemberKind;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let server = member_of(&a, MemberKind::Computer);
    let member = server.member_id.clone();
    let address = tls_server(&a, server, Vec::new()).await;

    let error = dial(&b.engine, &member, &[address], DialLimits::default())
        .await
        .err()
        .expect("a session without pu-peer/2");

    assert_eq!(
        error.code,
        crate::engine_state::codes::PEER_VERSION,
        "{error}"
    );
}

/// Review #5, the dialling side: a device answering as the member dialled
/// is PEER_IDENTITY.
#[tokio::test]
async fn given_a_server_with_a_device_certificate_should_refuse_it_with_peer_identity() {
    use pu_core::mesh::root::MemberKind;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let device = member_of(&a, MemberKind::Device);
    let member = device.member_id.clone();
    let address = tls_server(&a, device, vec![super::ALPN_PEER.to_vec()]).await;

    let error = dial(&b.engine, &member, &[address], DialLimits::default())
        .await
        .err()
        .expect("a session with a device");

    assert_eq!(
        error.code,
        crate::engine_state::codes::PEER_IDENTITY,
        "{error}"
    );
}

/// Review #2: a peer cannot end an audit line or forge a field: an agent ID
/// is recorded only when it is a valid one, and every field is escaped.
#[tokio::test]
async fn given_a_newline_in_a_request_should_write_one_audit_line_with_nothing_forged() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let status = |agent: &str| Request::Status {
        project_root: project.path().display().to_string(),
        agent_id: Some(agent.to_string()),
    };

    call(
        &session,
        &status("ag-x\n123 peer=m-forged op=forged outcome=ok\r"),
    )
    .await;
    call(&session, &status("ag-ok123")).await;

    let log = audit_lines(&a, |text| text.matches(" op=").count() >= 2).await;
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" op=")).collect();
    assert_eq!(lines.len(), 2, "{log}");
    assert!(!log.contains("forged"), "{log}");
    assert!(!log.contains('\r'), "{log}");
    assert!(lines[0].contains(" agent=- "), "{}", lines[0]);
    assert!(lines[1].contains(" agent=ag-ok123 "), "{}", lines[1]);
}

/// Review #1: a deny naming a project holds for every way a request can
/// reach it: an agent addressed by ID (no root), a path inside it, and a
/// path this computer cannot place in any project (fail closed). A request
/// about no project, or a path in another project, is not denied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_project_deny_should_hold_for_agent_and_path_requests() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["logs", "fs_read", "health"]);
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let canonical = |dir: &tempfile::TempDir| {
        pu_core::canon::CanonicalPath::canonical(dir.path())
            .unwrap()
            .display()
            .to_string()
    };
    let (secret, open) = (canonical(&dirs.0), canonical(&dirs.1));
    for (root, id) in [(&secret, "p-secret"), (&open, "p-open")] {
        a.engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        a.engine.set_project_id_for_test(root, id);
        std::fs::write(std::path::Path::new(root).join("file.txt"), "x").unwrap();
    }
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": secret, "agent": "terminal",
                "prompt": "", "root": true,
                "command": if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" },
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let deny = serde_json::json!({ "deny": [
        { "from": b.member_id, "projects": ["p-secret"] }
    ]});
    pu_core::private_fs::write_private_file(
        &pu_core::mesh::store::mesh_dir(&a.home).join("local.json"),
        deny.to_string().as_bytes(),
    )
    .unwrap();
    let read = |path: String| Request::FsRead {
        path,
        max_bytes: 16,
    };
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("file.txt"), "x").unwrap();

    let logs = call(
        &session,
        &Request::Logs {
            agent_id: agent_id.clone(),
            tail: 10,
        },
    )
    .await;
    let in_secret = call(&session, &read(format!("{secret}/file.txt"))).await;
    let in_open = call(&session, &read(format!("{open}/file.txt"))).await;
    let unplaced = call(
        &session,
        &read(outside.path().join("file.txt").display().to_string()),
    )
    .await;
    let health = call(&session, &Request::Health).await;

    assert_eq!(code(&logs), Some(NOT_GRANTED), "{logs:?}");
    assert_eq!(code(&in_secret), Some(NOT_GRANTED), "{in_secret:?}");
    assert_eq!(code(&unplaced), Some(NOT_GRANTED), "{unplaced:?}");
    assert!(
        matches!(in_open, Response::FsReadResult { .. }),
        "{in_open:?}"
    );
    assert!(
        matches!(health, Response::HealthReport { .. }),
        "{health:?}"
    );
    a.engine
        .handle_request(Request::Kill {
            project_root: secret,
            target: KillTarget::All,
            exclude: Vec::new(),
        })
        .await;
}

/// MESH-ISSUE.23: a certificate the roster in force doesn't list gets no
/// session: C joined after B's policy, so B refuses it, and promptly.
#[tokio::test]
async fn given_a_peer_outside_the_roster_should_refuse_its_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let (_listener, address) = listen(&b, Limits::default()).await;
    let dialed = tokio::time::timeout(
        Duration::from_secs(10),
        dial(&c.engine, &b.member_id, &[address], DialLimits::default()),
    )
    .await
    .expect("refused promptly");
    assert!(dialed.is_err());
    b.learn(&a).await;
    let dialed = dial(&c.engine, &b.member_id, &[address], DialLimits::default()).await;
    assert!(dialed.is_ok(), "listed once B has the newer policy");
}

/// A15: the root key issues certificates that verify, and nothing more. For a
/// machine nobody approved, and for a removed admin that kept the key, with
/// its own machine key or a new one: no session, no read, no announcing of a
/// join.
#[tokio::test]
async fn given_a_certificate_from_the_root_key_alone_should_admit_nobody() {
    use pu_core::mesh::policy::{
        BASELINE_READS, DEFAULT_READS, Decision, LocalRestrictions, ProjectScope, authorize,
    };
    use pu_core::mesh::root::MemberKind;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let key = b.engine.machine_identity().unwrap().unwrap();
    let spki = key.public_key_spki().to_vec();
    a.store.add_admin(&spki, super::unix_now()).unwrap();
    a.store
        .revoke(&b.member_id, "lost", None, super::unix_now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    let root = a.store.root().unwrap().unwrap();
    let removed = super::edge::Credentials {
        cert_der: root.issue(MemberKind::Computer, &spki).unwrap(),
        member_id: b.member_id.clone(),
        key,
    };
    let (_listener, address) = listen(
        &a,
        Limits {
            hello: Duration::from_millis(500),
            ..Limits::default()
        },
    )
    .await;
    let trust = a.engine.mesh_identity().unwrap().trust;
    let policy = a.store.policy().unwrap().unwrap();
    for me in [
        member_of(&a, MemberKind::Computer),
        member_of(&a, MemberKind::Computer),
        removed,
    ] {
        let cert = trust.verify(&me.cert_der, super::unix_now()).unwrap();
        assert!(a.engine.admit_peer(&cert).is_err());
        for op in BASELINE_READS.iter().chain(DEFAULT_READS) {
            let decision = authorize(
                &policy,
                &LocalRestrictions::default(),
                &cert,
                &a.member_id,
                op,
                ProjectScope::None,
                super::unix_now(),
            );
            assert_ne!(decision, Decision::Allowed, "{op}");
        }
        let alpn = vec![super::ALPN_PEER.to_vec()];
        let received = handshake_to(&a, address, &me, alpn).await;
        let received = String::from_utf8_lossy(&received);
        assert!(!received.contains("hello"), "{received}");
        assert!(a.engine.mesh_sessions().list().is_empty());
        let refused = |line: &str| line.contains(&me.member_id) && line.contains("outcome=error:");
        let audit = audit_lines(&a, |text| text.lines().any(refused)).await;
        assert!(audit.lines().any(refused), "{audit}");
    }
}

/// A15: a machine a removed admin lets in, with the root key it kept, is in
/// nobody else's roster.
#[tokio::test]
async fn given_a_join_through_a_removed_admin_should_reach_no_other_machine() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let key = b.engine.machine_identity().unwrap().unwrap();
    let added = a
        .store
        .add_admin(key.public_key_spki(), super::unix_now())
        .unwrap();
    b.store.apply(&added).unwrap();
    let mesh = |of: &MeshComputer| pu_core::mesh::store::mesh_dir(&of.home).join("root.key");
    std::fs::copy(mesh(&a), mesh(&b)).unwrap();
    a.store
        .revoke(&b.member_id, "lost", None, super::unix_now())
        .unwrap();
    let c = MeshComputer::join(&b, "c");
    let (_listener, address) = listen(&a, Limits::default()).await;

    let dialed = dial(&c.engine, &a.member_id, &[address], DialLimits::default()).await;

    let refused = dialed.err().expect("no session with an unlisted machine");
    assert_eq!(refused.code, crate::engine_state::codes::NOT_IN_ROSTER);
    // Nor does what let it in spread to anyone.
    assert!(
        a.engine
            .apply_mesh_policy(&c.store.envelope().unwrap().unwrap())
            .await
            .is_err()
    );
}

/// MESH-ISSUE.23: a peer the roster in force no longer lists gets nothing,
/// not even the default reads, on its open session's next request.
#[tokio::test]
async fn given_a_policy_dropping_the_peer_from_the_roster_should_refuse_its_next_request() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();

    let before = call(&session, &Request::Health).await;
    assert!(
        matches!(before, Response::HealthReport { .. }),
        "{before:?}"
    );
    let mut dropped = a.store.policy().unwrap().unwrap().next(super::unix_now());
    dropped.members.retain(|member| member.id != b.member_id);
    let envelope = a.store.sign(&dropped).unwrap();
    a.engine.apply_mesh_policy(&envelope).await.unwrap();
    let after = call(&session, &Request::Health).await;
    assert_eq!(code(&after), Some(NOT_GRANTED), "{after:?}");
}

/// Code review #2: a grant scoped to project P covers a request that names
/// P by an agent ID with an empty root, or by P's root with a trailing
/// slash: the project is resolved as the request will be (canonical root,
/// the agent's project), and the audit records it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_project_grant_should_cover_an_agent_id_and_a_trailing_slash() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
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
    a.engine.set_project_id_for_test(&root, "p-one");
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true,
                "command": if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" },
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    a.store
        .grant(kill_grant(&b, &a, "p-one"), super::unix_now())
        .unwrap();

    let by_agent = call(
        &session,
        &Request::Kill {
            project_root: String::new(),
            target: KillTarget::Agent(agent_id),
            exclude: Vec::new(),
        },
    )
    .await;
    let with_slash = call(
        &session,
        &Request::Kill {
            project_root: format!("{root}/"),
            target: KillTarget::All,
            exclude: Vec::new(),
        },
    )
    .await;

    assert_ne!(code(&by_agent), Some(NOT_GRANTED), "{by_agent:?}");
    assert_ne!(code(&with_slash), Some(NOT_GRANTED), "{with_slash:?}");
    let log = audit_lines(&a, |text| text.matches(" op=kill ").count() >= 2).await;
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" op=kill ")).collect();
    assert_eq!(lines.len(), 2, "{log}");
    for line in lines {
        assert!(line.contains(" project=p-one "), "{line}");
    }
}

/// Delta review: a spoofed allowed `project_root` on Read or Kill targeting an
/// agent in a denied project cannot bypass a project-scoped deny, and FsDelete
/// on a symlink inside a denied project pointing into an allowed project is
/// judged against the symlink's own project (not its target).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_spoofed_root_or_symlink_delete_in_denied_project_should_refuse() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["read", "kill", "fs_delete"]);
    let (_listener, address) = listen(&a, Limits::default()).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let canonical = |dir: &tempfile::TempDir| {
        pu_core::canon::CanonicalPath::canonical(dir.path())
            .unwrap()
            .display()
            .to_string()
    };
    let (secret, open) = (canonical(&dirs.0), canonical(&dirs.1));
    for (root, id) in [(&secret, "p-secret"), (&open, "p-open")] {
        a.engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        a.engine.set_project_id_for_test(root, id);
    }
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": secret, "agent": "terminal",
                "prompt": "", "root": true,
                "command": if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" },
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let deny = serde_json::json!({ "deny": [
        { "from": b.member_id, "projects": ["p-secret"] }
    ]});
    pu_core::private_fs::write_private_file(
        &pu_core::mesh::store::mesh_dir(&a.home).join("local.json"),
        deny.to_string().as_bytes(),
    )
    .unwrap();

    // Spoofing `open` as project_root while addressing `agent_id` in `secret`
    // must fail closed for both Read and Kill.
    let spoofed_read = call(
        &session,
        &Request::Read {
            project_root: open.clone(),
            agent_id: agent_id.clone(),
            limit: 10,
            since: None,
            session_id: None,
        },
    )
    .await;
    let spoofed_kill = call(
        &session,
        &Request::Kill {
            project_root: open.clone(),
            target: KillTarget::Agent(agent_id),
            exclude: Vec::new(),
        },
    )
    .await;
    assert_eq!(code(&spoofed_read), Some(NOT_GRANTED), "{spoofed_read:?}");
    assert_eq!(code(&spoofed_kill), Some(NOT_GRANTED), "{spoofed_kill:?}");

    #[cfg(unix)]
    {
        let target = std::path::Path::new(&open).join("target.txt");
        let link = std::path::Path::new(&secret).join("link.txt");
        std::fs::write(&target, "open").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let delete = call(
            &session,
            &Request::FsDelete {
                path: link.display().to_string(),
            },
        )
        .await;
        assert_eq!(code(&delete), Some(NOT_GRANTED), "{delete:?}");
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "denied project's symlink must survive"
        );
    }
}

/// Delta review: `admit_peer` refuses a certificate whose `mesh_id` does not
/// match the policy in force (guards a leave+rejoin race).
#[tokio::test]
async fn given_a_certificate_from_another_mesh_admit_peer_should_refuse() {
    let a = MeshComputer::create();
    let other = MeshComputer::create();
    let foreign_cert = other.store.own_member(super::unix_now()).unwrap().unwrap();
    let refused = a.engine.admit_peer(&foreign_cert).unwrap_err();
    assert_eq!(
        code(&refused),
        Some(crate::engine_state::codes::PEER_IDENTITY),
        "{refused:?}"
    );
}

/// MESH-ISSUE.29: a peer request's project is resolved once, for its
/// authorization (checked before and after preparation) and its audit line.
#[tokio::test]
async fn given_a_project_scoped_grant_should_resolve_the_project_once_per_request() {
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
    let before = a
        .engine
        .project_resolutions
        .load(std::sync::atomic::Ordering::SeqCst);

    let allowed = call(&session, &kill(&project)).await;

    assert_ne!(code(&allowed), Some(NOT_GRANTED), "{allowed:?}");
    let log = audit_lines(&a, |text| text.contains(" op=kill ")).await;
    assert!(log.contains(" op=kill project=p-one "), "{log}");
    assert_eq!(
        a.engine
            .project_resolutions
            .load(std::sync::atomic::Ordering::SeqCst)
            - before,
        1
    );
}
