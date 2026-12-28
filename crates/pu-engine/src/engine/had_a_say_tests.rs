use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{Request, Response};
use pu_core::roles::Access;
use serde_json::{Value, json};

use super::{DAMAGED, FILE, told};
use crate::engine::Engine;
use crate::engine::confirmed::NOT_CONFIRMED;
use crate::principal::{AgentCaller, IN_A_TERMINAL, Launcher, Principal};
use crate::roles::PERSON_ONLY;
use crate::test_helpers::{TestMesh, agent_caller, confirm};

const OPS: &[&str] = &[
    "spawn",
    "input",
    "conversation_send",
    "conversation_submit",
    "conversation_submit_steered",
    "conversation_respond",
    "agent_trigger_add",
    "agent_trigger_update",
    "agent_trigger_set",
];

fn ask(value: Value) -> Request {
    serde_json::from_value(value).unwrap()
}

fn id(member: &Principal) -> &str {
    member.peer_member_id().unwrap()
}

fn agent(id: &str) -> AgentCaller {
    let Principal::Agent(agent) = agent_caller(id, "/nowhere") else {
        unreachable!()
    };
    agent
}

fn started_by(id: &str, by: &Principal) -> AgentCaller {
    let by = by.launcher();
    let access = Access::without_a_role(None).within(&by.above());
    AgentCaller {
        started_by: by.agents,
        access: access.into(),
        ..agent(id)
    }
}

/// `phone`, as `computer` passes on what it asks.
fn through(phone: &Principal, computer: &Principal) -> Principal {
    let (Principal::Peer(mut phone), Principal::Peer(computer)) = (phone.clone(), computer.clone())
    else {
        unreachable!()
    };
    phone.relay = Some(Box::new(computer.cert));
    Principal::Peer(phone)
}

/// A computer whose person is never asked, a phone and a laptop.
fn here() -> (TestMesh, Engine, Principal, Principal) {
    let mesh = TestMesh::new();
    let phone = mesh.member(MemberKind::Device, "phone", OPS);
    let laptop = mesh.peer("laptop", OPS);
    let engine = again(&mesh);
    (mesh, engine, phone, laptop)
}

/// A daemon that starts on what is there.
fn again(mesh: &TestMesh) -> Engine {
    let engine = Engine::new();
    mesh.install(&engine);
    engine.own_tools().set_never_ask(true, None);
    engine
}

/// The code and the sentence an agent gets that may not stand in, or nothing.
fn refused(engine: &Engine, agent: &AgentCaller) -> (String, String) {
    match engine.stands_in(agent) {
        Ok(true) => Default::default(),
        Ok(false) => ("no".into(), String::new()),
        Err(refused) => match *refused {
            Response::Error { code, message, .. } => (code, message),
            other => panic!("{other:?}"),
        },
    }
}

fn no_error(response: &Response) {
    assert!(!matches!(response, Response::Error { .. }), "{response:?}");
}

fn send(to: &str) -> Request {
    ask(json!({"type": "conversation_send", "agent_id": to, "text": "hello"}))
}

/// Nothing can be written in the place of the file.
fn block(mesh: &TestMesh) {
    let file = mesh.store.dir().join(FILE);
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir(&file).unwrap();
}

