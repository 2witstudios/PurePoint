//! Making another machine an admin, against real peer engines (plan A7, A8,
//! A20–A25).

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use pu_core::identity::MachineIdentity as _;
use pu_core::mesh::join::{MeshJoinRequest, SignedJoinRequest};
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::PendingJoin;
use pu_core::protocol::{ErrorDetail, MeshAdmins, MeshFrame, Request, Response};

use crate::engine_state::codes;
use crate::mesh::edge::{Limits, ListenConfig, Listener};
use crate::mesh::unix_now;
use crate::principal::{PeerContext, Principal};
use crate::test_helpers::{MeshComputer, TestKey};

/// `computer`, reachable by each of `callers`.
async fn listen(computer: &MeshComputer, callers: &[&MeshComputer]) -> Listener {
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
    let address = listener.bound().await[0].to_string();
    for caller in callers {
        let peers = caller.store.add_peer(&computer.member_id, &address);
        peers.unwrap();
    }
    listener
}

/// A mesh of `a` and one machine for each of `names`, each knowing all.
async fn mesh(names: &[&str]) -> (MeshComputer, Vec<MeshComputer>) {
    let a = MeshComputer::create();
    a.engine.set_mesh_self_for_test();
    let others: Vec<MeshComputer> = names.iter().map(|n| MeshComputer::join(&a, n)).collect();
    for other in &others {
        other.engine.set_mesh_self_for_test();
        hears(other, &a).await;
    }
    a.engine.invalidate_mesh_edge();
    (a, others)
}

/// `machine` has `admin`'s policy: from here, or already over a session.
async fn hears(machine: &MeshComputer, admin: &MeshComputer) {
    let envelope = admin.store.envelope().unwrap().unwrap();
    machine.engine.learn_mesh_policy(&envelope).await;
    let held = machine.store.envelope().unwrap().unwrap();
    assert_eq!(held.policy, envelope.policy);
}

fn older(member: &str) {
    let mut older = crate::mesh::peer::OLDER.lock().unwrap();
    older.push(member.to_string());
}

fn refused(response: Response) -> (String, ErrorDetail) {
    match response {
        Response::Error { code, detail, .. } => {
            (code, detail.map(|detail| *detail).unwrap_or_default())
        }
        other => panic!("{other:?}"),
    }
}

fn add(member: &str, anyway: bool) -> Request {
    Request::MeshAddAdmin {
        member: member.into(),
        anyway,
    }
}

fn is_admin(on: &MeshComputer, member: &str) -> bool {
    let policy = on.store.policy().unwrap().unwrap();
    policy.member(member).is_some_and(|entry| entry.admin)
}

/// A machine asks to join and `holder` holds it.
fn asks_to_join(holder: &MeshComputer, kind: MemberKind, name: &str, old: bool) -> String {
    let key = TestKey::generate();
    let request = MeshJoinRequest::new(kind, name, key.public_key_spki(), unix_now()).unwrap();
    let mut request: SignedJoinRequest = request.sign(|bytes| key.sign(bytes)).unwrap();
    if old {
        request.features.clear();
    }
    let text = serde_json::to_string(&request).unwrap();
    let entry = PendingJoin::new(text, &request, &holder.member_id, unix_now());
    let held = holder.store.pending_add(&entry, unix_now()).unwrap();
    held.unwrap().member_id
}

