use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{Request, Response};
use serde_json::json;

use super::{DAMAGED, FILE, NOT_CONFIRMED};
use crate::engine::Engine;
use crate::principal::Principal;
use crate::roles::PERSON_ONLY;
use crate::test_helpers::{TestMesh, agent_caller, confirm};

fn code(response: &Response) -> &str {
    match response {
        Response::Error { code, .. } => code,
        _ => "",
    }
}

fn message(response: &Response) -> &str {
    match response {
        Response::Error { message, .. } => message,
        _ => "",
    }
}

fn id(member: &Principal) -> &str {
    member.peer_member_id().unwrap()
}

fn never_ask(on: bool) -> Request {
    Request::NeverAskSet { on }
}

fn confirms(members: &[&str]) -> Request {
    Request::MeshConfirm {
        members: members.iter().map(|it| (*it).to_owned()).collect(),
    }
}

/// Who is confirmed on `engine`, and who tried.
async fn listed(engine: &Engine) -> (Vec<String>, Vec<String>) {
    match engine.handle_request(Request::MeshStatus).await {
        Response::MeshResult {
            known: Some(known),
            tried,
            ..
        } => (known, tried),
        other => panic!("{other:?}"),
    }
}

fn here(mesh: &TestMesh) -> Engine {
    let engine = Engine::new();
    mesh.install(&engine);
    engine
}

/// The note that an agent of this computer let `member` in.
fn by_an_agent(mesh: &TestMesh, engine: &Engine, member: &str) {
    let mesh_id = mesh.store.policy().unwrap().unwrap().mesh_id;
    let note = json!([{
        "mesh": mesh_id, "member": member, "how": "member", "agent": "ag-1", "at": 1,
    }]);
    std::fs::write(mesh.store.dir().join("let-in.json"), note.to_string()).unwrap();
    let noted = engine.whom_agents_let_in();
    assert_eq!(noted.len(), 1, "{noted:?}");
}

/// What a phone could do that an agent let in while the person was never
/// asked: turn that on again after they turned it off.
#[tokio::test]
async fn given_a_phone_that_an_agent_let_in_should_not_answer_for_the_person() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &["conversation_respond"]);
    let engine = here(&mesh);
    by_an_agent(&mesh, &engine, id(&phone));
    assert_eq!(listed(&engine).await, (vec![], vec![]));

    let refused = engine.handle_request_as(&phone, never_ask(true)).await;
    assert_eq!(code(&refused), NOT_CONFIRMED);
    let name = engine.machine_name(None);
    let says = format!(
        "Confirm phone on {name} first: Settings › Machines & devices, or `pu mesh confirm {}` in a terminal there.",
        id(&phone)
    );
    assert_eq!(message(&refused), says);
    assert!(!engine.own_tools().never_asks());
    // It can see why before it asks, and always say that they are asked.
    let seen = engine
        .handle_request_as(&phone, Request::ComputerTrust)
        .await;
    assert!(
        matches!(&seen, Response::ComputerTrust { confirm_first: Some(first), .. } if *first == says),
        "{seen:?}"
    );
    engine.own_tools().set_never_ask(true, None);
    let off = engine.handle_request_as(&phone, never_ask(false)).await;
    assert!(matches!(off, Response::ComputerTrust { .. }), "{off:?}");
    assert!(!engine.own_tools().never_asks());
    // The person finds it where they are.
    let tried = vec![id(&phone).to_owned()];
    assert_eq!(listed(&engine).await, (vec![], tried.clone()));

    // They confirm it, and it counts at once.
    confirm(&engine, &[id(&phone)]).await;
    assert_eq!(listed(&engine).await, (tried, vec![]));
    let on = engine.handle_request_as(&phone, never_ask(true)).await;
    assert!(
        matches!(
            &on,
            Response::ComputerTrust {
                never_ask: true,
                confirm_first: None,
                ..
            }
        ),
        "{on:?}"
    );
}

/// The one at this computer needs no list, whatever is in it.
#[tokio::test]
async fn given_the_person_at_the_computer_should_count_without_a_list() {
    let mesh = TestMesh::new();
    let engine = here(&mesh);
    std::fs::write(mesh.store.dir().join(FILE), "{").unwrap();
    for on in [true, false] {
        let set = engine.handle_request(never_ask(on)).await;
        assert!(matches!(set, Response::ComputerTrust { .. }), "{set:?}");
    }
    // Nor does one in no mesh.
    let set = Engine::new().handle_request(never_ask(true)).await;
    assert!(matches!(set, Response::ComputerTrust { .. }), "{set:?}");
}

