//! `SubscribeMesh`'s monitor (C44) against real peer engines.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use pu_core::protocol::MeshMemberState;

use super::edge::{Limits, ListenConfig, Listener};
use super::monitor::*;
use crate::test_helpers::MeshComputer;

async fn listen(computer: &MeshComputer, caller: &MeshComputer) -> Listener {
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
    caller
        .store
        .add_peer(&computer.member_id, &address.to_string())
        .unwrap();
    listener
}

/// The next event for `member`.
async fn event_for(subscription: &mut Subscription, member: &str) -> MeshMemberState {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Change::Entry(entry) = subscription.events.recv().await.unwrap()
                && entry.member_id == member
            {
                return *entry;
            }
        }
    })
    .await
    .expect("no event")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_reachable_computer_should_snapshot_it_unprobed_then_report_it_ok() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let _listening = listen(&a, &b).await;

    let mut subscription = b.engine.subscribe_mesh();

    // Every other roster computer, not yet probed: "Checking…".
    assert_eq!(
        subscription.snapshot.len(),
        1,
        "{:?}",
        subscription.snapshot
    );
    let unprobed = &subscription.snapshot[0];
    assert_eq!(unprobed.member_id, a.member_id);
    assert_eq!(unprobed.state, None);
    let wire = serde_json::to_value(unprobed).unwrap();
    assert!(wire["state"].is_null(), "state is sent as null: {wire}");

    let probed = event_for(&mut subscription, &a.member_id).await;
    assert_eq!(probed.state.as_deref(), Some("ok"), "{probed:?}");
    assert_eq!(probed.route.as_deref(), Some("direct"));
    assert!(
        probed
            .address
            .as_deref()
            .is_some_and(|a| a.starts_with("127.0.0.1:")),
        "{probed:?}"
    );
    assert!(probed.rtt_ms.is_some());
    assert_eq!(probed.daemon_version.as_deref(), Some(pu_core::VERSION));
    let version = a.store.policy().unwrap().unwrap().version;
    assert_eq!(probed.policy_version, Some(version));
    assert_eq!(probed.error, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_unreachable_computer_should_report_its_state_and_error() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");

    let mut subscription = b.engine.subscribe_mesh();
    let probed = event_for(&mut subscription, &a.member_id).await;

    assert_eq!(probed.state.as_deref(), Some("unreachable"), "{probed:?}");
    let error = probed.error.expect("an error");
    assert_eq!(error.code, crate::engine_state::codes::PEER_UNREACHABLE);
    assert_eq!(probed.route, None);
}

/// A revocation drops the member from the roster (C20), so it leaves
/// the snapshot; the clients ignore entries for members not in the roster.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_revoked_computer_should_leave_the_snapshot() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    b.engine
        .apply_mesh_policy(&a.store.envelope().unwrap().unwrap())
        .await
        .unwrap();
    let listed = |subscription: &Subscription, id: &str| {
        subscription
            .snapshot
            .iter()
            .any(|entry| entry.member_id == id)
    };
    let before = b.engine.subscribe_mesh();
    assert!(listed(&before, &c.member_id) && listed(&before, &a.member_id));
    assert!(!listed(&before, &b.member_id), "never this computer");

    let (envelope, _) = a.store.revoke(&c.member_id, "lost", None, now()).unwrap();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();
    let after = b.engine.subscribe_mesh();

    assert!(!listed(&after, &c.member_id), "{:?}", after.snapshot);
    assert!(listed(&after, &a.member_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_subscribers_should_share_one_prober_and_one_answer() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let _listening = listen(&a, &b).await;

    let mut first = b.engine.subscribe_mesh();
    let mut second = b.engine.subscribe_mesh();
    let one = event_for(&mut first, &a.member_id).await;
    let two = event_for(&mut second, &a.member_id).await;

    assert_eq!(one, two, "the same probe reached both");
}

#[tokio::test(flavor = "current_thread")]
async fn given_no_subscriber_for_a_minute_should_stop_and_forget() {
    let monitor = Monitor::default();
    monitor.set_for_test(0, Some(Instant::now() - IDLE_STOP + Duration::from_secs(5)));
    assert!(!monitor.should_stop_for_test(), "still within the minute");
    assert!(monitor.wait_for_test() <= Duration::from_secs(5));
    monitor.set_for_test(0, Some(Instant::now() - IDLE_STOP));
    assert!(monitor.should_stop_for_test());
    assert!(
        monitor.entries_for_test().is_empty(),
        "states are forgotten"
    );
    monitor.set_for_test(1, None);
    assert!(!monitor.should_stop_for_test(), "a subscriber keeps it");
    assert_eq!(monitor.wait_for_test(), EVERY);
}

pub(super) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// The next snapshot frame, skipping events.
async fn next_snapshot(subscription: &mut Subscription) -> Vec<MeshMemberState> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(pu_core::protocol::MeshFrame::Snapshot { members, .. }) =
                subscription.next().await
            {
                return members;
            }
        }
    })
    .await
    .expect("no fresh snapshot")
}