fn approve(member: &str, admin: bool, anyway: bool) -> Request {
    Request::MeshApprove {
        member: member.into(),
        preset: None,
        ops: None,
        to: None,
        admin,
        anyway,
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    waited.await.unwrap_or_else(|_| panic!("never: {what}"));
}

/// Plan A8, A20, A21: every machine is asked, an older one stops it whatever
/// the person chooses, and nothing is signed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_older_machine_should_name_it_and_make_no_admin() {
    let (a, others) = mesh(&["b", "old", "off"]).await;
    let [b, old, off] = &others[..] else { panic!() };
    older(&old.member_id);
    let _listening = (listen(b, &[&a]).await, listen(old, &[&a]).await);

    let checked = a.engine.handle_request(Request::MeshAdminCheck).await;
    let Response::MeshAdminCheckResult {
        needs_update,
        unreachable,
    } = checked
    else {
        panic!("{checked:?}")
    };
    assert_eq!(needs_update, std::slice::from_ref(&old.member_id));
    assert_eq!(unreachable, std::slice::from_ref(&off.member_id));

    let before = a.engine.mesh_policy_version();
    for anyway in [false, true] {
        let (code, detail) = refused(a.engine.handle_request(add("b", anyway)).await);
        assert_eq!(code, codes::MACHINES_NEED_UPDATE);
        assert_eq!(detail.needs_update, Some(vec![old.member_id.clone()]));
        assert_eq!(detail.unreachable, Some(vec![off.member_id.clone()]));
    }
    // Nor does a join approved as an admin's go through.
    let joiner = asks_to_join(&a, MemberKind::Computer, "new", false);
    let (code, _) = refused(a.engine.handle_request(approve(&joiner, true, true)).await);
    assert_eq!(code, codes::MACHINES_NEED_UPDATE);
    assert_eq!(a.engine.mesh_policy_version(), before);

    // Its page says so (plan A25), and goes on saying so once it is away.
    let mut subscription = a.engine.subscribe_mesh();
    let told = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(MeshFrame::Event(entry)) = subscription.next().await
                && entry.member_id == old.member_id
            {
                return entry.needs_update;
            }
        }
    });
    assert_eq!(told.await.unwrap(), Some(true));
}

/// Plan A20: a machine that is off can be passed on the person's word; the
/// one to become an admin can't, and only a founding admin asks at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_unreachable_machine_should_go_ahead_only_anyway() {
    let (a, others) = mesh(&["b", "off"]).await;
    let [b, off] = &others[..] else { panic!() };
    let _listening = listen(b, &[&a]).await;
    let (code, detail) = refused(a.engine.handle_request(add("b", false)).await);
    assert_eq!(code, codes::MACHINES_UNREACHABLE);
    assert_eq!(detail.unreachable, Some(vec![off.member_id.clone()]));
    assert!(!is_admin(&a, &b.member_id));

    let (code, detail) = refused(a.engine.handle_request(add("off", true)).await);
    assert_eq!(code, codes::MACHINES_UNREACHABLE);
    assert_eq!(detail.unreachable, Some(vec![off.member_id.clone()]));

    let added = a.engine.handle_request(add("b", true)).await;
    let Response::MeshPolicyResult { version, .. } = added else {
        panic!("{added:?}")
    };
    assert!(is_admin(&a, &b.member_id));
    let again = a.engine.handle_request(add("b", false)).await;
    assert!(
        matches!(again, Response::MeshPolicyResult { version: same, .. } if same == version),
        "{again:?}"
    );

    hears(b, &a).await;
    let (code, detail) = refused(b.engine.handle_request(add("off", true)).await);
    assert_eq!(code, codes::FOUNDING_ADMIN_NEEDED);
    let founding = detail.admins.unwrap();
    assert_eq!(founding.len(), 1);
    assert_eq!(founding[0].member_id, a.member_id);

    // Plan A27: it can't approve a join before it has the root key.
    let joiner = asks_to_join(b, MemberKind::Computer, "new", false);
    let (code, detail) = refused(
        b.engine
            .handle_request(approve(&joiner, false, false))
            .await,
    );
    assert_eq!(code, codes::NO_ROOT_KEY);
    assert_eq!(detail.admins.unwrap()[0].member_id, a.member_id);
}

/// Plan A10, A23: one approval joins the machine and makes it an admin; a
/// phone is never one, and an old joiner is told before anything is signed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_approval_as_admin_should_sign_the_join_then_the_role() {
    let (a, _) = mesh(&[]).await;
    let phone = asks_to_join(&a, MemberKind::Device, "phone", false);
    let (code, _) = refused(a.engine.handle_request(approve(&phone, true, false)).await);
    assert_eq!(code, "INVALID_ARGUMENT");

    // It could join as things are, but not as an admin.
    let old = asks_to_join(&a, MemberKind::Computer, "old", true);
    let listed = a.engine.handle_request(Request::MeshPending).await;
    let Response::MeshPendingResult { pending } = listed else {
        panic!("{listed:?}")
    };
    let needs = |id: &str| {
        pending
            .iter()
            .find(|p| p.member_id == id)
            .unwrap()
            .needs_update
    };
    assert_eq!((needs(&old), needs(&phone)), (Some(true), None));
    let (code, _) = refused(a.engine.handle_request(approve(&old, true, false)).await);
    assert_eq!(code, codes::JOINER_NEEDS_UPDATE);

    let new = asks_to_join(&a, MemberKind::Computer, "new", false);
    let approved = a.engine.handle_request(approve(&new, true, false)).await;
    assert!(
        matches!(
            approved,
            Response::MeshPolicyResult {
                admin_error: None,
                ..
            }
        ),
        "{approved:?}"
    );
    assert!(is_admin(&a, &new));

    // From now on every joiner has to read added admins, phones too.
    let (code, _) = refused(a.engine.handle_request(approve(&old, false, false)).await);
    assert_eq!(code, codes::JOINER_NEEDS_UPDATE);
    let phone = asks_to_join(&a, MemberKind::Device, "old-phone", true);
    let (code, _) = refused(a.engine.handle_request(approve(&phone, false, false)).await);
    assert_eq!(code, codes::JOINER_NEEDS_UPDATE);
    assert!(!is_admin(&a, &old));
}

