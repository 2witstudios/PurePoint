//! Ruling 13 (MESH-ISSUE.48): a computer that refuses a link because its
//! policy doesn't name it the hub runs one policy exchange first, between
//! real engines on loopback. The raw cases speak the member's side by hand
//! through the link's own `open`.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use pu_core::mesh::policy::{Envelope, Policy};
use pu_core::protocol::{Request, Response};
use pu_transport::mux::{MuxClient, MuxWriter};
use tokio::sync::mpsc;

use super::tests::{listen, set_hub, start_link, until, version};
use super::{Control, Line};
use crate::mesh::peer::{PeerError, write_json};
use crate::test_helpers::MeshComputer;

/// X the admin, and the hub in everyone's policy at an address nobody
/// answers; R a computer that isn't the hub, listening; M a member. Each
/// is in everyone's roster.
async fn refusal_mesh() -> (MeshComputer, MeshComputer, MeshComputer, SocketAddr) {
    let x = MeshComputer::create();
    let r = MeshComputer::join(&x, "romeo");
    let m = MeshComputer::join(&x, "mike");
    let address = listen(&r).await;
    set_hub(&x, &x, "127.0.0.1:9".parse().unwrap(), &[&r, &m]).await;
    (x, r, m, address)
}

/// The admin's next policy, changed by `change` and signed; applied
/// nowhere.
fn next_policy(x: &MeshComputer, change: impl FnOnce(&mut Policy)) -> Envelope {
    let mut policy = (*x.engine.mesh_policy().unwrap())
        .clone()
        .next(crate::mesh::unix_now());
    change(&mut policy);
    x.store.sign(&policy).unwrap()
}

/// `admin` moves the hub to `to` at `address`, applied on `members` only
/// (the others were offline for the move).
async fn move_hub(
    admin: &MeshComputer,
    to: &MeshComputer,
    address: SocketAddr,
    members: &[&MeshComputer],
) -> u64 {
    let envelope = next_policy(admin, |policy| {
        policy.hub = Some(to.member_id.clone());
        policy.hub_addresses = vec![address.to_string()];
    });
    admin.engine.apply_mesh_policy(&envelope).await.unwrap();
    for member in members {
        member.engine.apply_mesh_policy(&envelope).await.unwrap();
    }
    version(admin)
}

/// A policy of the first admin set at `version`: these meshes never
/// change their admins.
fn rank(version: u64) -> pu_core::mesh::policy::Rank {
    pu_core::mesh::policy::Rank {
        admin_epoch: 1,
        version,
    }
}

/// A link from `m` to `r` spoken by hand: the hello claims `claimed` as
/// m's policy version.
struct Raw {
    lines: mpsc::Receiver<Line>,
    write: MuxWriter,
    _mux: MuxClient,
}

async fn dial(
    m: &MeshComputer,
    r: &MeshComputer,
    address: SocketAddr,
    claimed: u64,
) -> Result<Raw, PeerError> {
    let mut identity = m.engine.mesh_identity().unwrap();
    identity.policy.rank.version = claimed;
    let opened = super::open(&m.engine, &identity, &r.member_id, address).await?;
    Ok(Raw {
        lines: opened.lines,
        write: opened.write,
        _mux: opened.mux,
    })
}

impl Raw {
    /// The next control line, within 2 s.
    async fn next(&mut self) -> Option<Control> {
        let line = tokio::time::timeout(Duration::from_secs(2), self.lines.recv())
            .await
            .ok()??;
        Some(serde_json::from_str(line.trim()).unwrap())
    }

    async fn send(&mut self, control: &Control) {
        write_json(&mut self.write, control).await.unwrap();
    }

    /// Sends the last line the refusal reads, or one it must never read: once
    /// it has read all it takes, it closes the session, which may end this
    /// write too, even if the line was read (MESH-ISSUE.66). What the test
    /// looks at next says whether it was.
    async fn send_to_the_end(&mut self, control: &Control) {
        if let Err(error) = write_json(&mut self.write, control).await {
            // The session ended (ConnectionAborted), or the channel closed
            // under it (BrokenPipe): the mux writer's two kinds of "closed".
            assert!(
                matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::BrokenPipe
                ),
                "only the session's end may refuse the write: {error}"
            );
        }
    }

    /// Whether the refuser closes the session within `wait`.
    async fn closed(&mut self, wait: Duration) -> bool {
        let drained = async { while self.lines.recv().await.is_some() {} };
        tokio::time::timeout(wait, drained).await.is_ok()
    }

    /// The refusal's opening lines, as a member newer than `mine` reads
    /// them.
    async fn asked(&mut self, mine: u64) {
        assert_eq!(
            self.next().await,
            Some(Control::NotTheHub { policy: rank(mine) })
        );
        assert_eq!(self.next().await, Some(Control::PolicyGet));
    }
}

