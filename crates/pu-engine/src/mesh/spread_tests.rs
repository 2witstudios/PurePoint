//! V9: policies spread between real engines, over an in-memory control
//! channel or loopback TLS.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use pu_core::mesh::policy::{Envelope, Standing};
use pu_core::protocol::{Request, Response};
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

use super::super::edge::{Limits, ListenConfig, Listener};
use super::super::link::{Control, read_lines};
use super::super::peer::write_json;
use super::super::sessions::{Caps, Direction};
use super::super::unix_now;
use super::{End, STRIKES, converse, run};
use crate::engine_state::codes::{NOT_IN_ROSTER, PEER_BUSY};
use crate::test_helpers::MeshComputer;

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn standing(computer: &MeshComputer) -> Standing {
    computer.engine.mesh_standing()
}

/// The admin's next policy, applied there: a new name for `member`.
async fn rename(admin: &MeshComputer, member: &MeshComputer, name: &str) -> Envelope {
    let renamed = admin
        .engine
        .handle_request(Request::MeshRename {
            member: member.member_id.clone(),
            name: name.into(),
        })
        .await;
    match renamed {
        Response::MeshPolicyResult { envelope, .. } => envelope,
        other => panic!("{other:?}"),
    }
}

/// `computer`'s side of a session with `other`, whose hello said `theirs`.
fn talk(
    computer: &MeshComputer,
    other: &MeshComputer,
    theirs: Standing,
    stream: DuplexStream,
) -> tokio::task::JoinHandle<End> {
    let engine = Arc::downgrade(&computer.engine);
    let (member, ours) = (other.member_id.clone(), standing(computer));
    tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(stream);
        let mut lines = read_lines(read);
        let never = std::future::pending();
        converse(engine, &member, ours, theirs, &mut lines, &mut write, never).await
    })
}

/// The other side of a session, spoken by hand.
struct Raw {
    lines: mpsc::Receiver<String>,
    write: WriteHalf<DuplexStream>,
}

impl Raw {
    fn new(stream: DuplexStream) -> Self {
        let (read, write): (ReadHalf<DuplexStream>, _) = tokio::io::split(stream);
        Self {
            lines: read_lines(read),
            write,
        }
    }

    async fn send(&mut self, control: Control) {
        write_json(&mut self.write, &control).await.unwrap();
    }

    async fn next(&mut self) -> Control {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.recv());
        serde_json::from_str(&line.await.unwrap().unwrap()).unwrap()
    }

    async fn silent(&mut self) {
        let line = tokio::time::timeout(Duration::from_millis(300), self.lines.recv()).await;
        assert!(line.is_err(), "{line:?}");
    }
}

#[tokio::test]
async fn given_either_side_behind_should_catch_up_over_a_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    // B behind when the session opens, then again while it is open; then A
    // behind a policy B brings.
    rename(&a, &b, "one").await;
    let (left, right) = tokio::io::duplex(4 * 1024);
    let (at_a, at_b) = (standing(&a), standing(&b));
    let _a = talk(&a, &b, at_b, left);
    let _b = talk(&b, &a, at_a, right);
    until("B has the first", || standing(&b) == standing(&a)).await;
    rename(&a, &b, "two").await;
    until("B has the second", || standing(&b) == standing(&a)).await;
    until("A knows", || {
        a.engine.mesh_spread().behind(&a.engine).is_empty()
    })
    .await;

    let policy = b.engine.mesh_policy().unwrap().next(unix_now());
    let third = a.store.sign(&policy).unwrap();
    b.engine.apply_mesh_policy(&third).await.unwrap();
    until("A has the third", || standing(&a) == standing(&b)).await;
}

#[tokio::test]
async fn given_the_same_policy_should_say_nothing() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (left, right) = tokio::io::duplex(64 * 1024);
    let _a = talk(&a, &b, standing(&b), left);
    Raw::new(right).silent().await;
}

