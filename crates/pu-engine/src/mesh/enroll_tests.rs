//! C46: the checks before a device join is held, its long poll, and the
//! admins' leases (Rev 2.8 ruling 4, Rev 2.8.5 rulings 22 and 23).

use std::sync::Arc;
use std::time::Duration;

use pu_core::identity::MachineIdentity as _;
use pu_core::mesh::join::{MeshJoinRequest, SignedJoinRequest};
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::PENDING_MAX;
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;
use crate::test_helpers::{MeshComputer, TestKey};

fn now() -> i64 {
    super::super::unix_now()
}

/// A device's join request, `edit`ed before it is signed.
fn device_with(key: &TestKey, edit: impl FnOnce(&mut MeshJoinRequest)) -> SignedJoinRequest {
    let mut request =
        MeshJoinRequest::new(MemberKind::Device, "phone", key.public_key_spki(), now()).unwrap();
    edit(&mut request);
    request.sign(|bytes| key.sign(bytes)).unwrap()
}

fn device(key: &TestKey) -> SignedJoinRequest {
    device_with(key, |_| {})
}

fn json(request: &SignedJoinRequest) -> serde_json::Value {
    serde_json::to_value(request).unwrap()
}

/// The reason `admit` gives, or `None` when the join is held.
fn reason(
    computer: &MeshComputer,
    token: Option<&str>,
    request: &SignedJoinRequest,
) -> Option<Reason> {
    admit(&computer.engine, token, &json(request))
        .err()
        .map(|(_, reason)| reason)
}

fn invited(computer: &MeshComputer, token: &str) {
    computer
        .engine
        .mesh_enrolment()
        .set_invite(token, now() + 300);
}

/// Ruling 4: the live token is spent on its first use, even when the proof
/// of possession then fails; a wrong token spends nothing.
#[tokio::test]
async fn given_a_token_should_be_spent_on_its_first_use_even_when_the_proof_fails() {
    let a = MeshComputer::create();
    let key = TestKey::new();
    invited(&a, "tok");

    assert_eq!(reason(&a, Some("nope"), &device(&key)), Some(Reason::Token));
    assert!(
        a.engine.mesh_enrolment().invite_live(now()),
        "a wrong token spends nothing"
    );

    let mut forged = device(&key);
    forged.sig = device(&TestKey::new()).sig;
    assert_eq!(reason(&a, Some("tok"), &forged), Some(Reason::Proof));
    assert!(!a.engine.mesh_enrolment().invite_live(now()));
    assert_eq!(
        reason(&a, Some("tok"), &device(&key)),
        Some(Reason::Token),
        "spent by the failed proof"
    );
}

#[tokio::test]
async fn given_an_expired_or_replaced_invite_should_refuse_its_token() {
    let a = MeshComputer::create();
    let key = TestKey::new();
    let enrolment = a.engine.mesh_enrolment();
    enrolment.set_invite("old", now() - 1);
    assert!(!enrolment.invite_live(now()));
    assert_eq!(reason(&a, Some("old"), &device(&key)), Some(Reason::Token));

    enrolment.set_invite("one", now() + 300);
    enrolment.set_invite("two", now() + 300);
    assert_eq!(reason(&a, Some("one"), &device(&key)), Some(Reason::Token));
    assert_eq!(reason(&a, Some("two"), &device(&key)), None);
}

#[tokio::test]
async fn given_each_failed_check_should_refuse_with_its_reason() {
    let a = MeshComputer::create();
    let key = TestKey::new();
    let check = |request: &SignedJoinRequest| {
        invited(&a, "tok");
        reason(&a, Some("tok"), request)
    };
    assert_eq!(
        check(&device_with(&key, |r| r.name = "local".into())),
        Some(Reason::Name)
    );
    assert_eq!(
        check(&device_with(&key, |r| r.issued_at -= 3600)),
        Some(Reason::Time)
    );
    let computer = MeshJoinRequest::new(MemberKind::Computer, "pc", key.public_key_spki(), now())
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap();
    assert_eq!(check(&computer), Some(Reason::Kind));

    // In the roster already, then revoked.
    let member = TestKey::new();
    a.store
        .approve_device(&device(&member), Vec::new(), now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    assert_eq!(check(&device(&member)), Some(Reason::Member));
    a.store
        .revoke(&device(&member).request.member_id, "lost", now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    assert_eq!(check(&device(&member)), Some(Reason::Revoked));

    // A full queue.
    for _ in 0..PENDING_MAX {
        assert_eq!(check(&device(&TestKey::new())), None);
    }
    assert_eq!(check(&device(&TestKey::new())), Some(Reason::Full));
}

/// Ruling 22: a redial carries no token and reaches only the entry holding
/// exactly its request (in canonical form).
#[tokio::test]
async fn given_a_redial_should_match_only_the_request_it_holds() {
    let a = MeshComputer::create();
    let key = TestKey::new();
    let request = device(&key);
    assert_eq!(
        reason(&a, None, &request),
        Some(Reason::Token),
        "nothing held"
    );
    invited(&a, "tok");
    assert_eq!(reason(&a, Some("tok"), &request), None);

    assert_eq!(reason(&a, None, &request), None);
    // The same request with its keys in another order is the same request.
    let reordered: serde_json::Value = serde_json::from_str(&format!(
        r#"{{"sig":{},"request":{}}}"#,
        serde_json::to_string(&request.sig).unwrap(),
        serde_json::to_string(&request.request).unwrap()
    ))
    .unwrap();
    assert!(admit(&a.engine, None, &reordered).is_ok());
    // Another request for the same key (a new nonce) is not.
    assert_eq!(reason(&a, None, &device(&key)), Some(Reason::Token));
}

/// One `enroll` line to `serve` over an in-memory stream; the lines it
/// answers come back on the receiver. Aborting the task hangs up.
fn session(
    engine: &Arc<Engine>,
    line: String,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<ToDevice>,
    tokio::task::JoinHandle<()>,
) {
    let (device, computer) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve(
        engine.clone(),
        computer,
        "127.0.0.1:1".parse().unwrap(),
        None,
    ));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (read, mut write) = tokio::io::split(device);
    let device = tokio::spawn(async move {
        write.write_all(line.as_bytes()).await.unwrap();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = tx.send(serde_json::from_str(&line).unwrap());
        }
        drop(write);
    });
    (rx, device)
}

