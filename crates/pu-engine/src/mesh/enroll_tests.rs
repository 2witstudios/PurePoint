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
    admit(&computer.engine, token, None, &json(request))
        .err()
        .map(|(_, reason)| reason)
}

fn invited(computer: &MeshComputer, token: &str) {
    computer
        .engine
        .mesh_enrolment()
        .set_invite(MemberKind::Device, token, now() + 300);
}

/// Ruling 4: the live token is spent on its first use, even when the proof
/// of possession then fails; a wrong token spends nothing.
#[tokio::test]
async fn given_a_token_should_be_spent_on_its_first_use_even_when_the_proof_fails() {
    let a = MeshComputer::create();
    let key = TestKey::generate();
    invited(&a, "tok");

    assert_eq!(reason(&a, Some("nope"), &device(&key)), Some(Reason::Token));
    assert!(
        a.engine.mesh_enrolment().invite_live(now()),
        "a wrong token spends nothing"
    );

    let mut forged = device(&key);
    forged.sig = device(&TestKey::generate()).sig;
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
    let key = TestKey::generate();
    let enrolment = a.engine.mesh_enrolment();
    enrolment.set_invite(MemberKind::Device, "old", now() - 1);
    assert!(!enrolment.invite_live(now()));
    assert_eq!(reason(&a, Some("old"), &device(&key)), Some(Reason::Token));

    enrolment.set_invite(MemberKind::Device, "one", now() + 300);
    enrolment.set_invite(MemberKind::Device, "two", now() + 300);
    assert_eq!(reason(&a, Some("one"), &device(&key)), Some(Reason::Token));
    assert_eq!(reason(&a, Some("two"), &device(&key)), None);
}

#[tokio::test]
async fn given_each_failed_check_should_refuse_with_its_reason() {
    let a = MeshComputer::create();
    let key = TestKey::generate();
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
    let member = TestKey::generate();
    a.store
        .approve_member(&device(&member), Vec::new(), now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    assert_eq!(check(&device(&member)), Some(Reason::Member));
    a.store
        .revoke(&device(&member).request.member_id, "lost", None, now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    assert_eq!(check(&device(&member)), Some(Reason::Revoked));

    // A full queue.
    for _ in 0..PENDING_MAX {
        assert_eq!(check(&device(&TestKey::generate())), None);
    }
    assert_eq!(check(&device(&TestKey::generate())), Some(Reason::Full));
}

/// Ruling 22: a redial carries no token and reaches only the entry holding
/// exactly its request (in canonical form).
#[tokio::test]
async fn given_a_redial_should_match_only_the_request_it_holds() {
    let a = MeshComputer::create();
    let key = TestKey::generate();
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
        r#"{{"sig":{},"features":{},"request":{}}}"#,
        serde_json::to_string(&request.sig).unwrap(),
        serde_json::to_string(&request.features).unwrap(),
        serde_json::to_string(&request.request).unwrap()
    ))
    .unwrap();
    assert!(admit(&a.engine, None, None, &reordered).is_ok());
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
    let (rx, _, task) = talk(engine, line, None);
    (rx, task)
}

