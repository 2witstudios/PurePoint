//! C35, C36 (Rev 2.7): links to the hub between real engines on loopback.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{Request, Response};

use super::{BufReader, ClientConfig, Member, MuxClient, control_lines, mux};
use crate::mesh::edge::{Limits, ListenConfig, Listener};
use crate::test_helpers::MeshComputer;

pub(super) async fn listen(computer: &MeshComputer) -> SocketAddr {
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

/// Wait up to 5 s for `done`.
pub(super) async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `admin` names `hub` the hub at `address`, and every computer in
/// `members` gets the policy.
pub(super) async fn set_hub(
    admin: &MeshComputer,
    hub: &MeshComputer,
    address: SocketAddr,
    members: &[&MeshComputer],
) {
    let response = admin
        .engine
        .handle_request(Request::MeshHubSet {
            member: Some(hub.member_id.clone()),
            addresses: vec![address.to_string()],
        })
        .await;
    let Response::MeshPolicyResult { envelope, .. } = response else {
        panic!("{response:?}")
    };
    for member in members {
        member.engine.apply_mesh_policy(&envelope).await.unwrap();
    }
}

pub(super) fn start_link(computer: &MeshComputer) {
    tokio::spawn(crate::mesh::link::run(Arc::downgrade(&computer.engine)));
}

pub(super) fn version(computer: &MeshComputer) -> u64 {
    computer.engine.mesh_policy_version().unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_in_the_policy_should_link_report_presence_and_hand_on_policies() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let hub_address = listen(&hub).await;
    let a_address = listen(&a).await;
    set_hub(&hub, &hub, hub_address, &[&a]).await;
    start_link(&a);

    until("a links", || a.engine.mesh_link().linked().is_some()).await;
    assert!(hub.engine.mesh_hub_links().is_linked(&a.member_id));
    let status = a.engine.handle_request(Request::MeshStatus).await;
    let Response::MeshResult {
        hub: Some(state), ..
    } = status
    else {
        panic!("{status:?}")
    };
    assert!(state.linked && !state.is_hub && state.member_id == hub.member_id);

    // Presence: A's reported address reaches the hub and comes back to A;
    // the observed address is kept for display only.
    until("presence", || {
        a.engine.mesh_link().presence().iter().any(|entry| {
            entry.member_id == a.member_id && entry.addresses == [a_address.to_string()]
        })
    })
    .await;
    // Code review 5: the hub lists itself, online at its own addresses, so
    // it counts as a wake relay like any member.
    until("the hub in presence", || {
        a.engine.mesh_link().presence().iter().any(|entry| {
            entry.member_id == hub.member_id
                && entry.online
                && entry.addresses.contains(&hub_address.to_string())
        })
    })
    .await;
    let presence = a.engine.handle_request(Request::MeshPresence).await;
    let Response::MeshPresenceResult {
        hub: named,
        members,
    } = presence
    else {
        panic!("{presence:?}")
    };
    assert_eq!(named, hub.member_id);
    let mine = members.iter().find(|m| m.member_id == a.member_id).unwrap();
    assert!(
        mine.observed
            .as_deref()
            .is_some_and(|o| o.starts_with("127.0.0.1:"))
    );

    // A newer policy on the hub reaches A over the link.
    let granted = hub
        .engine
        .handle_request(Request::MeshGrant {
            grant: pu_core::mesh::policy::Grant {
                from: a.member_id.clone(),
                to: hub.member_id.clone(),
                ops: vec!["kill".into()],
                projects: None,
                expires_at: None,
            },
        })
        .await;
    assert!(
        matches!(granted, Response::MeshPolicyResult { .. }),
        "{granted:?}"
    );
    until("a has the grant", || version(&a) == version(&hub)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_newer_policy_on_a_member_should_reach_the_hub() {
    // The admin is a member, not the hub: its signed change goes up the
    // link, and the hub hands it on (ruling 11's path).
    let admin = MeshComputer::create();
    let hub = MeshComputer::join(&admin, "hub");
    let hub_address = listen(&hub).await;
    set_hub(&admin, &hub, hub_address, &[&hub]).await;
    start_link(&admin);
    until("admin links", || {
        admin.engine.mesh_link().linked().is_some()
    })
    .await;
    let granted = admin
        .engine
        .handle_request(Request::MeshGrant {
            grant: pu_core::mesh::policy::Grant {
                from: hub.member_id.clone(),
                to: admin.member_id.clone(),
                ops: vec!["kill".into()],
                projects: None,
                expires_at: None,
            },
        })
        .await;
    assert!(
        matches!(granted, Response::MeshPolicyResult { .. }),
        "{granted:?}"
    );
    until("the hub has it", || version(&hub) == version(&admin)).await;
}

/// Ruling 13, Q2 (and test 10: a refuser that exchanges nothing): B's
/// policy doesn't name it the hub, and A, which joined after B's policy,
/// is outside B's roster. B refuses A's certificate before any exchange
/// (MESH-ISSUE.23: no session for a certificate outside the roster), so it
/// never learns A's newer policy; A keeps retrying and never links.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_computer_that_is_not_the_hub_should_refuse_a_member_outside_its_roster() {
    let admin = MeshComputer::create();
    let not_hub = MeshComputer::join(&admin, "b");
    let address = listen(&not_hub).await;
    let a = MeshComputer::join(&admin, "alpha");
    // The policy names B the hub, but B holds an older one that doesn't,
    // and that doesn't list A.
    let response = admin
        .engine
        .handle_request(Request::MeshHubSet {
            member: Some(not_hub.member_id.clone()),
            addresses: vec![address.to_string()],
        })
        .await;
    let Response::MeshPolicyResult { envelope, .. } = response else {
        panic!("{response:?}")
    };
    a.engine.apply_mesh_policy(&envelope).await.unwrap();
    let before = version(&not_hub);
    start_link(&a);
    let path = pu_core::mesh::store::mesh_dir(&not_hub.home).join("audit.log");
    let refused = format!("peer={} ", a.member_id);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let text = loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let refusals = text
            .lines()
            .filter(|l| l.contains(&refused) && l.contains("outcome=error:PEER_IDENTITY"))
            .count();
        if refusals >= 2 || tokio::time::Instant::now() >= deadline {
            break text;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        text.lines()
            .filter(|l| l.contains(&refused) && l.contains("outcome=error:PEER_IDENTITY"))
            .count()
            >= 2,
        "refused with no exchange, and retried: {text}"
    );
    assert_eq!(version(&not_hub), before, "B learned nothing");
    assert!(!not_hub.engine.is_mesh_hub());
    assert!(a.engine.mesh_link().linked().is_none());
    assert!(!not_hub.engine.mesh_hub_links().is_linked(&a.member_id));
    let presence = a.engine.handle_request(Request::MeshPresence).await;
    assert!(
        matches!(&presence, Response::Error { code, .. } if code == crate::engine_state::codes::HUB_UNREACHABLE),
        "{presence:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_revoked_member_should_close_its_link() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&a]).await;
    start_link(&a);
    until("a links", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
    })
    .await;
    let revoked = hub
        .engine
        .handle_request(Request::MeshRevoke {
            member: a.member_id.clone(),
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
    until("the link closes", || {
        !hub.engine.mesh_hub_links().is_linked(&a.member_id)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !hub.engine.mesh_hub_links().is_linked(&a.member_id),
        "no relink"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_hub_off_should_close_links_after_handing_on_the_policy() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&a]).await;
    start_link(&a);
    until("a links", || a.engine.mesh_link().linked().is_some()).await;
    // The handover watch runs in start_mesh_link; start it for the hub.
    hub.engine.start_mesh_edge();
    let off = hub
        .engine
        .handle_request(Request::MeshHubSet {
            member: None,
            addresses: vec![],
        })
        .await;
    assert!(matches!(off, Response::MeshPolicyResult { .. }), "{off:?}");
    until("a has the policy", || version(&a) == version(&hub)).await;
    until("a's link ends", || a.engine.mesh_link().linked().is_none()).await;
    assert!(a.engine.mesh_policy().unwrap().hub.is_none());
}

/// Relays to `to`. What it answers arrives `late`.
async fn slow_answers(to: SocketAddr, late: Duration) -> SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((near, _)) = listener.accept().await {
            let far = tokio::net::TcpStream::connect(to).await.unwrap();
            let (mut near_read, mut near_write) = near.into_split();
            let (mut far_read, mut far_write) = far.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut near_read, &mut far_write).await });
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(async move {
                let mut answer = vec![0u8; 64 * 1024];
                while let Ok(read @ 1..) = far_read.read(&mut answer).await {
                    let due = tokio::time::Instant::now() + late;
                    if tx.send((due, answer[..read].to_vec())).is_err() {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                while let Some((due, answer)) = rx.recv().await {
                    tokio::time::sleep_until(due).await;
                    if near_write.write_all(&answer).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    address
}

/// X and the hub H, both admins, at the moment when H has X's link and X is
/// still linking: to the hub a member is linked before the member knows it.
async fn still_linking() -> (MeshComputer, MeshComputer) {
    let x = MeshComputer::create();
    let hub = MeshComputer::join(&x, "hotel");
    let hub_address = slow_answers(listen(&hub).await, Duration::from_millis(600)).await;
    set_hub(&x, &hub, hub_address, &[&hub]).await;
    let both_admins = hub.recover(&x);
    hub.engine.invalidate_mesh_edge();
    x.engine.apply_mesh_policy(&both_admins).await.unwrap();
    start_link(&x);
    until("the hub has the link", || {
        hub.engine.mesh_hub_links().is_linked(&x.member_id)
    })
    .await;
    (x, hub)
}

async fn end_the_hub(x: &MeshComputer) {
    assert!(
        x.engine.mesh_link().linked().is_none(),
        "X is still linking"
    );
    let off = x
        .engine
        .handle_request(Request::MeshHubSet {
            member: None,
            addresses: vec![],
        })
        .await;
    assert!(matches!(off, Response::MeshPolicyResult { .. }), "{off:?}");
}

/// MESH-ISSUE.131: a member that ends the hub while still linking to it is the
/// only one who can tell it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_ended_by_a_member_still_linking_should_tell_the_hub() {
    let (x, hub) = still_linking().await;
    end_the_hub(&x).await;
    until("the hub has the policy", || version(&hub) == version(&x)).await;
}

/// The hub's admin signed at the same time: X hears of that from the hub's
/// answer, and each notes the conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_ended_while_its_admin_signs_too_should_note_the_conflict_on_both() {
    let (x, hub) = still_linking().await;
    hub.store
        .rename(&hub.member_id, "harbour", crate::mesh::unix_now())
        .unwrap();
    hub.engine.invalidate_mesh_edge();
    end_the_hub(&x).await;
    assert!(
        x.engine
            .mesh_standing()
            .forks_from(&hub.engine.mesh_standing())
    );
    for (one, other) in [(&hub, &x), (&x, &hub)] {
        until("each notes the other's policy", || {
            one.engine
                .is_noted_conflict(&other.engine.mesh_standing().digest)
        })
        .await;
    }
}

#[test]
fn given_backoff_attempts_should_follow_mach_016_with_equal_jitter() {
    for (attempt, step) in [
        (0, 1000),
        (1, 2000),
        (2, 4000),
        (3, 8000),
        (4, 15000),
        (9, 15000),
    ] {
        for _ in 0..50 {
            let wait = crate::mesh::link::backoff(attempt).as_millis() as u64;
            assert!((step / 2..=step).contains(&wait), "{attempt}: {wait}");
        }
    }
}

#[test]
fn given_reported_addresses_should_dial_only_lanp_ones_on_the_mesh_port() {
    let reported = [
        "192.168.1.5:47950",
        "8.8.8.8:47950",
        "169.254.1.1:47950",
        "[fd00::1]:47950",
        "not-an-address",
        "0.0.0.0:47950",
        "127.0.0.1:47950",
        "[::1]:47950",
        "192.168.1.6:6379",
    ]
    .map(str::to_string);
    let dialable = crate::mesh::link::dialable(&reported, 47950);
    assert_eq!(
        dialable,
        [
            "192.168.1.5:47950".parse::<SocketAddr>().unwrap(),
            "[fd00::1]:47950".parse().unwrap()
        ]
    );
    // An ephemeral mesh port (tests) takes any port, still never loopback.
    assert_eq!(crate::mesh::link::dialable(&reported, 0).len(), 3);
}

/// C34: B reaches A only through the hub H: the session is spliced by
/// server name, end to end between B and A, marked `hub` on A and audited
/// with the hub.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_session_through_the_hub_should_splice_it_end_to_end() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    listen(&a).await;
    set_hub(&hub, &hub, hub_address, &[&a, &b]).await;
    start_link(&a);
    until("a links", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
    })
    .await;

    // B dials A at the hub's address: only the hub route exists.
    let session = crate::mesh::route::dial(
        &b.engine,
        &a.member_id,
        &[hub_address],
        crate::mesh::route::DialLimits::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        session.peer.member_id, a.member_id,
        "A answered, end to end"
    );
    let (read, mut write) = session.open().await.unwrap();
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    write.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    let mut line = String::new();
    tokio::io::BufReader::new(read)
        .read_line(&mut line)
        .await
        .unwrap();
    assert!(line.contains("health_report"), "{line}");

    let sessions = a.engine.mesh_sessions().list();
    let spliced = sessions
        .iter()
        .find(|s| s.member_id == b.member_id)
        .expect("B's session on A");
    assert_eq!(spliced.route, crate::mesh::sessions::RouteKind::Hub);
    assert_eq!(hub.engine.mesh_splices().live(), 1);
    let read_audit = || std::fs::read_to_string(a.home.join("mesh/audit.log")).unwrap_or_default();
    let via = format!("via_hub={}", hub.member_id);
    until("the audit names the hub", || read_audit().contains(&via)).await;
}

/// C34: a name the hub can't route (not linked, not a member, the hub's
/// own name over the splice path) closes with nothing sent, as
/// PEER_UNREACHABLE at the client; and a dial-back nobody asked for is
/// closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_unroutable_name_or_an_unasked_dial_back_should_close_with_nothing_sent() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&a, &b]).await;
    // A is not linked.
    let refused = crate::mesh::route::dial(
        &b.engine,
        &a.member_id,
        &[hub_address],
        crate::mesh::route::DialLimits::default(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(
        refused.code,
        crate::engine_state::codes::PEER_UNREACHABLE,
        "{refused}"
    );
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stray = tokio::net::TcpStream::connect(hub_address).await.unwrap();
    stray
        .write_all(b"PUSPLICE 1 00000000000000000000000000000000 m-x 00\n")
        .await
        .unwrap();
    let mut buf = [0u8; 16];
    let n = tokio::time::timeout(Duration::from_secs(5), stray.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0, "closed with nothing sent");
}

/// Ruling 7: a dial-back counts under the target's C25 caps. With A full,
/// it is refused there, and the client is closed with nothing sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_target_at_its_session_cap_should_refuse_the_dial_back() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    let full = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits {
                sessions: 0,
                ..Limits::default()
            },
            rescan: Duration::from_secs(10),
        },
        None,
    );
    full.bound().await;
    a.engine.set_mesh_listener_for_test(full);
    set_hub(&hub, &hub, hub_address, &[&a, &b]).await;
    start_link(&a);
    until("a links", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
    })
    .await;
    let started = tokio::time::Instant::now();
    let refused = crate::mesh::route::dial(
        &b.engine,
        &a.member_id,
        &[hub_address],
        crate::mesh::route::DialLimits::default(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(
        refused.code,
        crate::engine_state::codes::PEER_UNREACHABLE,
        "{refused}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "refused, not waited out"
    );
    let read_audit = || std::fs::read_to_string(a.home.join("mesh/audit.log")).unwrap_or_default();
    until("A audits the refusal", || {
        read_audit().contains("PEER_BUSY")
    })
    .await;
}

/// Three computers: H the hub, A and B linked to it; A listens.
async fn hub_mesh() -> (
    MeshComputer,
    MeshComputer,
    MeshComputer,
    SocketAddr,
    SocketAddr,
) {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    let a_address = listen(&a).await;
    set_hub(&hub, &hub, hub_address, &[&a, &b]).await;
    start_link(&a);
    start_link(&b);
    // Both ends: the hub registers a link before the member marks it up.
    until("both link", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
            && hub.engine.mesh_hub_links().is_linked(&b.member_id)
            && a.engine.mesh_link().linked().is_some()
            && b.engine.mesh_link().linked().is_some()
    })
    .await;
    (hub, a, b, hub_address, a_address)
}