fn enroll_line(token: Option<&str>, request: &SignedJoinRequest) -> String {
    let mut line = serde_json::json!({"type": "enroll", "request": json(request)});
    if let Some(token) = token {
        line["token"] = token.into();
    }
    format!("{line}\n")
}

async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ToDevice>) -> ToDevice {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("an answer in time")
        .expect("an answer")
}

#[tokio::test]
async fn given_an_approval_should_answer_the_waiting_device_and_drop_the_entry() {
    let a = MeshComputer::create();
    let key = TestKey::new();
    let request = device(&key);
    let member = request.request.member_id.clone();
    invited(&a, "tok");
    let (mut rx, _keep) = session(&a.engine, enroll_line(Some("tok"), &request));
    assert!(
        matches!(next(&mut rx).await, ToDevice::JoinPending { member_id, .. } if member_id == member)
    );

    let listed = a.engine.handle_request(Request::MeshDevicePending).await;
    assert!(
        matches!(&listed, Response::MeshDevicePendingResult { pending }
            if pending.len() == 1 && pending[0].member_id == member && pending[0].via == a.member_id),
        "{listed:?}"
    );
    let approved = a
        .engine
        .handle_request(Request::MeshDeviceApprove {
            member: member.clone(),
            preset: None,
            ops: None,
            to: None,
        })
        .await;
    assert!(
        matches!(approved, Response::MeshPolicyResult { .. }),
        "{approved:?}"
    );

    let ToDevice::JoinApproved {
        member_cert_pem, ..
    } = next(&mut rx).await
    else {
        panic!("not approved");
    };
    let policy = a.store.policy().unwrap().unwrap();
    assert!(policy.member(&member).is_some());
    assert!(
        policy
            .grants
            .iter()
            .any(|g| g.from == member && g.to == pu_core::mesh::policy::ALL_COMPUTERS),
        "View on every computer by default"
    );
    let cert = pu_core::mesh::root::from_pem("CERTIFICATE", &member_cert_pem).unwrap();
    assert_eq!(
        pu_core::mesh::store::spki_of(&cert).unwrap(),
        key.public_key_spki()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        a.store.pending_get(&member, now()).unwrap().is_none(),
        "delivered, the entry is gone"
    );
}

#[tokio::test]
async fn given_a_refusal_should_answer_a_redialled_device() {
    let a = MeshComputer::create();
    let request = device(&TestKey::new());
    let member = request.request.member_id.clone();
    invited(&a, "tok");
    let (mut rx, keep) = session(&a.engine, enroll_line(Some("tok"), &request));
    assert!(matches!(next(&mut rx).await, ToDevice::JoinPending { .. }));
    keep.abort();
    drop(rx);

    let refused = a
        .engine
        .handle_request(Request::MeshDeviceRefuse {
            member: member.clone(),
        })
        .await;
    assert!(
        matches!(&refused, Response::MeshDevicePendingResult { pending } if pending.is_empty()),
        "{refused:?}"
    );
    let (mut rx, _keep) = session(&a.engine, enroll_line(None, &request));
    assert_eq!(
        next(&mut rx).await,
        ToDevice::JoinRefused {
            reason: "refused".into()
        }
    );
}