/// [`session`], with a channel for the device's later lines, and C48's
/// slot handed to `serve`.
fn talk(
    engine: &Arc<Engine>,
    line: String,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<ToDevice>,
    tokio::sync::mpsc::UnboundedSender<String>,
    tokio::task::JoinHandle<()>,
) {
    let (device, computer) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve(
        engine.clone(),
        computer,
        "127.0.0.1:1".parse().unwrap(),
        None,
        slot,
        None,
    ));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (out, mut later) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (read, mut write) = tokio::io::split(device);
    let device = tokio::spawn(async move {
        write.write_all(line.as_bytes()).await.unwrap();
        let mut lines = BufReader::new(read).lines();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        let _ = tx.send(serde_json::from_str(&line).unwrap());
                    }
                    _ => break,
                },
                Some(line) = later.recv() => {
                    write.write_all(line.as_bytes()).await.unwrap();
                }
            }
        }
        drop(write);
    });
    (rx, out, device)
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
    let key = TestKey::generate();
    let request = device(&key);
    let member = request.request.member_id.clone();
    invited(&a, "tok");
    let (mut rx, device_says, _keep) = talk(&a.engine, enroll_line(Some("tok"), &request), None);
    assert!(
        matches!(next(&mut rx).await, ToDevice::JoinPending { member_id, .. } if member_id == member)
    );

    let listed = a.engine.handle_request(Request::MeshPending).await;
    assert!(
        matches!(&listed, Response::MeshPendingResult { pending }
            if pending.len() == 1 && pending[0].member_id == member && pending[0].via == a.member_id),
        "{listed:?}"
    );
    let approved = a
        .engine
        .handle_request(Request::MeshApprove {
            member: member.clone(),
            preset: None,
            ops: None,
            to: None,
            admin: false,
            anyway: false,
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
    // Ruling 30: kept until the device says it has it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(a.store.pending_get(&member, now()).unwrap().is_some());
    device_says
        .send("{\"type\":\"join_received\"}\n".into())
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while a.store.pending_get(&member, now()).unwrap().is_some() {
        assert!(std::time::Instant::now() < deadline, "the entry stayed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !a.engine.mesh_enrolment().holding(now()),
        "nothing held, no invite"
    );
}

/// Ruling 30: an outcome the device never confirmed is answered again on
/// its redial, until it confirms.
#[tokio::test]
async fn given_an_unconfirmed_approval_should_answer_the_redial_again() {
    let a = MeshComputer::create();
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    invited(&a, "tok");
    assert_eq!(reason(&a, Some("tok"), &request), None);
    let approved = a
        .engine
        .handle_request(Request::MeshApprove {
            member: member.clone(),
            preset: None,
            ops: None,
            to: None,
            admin: false,
            anyway: false,
        })
        .await;
    assert!(
        matches!(approved, Response::MeshPolicyResult { .. }),
        "{approved:?}"
    );
    for _ in 0..2 {
        // Lost on the way: the device hangs up without confirming.
        let (mut rx, keep) = session(&a.engine, enroll_line(None, &request));
        assert!(matches!(next(&mut rx).await, ToDevice::JoinApproved { .. }));
        keep.abort();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(a.store.pending_get(&member, now()).unwrap().is_some());
    }
}

/// #578 review 4: a long poll holds no C48 slot, and a newer session for
/// the same join ends the older one, so long polls are one per held join.
#[tokio::test]
async fn given_a_long_poll_should_hold_no_slot_and_give_way_to_a_newer_session() {
    let a = MeshComputer::create();
    let request = device(&TestKey::generate());
    invited(&a, "tok");
    let enrolment = a.engine.mesh_enrolment();
    let slot = enrolment.admit("source").unwrap();
    let (mut first, _, _keep) = talk(&a.engine, enroll_line(Some("tok"), &request), Some(slot));
    assert!(matches!(
        next(&mut first).await,
        ToDevice::JoinPending { .. }
    ));
    assert_eq!(enrolment.in_flight.available_permits(), MAX_IN_FLIGHT);

    let (mut second, _keep) = session(&a.engine, enroll_line(None, &request));
    assert!(matches!(
        next(&mut second).await,
        ToDevice::JoinPending { .. }
    ));
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while first.recv().await.is_some() {}
    })
    .await;
    assert!(ended.is_ok(), "the older session was closed");
}