/// An offer is asked for once, and ours is sent once, however often either
/// is repeated.
#[tokio::test]
async fn given_repeated_lines_should_answer_each_policy_once() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (left, right) = tokio::io::duplex(64 * 1024);
    let mut newer = standing(&a);
    newer.rank.version += 1;
    let _a = talk(&a, &b, newer.clone(), left);
    let mut raw = Raw::new(right);
    assert_eq!(raw.next().await, Control::PolicyGet);
    raw.send(Control::PolicyAvailable { policy: newer }).await;
    for _ in 0..3 {
        raw.send(Control::PolicyGet).await;
    }
    assert!(matches!(raw.next().await, Control::Policy { .. }));
    raw.silent().await;
}

/// Forged, stale and unasked policies change nothing, and the eighth
/// closes every session of the machine that sent them.
#[tokio::test]
async fn given_policies_it_refuses_should_change_nothing_and_close_the_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let old = a.store.envelope().unwrap().unwrap();
    rename(&a, &b, "one").await;
    let before = standing(&a);
    let mut forged = a
        .store
        .sign(&a.engine.mesh_policy().unwrap().next(unix_now()))
        .unwrap();
    forged.policy["name"] = "mine".into();

    let mut guard = a
        .engine
        .mesh_sessions()
        .register_now(
            &b.member_id,
            Direction::Inbound,
            "memory",
            unix_now(),
            Caps::default(),
        )
        .unwrap();
    let (left, right) = tokio::io::duplex(1024 * 1024);
    let _a = talk(&a, &b, before.clone(), left);
    let mut raw = Raw::new(right);
    for sent in 0..STRIKES {
        assert!(guard.watch().borrow().is_none(), "open after {sent}");
        let envelope = if sent % 2 == 0 { &forged } else { &old };
        raw.send(Control::Policy {
            envelope: envelope.clone(),
        })
        .await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let closed = tokio::time::timeout(Duration::from_secs(5), guard.closed()).await;
    assert_eq!(closed.unwrap(), PEER_BUSY);
    assert_eq!(standing(&a), before);
}

/// The other side can't talk its way out of a strike by claiming, between
/// the ask and its answer, that its policy is old. And one ask is open at a
/// time: the next goes out after the answer.
#[tokio::test]
async fn given_claims_that_change_should_still_count_every_refused_policy() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut forged = a
        .store
        .sign(&a.engine.mesh_policy().unwrap().next(unix_now()))
        .unwrap();
    forged.policy["name"] = "mine".into();
    let mut guard = a
        .engine
        .mesh_sessions()
        .register_now(
            &b.member_id,
            Direction::Inbound,
            "memory",
            unix_now(),
            Caps::default(),
        )
        .unwrap();
    let (left, right) = tokio::io::duplex(1024 * 1024);
    let _a = talk(&a, &b, standing(&a), left);
    let mut raw = Raw::new(right);
    let claim = |version: u64| {
        let mut policy = standing(&a);
        policy.rank.version = version;
        policy.digest = format!("claimed-{version}");
        Control::PolicyAvailable { policy }
    };
    raw.send(claim(100)).await;
    assert_eq!(raw.next().await, Control::PolicyGet);
    raw.send(claim(101)).await;
    raw.silent().await;
    for sent in 0..u64::from(STRIKES) {
        assert!(guard.watch().borrow().is_none(), "open after {sent}");
        if sent > 0 {
            raw.send(claim(101 + sent)).await;
            assert_eq!(raw.next().await, Control::PolicyGet);
        }
        raw.send(claim(0)).await;
        raw.send(Control::Policy {
            envelope: forged.clone(),
        })
        .await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let closed = tokio::time::timeout(Duration::from_secs(5), guard.closed()).await;
    assert_eq!(closed.unwrap(), PEER_BUSY);
}

