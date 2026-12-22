//! C45, C1: `pu-device/3` at the edge, and the session registry.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use pu_core::mesh::root::MemberKind;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::mesh::edge::{Credentials, Limits, ListenConfig, Listener};
use crate::test_helpers::{MeshComputer, TestKey};

fn unix_now() -> i64 {
    crate::mesh::unix_now()
}

async fn listen(computer: &MeshComputer) -> (Listener, SocketAddr) {
    let listener = Listener::start(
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
    (listener, address)
}

/// A device enrolled in `a`'s mesh (in its roster).
fn device_of(a: &MeshComputer, name: &str) -> Credentials {
    use pu_core::identity::MachineIdentity as _;
    use pu_core::mesh::join::MeshJoinRequest;
    let key = TestKey::generate();
    let request = MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), unix_now())
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap();
    let (bundle, entry) = a
        .store
        .approve_member(&request, Vec::new(), unix_now())
        .unwrap();
    Credentials {
        cert_der: pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap(),
        member_id: entry.id,
        key,
    }
}

/// Outcome B2 (ruling 34): a device enrolled in `a`'s mesh with a TLS key
/// and a Secure Enclave key beside it, and that Secure Enclave key.
fn b2_device_of(a: &MeshComputer, name: &str) -> (Credentials, Arc<TestKey>) {
    use pu_core::identity::MachineIdentity as _;
    use pu_core::mesh::join::MeshJoinRequest;
    let (key, se) = (TestKey::generate(), TestKey::generate());
    let request = MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), unix_now())
        .unwrap()
        .with_secure_enclave(se.public_key_spki())
        .sign_b2(|bytes| key.sign(bytes), |bytes| se.sign(bytes))
        .unwrap();
    let (bundle, entry) = a
        .store
        .approve_member(&request, vec![], unix_now())
        .unwrap();
    let credentials = Credentials {
        cert_der: pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap(),
        member_id: entry.id,
        key,
    };
    (credentials, se)
}

/// Ruling 34: the `device_proof` line `key` signs over this session's
/// exporter under `label`.
fn proof_line(tls: &Tls, key: &dyn pu_core::identity::MachineIdentity, label: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    let exporter = tls
        .get_ref()
        .1
        .export_keying_material([0u8; 32], label, Some(&[]))
        .unwrap();
    let sig = base64::engine::general_purpose::STANDARD.encode(key.sign(&exporter).unwrap());
    format!(
        "{}\n",
        serde_json::json!({"type": "device_proof", "sig": sig})
    )
    .into_bytes()
}

/// A computer certificate in `a`'s mesh, not in its roster.
fn computer_of(a: &MeshComputer) -> Credentials {
    use pu_core::identity::MachineIdentity as _;
    let key = TestKey::generate();
    let spki = key.public_key_spki().to_vec();
    let root = a.store.root().unwrap().unwrap();
    Credentials {
        cert_der: root.issue(MemberKind::Computer, &spki).unwrap(),
        member_id: pu_core::mesh::root::member_id_from_spki(MemberKind::Computer, &spki),
        key,
    }
}

type Tls = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

/// A TLS connection to `a` as `me`, offering `alpn`: the stream, or why the
/// handshake or the first read failed.
async fn connect(
    a: &MeshComputer,
    address: SocketAddr,
    me: &Credentials,
    alpn: &[u8],
) -> Result<Tls, String> {
    let trust = a.engine.mesh_identity().unwrap().trust;
    let config = crate::mesh::edge::client_config_for(
        &trust,
        me,
        &a.member_id,
        crate::mesh::edge::system_clock(),
        alpn,
    )
    .unwrap();
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let name =
        rustls::pki_types::ServerName::try_from(crate::mesh::server_name(&a.member_id)).unwrap();
    tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|error| error.to_string())
}

/// Every byte the server sends until the connection ends, and the error it
/// ended with, if any (a close with no `close_notify` is one).
async fn read_to_close(tls: &mut Tls) -> (Vec<u8>, Option<String>) {
    let mut received = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut received))
        .await
        .expect("the server ended the connection");
    (received, ended.err().map(|error| error.to_string()))
}

