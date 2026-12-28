//! C46 on the computer holding a join (Rev 2.8.5 ruling 23): an admin's
//! claim and its decision, checked against the pin and the request held.

use pu_core::identity::MachineIdentity as _;
use pu_core::mesh::join::{JoinBundle, MeshJoinRequest, SignedJoinRequest};
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::{PendingJoin, PendingOutcome};
use pu_core::protocol::{Request, Response};

use crate::engine_state::codes::OP_CONFLICT;
use crate::test_helpers::{MeshComputer, TestKey, unchecked_peer};

fn now() -> i64 {
    crate::mesh::unix_now()
}

fn device(key: &TestKey) -> SignedJoinRequest {
    named(key, "phone")
}

fn named(key: &TestKey, name: &str) -> SignedJoinRequest {
    MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), now())
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap()
}

/// `holder` holds `request`'s join, as `pu-enroll/1` would leave it.
fn hold(holder: &MeshComputer, request: &SignedJoinRequest) {
    let canonical = String::from_utf8(
        pu_core::mesh::jcs::canonicalize(&serde_json::to_value(request).unwrap()).unwrap(),
    )
    .unwrap();
    let entry = PendingJoin::new(canonical, request, &holder.member_id, now());
    holder.store.pending_add(&entry, now()).unwrap().unwrap();
}

async fn ask(on: &MeshComputer, from: &MeshComputer, request: Request) -> Response {
    on.engine
        .handle_mesh_devices(&unchecked_peer(&from.member_id), request)
        .await
}

fn code(response: &Response) -> &str {
    match response {
        Response::Error { code, .. } => code,
        _ => "",
    }
}

fn ok(response: &Response) {
    assert!(matches!(response, Response::Ok), "{response:?}");
}

fn deliver(member: &str, bundle: Option<JoinBundle>) -> Request {
    Request::MeshJoinDeliver {
        member: member.into(),
        bundle,
    }
}

fn outcome(holder: &MeshComputer, member: &str) -> Option<PendingOutcome> {
    holder
        .store
        .pending_get(member, now())
        .unwrap()
        .and_then(|entry| entry.outcome)
}

/// `c` is an admin too, from `a`'s paper key (a new admin epoch), in the
/// policy `b` holds.
async fn second_admin(a: &MeshComputer, b: &MeshComputer, c: &MeshComputer) {
    let envelope = c.recover(a);
    c.engine.invalidate_mesh_edge();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();
}

#[tokio::test]
async fn given_a_claim_should_hand_over_the_request_and_keep_other_admins_out() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let d = MeshComputer::join(&a, "d");
    second_admin(&a, &b, &c).await;
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    let claim = || Request::MeshJoinClaim {
        member: member.clone(),
    };
    assert_ne!(code(&ask(&b, &a, claim()).await), "", "nothing held yet");
    hold(&b, &request);

    // Rev 2.8.6 ruling 29: a computer that isn't an admin decides nothing,
    // whatever it was granted.
    assert_eq!(code(&ask(&b, &d, claim()).await), "not_granted");
    assert_eq!(
        code(&ask(&b, &d, deliver(&member, None)).await),
        "not_granted"
    );

    let claimed = ask(&b, &a, claim()).await;
    assert!(
        matches!(&claimed, Response::MeshJoinClaimResult { request: held } if *held == request),
        "{claimed:?}"
    );
    assert_eq!(code(&ask(&b, &c, claim()).await), OP_CONFLICT);
    assert_eq!(
        code(&ask(&b, &c, deliver(&member, None)).await),
        OP_CONFLICT,
        "only the claiming admin decides"
    );
    assert_eq!(outcome(&b, &member), None);

    ok(&ask(&b, &a, deliver(&member, None)).await);
    assert_eq!(outcome(&b, &member), Some(PendingOutcome::Refused));
    assert_eq!(
        code(&ask(&b, &a, deliver(&member, None)).await),
        OP_CONFLICT,
        "decided once"
    );
}