#[tokio::test]
async fn given_a_refusal_should_answer_a_redialled_device() {
    let a = MeshComputer::create();
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    invited(&a, "tok");
    let (mut rx, keep) = session(&a.engine, enroll_line(Some("tok"), &request));
    assert!(matches!(next(&mut rx).await, ToDevice::JoinPending { .. }));
    keep.abort();
    drop(rx);

    let refused = a
        .engine
        .handle_request(Request::MeshRefuse {
            member: member.clone(),
        })
        .await;
    assert!(
        matches!(&refused, Response::MeshPendingResult { pending } if pending.is_empty()),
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
    let request = device(&TestKey::generate());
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
    let at = now();
    for n in 0..ANNOUNCED_PER_HOLDER {
        assert!(enrolment.announce(&format!("d-{n}"), "p", at, until, "m-b", None, false, 64));
    }
    assert!(!enrolment.announce("d-new", "p", at, until, "m-b", None, false, 64));
    assert!(
        enrolment.announce("d-0", "p", at, until, "m-b", None, false, 64),
        "an announced join again"
    );
    assert!(
        !enrolment.announce("d-0", "p", at, until, "m-c", None, false, 64),
        "another computer never takes over a kept join's holder"
    );
    assert_eq!(enrolment.holder("d-0", now()).as_deref(), Some("m-b"));
    assert!(
        enrolment.announce("d-new", "p", at, until, "m-c", None, false, 64),
        "another holder"
    );
    assert_eq!(enrolment.holder("d-new", now()).as_deref(), Some("m-c"));
    enrolment.announce("d-old", "p", at, now() - 1, "m-c", None, false, 64);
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
    let at = now();
    assert!(
        !b.engine
            .join_announced("d-x", "p", at, until, &a.member_id, false)
    );
    assert!(
        a.engine
            .join_announced("d-x", "p", at, until, &b.member_id, false)
    );
    assert!(
        !a.engine
            .join_announced("d-y", "p", at, until, &a.member_id, false),
        "never its own"
    );
    assert!(
        a.engine
            .join_announced("m-z", "p", at, until, &b.member_id, false),
        "a machine's join too (V8)"
    );
    assert!(
        !a.engine
            .join_announced("x-z", "p", at, until, &b.member_id, false),
        "no member ID"
    );
}

/// #578 review 2: what a hostile hub relays is checked: a holder outside
/// the roster, a malformed ID or name, or a far expiry; the holder of a
/// kept join never changes; and the joins kept are bounded in all.
#[tokio::test]
async fn given_a_hostile_hub_should_keep_announcements_bounded_and_holders_fixed() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let at = now();
    let far = i64::MAX;
    for n in 0..1000 {
        let via = format!("m-forged{n}");
        assert!(
            !a.engine
                .join_announced(&format!("d-x{n}"), "p", at, far, &via, false)
        );
    }
    assert!(
        !a.engine
            .join_announced("d-../../x", "p", at, far, &b.member_id, false)
    );
    assert!(
        !a.engine
            .join_announced("d-ok", "local", at, far, &b.member_id, false)
    );

    assert!(
        a.engine
            .join_announced("d-real", "phone", at, far, &b.member_id, false)
    );
    let kept = a.engine.mesh_enrolment().announced(now());
    assert!(
        kept[0].expires_at <= now() + pu_core::mesh::store::PENDING_TTL,
        "clamped"
    );
    assert!(
        !a.engine
            .join_announced("d-real", "phone", at, far, &c.member_id, false)
    );
    assert_eq!(
        a.engine.mesh_enrolment().holder("d-real", now()).as_deref(),
        Some(b.member_id.as_str())
    );

    // Sixteen per roster computer in all (three here), whoever announces.
    let mut kept = 1;
    for n in 0..100 {
        let via = if n % 2 == 0 {
            &b.member_id
        } else {
            &c.member_id
        };
        if a.engine
            .join_announced(&format!("d-y{n}"), "p", at, far, via, false)
        {
            kept += 1;
        }
    }
    assert_eq!(kept, 2 * ANNOUNCED_PER_HOLDER, "16 per announcer");
    assert!(a.engine.mesh_enrolment().announced(now()).len() <= 3 * ANNOUNCED_PER_HOLDER);
}