/// Code review #2 on #545: a computer revoked out of the roster, and every
/// computer when this one leaves, is dropped from Devices with a fresh
/// snapshot, never left as it last was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_computer_leaving_the_roster_should_send_a_snapshot_without_it() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    b.engine
        .apply_mesh_policy(&a.store.envelope().unwrap().unwrap())
        .await
        .unwrap();
    let mut subscription = b.engine.subscribe_mesh();
    let ids = |members: &[MeshMemberState]| {
        let mut ids: Vec<String> = members.iter().map(|m| m.member_id.clone()).collect();
        ids.sort();
        ids
    };
    let mut both = vec![a.member_id.clone(), c.member_id.clone()];
    both.sort();
    assert_eq!(ids(&subscription.snapshot), both);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (envelope, _) = a.store.revoke(&c.member_id, "lost", None, now).unwrap();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();
    // A revocation takes C out of the roster.
    let members = next_snapshot(&mut subscription).await;
    assert_eq!(ids(&members), vec![a.member_id.clone()], "{members:?}");

    let left = b
        .engine
        .handle_request(pu_core::protocol::Request::MeshLeave { forget_root: false })
        .await;
    assert!(
        matches!(left, pu_core::protocol::Response::MeshResult { .. }),
        "{left:?}"
    );
    loop {
        let members = next_snapshot(&mut subscription).await;
        if members.is_empty() {
            break;
        }
    }
    assert!(b.engine.subscribe_mesh().snapshot.is_empty());
}

/// MESH-NAME: a member renamed in the policy applied here is a fresh
/// snapshot, so a client reads the roster (and the new name) again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_member_renamed_should_send_a_fresh_snapshot() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut subscription = b.engine.subscribe_mesh();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let envelope = a.store.rename(&b.member_id, "studio-pc", now).unwrap();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();
    let members = next_snapshot(&mut subscription).await;
    assert_eq!(members.len(), 1, "{members:?}");
}

/// MESH-ISSUE.58: with a subscriber held for good and nothing changing,
/// rounds back off from 30 s, doubling to 15 min; a new subscriber or a
/// member opening a session to this computer probes at once.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_a_subscriber_held_and_nothing_changing_should_back_off() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    // B knows no address for A: every probe fails at once, the same way.
    let monitor = b.engine.mesh_monitor_for_test().clone();
    let start = tokio::time::Instant::now();
    let _app = b.engine.subscribe_mesh();
    let rounds_at = |secs: u64| {
        let monitor = monitor.clone();
        async move {
            tokio::time::sleep_until(start + Duration::from_secs(secs)).await;
            // Let a due round run.
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            monitor.rounds_for_test()
        }
    };
    // Rounds at 0, 30, 90, 210, 450, 930 and 1830 s (the waits double from
    // 30 s and reach 15 min), where a fixed 30 s cadence runs 61 in 30 min.
    assert_eq!(rounds_at(1).await, 1);
    assert_eq!(rounds_at(31).await, 2);
    assert_eq!(rounds_at(89).await, 2);
    assert_eq!(rounds_at(91).await, 3);
    assert_eq!(rounds_at(1831).await, 7);
    assert_eq!(rounds_at(2729).await, 7, "15 min apart at most");
    assert_eq!(rounds_at(2731).await, 8);

    // A new subscriber is brought up to date at once.
    let _other = b.engine.subscribe_mesh();
    assert_eq!(rounds_at(2732).await, 9);
    // So is a member that has just come online.
    let _inbound = b
        .engine
        .mesh_sessions()
        .register_now(
            &a.member_id,
            super::sessions::Direction::Inbound,
            "127.0.0.1:1",
            0,
            super::sessions::Caps::default(),
        )
        .unwrap();
    assert_eq!(rounds_at(2733).await, 10);
    // And after it, the cadence starts again from 30 s.
    assert_eq!(rounds_at(2760).await, 10);
    assert_eq!(rounds_at(2764).await, 11);
}

/// MESH-ISSUE.58: a round trip or a hub sighting alone is no change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_only_a_new_round_trip_should_not_count_as_a_change() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let monitor = b.engine.mesh_monitor_for_test().clone();
    let _app = b.engine.subscribe_mesh();
    let entry = |rtt_ms: u64, last_seen: i64, state: &str| MeshMemberState {
        member_id: a.member_id.clone(),
        state: Some(state.into()),
        rtt_ms: Some(rtt_ms),
        last_seen: Some(last_seen),
        since: 1,
        ..MeshMemberState::default()
    };
    monitor.record_for_test(entry(5, 100, "ok"));
    assert!(!monitor.record_for_test(entry(9, 160, "ok")));
    assert!(monitor.record_for_test(entry(9, 160, "unreachable")));
}
