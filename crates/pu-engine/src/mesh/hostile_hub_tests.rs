//! C39 (Rev 2.7): what a malicious hub can and cannot do, between real
//! engines on loopback. A hub that tampers with spliced bytes is modelled
//! by a proxy in front of the real hub: every byte between client and
//! target crosses both, so the proxy can do anything a hostile splice can.
//! Each case asserts a visible failure, and that the target is unharmed.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::engine_state::codes::{PEER_IDENTITY, PEER_UNREACHABLE};
use crate::mesh::edge::{Limits, ListenConfig, Listener};
use crate::mesh::link::Control;
use crate::mesh::route::{Candidates, DialLimits, dial_kind};
use crate::test_helpers::MeshComputer;

async fn listen(computer: &MeshComputer) -> SocketAddr {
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
    computer.engine.set_mesh_listener_for_test(listener);
    address
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// H the hub, A and B linked to it, A listening.
struct Mesh {
    hub: MeshComputer,
    a: MeshComputer,
    b: MeshComputer,
    hub_address: SocketAddr,
    a_address: SocketAddr,
}

async fn mesh() -> Mesh {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    let a_address = listen(&a).await;
    let response = hub
        .engine
        .handle_request(Request::MeshHubSet {
            member: Some(hub.member_id.clone()),
            addresses: vec![hub_address.to_string()],
        })
        .await;
    let Response::MeshPolicyResult { envelope, .. } = response else {
        panic!("{response:?}")
    };
    for member in [&a, &b] {
        member.engine.apply_mesh_policy(&envelope).await.unwrap();
        tokio::spawn(crate::mesh::link::run(Arc::downgrade(&member.engine)));
    }
    until("both link", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
            && hub.engine.mesh_hub_links().is_linked(&b.member_id)
    })
    .await;
    Mesh {
        hub,
        a,
        b,
        hub_address,
        a_address,
    }
}

/// What the proxy does to the client's `at`-th chunk of bytes (0 is the
/// ClientHello, 1 the client's second flight, 2 and on application data).
#[derive(Clone, Copy, Debug)]
enum Tamper {
    /// Pass everything.
    None,
    /// Drop one byte.
    Drop,
    /// Flip one bit.
    Flip,
    /// Swap the next two TLS records.
    Reorder,
}

/// A hostile splice in front of `upstream`: the client's chunk `at` is
/// tampered with once; the client's bytes are kept, for a replay.
async fn proxy(
    upstream: SocketAddr,
    tamper: Tamper,
    after: usize,
) -> (SocketAddr, Arc<Mutex<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let keep = recorded.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = TcpStream::connect(upstream).await else {
                continue;
            };
            let keep = keep.clone();
            tokio::spawn(async move {
                let (mut client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                let down = tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
                });
                let mut index = 0usize;
                let mut held: Option<Vec<u8>> = None;
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = match client_read.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut chunk = buf[..n].to_vec();
                    {
                        let mut kept = keep.lock().unwrap();
                        if kept.len() < 64 * 1024 {
                            kept.extend_from_slice(&chunk);
                        }
                    }
                    // Drop and Flip hit every chunk from `at` on, so a call
                    // made after the session opened always meets them.
                    let hit = match tamper {
                        Tamper::Drop | Tamper::Flip => index >= after,
                        _ => index == after,
                    };
                    if hit {
                        let middle = chunk.len() / 2;
                        match tamper {
                            Tamper::None => {}
                            Tamper::Drop => {
                                chunk.remove(middle);
                            }
                            Tamper::Flip => chunk[middle] ^= 0x01,
                            Tamper::Reorder => {
                                held = Some(chunk);
                                index += 1;
                                continue;
                            }
                        }
                    } else if let Some(first) = held.take() {
                        chunk.extend_from_slice(&first);
                    }
                    index += 1;
                    if server_write.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
                down.abort();
            });
        }
    });
    (address, recorded)
}

/// B's session to A over `through` as the hub route.
async fn via(
    b: &MeshComputer,
    a: &MeshComputer,
    through: SocketAddr,
) -> Result<crate::mesh::peer::Outbound, crate::mesh::peer::PeerError> {
    dial_kind(
        &b.engine,
        &a.member_id,
        &Candidates {
            direct: vec![],
            hub: vec![through],
        },
        DialLimits::default(),
    )
    .await
    .map(|(session, _)| session)
}

/// One `health` call on `session`: `Some(reply line)`, or `None` when the
/// session fails.
async fn health(session: &crate::mesh::peer::Outbound) -> Option<String> {
    let (read, mut write) = session.open().await.ok()?;
    write.write_all(b"{\"type\":\"health\"}\n").await.ok()?;
    let mut line = String::new();
    let n = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::BufReader::new(read).read_line(&mut line),
    )
    .await
    .ok()?
    .ok()?;
    (n > 0 && line.contains("health_report")).then_some(line)
}