/// A TCP listener that accepts and never answers: a direct candidate that
/// hangs until the handshake deadline.
async fn black_hole() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            held.push(tcp);
        }
    });
    address
}

/// C38: with only the hub route, the router reaches A through it and
/// marks the session `hub`; a hung direct candidate costs only the hub
/// delay (750 ms), not its 5 s deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hung_direct_candidate_should_win_on_the_hub_route_after_its_delay() {
    let (_hub, a, b, hub_address, _) = hub_mesh().await;
    let candidates = crate::mesh::route::Candidates {
        direct: vec![black_hole().await],
        hub: vec![hub_address],
    };
    let started = tokio::time::Instant::now();
    let route = b
        .engine
        .mesh_routes()
        .route(
            &b.engine,
            &a.member_id,
            candidates,
            crate::mesh::route::DialLimits::default(),
        )
        .await
        .unwrap();
    let took = started.elapsed();
    assert_eq!(route.kind, crate::mesh::sessions::RouteKind::Hub);
    assert!(
        took >= Duration::from_millis(700) && took < Duration::from_secs(3),
        "{took:?}"
    );
    let status = b.engine.handle_request(Request::MeshStatus).await;
    let Response::MeshResult {
        sessions: Some(sessions),
        ..
    } = status
    else {
        panic!("{status:?}")
    };
    assert_eq!(sessions[0].route.as_deref(), Some("hub"), "{sessions:?}");
}