/// What the server sends until it closes, or the error that ended it.
async fn read_all(tls: &mut Tls) -> Result<Vec<u8>, String> {
    match read_to_close(tls).await {
        (received, None) => Ok(received),
        (_, Some(error)) => Err(error),
    }
}

/// Every byte the server sent, however the connection ended: what a test
/// that nothing was sent checks.
async fn received(tls: &mut Tls) -> Vec<u8> {
    read_to_close(tls).await.0
}

/// The audit lines written so far (they are written off the request path).
async fn audit_lines(computer: &MeshComputer, until: impl Fn(&str) -> bool) -> String {
    let path = pu_core::mesh::store::mesh_dir(&computer.home).join("audit.log");
    for _ in 0..300 {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if until(&text) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    std::fs::read_to_string(&path).unwrap_or_default()
}

/// Ruling 21: a computer's certificate on `pu-device/3` fails in the
/// handshake with `bad_certificate`, and no session is registered.
#[tokio::test]
async fn given_a_computer_certificate_on_pu_device_should_fail_the_handshake() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let computer = computer_of(&a);

    let ended = match connect(&a, address, &computer, crate::mesh::ALPN_DEVICE).await {
        Ok(mut tls) => read_all(&mut tls).await.map(|_| ()),
        Err(error) => Err(error),
    };

    let error = ended.expect_err("no device session for a computer");
    assert!(error.contains("BadCertificate"), "{error}");
    assert!(a.engine.mesh_sessions().list().is_empty());
    assert_eq!(a.engine.mesh_device_sessions().count(), 0);
}

/// Ruling 21, the other way: a device's certificate on `pu-peer/2` fails
/// in the handshake with `bad_certificate`.
#[tokio::test]
async fn given_a_device_certificate_on_pu_peer_should_fail_the_handshake() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");

    let ended = match connect(&a, address, &device, crate::mesh::ALPN_PEER).await {
        Ok(mut tls) => read_all(&mut tls).await.map(|_| ()),
        Err(error) => Err(error),
    };

    let error = ended.expect_err("no peer session for a device");
    assert!(error.contains("BadCertificate"), "{error}");
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// C1: `pu-device/3` is the only device protocol. A device offering
/// another gets `no_application_protocol`.
#[tokio::test]
async fn given_another_device_protocol_should_refuse_it_with_no_application_protocol() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");

    let ended = match connect(&a, address, &device, b"pu-device/9").await {
        Ok(mut tls) => read_all(&mut tls).await.map(|_| ()),
        Err(error) => Err(error),
    };

    let error = ended.expect_err("no device session on another protocol");
    assert!(error.contains("NoApplicationProtocol"), "{error}");
}

/// V7: a v0.17 phone is told to update. It shows an answer that isn't HTTP
/// as "Update PurePoint on both"; an HTTP refusal as removed from the mesh.
#[tokio::test]
async fn given_a_v0_17_phone_should_tell_it_to_update() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let mut tls = connect(&a, address, &device, b"pu-device/1").await.unwrap();
    tls.write_all(b"GET /v1 HTTP/1.1\r\nUpgrade: websocket\r\n\r\n")
        .await
        .unwrap();
    // It reads until the end of a response head.
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        answer.push(tls.read_u8().await.unwrap());
    }
    assert!(answer.starts_with(b"Update PurePoint"), "{answer:?}");
    let audit = audit_lines(&a, |text| text.contains("PEER_VERSION")).await;
    assert!(audit.contains("alpn=pu-device/1"), "{audit}");
}