/// Rev 2.8.6 ruling 29: a device is never granted `mesh_join`, and only a
/// computer announces a join.
#[tokio::test]
async fn given_a_device_should_neither_get_mesh_join_nor_announce() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    hold(&a, &request);
    let approved = a
        .engine
        .handle_request(Request::MeshApprove {
            member: member.clone(),
            preset: None,
            ops: Some(vec!["status".into(), "mesh_join".into()]),
            to: None,
            admin: false,
            anyway: false,
        })
        .await;
    assert_ne!(code(&approved), "", "{approved:?}");
    assert_eq!(outcome(&a, &member), None, "still open");

    // A device's certificate is refused even under a roster computer's ID
    // (the kind is checked, not only the roster); the computer's is kept.
    let announce = |kind: MemberKind| {
        let mut peer = unchecked_peer(&b.member_id);
        if let crate::principal::Principal::Peer(context) = &mut peer {
            context.cert.kind = kind;
        }
        let engine = a.engine.clone();
        async move {
            engine
                .handle_mesh_devices(
                    &peer,
                    Request::MeshJoinAnnounce {
                        member_id: "d-other".into(),
                        name: "x".into(),
                        at: now(),
                        expires_at: now() + 60,
                        needs_update: false,
                    },
                )
                .await
        }
    };
    let refused = announce(MemberKind::Device).await;
    assert_ne!(code(&refused), "", "{refused:?}");
    ok(&announce(MemberKind::Computer).await);
}

/// The holder checks an approval against its own pin and the request it
/// holds: another root, another device's certificate, or a policy that
/// doesn't list the device are refused, and the join stays open.
#[tokio::test]
async fn given_a_delivered_approval_should_hold_only_for_the_pinned_root_and_this_request() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    hold(&b, &request);
    let refused = |response: &Response| {
        assert!(matches!(response, Response::Error { .. }), "{response:?}");
    };

    let elsewhere = MeshComputer::create();
    let (foreign, _) = elsewhere
        .store
        .approve_member(&request, Vec::new(), now())
        .unwrap();
    refused(&ask(&b, &a, deliver(&member, Some(foreign))).await);

    let (other, _) = a
        .store
        .approve_member(&named(&TestKey::generate(), "tablet"), Vec::new(), now())
        .unwrap();
    refused(&ask(&b, &a, deliver(&member, Some(other))).await);

    let (mut stale, _) = a.store.approve_member(&request, Vec::new(), now()).unwrap();
    stale.policy_envelope = b.store.envelope().unwrap().unwrap();
    refused(&ask(&b, &a, deliver(&member, Some(stale))).await);
    assert_eq!(outcome(&b, &member), None, "still open");

    let (bundle, _) = a.store.approve_member(&request, Vec::new(), now()).unwrap();
    ok(&ask(&b, &a, deliver(&member, Some(bundle.clone()))).await);
    assert_eq!(
        outcome(&b, &member),
        Some(PendingOutcome::Approved {
            bundle: Box::new(bundle)
        })
    );
    assert!(
        b.engine.mesh_policy().unwrap().member(&member).is_some(),
        "the holder applied the policy"
    );
}

#[tokio::test]
async fn given_an_announcement_should_be_kept_on_an_admin_only() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let announce = || Request::MeshJoinAnnounce {
        member_id: "d-x".into(),
        name: "phone".into(),
        at: now(),
        expires_at: now() + 600,
        needs_update: false,
    };
    ok(&ask(&a, &b, announce()).await);
    assert_ne!(code(&ask(&b, &a, announce()).await), "");
    let listed = a.engine.handle_request(Request::MeshPending).await;
    assert!(
        matches!(&listed, Response::MeshPendingResult { pending }
            if pending.len() == 1 && pending[0].via == b.member_id),
        "{listed:?}"
    );
}