/// C36/C38, ruling b: A reports a loopback address (it listens on
/// loopback here); a member never dials a reported loopback address, so B
/// reaches A through the hub.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "MESH-ISSUE.79: B never saw A's reported address within 5 s on a loaded Linux runner"]
async fn given_a_reported_loopback_address_should_never_dial_it() {
    let (_hub, a, b, _, _) = hub_mesh().await;
    until("B sees A's address", || {
        b.engine
            .mesh_link()
            .presence()
            .iter()
            .any(|entry| entry.member_id == a.member_id && !entry.addresses.is_empty())
    })
    .await;
    let candidates = b.engine.mesh_candidates(&a.member_id).await;
    assert!(candidates.direct.is_empty(), "{candidates:?}");
    assert!(!candidates.hub.is_empty());
    let route = b.engine.mesh_route(&a.member_id).await.unwrap();
    assert_eq!(route.kind, crate::mesh::sessions::RouteKind::Hub);
}

/// C38: a session on the hub route is replaced by a direct one when a
/// direct candidate answers later; the hub session is left to idle out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_route_should_upgrade_to_direct_when_one_answers() {
    let (_hub, a, b, hub_address, a_address) = hub_mesh().await;
    let limits = crate::mesh::route::DialLimits {
        upgrade_every: Duration::ZERO,
        ..Default::default()
    };
    let routes = b.engine.mesh_routes();
    let first = routes
        .route(
            &b.engine,
            &a.member_id,
            crate::mesh::route::Candidates {
                direct: vec![],
                hub: vec![hub_address],
            },
            limits,
        )
        .await
        .unwrap();
    assert_eq!(first.kind, crate::mesh::sessions::RouteKind::Hub);
    let with_direct = crate::mesh::route::Candidates {
        direct: vec![a_address],
        hub: vec![hub_address],
    };
    let again = routes
        .route(&b.engine, &a.member_id, with_direct.clone(), limits)
        .await
        .unwrap();
    assert!(
        Arc::ptr_eq(&again, &first),
        "the open hub route serves this request"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let now = routes
            .route(&b.engine, &a.member_id, with_direct.clone(), limits)
            .await
            .unwrap();
        if now.kind == crate::mesh::sessions::RouteKind::Direct {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "never upgraded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// C38: a status stream opened on the hub route outlives that route's
/// replacement. It still delivers the next change, a worktree removed, and
/// the reaper leaves its session open for longer than an idle one's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_status_stream_on_a_replaced_hub_route_should_still_deliver_the_next_change() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let (_hub, a, b, hub_address, a_address) = hub_mesh().await;
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let root = root.to_string_lossy().into_owned();
    let init = Request::Init {
        project_root: root.clone(),
    };
    a.engine.handle_request(init.clone()).await;
    let mut manifest = pu_core::types::Manifest::new(root.clone());
    let worktree = serde_json::from_value(serde_json::json!({
        "id": "wt-1",
        "name": "one",
        "path": project.path().join("wt-1"),
        "branch": "pu/one",
        "baseBranch": "main",
        "status": "active",
        "agents": {},
        "createdAt": "2026-01-01T00:00:00Z",
    }))
    .unwrap();
    manifest.worktrees.insert("wt-1".into(), worktree);
    pu_core::manifest::write_manifest(project.path(), &manifest).unwrap();

    let idle = Duration::from_millis(200);
    let limits = crate::mesh::route::DialLimits {
        upgrade_every: Duration::ZERO,
        idle,
        ..Default::default()
    };
    let routes = b.engine.mesh_routes();
    let through_hub = crate::mesh::route::Candidates {
        direct: vec![],
        hub: vec![hub_address],
    };
    let first = routes
        .route(&b.engine, &a.member_id, through_hub, limits)
        .await
        .unwrap();
    assert_eq!(first.kind, crate::mesh::sessions::RouteKind::Hub);
    let (read, mut write, _in_use) = first.open().await.unwrap();
    // Only the stream holds the old route now, as in the relay.
    drop(first);
    let mut request = serde_json::to_vec(&Request::SubscribeStatus {
        project_root: root.clone(),
    })
    .unwrap();
    request.push(b'\n');
    write.write_all(&request).await.unwrap();
    let mut lines = tokio::io::BufReader::new(read).lines();
    let mut next = async || {
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("a line within 5 s")
            .unwrap()
            .expect("the stream is open");
        serde_json::from_str::<Response>(&line).unwrap()
    };
    let subscribed = next().await;
    assert!(
        matches!(subscribed, Response::StatusSubscribed),
        "{subscribed:?}"
    );
    let Response::StatusEvent { worktrees, .. } = next().await else {
        panic!("the first status")
    };
    assert_eq!(worktrees.len(), 1);

    let with_direct = crate::mesh::route::Candidates {
        direct: vec![a_address],
        hub: vec![hub_address],
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while routes
        .route(&b.engine, &a.member_id, with_direct.clone(), limits)
        .await
        .unwrap()
        .kind
        != crate::mesh::sessions::RouteKind::Direct
    {
        assert!(tokio::time::Instant::now() < deadline, "never upgraded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(idle * 3).await;

    pu_core::manifest::update_manifest(project.path(), |mut m| {
        m.worktrees.clear();
        m
    })
    .unwrap();
    // Init pushes the project's status to its subscribers.
    a.engine.handle_request(init).await;
    loop {
        match next().await {
            Response::StatusEvent { worktrees, .. } if worktrees.is_empty() => break,
            Response::StatusEvent { .. } => {}
            other => panic!("{other:?}"),
        }
    }
}

/// C34/C35: a member with no listener (reached only through the hub)
/// still answers dial-backs, and the hub itself reaches it through its own
/// front door.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_member_with_no_listener_should_be_reached_through_the_hub_even_by_the_hub() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&a, &b]).await;
    start_link(&a);
    until("a links", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
    })
    .await;
    for caller in [&b, &hub] {
        let route = caller.engine.mesh_route(&a.member_id).await.unwrap();
        assert_eq!(route.kind, crate::mesh::sessions::RouteKind::Hub);
        assert_eq!(route.session.peer.member_id, a.member_id);
    }
}

/// An admin X that isn't the hub, H the hub, A able to listen, B a member;
/// all but H linked to H.
async fn admin_mesh() -> (
    MeshComputer,
    MeshComputer,
    MeshComputer,
    MeshComputer,
    SocketAddr,
) {
    let x = MeshComputer::create();
    let hub = MeshComputer::join(&x, "hotel");
    let a = MeshComputer::join(&x, "alpha");
    let b = MeshComputer::join(&x, "bravo");
    let hub_address = listen(&hub).await;
    let a_address = listen(&a).await;
    set_hub(&x, &hub, hub_address, &[&hub, &a, &b]).await;
    for member in [&x, &a, &b] {
        start_link(member);
    }
    hub.engine.start_mesh_edge();
    // Both ends: the hub registers a link before the member marks it up.
    until("all link", || {
        [&x, &a, &b].iter().all(|m| {
            hub.engine.mesh_hub_links().is_linked(&m.member_id)
                && m.engine.mesh_link().linked().is_some()
        })
    })
    .await;
    (x, hub, a, b, a_address)
}

/// Ruling a: an admin that isn't the hub moves the hub: the new policy
/// goes up its link before the link closes, H hands it on and stops, and
/// every member links to the new hub. Then X turns the hub off the same
/// way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_non_hub_admin_moving_or_ending_the_hub_should_reach_everyone() {
    let (x, hub, a, b, a_address) = admin_mesh().await;
    a.engine.start_mesh_edge();
    let moved = x
        .engine
        .handle_request(Request::MeshHubSet {
            member: Some(a.member_id.clone()),
            addresses: vec![a_address.to_string()],
        })
        .await;
    assert!(
        matches!(moved, Response::MeshPolicyResult { .. }),
        "{moved:?}"
    );
    until("H has the move", || version(&hub) == version(&x)).await;
    until("B has the move", || version(&b) == version(&x)).await;
    until("B links to A", || {
        a.engine.mesh_hub_links().is_linked(&b.member_id)
    })
    .await;
    until("H links to A", || {
        a.engine.mesh_hub_links().is_linked(&hub.member_id)
    })
    .await;
    // X too: hub off goes up X's link to A, so X must have one.
    until("X links to A", || {
        a.engine.mesh_hub_links().is_linked(&x.member_id)
    })
    .await;
    assert!(!hub.engine.is_mesh_hub());
    // Hub off, from X again: it goes up X's link to A and on to everyone.
    let off = x
        .engine
        .handle_request(Request::MeshHubSet {
            member: None,
            addresses: vec![],
        })
        .await;
    assert!(matches!(off, Response::MeshPolicyResult { .. }), "{off:?}");
    until("everyone has it", || {
        [&hub, &a, &b].iter().all(|m| version(m) == version(&x))
    })
    .await;
    until("links end", || b.engine.mesh_link().linked().is_none()).await;
    assert!(a.engine.mesh_policy().unwrap().hub.is_none());
}

/// With a hub and no link to it, a hub change is still signed and applied:
/// it spreads over the machines' own sessions (V9).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_no_link_to_the_hub_should_still_change_it() {
    let x = MeshComputer::create();
    let hub = MeshComputer::join(&x, "hotel");
    let hub_address = listen(&hub).await;
    set_hub(&x, &hub, hub_address, &[]).await;
    let off = x
        .engine
        .handle_request(Request::MeshHubSet {
            member: None,
            addresses: vec![],
        })
        .await;
    assert!(matches!(off, Response::MeshPolicyResult { .. }), "{off:?}");
    assert!(x.engine.mesh_policy().unwrap().hub.is_none());
}