/// The audit log, once `done` holds or `wait` passes.
async fn audit(computer: &MeshComputer, wait: Duration, done: impl Fn(&str) -> bool) -> String {
    let path = pu_core::mesh::store::mesh_dir(&computer.home).join("audit.log");
    let deadline = Instant::now() + wait;
    loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if done(&text) || Instant::now() >= deadline {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The refusals of `member` in `text`.
fn refusals<'a>(text: &'a str, member: &str) -> Vec<&'a str> {
    text.lines()
        .filter(|l| l.contains(&format!("peer={member} ")) && l.contains("NOT_THE_HUB"))
        .collect()
}

/// Tests 1 and 11: H's handover closes before A pulls the move (here A is
/// offline for it: no link to H). B, which has the move, links to A; A
/// learns it from B, becomes the hub, and B links within 1 s. Then the
/// rest of the move and the hub off run as in
/// `given_a_non_hub_admin_moving_or_ending_the_hub_should_reach_everyone`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_new_hub_that_missed_the_move_should_learn_it_from_a_member() {
    let x = MeshComputer::create();
    let hub = MeshComputer::join(&x, "hotel");
    let a = MeshComputer::join(&x, "alpha");
    let b = MeshComputer::join(&x, "bravo");
    let hub_address = listen(&hub).await;
    let a_address = listen(&a).await;
    set_hub(&x, &hub, hub_address, &[&hub, &a, &b]).await;
    for member in [&x, &b] {
        start_link(member);
    }
    hub.engine.start_mesh_edge();
    // Both ends: the hub registers a link before the member marks it up.
    until("X and B link", || {
        [&x, &b].iter().all(|m| {
            hub.engine.mesh_hub_links().is_linked(&m.member_id)
                && m.engine.mesh_link().linked().is_some()
        })
    })
    .await;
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
    let moved = version(&x);
    until("H and B have the move", || {
        version(&hub) == moved && version(&b) == moved
    })
    .await;
    until("A learns the move from a member it refuses", || {
        version(&a) == moved
    })
    .await;
    let learned = Instant::now();
    assert!(a.engine.is_mesh_hub());
    // A's handover watch, for the hub off below (it starts no link: A is
    // the hub now).
    a.engine.start_mesh_edge();
    until("B links to A", || {
        a.engine.mesh_hub_links().is_linked(&b.member_id)
    })
    .await;
    assert!(
        learned.elapsed() < Duration::from_secs(1),
        "B linked {:?} after A learned the move",
        learned.elapsed()
    );
    until("H and X link to A", || {
        [&hub, &x]
            .iter()
            .all(|m| a.engine.mesh_hub_links().is_linked(&m.member_id))
    })
    .await;
    let text = audit(&a, Duration::from_secs(2), |t| {
        t.contains(&format!(
            "outcome=error:NOT_THE_HUB;policy:learned:e1v{moved}"
        ))
    })
    .await;
    assert!(
        text.contains(&format!(
            "outcome=error:NOT_THE_HUB;policy:learned:e1v{moved}"
        )),
        "{text}"
    );

    let off = x
        .engine
        .handle_request(Request::MeshHubSet {
            member: None,
            addresses: vec![],
        })
        .await;
    assert!(matches!(off, Response::MeshPolicyResult { .. }), "{off:?}");
    for (name, member) in [("A", &a), ("H", &hub), ("B", &b)] {
        until(&format!("{name} has it"), || version(member) == version(&x)).await;
    }
    until("links end", || b.engine.mesh_link().linked().is_none()).await;
    assert!(a.engine.mesh_policy().unwrap().hub.is_none());
}

