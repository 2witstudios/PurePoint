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

use crate::engine_state::codes::PEER_IDENTITY;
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
    // Both ends: the hub registers a link before the member marks it up,
    // so a test reading the member's link (a dial-back target) waits too.
    until("both link", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
            && hub.engine.mesh_hub_links().is_linked(&b.member_id)
            && a.engine.mesh_link().linked().is_some()
            && b.engine.mesh_link().linked().is_some()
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

/// A hostile splice in front of `upstream`, armed by the test at the
/// moment it chooses, so each tamper lands on application data the test
/// is about to send (P4 gate, ruling g).
#[derive(Default)]
struct Arms {
    /// Flip a bit in every client chunk from now on.
    flip: std::sync::atomic::AtomicBool,
    /// Drop a byte of every client chunk from now on.
    drop: std::sync::atomic::AtomicBool,
    /// Hold the next client chunk and send it after the one that follows,
    /// so two records arrive swapped.
    reorder: std::sync::atomic::AtomicBool,
    /// Swallow every server byte from now on, and close shortly after: a
    /// request reaches the target, its answer never comes back.
    blackhole: std::sync::atomic::AtomicBool,
    /// Chunks actually delivered swapped.
    swapped: std::sync::atomic::AtomicUsize,
}

impl Arms {
    fn arm(flag: &std::sync::atomic::AtomicBool) {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn on(flag: &std::sync::atomic::AtomicBool) -> bool {
        flag.load(std::sync::atomic::Ordering::SeqCst)
    }
}

async fn proxy(upstream: SocketAddr) -> (SocketAddr, Arc<Arms>, Arc<Mutex<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let arms = Arc::new(Arms::default());
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let (keep, armed) = (recorded.clone(), arms.clone());
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = TcpStream::connect(upstream).await else {
                continue;
            };
            let (keep, arms) = (keep.clone(), armed.clone());
            tokio::spawn(async move {
                let (mut client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                let down_arms = arms.clone();
                let down = tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        let n = match server_read.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        if Arms::on(&down_arms.blackhole) {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            break;
                        }
                        if client_write.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    let _ = client_write.shutdown().await;
                });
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
                    let middle = chunk.len() / 2;
                    if Arms::on(&arms.flip) {
                        chunk[middle] ^= 0x01;
                    }
                    if Arms::on(&arms.drop) {
                        chunk.remove(middle);
                    }
                    if arms
                        .reorder
                        .swap(false, std::sync::atomic::Ordering::SeqCst)
                    {
                        held = Some(chunk);
                        continue;
                    }
                    if let Some(first) = held.take() {
                        chunk.extend_from_slice(&first);
                        arms.swapped
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    if server_write.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
                down.abort();
            });
        }
    });
    (address, arms, recorded)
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

/// Send one request line on a fresh channel of `session` without waiting.
async fn send_line(
    session: &crate::mesh::peer::Outbound,
    line: &str,
) -> Option<pu_transport::mux::MuxReader> {
    let (read, mut write) = session.open().await.ok()?;
    write.write_all(line.as_bytes()).await.ok()?;
    write.flush().await.ok()?;
    Some(read)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_honest_splice_should_work_as_the_baseline() {
    let m = mesh().await;
    let (through, _, _) = proxy(m.hub_address).await;
    let session = via(&m.b, &m.a, through).await.unwrap();
    assert!(health(&session).await.is_some());
}

/// Cases 2 and 4: a flipped bit or a dropped byte in application data the
/// session sends next makes the session fail, never answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_flipped_or_dropped_bytes_should_fail_visibly() {
    let m = mesh().await;
    for flag in ["flip", "drop"] {
        let (through, arms, _) = proxy(m.hub_address).await;
        let session = via(&m.b, &m.a, through).await.unwrap();
        assert!(
            health(&session).await.is_some(),
            "{flag}: works before the tamper"
        );
        Arms::arm(if flag == "flip" {
            &arms.flip
        } else {
            &arms.drop
        });
        assert!(
            health(&session).await.is_none(),
            "{flag}: a tampered session answered"
        );
    }
    // Inside the handshake: the very first bytes flipped.
    let (through, arms, _) = proxy(m.hub_address).await;
    Arms::arm(&arms.flip);
    assert!(via(&m.b, &m.a, through).await.is_err());
    unharmed(&m.a).await;
}