/// V9: over a real hub link, the side whose policy conflicts at a lower
/// version sends it even though it noted the conflict before the link
/// opened, whether it is the hub or the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_conflict_noted_before_the_link_should_still_tell_the_higher_side() {
    for low_is_hub in [true, false] {
        let low = MeshComputer::create();
        let high = MeshComputer::join(&low, "high");
        let x = MeshComputer::join(&low, "x");
        let (hub, member) = if low_is_hub {
            (&low, &high)
        } else {
            (&high, &low)
        };
        let address = listen(hub).await;
        set_hub(&low, hub, address, &[&high]).await;
        let both_admins = high.recover(&low);
        high.engine.invalidate_mesh_edge();
        low.engine.apply_mesh_policy(&both_admins).await.unwrap();

        let revoked = low
            .engine
            .handle_request(Request::MeshRevoke {
                member: x.member_id.clone(),
                reason: Some("lost".into()),
                recovery_key: None,
                keep: Vec::new(),
                drop: Vec::new(),
            })
            .await;
        assert!(
            matches!(revoked, Response::MeshPolicyResult { .. }),
            "{revoked:?}"
        );
        for name in ["one", "two"] {
            let renamed = high
                .engine
                .handle_request(Request::MeshRename {
                    member: high.member_id.clone(),
                    name: name.into(),
                })
                .await;
            assert!(
                matches!(renamed, Response::MeshPolicyResult { .. }),
                "{renamed:?}"
            );
        }
        assert!(version(&high) > version(&low));
        let rival = high.engine.mesh_envelope().unwrap();
        assert_eq!(
            low.engine.learn_mesh_policy(&rival).await,
            crate::mesh::spread::Learned::Conflict
        );
        let refuses_x = || {
            let policy = high.engine.mesh_policy().unwrap();
            policy.is_revoked(&x.member_id, "-")
        };
        assert!(!refuses_x());

        start_link(member);
        until("the higher side refuses the revoked machine", refuses_x).await;
    }
}

/// C40 step 7, with real splices: 32 sessions spliced through the hub at
/// once, and the hub's local status p99 within C15's 50 ms meanwhile.
/// How many `status` calls the C15 p99 is taken over: with fewer than a
/// hundred, the "p99" is the slowest call.
const STATUS_SAMPLES: usize = 200;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_32_concurrent_splices_should_keep_the_hubs_status_within_c15() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    // Every splice here comes from one loopback source: room for 32 at the
    // hub's front door and on A (the per-source limits are C25's and C37's
    // own tests).
    let roomy = Limits {
        sessions: 128,
        member_sessions: 64,
        new_per_minute: 1000,
        ..Limits::default()
    };
    let hub_listener = Listener::start(
        hub.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: roomy,
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let hub_address = hub_listener.bound().await[0];
    hub.engine.set_mesh_listener_for_test(hub_listener);
    let a_listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: roomy,
            rescan: Duration::from_secs(10),
        },
        None,
    );
    a_listener.bound().await;
    a.engine.set_mesh_listener_for_test(a_listener);
    hub.engine
        .mesh_splices()
        .set_limits(crate::mesh::hub::splice::SpliceLimits {
            splices: 64,
            per_target: 64,
            per_source: 64,
            pending: 64,
            ..Default::default()
        });
    set_hub(&hub, &hub, hub_address, &[&a, &b]).await;
    start_link(&a);
    until("a links", || {
        hub.engine.mesh_hub_links().is_linked(&a.member_id)
    })
    .await;
    let project = tempfile::TempDir::new().unwrap();
    let root = project.path().to_string_lossy().to_string();
    hub.engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let dials = (0..32).map(|_| {
        let (engine, member) = (b.engine.clone(), a.member_id.clone());
        async move {
            crate::mesh::route::dial_kind(
                &engine,
                &member,
                &crate::mesh::route::Candidates {
                    direct: vec![],
                    hub: vec![hub_address],
                },
                crate::mesh::route::DialLimits::default(),
            )
            .await
        }
    });
    let sessions: Vec<_> = futures_util::future::join_all(dials)
        .await
        .into_iter()
        .map(|dialled| dialled.unwrap().0)
        .collect();
    assert!(
        hub.engine.mesh_splices().live() >= 32,
        "{} live",
        hub.engine.mesh_splices().live()
    );
    // A real p99 (MESH-ISSUE.52, as .33 and .43 did): over 30 calls the
    // "p99" was the slowest one, and one stalled call on a shared Windows
    // runner failed it (266.8 ms, against 0.5-4.5 ms in every other run).
    let mut samples = Vec::new();
    for _ in 0..STATUS_SAMPLES {
        let started = tokio::time::Instant::now();
        let response = hub
            .engine
            .handle_request(Request::Status {
                project_root: root.clone(),
                agent_id: None,
            })
            .await;
        samples.push(started.elapsed());
        assert!(
            matches!(response, Response::StatusReport { .. }),
            "{response:?}"
        );
        assert!(hub.engine.mesh_splices().live() >= 32);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    samples.sort();
    let p99 = samples[(samples.len() * 99).div_ceil(100) - 1];
    let slowest = &samples[samples.len() - 5..];
    assert!(
        p99 <= Duration::from_millis(50),
        "the hub's status p99 with 32 splices: {p99:?} (slowest {slowest:?})"
    );
    // A stall may miss the p99; a hang may not.
    let max = samples[samples.len() - 1];
    assert!(
        max <= Duration::from_secs(1),
        "the hub's slowest status with 32 splices: {max:?}"
    );
    drop(sessions);
}

/// MESH-ISSUE.40: a call over a live hub route resolves nothing until its
/// next try at a direct route is due.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_live_hub_route_should_resolve_no_candidates_per_call() {
    let (_hub, a, b, _, _) = hub_mesh().await;
    let first = b.engine.mesh_route(&a.member_id).await.unwrap();
    assert_eq!(first.kind, crate::mesh::sessions::RouteKind::Hub);
    let resolved = b
        .engine
        .mesh_resolutions
        .load(std::sync::atomic::Ordering::Relaxed);
    for _ in 0..5 {
        let again = b.engine.mesh_route(&a.member_id).await.unwrap();
        assert!(Arc::ptr_eq(&again, &first));
    }
    assert_eq!(
        b.engine
            .mesh_resolutions
            .load(std::sync::atomic::Ordering::Relaxed),
        resolved,
        "no candidate resolved for a call over the live hub route"
    );
}

/// MESH-ISSUE.40: the race's winner is chosen after the hello. A candidate
/// that completes TLS as the expected member and then never says hello
/// doesn't win; a later candidate that completes both does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_candidate_stalling_its_hello_should_lose_to_one_that_completes() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    a.learn(&hub).await;
    let a_address = listen(&a).await;
    // A's own credentials behind a server that finishes TLS and goes quiet.
    let identity = a.engine.mesh_identity().unwrap();
    let config = crate::mesh::edge::server_config(
        &identity.trust,
        &identity.me,
        crate::mesh::edge::system_clock(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mute_address = mute.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = mute.accept().await {
            if let Ok(tls) = acceptor.accept(tcp).await {
                held.push(tls);
            }
        }
    });
    let started = tokio::time::Instant::now();
    let (session, _) = crate::mesh::route::dial_kind(
        &b.engine,
        &a.member_id,
        &crate::mesh::route::Candidates {
            direct: vec![mute_address, a_address],
            hub: vec![],
        },
        crate::mesh::route::DialLimits::default(),
    )
    .await
    .expect("the candidate that says hello wins");
    assert_eq!(session.peer.member_id, a.member_id);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "not after the mute one's hello deadline: {:?}",
        started.elapsed()
    );
    let (read, mut write) = session.open().await.unwrap();
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    write.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    let mut line = String::new();
    tokio::io::BufReader::new(read)
        .read_line(&mut line)
        .await
        .unwrap();
    assert!(line.contains("health_report"), "{line}");
}

/// MESH-ISSUE.47: a link refused just after the hub moved retries within
/// a quarter-second, without growing the backoff; past the window, or with
/// no move, it backs off as MACH-016 says.
#[test]
fn given_a_recent_hub_move_should_retry_a_refused_link_at_once() {
    use super::{MOVE_WINDOW, after_failure};
    for attempt in [0, 3, 9] {
        let (wait, next) = after_failure(attempt, Some(Duration::from_secs(1)));
        assert!(
            wait >= Duration::from_millis(125) && wait <= Duration::from_millis(250),
            "{wait:?}"
        );
        assert_eq!(next, attempt, "a quick retry does not grow the backoff");
    }
    let (wait, next) = after_failure(3, Some(MOVE_WINDOW));
    assert!(wait >= Duration::from_secs(4), "{wait:?}");
    assert_eq!(next, 4);
    let (wait, next) = after_failure(0, None);
    assert!(wait >= Duration::from_millis(500), "{wait:?}");
    assert_eq!(next, 1);
}