/// The target is unharmed: it answers its own local IPC at once.
async fn unharmed(target: &MeshComputer) {
    let started = tokio::time::Instant::now();
    let response = target.engine.handle_request(Request::Health).await;
    assert!(
        matches!(response, Response::HealthReport { .. }),
        "{response:?}"
    );
    assert!(started.elapsed() < Duration::from_millis(200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_honest_splice_should_work_as_the_baseline() {
    let m = mesh().await;
    let (through, _) = proxy(m.hub_address, Tamper::None, 0).await;
    let session = via(&m.b, &m.a, through).await.unwrap();
    assert!(health(&session).await.is_some());
}

/// Cases 1, 2 and 4: a dropped byte, a bit flipped or two records swapped,
/// in the handshake or after it, is a visible failure, never a wrong
/// answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_dropped_flipped_or_reordered_bytes_should_fail_visibly() {
    let m = mesh().await;
    // Past the ClientHello (in the handshake's later flights or the data),
    // and inside the ClientHello itself.
    for (tamper, after) in [
        (Tamper::Drop, 2),
        (Tamper::Flip, 2),
        (Tamper::Reorder, 1),
        (Tamper::Flip, 1),
        (Tamper::Flip, 0),
    ] {
        let (through, _) = proxy(m.hub_address, tamper, after).await;
        match via(&m.b, &m.a, through).await {
            Err(error) => assert!(
                [PEER_UNREACHABLE, PEER_IDENTITY].contains(&error.code.as_str()),
                "{tamper:?}@{after}: {error}"
            ),
            // Bytes already through before the tamper may carry one call;
            // the next call meets the tampering, and the session must fail
            // rather than answer.
            Ok(session) => {
                let first = health(&session).await;
                let second = health(&session).await;
                assert!(
                    first.is_none() || second.is_none(),
                    "{tamper:?}@{after}: a tampered session kept answering"
                );
            }
        }
    }
    unharmed(&m.a).await;
}

/// Case 3: a recorded handshake replayed into a new splice never opens a
/// session (fresh randomness, no tickets, no 0-RTT, C21).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_replayed_handshake_should_open_nothing() {
    let m = mesh().await;
    let (through, recorded) = proxy(m.hub_address, Tamper::None, 0).await;
    let session = via(&m.b, &m.a, through).await.unwrap();
    assert!(health(&session).await.is_some());
    drop(session);
    let before = m.a.engine.mesh_sessions().list().len();
    let replay = recorded.lock().unwrap().clone();
    let mut stream = TcpStream::connect(m.hub_address).await.unwrap();
    stream.write_all(&replay).await.unwrap();
    let mut sink = vec![0u8; 64 * 1024];
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        while let Ok(n) = stream.read(&mut sink).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        m.a.engine.mesh_sessions().list().len() <= before,
        "no session from a replay"
    );
    unharmed(&m.a).await;
}

/// Case 5: a hub splicing A's hello to C: C answers access_denied for a
/// name not its own, so PEER_IDENTITY.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_splice_to_the_wrong_member_should_fail_identity() {
    let m = mesh().await;
    let c = MeshComputer::join(&m.hub, "charlie");
    let c_address = listen(&c).await;
    // "The hub" hands B's connection for A straight to C's edge.
    let error = via(&m.b, &m.a, c_address).await.err().unwrap();
    assert_eq!(error.code, PEER_IDENTITY, "{error}");
}

/// A resolver that hands out one certificate for any name: the hub
/// answering as itself.
#[derive(Debug)]
struct AnyName(Arc<rustls::sign::CertifiedKey>);

impl rustls::server::ResolvesServerCert for AnyName {
    fn resolve(
        &self,
        _: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// Case 6: the hub answers the ClientHello itself with its own valid mesh
/// certificate: refused, the client expects A.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_impersonating_the_target_should_fail_identity() {
    let m = mesh().await;
    let me = m.hub.engine.mesh_identity().unwrap().me;
    let mut config = rustls::ServerConfig::builder_with_provider(crate::mesh::edge::provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(AnyName(me.certified_key())));
    config.alpn_protocols = vec![crate::mesh::ALPN_PEER.to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let _ = acceptor.accept(tcp).await;
        }
    });
    let error = via(&m.b, &m.a, address).await.err().unwrap();
    assert_eq!(error.code, PEER_IDENTITY, "{error}");
}

/// Cases 7 and 7b: forged presence. An address that answers as another
/// member is skipped for the next; a public or link-local address is never
/// dialled; at most 8 are taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_forged_presence_should_skip_or_never_dial_it() {
    let m = mesh().await;
    let c = MeshComputer::join(&m.hub, "charlie");
    let c_address = listen(&c).await;
    // The hub claims A is at C's address, then at A's.
    let error_first = dial_kind(
        &m.b.engine,
        &m.a.member_id,
        &Candidates {
            direct: vec![c_address, m.a_address],
            hub: vec![],
        },
        DialLimits::default(),
    )
    .await;
    let (session, _) = error_first.expect("the real address wins after the forged one");
    assert_eq!(session.peer.member_id, m.a.member_id);
    // 7b: what a hostile hub's presence can make a member dial.
    let mut forged: Vec<String> = vec!["8.8.8.8:47950".into(), "169.254.1.1:47950".into()];
    forged.extend((1..=20).map(|i| format!("10.0.0.{i}:47950")));
    let dialable = crate::mesh::link::dialable(&forged);
    assert_eq!(dialable.len(), 8);
    assert!(
        dialable
            .iter()
            .all(|a| a.ip().to_string().starts_with("10.0.0."))
    );
}