/// The invite names this computer, its root and a live token, and only
/// while it lives is `pu-enroll/1` offered.
#[tokio::test]
async fn given_an_invite_should_name_this_computer_and_its_root() {
    use crate::mesh::edge::{Limits, ListenConfig, Listener};
    let a = MeshComputer::create();
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: std::time::Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    a.engine.set_mesh_listener_for_test(listener);
    assert!(!a.engine.mesh_enrolment().invite_live(now()));
    let reply = a
        .engine
        .handle_request(Request::MeshInvite {
            r#for: MemberKind::Device,
        })
        .await;
    let Response::MeshInviteResult {
        payload,
        expires_at,
    } = reply
    else {
        panic!("{reply:?}");
    };
    let invite = pu_core::mesh::invite::Invite::parse(&payload, now()).unwrap();
    assert_eq!(invite.computer, a.member_id);
    assert_eq!(invite.name, "a");
    assert_eq!(invite.endpoints, vec![address.to_string()]);
    assert_eq!(invite.expires_at, expires_at);
    assert_eq!(
        invite.root_sha256,
        pu_core::mesh::invite::root_sha256(&a.store.pinned_root().unwrap().unwrap())
    );
    assert!(a.engine.mesh_enrolment().invite_live(now()));
    assert_eq!(
        a.engine.mesh_enrolment().spend(&invite.token, now()),
        Ok(MemberKind::Device)
    );

    // V8: for a machine, a code instead of a QR.
    let reply = a
        .engine
        .handle_request(Request::MeshInvite {
            r#for: MemberKind::Computer,
        })
        .await;
    let Response::MeshInviteResult {
        payload,
        expires_at,
    } = reply
    else {
        panic!("{reply:?}");
    };
    let code = pu_core::mesh::join_code::JoinCode::parse(&payload, now()).unwrap();
    assert_eq!(code.computer, a.member_id);
    assert_eq!(code.endpoints, vec![address.to_string()]);
    assert_eq!(code.expires_at, expires_at);
    assert_eq!(
        pu_core::mesh::root::hex(&code.root_sha256),
        invite.root_sha256
    );
    assert_eq!(
        a.engine.mesh_enrolment().spend(&code.token, now()),
        Ok(MemberKind::Computer)
    );
}

/// #578 code review 3: a refused or never-sent delivery takes the approval
/// back; one sent with no answer may have arrived, so it stays.
#[test]
fn given_a_delivery_result_should_take_back_only_what_never_arrived() {
    use super::{Delivery, delivery};
    use crate::mesh::peer::PeerError;
    let lost = || PeerError::new("PEER_UNREACHABLE", "x");
    assert!(matches!(delivery(Ok(Response::Ok)), Delivery::Done));
    let refused = Response::Error {
        code: OP_CONFLICT.into(),
        message: "x".into(),
        detail: None,
    };
    assert!(matches!(delivery(Ok(refused)), Delivery::Failed(_)));
    assert!(matches!(
        delivery(Err((lost(), false))),
        Delivery::Failed(_)
    ));
    assert!(matches!(
        delivery(Err((lost(), true))),
        Delivery::Unconfirmed(_)
    ));
}

/// #578 code review 7: the holder applies an approval's policy as it
/// applies any, so a revocation it carries closes the revoked member's
/// sessions there.
#[tokio::test]
async fn given_an_approval_carrying_a_revocation_should_act_on_it() {
    use crate::mesh::sessions::{Caps, Direction};
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let mut session = b
        .engine
        .mesh_sessions()
        .register_now(&c.member_id, Direction::Outbound, "x", 1, Caps::default())
        .unwrap();
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    hold(&b, &request);
    // B never hears of the revocation, only of the approval after it.
    a.store.revoke(&c.member_id, "lost", None, now()).unwrap();
    let (bundle, _) = a.store.approve_member(&request, Vec::new(), now()).unwrap();

    ok(&ask(&b, &a, deliver(&member, Some(bundle))).await);

    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(1), session.closed())
            .await
            .unwrap(),
        crate::engine_state::codes::REVOKED
    );
}