/// Ruling 34: a B2 request is held for approval under its Secure Enclave
/// key's ID (#578 review 8 refused it before C45). #578 review 9: any
/// `issued_at` is a clock refusal, never an overflow.
#[tokio::test]
async fn given_a_b2_request_should_hold_it_and_an_extreme_clock_should_refuse_it() {
    use base64::Engine as _;
    let a = MeshComputer::create();
    let (tls, se) = (TestKey::generate(), TestKey::generate());
    let mut request =
        MeshJoinRequest::new(MemberKind::Device, "phone", tls.public_key_spki(), now()).unwrap();
    request.member_id =
        pu_core::mesh::root::member_id_from_spki(MemberKind::Device, se.public_key_spki());
    let b64 = base64::engine::general_purpose::STANDARD;
    request.se_spki_der_b64 = Some(b64.encode(se.public_key_spki()));
    let bytes = pu_core::mesh::jcs::canonicalize(&serde_json::to_value(&request).unwrap()).unwrap();
    let b2 = SignedJoinRequest {
        features: Vec::new(),
        sig: b64.encode(tls.sign(&bytes).unwrap()),
        se_sig: Some(b64.encode(se.sign(&bytes).unwrap())),
        request,
    };
    assert!(b2.verify(now()).is_ok(), "a well-formed B2 request");
    invited(&a, "tok");
    let held = admit(&a.engine, Some("tok"), None, &json(&b2)).unwrap();
    assert_eq!(
        held.member_id,
        pu_core::mesh::root::member_id_from_spki(MemberKind::Device, se.public_key_spki())
    );

    let key = TestKey::generate();
    // The widest a signed request can carry (RFC 8785 integers).
    const MAX: i64 = (1 << 53) - 1;
    for issued_at in [-MAX, MAX] {
        invited(&a, "tok");
        assert_eq!(
            reason(
                &a,
                Some("tok"),
                &device_with(&key, |r| r.issued_at = issued_at)
            ),
            Some(Reason::Time),
            "{issued_at}"
        );
    }
}

