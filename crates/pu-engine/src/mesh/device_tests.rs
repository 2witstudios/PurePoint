//! C45: `pu-device/1` at the edge, the hand-off and the session registry.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use pu_core::mesh::root::MemberKind;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::mesh::bridge::Launch;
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

/// A bridge this daemon would find, which never runs (nothing is spawned
/// from it: the path doesn't exist).
fn bridge_found(computer: &MeshComputer) {
    computer.engine.mesh_bridge().set_for_test(Ok(Launch {
        node: "/nonexistent/pu-test/node".into(),
        entry: "/nonexistent/pu-test/main.js".into(),
    }));
}

/// A device enrolled in `a`'s mesh (in its roster).
fn device_of(a: &MeshComputer, name: &str) -> Credentials {
    use pu_core::identity::MachineIdentity as _;
    use pu_core::mesh::join::MeshJoinRequest;
    let key = TestKey::new();
    let request = MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), unix_now())
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap();
    let (bundle, entry) = a.store.sign_join(&request, unix_now()).unwrap();
    Credentials {
        cert_der: pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap(),
        member_id: entry.id,
        key,
    }
}

/// A computer certificate in `a`'s mesh, not in its roster.
fn computer_of(a: &MeshComputer) -> Credentials {
    use pu_core::identity::MachineIdentity as _;
    let key = TestKey::new();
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

/// What the server sends until it closes, or the error that ended it.
async fn read_all(tls: &mut Tls) -> Result<Vec<u8>, String> {
    let mut received = Vec::new();
    match tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut received))
        .await
        .expect("the server ended the connection")
    {
        Ok(_) => Ok(received),
        Err(error) => Err(error.to_string()),
    }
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