/// #578 code review 8: a join another admin decided leaves this admin's
/// list once the policy says so.
#[tokio::test]
async fn given_a_join_decided_elsewhere_should_leave_the_pending_list() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    assert!(
        a.engine
            .join_announced(&member, "phone", now(), now() + 600, &b.member_id, false)
    );
    let listed = |response: Response| match response {
        Response::MeshPendingResult { pending } => pending.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        listed(a.engine.handle_request(Request::MeshPending).await),
        1
    );
    // Another admin signed it in (the same root, so the same roster).
    a.store.approve_member(&request, Vec::new(), now()).unwrap();
    a.engine.invalidate_mesh_edge();
    assert_eq!(
        listed(a.engine.handle_request(Request::MeshPending).await),
        0
    );
    let approved = a
        .engine
        .handle_request(Request::MeshApprove {
            member,
            preset: None,
            ops: None,
            to: None,
            admin: false,
            anyway: false,
        })
        .await;
    assert_ne!(code(&approved), "", "{approved:?}");
}

/// A claim keeps other admins out for a while, so it isn't taken for an
/// approval that can't be signed. Here the holder can't be reached, which only
/// one that gets to it hears.
#[tokio::test]
async fn given_a_name_no_machine_has_should_refuse_it_before_the_holder_is_asked() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let member = device(&TestKey::generate()).request.member_id;
    let (at, until) = (now(), now() + 600);
    let held = (a.engine).join_announced(&member, "phone", at, until, &b.member_id, false);
    assert!(held);
    let approve = async |to: &str| {
        let approve = Request::MeshApprove {
            member: member.clone(),
            preset: None,
            ops: None,
            to: Some(to.into()),
            admin: false,
            anyway: false,
        };
        match a.engine.handle_request(approve).await {
            Response::Error { message, .. } => message,
            other => panic!("{other:?}"),
        }
    };
    let unknown = approve("nobody").await;
    assert!(unknown.contains("nobody"), "{unknown}");
    let known = approve("b").await;
    assert!(!known.contains("nobody"), "{known}");
    assert_ne!(known, unknown);
}

fn machine(key: &dyn pu_core::identity::MachineIdentity, name: &str) -> SignedJoinRequest {
    MeshJoinRequest::new(MemberKind::Computer, name, key.public_key_spki(), now())
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap()
}

/// V5.1: a machine is a full member. A preset, ops or a target would limit
/// nothing beside the mesh's own grant, so each is refused and nothing signed.
#[tokio::test]
async fn given_a_machine_should_refuse_a_limit_and_give_it_full_use() {
    use pu_core::mesh::policy::{effective_grants, presets};
    use pu_core::mesh::root::{from_pem, mesh_id_of_root, verify_member};
    let a = MeshComputer::create();
    let request = machine(&*TestKey::generate(), "box");
    let member = request.request.member_id.clone();
    hold(&a, &request);
    let approve =
        |preset: Option<&str>, ops: Option<&str>, to: Option<&str>| Request::MeshApprove {
            member: member.clone(),
            preset: preset.map(str::to_string),
            ops: ops.map(|op| vec![op.to_string()]),
            to: to.map(str::to_string),
            admin: false,
            anyway: false,
        };
    let before = a.store.policy().unwrap().unwrap().version;
    for limit in [
        approve(Some("view"), None, None),
        approve(None, Some("status"), None),
        approve(None, None, Some(a.member_id.as_str())),
    ] {
        let refused = a.engine.handle_request(limit).await;
        assert_eq!(code(&refused), "INVALID_ARGUMENT", "{refused:?}");
    }
    assert_eq!(a.store.policy().unwrap().unwrap().version, before);

    let approved = a.engine.handle_request(approve(None, None, None)).await;
    assert_eq!(code(&approved), "", "{approved:?}");
    let Some(PendingOutcome::Approved { bundle }) = outcome(&a, &member) else {
        panic!("not approved");
    };
    let root = from_pem("CERTIFICATE", &bundle.root_cert_pem).unwrap();
    let cert = from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap();
    let cert = verify_member(&root, &cert, &mesh_id_of_root(&root).unwrap(), now()).unwrap();
    let policy = a.store.policy().unwrap().unwrap();
    let may: Vec<String> = effective_grants(&policy, &cert, &a.member_id, now())
        .expect("not an admin")
        .into_iter()
        .map(|granted| granted.op)
        .collect();
    for op in presets::ops("manage").unwrap() {
        assert!(may.contains(&op), "{op}: {may:?}");
    }
}