/// The fork at the lower version reaches every machine on the higher one,
/// not only the first it meets: to them it only looks old.
#[tokio::test]
async fn given_two_machines_on_the_higher_fork_should_tell_both_what_the_lower_one_revokes() {
    let low = MeshComputer::create();
    let (high, member) = (
        MeshComputer::join(&low, "high"),
        MeshComputer::join(&low, "member"),
    );
    let x = MeshComputer::join(&low, "x");
    high.learn(&low).await;
    high.store
        .recover(low.paper.as_deref().unwrap(), unix_now())
        .unwrap();
    high.engine.invalidate_mesh_edge();
    low.learn(&high).await;
    low.engine
        .handle_request(Request::MeshRevoke {
            member: x.member_id.clone(),
            reason: Some("lost".into()),
            recovery_key: None,
        })
        .await;
    rename(&high, &high, "one").await;
    rename(&high, &high, "two").await;
    member.learn(&high).await;
    assert!(standing(&high).rank > standing(&low).rank);

    for other in [&member, &high] {
        let (left, right) = tokio::io::duplex(1024 * 1024);
        let (at_low, at_other) = (standing(&low), standing(other));
        let _low = talk(&low, other, at_other, left);
        let _other = talk(other, &low, at_low, right);
        until("it refuses the revoked machine", || {
            let policy = other.engine.mesh_policy().unwrap();
            policy.is_revoked(&x.member_id, "-")
        })
        .await;
        // On a hub link too, whichever side is the hub.
        let first = super::greeting(&low.engine, &standing(other));
        assert!(matches!(first, Some(Control::Policy { .. })), "{first:?}");
        // Neither can move the other now, so neither keeps dialling it.
        let behind = other.engine.mesh_spread().behind(&other.engine);
        assert!(!behind.contains(&low.member_id), "{behind:?}");
    }
    // The next signature on the higher fork lists the revocation.
    let next = rename(&high, &high, "three").await;
    let listed = next.policy["revoked"].as_array().unwrap();
    assert!(
        listed.iter().any(|entry| entry["id"] == x.member_id),
        "{listed:?}"
    );
}

/// Two admins sign at once: each side notes the conflict and refuses both
/// revoked machines; a new signature settles it on both.
#[tokio::test]
async fn given_a_conflict_should_show_on_both_and_end_with_the_next_signature() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (x, y) = (MeshComputer::join(&a, "x"), MeshComputer::join(&a, "y"));
    b.learn(&a).await;
    b.store
        .recover(a.paper.as_deref().unwrap(), unix_now())
        .unwrap();
    b.engine.invalidate_mesh_edge();
    a.learn(&b).await;
    for (admin, gone) in [(&a, &x), (&b, &y)] {
        let revoked = admin
            .engine
            .handle_request(Request::MeshRevoke {
                member: gone.member_id.clone(),
                reason: Some("lost".into()),
                recovery_key: None,
            })
            .await;
        assert!(
            matches!(revoked, Response::MeshPolicyResult { .. }),
            "{revoked:?}"
        );
    }
    let (left, right) = tokio::io::duplex(64 * 1024);
    let (at_a, at_b) = (standing(&a), standing(&b));
    assert!(at_a.forks_from(&at_b), "{at_a:?} {at_b:?}");
    let _a = talk(&a, &b, at_b, left);
    let _b = talk(&b, &a, at_a, right);
    let shown = async |computer: &MeshComputer| match computer
        .engine
        .handle_request(Request::MeshStatus)
        .await
    {
        Response::MeshResult {
            policy_conflict, ..
        } => policy_conflict,
        other => panic!("{other:?}"),
    };
    for (computer, signer) in [(&a, &b), (&b, &a)] {
        until("both revocations", || {
            let policy = computer.engine.mesh_policy().unwrap();
            [&x, &y]
                .iter()
                .all(|gone| policy.is_revoked(&gone.member_id, "-"))
        })
        .await;
        let conflict = shown(computer).await.expect("a conflict");
        assert_eq!(conflict.signer, signer.member_id);
        assert!(
            !conflict.recovery && conflict.message.contains("sign again"),
            "{conflict:?}"
        );
    }
    rename(&a, &b, "studio").await;
    until("B has it", || standing(&a) == standing(&b)).await;
    assert!(shown(&a).await.is_none() && shown(&b).await.is_none());
}