/// Tests 2 and 11: M was offline for the move and still names H. H
/// refuses it with `not_the_hub` and `policy_available`; M pulls the move
/// and links to A.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_member_left_on_the_old_hub_should_be_handed_the_move() {
    let x = MeshComputer::create();
    let hub = MeshComputer::join(&x, "hotel");
    let a = MeshComputer::join(&x, "alpha");
    let m = MeshComputer::join(&x, "mike");
    let hub_address = listen(&hub).await;
    let a_address = listen(&a).await;
    set_hub(&x, &hub, hub_address, &[&hub, &a, &m]).await;
    let moved = move_hub(&x, &a, a_address, &[&hub, &a]).await;
    start_link(&m);
    until("M links to A", || {
        a.engine.mesh_hub_links().is_linked(&m.member_id)
    })
    .await;
    assert_eq!(version(&m), moved);
    assert!(!hub.engine.mesh_hub_links().is_linked(&m.member_id));
    let text = audit(&hub, Duration::from_secs(2), |t| {
        t.contains(&format!(
            "outcome=error:NOT_THE_HUB;policy:handed:e1v{moved}"
        ))
    })
    .await;
    assert!(
        refusals(&text, &m.member_id)
            .iter()
            .any(|l| l.contains(&format!("policy:handed:e1v{moved}"))),
        "{text}"
    );
}

/// Tests 10 (a member that ignores `not_the_hub`, as one from before
/// ruling 13 does) and 11: it still answers `policy_get`, and the
/// refuser learns its policy. The session is never a link.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_member_that_ignores_not_the_hub_should_still_hand_on_its_policy() {
    let (x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let envelope = next_policy(&x, |_| {});
    let mut raw = dial(&m, &r, address, mine + 1).await.unwrap();
    let asked = loop {
        match raw.next().await {
            Some(Control::NotTheHub { .. }) => continue,
            other => break other,
        }
    };
    assert_eq!(asked, Some(Control::PolicyGet));
    raw.send_to_the_end(&Control::Policy { envelope }).await;
    until("R learns it", || version(&r) == mine + 1).await;
    assert!(raw.closed(Duration::from_secs(2)).await, "closed, no link");
    assert!(!r.engine.mesh_hub_links().is_linked(&m.member_id));
    let text = audit(&r, Duration::from_secs(2), |t| {
        t.contains("policy:learned:")
    })
    .await;
    assert!(
        refusals(&text, &m.member_id)
            .iter()
            .any(|l| l.contains(&format!(
                "outcome=error:NOT_THE_HUB;policy:learned:e1v{}",
                mine + 1
            ))),
        "{text}"
    );
}

/// M offers R the envelope `make` builds in R's mesh, claiming its
/// version: R refuses it, and the version stays. R's refusals of M.
async fn offered(make: impl AsyncFnOnce(&MeshComputer, &MeshComputer) -> Envelope) -> String {
    let (x, r, m, address) = refusal_mesh().await;
    let envelope = make(&x, &r).await;
    let mine = version(&r);
    let claimed = envelope.policy["version"].as_u64().unwrap();
    let mut raw = dial(&m, &r, address, claimed).await.unwrap();
    raw.asked(mine).await;
    raw.send_to_the_end(&Control::Policy { envelope }).await;
    assert!(raw.closed(Duration::from_secs(2)).await);
    assert_eq!(version(&r), mine, "refused");
    assert!(!r.engine.is_mesh_hub());
    let text = audit(&r, Duration::from_secs(2), |t| t.contains("policy:refused")).await;
    let lines = refusals(&text, &m.member_id).join("\n");
    assert!(
        lines.contains("outcome=error:NOT_THE_HUB;policy:refused"),
        "{text}"
    );
    lines
}

/// Test 3: a newer version without a valid signature, naming R the hub
/// (C19).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_forged_policy_on_a_refusal_should_refuse_it() {
    offered(async |x, r| {
        let mut forged = next_policy(x, |policy| policy.hub = Some(r.member_id.clone()));
        forged.policy["version"] = serde_json::json!(version(r) + 5);
        forged
    })
    .await;
}

/// Test 5: a newer, validly signed version that drops a revocation (C20).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_policy_dropping_a_revocation_on_a_refusal_should_refuse_it() {
    offered(async |x, r| {
        let y = MeshComputer::join(x, "yankee");
        let revoked = x
            .engine
            .handle_request(Request::MeshRevoke {
                member: y.member_id.clone(),
                reason: None,
                recovery_key: None,
                keep: Vec::new(),
                drop: Vec::new(),
            })
            .await;
        let Response::MeshPolicyResult { envelope, .. } = revoked else {
            panic!("{revoked:?}")
        };
        r.engine.apply_mesh_policy(&envelope).await.unwrap();
        next_policy(x, |policy| policy.revoked.clear())
    })
    .await;
}

