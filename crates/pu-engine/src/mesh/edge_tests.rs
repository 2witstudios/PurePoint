//! C21: the TLS profile over an in-memory stream. Every refusal named by the
//! contract fails the handshake; a good pair completes it with full mutual
//! authentication and nothing resumable.

use std::sync::Arc;
use std::time::Duration;

use pu_core::identity::MachineIdentity;
use pu_core::mesh::root::{MemberKind, MeshRoot, member_id_from_spki};
use rustls::pki_types::{ServerName, UnixTime};
use rustls::time_provider::TimeProvider;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::*;
use crate::test_helpers::TestKey;

struct Mesh {
    root: MeshRoot,
}

impl Mesh {
    fn new() -> Self {
        Self {
            root: MeshRoot::generate().unwrap(),
        }
    }

    fn trust(&self) -> Trust {
        Trust {
            root_der: self.root.cert_der().to_vec(),
            mesh_id: self.root.mesh_id().to_string(),
        }
    }

    fn member(&self) -> Credentials {
        let key = TestKey::generate();
        let spki = key.public_key_spki().to_vec();
        Credentials {
            cert_der: self.root.issue(MemberKind::Computer, &spki).unwrap(),
            member_id: member_id_from_spki(MemberKind::Computer, &spki),
            key,
        }
    }
}

#[derive(Debug)]
struct At(i64);

impl TimeProvider for At {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(
            self.0 as u64,
        )))
    }
}

fn not_before(cert: &[u8]) -> i64 {
    let (_, cert) = x509_parser::parse_x509_certificate(cert).unwrap();
    cert.validity().not_before.timestamp()
}

fn not_after(cert: &[u8]) -> i64 {
    let (_, cert) = x509_parser::parse_x509_certificate(cert).unwrap();
    cert.validity().not_after.timestamp()
}

/// Run one handshake and a byte each way. Returns what each side saw of
/// the other, or the first side's error.
async fn handshake(
    server: rustls::ServerConfig,
    client: rustls::ClientConfig,
    name: &str,
) -> Result<
    (
        Option<Vec<u8>>,
        rustls::HandshakeKind,
        Vec<rustls::pki_types::CertificateDer<'static>>,
    ),
    String,
> {
    let (a, b) = tokio::io::duplex(64 * 1024);
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let connector = TlsConnector::from(Arc::new(client));
    let name = ServerName::try_from(name.to_string()).unwrap();
    let serve = tokio::spawn(async move {
        let mut tls = acceptor.accept(a).await.map_err(|e| e.to_string())?;
        let mut byte = [0u8; 1];
        tls.read_exact(&mut byte).await.map_err(|e| e.to_string())?;
        tls.write_all(&byte).await.map_err(|e| e.to_string())?;
        tls.flush().await.map_err(|e| e.to_string())?;
        let (_, conn) = tls.get_ref();
        let certs = conn
            .peer_certificates()
            .map(|c| c.iter().map(|c| c.clone().into_owned()).collect())
            .unwrap_or_default();
        Ok::<_, String>(certs)
    });
    let dial = async {
        let mut tls = connector
            .connect(name, b)
            .await
            .map_err(|e| e.to_string())?;
        tls.write_all(b"x").await.map_err(|e| e.to_string())?;
        tls.flush().await.map_err(|e| e.to_string())?;
        let mut byte = [0u8; 1];
        tls.read_exact(&mut byte).await.map_err(|e| e.to_string())?;
        let (_, conn) = tls.get_ref();
        Ok::<_, String>((
            conn.alpn_protocol().map(<[u8]>::to_vec),
            conn.handshake_kind().unwrap(),
        ))
    };
    let dialled = tokio::time::timeout(Duration::from_secs(10), dial)
        .await
        .expect("the handshake hung");
    let served = tokio::time::timeout(Duration::from_secs(10), serve)
        .await
        .expect("the server hung")
        .unwrap();
    match (dialled, served) {
        (Ok((alpn, kind)), Ok(certs)) => Ok((alpn, kind, certs)),
        (dialled, served) => Err(format!(
            "client: {:?}; server: {:?}",
            dialled.err(),
            served.err()
        )),
    }
}

fn configs(
    mesh: &Mesh,
    server: &Credentials,
    client: &Credentials,
) -> (rustls::ServerConfig, rustls::ClientConfig) {
    (
        server_config(&mesh.trust(), server, system_clock()).unwrap(),
        client_config(&mesh.trust(), client, &server.member_id, system_clock()).unwrap(),
    )
}