/// Case 2: two application records really delivered swapped fail TLS's
/// sequence check; the session dies instead of answering out of order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_reordered_records_should_fail_the_session() {
    let m = mesh().await;
    let (through, arms, _) = proxy(m.hub_address).await;
    let session = via(&m.b, &m.a, through).await.unwrap();
    assert!(health(&session).await.is_some());
    Arms::arm(&arms.reorder);
    let first = send_line(&session, "{\"type\":\"health\"}\n").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let second = send_line(&session, "{\"type\":\"health\"}\n").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        arms.swapped.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the swap was delivered"
    );
    for read in [first, second].into_iter().flatten() {
        let mut line = String::new();
        let n = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::io::BufReader::new(read).read_line(&mut line),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(0);
        assert!(
            n == 0 || !line.contains("health_report"),
            "answered out of order: {line}"
        );
    }
    assert!(health(&session).await.is_none(), "the session is dead");
    unharmed(&m.a).await;
}

/// A project with the user-added fake ACP chat agent (as the engine's chat
/// tests use), on `computer`. Unix only: the fake agent is a shell script
/// (`crate::chat::FAKE_ACP`).
#[cfg(unix)]
async fn chat_agent(computer: &MeshComputer) -> (tempfile::TempDir, String) {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let pr = root.to_string_lossy().to_string();
    computer
        .engine
        .handle_request(Request::Init {
            project_root: pr.clone(),
        })
        .await;
    let script = tmp.path().join("agent.sh");
    std::fs::write(&script, crate::chat::FAKE_ACP).unwrap();
    let config = format!(
        "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
        script.display()
    );
    std::fs::write(root.join(".pu/config.yaml"), config).unwrap();
    let spawned: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": pr, "prompt": "", "agent": "fake", "root": true,
        "name": "Fake"
    }))
    .unwrap();
    let Response::SpawnResult { agent_id, .. } = computer.engine.handle_request(spawned).await
    else {
        panic!("no chat agent")
    };
    (tmp, agent_id)
}

/// Case 1 and C38's "never blind replay": a write whose answer the hub
/// swallows fails visibly; resent with its request ID over another route,
/// it is reconciled to the same single delivery. A terminal input whose
/// answer is lost is written once and never resent by the router.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_write_whose_answer_is_lost_should_deliver_once() {
    let m = mesh().await;
    let (_project, agent) = chat_agent(&m.a).await;
    let envelope = m
        .hub
        .store
        .grant(
            pu_core::mesh::policy::Grant {
                from: m.b.member_id.clone(),
                to: m.a.member_id.clone(),
                ops: vec!["conversation_submit".into(), "input".into()],
                projects: None,
                expires_at: None,
            },
            crate::mesh::unix_now(),
        )
        .unwrap();
    m.a.engine.apply_mesh_policy(&envelope).await.unwrap();
    let submit = format!(
        "{}\n",
        serde_json::json!({"type": "conversation_submit", "agent_id": agent, "request_id": "r-once",
                           "text": "deliver me once", "follow_up": false})
    );
    // The hub lets the request through and swallows the receipt.
    let (through, arms, _) = proxy(m.hub_address).await;
    let session = via(&m.b, &m.a, through).await.unwrap();
    // The channel opens honestly; the hub swallows from the request on.
    let (lost, mut write) = session.open().await.unwrap();
    Arms::arm(&arms.blackhole);
    write.write_all(submit.as_bytes()).await.unwrap();
    write.flush().await.unwrap();
    let mut line = String::new();
    let n = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::BufReader::new(lost).read_line(&mut line),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(0);
    assert!(
        n == 0 || !line.contains("conversation_receipt"),
        "the receipt was swallowed: {line}"
    );
    // Resent with the same ID over an honest route: the same delivery.
    let honest = via(&m.b, &m.a, m.hub_address).await.unwrap();
    let read = send_line(&honest, &submit).await.unwrap();
    let mut receipt = String::new();
    tokio::io::BufReader::new(read)
        .read_line(&mut receipt)
        .await
        .unwrap();
    assert!(
        receipt.contains("conversation_receipt") && receipt.contains("r-once"),
        "{receipt}"
    );
    let Response::Conversation { snapshot, .. } =
        m.a.engine
            .handle_request(Request::ConversationGet {
                agent_id: agent.clone(),
                limit: None,
                before_item_id: None,
                queue_preview: true,
            })
            .await
    else {
        panic!()
    };
    let text = serde_json::to_string(&snapshot).unwrap();
    assert_eq!(text.matches("deliver me once").count(), 1, "one delivery");
    unharmed(&m.a).await;
}