/// A stand-in bridge on the hand-off socket: it reads the session line and
/// echoes what follows, upper-cased, until the device closes.
fn stub_bridge(a: &MeshComputer) -> tokio::sync::mpsc::UnboundedReceiver<serde_json::Value> {
    let path = crate::mesh::device::socket_path(&a.engine).unwrap();
    let endpoint = pu_transport::Endpoint::for_socket(&path).unwrap();
    let mut listener = pu_transport::Listener::bind(&endpoint).unwrap();
    let (lines, received) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let lines = lines.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let _ = lines.send(serde_json::from_str(&line).unwrap());
                let mut buffer = [0u8; 256];
                while let Ok(read @ 1..) = stream.read(&mut buffer).await {
                    let upper = buffer[..read].to_ascii_uppercase();
                    if stream.get_mut().write_all(&upper).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    received
}

/// Ruling 21: a computer's certificate on `pu-device/1` fails in the
/// handshake with `bad_certificate`, and no session is registered.
#[tokio::test]
async fn given_a_computer_certificate_on_pu_device_should_fail_the_handshake() {
    let a = MeshComputer::create();
    bridge_found(&a);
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

/// Ruling 21, the other way: a device's certificate on `pu-peer/1` fails
/// in the handshake with `bad_certificate`.
#[tokio::test]
async fn given_a_device_certificate_on_pu_peer_should_fail_the_handshake() {
    let a = MeshComputer::create();
    bridge_found(&a);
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

/// Ruling 26: with no bridge here the edge doesn't offer `pu-device/1`; a
/// device gets `no_application_protocol`.
#[tokio::test]
async fn given_no_bridge_should_refuse_pu_device_with_no_application_protocol() {
    let a = MeshComputer::create();
    a.engine
        .mesh_bridge()
        .set_for_test(Err("no bridge runtime here".into()));
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");

    let ended = match connect(&a, address, &device, crate::mesh::ALPN_DEVICE).await {
        Ok(mut tls) => read_all(&mut tls).await.map(|_| ()),
        Err(error) => Err(error),
    };

    let error = ended.expect_err("no device session without a bridge");
    assert!(error.contains("NoApplicationProtocol"), "{error}");
    let access = a.engine.mesh_device_access();
    assert!(!access.offered);
    assert_eq!(access.reason.as_deref(), Some("no bridge runtime here"));
}

/// C45: an admitted device's stream goes to the bridge after the daemon's
/// `device_session` line, both ways, and the session is open for binding
/// while it lasts.
#[tokio::test]
async fn given_a_bridge_should_hand_it_the_session_line_then_the_devices_bytes() {
    let a = MeshComputer::create();
    bridge_found(&a);
    let (_listener, address) = listen(&a).await;
    let mut lines = stub_bridge(&a);
    let device = device_of(&a, "phone");

    let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    tls.write_all(b"get /v1").await.unwrap();
    let mut echoed = [0u8; 7];
    tokio::time::timeout(Duration::from_secs(5), tls.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(&echoed, b"GET /V1");
    let line = lines.recv().await.unwrap();
    assert_eq!(line["type"], "device_session");
    assert_eq!(line["member_id"], device.member_id.as_str());
    assert_eq!(line["computer"], a.member_id.as_str());
    assert_eq!(
        line["policy_version"],
        a.engine.mesh_policy_version().unwrap()
    );
    assert!(line.get("via_hub").is_none(), "{line}");
    let session = line["session"].as_str().unwrap();
    assert_eq!(session.len(), 32, "128 bits, hex: {session}");
    let bound = a.engine.mesh_device_sessions().get(session).unwrap();
    assert_eq!(bound.cert.member_id, device.member_id);
    assert_eq!(a.engine.mesh_device_access().sessions, 1);

    drop(tls);
    let audit = audit_lines(&a, |text| text.contains("event=close")).await;
    assert!(audit.contains("alpn=pu-device/1 outcome=ok"), "{audit}");
    assert!(audit.contains("event=close"), "{audit}");
    for _ in 0..100 {
        if a.engine.mesh_device_sessions().get(session).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(a.engine.mesh_device_sessions().get(session).is_none());
}

/// Ruling 24: a bridge that doesn't take the session in time gets the
/// device HTTP 503 `PEER_BUSY` before any upgrade.
#[tokio::test]
async fn given_no_bridge_taking_the_hand_off_should_answer_503_peer_busy() {
    let a = MeshComputer::create();
    bridge_found(&a);
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");

    let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    let received = read_all(&mut tls).await.unwrap_or_default();

    assert_eq!(
        String::from_utf8_lossy(&received),
        String::from_utf8_lossy(crate::mesh::device::BUSY_RESPONSE)
    );
    let text = String::from_utf8_lossy(crate::mesh::device::BUSY_RESPONSE).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
    assert!(
        head.contains(&format!("Content-Length: {}", body.len())),
        "{head}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).unwrap(),
        serde_json::json!({"code": "PEER_BUSY"})
    );
    let audit = audit_lines(&a, |text| text.contains("closed:PEER_BUSY")).await;
    assert!(audit.contains("outcome=closed:PEER_BUSY"), "{audit}");
}

/// C22 for a device: revoking it ends its session with `REVOKED`, and the
/// session can't be bound any more.
#[tokio::test]
async fn given_a_revoked_device_should_end_its_session() {
    let a = MeshComputer::create();
    bridge_found(&a);
    let (_listener, address) = listen(&a).await;
    let mut lines = stub_bridge(&a);
    let device = device_of(&a, "phone");
    let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    tls.write_all(b"x").await.unwrap();
    let line = lines.recv().await.unwrap();
    let session = line["session"].as_str().unwrap().to_string();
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

/// C45's caps: a device holds at most four sessions here.
#[tokio::test]
async fn given_four_sessions_should_tell_a_devices_fifth_peer_busy() {
    let a = MeshComputer::create();
    bridge_found(&a);
    let (_listener, address) = listen(&a).await;
    let mut lines = stub_bridge(&a);
    let device = device_of(&a, "phone");
    let mut held = Vec::new();
    for _ in 0..crate::mesh::device::SESSIONS_PER_DEVICE {
        let mut tls = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
            .await
            .unwrap();
        tls.write_all(b"x").await.unwrap();
        lines.recv().await.unwrap();
        held.push(tls);
    }

    let mut fifth = connect(&a, address, &device, crate::mesh::ALPN_DEVICE)
        .await
        .unwrap();
    let received = read_all(&mut fifth).await.unwrap_or_default();

    assert!(received.is_empty(), "{received:?}");
    let audit = audit_lines(&a, |text| text.contains("error:PEER_BUSY")).await;
    assert!(audit.contains("outcome=error:PEER_BUSY"), "{audit}");
    assert_eq!(
        a.engine.mesh_device_sessions().count(),
        crate::mesh::device::SESSIONS_PER_DEVICE
    );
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
        expires_at: i64::MAX,
    };
    (
        crate::mesh::device::Bound {
            cert,
            closed,
            mesh_session: 0,
            in_flight: Arc::new(tokio::sync::Semaphore::new(1)),
        },
        close,
    )
}

/// C45's caps: sixteen devices at once; one already here may open more.
#[test]
fn given_sixteen_devices_should_make_room_only_for_those_already_here() {
    let sessions = Arc::new(crate::mesh::device::DeviceSessions::default());
    let mut open = Vec::new();
    for index in 0..crate::mesh::device::DEVICES {
        let (bound, close) = bound(&format!("d-{index}"));
        open.push((sessions.open(bound.cert, bound.closed, 0), close));
    }

    assert!(!sessions.room_for("d-new"));
    assert!(sessions.room_for("d-0"));
    open.pop();
    assert!(sessions.room_for("d-new"));
}

/// A session told to close can't be bound, and one dropped is gone.
#[test]
fn given_a_closed_session_should_not_be_found() {
    let sessions = Arc::new(crate::mesh::device::DeviceSessions::default());
    let (first, close) = bound("d-a");
    let first = sessions.open(first.cert, first.closed, 0);
    let (second, _keep) = bound("d-b");
    let second = sessions.open(second.cert, second.closed, 0);
    assert_ne!(first.id, second.id);

    close.send_replace(Some("REVOKED".into()));
    assert!(sessions.get(&first.id).is_none());
    assert!(sessions.get(&second.id).is_some());
    let id = second.id.clone();
    drop(second);
    assert!(sessions.get(&id).is_none());
}

/// The `device_session` line names the hub when the device came through it.
#[test]
fn given_a_hub_should_name_it_in_the_session_line() {
    let (bound, _close) = bound("d-a");
    let address: SocketAddr = "10.0.0.2:4433".parse().unwrap();
    let line =
        crate::mesh::device::session_line("ab", &bound.cert, "m-me", 7, address, Some("m-hub"));
    assert!(line.ends_with('\n'));
    let line: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        line,
        serde_json::json!({
            "type": "device_session",
            "session": "ab",
            "member_id": "d-a",
            "mesh_id": "x-test",
            "computer": "m-me",
            "cert_serial": "01",
            "policy_version": 7,
            "address": "10.0.0.2:4433",
            "via_hub": "m-hub",
        })
    );
}