/// V7: a v0.17 computer is told `PEER_VERSION`: it sends its hello on its
/// first channel and reads one whose versions it doesn't speak.
#[tokio::test]
async fn given_a_v0_17_computer_should_answer_with_versions_it_does_not_speak() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    let me = b.engine.mesh_identity().unwrap().me.clone();
    for alpn in [&b"pu-peer/1"[..], b"pu-hub/1"] {
        let mut tls = connect(&a, address, &me, alpn).await.unwrap();
        let mut preface = [0u8; 8];
        tls.read_exact(&mut preface).await.unwrap();
        assert_eq!(&preface, b"PUMUX 1\n");
        let hello = b"{\"versions\":[1]}\n";
        let mut sent = b"PUMUX 1\n".to_vec();
        sent.extend_from_slice(&[0, 0, 0, 5, 1, 0, 0, 0, 7]);
        sent.extend_from_slice(&[0, 0, 0, 5 + hello.len() as u8, 4, 0, 0, 0, 7]);
        sent.extend_from_slice(hello);
        tls.write_all(&sent).await.unwrap();

        let mut open_ok = [0u8; 9];
        tls.read_exact(&mut open_ok).await.unwrap();
        assert_eq!(open_ok, [0, 0, 0, 5, 2, 0, 0, 0, 7]);
        let len = tls.read_u32().await.unwrap() as usize - 5;
        assert_eq!(tls.read_u8().await.unwrap(), 4);
        assert_eq!(tls.read_u32().await.unwrap(), 7);
        let mut line = vec![0u8; len];
        tls.read_exact(&mut line).await.unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(answer["versions"], serde_json::json!([2]));
        assert_eq!(answer["member_id"], a.member_id.as_str());
    }
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// V7: the other way round, a computer still on v0.17 is named as the one
/// to update.
#[tokio::test]
async fn given_a_dial_to_a_v0_17_computer_should_say_to_update_it() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let identity = a.engine.mesh_identity().unwrap();
    let mut old = crate::mesh::edge::server_config(
        &identity.trust,
        &identity.me,
        crate::mesh::edge::system_clock(),
    )
    .unwrap();
    old.alpn_protocols = vec![b"pu-peer/1".to_vec(), b"pu-hub/1".to_vec()];
    let socket = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = socket.accept().await.unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(old));
        let _ = acceptor.accept(tcp).await;
    });
    let me = b.engine.mesh_identity().unwrap();
    let config = crate::mesh::edge::client_config(
        &me.trust,
        &me.me,
        &a.member_id,
        crate::mesh::edge::system_clock(),
    )
    .unwrap();
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let name =
        rustls::pki_types::ServerName::try_from(crate::mesh::server_name(&a.member_id)).unwrap();
    let error = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .expect_err("no protocol in common");
    let error = crate::mesh::route::classify("a", &error);
    assert_eq!(error.code, crate::engine_state::codes::PEER_VERSION);
    assert!(
        error.message.contains("update PurePoint"),
        "{}",
        error.message
    );
}

/// `MeshStatus` says phones can't connect, and why, while the mesh
/// listener isn't bound.
#[tokio::test]
async fn given_no_mesh_listener_should_report_devices_as_not_offered() {
    let a = MeshComputer::create();

    let access = a.engine.mesh_device_access();

    assert!(!access.offered);
    assert_eq!(access.reason.as_deref(), Some("the mesh port isn't open"));
}

/// C45: an admitted device's session is open while it lasts, and audited
/// from its open to its close.
#[tokio::test]
async fn given_a_device_session_should_hold_it_open_until_the_device_closes() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");

    let phone = Phone::dial(&a, address, &device).await;
    let session = phone.session().await;

    assert_eq!(session.len(), 32, "128 bits, hex: {session}");
    let bound = a.engine.mesh_device_sessions().get(&session).unwrap();
    assert_eq!(bound.cert.member_id, device.member_id);
    assert_eq!(a.engine.mesh_device_access().sessions, 1);

    drop(phone);
    let audit = audit_lines(&a, |text| text.contains("event=close")).await;
    assert!(audit.contains("alpn=pu-device/3 outcome=ok"), "{audit}");
    assert!(audit.contains("event=close"), "{audit}");
    for _ in 0..100 {
        if a.engine.mesh_device_sessions().get(&session).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(a.engine.mesh_device_sessions().get(&session).is_none());
}