/// What a phone says through a computer passes through that one's hands.
#[tokio::test]
async fn given_a_phone_through_a_computer_should_need_both_confirmed() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    let laptop = mesh.peer("laptop", &[]);
    let engine = here(&mesh);
    let (Principal::Peer(mut through), Principal::Peer(relay)) = (phone.clone(), laptop.clone())
    else {
        unreachable!()
    };
    through.relay = Some(Box::new(relay.cert));
    through.within.person = true;
    let through = Principal::Peer(through);

    let first = |who: &Principal| engine.confirm_first(who).unwrap_or_default();
    assert!(first(&through).starts_with("Confirm phone and laptop on "));
    confirm(&engine, &[id(&phone)]).await;
    assert!(first(&through).starts_with("Confirm laptop on "));
    assert!(engine.may_answer_for_the_person(&through).is_err());
    assert!(engine.may_answer_for_the_person(&phone).is_ok());

    let engine = here(&TestMesh::new());
    assert!(engine.may_answer_for_the_person(&laptop).is_err());
    mesh.install(&engine);
    let other = Engine::new();
    mesh.install(&other);
    std::fs::remove_file(mesh.store.dir().join(FILE)).unwrap();
    confirm(&other, &[id(&laptop)]).await;
    let refused = other.may_answer_for_the_person(&through);
    assert!(message(&refused.unwrap_err()).starts_with("Confirm phone on "));
    confirm(&other, &[id(&phone)]).await;
    assert!(other.may_answer_for_the_person(&through).is_ok());
}

#[tokio::test]
async fn given_several_at_once_should_leave_out_none_that_an_agent_let_in() {
    let mesh = TestMesh::new();
    let [own, mini, other] = ["phone", "mini", "gift"].map(|name| {
        let kind = match name {
            "mini" => MemberKind::Computer,
            _ => MemberKind::Device,
        };
        mesh.member(kind, name, &[])
    });
    let engine = here(&mesh);
    by_an_agent(&mesh, &engine, id(&other));

    let all = confirms(&[id(&own), id(&mini), id(&other)]);
    let refused = engine.handle_request(all).await;
    assert_eq!(code(&refused), "CONFIRM_SINGLY");
    assert!(message(&refused).contains("gift"), "{refused:?}");
    assert_eq!(listed(&engine).await.0, [""; 0]);
    confirm(&engine, &[id(&own), id(&mini)]).await;
    confirm(&engine, &[id(&other)]).await;
    assert_eq!(listed(&engine).await.0.len(), 3);

    // Who they are is said by ID, of members that are in.
    for wrong in [&["phone"][..], &["d-nobody"], &[mesh.me.as_str()], &[]] {
        let refused = engine.handle_request(confirms(wrong)).await;
        assert_ne!(code(&refused), "", "{wrong:?}");
    }

    // Nobody knows whom agents let in: then only one at a time.
    std::fs::write(mesh.store.dir().join("let-in.json"), "{").unwrap();
    std::fs::remove_file(mesh.store.dir().join(FILE)).unwrap();
    let refused = engine
        .handle_request(confirms(&[id(&own), id(&mini)]))
        .await;
    assert_eq!(code(&refused), "CONFIRM_SINGLY");
    confirm(&engine, &[id(&own)]).await;
}

/// Nothing of a list that is damaged counts, and confirming begins a new one.
#[tokio::test]
async fn given_a_list_that_is_gone_or_damaged_should_know_nobody_until_confirmed() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    let mini = mesh.peer("mini", &[]);
    let engine = here(&mesh);
    let both = [id(&phone), id(&mini)];
    let file = mesh.store.dir().join(FILE);
    confirm(&engine, &both).await;
    let good = std::fs::read_to_string(&file).unwrap();
    // It is still there for the next daemon.
    assert_eq!(listed(&here(&mesh)).await.0.len(), 2);

    std::fs::remove_file(&file).unwrap();
    assert_eq!(listed(&here(&mesh)).await.0, [""; 0]);
    std::fs::write(&file, &good[1..]).unwrap();
    let engine = here(&mesh);
    assert_eq!(listed(&engine).await.0, [""; 0]);
    confirm(&engine, &[id(&mini)]).await;
    assert_eq!(listed(&engine).await.0, [id(&mini)]);
    let aside = std::fs::read_to_string(mesh.store.dir().join(DAMAGED)).unwrap();
    assert_eq!(aside, good[1..]);

    // One that was let in again since has another certificate.
    let entry = mesh.store.policy().unwrap().unwrap();
    let serial = &entry.member(id(&mini)).unwrap().cert_serial;
    let kept = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, kept.replace(serial.as_str(), "0f")).unwrap();
    assert_eq!(listed(&engine).await.0, [""; 0]);
}