/// #578 review 7: an admin signs only while its claim outlasts the delivery.
#[test]
fn given_an_old_claim_should_not_be_signed_on() {
    let fresh = Instant::now();
    assert!(may_sign(fresh));
    let old = Instant::now()
        .checked_sub(CLAIM_LEASE - 2 * CALL_DEADLINE)
        .unwrap();
    assert!(!may_sign(old));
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

/// A `pu-enroll/1` handshake with `computer`'s edge, followed by the
/// redial ALPN naming `hint` when given: the chain's length.
async fn enrol_handshake(
    computer: &MeshComputer,
    address: std::net::SocketAddr,
    hint: Option<&str>,
) -> Result<usize, String> {
    let chain = Arc::new(Chain::default());
    let mut config = rustls::ClientConfig::builder_with_provider(super::super::edge::provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(chain.clone())
        .with_no_client_auth();
    config.alpn_protocols = vec![ALPN_ENROL.to_vec()];
    if let Some(hint) = hint {
        config
            .alpn_protocols
            .push(format!("{}{hint}", pu_core::mesh::invite::REDIAL_ALPN_PREFIX).into_bytes());
    }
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

/// Ruling 4: `pu-enroll/1` is offered while an invite is live, and then
/// without a client certificate, presenting the root with the member
/// certificate so the device can check it against the invite's hash.
/// Ruling 32 (MESH-ISSUE.65): afterwards, only to a redial naming a held
/// join's hint.
#[tokio::test]
async fn given_the_edge_should_offer_enrolment_only_for_an_invite_or_a_named_redial() {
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

    let refused = async |hint: Option<&str>| {
        let error = enrol_handshake(&a, address, hint).await.unwrap_err();
        assert!(error.contains("NoApplicationProtocol"), "{hint:?}: {error}");
    };
    refused(None).await;
    let token = pu_core::mesh::invite::new_token();
    let hint = pu_core::mesh::invite::redial_hint(&token).unwrap();
    invited(&a, &token);
    assert_eq!(enrol_handshake(&a, address, None).await, Ok(2));

    // Spent, the invite is gone: a held join keeps `pu-enroll/1` offered
    // for its redial (ruling 22, #578 review 1), but only to one naming
    // its hint (ruling 32).
    assert_eq!(
        reason(&a, Some(&token), &device(&TestKey::generate())),
        None
    );
    assert!(!a.engine.mesh_enrolment().invite_live(now()));
    refused(None).await;
    let other = pu_core::mesh::invite::redial_hint(&pu_core::mesh::invite::new_token()).unwrap();
    refused(Some(&other)).await;
    assert_eq!(enrol_handshake(&a, address, Some(&hint)).await, Ok(2));
    a.engine.mesh_enrolment().set_held([]);
    refused(Some(&hint)).await;
}

/// Ruling 32: a redial reaches only the held join its hint names.
#[test]
fn given_a_redial_should_reach_only_the_join_its_hint_names() {
    let a = MeshComputer::create();
    let token = pu_core::mesh::invite::new_token();
    let hint = pu_core::mesh::invite::redial_hint(&token).unwrap();
    invited(&a, &token);
    let request = device(&TestKey::generate());
    assert_eq!(reason(&a, Some(&token), &request), None);
    let held = a
        .store
        .pending_get(&request.request.member_id, now())
        .unwrap()
        .unwrap();
    assert_eq!(held.redial_hint.as_deref(), Some(hint.as_str()));

    let redial = |hint: Option<&str>| {
        admit(&a.engine, None, hint, &json(&request))
            .err()
            .map(|(_, reason)| reason)
    };
    assert_eq!(redial(None), Some(Reason::Token));
    let other = pu_core::mesh::invite::redial_hint(&pu_core::mesh::invite::new_token()).unwrap();
    assert_eq!(redial(Some(&other)), Some(Reason::Token));
    assert_eq!(redial(Some(&hint)), None);

    // The sweep (and a daemon start) takes the hint from the store.
    a.engine.mesh_enrolment().set_held([]);
    assert!(!a.engine.mesh_enrolment().offered(now(), Some(&hint)));
    sweep(&a.engine);
    assert!(a.engine.mesh_enrolment().offered(now(), Some(&hint)));
    assert!(!a.engine.mesh_enrolment().offered(now(), Some(&other)));
}

/// #585 review: the same request enrolled again with a new invite is
/// redialled by that invite's hint, in the store and as the edge offers it
/// (it kept the first one's, so the device could not redial for a day).
#[test]
fn given_a_reenrolment_with_a_new_invite_should_be_redialled_by_its_hint() {
    let a = MeshComputer::create();
    let request = device(&TestKey::generate());
    let first = pu_core::mesh::invite::new_token();
    invited(&a, &first);
    assert_eq!(reason(&a, Some(&first), &request), None);
    let second = pu_core::mesh::invite::new_token();
    let hint = pu_core::mesh::invite::redial_hint(&second).unwrap();
    invited(&a, &second);
    assert_eq!(reason(&a, Some(&second), &request), None);

    let held = a
        .store
        .pending_get(&request.request.member_id, now())
        .unwrap()
        .unwrap();
    assert_eq!(held.redial_hint.as_deref(), Some(hint.as_str()));
    let redial = |hint: Option<&str>| {
        admit(&a.engine, None, hint, &json(&request))
            .err()
            .map(|(_, reason)| reason)
    };
    assert_eq!(redial(Some(&hint)), None);
    // After a daemon start too (the store's hint).
    a.engine.mesh_enrolment().set_held([]);
    sweep(&a.engine);
    assert!(a.engine.mesh_enrolment().offered(now(), Some(&hint)));
}

/// #578 code review 2: one decision of a join at a time on an admin.
#[test]
fn given_a_join_being_decided_should_refuse_a_second_decision() {
    let enrolment = Enrolment::default();
    let first = enrolment.deciding("d-x").unwrap();
    assert!(enrolment.deciding("d-x").is_none());
    assert!(enrolment.deciding("d-y").is_some(), "per join");
    drop(first);
    assert!(enrolment.deciding("d-x").is_some());
}

/// #578 review 2: the joins kept are bounded in all, whoever announces.
#[test]
fn given_announcements_from_many_holders_should_keep_at_most_the_total() {
    let enrolment = Enrolment::default();
    let at = now();
    let kept = (0..100)
        .filter(|n| {
            enrolment.announce(
                &format!("d-{n}"),
                "p",
                at,
                at + 600,
                &format!("m-{n}"),
                None,
                false,
                20,
            )
        })
        .count();
    assert_eq!(kept, 20);
}

/// The member IDs of the next pending list a `SubscribeMesh` subscriber
/// hears (a snapshot's or a `pending` frame's), skipping probe events.
async fn heard(subscription: &mut crate::mesh::monitor::Subscription) -> Vec<String> {
    use pu_core::protocol::MeshFrame;
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), subscription.next())
            .await
            .expect("a pending list in time")
            .expect("the monitor");
        match frame {
            MeshFrame::Pending { pending } | MeshFrame::Snapshot { pending, .. } => {
                let mut ids: Vec<String> = pending.into_iter().map(|p| p.member_id).collect();
                ids.sort();
                return ids;
            }
            MeshFrame::Event(_)
            | MeshFrame::DeviceSessions { .. }
            | MeshFrame::ProjectSettings { .. }
            | MeshFrame::Joining { .. }
            | MeshFrame::Admins(_) => {}
        }
    }
}