/// Case 8: a hub offering an older, tampered or revocation-dropping policy
/// gets it refused by C19; withholding leaves the member on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_bad_policies_from_the_hub_should_refuse_them() {
    let m = mesh().await;
    let old = m.a.engine.mesh_envelope().unwrap();
    let revoked = m
        .hub
        .engine
        .handle_request(Request::MeshRevoke {
            member: m.b.member_id.clone(),
            reason: None,
        })
        .await;
    assert!(
        matches!(revoked, Response::MeshPolicyResult { .. }),
        "{revoked:?}"
    );
    until("A has the revocation", || {
        m.a.engine.mesh_policy_version() == m.hub.engine.mesh_policy_version()
    })
    .await;
    let version = m.a.engine.mesh_policy_version();
    let current = m.a.engine.mesh_envelope().unwrap();
    // Older (rollback).
    crate::mesh::link::member_handles(
        &m.a.engine,
        Control::Policy {
            envelope: old.clone(),
        },
    )
    .await;
    // Tampered: a newer version without a valid signature.
    let mut tampered = current.clone();
    tampered.policy["version"] = serde_json::json!(version.unwrap() + 5);
    crate::mesh::link::member_handles(&m.a.engine, Control::Policy { envelope: tampered }).await;
    assert_eq!(m.a.engine.mesh_policy_version(), version, "refused");
    assert!(
        m.a.engine
            .mesh_policy()
            .unwrap()
            .revoked
            .iter()
            .any(|r| r.id.as_deref() == Some(m.b.member_id.as_str())),
        "the revocation stays"
    );
}

/// Case 9: a repeated splice. The hub can't reuse a dial-back (single
/// use), and a target asked twice for one splice dials back once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_repeated_splice_should_serve_it_once() {
    let m = mesh().await;
    assert!(m.a.engine.mesh_link().first_dial_back("s-1"));
    assert!(!m.a.engine.mesh_link().first_dial_back("s-1"));
    // A dial-back whose ID was already used is closed at the hub.
    let (hub_id, _, key) = m.a.engine.mesh_link().dial_back_target().unwrap();
    assert_eq!(hub_id, m.hub.member_id);
    let mesh_id = m.a.engine.mesh_policy().unwrap().mesh_id.clone();
    let line = crate::mesh::hub::splice::preamble(&key, "never-issued", &m.a.member_id, &mesh_id);
    let mut stray = TcpStream::connect(m.hub_address).await.unwrap();
    stray.write_all(line.as_bytes()).await.unwrap();
    let mut buf = [0u8; 8];
    let n = tokio::time::timeout(Duration::from_secs(5), stray.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0, "closed with nothing sent");
}

/// Case 10: a flood of idle connections at the hub's front door is bounded
/// (C37): past the per-source rate each is closed at once with nothing
/// sent, and the hub's own local IPC stays responsive. (The same source is
/// admitted again once its minute passes, C25.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_slowloris_flood_should_stay_bounded() {
    let m = mesh().await;
    let mut idle = Vec::new();
    for _ in 0..200 {
        if let Ok(tcp) = TcpStream::connect(m.hub_address).await {
            idle.push(tcp);
        }
    }
    unharmed(&m.hub).await;
    // The last ones were over the rate: closed with nothing sent.
    let mut closed = 0;
    for tcp in idle.iter_mut().rev().take(20) {
        let mut buf = [0u8; 1];
        if let Ok(Ok(0)) = tokio::time::timeout(Duration::from_secs(1), tcp.read(&mut buf)).await {
            closed += 1;
        }
    }
    assert_eq!(closed, 20, "over-rate connections close at once");
    unharmed(&m.a).await;
}

/// Ruling 9: the ClientHello reader and the splice hold no TLS
/// configuration, and the splice reaches a link's key only to check a
/// dial-back preamble.
#[test]
fn given_the_splice_path_should_hold_no_tls_configuration() {
    let hello = include_str!("hub/hello.rs");
    let splice = include_str!("hub/splice.rs");
    let code = |source: &str| -> String {
        source
            .lines()
            .filter(|line| {
                let t = line.trim_start();
                !t.starts_with("//") && !t.starts_with("//!")
            })
            .take_while(|line| !line.starts_with("#[cfg(test)]"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for (name, source) in [("hello.rs", code(hello)), ("splice.rs", code(splice))] {
        for banned in [
            "rustls",
            "ServerConfig",
            "ClientConfig",
            "TlsAcceptor",
            "TlsConnector",
        ] {
            assert!(!source.contains(banned), "{name} uses {banned}");
        }
    }
    let splice = code(splice);
    assert_eq!(splice.matches("key_of(").count(), 1, "one key lookup");
    let lookup = splice.find("key_of(").unwrap();
    let check = splice.find("verify_line(&line").unwrap();
    assert!(check > lookup, "the key is used for the preamble check");
}
