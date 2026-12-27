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
use super::super::link::{Control, Line, read_lines};
use super::super::peer::write_json;
use super::super::sessions::{Caps, Direction};
use super::super::unix_now;
use super::{End, STRIKES, converse, run, run_with};
use crate::engine_state::codes::{NOT_IN_ROSTER, PEER_BUSY, REVOKED};
use crate::test_helpers::{MeshComputer, v017_view};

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
        let mut lines = read_lines(tokio::io::BufReader::new(read), None);
        let never = std::future::pending();
        converse(engine, &member, ours, theirs, &mut lines, &mut write, never).await
    })
}

/// The other side of a session, spoken by hand.
struct Raw {
    lines: mpsc::Receiver<Line>,
    write: WriteHalf<DuplexStream>,
}

impl Raw {
    fn new(stream: DuplexStream) -> Self {
        let (read, write): (ReadHalf<DuplexStream>, _) = tokio::io::split(stream);
        Self {
            lines: read_lines(tokio::io::BufReader::new(read), None),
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
    high.recover(&low);
    high.engine.invalidate_mesh_edge();
    low.learn(&high).await;
    low.engine
        .handle_request(Request::MeshRevoke {
            member: x.member_id.clone(),
            reason: Some("lost".into()),
            recovery_key: None,
            keep: Vec::new(),
            drop: Vec::new(),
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
    b.recover(&a);
    b.engine.invalidate_mesh_edge();
    a.learn(&b).await;
    for (admin, gone) in [(&a, &x), (&b, &y)] {
        let revoked = admin
            .engine
            .handle_request(Request::MeshRevoke {
                member: gone.member_id.clone(),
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
        b.recover(&a);
        b.engine.invalidate_mesh_edge();
        a.learn(&b).await;
        b.engine
            .handle_request(Request::MeshRevoke {
                member: x.member_id.clone(),
                reason: Some("lost".into()),
                recovery_key: None,
                keep: Vec::new(),
                drop: Vec::new(),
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
    // More calls than B takes sessions a minute from one address (C25): each
    // still hears why, not a connection cut without a word.
    for _ in 0..=Limits::default().new_per_minute {
        let error = c.engine.mesh_route(&b.member_id).await.err().unwrap();
        assert_eq!(error.code, NOT_IN_ROSTER, "{error}");
        assert!(
            error
                .message
                .contains("bravo doesn't know this machine yet"),
            "{error}"
        );
    }
    assert_eq!(standing(&b), before);
    b.learn(&a).await;
    // The answer is held for a few seconds, then B is asked again.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Err(error) = c.engine.mesh_route(&b.member_id).await {
        assert_eq!(error.code, NOT_IN_ROSTER, "{error}");
        assert!(tokio::time::Instant::now() < deadline, "still {error}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// B, which hasn't heard of C, just told C so, and C holds that answer. Both
/// listen, and know where the other does.
async fn told_not_listed() -> (
    MeshComputer,
    MeshComputer,
    MeshComputer,
    [Listener; 2],
    tokio::time::Instant,
) {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "bravo");
    let c = MeshComputer::join(&a, "c");
    let (on_b, b_address) = listen(&b).await;
    let (on_c, c_address) = listen(&c).await;
    for (from, to, address) in [(&c, &b, b_address), (&b, &c, c_address)] {
        from.store
            .add_peer(&to.member_id, &address.to_string())
            .unwrap();
    }
    let error = c.engine.mesh_route(&b.member_id).await.err().unwrap();
    assert_eq!(error.code, NOT_IN_ROSTER, "{error}");
    (a, b, c, [on_b, on_c], tokio::time::Instant::now())
}

/// MESH-ISSUE.114: a machine that opens a session here lists this one now,
/// whatever it said a moment ago.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_that_opens_a_session_should_forget_that_it_did_not_list_this_one() {
    let (a, b, c, _listening, told) = told_not_listed().await;
    b.learn(&a).await;
    b.engine.mesh_route(&c.member_id).await.unwrap();
    // Well within the 5 s the answer is held for.
    while let Err(error) = c.engine.mesh_route(&b.member_id).await {
        assert!(told.elapsed() < Duration::from_secs(3), "still {error}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A removed machine is refused before it could be heard, and gets no session
/// from here either, whatever is held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_removed_machine_that_dials_should_still_refuse_it_both_ways() {
    let (a, b, c, [on_b, _on_c], _) = told_not_listed().await;
    b.learn(&a).await;
    a.store
        .revoke(&b.member_id, "lost", None, unix_now())
        .unwrap();
    c.learn(&a).await;
    let refused = b.engine.mesh_route(&c.member_id).await.err().unwrap();
    assert_eq!(refused.code, REVOKED, "{refused}");
    assert!(c.engine.mesh_route(&b.member_id).await.is_err());
    // Nor by an address it still knows.
    let address = on_b.bound().await[0];
    let limits = super::super::route::DialLimits::default();
    let dialled = super::super::route::dial(&c.engine, &b.member_id, &[address], limits).await;
    assert_eq!(dialled.err().unwrap().code, REVOKED);
    assert!(c.engine.mesh_sessions().list().is_empty());
}

/// `admin` grants a phone View on itself, as v0.17 signed it.
async fn grant_v017_view(admin: &MeshComputer) {
    let granted = admin
        .engine
        .handle_request(Request::MeshGrant {
            grant: pu_core::mesh::policy::Grant {
                from: "*devices".into(),
                to: admin.member_id.clone(),
                ops: v017_view(),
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

/// A mesh with no hub and two admins, `a` and `b`, both holding a policy
/// with a grant v0.17 signed as View, and a machine `x`.
async fn two_admins_with_a_v017_grant() -> (MeshComputer, MeshComputer, MeshComputer) {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let x = MeshComputer::join(&a, "x");
    b.learn(&a).await;
    b.recover(&a);
    b.engine.invalidate_mesh_edge();
    a.learn(&b).await;
    grant_v017_view(&a).await;
    b.learn(&a).await;
    assert_eq!(standing(&a), standing(&b));
    (a, b, x)
}

/// Whether the phone's grant is still v0.17's View (`Some(false)`), or
/// today's (`Some(true)`).
fn upgraded(computer: &MeshComputer) -> Option<bool> {
    let policy = computer.engine.mesh_policy().unwrap();
    let grant = policy
        .grants
        .iter()
        .find(|grant| grant.from == "*devices")?;
    if grant.ops == v017_view() {
        return Some(false);
    }
    (Some(&grant.ops) == pu_core::mesh::policy::presets::ops("view").as_ref()).then_some(true)
}

/// Two admins that sign v0.17's grants again without having heard each
/// other sign the same policy, seconds apart too: no conflict to settle.
#[tokio::test]
async fn given_two_admins_signing_v017_grants_apart_should_make_one_policy() {
    let (a, b, _x) = two_admins_with_a_v017_grant().await;
    let before = standing(&a).rank.version;
    a.engine.upgrade_preset_grants().await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    b.engine.upgrade_preset_grants().await;
    assert_eq!((upgraded(&a), upgraded(&b)), (Some(true), Some(true)));
    assert_eq!(standing(&a).rank.version, before + 1);
    assert_eq!(standing(&a), standing(&b));
    for (computer, other) in [(&a, &b), (&b, &a)] {
        let theirs = other.store.envelope().unwrap().unwrap();
        assert_eq!(computer.store.note_conflict(&theirs).unwrap(), None);
    }

    let (left, right) = tokio::io::duplex(64 * 1024);
    let _a = talk(&a, &b, standing(&b), left);
    Raw::new(right).silent().await;
    assert!(a.store.conflict().unwrap().is_none());
}

/// Two admins updated at about the same time, with no hub: each hears the
/// other, the grants are signed again once, and no conflict is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_admins_starting_together_should_sign_v017_grants_once() {
    let (a, b, _x) = two_admins_with_a_v017_grant().await;
    let before = standing(&a).rank.version;
    let (_at_a, a_address) = listen(&a).await;
    let (_at_b, b_address) = listen(&b).await;
    a.store
        .add_peer(&b.member_id, &b_address.to_string())
        .unwrap();
    b.store
        .add_peer(&a.member_id, &a_address.to_string())
        .unwrap();
    tokio::spawn(run(Arc::downgrade(&a.engine)));
    tokio::spawn(run(Arc::downgrade(&b.engine)));
    until("both hold today's View", || {
        upgraded(&a) == Some(true) && upgraded(&b) == Some(true)
    })
    .await;
    // Long enough for either to sign again, or to meet the other's.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(standing(&a), standing(&b));
    assert_eq!(standing(&a).rank.version, before + 1);
    for computer in [&a, &b] {
        assert!(computer.store.conflict().unwrap().is_none());
    }
}

/// An admin that was off while another revoked a machine, with no hub: it
/// signs nothing while nobody answers, then on top of the revocation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_admin_behind_should_sign_v017_grants_after_it_catches_up() {
    let (a, b, x) = two_admins_with_a_v017_grant().await;
    a.revoke_as_v017(&x.member_id).await;
    let (behind, newest) = (standing(&b), standing(&a).rank.version);
    assert_eq!(behind.rank.version, newest - 1);

    // Heard, but not caught up yet.
    b.engine.mesh_spread().note(&a.member_id, &standing(&a));
    assert!(!b.engine.mesh_spread().caught_up(&b.engine));
    b.engine.mesh_spread().forget(&b.engine);

    // It knows no address for either machine: rounds go by unanswered, past
    // the limit. Then the first answer names a newer policy, and the limit
    // starts there, so it is pulled before anything is signed.
    let limit = Duration::from_secs(3);
    tokio::spawn(run_with(Arc::downgrade(&b.engine), limit));
    tokio::time::sleep(limit + Duration::from_secs(2)).await;
    assert_eq!(standing(&b), behind, "signed without hearing anyone");

    let (_listener, address) = listen(&a).await;
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    b.engine.mesh_spread().retry_now();
    until("both hold today's View", || {
        upgraded(&a) == Some(true) && upgraded(&b) == Some(true)
    })
    .await;
    assert_eq!(standing(&a), standing(&b));
    assert_eq!(standing(&b).rank.version, newest + 1);
    for computer in [&a, &b] {
        let policy = computer.engine.mesh_policy().unwrap();
        assert!(policy.is_revoked(&x.member_id, "-"));
        assert!(computer.store.conflict().unwrap().is_none());
    }
}

/// With no other machine to ask (one machine alone, or one and a phone),
/// the grants are signed again at once, not at the limit: a phone never
/// says where a policy stands.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_no_other_machine_should_sign_v017_grants_at_once() {
    use pu_core::identity::MachineIdentity as _;
    use pu_core::mesh::join::MeshJoinRequest;
    use pu_core::mesh::root::MemberKind;
    for with_phone in [false, true] {
        let a = MeshComputer::create();
        if with_phone {
            let key = crate::test_helpers::TestKey::generate();
            let spki = key.public_key_spki();
            let request = MeshJoinRequest::new(MemberKind::Device, "phone", spki, unix_now())
                .unwrap()
                .sign(|bytes| key.sign(bytes))
                .unwrap();
            a.store
                .approve_member(&request, Vec::new(), unix_now())
                .unwrap();
        }
        a.engine.invalidate_mesh_edge();
        grant_v017_view(&a).await;
        let before = a.engine.mesh_policy().unwrap();
        assert_eq!(before.members.len(), 1 + usize::from(with_phone));
        assert_eq!(upgraded(&a), Some(false));

        // The real limit is minutes away: this is not it.
        tokio::spawn(run(Arc::downgrade(&a.engine)));
        until("it signs", || upgraded(&a) == Some(true)).await;
        assert_eq!(standing(&a).rank.version, before.version + 1);
    }
}

/// A mesh made with v0.16 and used since: Manage as it was signed then, 69
/// operations, written out. An admin's daemon signs it as today's by itself,
/// and keeps every grant that isn't a whole preset, one operation short
/// included.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_v016_manage_grant_should_sign_it_at_start_and_keep_narrowed_ones() {
    use pu_core::mesh::policy::{ALL_COMPUTERS, ALL_DEVICES, Grant, presets};
    let v016_manage = "status read logs health inventory resolve_agent agent_health \
        subscribe_projects subscribe_status subscribe_workspace subscribe_fs attach \
        conversation_get conversation_poll conversation_subscribe conversation_attachment_read \
        diff pulse fs_list fs_stat fs_read channel_read browser_attach point_guard \
        input resize claim_size spawn mirror_fetch kill suspend resume rename \
        conversation_send conversation_submit conversation_submit_steered conversation_steer \
        conversation_steer_tracked conversation_delivery conversation_unqueue \
        conversation_interrupt conversation_respond conversation_retry conversation_compact \
        conversation_set_model conversation_set_mode conversation_set_effort \
        conversation_set_setting conversation_action channel_send channel_edit channel_react \
        browser projects machine_home push_register fs_write fs_delete git_exec \
        suggest_clone_dir clone_project cancel_clone publish_project create_worktree \
        nested_worktree delete_worktree delete_worktree_local attach_file mirror_push";
    let old: Vec<String> = v016_manage.split_whitespace().map(String::from).collect();
    assert_eq!(old.len(), 69);
    let today = presets::ops("manage").unwrap();
    let grant = |from: &str, ops: &[String]| Grant {
        from: from.into(),
        to: ALL_COMPUTERS.into(),
        ops: ops.to_vec(),
        projects: None,
        expires_at: None,
    };
    let without = |ops: &[String], op: &str| -> Vec<String> {
        ops.iter().filter(|held| *held != op).cloned().collect()
    };
    let kept = [
        grant("d-tablet", &without(&old, "git_exec")),
        grant("d-tablet", &without(&today, "machine_home")),
        grant("d-tablet", &today),
        grant(
            ALL_DEVICES,
            &["get_config".into(), "list_agent_defs".into()],
        ),
    ];
    let a = MeshComputer::create();
    a.sign_as_v017(|policy| {
        policy.grants = vec![grant(ALL_DEVICES, &old), grant(ALL_COMPUTERS, &old)];
        policy.grants.extend(kept.clone());
    })
    .await;
    let before = a.engine.mesh_policy().unwrap();

    tokio::spawn(run(Arc::downgrade(&a.engine)));
    until("it signs", || {
        a.engine.mesh_policy().unwrap().version > before.version
    })
    .await;
    let policy = a.engine.mesh_policy().unwrap();
    assert_eq!(policy.version, before.version + 1);
    let mut expected = vec![grant(ALL_DEVICES, &today), grant(ALL_COMPUTERS, &today)];
    expected.extend(kept);
    assert_eq!(policy.grants, expected);
}

/// A machine as stale as this admin answers while the other admin, which
/// removed a grant, is away: nothing is signed until that admin is back, so
/// there is no conflict and the grant stays removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_another_admin_away_should_not_sign_v017_grants_on_a_stale_answer() {
    let (a, b, x) = two_admins_with_a_v017_grant().await;
    a.sign_as_v017(|policy| {
        let mut tablet = policy.grants.last().unwrap().clone();
        tablet.from = "d-tablet".into();
        tablet.ops = vec!["status".into()];
        policy.grants.push(tablet);
    })
    .await;
    b.learn(&a).await;
    x.learn(&a).await;
    let holds_tablet = |computer: &MeshComputer| {
        let policy = computer.engine.mesh_policy().unwrap();
        policy.grants.iter().any(|grant| grant.from == "d-tablet")
    };
    a.sign_as_v017(|policy| policy.grants.retain(|grant| grant.from != "d-tablet"))
        .await;
    let (stale, newest) = (standing(&b), standing(&a).rank.version);
    assert!(holds_tablet(&b) && !holds_tablet(&a));

    let (_at_x, x_address) = listen(&x).await;
    b.store
        .add_peer(&x.member_id, &x_address.to_string())
        .unwrap();
    // The real limit is minutes away.
    tokio::spawn(run(Arc::downgrade(&b.engine)));
    until("the stale machine answers", || {
        !b.engine
            .mesh_spread()
            .behind(&b.engine)
            .contains(&x.member_id)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(standing(&b), stale, "signed on a stale answer");

    let (_at_a, a_address) = listen(&a).await;
    b.store
        .add_peer(&a.member_id, &a_address.to_string())
        .unwrap();
    b.engine.mesh_spread().retry_now();
    until("both hold today's View", || {
        upgraded(&a) == Some(true) && upgraded(&b) == Some(true)
    })
    .await;
    assert_eq!(standing(&a), standing(&b));
    assert_eq!(standing(&b).rank.version, newest + 1);
    for computer in [&a, &b] {
        assert!(!holds_tablet(computer), "the grant is back");
        assert!(computer.store.conflict().unwrap().is_none());
    }
}

/// Machines that are gone don't hold the signature up for ever: one that
/// said it holds a newer policy never sends it, the other admin stays away
/// while a third machine answers, or nobody answers the only admin.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_machines_that_stay_away_should_sign_v017_grants_at_the_limit() {
    for case in ["never sent", "other admin away", "only admin"] {
        let (admin, _others) = if case == "only admin" {
            let a = MeshComputer::create();
            let b = MeshComputer::join(&a, "b");
            grant_v017_view(&a).await;
            (a, vec![b])
        } else {
            let (a, b, x) = two_admins_with_a_v017_grant().await;
            let mut theirs = standing(&b);
            if case == "never sent" {
                theirs.rank.version += 1;
                b.engine.mesh_spread().note(&a.member_id, &theirs);
            } else {
                b.engine.mesh_spread().note(&x.member_id, &theirs);
            }
            (b, vec![a, x])
        };
        let before = standing(&admin);
        let limit = Duration::from_secs(4);
        tokio::spawn(run_with(Arc::downgrade(&admin.engine), limit));
        tokio::time::sleep(limit / 2).await;
        assert_eq!(standing(&admin), before, "too early ({case})");
        until("it signs at the limit", || upgraded(&admin) == Some(true)).await;
        assert_eq!(standing(&admin).rank.version, before.rank.version + 1);
    }
}

/// With another admin in the roster and nobody answering (offline, or all
/// gone for good), nothing is signed for the grants alone, past the limit
/// too. The next policy signed for another reason carries them as today's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_nobody_answering_should_carry_v017_grants_in_the_next_policy() {
    let (_a, b, x) = two_admins_with_a_v017_grant().await;
    let before = standing(&b);
    let limit = Duration::from_secs(1);
    tokio::spawn(run_with(Arc::downgrade(&b.engine), limit));
    tokio::time::sleep(limit * 4).await;
    assert_eq!(standing(&b), before, "signed without hearing anyone");
    assert_eq!(upgraded(&b), Some(false));

    rename(&b, &x, "x-ray").await;
    assert_eq!(upgraded(&b), Some(true));
    assert_eq!(standing(&b).rank.version, before.rank.version + 1);
}

/// With a conflict noted, nothing is signed for v0.17's grants alone: each
/// side would start from its own policy. The signature that settles it
/// carries them.
#[tokio::test]
async fn given_a_noted_conflict_should_not_sign_v017_grants_until_it_is_settled() {
    let (a, b, _x) = two_admins_with_a_v017_grant().await;
    a.sign_as_v017(|policy| policy.name = "one".into()).await;
    let rival = b.sign_as_v017(|policy| policy.name = "two".into()).await;
    a.engine.learn_mesh_policy(&rival).await;
    assert!(a.store.conflict().unwrap().is_some());
    let before = standing(&a);
    a.engine.upgrade_preset_grants().await;
    assert_eq!(standing(&a), before);
    assert_eq!(upgraded(&a), Some(false));

    rename(&a, &a, "three").await;
    assert!(a.store.conflict().unwrap().is_none());
    assert_eq!(upgraded(&a), Some(true));
}

/// The policy of a mesh made with v0.16 and used until today: its Manage,
/// signed for every machine, every phone and one machine; today's Manage for
/// a phone let in since; and the reads `spawn` now implies, for every phone.
/// The hub is the only admin, one machine answers it and one is asleep:
/// that doesn't hold the signature up, and only the old Manage changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_asleep_should_sign_a_used_meshs_v016_grants_without_it() {
    use pu_core::mesh::policy::{ALL_COMPUTERS, ALL_DEVICES, Grant, presets};
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let asleep = MeshComputer::join(&a, "asleep");
    let today = presets::ops("manage").unwrap();
    let mut old: Vec<String> = today
        .iter()
        .filter(|op| !op.ends_with("machine_stats") && !op.starts_with("sim"))
        .cloned()
        .collect();
    old.extend(
        [
            "point_guard",
            "channel_read",
            "channel_send",
            "channel_edit",
            "channel_react",
        ]
        .map(String::from),
    );
    assert_eq!((old.len(), today.len()), (69, 68));
    let grant = |from: &str, ops: &[String]| Grant {
        from: from.into(),
        to: ALL_COMPUTERS.into(),
        ops: ops.to_vec(),
        projects: None,
        expires_at: None,
    };
    let reads = "status read logs health inventory resolve_agent agent_health";
    let reads: Vec<String> = reads.split(' ').map(String::from).collect();
    let implied = ["get_config".to_string(), "list_agent_defs".to_string()];
    let grants = |manage: &[String]| {
        vec![
            grant(ALL_COMPUTERS, &reads),
            grant(ALL_DEVICES, manage),
            grant(ALL_COMPUTERS, manage),
            grant(&b.member_id, manage),
            grant("d-phone", &today),
            grant(ALL_DEVICES, &implied),
        ]
    };
    let hub = a.member_id.clone();
    a.sign_as_v017(|policy| {
        policy.hub = Some(hub);
        policy.grants = grants(&old);
    })
    .await;
    b.learn(&a).await;
    let before = standing(&a).rank.version;
    let (_listener, address) = listen(&b).await;
    a.store
        .add_peer(&b.member_id, &address.to_string())
        .unwrap();

    // The real limit is minutes away: this is not it.
    tokio::spawn(run(Arc::downgrade(&a.engine)));
    until("it signs", || standing(&a).rank.version > before).await;
    let policy = a.engine.mesh_policy().unwrap();
    assert_eq!(policy.version, before + 1);
    assert_eq!(policy.grants, grants(&today));
    until("the machine that is on has it", || {
        standing(&b) == standing(&a)
    })
    .await;
    assert!(
        a.engine
            .mesh_spread()
            .behind(&a.engine)
            .contains(&asleep.member_id)
    );
}

/// A signature that fails (a full disk, say) is tried again, though every
/// machine is current and nothing else changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_failed_signature_should_try_v017_grants_again() {
    let a = MeshComputer::create();
    grant_v017_view(&a).await;
    // No lock can be taken while a folder is in its place.
    let lock = a.store.dir().join("mesh.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    let limit = Duration::from_millis(500);
    tokio::spawn(run_with(Arc::downgrade(&a.engine), limit));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(upgraded(&a), Some(false));
    std::fs::remove_dir(&lock).unwrap();
    until("it signs", || upgraded(&a) == Some(true)).await;
}