/// Rev 2.8.6 ruling 31: `SubscribeMesh`'s snapshot carries the pending
/// joins, and every change to the list (a join held, announced, decided or
/// expired) sends the whole list.
#[tokio::test]
async fn given_pending_joins_should_send_the_whole_list_on_each_change() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut subscription = a.engine.subscribe_mesh();
    assert!(subscription.pending.is_empty());

    // Held here through pu-enroll/1.
    let request = device(&TestKey::generate());
    let held = request.request.member_id.clone();
    invited(&a, "tok");
    let (mut rx, _device_says, _keep) = talk(&a.engine, enroll_line(Some("tok"), &request), None);
    assert!(matches!(next(&mut rx).await, ToDevice::JoinPending { .. }));
    assert_eq!(heard(&mut subscription).await, vec![held.clone()]);

    // Announced by the computer holding it.
    let other = device(&TestKey::generate());
    let announced = other.request.member_id.clone();
    assert!(a.engine.join_announced(
        &announced,
        "tablet",
        now(),
        now() + 600,
        &b.member_id,
        false
    ));
    let mut both = vec![held.clone(), announced.clone()];
    both.sort();
    assert_eq!(heard(&mut subscription).await, both);

    // A subscriber arriving now gets the list in its snapshot, with the
    // code the phone shows (ruling 28).
    let late = a.engine.subscribe_mesh();
    assert_eq!(late.pending.len(), 2, "{:?}", late.pending);
    assert!(
        late.pending
            .iter()
            .all(|p| p.fingerprint == p.member_id[..8]),
        "{:?}",
        late.pending
    );

    // Decided.
    let approved = a
        .engine
        .handle_request(Request::MeshApprove {
            member: held.clone(),
            preset: None,
            ops: None,
            to: None,
            admin: false,
            anyway: false,
        })
        .await;
    assert!(
        matches!(approved, Response::MeshPolicyResult { .. }),
        "{approved:?}"
    );
    assert_eq!(heard(&mut subscription).await, vec![announced.clone()]);

    // Expired: told as it expires, not at the next sweep. Only now does it
    // get a moment to live, however long the steps above took.
    assert!(
        a.engine
            .join_announced(&announced, "tablet", now(), now() + 2, &b.member_id, false)
    );
    tokio::spawn(upkeep(Arc::downgrade(&a.engine)));
    while !heard(&mut subscription).await.is_empty() {}

    // A snapshot is read when the subscriber arrives, not trusted from the
    // last list told: a join left on disk (by a daemon before a restart)
    // is in it.
    let left = device(&TestKey::generate());
    let canonical =
        String::from_utf8(pu_core::mesh::jcs::canonicalize(&json(&left)).unwrap()).unwrap();
    let entry = pu_core::mesh::store::PendingJoin::new(canonical, &left, &a.member_id, now());
    a.store.pending_add(&entry, now()).unwrap().unwrap();
    let fresh = a.engine.subscribe_mesh();
    assert_eq!(
        fresh
            .pending
            .iter()
            .map(|p| p.member_id.clone())
            .collect::<Vec<_>>(),
        vec![left.request.member_id.clone()]
    );
}