/// Test 6: a newer version of another mesh's policy, signed by its own
/// root (C19).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_policy_for_another_mesh_on_a_refusal_should_refuse_it() {
    offered(async |_x, r| {
        let other = MeshComputer::create();
        next_policy(&other, |policy| policy.version = version(r) + 1)
    })
    .await;
}

/// Test 4: a member offering an older version is never asked for it: it
/// gets `policy_available`, and a policy it sends unasked (here a newer,
/// valid one) isn't applied. Its `policy_get` gets R's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_older_member_should_be_offered_the_policy_and_never_asked_for_its_own() {
    let (x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let unasked = next_policy(&x, |_| {});
    let mut raw = dial(&m, &r, address, mine - 1).await.unwrap();
    assert_eq!(
        raw.next().await,
        Some(Control::NotTheHub { policy: rank(mine) })
    );
    assert_eq!(
        raw.next().await,
        Some(Control::PolicyAvailable {
            policy: r.engine.mesh_standing()
        })
    );
    raw.send(&Control::Policy { envelope: unasked }).await;
    raw.send(&Control::PolicyGet).await;
    let Some(Control::Policy { envelope }) = raw.next().await else {
        panic!("no policy handed on")
    };
    assert_eq!(envelope, r.engine.mesh_envelope().unwrap());
    assert!(raw.closed(Duration::from_secs(3)).await);
    assert_eq!(version(&r), mine, "the unasked policy isn't applied");
    let text = audit(&r, Duration::from_secs(2), |t| t.contains("policy:handed:")).await;
    assert!(
        refusals(&text, &m.member_id)
            .iter()
            .any(|l| l.contains(&format!("policy:handed:e1v{mine}"))),
        "{text}"
    );
}

/// Test 7: a revoked member gets no hello and no exchange: it is closed
/// at C22 step 4.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_revoked_member_should_get_no_exchange() {
    let (x, r, m, address) = refusal_mesh().await;
    let revoked = x
        .engine
        .handle_request(Request::MeshRevoke {
            member: m.member_id.clone(),
            reason: None,
            recovery_key: None,
            keep: Vec::new(),
            drop: Vec::new(),
        })
        .await;
    let Response::MeshPolicyResult { envelope, .. } = revoked else {
        panic!("{revoked:?}")
    };
    r.engine.apply_mesh_policy(&envelope).await.unwrap();
    let mine = version(&r);
    let newer = next_policy(&x, |_| {});
    match dial(&m, &r, address, mine + 1).await {
        Err(_) => {}
        Ok(mut raw) => {
            raw.send_to_the_end(&Control::Policy { envelope: newer })
                .await;
            assert_eq!(raw.next().await, None, "nothing said");
        }
    }
    assert_eq!(version(&r), mine);
    let text = audit(&r, Duration::from_secs(2), |t| t.contains("error:REVOKED")).await;
    let lines: Vec<_> = text
        .lines()
        .filter(|l| l.contains(&format!("peer={} ", m.member_id)))
        .collect();
    assert!(
        lines.iter().any(|l| l.contains("outcome=error:REVOKED")),
        "{text}"
    );
    assert!(lines.iter().all(|l| !l.contains("NOT_THE_HUB")), "{text}");
}

/// Test 8: a member that stalls after the hello is closed at the deadline
/// (5 s), with nothing applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_member_stalling_on_a_refusal_should_close_at_the_deadline() {
    let (_x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let started = Instant::now();
    let mut raw = dial(&m, &r, address, mine + 1).await.unwrap();
    raw.asked(mine).await;
    assert!(raw.closed(Duration::from_secs(8)).await);
    let took = started.elapsed();
    assert!(
        (Duration::from_millis(4500)..Duration::from_secs(7)).contains(&took),
        "closed after {took:?}"
    );
    let text = audit(&r, Duration::from_secs(2), |t| t.contains("policy:none")).await;
    assert!(
        refusals(&text, &m.member_id)
            .iter()
            .any(|l| l.contains("outcome=error:NOT_THE_HUB;policy:none")),
        "{text}"
    );
}

/// Test 8: a line over the 1 MiB limit closes the refusal at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_line_over_the_limit_on_a_refusal_should_close_it() {
    let (_x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let mut raw = dial(&m, &r, address, mine + 1).await.unwrap();
    raw.asked(mine).await;
    let mut line = br#"{"type":"policy","envelope":""#.to_vec();
    line.resize(line.len() + (1 << 20) + 1024, b'a');
    line.extend_from_slice(b"\"}\n");
    let mut write = raw.write;
    let sending = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let _ = write.write_all(&line).await;
        let _ = write.flush().await;
        write
    });
    let started = Instant::now();
    let drained = async { while raw.lines.recv().await.is_some() {} };
    assert!(
        tokio::time::timeout(Duration::from_secs(3), drained)
            .await
            .is_ok(),
        "closed"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    sending.abort();
    assert_eq!(version(&r), mine);
}