/// Plan A23: a join that went through stays, and says why its role didn't.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_role_that_cannot_be_signed_should_keep_the_join_and_say_why() {
    let (a, others) = mesh(&["b"]).await;
    let _listening = listen(&others[0], &[&a]).await;
    let check = a.engine.check_admins(None).await.unwrap();
    // Nobody asked this one whether it can read added admins.
    let _late = MeshComputer::join(&a, "late");
    a.engine.invalidate_mesh_edge();
    let joined = a.engine.mesh_envelope().unwrap();
    let b = &others[0].member_id;
    let key = check.keys[b].clone();
    let answer = a
        .engine
        .joined_as_admin(joined, &check, b, &key, None)
        .await;
    let Response::MeshPolicyResult {
        admin_error: Some(error),
        ..
    } = answer.unwrap()
    else {
        panic!()
    };
    assert_eq!(error.code, codes::OP_CONFLICT);
    assert_eq!(error.message, "late joined the mesh meanwhile. Try again.");
    assert!(!is_admin(&a, b));
}

/// Plan A7: the new admin's daemon gets the root key by itself, and gives it
/// up when it is stopped. The admins' part of `SubscribeMesh` follows
/// (plan A24).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_new_admin_should_fetch_the_root_key_and_drop_it_when_stopped() {
    let (a, others) = mesh(&["b"]).await;
    let b = &others[0];
    let _listening = (listen(&a, &[b]).await, listen(b, &[&a]).await);
    tokio::spawn(super::run(std::sync::Arc::downgrade(&b.engine)));
    let mut subscription = b.engine.subscribe_mesh();
    assert_eq!(subscription.admins.admins.len(), 1);
    assert!(!subscription.admins.founding && !subscription.admins.root_key);

    let added = a.engine.handle_request(add("b", false)).await;
    assert!(
        matches!(added, Response::MeshPolicyResult { .. }),
        "{added:?}"
    );
    hears(b, &a).await;
    until("b has the root key", || b.store.holds_root()).await;
    b.store.check_may_approve().unwrap();
    let told = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(MeshFrame::Admins(admins)) = subscription.next().await
                && admins.root_key
            {
                return admins;
            }
        }
    });
    let told = told.await.unwrap();
    assert_eq!(told.admins.len(), 2);
    assert!(!told.founding);

    let stop = Request::MeshStopAdmin { member: "b".into() };
    a.engine.handle_request(stop).await;
    hears(b, &a).await;
    until("b's copy is gone", || !b.store.holds_root()).await;
    assert!(a.store.holds_root());
}

/// Plan A24: the policy still names an added admin when its role has ended,
/// also when that is the only change this machine hears of.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_only_an_ended_role_should_say_the_policy_names_added_admins() {
    let (a, others) = mesh(&["b", "c"]).await;
    let [b, c] = &others[..] else { panic!() };
    let status = async || match c.engine.handle_request(Request::MeshStatus).await {
        Response::MeshResult { mesh, .. } => mesh.unwrap().added_admins,
        other => panic!("{other:?}"),
    };
    tokio::spawn(super::run(std::sync::Arc::downgrade(&c.engine)));
    let mut subscription = c.engine.subscribe_mesh();
    let before = subscription.admins.clone();
    assert!(!before.added_admins && !status().await);

    // `c` hears of both changes at once: the same admins as before.
    let key = b.engine.machine_identity().unwrap().unwrap();
    let new = key.public_key_spki();
    a.store.add_admin(new, unix_now()).unwrap();
    a.store.stop_admin(&b.member_id, unix_now()).unwrap();
    hears(c, &a).await;

    let told = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(MeshFrame::Admins(admins)) = subscription.next().await {
                return admins;
            }
        }
    });
    let ended = MeshAdmins {
        added_admins: true,
        ..before
    };
    assert_eq!(told.await.expect("the frame"), ended);
    assert!(status().await);
    assert_eq!(c.engine.subscribe_mesh().admins, ended);
}