/// #578 code review 5 (MESH-ISSUE.65): a member holding a device join
/// announces it once its link to the hub has stood [`super::ANNOUNCE_AFTER`],
/// not in the link's first exchange (a former hub's refusal budget).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_held_join_should_announce_it_only_after_the_link_has_stood() {
    use pu_core::identity::MachineIdentity as _;

    let hub = MeshComputer::create();
    let b = MeshComputer::join(&hub, "bravo");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&b]).await;
    // B holds a device's join, as pu-enroll/1 would leave it.
    let key = crate::test_helpers::TestKey::generate();
    let now = crate::mesh::unix_now();
    let request = pu_core::mesh::join::MeshJoinRequest::new(
        pu_core::mesh::root::MemberKind::Device,
        "phone",
        key.public_key_spki(),
        now,
    )
    .unwrap()
    .sign(|bytes| key.sign(bytes))
    .unwrap();
    let canonical = String::from_utf8(
        pu_core::mesh::jcs::canonicalize(&serde_json::to_value(&request).unwrap()).unwrap(),
    )
    .unwrap();
    let entry = pu_core::mesh::store::PendingJoin::new(canonical, &request, &b.member_id, now);
    b.store.pending_add(&entry, now).unwrap().unwrap();
    let member = request.request.member_id.clone();
    let heard = || {
        hub.engine
            .mesh_enrolment()
            .announced(crate::mesh::unix_now())
            .iter()
            .any(|p| p.member_id == member && p.via == b.member_id)
    };

    start_link(&b);
    until("b links", || b.engine.mesh_link().linked().is_some()).await;
    let linked = tokio::time::Instant::now();
    // Nothing reaches the hub while the link is new.
    while linked.elapsed() < super::ANNOUNCE_AFTER - Duration::from_millis(300) {
        assert!(!heard(), "announced {:?} after the link", linked.elapsed());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Then it does.
    until("the hub hears of the join", heard).await;
    assert!(linked.elapsed() >= super::ANNOUNCE_AFTER - Duration::from_millis(300));
}

/// C51: a member's wake targets reach the hub on its presence update; the
/// hub keeps only valid private ones, records them, and hands them out in
/// presence, so another computer can wake the member once it sleeps.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_wake_targets_on_a_presence_update_should_keep_only_valid_ones() {
    use pu_core::mesh::wake::WakeTarget;
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&a]).await;
    let identity = a.engine.mesh_identity().unwrap();
    let mut opened = super::open(&a.engine, &identity, &hub.member_id, hub_address)
        .await
        .unwrap();
    let target = |mac: &str, network: &str| WakeTarget {
        mac: mac.into(),
        network: network.into(),
    };
    let valid = target("AA:BB:CC:00:11:22", "192.168.1.20/24");
    let update = super::Control::PresenceUpdate {
        addresses: Vec::new(),
        wake: vec![
            valid.clone(),
            target("aa:bb:cc:00:11:23", "8.8.8.8/24"),
            target("ff:ff:ff:ff:ff:ff", "10.0.0.2/8"),
            target("aa:bb:cc:00:11:24", "127.0.0.1/8"),
        ],
    };
    crate::mesh::peer::write_json(&mut opened.write, &update)
        .await
        .unwrap();
    until("the hub records A's wake target and hands it out", || {
        hub.engine.mesh_wake().get(&a.member_id).is_some()
            && hub
                .engine
                .mesh_hub_links()
                .presence()
                .iter()
                .any(|entry| entry.member_id == a.member_id && !entry.wake.is_empty())
    })
    .await;
    let kept = hub.engine.mesh_wake().get(&a.member_id).unwrap().targets;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].network, valid.network);
    assert!(kept[0].mac.eq_ignore_ascii_case(&valid.mac));
    let presence = hub.engine.mesh_hub_links().presence();
    let entry = presence
        .iter()
        .find(|entry| entry.member_id == a.member_id)
        .unwrap();
    assert_eq!(entry.wake, kept);
}

/// MESH-ISSUE.23 review 2: a new admin epoch starts again at version 1,
/// below the hub's version, and still spreads: every exchange ranks by
/// (admin_epoch, version). A recovery-key change made while the hub says it
/// holds something newer is refused until this computer has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_new_admin_epoch_below_the_hubs_version_should_still_reach_the_hub() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let hub_address = listen(&hub).await;
    set_hub(&hub, &hub, hub_address, &[&a]).await;
    start_link(&a);
    until("a links", || a.engine.mesh_link().linked().is_some()).await;
    for op in ["kill", "spawn", "input"] {
        let granted = hub
            .engine
            .handle_request(Request::MeshGrant {
                grant: pu_core::mesh::policy::Grant {
                    from: a.member_id.clone(),
                    to: hub.member_id.clone(),
                    ops: vec![op.into()],
                    projects: None,
                    expires_at: None,
                },
            })
            .await;
        assert!(
            matches!(granted, Response::MeshPolicyResult { .. }),
            "{granted:?}"
        );
    }
    until("a has the grants", || {
        a.engine.mesh_policy_rank() == hub.engine.mesh_policy_rank()
    })
    .await;
    assert!(version(&hub) > 1);

    // A says the hub holds a newer epoch than it can get: refused.
    a.engine.mesh_link().heard(&claimed(9, 1));
    let recover = || Request::MeshRecover {
        recovery_key: hub.paper.clone().unwrap(),
        keep: a.other_admins(None),
        drop: Vec::new(),
    };
    let refused = a.engine.handle_request(recover()).await;
    assert!(
        matches!(&refused, Response::Error { code, message, detail: Some(detail) }
            if code == "RECOVERY_KEY_BEHIND"
                && message.contains("If a is lost")
                && message.contains("then lost")
                && detail.member_id.as_ref() == Some(&hub.member_id)),
        "{refused:?}"
    );

    // Caught up (a fresh link), A becomes an admin in epoch 2 at version 1,
    // and the hub, at a higher version of epoch 1, takes it.
    a.engine.mesh_link().down();
    a.engine.mesh_link().up(
        &hub.member_id,
        hub_address,
        [0; 32],
        tokio::sync::mpsc::channel(1).0,
        a.engine.mesh_standing(),
    );
    let recovered = a.engine.handle_request(recover()).await;
    assert!(
        matches!(recovered, Response::MeshResult { .. }),
        "{recovered:?}"
    );
    let rank = a.engine.mesh_policy_rank();
    assert_eq!((rank.admin_epoch, rank.version), (2, 1));
    until("the hub has epoch 2", || {
        hub.engine.mesh_policy_rank() == rank
    })
    .await;
}

/// Where a policy nobody has would stand.
fn claimed(admin_epoch: u64, version: u64) -> pu_core::mesh::policy::Standing {
    pu_core::mesh::policy::Standing {
        rank: pu_core::mesh::policy::Rank {
            admin_epoch,
            version,
        },
        digest: "claimed".into(),
    }
}

/// The hub's latest word counts, not its highest: it goes back when a
/// founding admin's policy replaces a stopped admin's of a higher version.
/// Making an admin meanwhile says to try again, and nothing of a key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_that_goes_back_to_a_lower_policy_should_wait_for_that_one() {
    let a = MeshComputer::create();
    a.engine.set_mesh_self_for_test();
    let hub = MeshComputer::join(&a, "tower");
    a.engine.mesh_link().up(
        &hub.member_id,
        "127.0.0.1:9".parse().unwrap(),
        [0; 32],
        tokio::sync::mpsc::channel(1).0,
        claimed(1, 900),
    );
    let add = || Request::MeshAddAdmin {
        member: hub.member_id.clone(),
        anyway: true,
    };
    let refused = a.engine.handle_request(add()).await;
    assert!(
        matches!(&refused, Response::Error { code, message, detail: Some(detail) }
            if code == "HUB_AHEAD"
                && message.starts_with("tower has newer changes")
                && !message.contains("key")
                && detail.member_id.as_ref() == Some(&hub.member_id)),
        "{refused:?}"
    );
    let approve = Request::MeshApprove {
        member: "m-new".into(),
        preset: None,
        ops: None,
        to: None,
        admin: true,
        anyway: true,
    };
    let refused = a.engine.handle_request(approve).await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "HUB_AHEAD"),
        "{refused:?}"
    );

    a.engine.mesh_link().heard(&a.engine.mesh_standing());
    let answer = a.engine.handle_request(add()).await;
    assert!(
        matches!(&answer, Response::Error { code, .. } if code == "MACHINES_UNREACHABLE"),
        "it got past the hub: {answer:?}"
    );
}