/// Ruling 34 (outcome B2): a device whose certificate carries its Secure
/// Enclave key proves it over the exporter first, then is served as
/// outcome A is, named by its Secure Enclave key; the bytes after the proof
/// line are the session's.
#[tokio::test]
async fn given_a_b2_device_with_its_proof_should_serve_it_named_by_its_secure_enclave_key() {
    use pu_core::identity::MachineIdentity as _;
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let (device, se) = b2_device_of(&a, "phone");
    assert_eq!(
        device.member_id,
        pu_core::mesh::root::member_id_from_spki(MemberKind::Device, se.public_key_spki())
    );

    let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    let proof = proof_line(&tls, se.as_ref(), crate::mesh::device::PROOF_LABEL);
    tls.write_all(&proof).await.unwrap();
    let session = Phone::over(tls).await.session().await;

    let bound = a.engine.mesh_device_sessions().get(&session).unwrap();
    assert_eq!(bound.cert.member_id, device.member_id);
    assert_eq!(a.engine.mesh_device_access().sessions, 1);
    let audit = audit_lines(&a, |text| text.contains("outcome=ok")).await;
    assert!(
        audit.contains(&format!("peer={} address=", device.member_id)),
        "{audit}"
    );
}

/// What a test device writes first on a session.
type FirstBytes<'a> = Box<dyn Fn(&Tls) -> Vec<u8> + 'a>;

/// Ruling 34: a B2 device with no proof in time, a malformed one, one its
/// TLS key signed, or one over another exporter, is closed with nothing
/// sent, and has no session.
#[tokio::test]
async fn given_a_b2_device_without_a_good_proof_should_close_with_nothing_sent() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let (device, se) = b2_device_of(&a, "phone");

    let cases: [(&str, FirstBytes<'_>); 6] = [
        ("late", Box::new(|_| Vec::new())),
        (
            "malformed",
            Box::new(|_| b"{\"type\":\"hello\"}\n".to_vec()),
        ),
        (
            "signature",
            Box::new(|tls| proof_line(tls, device.key.as_ref(), crate::mesh::device::PROOF_LABEL)),
        ),
        (
            "signature",
            Box::new(|tls| proof_line(tls, se.as_ref(), b"EXPORTER-pu-device-other")),
        ),
        ("too_long", Box::new(|_| vec![b'x'; 2048])),
        // A good signature under another type is no proof either.
        (
            "malformed",
            Box::new(|tls| {
                String::from_utf8(proof_line(
                    tls,
                    se.as_ref(),
                    crate::mesh::device::PROOF_LABEL,
                ))
                .unwrap()
                .replace("device_proof", "device_hello")
                .into_bytes()
            }),
        ),
    ];
    for (why, first) in cases {
        let outcome = format!("outcome=error:proof:{why}");
        let seen = audit_lines(&a, |_| true).await.matches(&outcome).count();
        let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
            .await
            .unwrap();
        let bytes = first(&tls);
        if !bytes.is_empty() {
            tls.write_all(&bytes).await.unwrap();
        }
        let received = received(&mut tls).await;

        assert!(received.is_empty(), "{why}: {received:?}");
        let audit = audit_lines(&a, |text| text.matches(&outcome).count() > seen).await;
        assert_eq!(audit.matches(&outcome).count(), seen + 1, "{why}: {audit}");
    }
    // Another session's proof doesn't fit this one (the exporter is per
    // session).
    let other = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    let replayed = proof_line(&other, se.as_ref(), crate::mesh::device::PROOF_LABEL);
    let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    tls.write_all(&replayed).await.unwrap();
    assert!(received(&mut tls).await.is_empty());
    drop(other);

    assert_eq!(a.engine.mesh_device_access().sessions, 0);
    let audit = audit_lines(&a, |_| false).await;
    assert!(!audit.contains("outcome=ok"), "{audit}");
}

/// C22 for a device: revoking it ends its session with `REVOKED`, and the
/// session is gone.
#[tokio::test]
async fn given_a_revoked_device_should_end_its_session() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
    let session = phone.session().await;
    let bound = a.engine.mesh_device_sessions().get(&session).unwrap();

    a.engine.revoke_now(&device.member_id);

    let mut closed = bound.closed.clone();
    let code = tokio::time::timeout(Duration::from_secs(1), closed.wait_for(Option::is_some))
        .await
        .unwrap()
        .map(|code| code.clone())
        .ok()
        .flatten();
    assert_eq!(code.as_deref(), Some(crate::engine_state::codes::REVOKED));
    assert!(a.engine.mesh_device_sessions().get(&session).is_none());
    let audit = audit_lines(&a, |text| text.contains("closed:REVOKED")).await;
    assert!(audit.contains("outcome=closed:REVOKED"), "{audit}");
}