#[test]
fn given_a_request_should_know_whom_it_puts_something_to() {
    let trigger = json!({"event": "turn_finished", "repeat": "once",
        "action": {"kind": "send", "message": {"text": "go on"}}});
    let of = |kind: &str, more: Value| {
        let mut request = json!({"type": kind, "agent_id": "ag-1", "project_root": "/p"});
        let more = more.as_object().unwrap().clone();
        request.as_object_mut().unwrap().extend(more);
        ask(request)
    };
    for (kind, more) in [
        ("conversation_send", json!({"text": "x"})),
        (
            "conversation_submit",
            json!({"text": "x", "request_id": "r"}),
        ),
        (
            "conversation_submit_steered",
            json!({"text": "x", "request_id": "r"}),
        ),
        (
            "conversation_respond",
            json!({"request_id": "r", "decision": {}}),
        ),
        (
            "conversation_action",
            json!({"action": {"type": "implement_plan", "item_id": "i"}}),
        ),
        ("input", json!({"data": "78", "submit": false})),
        ("input", json!({"data": "78", "submit": true})),
        ("agent_trigger_add", json!({"triggers": [trigger]})),
        ("agent_trigger_add_preset", json!({"name": "x"})),
        (
            "agent_trigger_update",
            json!({"trigger_id": "t", "trigger": trigger}),
        ),
        (
            "agent_trigger_set",
            json!({"trigger_id": "t", "state": "on"}),
        ),
        (
            "agent_trigger_set",
            json!({"trigger_id": "t", "state": "resume"}),
        ),
        ("agent_pr_subscribe", json!({})),
        ("conversation_set_mode", json!({"mode": "auto"})),
        (
            "conversation_set_setting",
            json!({"setting_id": "sandbox", "value": "full"}),
        ),
        ("rename", json!({"name": "x"})),
    ] {
        assert_eq!(told(&of(kind, more)), Some("ag-1"), "{kind}");
    }
    for (kind, more) in [
        (
            "agent_trigger_set",
            json!({"trigger_id": "t", "state": "off"}),
        ),
        ("agent_trigger_remove", json!({"trigger_id": "t"})),
        ("conversation_interrupt", json!({})),
        ("conversation_get", json!({})),
        ("suspend", json!({"target": {"agent": "ag-1"}})),
    ] {
        assert_eq!(told(&of(kind, more)), None, "{kind}");
    }
}

#[tokio::test]
async fn given_somebody_elsewhere_behind_an_agent_should_let_it_stand_in_only_if_confirmed() {
    let (mesh, engine, phone, laptop) = here();
    let passed_on = through(&phone, &laptop);
    assert_eq!(refused(&engine, &agent("ag-desk")), Default::default());

    // Started from there, it itself or one above it, before and after a
    // restart.
    for engine in [&engine, &again(&mesh)] {
        for by in [&phone, &passed_on] {
            let first = started_by("ag-1", by);
            let child = started_by("ag-2", &Principal::Agent(first.clone()));
            for agent in [first, child] {
                let (code, says) = refused(engine, &agent);
                assert_eq!(code, NOT_CONFIRMED, "{agent:?}");
                assert!(says.contains("Tell them: Confirm phone"), "{says}");
            }
        }
        // Confirming a computer lets nobody stand in that it started.
        let first = started_by("ag-1", &laptop);
        let child = started_by("ag-2", &Principal::Agent(first.clone()));
        for agent in [first, child] {
            let (code, says) = refused(engine, &agent);
            assert_eq!(code, PERSON_ONLY, "{agent:?}");
            assert!(says.starts_with("you were started from laptop, "), "{says}");
            assert!(!says.contains("onfirm"), "{says}");
        }
    }
    confirm(&engine, &[id(&phone)]).await;
    assert_eq!(
        refused(&engine, &started_by("ag-1", &phone)),
        Default::default()
    );
    let (_, says) = refused(&engine, &started_by("ag-1", &passed_on));
    assert!(says.contains("Tell them: Confirm laptop on "), "{says}");
    confirm(&engine, &[id(&laptop)]).await;
    assert_eq!(
        refused(&engine, &started_by("ag-1", &passed_on)),
        Default::default()
    );
    assert_eq!(
        refused(&engine, &started_by("ag-1", &laptop)).0,
        PERSON_ONLY
    );

    // One that left can't be confirmed.
    let mut gone = agent("ag-1");
    gone.started_by = vec!["d-gone".into()];
    let (code, says) = refused(&engine, &gone);
    assert_eq!(code, PERSON_ONLY);
    assert!(says.contains("no longer in this mesh"), "{says}");
    assert!(!says.contains("onfirm"), "{says}");
    // As before: nobody knows who typed there, and asked again it is nothing.
    gone.started_by = vec![IN_A_TERMINAL.into()];
    assert_eq!(refused(&engine, &gone).0, "no");
    engine.own_tools().set_never_ask(false, None);
    assert_eq!(refused(&engine, &agent("ag-desk")).0, "no");
}