/// Plan A7: who gets the root key: another admin's daemon, by the policy in
/// force here, and nobody else, whatever was granted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_root_key_request_should_answer_only_another_admins_daemon() {
    let (a, others) = mesh(&["b", "c"]).await;
    let [b, c] = &others[..] else { panic!() };
    let _listening = (listen(b, &[&a]).await, listen(c, &[&a]).await);
    let key = b.engine.machine_identity().unwrap().unwrap();
    a.store
        .add_admin(key.public_key_spki(), unix_now())
        .unwrap();
    a.engine.invalidate_mesh_edge();
    let cert = |of: &MeshComputer| of.store.own_member(unix_now()).unwrap().unwrap();
    let ask = |principal: Principal| {
        let engine = a.engine.clone();
        async move {
            engine
                .handle_request_as(&principal, Request::MeshRootKeyGet)
                .await
        }
    };
    let peer = |cert| Principal::Peer(PeerContext::new(cert));

    let given = ask(peer(cert(b))).await;
    assert!(
        matches!(given, Response::MeshRootKeyResult { .. }),
        "an admin"
    );
    let printed = format!("{given:?}");
    let sent = serde_json::to_value(&given).unwrap()["key"].clone();
    assert!(!printed.contains(sent.as_str().unwrap()), "{printed}");

    let not_granted = |response: Response| {
        assert_eq!(refused(response).0, crate::principal::NOT_GRANTED);
    };
    not_granted(ask(Principal::Local).await);
    not_granted(ask(peer(cert(c))).await);
    // An admin's machine speaking for a phone or tablet.
    let mut relayed = PeerContext::new(cert(b));
    relayed.relay = Some(Box::new(cert(b)));
    not_granted(ask(Principal::Peer(relayed)).await);
    // A certificate the roster doesn't list, for a machine that is no
    // founding admin.
    let mut unlisted = cert(b);
    unlisted.serial = "00".repeat(16);
    not_granted(ask(peer(unlisted)).await);
    let mut other_mesh = cert(b);
    other_mesh.mesh_id = "x-other".into();
    not_granted(ask(peer(other_mesh)).await);
    let mut expired = cert(b);
    expired.expires_at = 0;
    assert_eq!(refused(ask(peer(expired)).await).0, codes::CERT_EXPIRED);

    // Its own local client can't have it fetched through the relay either.
    let nested = Request::MeshRootKeyGet;
    assert_eq!(
        crate::principal::classify(&nested),
        crate::principal::RequestClass::Daemon
    );
    assert!(!crate::principal::is_grantable("mesh_root_key_get"));

    // Removed: refused with the certificate it still has.
    let gone = cert(b);
    let revoke = Request::MeshRevoke {
        member: "b".into(),
        reason: None,
        recovery_key: None,
        keep: Vec::new(),
        drop: Vec::new(),
    };
    a.engine.handle_request(revoke).await;
    assert_eq!(refused(ask(peer(gone)).await).0, codes::REVOKED);
}