#[tokio::test]
async fn given_two_members_should_authenticate_each_other_over_tls13_with_alpn() {
    let mesh = Mesh::new();
    let (server, client) = (mesh.member(), mesh.member());
    let (s, c) = configs(&mesh, &server, &client);

    let (alpn, kind, certs) = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap();

    assert_eq!(alpn.as_deref(), Some(ALPN_PEER));
    assert_eq!(kind, rustls::HandshakeKind::Full);
    let member = peer_member(&mesh.trust(), Some(&certs), unix_now()).unwrap();
    assert_eq!(member.member_id, client.member_id);
}

#[tokio::test]
async fn given_a_client_from_another_mesh_should_refuse_it() {
    let (mesh, other) = (Mesh::new(), Mesh::new());
    let server = mesh.member();
    let stranger = other.member();
    let s = server_config(&mesh.trust(), &server, system_clock()).unwrap();
    // The stranger trusts this mesh's root but holds the other mesh's cert.
    let c = client_config(&mesh.trust(), &stranger, &server.member_id, system_clock()).unwrap();

    let error = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("UnknownIssuer"), "{error}");
}

#[tokio::test]
async fn given_a_server_from_another_mesh_should_refuse_it() {
    let (mesh, other) = (Mesh::new(), Mesh::new());
    let impostor = other.member();
    let client = mesh.member();
    let s = server_config(&other.trust(), &impostor, system_clock()).unwrap();
    let c = client_config(&mesh.trust(), &client, &impostor.member_id, system_clock()).unwrap();

    let error = handshake(s, c, &server_name(&impostor.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("mesh certificate"), "{error}");
}

#[tokio::test]
async fn given_an_expired_client_certificate_should_refuse_it_with_no_leeway() {
    let mesh = Mesh::new();
    let (server, client) = (mesh.member(), mesh.member());
    let expiry = not_after(&client.cert_der);
    let s = server_config(&mesh.trust(), &server, Arc::new(At(expiry))).unwrap();
    // The client checks the server a second before (the server's
    // certificate was issued at the same time, so it is still valid).
    let c = client_config(
        &mesh.trust(),
        &client,
        &server.member_id,
        Arc::new(At(expiry - 1)),
    )
    .unwrap();

    let error = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("expired 0 s ago"), "{error}");
}

#[tokio::test]
async fn given_a_clock_up_to_five_minutes_behind_should_accept_and_beyond_should_refuse() {
    let mesh = Mesh::new();
    let (server, client) = (mesh.member(), mesh.member());
    let start = not_before(&server.cert_der).max(not_before(&client.cert_der));
    let name = server_name(&server.member_id);
    let behind = |secs: i64| {
        let (s, c) = (
            server_config(&mesh.trust(), &server, Arc::new(At(start - secs))).unwrap(),
            client_config(
                &mesh.trust(),
                &client,
                &server.member_id,
                Arc::new(At(start - secs)),
            )
            .unwrap(),
        );
        handshake(s, c, &name)
    };

    behind(4 * 60).await.unwrap();
    let error = behind(6 * 60).await.unwrap_err();
    assert!(error.contains("clock"), "{error}");
}

#[tokio::test]
async fn given_a_route_answered_by_another_member_should_refuse_it() {
    let mesh = Mesh::new();
    let (expected, answering, client) = (mesh.member(), mesh.member(), mesh.member());
    let s = server_config(&mesh.trust(), &answering, system_clock()).unwrap();
    let c = client_config(&mesh.trust(), &client, &expected.member_id, system_clock()).unwrap();

    // The server only answers its own name, so the dialler's SNI for the
    // expected member is refused before any certificate is sent, with the
    // access_denied alert rustls sends for it (C21 Rev 2.5.2; the dialler
    // maps it to PEER_IDENTITY).
    let error = handshake(s, c, &server_name(&expected.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("no server certificate"), "{error}");
    assert!(error.contains("AccessDenied"), "{error}");
}

#[test]
fn given_the_expected_name_but_another_members_certificate_should_refuse_it() {
    let mesh = Mesh::new();
    let (expected, answering) = (mesh.member(), mesh.member());
    let verifier = ServerVerifier {
        trust: mesh.trust(),
        expected: expected.member_id.clone(),
    };
    let name = ServerName::try_from(server_name(&expected.member_id)).unwrap();
    let cert = rustls::pki_types::CertificateDer::from(answering.cert_der.clone());

    let error = verifier
        .verify_server_cert(&cert, &[], &name, &[], UnixTime::now())
        .unwrap_err();

    assert_eq!(
        error,
        Error::InvalidCertificate(rustls::CertificateError::NotValidForName)
    );
    let own = rustls::pki_types::CertificateDer::from(expected.cert_der.clone());
    verifier
        .verify_server_cert(&own, &[], &name, &[], UnixTime::now())
        .unwrap();
    let wrong_name = ServerName::try_from(server_name(&answering.member_id)).unwrap();
    verifier
        .verify_server_cert(&own, &[], &wrong_name, &[], UnixTime::now())
        .unwrap_err();
}

/// A certificate the mesh root really signed, naming `claimed` while
/// carrying `key`'s public key.
fn forged(mesh: &Mesh, claimed: &str, key: &dyn MachineIdentity) -> Vec<u8> {
    let signer = rcgen::KeyPair::try_from(mesh.root.pkcs8()).unwrap();
    let issuer =
        rcgen::Issuer::from_ca_cert_der(&mesh.root.cert_der().to_vec().into(), &signer).unwrap();
    let mut params = rcgen::CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, claimed);
    params.subject_alt_names = vec![
        rcgen::SanType::DnsName(server_name(claimed).try_into().unwrap()),
        rcgen::SanType::URI(
            format!("pu://{}/computer/{claimed}", mesh.root.mesh_id())
                .try_into()
                .unwrap(),
        ),
    ];
    params.extended_key_usages = vec![
        rcgen::ExtendedKeyUsagePurpose::ServerAuth,
        rcgen::ExtendedKeyUsagePurpose::ClientAuth,
    ];
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.use_authority_key_identifier_extension = true;
    params.not_before = rcgen::date_time_ymd(2026, 1, 1);
    params.not_after = rcgen::date_time_ymd(2030, 1, 1);
    let public = rcgen::SubjectPublicKeyInfo::from_der(key.public_key_spki()).unwrap();
    params.signed_by(&public, &issuer).unwrap().der().to_vec()
}