/// The requests themselves, all four, meet the one place.
#[tokio::test]
async fn given_somebody_unconfirmed_behind_it_should_refuse_every_way_to_let_in() {
    let (_mesh, engine, phone, _laptop) = here();
    let by = Principal::Agent(started_by("ag-1", &phone));
    let all = [
        json!({"type": "mesh_join", "code": "pu-x"}),
        json!({"type": "mesh_approve", "member": "d-abc123"}),
        json!({"type": "mesh_add_admin", "member": "m-abc123"}),
        json!({"type": "role_approve", "project_root": "/nowhere", "name": "none", "digest": "x"}),
    ];
    let codes = async || {
        let mut codes = Vec::new();
        for request in &all {
            let answer = engine.handle_request_as(&by, ask(request.clone())).await;
            let Response::Error { code, .. } = answer else {
                panic!("{answer:?}")
            };
            codes.push(code);
        }
        codes
    };
    assert_eq!(codes().await, [NOT_CONFIRMED; 4]);
    confirm(&engine, &[id(&phone)]).await;
    let codes = codes().await;
    let other = |code: &String| ![NOT_CONFIRMED, PERSON_ONLY].contains(&code.as_str());
    assert!(codes.iter().all(other), "{codes:?}");
}

#[tokio::test]
async fn given_a_file_that_is_damaged_should_know_only_the_agents_since() {
    let (mesh, _, phone, _) = here();
    std::fs::write(mesh.store.dir().join(FILE), "{").unwrap();
    // Nor does a restart make it forget that.
    for engine in [again(&mesh), again(&mesh)] {
        let (code, says) = refused(&engine, &agent("ag-old"));
        assert_eq!(code, PERSON_ONLY);
        assert!(says.contains("the person starts anew"), "{says}");
    }
    assert!(mesh.store.dir().join(DAMAGED).exists());
    let engine = again(&mesh);
    let person = Launcher::default();
    engine.note_a_start("ag-new", &person).unwrap();
    assert_eq!(refused(&engine, &agent("ag-new")), Default::default());
    // What one starts of which nobody knows is no better known.
    let by = Principal::Agent(agent("ag-old")).launcher();
    engine.note_a_start("ag-child", &by).unwrap();
    assert_eq!(refused(&engine, &agent("ag-child")).0, PERSON_ONLY);
    let by = started_by("ag-phones", &phone);
    engine
        .note_a_start("ag-2", &Principal::Agent(by).launcher())
        .unwrap();
    engine.forget_said(&["ag-new".into()]);
    assert_eq!(refused(&engine, &agent("ag-new")).0, PERSON_ONLY);
}

/// Neither read nor put aside: it stays as it is.
#[tokio::test]
async fn given_a_file_that_cannot_be_put_aside_should_leave_it_and_let_nobody_stand_in() {
    let (mesh, _, _, _) = here();
    block(&mesh);
    let file = mesh.store.dir().join(FILE);
    std::fs::write(file.join("in-it"), "x").unwrap();
    for _ in 0..2 {
        let engine = again(&mesh);
        assert_eq!(refused(&engine, &agent("ag-old")).0, PERSON_ONLY);
        engine.note_a_start("ag-new", &Launcher::default()).unwrap();
        assert_eq!(refused(&engine, &agent("ag-new")), Default::default());
        assert!(file.join("in-it").exists());
    }
}

#[cfg(unix)]
mod ways_in {
    use super::*;
    use pu_core::conversation::SessionOrigin;
    use std::time::Duration;