/// Plan A26: the daemon names the admins to settle before it uses the key,
/// a wrong key answers first, and a dropped admin gives up the root key and
/// keeps its place.
#[tokio::test]
async fn given_the_recovery_key_should_ask_who_stays_an_admin() {
    let (a, others) = mesh(&["b", "c"]).await;
    let (b, c) = (&others[0], &others[1]);
    let b_cert = b.store.own_member(unix_now()).unwrap().unwrap();
    a.store.add_admin(&b_cert.spki, unix_now()).unwrap();
    a.engine.invalidate_mesh_edge();
    let recover = |key: &str, keep: &[&MeshComputer], drop: &[&MeshComputer]| {
        let ids = |of: &[&MeshComputer]| of.iter().map(|m| m.member_id.clone()).collect();
        Request::MeshRecover {
            recovery_key: key.into(),
            keep: ids(keep),
            drop: ids(drop),
        }
    };
    hears(b, &a).await;
    hears(c, &a).await;
    let paper = a.paper.clone().unwrap();
    let wrong = c.engine.handle_request(recover("AAAAA", &[], &[])).await;
    assert_eq!(refused(wrong).0, codes::RECOVERY_KEY_INVALID);
    let asked = c.engine.handle_request(recover(&paper, &[&a], &[])).await;
    let (code, detail) = refused(asked);
    assert_eq!(code, codes::CONFIRM_ADMINS);
    let admins = detail.admins.unwrap();
    let ids: Vec<&String> = admins.iter().map(|admin| &admin.member_id).collect();
    assert_eq!(ids, [&a.member_id, &b.member_id]);
    assert_eq!(c.engine.mesh_policy().unwrap().admin_epoch, 1);

    // The machine being removed is never to be named, and isn't listed.
    let remove = |keep: Vec<String>| Request::MeshRevoke {
        member: "b".into(),
        reason: None,
        recovery_key: Some(paper.clone()),
        keep,
        drop: Vec::new(),
    };
    let both = vec![a.member_id.clone(), b.member_id.clone()];
    let (code, detail) = refused(c.engine.handle_request(remove(both)).await);
    assert_eq!(code, codes::CONFIRM_ADMINS);
    let admins = detail.admins.unwrap();
    let ids: Vec<&String> = admins.iter().map(|admin| &admin.member_id).collect();
    assert_eq!(ids, [&a.member_id]);

    let done = c.engine.handle_request(recover(&paper, &[b], &[&a])).await;
    assert!(matches!(done, Response::MeshResult { .. }), "{done:?}");
    let policy = c.engine.mesh_policy().unwrap();
    assert!(policy.is_founding(&c.member_id) && !policy.is_founding(&b.member_id));
    assert!(policy.member(&b.member_id).unwrap().admin);
    assert!(!policy.member(&a.member_id).unwrap().admin);
}

/// Someone on the way who refuses the protocol before any certificate was
/// shown says nothing about the machine: it is unreachable, not too old.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_version_refused_without_a_certificate_should_be_unreachable() {
    let (a, others) = mesh(&["b", "off"]).await;
    let [b, off] = &others[..] else { panic!() };
    let _listening = listen(b, &[&a]).await;
    let between = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = between.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        while let Ok((mut dialed, _)) = between.accept().await {
            let _ = dialed.read(&mut [0u8; 4096]).await;
            // A fatal TLS alert: no_application_protocol.
            let _ = dialed.write_all(&[21, 3, 3, 0, 2, 2, 120]).await;
        }
    });
    a.store.add_peer(&off.member_id, &address).unwrap();
    let route = crate::mesh::monitor::ask_health(&a.engine, &off.member_id).await;
    let error = route.err().unwrap();
    assert_eq!(error.code, codes::PEER_VERSION, "it did say so: {error}");

    let check = a.engine.check_admins(None).await.unwrap();
    assert!(check.needs_update.is_empty(), "{:?}", check.needs_update);
    assert_eq!(check.unreachable, std::slice::from_ref(&off.member_id));
    let added = a.engine.handle_request(add("b", true)).await;
    assert!(
        matches!(added, Response::MeshPolicyResult { .. }),
        "{added:?}"
    );
}

/// The later word wins: a machine stopped while the others are still being
/// asked isn't made an admin after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_stop_while_the_machines_are_asked_should_make_no_admin() {
    let (a, others) = mesh(&["b", "slow"]).await;
    let [b, slow] = &others[..] else { panic!() };
    let _listening = listen(b, &[&a]).await;
    // It takes the connection and never says a word.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = silent.local_addr().unwrap().to_string();
    a.store.add_peer(&slow.member_id, &address).unwrap();
    let (added, stopped) = tokio::join!(a.engine.handle_request(add("b", true)), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let stop = Request::MeshStopAdmin { member: "b".into() };
        a.engine.handle_request(stop).await
    });
    assert!(
        matches!(stopped, Response::MeshPolicyResult { .. }),
        "{stopped:?}"
    );
    assert_eq!(refused(added).0, codes::OP_CONFLICT);
    assert!(!is_admin(&a, &b.member_id));
    let again = a.engine.handle_request(add("b", true)).await;
    assert!(
        matches!(again, Response::MeshPolicyResult { .. }),
        "{again:?}"
    );
}