fn bound(
    member_id: &str,
) -> (
    crate::mesh::device::Bound,
    tokio::sync::watch::Sender<Option<String>>,
) {
    let (close, closed) = tokio::sync::watch::channel(None);
    let cert = pu_core::mesh::root::MemberCert {
        member_id: member_id.into(),
        kind: MemberKind::Device,
        mesh_id: "x-test".into(),
        serial: "01".into(),
        spki: Vec::new(),
        se_spki: None,
        expires_at: i64::MAX,
    };
    (
        crate::mesh::device::Bound {
            id: "0".repeat(32),
            cert,
            closed,
            mesh_session: 0,
            from: here(),
        },
        close,
    )
}

/// A direct session from loopback, opened at 0.
fn here() -> crate::mesh::device::Where {
    crate::mesh::device::Where {
        since: 0,
        address: "127.0.0.1:1".into(),
        via_hub: None,
    }
}

/// C45's caps: sixteen devices at once; one already here may open more,
/// up to four sessions. Places held for sessions still being admitted count
/// (#585 gate, arch 6: devices admitted at once can't pass together), and
/// one given back frees its place.
#[test]
fn given_sixteen_devices_should_make_room_only_for_those_already_here() {
    use crate::mesh::device::{DEVICES, NoRoom, SESSIONS_PER_DEVICE};
    let sessions = Arc::new(crate::mesh::device::DeviceSessions::default());
    let mut open = Vec::new();
    let mut held = Vec::new();
    for index in 0..DEVICES {
        if index % 2 == 0 {
            let (bound, close) = bound(&format!("d-{index}"));
            open.push((
                sessions.open_now(bound.cert, bound.closed, 0, here()),
                close,
            ));
        } else {
            held.push(sessions.reserve(&format!("d-{index}")).unwrap());
        }
    }

    assert_eq!(sessions.reserve("d-new").err(), Some(NoRoom::Devices));
    let mut more = vec![sessions.reserve("d-0").unwrap()];
    while more.len() < SESSIONS_PER_DEVICE - 1 {
        more.push(sessions.reserve("d-0").unwrap());
    }
    assert_eq!(sessions.reserve("d-0").err(), Some(NoRoom::Sessions));
    let mut same = vec![sessions.reserve("d-1").unwrap()];
    while same.len() < SESSIONS_PER_DEVICE - 1 {
        same.push(sessions.reserve("d-1").unwrap());
    }
    assert_eq!(
        sessions.reserve("d-1").err(),
        Some(NoRoom::Sessions),
        "held places count"
    );
    more.pop();
    assert!(sessions.reserve("d-0").is_ok());
    held.pop();
    same.clear();
    assert!(sessions.reserve("d-new").is_ok(), "a place given back");
}

/// #585 gate (arch 6): reservations made at once from many threads never
/// pass the device cap together.
#[test]
fn given_devices_reserving_at_once_should_never_pass_the_cap() {
    use crate::mesh::device::DEVICES;
    let sessions = Arc::new(crate::mesh::device::DeviceSessions::default());
    let barrier = Arc::new(std::sync::Barrier::new(DEVICES * 2));
    let threads: Vec<_> = (0..DEVICES * 2)
        .map(|index| {
            let sessions = sessions.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                sessions.reserve(&format!("d-{index}")).ok()
            })
        })
        .collect();
    let held: Vec<_> = threads
        .into_iter()
        .filter_map(|thread| thread.join().unwrap())
        .collect();

    assert_eq!(held.len(), DEVICES);
}

