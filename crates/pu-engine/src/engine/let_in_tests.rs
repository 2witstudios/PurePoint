use pu_core::identity::MachineIdentity as _;
use pu_core::mesh::join::MeshJoinRequest;
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::{ByAgent, PendingJoin};
use pu_core::protocol::{LetIn, LetInAs, Request, Response};
use pu_core::roles::{Access, Role, Who};
use serde_json::json;

use super::super::Engine;
use crate::principal::Principal;
use crate::roles::PERSON_ONLY;
use crate::test_helpers::{MeshComputer, TestKey, agent_caller, begin_agent};

fn code(response: &Response) -> &str {
    match response {
        Response::Error { code, .. } => code,
        _ => "",
    }
}

/// An agent with `access`, in the project `root`.
fn with(access: Access, root: &str) -> Principal {
    let Principal::Agent(mut agent) = agent_caller("ag-1", root) else {
        unreachable!()
    };
    agent.access = access.into();
    Principal::Agent(agent)
}

/// `on` holds the join of a new phone: its ID.
fn hold(on: &MeshComputer, name: &str) -> String {
    let key = TestKey::generate();
    let now = crate::mesh::unix_now();
    let request = MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), now)
        .unwrap()
        .sign(|bytes| key.sign(bytes))
        .unwrap();
    let canonical = pu_core::mesh::jcs::canonicalize(&serde_json::to_value(&request).unwrap());
    let canonical = String::from_utf8(canonical.unwrap()).unwrap();
    let entry = PendingJoin::new(canonical, &request, &on.member_id, now);
    on.store.pending_add(&entry, now).unwrap().unwrap();
    request.request.member_id
}

fn approve(member: &str) -> Request {
    serde_json::from_value(json!({"type": "mesh_approve", "member": member})).unwrap()
}

async fn shown(engine: &Engine) -> Vec<LetIn> {
    match engine.handle_request(Request::MeshStatus).await {
        Response::MeshResult { let_in, .. } => let_in,
        other => panic!("{other:?}"),
    }
}

fn never_ask(engine: &Engine, on: bool) {
    let set = engine.own_tools().set_never_ask(on, None);
    assert_eq!(code(&set), "", "{set:?}");
}

#[tokio::test]
async fn given_a_person_who_is_never_asked_should_let_only_an_agent_without_a_role_stand_in() {
    let engine = Engine::new();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().to_str().unwrap();
    let under = |who: Who| Access::full().asked_by(who);
    let free = with(under(Who::NoRole), root);
    let everything = "permissions: [read, message, start, terminal_input]";
    let role = Role::parse(everything).unwrap();
    let held = with(role.within(Who::role_here("all"), &Access::full()), root);
    let child = with(
        role.within(Who::role_here("all"), &under(Who::NoRole)),
        root,
    );
    let machine = "m-other".to_string();
    let elsewhere = with(under(Who::NoRoleOn { machine }), root);
    // Nobody knows who typed in the terminal that started the one above it.
    let Principal::Agent(mut typed) = free.clone() else {
        unreachable!()
    };
    typed.agent_id = "ag-typed".into();
    let terminal = crate::principal::Launcher {
        agents: vec![crate::principal::IN_A_TERMINAL.into()],
        ..Default::default()
    };
    engine.note_a_start("ag-0", &terminal, false).unwrap();
    let above = Principal::Agent(crate::principal::AgentCaller {
        agent_id: "ag-0".into(),
        ..typed.clone()
    });
    let above = above.launcher();
    engine.note_a_start("ag-typed", &above, false).unwrap();
    let typed = Principal::Agent(typed);
    let ask = |value| serde_json::from_value::<Request>(value).unwrap();
    let lets_in = [
        json!({"type": "mesh_join", "code": "pu-x"}),
        json!({"type": "mesh_approve", "member": "d-abc123"}),
        json!({"type": "mesh_add_admin", "member": "m-abc123"}),
    ]
    .map(ask);
    let approves =
        json!({"type": "role_approve", "project_root": root, "name": "none", "digest": "x"});
    let approves = ask(approves);
    let never = [
        json!({"type": "mesh_create"}),
        json!({"type": "mesh_recover", "recovery_key": "x"}),
        json!({"type": "mesh_revoke", "member": "m-abc123", "recovery_key": "x"}),
        json!({"type": "computer_trust_set", "trust": "full"}),
        json!({"type": "never_ask_set", "on": false}),
        json!({"type": "mesh_confirm", "members": ["d-abc123"]}),
        json!({"type": "mesh_not_mine", "member": "d-abc123"}),
        json!({"type": "agents_whose"}),
        json!({"type": "agents_say_whose", "mine": ["ag-1"], "not_mine": []}),
        json!({"type": "computer_rule_remove", "id": "cr-1"}),
    ]
    .map(ask);
    let refused = async |who: &Principal, request: &Request| {
        let answer = engine.handle_request_as(who, request.clone()).await;
        let code = code(&answer);
        code == PERSON_ONLY || code == crate::roles::ROLE_REFUSED
    };

    for on in [false, true, false] {
        never_ask(&engine, on);
        for request in lets_in.iter().chain([&approves]) {
            assert_eq!(refused(&free, request).await, !on, "{on}: {request:?}");
            for who in [&held, &child, &elsewhere, &typed] {
                assert!(refused(who, request).await, "{on}: {who:?}: {request:?}");
            }
        }
        for request in &never {
            for who in [&free, &held, &elsewhere] {
                assert!(refused(who, request).await, "{on}: {who:?}: {request:?}");
            }
        }
    }
}