/// V8: a machine that left comes back as what it was, and the pending list
/// says so before an admin approves it.
#[tokio::test]
async fn given_a_machine_that_was_in_the_mesh_should_say_what_it_was() {
    use pu_core::protocol::PendingReturn;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let d = MeshComputer::join(&a, "d");
    let c = MeshComputer::join(&a, "c");
    second_admin(&a, &b, &c).await;
    for (computer, name) in [(&c, "c"), (&d, "d")] {
        let key = computer.engine.machine_identity().unwrap().unwrap();
        hold(&b, &machine(key.as_ref(), name));
    }
    hold(&b, &machine(&*TestKey::generate(), "new"));
    let Response::MeshPendingResult { pending } =
        b.engine.handle_request(Request::MeshPending).await
    else {
        panic!("no pending list");
    };
    let mut said: Vec<_> = pending
        .iter()
        .map(|p| (p.name.as_str(), p.returning))
        .collect();
    said.sort_by_key(|(name, _)| *name);
    assert_eq!(
        said,
        [
            ("c", Some(PendingReturn::Admin)),
            ("d", Some(PendingReturn::Member)),
            ("new", None)
        ]
    );
}

/// #578 code review 2: two approvals of one join at once sign it once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_approvals_of_one_join_should_sign_it_once() {
    let a = MeshComputer::create();
    let request = device(&TestKey::generate());
    let member = request.request.member_id.clone();
    hold(&a, &request);
    let before = a.store.policy().unwrap().unwrap().version;
    let approve = || {
        let engine = a.engine.clone();
        let member = member.clone();
        tokio::spawn(async move {
            engine
                .handle_request(Request::MeshApprove {
                    member,
                    preset: None,
                    ops: None,
                    to: None,
                    admin: false,
                    anyway: false,
                })
                .await
        })
    };
    let (one, two) = (approve(), approve());
    let answers = [one.await.unwrap(), two.await.unwrap()];
    let signed = answers
        .iter()
        .filter(|r| matches!(r, Response::MeshPolicyResult { .. }))
        .count();
    assert_eq!(signed, 1, "{answers:?}");
    assert_eq!(a.store.policy().unwrap().unwrap().version, before + 1);
}

/// MESH-ISSUE.23: revoking an admin changes the admin set, which only the
/// paper recovery key signs. Without it the daemon answers
/// `RECOVERY_KEY_NEEDED`; with it the admin is out of the set and the roster.
#[tokio::test]
async fn given_an_admin_to_revoke_should_take_the_paper_key() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    second_admin(&a, &b, &c).await;
    a.learn(&c).await;
    let revoke = |recovery_key: Option<String>| Request::MeshRevoke {
        member: c.member_id.clone(),
        reason: Some("lost".into()),
        recovery_key,
        keep: Vec::new(),
        drop: Vec::new(),
    };
    let refused = a.engine.handle_request(revoke(None)).await;
    assert_eq!(
        code(&refused),
        crate::engine_state::codes::RECOVERY_KEY_NEEDED,
        "{refused:?}"
    );
    let wrong = a
        .engine
        .handle_request(revoke(Some("AAAAA-AAAAA".into())))
        .await;
    assert_ne!(code(&wrong), "", "a wrong paper key revokes nothing");
    let is_admin = |policy: &pu_core::mesh::policy::Policy| {
        policy
            .members
            .iter()
            .any(|m| m.id == c.member_id && m.admin)
    };
    assert!(is_admin(&a.store.policy().unwrap().unwrap()));

    let revoked = a.engine.handle_request(revoke(a.paper.clone())).await;
    assert!(
        matches!(revoked, Response::MeshPolicyResult { .. }),
        "{revoked:?}"
    );
    let policy = a.store.policy().unwrap().unwrap();
    assert!(!is_admin(&policy));
    assert_eq!(policy.admin_epoch, 3, "created at 1, recovered at 2");
    assert!(
        policy
            .revoked
            .iter()
            .any(|r| r.id.as_deref() == Some(c.member_id.as_str()))
    );
}