/// The hub holds the other side of a recovery-key conflict, at a higher
/// version: this side has heard it, so the key settles it here, and says whom
/// the other side removed. Dropped, that machine is refused here at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_hub_on_the_other_side_of_a_conflict_should_settle_it_here() {
    let a = MeshComputer::create();
    a.engine.set_mesh_self_for_test();
    let hub = MeshComputer::join(&a, "tower");
    let b = MeshComputer::join(&a, "studio");
    b.engine.set_mesh_self_for_test();
    let plain = MeshComputer::join(&a, "attic");
    for machine in [&hub, &b] {
        machine.learn(&a).await;
    }
    let removed = remove(&hub, &a, &a).await;
    assert!(
        matches!(removed, Response::MeshPolicyResult { .. }),
        "{removed:?}"
    );
    hub.store
        .revoke(&plain.member_id, "lost", None, crate::mesh::unix_now())
        .unwrap();
    for name in ["x", "y", "z"] {
        hub.store
            .rename(&hub.member_id, name, crate::mesh::unix_now())
            .unwrap();
    }
    hub.engine.invalidate_mesh_edge();
    b.recover(&a);
    b.engine.invalidate_mesh_edge();
    b.engine
        .learn_mesh_policy(&hub.engine.mesh_envelope().unwrap())
        .await;
    b.engine.mesh_link().up(
        &hub.member_id,
        "127.0.0.1:9".parse().unwrap(),
        [0; 32],
        tokio::sync::mpsc::channel(1).0,
        hub.engine.mesh_standing(),
    );
    assert!(b.engine.mesh_policy_rank() < hub.engine.mesh_policy_rank());

    let status = b.engine.handle_request(Request::MeshStatus).await;
    let Response::MeshResult {
        policy_conflict: Some(conflict),
        ..
    } = status
    else {
        panic!("{status:?}")
    };
    let gone = a.engine.mesh_policy().unwrap();
    let gone = &gone.member(&a.member_id).unwrap().name;
    assert!(
        conflict.message.contains(&format!("removed {gone}:")),
        "{}",
        conflict.message
    );
    let stays = "attic was removed on the other side but stays here. Remove it again if it shouldn't be in the mesh.";
    assert!(conflict.message.contains(stays), "{}", conflict.message);
    let marked = |admins: Vec<pu_core::mesh::store::MeshAdmin>| {
        let mut marked = admins.into_iter().filter(|a| a.removed_there == Some(true));
        (marked.next().map(|a| a.member_id), marked.count())
    };
    let only_a = (Some(a.member_id.clone()), 0);
    assert_eq!(marked(conflict.admins.unwrap()), only_a);

    let recover = |keep, drop| Request::MeshRecover {
        recovery_key: a.paper.clone().unwrap(),
        keep,
        drop,
    };
    let asked = b.engine.handle_request(recover(vec![], vec![])).await;
    let Response::Error {
        code,
        message,
        detail,
    } = asked
    else {
        panic!("{asked:?}")
    };
    assert_eq!(code, "CONFIRM_ADMINS");
    assert!(!message.contains("m-"), "{message}");
    assert_eq!(marked(detail.unwrap().admins.unwrap()), only_a);

    let cert = a
        .store
        .own_member(crate::mesh::unix_now())
        .unwrap()
        .unwrap();
    assert!(b.engine.admit_peer(&cert).is_ok());
    // What a stream it has open here asks on every frame.
    let peer = crate::principal::PeerContext::new(cert.clone());
    let ended = b
        .engine
        .revocation_fence(&crate::principal::Principal::Peer(peer));
    assert!(!ended());
    let settled = recover(vec![hub.member_id.clone()], vec![a.member_id.clone()]);
    let settled = b.engine.handle_request(settled).await;
    assert!(
        matches!(settled, Response::MeshResult { .. }),
        "{settled:?}"
    );
    let policy = b.engine.mesh_policy().unwrap();
    assert!(policy.member(&a.member_id).is_none());
    assert!(policy.is_founding(&hub.member_id));
    assert!(policy.member(&plain.member_id).is_some(), "it stays");
    assert!(b.engine.admit_peer(&cert).is_err());
    assert!(ended(), "what it has open here ends");
}

/// A recovery-key change on a machine one version behind the hub waits for
/// that version, which can be applied meanwhile, and then goes ahead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_hubs_policy_on_its_way_should_take_it_then_use_the_recovery_key() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let renamed = hub
        .engine
        .handle_request(Request::MeshRename {
            member: a.member_id.clone(),
            name: "den".into(),
        })
        .await;
    assert!(
        matches!(renamed, Response::MeshPolicyResult { .. }),
        "{renamed:?}"
    );
    let ahead = hub.engine.mesh_standing();
    assert!(a.engine.mesh_policy_rank() < ahead.rank);
    a.engine.mesh_link().up(
        &hub.member_id,
        "127.0.0.1:9".parse().unwrap(),
        [0; 32],
        tokio::sync::mpsc::channel(1).0,
        ahead,
    );
    let envelope = hub.engine.mesh_envelope().unwrap();
    let recovery_key = hub.paper.clone().unwrap();
    let (recovered, _) = tokio::join!(
        a.engine.handle_request(Request::MeshRecover {
            recovery_key,
            keep: a.other_admins(None),
            drop: Vec::new(),
        }),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            a.engine.learn_mesh_policy(&envelope).await
        }
    );
    assert!(
        matches!(recovered, Response::MeshResult { .. }),
        "{recovered:?}"
    );
    let policy = a.engine.mesh_policy().unwrap();
    assert_eq!(policy.admin_epoch, 2);
    assert_eq!(policy.member(&a.member_id).unwrap().name, "den");
}

/// Who stays an admin is compared with the policy the hub had on its way, not
/// the one the person saw: an admin new in it is asked about (plan A26).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_admin_in_the_hubs_policy_on_its_way_should_ask_about_it() {
    let hub = MeshComputer::create();
    let a = MeshComputer::join(&hub, "alpha");
    let b = MeshComputer::join(&hub, "bravo");
    a.learn(&hub).await;
    let key = b.engine.machine_identity().unwrap().unwrap();
    let envelope = hub
        .store
        .add_admin(key.public_key_spki(), crate::mesh::unix_now())
        .unwrap();
    hub.engine.invalidate_mesh_edge();
    a.engine.mesh_link().up(
        &hub.member_id,
        "127.0.0.1:9".parse().unwrap(),
        [0; 32],
        tokio::sync::mpsc::channel(1).0,
        hub.engine.mesh_standing(),
    );
    let recover = |key: &str, keep| Request::MeshRecover {
        recovery_key: key.into(),
        keep,
        drop: Vec::new(),
    };
    let paper = hub.paper.clone().unwrap();
    let seen = a.other_admins(None);
    assert_eq!(seen, std::slice::from_ref(&hub.member_id));
    // A wrong key answers before the hub is waited for.
    let wrong = a.engine.handle_request(recover("AAAAA", vec![])).await;
    assert!(
        matches!(&wrong, Response::Error { code, .. } if code == "RECOVERY_KEY_INVALID"),
        "{wrong:?}"
    );
    let (asked, _) = tokio::join!(a.engine.handle_request(recover(&paper, seen)), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        a.engine.learn_mesh_policy(&envelope).await
    });
    let Response::Error { code, detail, .. } = asked else {
        panic!("{asked:?}")
    };
    assert_eq!(code, "CONFIRM_ADMINS");
    let admins = detail.unwrap().admins.unwrap();
    let ids: Vec<&String> = admins.iter().map(|admin| &admin.member_id).collect();
    assert_eq!(ids, [&hub.member_id, &b.member_id]);
    assert_eq!(a.engine.mesh_policy().unwrap().admin_epoch, 1);
}

/// `a`, an admin, and what another admin, `target`, made of the mesh
/// without `a` hearing of it: `a` is removed, and `other` knows.
async fn removed_unheard() -> (MeshComputer, MeshComputer, MeshComputer) {
    let a = MeshComputer::create();
    a.engine.set_mesh_self_for_test();
    let target = MeshComputer::join(&a, "target");
    let other = MeshComputer::join(&a, "other");
    target.learn(&a).await;
    let recovered = target
        .engine
        .handle_request(Request::MeshRecover {
            recovery_key: a.paper.clone().unwrap(),
            keep: target.other_admins(None),
            drop: Vec::new(),
        })
        .await;
    assert!(
        matches!(recovered, Response::MeshResult { .. }),
        "{recovered:?}"
    );
    a.learn(&target).await;
    let removed = remove(&target, &a, &a).await;
    assert!(
        matches!(removed, Response::MeshPolicyResult { .. }),
        "{removed:?}"
    );
    other.learn(&target).await;
    (a, target, other)
}

/// `by` removes `member` with the recovery key of `creator`'s mesh.
async fn remove(by: &MeshComputer, member: &MeshComputer, creator: &MeshComputer) -> Response {
    by.engine
        .handle_request(Request::MeshRevoke {
            member: member.member_id.clone(),
            reason: Some("lost".into()),
            recovery_key: creator.paper.clone(),
            keep: by.other_admins(Some(&member.member_id)),
            drop: Vec::new(),
        })
        .await
}

/// Whether `response` says that `by` has this machine removed.
fn says_removed(response: &Response, by: &MeshComputer) -> bool {
    matches!(response, Response::Error { code, detail: Some(detail), .. }
        if code == "REVOKED" && detail.member_id.as_ref() == Some(&by.member_id))
}

/// The machine being removed has no say: its answer alone, that this one
/// was removed, stops a recovery but not its own removal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_only_the_machine_being_removed_answering_should_remove_it() {
    let (a, target, _other) = removed_unheard().await;
    let address = listen(&target).await;
    a.store
        .add_peer(&target.member_id, &address.to_string())
        .unwrap();
    let recover = Request::MeshRecover {
        recovery_key: a.paper.clone().unwrap(),
        keep: a.other_admins(None),
        drop: Vec::new(),
    };
    let refused = a.engine.handle_request(recover).await;
    assert!(says_removed(&refused, &target), "{refused:?}");

    let removed = remove(&a, &target, &a).await;
    assert!(
        matches!(removed, Response::MeshPolicyResult { .. }),
        "{removed:?}"
    );
    let policy = a.engine.mesh_policy().unwrap();
    assert!(policy.member(&target.member_id).is_none());
}