/// Test 8: one policy is applied or refused per refusal; a second one in
/// the same session is never read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_second_policy_on_a_refusal_should_ignore_it() {
    let (x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let valid = next_policy(&x, |_| {});
    let mut forged = valid.clone();
    forged.policy["hub"] = serde_json::json!(r.member_id);
    let mut raw = dial(&m, &r, address, mine + 1).await.unwrap();
    raw.asked(mine).await;
    raw.send_to_the_end(&Control::Policy { envelope: forged })
        .await;
    raw.send_to_the_end(&Control::Policy { envelope: valid })
        .await;
    assert!(raw.closed(Duration::from_secs(2)).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(version(&r), mine, "the second policy isn't read");
    let text = audit(&r, Duration::from_secs(2), |t| t.contains("policy:refused")).await;
    assert!(
        text.contains("outcome=error:NOT_THE_HUB;policy:refused"),
        "{text}"
    );
}

/// Test 9: presence and dial-back lines on a refusal are ignored, and
/// count against its line bound: a policy after three of them is never
/// read. Nothing reaches the hub's links.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_presence_on_a_refusal_should_take_none_of_it() {
    let (x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let valid = next_policy(&x, |_| {});
    let mut raw = dial(&m, &r, address, mine + 1).await.unwrap();
    raw.asked(mine).await;
    let presence = Control::PresenceUpdate {
        addresses: vec!["192.168.1.9:7878".into()],
        wake: Vec::new(),
    };
    raw.send(&presence).await;
    raw.send(&Control::DialBackRefused {
        splice: "s".into(),
        code: "PEER_BUSY".into(),
    })
    .await;
    // The third line is the last one that the refusal reads.
    raw.send_to_the_end(&presence).await;
    // The fourth line: the three above use up the refusal's bound.
    raw.send_to_the_end(&Control::Policy { envelope: valid })
        .await;
    assert!(raw.closed(Duration::from_secs(2)).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(version(&r), mine);
    assert!(!r.engine.mesh_hub_links().is_linked(&m.member_id));
    let text = audit(&r, Duration::from_secs(2), |t| t.contains("policy:none")).await;
    assert!(
        text.contains("outcome=error:NOT_THE_HUB;policy:none"),
        "{text}"
    );
}

/// #578 code review 5: a member's held joins (`join_pending`) before its
/// policy don't use up the refusal's line budget (MESH-ISSUE.48).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_join_pending_lines_on_a_refusal_should_still_take_the_policy() {
    let (x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    let valid = next_policy(&x, |_| {});
    let mut raw = dial(&m, &r, address, mine + 1).await.unwrap();
    raw.asked(mine).await;
    for n in 0..5 {
        raw.send(&Control::JoinPending {
            member_id: format!("d-held{n}"),
            name: "phone".into(),
            at: crate::mesh::unix_now(),
            expires_at: crate::mesh::unix_now() + 600,
            needs_update: false,
            via: None,
        })
        .await;
    }
    raw.send_to_the_end(&Control::Policy { envelope: valid })
        .await;
    until("R learns it", || version(&r) == mine + 1).await;
    assert!(raw.closed(Duration::from_secs(2)).await);
}

/// Test 8: rapid refusals from one source stay within its per-minute rate
/// (C37): 25 links, at most 20 exchanges, the rest refused before TLS.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_rapid_refusals_from_one_source_should_stay_within_its_rate() {
    let (_x, r, m, address) = refusal_mesh().await;
    let mine = version(&r);
    for _ in 0..25 {
        if let Ok(mut raw) = dial(&m, &r, address, mine).await {
            raw.closed(Duration::from_secs(2)).await;
        }
    }
    let text = audit(&r, Duration::from_secs(3), |t| t.contains("PEER_BUSY:rate")).await;
    assert!(text.contains("outcome=error:PEER_BUSY:rate"), "{text}");
    let exchanges = refusals(&text, &m.member_id)
        .iter()
        .filter(|l| l.contains("policy:same"))
        .count();
    assert!(
        (1..=20).contains(&exchanges),
        "{exchanges} exchanges: {text}"
    );
}