/// Case 3: a recorded handshake replayed into a new splice opens no
/// session: no session from B appears on A beyond those already there,
/// compared by session ID.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_replayed_handshake_should_open_nothing() {
    let m = mesh().await;
    let (through, _, recorded) = proxy(m.hub_address).await;
    let session = via(&m.b, &m.a, through).await.unwrap();
    assert!(health(&session).await.is_some());
    let from_b = |m: &Mesh| -> std::collections::BTreeSet<u64> {
        m.a.engine
            .mesh_sessions()
            .list()
            .into_iter()
            .filter(|s| s.member_id == m.b.member_id)
            .map(|s| s.id)
            .collect()
    };
    let before = from_b(&m);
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
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after = from_b(&m);
    assert!(
        after.is_subset(&before),
        "a replay opened a session: {before:?} → {after:?}"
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
/// member is skipped for the real one; loopback, public, link-local and
/// off-port addresses are never dialled; at most 8 are taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_forged_presence_should_skip_or_never_dial_it() {
    let m = mesh().await;
    let c = MeshComputer::join(&m.hub, "charlie");
    let c_address = listen(&c).await;
    let (session, _) = dial_kind(
        &m.b.engine,
        &m.a.member_id,
        &Candidates {
            direct: vec![c_address, m.a_address],
            hub: vec![],
        },
        DialLimits::default(),
    )
    .await
    .expect("the real address wins after the forged one");
    assert_eq!(session.peer.member_id, m.a.member_id);
    // 7b: what a hostile hub's presence can make a member dial.
    let mut forged: Vec<String> = vec![
        "8.8.8.8:47950".into(),
        "169.254.1.1:47950".into(),
        "127.0.0.1:47950".into(),
        "[::1]:47950".into(),
        "10.0.0.99:6379".into(),
        "192.168.1.1:80".into(),
    ];
    forged.extend((1..=20).map(|i| format!("10.0.0.{i}:47950")));
    let dialable = crate::mesh::link::dialable(&forged, 47950);
    assert_eq!(dialable.len(), 8);
    assert!(
        dialable
            .iter()
            .all(|a| a.ip().to_string().starts_with("10.0.0.") && a.port() == 47950)
    );
}

/// Case 8: a hub offering an older, a tampered, or a newer policy that
/// drops a revocation gets each refused by C19; withholding leaves the
/// member on its own version, which `pu mesh status` shows.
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
            recovery_key: None,
            keep: Vec::new(),
            drop: Vec::new(),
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
    crate::mesh::link::member_handles(&m.a.engine, Control::Policy { envelope: old }).await;
    // Tampered: a newer version without a valid signature.
    let mut tampered = current.clone();
    tampered.policy["version"] = serde_json::json!(version.unwrap() + 5);
    crate::mesh::link::member_handles(&m.a.engine, Control::Policy { envelope: tampered }).await;
    // Newer and validly signed, but without the revocation.
    let mut forgiving = (*m.hub.engine.mesh_policy().unwrap())
        .clone()
        .next(crate::mesh::unix_now());
    forgiving.revoked.clear();
    let forgiving = m.hub.store.sign(&forgiving).unwrap();
    crate::mesh::link::member_handles(
        &m.a.engine,
        Control::Policy {
            envelope: forgiving,
        },
    )
    .await;
    assert_eq!(m.a.engine.mesh_policy_version(), version, "all refused");
    assert!(
        m.a.engine
            .mesh_policy()
            .unwrap()
            .revoked
            .iter()
            .any(|r| r.id.as_deref() == Some(m.b.member_id.as_str())),
        "the revocation stays"
    );
    // Withholding: the hub signs a newer policy and never hands it on (here,
    // straight into its store): A stays on its version, and says so.
    m.hub
        .store
        .grant(
            pu_core::mesh::policy::Grant {
                from: m.a.member_id.clone(),
                to: m.hub.member_id.clone(),
                ops: vec!["kill".into()],
                projects: None,
                expires_at: None,
            },
            crate::mesh::unix_now(),
        )
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let Response::MeshResult {
        mesh: Some(summary),
        ..
    } = m.a.engine.handle_request(Request::MeshStatus).await
    else {
        panic!()
    };
    assert_eq!(
        Some(summary.policy_version),
        version,
        "status shows the version A holds"
    );
}

/// `MeshStatus` says phones can connect to a computer with no open mesh
/// port while its link to the hub is up: the hub splices them through (C34).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_link_and_no_listener_should_report_devices_as_offered() {
    let m = mesh().await;
    assert!(m.b.engine.mesh_listening_addresses().is_empty());

    let access = m.b.engine.mesh_device_access();

    assert!(access.offered);
    assert_eq!(access.reason, None);
}

/// Case 9: a repeated splice. The hub can't reuse a dial-back (single
/// use), and a target asked twice for one splice dials back once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_repeated_splice_should_serve_it_once() {
    let m = mesh().await;
    assert!(m.a.engine.mesh_link().first_dial_back("s-1"));
    assert!(!m.a.engine.mesh_link().first_dial_back("s-1"));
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