/// The machine being removed is the hub and names a policy it never sends:
/// its removal goes ahead. What every other machine says still counts, link
/// or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_hub_being_removed_should_not_need_the_policy_it_names() {
    let (a, target, other) = removed_unheard().await;
    let address = listen(&other).await;
    a.engine.mesh_link().up(
        &target.member_id,
        "127.0.0.1:9".parse().unwrap(),
        [0; 32],
        tokio::sync::mpsc::channel(1).0,
        claimed(9, 1),
    );
    let policy = || a.engine.mesh_policy().unwrap();
    a.store
        .add_peer(&other.member_id, &address.to_string())
        .unwrap();
    let refused = remove(&a, &target, &a).await;
    assert!(says_removed(&refused, &other), "{refused:?}");
    assert!(policy().member(&target.member_id).is_some());

    // The other one is away: nothing to go by but the hub's claim.
    a.store.remove_peer(&other.member_id).unwrap();
    let removed = remove(&a, &target, &a).await;
    assert!(
        matches!(removed, Response::MeshPolicyResult { .. }),
        "{removed:?}"
    );
    assert!(policy().member(&target.member_id).is_none());
}

/// MESH-PROJ.6: with no hub, a computer keeps its own project settings:
/// a change is kept on disk, told to `SubscribeMesh` once, and a bad one
/// is refused.
#[tokio::test]
async fn given_no_hub_should_keep_project_settings_here() {
    use pu_core::protocol::{MeshFrame, ProjectSettingsChange};
    let a = MeshComputer::create();
    let mut subscription = a.engine.subscribe_mesh();
    assert_eq!(subscription.project_settings.version, 0);

    let change = ProjectSettingsChange::LastLocation {
        project_id: "p1".into(),
        location: Some(a.member_id.clone()),
    };
    let update = |change: ProjectSettingsChange| {
        a.engine
            .handle_request(Request::ProjectSettingsUpdate { change })
    };
    let Response::ProjectSettingsResult { settings } = update(change.clone()).await else {
        panic!("not kept")
    };
    assert_eq!(settings.version, 1);
    assert_eq!(settings.source.as_deref(), Some(a.member_id.as_str()));
    assert_eq!(
        settings.projects["p1"].last_location.as_deref(),
        Some(a.member_id.as_str())
    );
    let frame = tokio::time::timeout(Duration::from_secs(5), subscription.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        frame,
        MeshFrame::ProjectSettings {
            settings: settings.clone()
        }
    );
    let kept: pu_core::protocol::ProjectSettings =
        serde_json::from_slice(&std::fs::read(a.home.join("project-settings.json")).unwrap())
            .unwrap();
    assert_eq!(kept, settings);

    // The same change again changes nothing, and tells no one.
    let Response::ProjectSettingsResult { settings: again } = update(change).await else {
        panic!("not answered")
    };
    assert_eq!(again.version, 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), subscription.next())
            .await
            .is_err()
    );

    let refused = update(ProjectSettingsChange::Order {
        order: vec!["p1".into(), "p1".into()],
    })
    .await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "INVALID_ARGUMENT"),
        "{refused:?}"
    );

    // A new subscriber's snapshot carries the document.
    assert_eq!(a.engine.subscribe_mesh().project_settings, settings);
}

/// P5b review #8: changes at once each get their own version, and none is
/// lost; #9: subscribers joining meanwhile never leave the monitor holding an
/// older document than the one kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn given_changes_at_once_should_keep_every_one_in_order_and_tell_the_newest() {
    use pu_core::protocol::ProjectSettingsChange;
    let a = MeshComputer::create();
    const CHANGES: u64 = 64;
    let mut tasks = Vec::new();
    for n in 0..CHANGES {
        let engine = a.engine.clone();
        tasks.push(tokio::spawn(async move {
            // A subscriber joins between changes (its snapshot tells the document).
            let _ = engine.subscribe_mesh();
            engine
                .handle_request(Request::ProjectSettingsUpdate {
                    change: ProjectSettingsChange::LastLocation {
                        project_id: format!("p{n}"),
                        location: Some("local".into()),
                    },
                })
                .await
        }));
    }
    let mut versions = std::collections::BTreeSet::new();
    for task in tasks {
        let Response::ProjectSettingsResult { settings } = task.await.unwrap() else {
            panic!("refused")
        };
        versions.insert(settings.version);
    }
    assert_eq!(versions, (1..=CHANGES).collect());
    let kept = a.engine.project_settings();
    assert_eq!(kept.version, CHANGES);
    assert_eq!(kept.projects.len(), CHANGES as usize);
    let mut monitor = a.engine.mesh_monitor_for_test().subscribe(&a.engine);
    let pu_core::protocol::MeshFrame::Snapshot {
        project_settings, ..
    } = monitor.resnapshot()
    else {
        panic!("not a snapshot")
    };
    assert_eq!(project_settings, kept);
}

/// P5b review #10: a hub that took over serves the document it holds as its
/// own, so a computer still holding the old hub's takes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_that_took_over_should_serve_its_document_so_followers_take_it() {
    let (hub, a, _, _, _) = hub_mesh().await;
    for computer in [&hub, &a] {
        computer.engine.set_mesh_self_for_test();
    }
    // Both hold what the previous hub kept.
    let previous = pu_core::protocol::ProjectSettings {
        version: 7,
        source: Some("m-previous-hub".into()),
        order: vec!["p2".into(), "p1".into()],
        ..Default::default()
    };
    hub.engine.set_project_settings_for_test(previous.clone());
    a.engine.set_project_settings_for_test(previous.clone());

    a.engine.project_settings_sync().await;
    let taken = a.engine.project_settings();
    assert_eq!(taken.source.as_deref(), Some(hub.member_id.as_str()));
    assert_eq!((taken.version, &taken.order), (7, &previous.order));
    assert_eq!(hub.engine.project_settings(), taken);
}