/// #585 gate (arch 6, code 6): device sessions are a pool of their own; a
/// full one leaves every computer's place free.
#[test]
fn given_devices_filling_their_pool_should_leave_the_computers_places() {
    use crate::mesh::sessions::{Caps, Direction, Pool, Sessions};
    let sessions = Arc::new(Sessions::default());
    let device = Caps {
        global: None,
        per_member: None,
        pool: Pool::Devices,
    };
    let mut held = Vec::new();
    for index in 0..4 {
        held.push(
            sessions
                .register_now(&format!("d-{index}"), Direction::Inbound, "x", 1, device)
                .unwrap(),
        );
    }

    assert_eq!(sessions.inbound(), 0, "the computers' count");
    let computer = Caps {
        global: Some(1),
        per_member: None,
        pool: Pool::Computers,
    };
    assert!(
        sessions
            .register_now("m-a", Direction::Inbound, "x", 1, computer)
            .is_ok()
    );
}

/// A session told to close can't be found, and one dropped is gone.
#[test]
fn given_a_closed_session_should_not_be_found() {
    let sessions = Arc::new(crate::mesh::device::DeviceSessions::default());
    let (first, close) = bound("d-a");
    let first = sessions.open_now(first.cert, first.closed, 0, here());
    let (second, _keep) = bound("d-b");
    let second = sessions.open_now(second.cert, second.closed, 0, here());
    assert_ne!(first.id, second.id);

    close.send_replace(Some("REVOKED".into()));
    assert!(sessions.get(&first.id).is_none());
    assert!(sessions.get(&second.id).is_some());
    let id = second.id.clone();
    drop(second);
    assert!(sessions.get(&id).is_none());
}

/// B2's seam (#585 gate, arch 4): a device whose proof fails is refused
/// before anything else: nothing is served, no session opens or is
/// registered, and the audit says why, with no `ok` for it.
#[tokio::test]
async fn given_a_failing_device_proof_should_refuse_before_admission() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    crate::mesh::device::FAILING_PROOF
        .lock()
        .unwrap()
        .push(device.member_id.clone());

    let ended = match connect(&a, address, &device, crate::mesh::ALPN_DEVICE).await {
        Ok(mut tls) => {
            let _ = tls.write_all(b"PUMUX 1\n").await;
            received(&mut tls).await
        }
        Err(_) => Vec::new(),
    };

    assert!(ended.is_empty(), "{ended:?}");
    let audit = audit_lines(&a, |text| text.contains("error:proof")).await;
    assert!(audit.contains("outcome=error:proof:test"), "{audit}");
    let device_lines: Vec<&str> = audit
        .lines()
        .filter(|line| line.contains(&device.member_id))
        .collect();
    assert!(
        device_lines.iter().all(|line| !line.contains("outcome=ok")),
        "{audit}"
    );
    assert_eq!(a.engine.mesh_device_sessions().count(), 0);
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// Ruling 34's shared vector
/// (`docs/reference/fixtures/mesh-device/device-proof.json`, which pu-core
/// and the phone apps check too): its signature passes as a proof line,
/// each refused row's signature or exporter is refused, every refused
/// certificate fails, and a line that isn't exactly the proof is malformed.
#[test]
fn given_the_shared_device_proof_vector_should_check_its_proofs_as_it_says() {
    use base64::Engine as _;
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../docs/reference/fixtures/mesh-device/device-proof.json"
    ))
    .unwrap();
    let bytes = |value: &serde_json::Value, key: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(value[key].as_str().unwrap())
            .unwrap()
    };
    let field = |row: &serde_json::Value, key: &str| {
        if row.get(key).is_some() {
            bytes(row, key)
        } else {
            bytes(&fixture, key)
        }
    };
    let se_spki = bytes(&fixture, "se_spki_der_b64");
    let exporter = bytes(&fixture, "exporter_b64");
    assert_eq!(exporter.len(), 32);
    let sig = fixture["sig_b64"].as_str().unwrap();
    let proof = |sig: &str| {
        serde_json::json!({"type": "device_proof", "sig": sig})
            .to_string()
            .into_bytes()
    };
    let check = crate::mesh::device::check_proof;
    assert_eq!(check(&proof(sig), &se_spki, &exporter), Ok(()));
    let verify = |cert: &[u8]| {
        let not_before = x509_parser::parse_x509_certificate(cert)
            .unwrap()
            .1
            .validity()
            .not_before
            .timestamp();
        pu_core::mesh::root::verify_member(
            &bytes(&fixture, "root_cert_der_b64"),
            cert,
            fixture["mesh_id"].as_str().unwrap(),
            not_before,
        )
    };
    let b2 = verify(&bytes(&fixture, "member_cert_der_b64")).unwrap();
    assert_eq!(b2.member_id, fixture["member_id"]);
    assert_eq!(b2.se_spki.as_deref(), Some(se_spki.as_slice()));
    for row in fixture["refused"].as_array().unwrap() {
        if row.get("member_cert_der_b64").is_some() {
            // Refused, or another member than this B2 device (outcome A).
            assert!(
                verify(&bytes(row, "member_cert_der_b64"))
                    .map_or(true, |member| member.se_spki.as_deref()
                        != Some(se_spki.as_slice())),
                "{}",
                row["name"]
            );
        } else {
            let sig = base64::engine::general_purpose::STANDARD.encode(field(row, "sig_b64"));
            assert_eq!(
                check(&proof(&sig), &se_spki, &field(row, "exporter_b64")),
                Err("signature"),
                "{}",
                row["name"]
            );
        }
    }
    for line in [
        serde_json::json!({"type": "device_hello", "sig": sig})
            .to_string()
            .into_bytes(),
        serde_json::json!({"type": "device_proof", "sig": sig, "key": "x"})
            .to_string()
            .into_bytes(),
        proof("not base64!"),
        b"GET /v1 HTTP/1.1\r".to_vec(),
    ] {
        assert_eq!(
            check(&line, &se_spki, &exporter),
            Err("malformed"),
            "{}",
            String::from_utf8_lossy(&line)
        );
    }
}