/// An admin's daemon re-signs grants as it starts, before it has heard
/// that another admin revoked a machine at the same version. Its first
/// session shows the fork; the next signature, on either side, keeps the
/// revocation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_grants_signed_at_start_over_a_missed_revocation_should_keep_the_revocation() {
    for signs_next in ["the one that re-signed", "the one that revoked"] {
        let a = MeshComputer::create();
        let b = MeshComputer::join(&a, "b");
        let x = MeshComputer::join(&a, "x");
        b.learn(&a).await;
        b.store
            .recover(a.paper.as_deref().unwrap(), unix_now())
            .unwrap();
        b.engine.invalidate_mesh_edge();
        a.learn(&b).await;
        b.engine
            .handle_request(Request::MeshRevoke {
                member: x.member_id.clone(),
                reason: Some("lost".into()),
                recovery_key: None,
            })
            .await;
        let signed = a.engine.mesh_policy().unwrap();
        let mut regranted = signed.next(unix_now());
        regranted.grants[0].ops.push("get_template".into());
        let regranted = a.store.sign(&regranted).unwrap();
        a.engine.apply_mesh_policy(&regranted).await.unwrap();
        assert!(standing(&a).forks_from(&standing(&b)));
        let revoked = |computer: &MeshComputer| {
            let policy = computer.engine.mesh_policy().unwrap();
            policy.is_revoked(&x.member_id, "-")
        };
        assert!(revoked(&b) && !revoked(&a));

        let (_listener, address) = listen(&b).await;
        a.store
            .add_peer(&b.member_id, &address.to_string())
            .unwrap();
        tokio::spawn(run(Arc::downgrade(&a.engine)));
        until("A refuses the revoked machine", || revoked(&a)).await;
        until("both note the conflict", || {
            [&a, &b]
                .iter()
                .all(|computer| computer.store.conflict().unwrap().is_some())
        })
        .await;

        let next = if signs_next == "the one that revoked" {
            rename(&b, &b, "studio").await
        } else {
            rename(&a, &b, "studio").await
        };
        // In what is signed, not only carried beside it.
        let listed = next.policy["revoked"].as_array().unwrap();
        assert!(
            listed.iter().any(|entry| entry["id"] == x.member_id),
            "{signs_next}: {listed:?}"
        );
        until("both hold it", || standing(&a) == standing(&b)).await;
        for computer in [&a, &b] {
            assert!(computer.store.conflict().unwrap().is_none(), "{signs_next}");
            let policy = computer.engine.mesh_policy().unwrap();
            assert!(revoked(computer) && policy.member(&x.member_id).is_none());
        }
    }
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

/// With no session open, a machine dials the one behind it, and stops once
/// it is current: closing the session doesn't open another.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_behind_should_dial_it_and_stop_once_it_is_current() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&b).await;
    a.store
        .add_peer(&b.member_id, &address.to_string())
        .unwrap();
    rename(&a, &b, "one").await;
    tokio::spawn(run(Arc::downgrade(&a.engine)));
    until("B has it", || standing(&b) == standing(&a)).await;
    until("A knows", || {
        a.engine.mesh_spread().behind(&a.engine).is_empty()
    })
    .await;
    a.engine
        .mesh_sessions()
        .close_member(&b.member_id, PEER_BUSY);
    until("closed", || a.engine.mesh_sessions().list().is_empty()).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(a.engine.mesh_sessions().list().is_empty(), "dialled again");
}

/// Ruling 13 stands: a machine the roster doesn't list gets no session and
/// no policy, but it is told why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_not_yet_listed_should_refuse_it_and_say_why() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "bravo");
    let c = MeshComputer::join(&a, "c");
    let (_listener, address) = listen(&b).await;
    c.store
        .add_peer(&b.member_id, &address.to_string())
        .unwrap();
    let before = standing(&b);
    let error = c.engine.mesh_route(&b.member_id).await.err().unwrap();
    assert_eq!(error.code, NOT_IN_ROSTER, "{error}");
    assert!(
        error
            .message
            .contains("bravo doesn't know this machine yet"),
        "{error}"
    );
    assert_eq!(standing(&b), before);
    b.learn(&a).await;
    assert!(c.engine.mesh_route(&b.member_id).await.is_ok());
}