#[tokio::test]
async fn given_an_agent_that_lets_somebody_in_should_show_it_until_they_are_out() {
    let mesh = MeshComputer::create();
    let engine = &mesh.engine;
    never_ask(engine, true);
    let agent = begin_agent(engine, "ag-1");
    let phone = hold(&mesh, "phone-1");
    let by_person = hold(&mesh, "phone-2");

    let failed = engine.handle_request_as(&agent, approve("d-nobody")).await;
    assert_ne!(code(&failed), "");
    let done = engine.handle_request_as(&agent, approve(&phone)).await;
    assert_eq!(code(&done), "", "{done:?}");
    let done = engine.handle_request(approve(&by_person)).await;
    assert_eq!(code(&done), "", "{done:?}");
    let entries = shown(engine).await;
    let [entry] = entries.as_slice() else {
        panic!("{entries:?}");
    };
    assert_eq!((&entry.member, entry.how), (&phone, LetInAs::Member));
    assert_eq!(entry.agent, "ag-1");
    // Only whom the person let in here may answer for them.
    let known = |status: Response| match status {
        Response::MeshResult { known, .. } => known.unwrap(),
        other => panic!("{other:?}"),
    };
    let status = engine.handle_request(Request::MeshStatus).await;
    assert_eq!(known(status), [by_person.as_str()]);
    // It stays there when the person wants to be asked again.
    never_ask(engine, false);
    assert_eq!(shown(engine).await, entries);

    let out = json!({"type": "mesh_revoke", "member": phone});
    let out = engine
        .handle_request(serde_json::from_value(out).unwrap())
        .await;
    assert_eq!(code(&out), "", "{out:?}");
    assert_eq!(shown(engine).await, []);
    let kept = std::fs::read_to_string(mesh.store.dir().join(super::FILE)).unwrap();
    assert_eq!(kept, "[]");
}

/// What the person can't be shown isn't done.
#[tokio::test]
async fn given_no_way_to_write_it_down_should_let_nobody_in() {
    let mesh = MeshComputer::create();
    never_ask(&mesh.engine, true);
    let phone = hold(&mesh, "phone-1");
    std::fs::create_dir(mesh.store.dir().join(super::FILE)).unwrap();
    let agent = begin_agent(&mesh.engine, "ag-1");
    let refused = mesh.engine.handle_request_as(&agent, approve(&phone)).await;
    assert_eq!(code(&refused), "IO_ERROR");
    let policy = mesh.store.policy().unwrap().unwrap();
    assert!(policy.member(&phone).is_none());
    // The person themselves still can.
    let done = mesh.engine.handle_request(approve(&phone)).await;
    assert_eq!(code(&done), "", "{done:?}");
}