/// Ruling 32 and the phone (MESH-ISSUE.65): a hinted redial meets TLS
/// alert 120 (`no_application_protocol`) only when no held join has its
/// hint; refused by C48 (in flight, or the source's rate) it is closed
/// before TLS with no alert, so the phone never mistakes busy for gone.
#[tokio::test]
async fn given_a_hinted_redial_should_get_an_alert_only_when_no_join_matches() {
    use super::super::edge::{Limits, ListenConfig, Listener, rate_key};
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
    let token = pu_core::mesh::invite::new_token();
    let hint = pu_core::mesh::invite::redial_hint(&token).unwrap();
    invited(&a, &token);
    assert_eq!(
        reason(&a, Some(&token), &device(&TestKey::generate())),
        None
    );
    assert!(!a.engine.mesh_enrolment().invite_live(now()));
    let enrolment = a.engine.mesh_enrolment();
    let alerted = |error: &str| error.contains("NoApplicationProtocol") || error.contains("Alert");
    let closed = |error: &str| !alerted(error) && error.contains("eof");

    // No held join with this hint: the alert.
    let other = pu_core::mesh::invite::redial_hint(&pu_core::mesh::invite::new_token()).unwrap();
    let error = enrol_handshake(&a, address, Some(&other))
        .await
        .unwrap_err();
    assert!(alerted(&error), "{error}");

    // C48's sessions in flight all taken: closed, no alert.
    let taken: Vec<_> = (0..MAX_IN_FLIGHT)
        .map(|n| enrolment.admit(&format!("elsewhere-{n}")).unwrap())
        .collect();
    let error = enrol_handshake(&a, address, Some(&hint)).await.unwrap_err();
    assert!(closed(&error), "{error}");
    drop(taken);

    // The source's rate spent: closed, no alert.
    let source = rate_key(address.ip(), false);
    while enrolment.allow_source(&source) {}
    let error = enrol_handshake(&a, address, Some(&hint)).await.unwrap_err();
    assert!(closed(&error), "{error}");
    // While a wrong hint still gets the alert.
    let error = enrol_handshake(&a, address, Some(&other))
        .await
        .unwrap_err();
    assert!(alerted(&error), "{error}");
}

/// C48 at its boundaries on a computer's own face: a source's fifth
/// `pu-enroll/1` in a minute is admitted and its sixth refused while
/// another source keeps its own count; the fourth session in flight is
/// admitted and the fifth refused, and a session refused for want of a
/// slot spends none of its source's rate.
#[test]
fn given_c48s_enrolment_caps_should_admit_up_to_each_and_refuse_the_next() {
    let a = MeshComputer::create();
    let enrolment = a.engine.mesh_enrolment();
    // C48's numbers; a change is a C48 revision (R25).
    assert_eq!((PER_SOURCE_PER_MINUTE, MAX_IN_FLIGHT), (5, 4));

    for n in 1..=PER_SOURCE_PER_MINUTE {
        assert!(
            enrolment.admit("busy").is_some(),
            "enrolment {n} from one source"
        );
    }
    assert!(
        enrolment.admit("busy").is_none(),
        "the sixth from that source"
    );
    assert!(enrolment.admit("other").is_some(), "another source's first");

    let held: Vec<_> = (0..MAX_IN_FLIGHT)
        .map(|n| enrolment.admit(&format!("held-{n}")).expect("a slot"))
        .collect();
    assert!(enrolment.admit("late").is_none(), "a fifth in flight");
    drop(held);
    for n in 1..=PER_SOURCE_PER_MINUTE {
        assert!(
            enrolment.admit("late").is_some(),
            "the refused source's enrolment {n}: no rate spent while full"
        );
    }
}

/// A machine's join request, `edit`ed before it is signed.
fn machine_with(key: &TestKey, edit: impl FnOnce(&mut MeshJoinRequest)) -> SignedJoinRequest {
    let mut request =
        MeshJoinRequest::new(MemberKind::Computer, "box", key.public_key_spki(), now()).unwrap();
    edit(&mut request);
    request.sign(|bytes| key.sign(bytes)).unwrap()
}

fn machine(key: &TestKey) -> SignedJoinRequest {
    machine_with(key, |_| {})
}

fn coded(computer: &MeshComputer, token: &str, expires_at: i64) {
    computer
        .engine
        .mesh_enrolment()
        .set_invite(MemberKind::Computer, token, expires_at);
}