/// The next device-session list a SubscribeMesh subscriber hears,
/// skipping probe events and pending lists.
async fn heard_sessions(
    subscription: &mut crate::mesh::monitor::Subscription,
) -> Vec<pu_core::protocol::MeshDeviceSession> {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), subscription.next())
            .await
            .expect("a device-session list in time")
            .expect("the monitor");
        if let pu_core::protocol::MeshFrame::DeviceSessions { sessions } = frame {
            return sessions;
        }
    }
}

/// Ruling 33: SubscribeMesh's snapshot lists this computer's device
/// sessions, and every open or close (a revocation's too) sends the whole
/// list: `{session, member_id, since, address, via_hub}`.
#[tokio::test]
async fn given_device_sessions_should_tell_subscribers_each_open_and_close() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let phone = device_of(&a, "phone");
    let tablet = device_of(&a, "tablet");
    let mut subscription = a.engine.subscribe_mesh();
    assert!(subscription.device_sessions.is_empty());
    let before = unix_now();

    let first = connect(&a, address, &phone, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    let dialed_from = first.get_ref().0.local_addr().unwrap().to_string();
    let first = Phone::over(first).await;
    let session = first.session().await;
    let heard = heard_sessions(&mut subscription).await;
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(heard[0].session, session);
    assert_eq!(heard[0].member_id, phone.member_id);
    assert_eq!(heard[0].address, dialed_from);
    assert!(!heard[0].via_hub);
    assert!((before..=unix_now()).contains(&heard[0].since), "{heard:?}");

    let second = Phone::dial(&a, address, &tablet).await;
    let heard = heard_sessions(&mut subscription).await;
    let mut members: Vec<&str> = heard.iter().map(|s| s.member_id.as_str()).collect();
    members.sort_unstable();
    let mut expected = [phone.member_id.as_str(), tablet.member_id.as_str()];
    expected.sort_unstable();
    assert_eq!(members, expected);
    assert_eq!(
        a.engine.subscribe_mesh().device_sessions,
        heard,
        "a new subscriber's snapshot"
    );

    a.engine.revoke_now(&phone.member_id);
    let heard = heard_sessions(&mut subscription).await;
    let members: Vec<&str> = heard.iter().map(|s| s.member_id.as_str()).collect();
    assert_eq!(
        members,
        [tablet.member_id.as_str()],
        "the revoked phone's closed"
    );

    drop(second);
    assert!(heard_sessions(&mut subscription).await.is_empty());
    drop(first);
}

#[path = "device_protocol_tests.rs"]
mod protocol;
use protocol::Phone;

#[cfg(unix)]
#[path = "stream_load_tests.rs"]
mod stream_load;