/// What the reply says isn't always what became of it.
#[tokio::test]
async fn given_a_step_that_fails_should_show_only_who_is_in() {
    let mesh = MeshComputer::create();
    let engine = &mesh.engine;
    never_ask(engine, true);
    let by = |agent: &str| ByAgent {
        agent: agent.into(),
        agent_name: Some("Build".into()),
    };
    let failed = || Box::new(Response::error("MESH", "no answer"));
    let (first, second) = (by("ag-1"), by("ag-2"));
    let how = LetInAs::Member;

    let phone = hold(&mesh, "phone-1");
    let none: Result<(), _> = engine.letting_in(Some(&first), &phone, how, || Err(failed()));
    assert_eq!(code(&none.unwrap_err()), "MESH");
    assert_eq!(shown(engine).await, []);

    // It was signed, and only then went wrong.
    let entry = mesh.store.pending_get(&phone, crate::mesh::unix_now());
    let request = entry.unwrap().unwrap().request().unwrap();
    let signed: Result<(), _> = engine.letting_in(Some(&first), &phone, how, || {
        let now = crate::mesh::unix_now();
        mesh.store.approve_member(&request, vec![], now).unwrap();
        Err(failed())
    });
    assert!(signed.is_err());
    let entries = shown(engine).await;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].agent, "ag-1");

    // Another that fails later didn't let them in.
    let again: Result<(), _> = engine.letting_in(Some(&second), &phone, how, || Err(failed()));
    assert!(again.is_err());
    assert_eq!(shown(engine).await, entries);

    // Turned off since the agent asked: nothing is signed any more.
    never_ask(engine, false);
    let late: Result<(), _> =
        engine.letting_in(Some(&second), &phone, how, || panic!("it was signed"));
    assert_eq!(code(&late.unwrap_err()), PERSON_ONLY);
    engine.letting_in(None, &phone, how, || Ok(())).unwrap();
    assert_eq!(shown(engine).await, []);
}

/// While a step is under way, a look at the status can't drop its note.
#[tokio::test]
async fn given_a_look_while_somebody_is_let_in_should_keep_their_note() {
    let mesh = MeshComputer::create();
    let engine = &mesh.engine;
    never_ask(engine, true);
    let phone = hold(&mesh, "phone-1");
    let request = mesh.store.pending_get(&phone, crate::mesh::unix_now());
    let request = request.unwrap().unwrap().request().unwrap();
    let by = ByAgent {
        agent: "ag-1".into(),
        agent_name: None,
    };
    let edit = engine.mesh_edits.lock().await;
    engine
        .letting_in(Some(&by), &phone, LetInAs::Member, || {
            assert_eq!(engine.whom_agents_let_in(), []);
            let now = crate::mesh::unix_now();
            mesh.store.approve_member(&request, vec![], now).unwrap();
            Ok(())
        })
        .unwrap();
    drop(edit);
    assert_eq!(shown(engine).await.len(), 1);
}

/// Who is still in the mesh is shown again to a computer that comes back.
#[tokio::test]
async fn given_a_computer_that_leaves_should_keep_whom_its_agents_let_in() {
    let mesh = MeshComputer::create();
    let engine = &mesh.engine;
    never_ask(engine, true);
    let agent = begin_agent(engine, "ag-1");
    let phone = hold(&mesh, "phone-1");
    let done = engine.handle_request_as(&agent, approve(&phone)).await;
    assert_eq!(code(&done), "", "{done:?}");
    let file = mesh.store.dir().join(super::FILE);
    let before = std::fs::read(&file).unwrap();
    let leave = Request::MeshLeave { forget_root: true };
    let left = engine.handle_request_as(&agent, leave).await;
    assert_eq!(code(&left), "", "{left:?}");
    assert_eq!(shown(engine).await, []);
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

/// Without a policy it can read, nobody could be shown whom an agent let in.
#[tokio::test]
async fn given_no_policy_should_let_an_agent_let_nobody_in() {
    let engine = Engine::new();
    never_ask(&engine, true);
    let by = ByAgent {
        agent: "ag-1".into(),
        agent_name: None,
    };
    let how = LetInAs::Member;
    let refused: Result<(), _> =
        engine.letting_in(Some(&by), "d-1", how, || panic!("it was signed"));
    assert_eq!(code(&refused.unwrap_err()), "MESH");
    engine.letting_in(None, "d-1", how, || Ok(())).unwrap();
}
