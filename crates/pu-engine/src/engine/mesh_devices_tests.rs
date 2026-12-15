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

#[tokio::test]
async fn given_a_claim_should_hand_over_the_request_and_keep_other_admins_out() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    let request = device(&TestKey::new());
    let member = request.request.member_id.clone();
    let claim = || Request::MeshJoinClaim {
        member: member.clone(),
    };
    assert_ne!(code(&ask(&b, &a, claim()).await), "", "nothing held yet");
    hold(&b, &request);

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

/// The holder checks an approval against its own pin and the request it
/// holds: another root, another device's certificate, or a policy that
/// doesn't list the device are refused, and the join stays open.
#[tokio::test]
async fn given_a_delivered_approval_should_hold_only_for_the_pinned_root_and_this_request() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let request = device(&TestKey::new());
    let member = request.request.member_id.clone();
    hold(&b, &request);
    let refused = |response: &Response| {
        assert!(matches!(response, Response::Error { .. }), "{response:?}");
    };

    let elsewhere = MeshComputer::create();
    let (foreign, _) = elsewhere
        .store
        .approve_device(&request, Vec::new(), now())
        .unwrap();
    refused(&ask(&b, &a, deliver(&member, Some(foreign))).await);

    let (other, _) = a
        .store
        .approve_device(&named(&TestKey::new(), "tablet"), Vec::new(), now())
        .unwrap();
    refused(&ask(&b, &a, deliver(&member, Some(other))).await);

    let (mut stale, _) = a.store.approve_device(&request, Vec::new(), now()).unwrap();
    stale.policy_envelope = b.store.envelope().unwrap().unwrap();
    refused(&ask(&b, &a, deliver(&member, Some(stale))).await);
    assert_eq!(outcome(&b, &member), None, "still open");

    let (bundle, _) = a.store.approve_device(&request, Vec::new(), now()).unwrap();
    ok(&ask(&b, &a, deliver(&member, Some(bundle.clone()))).await);
    assert_eq!(
        outcome(&b, &member),
        Some(PendingOutcome::Approved { bundle })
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
    };
    ok(&ask(&a, &b, announce()).await);
    assert_ne!(code(&ask(&b, &a, announce()).await), "");
    let listed = a.engine.handle_request(Request::MeshDevicePending).await;
    assert!(
        matches!(&listed, Response::MeshDevicePendingResult { pending }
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
    let reply = a.engine.handle_request(Request::MeshDeviceInvite).await;
    let Response::MeshDeviceInviteResult {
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
    assert!(a.engine.mesh_enrolment().spend(&invite.token, now()));
}