#[tokio::test]
async fn given_a_line_that_is_not_an_enrolment_should_refuse_it_as_malformed() {
    let a = MeshComputer::create();
    let request = device(&TestKey::new());
    invited(&a, "tok");
    // Ruling 27: a redial has no `token` key at all, never `null`.
    let null_token = format!(
        "{}\n",
        serde_json::json!({"type": "enroll", "token": null, "request": json(&request)})
    );
    for line in ["{\"type\":\"health\"}\n".to_string(), null_token] {
        let (mut rx, _keep) = session(&a.engine, line);
        assert_eq!(
            next(&mut rx).await,
            ToDevice::JoinRefused {
                reason: "malformed".into()
            }
        );
    }
    assert!(
        a.engine.mesh_enrolment().invite_live(now()),
        "nothing spent"
    );
}

/// Ruling 23: one admin's lease at a time; it ends when released or after
/// [`CLAIM_LEASE`].
#[test]
fn given_a_claim_should_keep_other_admins_out_until_released() {
    let enrolment = Enrolment::default();
    assert!(enrolment.may_decide("d-x", "m-two"));
    assert!(enrolment.claim("d-x", "m-one"));
    assert!(enrolment.claim("d-x", "m-one"), "renewed by its holder");
    assert!(!enrolment.claim("d-x", "m-two"));
    assert!(!enrolment.may_decide("d-x", "m-two"));
    assert!(enrolment.may_decide("d-x", "m-one"));
    assert!(enrolment.claim("d-y", "m-two"), "per join");
    enrolment.release("d-x");
    assert!(enrolment.may_decide("d-x", "m-two"));
    assert!(enrolment.claim("d-x", "m-two"));
}

#[test]
fn given_announcements_should_keep_sixteen_per_holder() {
    let enrolment = Enrolment::default();
    let until = now() + 600;
    for n in 0..ANNOUNCED_PER_HOLDER {
        assert!(enrolment.announce(&format!("d-{n}"), "p", 1, until, "m-b"));
    }
    assert!(!enrolment.announce("d-new", "p", 1, until, "m-b"));
    assert!(
        enrolment.announce("d-0", "p", 2, until, "m-b"),
        "an announced join again"
    );
    assert!(
        enrolment.announce("d-new", "p", 1, until, "m-c"),
        "another holder"
    );
    assert_eq!(enrolment.holder("d-new", now()).as_deref(), Some("m-c"));
    enrolment.announce("d-old", "p", 1, now() - 1, "m-c");
    assert_eq!(enrolment.holder("d-old", now()), None, "expired");
    enrolment.forget("d-new");
    assert_eq!(enrolment.holder("d-new", now()), None);
    assert_eq!(enrolment.announced(now()).len(), ANNOUNCED_PER_HOLDER);
}

#[tokio::test]
async fn given_a_non_admin_should_keep_no_announced_join() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let until = now() + 600;
    assert!(!b.engine.join_announced("d-x", "p", 1, until, &a.member_id));
    assert!(a.engine.join_announced("d-x", "p", 1, until, &b.member_id));
    assert!(
        !a.engine.join_announced("d-y", "p", 1, until, &a.member_id),
        "never its own"
    );
    assert!(
        !a.engine.join_announced("m-z", "p", 1, until, &b.member_id),
        "devices only"
    );
}

/// A client that takes any server certificate and keeps the chain it saw.
#[derive(Debug, Default)]
struct Chain(std::sync::Mutex<usize>);

impl rustls::client::danger::ServerCertVerifier for Chain {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        *lock(&self.0) = 1 + intermediates.len();
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &super::super::edge::provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        super::super::edge::provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A `pu-enroll/1` handshake with `computer`'s edge: the chain's length.
async fn enrol_handshake(
    computer: &MeshComputer,
    address: std::net::SocketAddr,
) -> Result<usize, String> {
    let chain = Arc::new(Chain::default());
    let mut config = rustls::ClientConfig::builder_with_provider(super::super::edge::provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(chain.clone())
        .with_no_client_auth();
    config.alpn_protocols = vec![ALPN_ENROL.to_vec()];
    let name =
        rustls::pki_types::ServerName::try_from(super::super::server_name(&computer.member_id))
            .unwrap();
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| e.to_string())?;
    // The server sends nothing before the device's line: a malformed one
    // gets its refusal, which proves the session reached `serve`.
    tls.write_all(b"{}\n").await.unwrap();
    let mut answer = String::new();
    BufReader::new(tls).read_line(&mut answer).await.unwrap();
    assert!(answer.contains("malformed"), "{answer}");
    Ok(*lock(&chain.0))
}

/// Ruling 4: `pu-enroll/1` is offered only while an invite is live, and
/// then without a client certificate, presenting the root with the member
/// certificate so the device can check it against the invite's hash.
#[tokio::test]
async fn given_the_edge_should_offer_enrolment_only_while_an_invite_lives() {
    use super::super::edge::{Limits, ListenConfig, Listener};
    let a = MeshComputer::create();
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    a.engine.set_mesh_listener_for_test(listener);

    let error = enrol_handshake(&a, address).await.unwrap_err();
    assert!(error.contains("NoApplicationProtocol"), "{error}");
    invited(&a, "tok");
    assert_eq!(enrol_handshake(&a, address).await, Ok(2));
}