/// How many `status` calls a p99 is taken over (MESH-ISSUE.33, .43): with
/// fewer than a hundred the "p99" is the slowest call, and one scheduler
/// stall on a shared CI runner fails it.
const STATUS_SAMPLES: usize = 200;
/// Samples per half-round of the flood test.
const ROUND: usize = 25;

/// `count` local `status` calls on `computer`, 5 ms apart, sorted.
async fn status_samples(computer: &MeshComputer, root: &str, count: usize) -> Vec<Duration> {
    let mut samples = Vec::new();
    for _ in 0..count {
        let started = tokio::time::Instant::now();
        let response = computer
            .engine
            .handle_request(Request::Status {
                project_root: root.to_string(),
                agent_id: None,
            })
            .await;
        samples.push(started.elapsed());
        assert!(
            matches!(response, Response::StatusReport { .. }),
            "{response:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    samples.sort();
    samples
}

fn p99(sorted: &[Duration]) -> Duration {
    sorted[(sorted.len() * 99).div_ceil(100) - 1]
}

/// The slowest few, for a failure message.
fn slowest(sorted: &[Duration]) -> &[Duration] {
    &sorted[sorted.len().saturating_sub(5)..]
}

/// Case 10: floods at the hub's front door stay bounded (C37): 'P'
/// connections that never finish their preamble hold front-door slots and
/// are capped with the ClientHello reads, the rest close at once with
/// nothing sent, and the hub's local status stays within C15.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_floods_at_the_front_door_should_stay_bounded() {
    let hub = MeshComputer::create();
    let project = tempfile::TempDir::new().unwrap();
    let root = project.path().to_string_lossy().to_string();
    hub.engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let slots = 16;
    let listener = Listener::start(
        hub.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits {
                sessions: slots,
                new_per_minute: 1000,
                ..Limits::default()
            },
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    hub.engine.set_mesh_listener_for_test(listener);
    let set = hub
        .engine
        .handle_request(Request::MeshHubSet {
            member: Some(hub.member_id.clone()),
            addresses: vec![address.to_string()],
        })
        .await;
    assert!(matches!(set, Response::MeshPolicyResult { .. }), "{set:?}");
    // Half the slots on unfinished preambles, half on unfinished hellos.
    let mut held = Vec::new();
    for i in 0..slots {
        let mut tcp = TcpStream::connect(address).await.unwrap();
        tcp.write_all(if i % 2 == 0 { b"P" } else { b"\x16\x03" })
            .await
            .unwrap();
        held.push(tcp);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Past the cap: closed at once with nothing sent.
    for _ in 0..8 {
        let mut extra = TcpStream::connect(address).await.unwrap();
        let _ = extra.write_all(b"P").await;
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(Duration::from_secs(1), extra.read(&mut buf))
            .await
            .expect("closed at once")
            .unwrap_or(0);
        assert_eq!(n, 0);
    }
    // Measured in rounds, a quiet half then a flooded half, so the machine's
    // own load (other tests, MESH-ISSUE.43) falls on both alike: every slot
    // still held, and new connections arriving all along the flooded halves,
    // each refused at the front door. A head-of-line stall in the accept
    // loop, a permit or blocking work on a worker would show here against
    // the quiet halves. The flood runs on until it has made 100 attempts.
    let mut baseline = Vec::new();
    let mut flooded = Vec::new();
    let mut refused = 0usize;
    while flooded.len() < STATUS_SAMPLES || refused <= 100 {
        baseline.extend(status_samples(&hub, &root, ROUND).await);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flood = {
            let stop = stop.clone();
            tokio::spawn(async move {
                let mut refused = 0usize;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Ok(mut extra) = TcpStream::connect(address).await {
                        let _ = extra.write_all(b"P").await;
                        refused += 1;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                refused
            })
        };
        // Let the flood start before measuring under it.
        tokio::time::sleep(Duration::from_millis(20)).await;
        flooded.extend(status_samples(&hub, &root, ROUND).await);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        refused += flood.await.unwrap();
    }
    baseline.sort();
    flooded.sort();
    eprintln!(
        "front-door flood: status p99 {:?} (slowest {:?}) vs {:?} quiet (slowest {:?}); {refused} refused",
        p99(&flooded),
        slowest(&flooded),
        p99(&baseline),
        slowest(&baseline)
    );
    assert!(refused > 100, "the flood went on: {refused} connections");
    assert!(
        p99(&flooded) <= p99(&baseline) + Duration::from_millis(50),
        "the hub's status p99 {:?} under the flood, {:?} before it (slowest {:?} and {:?})",
        p99(&flooded),
        p99(&baseline),
        slowest(&flooded),
        slowest(&baseline)
    );
    drop(held);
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