/// V8: one live code for a machine and one live invite for a phone, each
/// taking its own kind only.
#[tokio::test]
async fn given_a_code_should_take_only_the_kind_it_was_made_for() {
    let a = MeshComputer::create();
    coded(&a, "code", now() + 900);
    invited(&a, "qr");
    assert_eq!(
        reason(&a, Some("code"), &device(&TestKey::generate())),
        Some(Reason::Kind)
    );
    assert_eq!(
        reason(&a, Some("qr"), &machine(&TestKey::generate())),
        Some(Reason::Kind)
    );
    coded(&a, "code", now() + 900);
    invited(&a, "qr");
    assert_eq!(
        reason(&a, Some("code"), &machine(&TestKey::generate())),
        None
    );
    assert_eq!(reason(&a, Some("qr"), &device(&TestKey::generate())), None);
}

/// V8 (C2.2): a machine's code that no longer works says what became of it.
#[tokio::test]
async fn given_a_code_that_ended_should_say_how() {
    let a = MeshComputer::create();
    let key = TestKey::generate();
    let [one, two, late, never] = std::array::from_fn(|_| pu_core::mesh::invite::new_token());
    coded(&a, &one, now() + 900);
    coded(&a, &two, now() + 900);
    assert_eq!(
        reason(&a, Some(&one), &machine(&key)),
        Some(Reason::Replaced)
    );
    assert_eq!(reason(&a, Some(&two), &machine(&key)), None);
    assert_eq!(reason(&a, Some(&two), &machine(&key)), Some(Reason::Used));
    coded(&a, &late, now() - 1);
    assert_eq!(
        reason(&a, Some(&late), &machine(&key)),
        Some(Reason::Expired)
    );
    assert_eq!(
        reason(&a, Some(&never), &machine(&key)),
        Some(Reason::Token)
    );
}

/// V8: a member's name is taken, unless it is the member coming back.
#[tokio::test]
async fn given_a_machine_with_a_members_name_should_be_refused_unless_it_is_that_member() {
    let a = MeshComputer::create();
    let key = TestKey::generate();
    a.store
        .approve_member(&machine(&key), Vec::new(), now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    coded(&a, "one", now() + 900);
    assert_eq!(
        reason(&a, Some("one"), &machine(&TestKey::generate())),
        Some(Reason::NameTaken)
    );
    coded(&a, "two", now() + 900);
    assert_eq!(
        reason(&a, Some("two"), &machine(&key)),
        None,
        "it left and comes back with its key"
    );
}

/// V8: a machine's code offers `pu-enroll/1` only to a caller naming it,
/// and still does once it ended, to say so.
#[test]
fn given_a_machines_code_should_offer_enrolment_only_to_its_hint() {
    let enrolment = Enrolment::default();
    let token = pu_core::mesh::invite::new_token();
    let hint = pu_core::mesh::invite::redial_hint(&token).unwrap();
    let other = pu_core::mesh::invite::redial_hint(&pu_core::mesh::invite::new_token()).unwrap();
    enrolment.set_invite(MemberKind::Computer, &token, now() + 900);
    assert!(!enrolment.offered(now(), None));
    assert!(!enrolment.offered(now(), Some(&other)));
    assert!(enrolment.offered(now(), Some(&hint)));
    assert_eq!(enrolment.spend(&token, now()), Ok(MemberKind::Computer));
    assert!(enrolment.offered(now(), Some(&hint)), "to say it was used");
    assert!(!enrolment.offered(now() + 900 + ENDED_KEPT, Some(&hint)));
}

/// V8: a machine whose key was revoked asks again with a new key on the
/// same session, once; the code isn't spent twice.
#[tokio::test]
async fn given_a_removed_machine_should_take_a_second_request_with_a_new_key() {
    let a = MeshComputer::create();
    let old = machine(&TestKey::generate());
    a.store.approve_member(&old, Vec::new(), now()).unwrap();
    a.store
        .revoke(&old.request.member_id, "removed", None, now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    coded(&a, "code", now() + 900);
    let (mut rx, says, _keep) = talk(&a.engine, enroll_line(Some("code"), &old), None);
    assert_eq!(
        next(&mut rx).await,
        ToDevice::JoinRefused {
            reason: "revoked".into()
        }
    );
    let new = machine(&TestKey::generate());
    says.send(enroll_line(Some("code"), &new)).unwrap();
    assert!(
        matches!(next(&mut rx).await, ToDevice::JoinPending { member_id, .. }
            if member_id == new.request.member_id)
    );
}