/// MESH-PROJ.6: in a mesh with a hub, a member's change goes to the hub,
/// which keeps it and pushes it to every other computer; only the hub
/// serves or pushes the document.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_should_keep_project_settings_there_and_push_them() {
    use pu_core::protocol::ProjectSettingsChange;
    let (hub, a, b, _, _) = hub_mesh().await;
    for computer in [&hub, &a, &b] {
        computer.engine.set_mesh_self_for_test();
    }
    let mut b_subscription = b.engine.subscribe_mesh();

    // Only who holds `projects` on the hub changes the mesh's document: A,
    // with everything else, is refused by the hub and keeps nothing. The
    // refusal says which machine and what is missing.
    let order = vec!["p2".to_string(), "p1".to_string()];
    let full = hub.engine.mesh_policy().unwrap().grants.clone();
    let envelope = hub
        .sign_as_v017(|policy| {
            for grant in &mut policy.grants {
                grant.ops.retain(|op| op != "projects");
            }
        })
        .await;
    a.engine.learn_mesh_policy(&envelope).await;
    let refused = a
        .engine
        .handle_request(Request::ProjectSettingsUpdate {
            change: ProjectSettingsChange::Order {
                order: order.clone(),
            },
        })
        .await;
    let Response::Error {
        code,
        detail: Some(detail),
        ..
    } = &refused
    else {
        panic!("{refused:?}")
    };
    assert_eq!(code, crate::principal::NOT_GRANTED);
    assert_eq!(detail.op.as_deref(), Some("projects"));
    assert_eq!(detail.member_id.as_deref(), Some(hub.member_id.as_str()));
    assert_eq!(hub.engine.project_settings().version, 0);
    assert_eq!(a.engine.project_settings().version, 0);
    // With the grant a mesh is made with, it may: it is no admin.
    hub.sign_as_v017(|policy| policy.grants = full).await;
    assert!(
        !hub.engine
            .mesh_policy()
            .unwrap()
            .member(&a.member_id)
            .unwrap()
            .admin
    );

    // A phone or tablet with `projects` on the hub reads and changes the
    // order; where new worktrees go stays the computers' to set, and only
    // the hub pushes. Without the grant it does neither.
    let device = |id: &str| {
        crate::principal::Principal::Peer(crate::principal::PeerContext::new(
            pu_core::mesh::root::MemberCert {
                member_id: id.into(),
                kind: pu_core::mesh::root::MemberKind::Device,
                mesh_id: hub.engine.mesh_policy().unwrap().mesh_id.clone(),
                serial: format!("01{id}"),
                spki: Vec::new(),
                se_spki: None,
                expires_at: i64::MAX,
            },
        ))
    };
    hub.sign_as_v017(|policy| {
        for (id, op) in [("d-tablet", "projects"), ("d-phone", "status")] {
            policy.members.push(pu_core::mesh::policy::RosterEntry {
                id: id.into(),
                kind: pu_core::mesh::root::MemberKind::Device,
                cert_serial: format!("01{id}"),
                admin: false,
                ..policy.members[0].clone()
            });
            policy.grants.push(pu_core::mesh::policy::Grant {
                from: id.into(),
                to: pu_core::mesh::policy::ALL_COMPUTERS.into(),
                ops: vec![op.into()],
                projects: None,
                expires_at: None,
            });
        }
    })
    .await;
    let from_device = vec!["p1".to_string(), "p2".to_string()];
    let change = Request::MeshProjectSettingsUpdate {
        change: ProjectSettingsChange::Order {
            order: from_device.clone(),
        },
    };
    for request in [Request::MeshProjectSettingsGet, change.clone()] {
        let asked = hub
            .engine
            .handle_request_as(&device("d-phone"), request)
            .await;
        assert!(
            matches!(&asked, Response::Error { code, .. } if code == crate::principal::NOT_GRANTED),
            "{asked:?}"
        );
    }
    for request in [
        Request::MeshProjectSettingsUpdate {
            change: ProjectSettingsChange::LastLocation {
                project_id: "p1".into(),
                location: Some(a.member_id.clone()),
            },
        },
        Request::MeshProjectSettingsPush {
            settings: Default::default(),
        },
    ] {
        let asked = hub
            .engine
            .handle_request_as(&device("d-tablet"), request)
            .await;
        assert!(matches!(asked, Response::Error { .. }), "{asked:?}");
    }
    assert_eq!(hub.engine.project_settings().version, 0);
    let mut documents = Vec::new();
    for request in [change, Request::MeshProjectSettingsGet] {
        let asked = hub
            .engine
            .handle_request_as(&device("d-tablet"), request)
            .await;
        let Response::ProjectSettingsResult { settings } = asked else {
            panic!("{asked:?}")
        };
        assert_eq!(settings.order, from_device);
        assert_eq!(settings.source.as_deref(), Some(hub.member_id.as_str()));
        documents.push(settings);
    }
    // Every computer hears it from the hub, as a computer's change.
    for computer in [&a, &b] {
        until("the push", || {
            computer.engine.project_settings() == documents[0]
        })
        .await;
    }
    let before = documents[0].version;

    let answer = a
        .engine
        .handle_request(Request::ProjectSettingsUpdate {
            change: ProjectSettingsChange::Order {
                order: order.clone(),
            },
        })
        .await;
    let Response::ProjectSettingsResult { settings } = answer else {
        panic!("{answer:?}")
    };
    assert_eq!(settings.order, order);
    assert_eq!(settings.version, before + 1);
    assert_eq!(settings.source.as_deref(), Some(hub.member_id.as_str()));
    assert_eq!(hub.engine.project_settings(), settings);
    assert_eq!(a.engine.project_settings(), settings);

    // B hears it from the hub's push, and tells its clients.
    // (skipping the probe events the links set off).
    let heard = loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), b_subscription.next())
            .await
            .unwrap()
            .unwrap();
        if let pu_core::protocol::MeshFrame::ProjectSettings { settings } = frame
            && settings.version > before
        {
            break settings;
        }
    };
    assert_eq!(heard, settings);
    assert_eq!(b.engine.project_settings(), settings);

    // Only the hub pushes, and only the hub serves the document.
    let forged = pu_core::protocol::ProjectSettings {
        version: 99,
        source: Some(b.member_id.clone()),
        ..Default::default()
    };
    let pushed = crate::mesh::enroll::call(
        &b.engine,
        &a.member_id,
        &Request::MeshProjectSettingsPush { settings: forged },
    )
    .await
    .unwrap();
    assert!(matches!(pushed, Response::Error { .. }), "{pushed:?}");
    assert_eq!(a.engine.project_settings(), settings);
    let asked =
        crate::mesh::enroll::call(&a.engine, &b.member_id, &Request::MeshProjectSettingsGet)
            .await
            .unwrap();
    assert!(matches!(asked, Response::Error { .. }), "{asked:?}");

    // A computer that missed a push catches up from the hub.
    hub.engine
        .handle_request(Request::ProjectSettingsUpdate {
            change: ProjectSettingsChange::Order { order: vec![] },
        })
        .await;
    until("A hears the push", || {
        a.engine.project_settings().version == before + 2
    })
    .await;
    a.engine.set_project_settings_for_test(settings);
    a.engine.project_settings_sync().await;
    assert_eq!(a.engine.project_settings(), hub.engine.project_settings());
    assert_eq!(a.engine.project_settings().version, before + 2);
}

/// MESH-LOAD review: an admin that was off while the hub's admin revoked a
/// member (v6) starts at v5 holding a v0.17 preset grant. It signs nothing
/// from v5; once it has heard from the hub and caught up, v7 is signed on
/// top of the revocation, and the two machines hold the same policy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_admin_behind_the_hub_should_sign_v017_grants_only_once_caught_up() {
    use pu_core::mesh::policy::{Grant, presets};
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "bravo");
    let c = MeshComputer::join(&a, "charlie");
    let hub_address = listen(&a).await;
    set_hub(&a, &a, hub_address, &[&b]).await;
    // B becomes a second admin, and A learns it.
    b.recover(&a);
    b.engine.invalidate_mesh_edge();
    a.learn(&b).await;
    // v5: a v0.17 View grant, which B holds.
    let old = Grant {
        from: "*devices".into(),
        to: a.member_id.clone(),
        ops: crate::test_helpers::v017_view(),
        projects: None,
        expires_at: None,
    };
    a.engine
        .handle_request(Request::MeshGrant { grant: old.clone() })
        .await;
    b.learn(&a).await;
    // v6, while B is off: A, still on v0.17, revokes C.
    a.revoke_as_v017(&c.member_id).await;
    let v6 = version(&a);
    assert_eq!(version(&b), v6 - 1);
    // Another machine's word isn't enough while the hub hasn't answered.
    b.engine
        .mesh_spread()
        .note(&c.member_id, &b.engine.mesh_standing());
    assert!(!b.engine.mesh_spread().caught_up(&b.engine));

    start_link(&b);
    tokio::spawn(crate::mesh::spread::run(Arc::downgrade(&b.engine)));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while version(&a) != v6 + 1 || version(&b) != v6 + 1 {
        let versions = (version(&a), version(&b));
        assert!(
            tokio::time::Instant::now() < deadline,
            "{versions:?}, v6 is {v6}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(a.engine.mesh_standing(), b.engine.mesh_standing());
    let policy = a.engine.mesh_policy().unwrap();
    assert!(
        policy.is_revoked(&c.member_id, "-"),
        "the revocation stands"
    );
    let upgraded = Grant {
        ops: presets::ops("view").unwrap(),
        ..old
    };
    assert!(policy.grants.contains(&upgraded), "{:?}", policy.grants);
    assert!(b.store.conflict().unwrap().is_none());
}

/// V7: control lines that aren't handled yet are charged to their sender,
/// so a flood of policies waits on the sender's side instead of filling the
/// daemon's memory. Nothing is lost: every line comes, in order.
#[tokio::test]
async fn given_a_flood_of_long_control_lines_should_hold_no_more_than_the_budget() {
    use pu_transport::mux::{MuxStream, ServerConfig};
    fn line_of(n: usize) -> String {
        format!("{n} {}\n", "x".repeat(700 * 1024))
    }
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (accept, control) = super::super::only_channel("one only".into());
    let budget = Member::standalone(super::super::CONTROL_BUDGET);
    let config = ServerConfig::new(budget.clone());
    let (read, write) = tokio::io::split(far);
    let served = tokio::spawn(async move { mux::serve(read, write, accept, config).await });
    let (read, write) = tokio::io::split(near);
    let client = MuxClient::handshake(read, write, ClientConfig::default())
        .await
        .unwrap();
    let (_client_read, mut client_write) = client.open().await.unwrap();
    let MuxStream { reader, writer } = control.await.unwrap();
    reader.prove();
    let mut lines = control_lines(BufReader::new(reader));
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sending = tokio::spawn({
        let sent = sent.clone();
        async move {
            use tokio::io::AsyncWriteExt as _;
            for n in 0..20 {
                client_write.write_all(line_of(n).as_bytes()).await.unwrap();
                sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            client_write.shutdown().await.unwrap();
        }
    });

    // Nobody handles a line until the sender can send no more.
    let mut before = usize::MAX;
    while before != sent.load(std::sync::atomic::Ordering::Relaxed) || before == 0 {
        before = sent.load(std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let held = budget.used();
    let mut came = Vec::new();
    while let Some(line) = lines.recv().await {
        came.push(*line == *line_of(came.len()));
    }
    sending.await.unwrap();

    assert!(before < 10, "the sender waits: it sent {before}");
    assert!(held > 700 * 1024, "the lines are charged: {held}");
    assert_eq!(came, vec![true; 20]);
    drop((client, writer));
    served.abort();
}

/// A removal with the recovery key lets in again, at once, whoever the new
/// policy lists, though it was refused here before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_removal_with_the_key_should_let_in_whom_the_policy_lists() {
    let a = MeshComputer::create();
    let kept = MeshComputer::join(&a, "tower");
    let lost = MeshComputer::join(&a, "attic");
    let cert = kept
        .store
        .own_member(crate::mesh::unix_now())
        .unwrap()
        .unwrap();
    a.engine.mark_revoked(&kept.member_id);
    assert!(a.engine.admit_peer(&cert).is_err());
    let removed = remove(&a, &lost, &a).await;
    assert!(
        matches!(removed, Response::MeshPolicyResult { .. }),
        "{removed:?}"
    );
    assert!(a.engine.admit_peer(&cert).is_ok());
}