#[tokio::test]
async fn given_a_certificate_naming_another_members_id_should_refuse_it() {
    let mesh = Mesh::new();
    let (server, victim) = (mesh.member(), mesh.member());
    let mut impostor = mesh.member();
    // Control: the same recipe naming the key's own ID is a good certificate.
    let honest = forged(&mesh, &impostor.member_id, impostor.key.as_ref());
    mesh.trust().verify(&honest, unix_now()).unwrap();
    impostor.cert_der = forged(&mesh, &victim.member_id, impostor.key.as_ref());
    let s = server_config(&mesh.trust(), &server, system_clock()).unwrap();
    let c = client_config(&mesh.trust(), &impostor, &server.member_id, system_clock()).unwrap();

    let error = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("the member ID is not its key's"), "{error}");
}

#[tokio::test]
async fn given_an_unknown_alpn_should_refuse_it() {
    let mesh = Mesh::new();
    let (server, client) = (mesh.member(), mesh.member());
    let (s, mut c) = configs(&mesh, &server, &client);
    c.alpn_protocols = vec![b"h2".to_vec()];

    let error = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("NoApplicationProtocol"), "{error}");
}

#[tokio::test]
async fn given_a_tls12_only_client_should_refuse_it() {
    let mesh = Mesh::new();
    let (server, client) = (mesh.member(), mesh.member());
    let s = server_config(&mesh.trust(), &server, system_clock()).unwrap();
    #[allow(deprecated)]
    let mut c = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS12])
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(ServerVerifier {
        trust: mesh.trust(),
        expected: server.member_id.clone(),
    }))
    .with_client_cert_resolver(Arc::new(OwnCert(client.certified_key())));
    c.alpn_protocols = vec![ALPN_PEER.to_vec()];

    let error = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("ProtocolVersion"), "{error}");
}

#[tokio::test]
async fn given_a_client_without_a_certificate_should_refuse_it() {
    let mesh = Mesh::new();
    let server = mesh.member();
    let s = server_config(&mesh.trust(), &server, system_clock()).unwrap();
    let mut c = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ServerVerifier {
            trust: mesh.trust(),
            expected: server.member_id.clone(),
        }))
        .with_no_client_auth();
    c.alpn_protocols = vec![ALPN_PEER.to_vec()];

    let error = handshake(s, c, &server_name(&server.member_id))
        .await
        .unwrap_err();

    assert!(error.contains("peer sent no certificates"), "{error}");
}

#[tokio::test]
async fn given_a_client_that_would_resume_should_always_get_a_full_handshake() {
    let mesh = Mesh::new();
    let (server, client) = (mesh.member(), mesh.member());
    let s = server_config(&mesh.trust(), &server, system_clock()).unwrap();
    let (_, mut c) = configs(&mesh, &server, &client);
    // A client that keeps tickets: the server must issue none.
    c.resumption = Resumption::in_memory_sessions(8);
    let c = Arc::new(c);

    for _ in 0..2 {
        let (_, kind, _) = handshake(s.clone(), (*c).clone(), &server_name(&server.member_id))
            .await
            .unwrap();
        assert_eq!(kind, rustls::HandshakeKind::Full);
    }
    assert_eq!(s.send_tls13_tickets, 0);
    assert_eq!(s.max_early_data_size, 0);
}