    /// A project on `engine`, whose agent `fake` asks before it does anything.
    async fn project(engine: &Engine) -> (String, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let root = pu_core::canon::canonicalize(tmp.path()).unwrap();
        let root = root.to_string_lossy().into_owned();
        no_error(
            &engine
                .handle_request(ask(json!({"type": "init", "project_root": root})))
                .await,
        );
        let script = tmp.path().join("agent.sh");
        std::fs::write(&script, crate::chat::FAKE_ACP).unwrap();
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
            script.display()
        );
        std::fs::write(tmp.path().join(".pu/config.yaml"), config).unwrap();
        (root, tmp)
    }

    async fn start(engine: &Engine, by: &Principal, root: &str, more: Value) -> String {
        let mut start = json!({"type": "spawn", "project_root": root, "prompt": "", "root": true,
            "name": "One", "agent": "fake"});
        let more = more.as_object().unwrap().clone();
        start.as_object_mut().unwrap().extend(more);
        match engine.handle_request_as(by, ask(start)).await {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("{other:?}"),
        }
    }

    /// As the daemon knows it.
    async fn running(engine: &Engine, id: &str) -> AgentCaller {
        let (_, entry, ..) = engine.find_chat_entry(id).await.unwrap();
        let access = engine.roles().of(id, None, &entry.started_by).unwrap();
        AgentCaller {
            started_by: entry.started_by,
            access,
            ..agent(id)
        }
    }

    async fn trigger(engine: &Engine, root: &str, id: &str) -> String {
        let get = json!({"type": "agent_triggers_get", "project_root": root, "agent_id": id});
        match engine.handle_request(ask(get)).await {
            Response::AgentTriggers(all) => all.triggers[0].id.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn given_each_way_in_should_note_who_uses_it_and_do_it_as_ever() {
        let (_mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let passed_on = through(&phone, &laptop);
        for (who, names) in [
            (&laptop, "Confirm laptop on "),
            (&phone, "Confirm phone on "),
            (&passed_on, "Confirm phone and laptop on "),
        ] {
            let more = json!({"prompt": "list the files"});
            let to = start(&engine, &Principal::Local, &root, more).await;
            let shell = json!({"agent": "terminal", "command": crate::test_helpers::ECHO_COMMAND});
            let by = Principal::Agent(agent(&to));
            let shell = start(&engine, &by, &root, shell).await;
            let chat = engine.chat(&to).await.unwrap();
            let asked = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    if let Some(open) = chat.snapshot().await.requests.first() {
                        return open.id.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
            let asked = asked.await.unwrap();
            let runs = |command: &str| {
                json!({"event": "turn_finished", "repeat": "once",
                "action": {"kind": "run", "command": command}})
            };
            let of = |kind: &str, more: Value| {
                let mut request = json!({"type": kind, "agent_id": to, "project_root": root});
                let more = more.as_object().unwrap().clone();
                request.as_object_mut().unwrap().extend(more);
                ask(request)
            };
            for (way, more) in [
                ("conversation_send", json!({"text": "a"})),
                (
                    "conversation_submit",
                    json!({"text": "b", "request_id": "r-1"}),
                ),
                (
                    "conversation_submit_steered",
                    json!({"text": "c", "request_id": "r-2"}),
                ),
                ("input", json!({"data": "6c730a", "agent_id": shell})),
                ("agent_trigger_add", json!({"triggers": [runs("true")]})),
                ("agent_trigger_update", json!({"trigger": runs("false")})),
                ("agent_trigger_set", json!({"state": "on"})),
                (
                    "conversation_respond",
                    json!({"request_id": asked, "decision": {"option_id": "yes"}}),
                ),
            ] {
                let mut more = more;
                if way == "agent_trigger_update" || way == "agent_trigger_set" {
                    more["trigger_id"] = trigger(&engine, &root, &to).await.into();
                }
                assert_eq!(refused(&engine, &agent(&to)), Default::default(), "{way}");
                let done = engine.handle_request_as(who, of(way, more)).await;
                assert!(!matches!(done, Response::Error { .. }), "{way}: {done:?}");
                let (code, says) = refused(&engine, &agent(&to));
                assert_eq!(code, NOT_CONFIRMED, "{way} {names}");
                assert!(says.contains(names), "{way}: {says}");
                engine.forget_said(&[to.clone(), shell.clone()]);
            }
        }
    }

    #[tokio::test]
    async fn given_what_an_agent_was_told_should_go_on_to_whom_it_tells_starts_and_becomes() {
        let (mesh, engine, _phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let person = Principal::Local;
        let first = start(&engine, &person, &root, json!({})).await;
        let second = start(&engine, &person, &root, json!({})).await;
        let apart = start(&engine, &person, &root, json!({})).await;
        no_error(&engine.handle_request_as(&laptop, send(&first)).await);
        let by = Principal::Agent(running(&engine, &first).await);
        no_error(&engine.handle_request_as(&by, send(&second)).await);
        let child = start(&engine, &by, &root, json!({})).await;
        // The person goes on with it in new ones.
        let mut made = vec![second, child];
        let from_there = start(&engine, &laptop, &root, json!({})).await;
        for from in [&first, &from_there] {
            for origin in [
                SessionOrigin::Fork {
                    session_id: "ses_fake".into(),
                    native_at: None,
                },
                SessionOrigin::Open {
                    session_id: "ses_fake".into(),
                },
            ] {
                let sibling = engine.spawn_sibling(from, origin, person.launcher()).await;
                made.push(sibling.unwrap());
            }
        }
        // What the person says takes nobody off.
        no_error(&engine.handle_request(send(&first)).await);
        made.push(first);

        let restarted = again(&mesh);
        for engine in [&engine, &restarted] {
            assert_eq!(refused(engine, &agent(&apart)), Default::default());
            for id in &made {
                assert_eq!(refused(engine, &agent(id)).0, NOT_CONFIRMED, "{id}");
            }
        }
        confirm(&engine, &[id(&laptop)]).await;
        for engine in [&engine, &restarted] {
            for id in &made {
                assert_eq!(refused(engine, &agent(id)), Default::default(), "{id}");
            }
        }
        // An agent that is gone leaves nothing.
        let kill = json!({"type": "kill", "project_root": root, "target": {"agent": made[0]}});
        no_error(&engine.handle_request(ask(kill)).await);
        let left = std::fs::read_to_string(mesh.store.dir().join(FILE)).unwrap();
        assert!(
            !left.contains(&made[0]) && left.contains(&made[1]),
            "{left}"
        );
    }

    #[tokio::test]
    async fn given_no_way_to_write_it_should_deliver_only_what_a_confirmed_one_says() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let to = start(&engine, &Principal::Local, &root, json!({})).await;
        confirm(&engine, &[id(&phone)]).await;
        block(&mesh);
        let nothing_done = |done: &Response| {
            matches!(done, Response::Error { code, message, .. }
                if code == "IO_ERROR" && message.starts_with("nothing was done"))
        };
        let done = engine.handle_request_as(&laptop, send(&to)).await;
        assert!(nothing_done(&done), "{done:?}");
        assert_eq!(refused(&engine, &agent(&to)), Default::default());
        no_error(&engine.handle_request_as(&phone, send(&to)).await);
        let add = json!({"type": "agent_trigger_add", "project_root": root, "agent_id": to,
            "triggers": [{"event": "turn_finished", "repeat": "once",
                "action": {"kind": "send", "message": {"text": "go on"}}}]});
        let done = engine.handle_request_as(&phone, ask(add.clone())).await;
        assert!(nothing_done(&done), "{done:?}");

        // Kept until then, it is written with the next one.
        std::fs::remove_dir(mesh.store.dir().join(FILE)).unwrap();
        no_error(&engine.handle_request_as(&phone, ask(add)).await);
        let file = mesh.store.dir().join(FILE);
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(
            written.contains(&to) && written.contains(id(&phone)),
            "{written}"
        );
        // And only when somebody new has a say.
        std::fs::remove_file(&file).unwrap();
        no_error(&engine.handle_request_as(&phone, send(&to)).await);
        assert!(!file.exists());
        no_error(&engine.handle_request_as(&laptop, send(&to)).await);
        assert!(file.exists());
    }
}
