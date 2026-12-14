//! C35, C36 (Rev 2.7): links to the hub between real engines on loopback.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{Request, Response};

use crate::mesh::edge::{Limits, ListenConfig, Listener};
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

/// Wait up to 5 s for `done`.
async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `admin` names `hub` the hub at `address`, and every computer in
/// `members` gets the policy (as `pu mesh policy push` would).
async fn set_hub(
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

fn start_link(computer: &MeshComputer) {
    tokio::spawn(crate::mesh::link::run(Arc::downgrade(&computer.engine)));
}

fn version(computer: &MeshComputer) -> u64 {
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
    let presence = a.engine.handle_request(Request::MeshPresence).await;
    let Response::MeshPresenceResult {
        hub: named,
        members,
    } = presence
    else {
        panic!("{presence:?}")
    };
    assert_eq!(named, hub.member_id);
    assert!(
        members[0]
            .observed
            .as_deref()
            .is_some_and(|o| o.starts_with("127.0.0.1:"))
    );

    // A newer policy on the hub reaches A over the link.
    let granted = hub
        .engine
        .handle_request(Request::MeshGrant {
            grant: Some(pu_core::mesh::policy::Grant {
                from: a.member_id.clone(),
                to: hub.member_id.clone(),
                ops: vec!["kill".into()],
                projects: None,
                expires_at: None,
            }),
            admin: None,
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
            grant: Some(pu_core::mesh::policy::Grant {
                from: hub.member_id.clone(),
                to: admin.member_id.clone(),
                ops: vec!["kill".into()],
                projects: None,
                expires_at: None,
            }),
            admin: None,
        })
        .await;
    assert!(
        matches!(granted, Response::MeshPolicyResult { .. }),
        "{granted:?}"
    );
    until("the hub has it", || version(&hub) == version(&admin)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_computer_that_is_not_the_hub_should_refuse_the_link() {
    let admin = MeshComputer::create();
    let a = MeshComputer::join(&admin, "alpha");
    let not_hub = MeshComputer::join(&admin, "b");
    let address = listen(&not_hub).await;
    // The policy names B the hub, but B holds an older policy that doesn't.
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
    start_link(&a);
    tokio::time::sleep(Duration::from_millis(500)).await;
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
fn given_reported_addresses_should_dial_only_lanp_ones() {
    let reported = [
        "192.168.1.5:47950",
        "8.8.8.8:47950",
        "169.254.1.1:47950",
        "[fd00::1]:47950",
        "not-an-address",
        "0.0.0.0:47950",
    ]
    .map(str::to_string);
    let dialable = crate::mesh::link::dialable(&reported);
    assert_eq!(
        dialable,
        [
            "192.168.1.5:47950".parse::<SocketAddr>().unwrap(),
            "[fd00::1]:47950".parse().unwrap()
        ]
    );
}