#[tokio::test]
async fn given_a_member_that_goes_should_take_it_off_and_a_leave_should_keep_the_rest() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    let mini = mesh.peer("mini", &[]);
    let engine = here(&mesh);
    confirm(&engine, &[id(&phone), id(&mini)]).await;
    let revoke = json!({"type": "mesh_revoke", "member": id(&phone)});
    let revoke = serde_json::from_value(revoke).unwrap();
    let revoked = engine.handle_request(revoke).await;
    assert_eq!(code(&revoked), "", "{revoked:?}");
    assert_eq!(listed(&engine).await.0, [id(&mini)]);
    assert!(engine.may_answer_for_the_person(&phone).is_err());

    // An agent may have it leave, which begins no new list.
    let file = mesh.store.dir().join(FILE);
    let before = std::fs::read(&file).unwrap();
    let agent = agent_caller("ag-1", "/nowhere");
    let leave = Request::MeshLeave { forget_root: true };
    let left = engine.handle_request_as(&agent, leave).await;
    assert_eq!(code(&left), "", "{left:?}");
    assert_eq!(listed(&engine).await.0, [""; 0]);
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

/// Not even while the person is never asked, which is when an agent could let
/// a phone of its own in.
#[tokio::test]
async fn given_anybody_but_the_person_here_should_not_confirm() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &["conversation_respond"]);
    let mini = mesh.peer("mini", &["spawn", "conversation_respond"]);
    let engine = here(&mesh);
    engine.own_tools().set_never_ask(true, None);
    let ask = confirms(&[id(&phone)]);
    let agent = agent_caller("ag-1", "/nowhere");
    let refused = engine.handle_request_as(&agent, ask.clone()).await;
    assert_eq!(code(&refused), PERSON_ONLY);
    for peer in [&phone, &mini] {
        let refused = engine.authorize_request(peer, &ask).await;
        assert!(refused.is_err(), "{peer:?}");
    }
    assert_eq!(listed(&engine).await.0, [""; 0]);
}

fn not_mine(member: &Principal) -> Request {
    Request::MeshNotMine {
        member: id(member).to_owned(),
    }
}

/// Taking it back leaves it in the mesh. It isn't offered again, and the
/// person can still say that it is theirs.
#[tokio::test]
async fn given_a_phone_that_is_not_theirs_any_more_should_answer_nothing_and_not_be_offered() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &["conversation_respond"]);
    let engine = here(&mesh);
    let mine = vec![id(&phone).to_owned()];
    confirm(&engine, &[id(&phone)]).await;
    let on = engine.handle_request_as(&phone, never_ask(true)).await;
    assert!(matches!(on, Response::ComputerTrust { .. }), "{on:?}");

    let taken = engine.handle_request(not_mine(&phone)).await;
    assert!(
        matches!(&taken, Response::MeshResult { known: Some(known), policy: Some(policy), .. }
            if known.is_empty() && policy.member(id(&phone)).is_some()),
        "{taken:?}"
    );
    let refused = engine.handle_request_as(&phone, never_ask(true)).await;
    assert_eq!(code(&refused), NOT_CONFIRMED);
    assert_eq!(listed(&engine).await, (vec![], vec![]));
    // Nor after a restart.
    assert_eq!(listed(&here(&mesh)).await, (vec![], vec![]));

    confirm(&engine, &[id(&phone)]).await;
    assert_eq!(listed(&engine).await, (mine, vec![]));
}

/// Before anybody confirmed it.
#[tokio::test]
async fn given_a_phone_the_person_does_not_know_should_not_be_offered_again() {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &["conversation_respond"]);
    let engine = here(&mesh);
    let refused = engine.handle_request_as(&phone, never_ask(true)).await;
    assert_eq!(code(&refused), NOT_CONFIRMED);
    assert_eq!(listed(&engine).await.1, [id(&phone)]);
    engine.handle_request(not_mine(&phone)).await;
    assert_eq!(listed(&engine).await, (vec![], vec![]));

    let nobody = Request::MeshNotMine {
        member: "d-nobody".into(),
    };
    let refused = engine.handle_request(nobody).await;
    assert_eq!(code(&refused), "MESH_MEMBER_NOT_FOUND");
}

/// The person is asked once, and only while they said nothing of anybody.
#[tokio::test]
async fn given_a_mesh_nobody_was_asked_about_should_ask_once_whose_it_is() {
    let asks = async |engine: &Engine| match engine.handle_request(Request::MeshStatus).await {
        Response::MeshResult { ask_whose, .. } => ask_whose,
        other => panic!("{other:?}"),
    };
    // Nobody else is in it.
    let alone = here(&TestMesh::new());
    assert!(!asks(&alone).await);

    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", &["status"]);
    let engine = here(&mesh);
    assert!(asks(&engine).await);
    assert!(engine.subscribe_mesh().admins.ask_whose);
    // "Later" is for good.
    let later = engine.handle_request(Request::MeshAskedWhose).await;
    assert!(matches!(later, Response::MeshResult { .. }), "{later:?}");
    assert!(!asks(&engine).await);
    assert!(!asks(&here(&mesh)).await);

    // What they said of one says enough.
    for said in [not_mine(&phone), confirms(&[id(&phone)])] {
        std::fs::remove_file(mesh.store.dir().join(super::ASKED)).unwrap_or_default();
        engine.handle_request(said).await;
        assert!(!asks(&engine).await);
    }
}