#[test]
fn given_the_machine_key_should_sign_only_p256_sha256() {
    let mesh = Mesh::new();
    let me = mesh.member();
    let key = MachineKey(me.key.clone());

    assert!(key.choose_scheme(&[SignatureScheme::ED25519]).is_none());
    let signer = key
        .choose_scheme(&[SignatureScheme::ED25519, SCHEME])
        .unwrap();
    assert_eq!(signer.scheme(), SCHEME);
    let signature = signer.sign(b"handshake").unwrap();
    let point = pu_core::identity::p256_point(me.key.public_key_spki()).unwrap();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
        .verify(b"handshake", &signature)
        .unwrap();
}

use super::super::verify::*;
use super::super::{ALPN_PEER, server_name};
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use rustls::client::danger::ServerCertVerifier;

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Code review #4: with `meshPort: 0` every listener has its own port, and
/// each address is advertised with its own listener's (one registration per
/// port); a tailnet address is not advertised.
#[test]
fn given_listeners_on_their_own_ports_should_advertise_each_address_with_its_port() {
    let bound: Vec<std::net::SocketAddr> =
        ["192.168.1.20:50001", "10.0.0.5:50002", "100.64.0.1:50003"]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect();

    let advert = advert_for("m-a", "aaaaaaaa", &bound).unwrap();

    assert_eq!(advert.addresses, bound[..2].to_vec());
    assert_eq!(
        advert.by_port(),
        vec![
            (50001, vec!["192.168.1.20".parse().unwrap()]),
            (50002, vec!["10.0.0.5".parse().unwrap()]),
        ]
    );
    assert!(advert_for("m-a", "aaaaaaaa", &bound[2..]).is_none());
}

/// A rebind that keeps failing the same way is logged loudly once, again
/// when the failure changes, and again after the address was bound.
#[test]
fn given_a_repeated_bind_failure_should_log_it_loudly_once() {
    use std::io::ErrorKind::{AddrInUse, PermissionDenied};
    let ip: IpAddr = "192.168.1.20".parse().unwrap();
    let mut failures = BindFailures::default();
    assert!(failures.failed(ip, AddrInUse));
    assert!(!failures.failed(ip, AddrInUse));
    assert!(failures.failed(ip, PermissionDenied));
    failures.bound(ip);
    assert!(failures.failed(ip, PermissionDenied));
    failures.keep(&[]);
    assert!(failures.failed(ip, PermissionDenied));
}

/// The `outcome=` of each refusal in `computer`'s audit, in order.
async fn refusals(computer: &crate::test_helpers::MeshComputer) -> Vec<String> {
    computer
        .engine
        .flush_mesh_audit(Duration::from_secs(5))
        .await;
    let path = pu_core::mesh::store::mesh_dir(&computer.home).join("audit.log");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| line.contains("event=refuse"))
        .filter_map(|line| line.split("outcome=").nth(1).map(str::to_string))
        .collect()
}

/// A failed handshake from an address must not hide that the same address
/// is then shed as `PEER_BUSY`; each reason is still one line a minute.
#[tokio::test]
async fn given_two_refusal_reasons_from_one_source_should_audit_each_once_a_minute() {
    let a = crate::test_helpers::MeshComputer::create();
    let shared = Accepting::new(a.engine.clone(), Limits::default());
    let source: SocketAddr = "192.0.2.1:1000".parse().unwrap();
    let other: SocketAddr = "192.0.2.2:1000".parse().unwrap();

    for _ in 0..3 {
        shared.refused_with_detail(source, "error:handshake", "no certificates");
        shared.refused_before_tls(source, "error:PEER_BUSY:handshakes");
    }
    shared.refused_before_tls(other, "error:PEER_BUSY:handshakes");

    assert_eq!(
        refusals(&a).await,
        [
            "error:handshake:no\\x20certificates",
            "error:PEER_BUSY:handshakes",
            "error:PEER_BUSY:handshakes",
        ]
    );
}

/// What a peer can influence in a refusal buys it no extra lines (A3: a
/// scan can't fill the disk).
#[tokio::test]
async fn given_one_reason_with_varying_detail_should_audit_only_the_first() {
    let a = crate::test_helpers::MeshComputer::create();
    let shared = Accepting::new(a.engine.clone(), Limits::default());
    let source: SocketAddr = "192.0.2.1:1000".parse().unwrap();

    for n in 0..100 {
        shared.refused_with_detail(source, "error:certificate", format_args!("name-{n}"));
    }

    assert_eq!(refusals(&a).await, ["error:certificate:name-0"]);
}
