use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{Request, Response};
use pu_core::roles::Access;
use serde_json::{Value, json};

use super::{DAMAGED, FILE, both, told};
use crate::engine::Engine;
use crate::engine::confirmed::NOT_CONFIRMED;
use crate::principal::{AgentCaller, IN_A_TERMINAL, Launcher, Principal, TerminalCaller};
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

/// [`started_by`], as `engine` notes it.
fn begin(engine: &Engine, id: &str, by: &Principal) -> AgentCaller {
    engine.note_a_start(id, &by.launcher(), false).unwrap();
    started_by(id, by)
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

#[cfg(unix)]
fn no_error(response: &Response) {
    assert!(!matches!(response, Response::Error { .. }), "{response:?}");
}

#[cfg(unix)]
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
    let desk = begin(&engine, "ag-desk", &Principal::Local);
    // Started from there, it itself or one above it.
    let family = |name: &str, by: &Principal| {
        let first = begin(&engine, &format!("ag-{name}"), by);
        let by = Principal::Agent(first.clone());
        [first, begin(&engine, &format!("ag-{name}-child"), &by)]
    };
    let phones = family("phone", &phone);
    let passed = family("passed", &passed_on);
    let laptops = family("laptop", &laptop);

    // Before and after a restart.
    let restarted = again(&mesh);
    for engine in [&engine, &restarted] {
        assert_eq!(refused(engine, &desk), Default::default());
        for agent in phones.iter().chain(&passed) {
            let (code, says) = refused(engine, agent);
            assert_eq!(code, NOT_CONFIRMED, "{agent:?}");
            assert!(says.contains("Tell them: Confirm phone"), "{says}");
        }
        // Confirming a computer lets nobody stand in that it started.
        for agent in &laptops {
            let (code, says) = refused(engine, agent);
            assert_eq!(code, PERSON_ONLY, "{agent:?}");
            assert!(says.starts_with("you were started from laptop, "), "{says}");
            assert!(!says.contains("onfirm"), "{says}");
        }
    }
    confirm(&engine, &[id(&phone)]).await;
    for agent in &phones {
        assert_eq!(refused(&engine, agent), Default::default());
    }
    for agent in &passed {
        let (_, says) = refused(&engine, agent);
        assert!(says.contains("Tell them: Confirm laptop on "), "{says}");
    }
    confirm(&engine, &[id(&laptop)]).await;
    for agent in &passed {
        assert_eq!(refused(&engine, agent), Default::default());
    }
    for agent in &laptops {
        assert_eq!(refused(&engine, agent).0, PERSON_ONLY);
    }

    // One that left can't be confirmed.
    let launch = |by: &str| Launcher {
        agents: vec![by.to_owned()],
        ..Launcher::default()
    };
    engine
        .note_a_start("ag-gone", &launch("d-gone"), false)
        .unwrap();
    let (code, says) = refused(&engine, &agent("ag-gone"));
    assert_eq!(code, PERSON_ONLY);
    assert!(says.contains("no longer in this mesh"), "{says}");
    assert!(!says.contains("onfirm"), "{says}");
    // As before: nobody knows who typed there, and asked again it is nothing.
    engine
        .note_a_start("ag-typed", &launch(IN_A_TERMINAL), false)
        .unwrap();
    assert_eq!(refused(&engine, &agent("ag-typed")).0, "no");
    // A tool that runs for an agent may have been added by anybody.
    let tool = AgentCaller {
        by_a_tool: true,
        ..desk
    };
    assert_eq!(refused(&engine, &tool).0, "no");
    engine.own_tools().set_never_ask(false, None);
    assert_eq!(refused(&engine, &agent("ag-desk")).0, "no");
}

/// What every agent gets later, whoever starts it, and what isn't that.
#[tokio::test]
async fn given_what_others_get_later_should_take_it_only_from_those_confirmed() {
    let (_mesh, engine, phone, laptop) = here();
    let tmp = tempfile::tempdir().unwrap();
    let root = pu_core::canon::canonicalize(tmp.path()).unwrap();
    let root = root.to_string_lossy().into_owned();
    let tool = json!({"name": "x", "runs": {"kind": "server", "command": "true"}});
    let trigger = json!({"event": "turn_finished", "repeat": "once",
        "action": {"kind": "send", "message": {"text": "go on"}}});
    let theirs = [
        json!({"type": "own_tool_save", "tool": tool}),
        json!({"type": "own_tool_save", "tool": tool, "change": "x"}),
        json!({"type": "own_tool_switch", "name": "x", "on": true}),
        json!({"type": "own_tools_bring_in", "names": ["x"]}),
        json!({"type": "skill_create", "name": "x"}),
        json!({"type": "skill_duplicate", "name": "x", "new_name": "y"}),
        json!({"type": "skill_resolve_conflict", "id": "x", "keep": "current"}),
    ];
    // No phone or machine may ask for these at all.
    let agents_alone = [
        json!({"type": "skill_import", "path": "/x"}),
        json!({"type": "save_template", "project_root": root, "name": "x", "description": "",
            "agent": "claude", "body": "x", "scope": "local"}),
        json!({"type": "save_agent_def", "project_root": root, "name": "x",
            "agent_type": "claude", "scope": "local"}),
        json!({"type": "save_swarm_def", "project_root": root, "name": "x", "scope": "local"}),
        json!({"type": "save_trigger_preset", "project_root": root, "name": "x",
            "triggers": [trigger], "scope": "local"}),
        json!({"type": "commit_check_set", "project_root": root, "phase": "before_commit",
            "command": "true", "enabled": true}),
        json!({"type": "update_agent_config", "project_root": root, "agent_name": "claude",
            "launch_args": null}),
        json!({"type": "update_global_agent_settings", "agent_tools": true}),
    ];
    let open = [
        json!({"type": "own_tool_switch", "name": "x", "on": false}),
        json!({"type": "own_tool_remove", "name": "x"}),
        json!({"type": "own_tool_try", "name": "x"}),
        json!({"type": "own_tool_list"}),
        json!({"type": "skill_create", "name": "x", "project_root": root}),
        json!({"type": "skill_import", "path": "/x", "project_root": root}),
        json!({"type": "skill_delete", "name": "x"}),
        json!({"type": "commit_check_set", "project_root": root, "phase": "before_commit",
            "command": "true", "enabled": false}),
        json!({"type": "delete_agent_def", "project_root": root, "name": "x", "scope": "local"}),
    ];
    let says = async |who: &Principal, request: &Value| {
        let request = ask(request.clone());
        match engine.may_change_for_others(who, &request).await {
            Ok(()) => Default::default(),
            Err(refused) => match *refused {
                Response::Error { code, message, .. } => (code, message),
                other => panic!("{other:?}"),
            },
        }
    };
    begin(&engine, "ag-term", &phone);
    let typed_in = Principal::Terminal(TerminalCaller {
        agent_id: Some("ag-term".into()),
        started_by: vec![id(&phone).to_owned()],
    });
    let started = Principal::Agent(begin(&engine, "ag-1", &phone));
    for (who, begins) in [
        (&phone, "Confirm phone on "),
        (&through(&phone, &laptop), "Confirm phone and laptop on "),
        (&started, "a phone or machine had a say in what you do"),
        (&typed_in, "a phone or machine had a say in this terminal"),
    ] {
        for request in theirs.iter().chain(&agents_alone) {
            let (code, says) = says(who, request).await;
            assert_eq!(code, NOT_CONFIRMED, "{who:?} {request}");
            assert!(says.starts_with(begins), "{says}");
            assert!(says.contains("onfirm phone"), "{says}");
        }
        for request in &open {
            assert_eq!(says(who, request).await, Default::default(), "{request}");
        }
    }
    // Neither the person nor who is confirmed hears anything of it.
    let here = Principal::Terminal(Default::default());
    let agent = Principal::Agent(begin(&engine, "ag-desk", &Principal::Local));
    for who in [&Principal::Local, &here, &agent] {
        for request in theirs.iter().chain(&agents_alone) {
            assert_eq!(says(who, request).await, Default::default(), "{request}");
        }
    }
    confirm(&engine, &[id(&phone)]).await;
    for who in [&phone, &started, &typed_in] {
        for request in theirs.iter().chain(&agents_alone) {
            assert_eq!(says(who, request).await, Default::default(), "{request}");
        }
    }
    let gone = Principal::Terminal(TerminalCaller {
        agent_id: None,
        started_by: vec!["d-gone".into()],
    });
    let (code, says) = says(&gone, &theirs[0]).await;
    assert_eq!(code, PERSON_ONLY);
    assert!(says.contains("a terminal that you open anew"), "{says}");
}

/// Over the request itself: nothing of it is kept.
#[tokio::test]
async fn given_a_tool_from_an_unconfirmed_phone_should_keep_nothing_of_it() {
    let mesh = TestMesh::new();
    let phone = mesh.member(
        MemberKind::Device,
        "phone",
        &["own_tool_save", "own_tool_list"],
    );
    let engine = again(&mesh);
    let save = |command: &str, change: Option<&str>| {
        let mut save = json!({"type": "own_tool_save",
            "tool": {"name": "x", "runs": {"kind": "server", "command": command}}});
        if let Some(change) = change {
            save["change"] = change.into();
        }
        ask(save)
    };
    let kept = async || {
        let list = engine.handle_request(ask(json!({"type": "own_tool_list"})));
        serde_json::to_string(&list.await).unwrap()
    };
    let code = |response: Response| match response {
        Response::Error { code, .. } => code,
        _ => String::new(),
    };
    let added = engine.handle_request_as(&phone, save("theirs", None)).await;
    assert_eq!(code(added), NOT_CONFIRMED);
    assert!(!kept().await.contains("theirs"));
    assert_eq!(code(engine.handle_request(save("mine", None)).await), "");
    let changed = engine.handle_request_as(&phone, save("theirs", Some("x")));
    assert_eq!(code(changed.await), NOT_CONFIRMED);
    let all = kept().await;
    assert!(all.contains("mine") && !all.contains("theirs"), "{all}");
    confirm(&engine, &[id(&phone)]).await;
    let changed = engine.handle_request_as(&phone, save("theirs", Some("x")));
    assert_eq!(code(changed.await), "");
    assert!(kept().await.contains("theirs"));
}

/// The requests themselves, all four, meet the one place.
#[tokio::test]
async fn given_somebody_unconfirmed_behind_it_should_refuse_every_way_to_let_in() {
    let (_mesh, engine, phone, _laptop) = here();
    let by = Principal::Agent(begin(&engine, "ag-1", &phone));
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

#[test]
fn given_two_beginnings_should_put_what_a_computer_began_first() {
    let of = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    for (one, other, expected) in [
        (&[][..], &[][..], &[][..]),
        (&["d-1"], &["d-1"], &["d-1"]),
        // It passed the phone's word on, and began the other itself.
        (&["d-1", "m-1"], &["m-1"], &["m-1", "d-1"]),
        (&["m-1"], &["d-1", "m-2"], &["m-1", "d-1", "m-2"]),
        (&["terminal"], &["m-1"], &["m-1", "terminal"]),
        (&["d-1"], &["terminal"], &["d-1", "terminal"]),
    ] {
        assert_eq!(both(of(one), of(other)), of(expected), "{one:?} {other:?}");
    }
}

#[tokio::test]
async fn given_a_file_that_is_damaged_should_know_only_the_agents_since() {
    let (mesh, engine, phone, _) = here();
    let old = begin(&engine, "ag-old", &Principal::Local);
    assert_eq!(refused(&engine, &old), Default::default());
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
    engine.note_a_start("ag-new", &person, false).unwrap();
    assert_eq!(refused(&engine, &agent("ag-new")), Default::default());
    // What one starts of which nobody knows is no better known.
    let by = Principal::Agent(agent("ag-old")).launcher();
    engine.note_a_start("ag-child", &by, false).unwrap();
    assert_eq!(refused(&engine, &agent("ag-child")).0, PERSON_ONLY);
    let by = begin(&engine, "ag-phones", &phone);
    begin(&engine, "ag-2", &Principal::Agent(by));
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
        engine
            .note_a_start("ag-new", &Launcher::default(), false)
            .unwrap();
        assert_eq!(refused(&engine, &agent("ag-new")), Default::default());
        assert!(file.join("in-it").exists());
    }
}

#[cfg(unix)]
mod ways_in {
    use super::super::WAS_THERE;
    use super::*;
    use pu_core::conversation::SessionOrigin;
    use pu_core::types::AgentLocation;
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
                begin(&engine, &to, &Principal::Local);
                begin(&engine, &shell, &Principal::Local);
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
        for origin in ways_on() {
            let sibling = engine.spawn_sibling(&first, origin, person.launcher());
            made.push(sibling.await.unwrap());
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

    /// A fork of a conversation, and one opened as a new agent.
    fn ways_on() -> [SessionOrigin; 2] {
        let session_id = || "ses_fake".into();
        [
            SessionOrigin::Fork {
                session_id: session_id(),
                native_at: None,
            },
            SessionOrigin::Open {
                session_id: session_id(),
            },
        ]
    }

    /// Whoever asks for it, it goes on with what was begun there.
    #[tokio::test]
    async fn given_one_made_from_another_should_keep_who_started_that_and_who_asked() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let person = Principal::Local;
        let typed = Principal::Terminal(TerminalCaller::default());
        let from_laptop = start(&engine, &laptop, &root, json!({})).await;
        let in_terminal = start(&engine, &typed, &root, json!({})).await;
        let of_mine = start(&engine, &person, &root, json!({})).await;
        let helper = start(&engine, &person, &root, json!({})).await;
        let agent_here = Principal::Agent(running(&engine, &helper).await);
        let phones = start(&engine, &phone, &root, json!({})).await;
        let phones = Principal::Agent(running(&engine, &phones).await);
        let mut made = Vec::new();
        for (from, by, expected) in [
            (&from_laptop, &person, PERSON_ONLY),
            (&from_laptop, &agent_here, PERSON_ONLY),
            (&from_laptop, &phone, PERSON_ONLY),
            (&in_terminal, &person, "no"),
            (&in_terminal, &agent_here, "no"),
            (&of_mine, &phones, NOT_CONFIRMED),
            (&of_mine, &laptop, PERSON_ONLY),
            (&of_mine, &typed, "no"),
            (&of_mine, &person, ""),
            (&of_mine, &agent_here, ""),
        ] {
            for origin in ways_on() {
                let sibling = engine.spawn_sibling(from, origin, by.launcher()).await;
                made.push((sibling.unwrap(), expected));
            }
        }
        // Nor does one that such a one starts.
        let of_a_fork = Principal::Agent(running(&engine, &made[0].0).await);
        let child = start(&engine, &of_a_fork, &root, json!({})).await;
        made.push((child, PERSON_ONLY));
        let restarted = again(&mesh);
        for engine in [&engine, &restarted] {
            for (id, expected) in &made {
                assert_eq!(refused(engine, &agent(id)).0, *expected, "{id}");
            }
        }
        // Only that a phone began it goes away with confirming.
        confirm(&engine, &[id(&phone), id(&laptop)]).await;
        for (id, expected) in &made {
            let expected = match *expected {
                NOT_CONFIRMED => "",
                other => other,
            };
            assert_eq!(refused(&engine, &agent(id)).0, expected, "{id}");
        }
    }

    /// Change the entry of `id` in the manifest, as an agent can that writes
    /// the file.
    fn says_of(root: &str, id: &str, started_by: &[&str]) {
        let write = |manifest: &mut pu_core::types::Manifest| {
            let entry = manifest.agents.get_mut(id).unwrap();
            entry.started_by = started_by.iter().map(|by| (*by).to_owned()).collect();
            entry.launched_by = Default::default();
        };
        pu_core::manifest::update_manifest(std::path::Path::new(root), |mut manifest| {
            write(&mut manifest);
            manifest
        })
        .unwrap();
    }

    /// As the daemon knows its projects when it starts.
    fn has_project(engine: &Engine, root: &str) {
        let mut registry = engine.project_registry.lock().unwrap();
        registry.registered.push(root.to_owned());
    }

    /// A daemon that starts on what is there, with the project `root`. It
    /// takes over at once, as `main` does.
    async fn with_project(mesh: &TestMesh, root: &str) -> Engine {
        let engine = again(mesh);
        has_project(&engine, root);
        engine.take_over_starters();
        engine
    }

    /// What this keeps is gone, as before the update that brought it.
    fn before_the_update(mesh: &TestMesh) {
        for file in [FILE, WAS_THERE] {
            std::fs::remove_file(mesh.store.dir().join(file)).unwrap();
        }
    }

    /// One agent each: of the person, a phone, a laptop, a terminal, and one
    /// that the laptop's started.
    async fn one_of_each(
        engine: &Engine,
        phone: &Principal,
        laptop: &Principal,
        root: &str,
    ) -> [(String, &'static str); 5] {
        let typed = Principal::Terminal(TerminalCaller::default());
        let mine = start(engine, &Principal::Local, root, json!({})).await;
        let phones = start(engine, phone, root, json!({})).await;
        let laptops = start(engine, laptop, root, json!({})).await;
        let in_terminal = start(engine, &typed, root, json!({})).await;
        let by = Principal::Agent(running(engine, &laptops).await);
        let child = start(engine, &by, root, json!({})).await;
        [
            (mine, ""),
            (phones, NOT_CONFIRMED),
            (laptops, PERSON_ONLY),
            (in_terminal, "no"),
            (child, PERSON_ONLY),
        ]
    }

    #[tokio::test]
    async fn given_agents_from_before_the_update_should_take_over_who_started_them_once() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let all = one_of_each(&engine, &phone, &laptop, &root).await;
        before_the_update(&mesh);
        let updated = with_project(&mesh, &root).await;
        let holds = |engine: &Engine| {
            for (id, expected) in &all {
                assert_eq!(refused(engine, &agent(id)).0, *expected, "{id}");
            }
        };
        holds(&updated);
        // Whatever the manifest says from now on.
        for (id, _) in &all[1..] {
            says_of(&root, id, &[]);
        }
        says_of(&root, &all[0].0, &[id(&laptop)]);
        holds(&updated);
        holds(&with_project(&mesh, &root).await);
        // One that is only in the manifest is nobody's that is known.
        let copied = agent("ag-copied");
        pu_core::manifest::update_manifest(std::path::Path::new(&root), |mut manifest| {
            let mut entry = manifest.agents[&all[0].0].clone();
            entry.id = copied.agent_id.clone();
            entry.started_by.clear();
            manifest.agents.insert(entry.id.clone(), entry);
            manifest
        })
        .unwrap();
        let (code, says) = refused(&with_project(&mesh, &root).await, &copied);
        assert_eq!(code, PERSON_ONLY);
        assert!(says.contains("doesn't know who had a say"), "{says}");
        assert!(says.contains("the person starts anew"), "{says}");
    }

    /// What one says that began before its starter was written there.
    #[tokio::test]
    async fn given_only_whom_an_agent_was_launched_for_should_take_that_over() {
        let (mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let phones = start(&engine, &phone, &root, json!({})).await;
        pu_core::manifest::update_manifest(std::path::Path::new(&root), |mut manifest| {
            let entry = manifest.agents.get_mut(&phones).unwrap();
            entry.started_by.clear();
            assert!(!entry.launched_by.is_local());
            manifest
        })
        .unwrap();
        before_the_update(&mesh);
        let updated = with_project(&mesh, &root).await;
        assert_eq!(refused(&updated, &agent(&phones)).0, NOT_CONFIRMED);
    }

    /// Deleting it must not make the manifest count again.
    #[tokio::test]
    async fn given_a_file_that_is_lost_later_should_know_nobody_from_before() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let all = one_of_each(&engine, &phone, &laptop, &root).await;
        for (id, _) in &all {
            says_of(&root, id, &[]);
        }
        std::fs::remove_file(mesh.store.dir().join(FILE)).unwrap();
        // Nor does the next start.
        for _ in 0..2 {
            let engine = with_project(&mesh, &root).await;
            for (id, _) in &all {
                assert_eq!(refused(&engine, &agent(id)).0, PERSON_ONLY, "{id}");
            }
            let new = start(&engine, &Principal::Local, &root, json!({})).await;
            clean(&engine, &new);
        }
    }

    /// The agents that the person is asked about, and whether a note was lost.
    async fn asked_about(engine: &Engine) -> (Vec<String>, bool) {
        whose(engine, json!({"type": "agents_whose"})).await
    }

    async fn whose(engine: &Engine, request: Value) -> (Vec<String>, bool) {
        match engine.handle_request(ask(request)).await {
            Response::AgentsWhose { agents, lost, .. } => {
                (agents.into_iter().map(|agent| agent.id).collect(), lost)
            }
            other => panic!("{other:?}"),
        }
    }

    /// `id`, in the project's list alone, made from `like`.
    fn only_listed(root: &str, id: &str, like: &str) {
        pu_core::manifest::update_manifest(std::path::Path::new(root), |mut manifest| {
            let mut entry = manifest.agents[like].clone();
            entry.id = id.to_owned();
            manifest.agents.insert(entry.id.clone(), entry);
            manifest
        })
        .unwrap();
    }

    /// The question is there with the first agent that nobody knows, and gone
    /// with the answer, and so is the refusal.
    #[tokio::test]
    async fn given_an_agent_nobody_knows_should_ask_whose_it_is_until_the_person_says_it() {
        let (mesh, engine, _phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        assert_eq!(asked_about(&engine).await, (vec![], false));

        only_listed(&root, "ag-copied", &mine);
        let copied = agent("ag-copied");
        assert_eq!(
            asked_about(&engine).await,
            (vec!["ag-copied".into()], false)
        );
        let (code, says) = refused(&engine, &copied);
        assert_eq!(code, PERSON_ONLY);
        for part in [
            "it has no note of it",
            "The person can say that you are theirs (ag-copied): at “Which of these are yours?”",
            "on their iPhone or iPad once it is confirmed here",
        ] {
            assert!(says.contains(part), "{says}");
        }
        // There is an app for a Mac and for Windows, and no terminal can.
        let app = says.contains("in the PurePoint app on this ");
        assert_eq!(app, cfg!(any(target_os = "macos", windows)), "{says}");
        assert!(!says.contains("pu whose"), "{says}");
        // It waits, and nothing waits for it: agents go on, also this one.
        no_error(
            &engine
                .handle_request_as(&Principal::Agent(copied.clone()), send(&mine))
                .await,
        );
        let mut both = vec!["ag-copied".to_owned(), mine.clone()];
        both.sort();
        assert_eq!(asked_about(&engine).await.0, both);

        let all = json!({"type": "agents_say_whose", "mine": ["ag-copied", mine]});
        assert_eq!(whose(&engine, all).await, (vec![], false));
        for engine in [&engine, &with_project(&mesh, &root).await] {
            clean(engine, "ag-copied");
            clean(engine, &mine);
            assert_eq!(asked_about(engine).await, (vec![], false));
        }
    }

    /// Where there is no app, a phone of theirs says it, once they confirmed it
    /// there: an agent can let in a phone of its own.
    #[tokio::test]
    async fn given_a_phone_should_say_that_an_agent_is_the_persons_only_once_it_is_confirmed() {
        let (_mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        only_listed(&root, "ag-copied", &mine);
        let copied = agent("ag-copied");
        let say = |said: Value| engine.handle_request_as(&phone, ask(said));
        let first = async || match say(json!({"type": "agents_whose"})).await {
            Response::AgentsWhose {
                agents,
                confirm_first,
                ..
            } => {
                assert_eq!(agents.len(), 1);
                confirm_first
            }
            other => panic!("{other:?}"),
        };
        let theirs = json!({"type": "agents_say_whose", "mine": ["ag-copied"]});
        assert!(first().await.unwrap().starts_with("Confirm phone on "));
        // Nor that it isn't: that would end what the person has.
        let not = json!({"type": "agents_say_whose", "not_mine": ["ag-copied", mine]});
        for said in [theirs.clone(), not] {
            match say(said).await {
                Response::Error { code, .. } => assert_eq!(code, NOT_CONFIRMED),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(asked_about(&engine).await.0, ["ag-copied"]);
        assert_eq!(refused(&engine, &copied).0, PERSON_ONLY);
        clean(&engine, &mine);

        confirm(&engine, &[id(&phone)]).await;
        assert_eq!(first().await, None);
        match say(theirs).await {
            Response::AgentsWhose { agents, .. } => assert_eq!(agents, []),
            other => panic!("{other:?}"),
        }
        clean(&engine, "ag-copied");
    }

    /// Where it was started from is this computer's own note, which an agent
    /// can't take out of the project's list.
    #[tokio::test]
    async fn given_a_list_that_an_agent_changed_should_still_say_where_one_was_started() {
        let (_mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let phones = start(&engine, &phone, &root, json!({})).await;
        only_listed(&root, "ag-copied", &phones);
        // From one that nobody knows: now this one isn't known either.
        // Only noted: on a Mac, the chat of an agent that a phone started opens
        // through the daemon's own program, which a test doesn't have.
        let copied = Principal::Agent(agent("ag-copied"));
        engine.note_a_say(&copied, &send(&phones)).await.unwrap();
        pu_core::manifest::update_manifest(std::path::Path::new(&root), |mut manifest| {
            let entry = manifest.agents.get_mut(&phones).unwrap();
            entry.started_by.clear();
            manifest
        })
        .unwrap();
        match engine.handle_request(Request::AgentsWhose).await {
            Response::AgentsWhose { agents, .. } => {
                let one = agents.iter().find(|one| one.id == phones).unwrap();
                assert_eq!(one.from.as_deref(), Some("phone"));
            }
            other => panic!("{other:?}"),
        }
    }

    /// What a phone says holds as long as it is confirmed, like a message from
    /// it: an agent can't keep what a phone of its own once said.
    #[tokio::test]
    async fn given_a_phone_that_is_taken_back_should_count_no_more_for_the_agents_it_spoke_for() {
        let (mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        only_listed(&root, "ag-copied", &mine);
        only_listed(&root, "ag-here", &mine);
        confirm(&engine, &[id(&phone)]).await;
        let theirs = json!({"type": "agents_say_whose", "mine": ["ag-copied"]});
        no_error(&engine.handle_request_as(&phone, ask(theirs)).await);
        let here = json!({"type": "agents_say_whose", "mine": ["ag-here"]});
        no_error(&engine.handle_request(ask(here)).await);
        clean(&engine, "ag-copied");
        engine
            .mesh_audit_written(std::time::Duration::from_secs(10))
            .await;
        let audit = std::fs::read_to_string(mesh.store.dir().join("audit.log")).unwrap();
        let line = |id: &str| {
            let said = format!("event=agent_mine peer={id} ");
            audit.lines().find(|line| line.contains(&said)).unwrap()
        };
        assert!(line("ag-copied").ends_with(&format!(" by={}", id(&phone))));
        assert!(!line("ag-here").contains(" by="));

        let taken = json!({"type": "mesh_not_mine", "member": id(&phone)});
        no_error(&engine.handle_request(ask(taken)).await);
        for engine in [&engine, &with_project(&mesh, &root).await] {
            assert_eq!(refused(engine, &agent("ag-copied")).0, NOT_CONFIRMED);
            // What the person said at this computer stays.
            clean(engine, "ag-here");
        }
        confirm(&engine, &[id(&phone)]).await;
        clean(&engine, "ag-copied");
        let removed = json!({"type": "mesh_revoke", "member": id(&phone)});
        no_error(&engine.handle_request(ask(removed)).await);
        let (code, says) = refused(&engine, &agent("ag-copied"));
        assert_eq!(code, PERSON_ONLY);
        assert!(says.contains("no longer in this mesh"), "{says}");
        assert!(says.contains("“Which of these are yours?”"), "{says}");
        clean(&engine, "ag-here");
    }

    /// The card asks again about those that were called theirs on a phone that
    /// doesn't count any more, and about no other.
    #[tokio::test]
    async fn given_a_phone_that_was_replaced_should_ask_again_about_the_agents_it_spoke_for() {
        let (mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        for id in ["ag-said", "ag-told"] {
            only_listed(&root, id, &mine);
        }
        confirm(&engine, &[id(&phone)]).await;
        let theirs = json!({"type": "agents_say_whose", "mine": ["ag-said", "ag-told"]});
        no_error(&engine.handle_request_as(&phone, ask(theirs)).await);
        no_error(&engine.handle_request_as(&phone, send("ag-told")).await);
        assert_eq!(asked_about(&engine).await, (vec![], false));

        let removed = json!({"type": "mesh_revoke", "member": id(&phone)});
        no_error(&engine.handle_request(ask(removed)).await);
        for engine in [&engine, &with_project(&mesh, &root).await] {
            match engine.handle_request(Request::AgentsWhose).await {
                Response::AgentsWhose { agents, .. } => {
                    let ids: Vec<_> = agents.iter().map(|it| it.id.as_str()).collect();
                    // Saying it again wouldn't help the one it wrote to.
                    assert_eq!(ids, ["ag-said"]);
                    assert!(agents.iter().all(|it| it.said_on.is_some()));
                }
                other => panic!("{other:?}"),
            }
        }
        let (_, says) = refused(&engine, &agent("ag-said"));
        assert!(
            says.contains("said that you are theirs on a phone"),
            "{says}"
        );
        assert!(says.contains("Which of these"), "{says}");
        let again = json!({"type": "agents_say_whose", "mine": ["ag-said", "ag-told"]});
        assert_eq!(whose(&engine, again).await, (vec![], false));
        clean(&engine, "ag-said");
        // Its message stays noted, whatever the person says of the agent.
        let (code, says) = refused(&engine, &agent("ag-told"));
        assert_eq!(code, PERSON_ONLY);
        assert!(!says.contains("Which of these"), "{says}");
    }

    /// Then it says so, until the person has said whose those from before are.
    #[tokio::test]
    async fn given_a_lost_file_should_ask_about_all_from_before_and_say_that_it_was_lost() {
        let (mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        let phones = start(&engine, &phone, &root, json!({})).await;
        std::fs::remove_file(mesh.store.dir().join(FILE)).unwrap();
        with_project(&mesh, &root).await;
        // The next start doesn't forget it.
        let engine = with_project(&mesh, &root).await;
        let new = start(&engine, &Principal::Local, &root, json!({})).await;
        match engine.handle_request(Request::AgentsWhose).await {
            Response::AgentsWhose { agents, lost, .. } => {
                assert!(lost);
                let mut asked: Vec<_> = agents.iter().map(|it| (&it.id, &it.from)).collect();
                asked.sort();
                let mut from = [(&mine, &None), (&phones, &Some("phone".to_owned()))];
                from.sort();
                assert_eq!(asked, from);
            }
            other => panic!("{other:?}"),
        }
        let (_, says) = refused(&engine, &agent(&mine));
        assert!(says.contains("it lost its note of it"), "{says}");

        let said = json!({"type": "agents_say_whose", "mine": [mine], "not_mine": [phones]});
        assert_eq!(whose(&engine, said).await, (vec![], false));
        for engine in [&engine, &with_project(&mesh, &root).await] {
            clean(engine, &mine);
            clean(engine, &new);
            let (code, says) = refused(engine, &agent(&phones));
            assert_eq!(code, PERSON_ONLY);
            assert!(says.contains("said that you aren't theirs"), "{says}");
            assert!(says.contains("the person starts anew"), "{says}");
            assert_eq!(asked_about(engine).await, (vec![], false));
        }
        // One that nobody knows later wasn't lost with them. And the person
        // can still say that one is theirs.
        only_listed(&root, "ag-copied", &mine);
        assert_eq!(
            asked_about(&engine).await,
            (vec!["ag-copied".into()], false)
        );
        let not_mine = async || match engine.handle_request(Request::AgentsWhose).await {
            Response::AgentsWhose { not_mine, .. } => not_mine,
            other => panic!("{other:?}"),
        };
        let said_no = not_mine().await;
        assert_eq!(said_no.len(), 1);
        assert_eq!(said_no[0].id, phones);
        let said = json!({"type": "agents_say_whose", "mine": [phones]});
        whose(&engine, said).await;
        clean(&engine, &phones);
        assert_eq!(not_mine().await, []);
    }

    #[tokio::test]
    async fn given_an_answer_that_cannot_be_taken_should_change_nothing() {
        let (mesh, engine, _phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        only_listed(&root, "ag-copied", &mine);
        let code = async |mine: Value, not_mine: Value| {
            let said = json!({"type": "agents_say_whose", "mine": mine, "not_mine": not_mine});
            match engine.handle_request(ask(said)).await {
                Response::Error { code, .. } => code,
                other => panic!("{other:?}"),
            }
        };
        for (mine, not_mine, expected) in [
            (json!([]), json!([]), "INVALID_ARGUMENT"),
            (
                json!(["ag-copied"]),
                json!(["ag-copied"]),
                "INVALID_ARGUMENT",
            ),
            (
                json!(["ag-copied", "ag-gone"]),
                json!([]),
                "AGENT_NOT_FOUND",
            ),
        ] {
            assert_eq!(code(mine, not_mine).await, expected);
        }
        block(&mesh);
        assert_eq!(code(json!(["ag-copied"]), json!([])).await, "IO_ERROR");
        assert_eq!(asked_about(&engine).await.0, ["ag-copied"]);
        assert_eq!(refused(&engine, &agent("ag-copied")).0, PERSON_ONLY);
    }

    /// In a terminal it is the person who reads it, whether they are in a mesh
    /// or never chose not to be asked.
    #[tokio::test]
    async fn given_a_terminal_nobody_knows_should_say_there_what_helps() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new();
        engine.init_mesh(home.path());
        let (root, _tmp) = project(&engine).await;
        let shell = json!({"agent": "terminal", "command": crate::test_helpers::ECHO_COMMAND});
        let shell = start(&engine, &Principal::Local, &root, shell).await;
        only_listed(&root, "ag-shell", &shell);
        let there = Principal::Terminal(TerminalCaller {
            agent_id: Some("ag-shell".into()),
            started_by: vec![],
        });
        let tool = json!({"name": "x", "runs": {"kind": "server", "command": "true"}});
        let save = ask(json!({"type": "own_tool_save", "tool": tool}));
        let refused = engine.may_change_for_others(&there, &save).await;
        match *refused.unwrap_err() {
            Response::Error { message, .. } => {
                assert!(
                    message.contains("You can say that it is yours"),
                    "{message}"
                );
            }
            other => panic!("{other:?}"),
        }
        let said = json!({"type": "agents_say_whose", "mine": ["ag-shell"]});
        assert_eq!(whose(&engine, said).await, (vec![], false));
        let taken = engine.may_change_for_others(&there, &save).await;
        assert!(taken.is_ok(), "{taken:?}");
    }

    /// The daemon can end at any point of it.
    #[tokio::test]
    async fn given_a_takeover_that_was_cut_off_should_end_with_all_of_it_or_do_it_again() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let all = one_of_each(&engine, &phone, &laptop, &root).await;
        let holds = |engine: &Engine| {
            for (id, expected) in &all {
                assert_eq!(refused(engine, &agent(id)).0, *expected, "{id}");
            }
        };
        let dir = mesh.store.dir();
        // Before the file is there: only what was being written beside it.
        before_the_update(&mesh);
        std::fs::write(dir.join(".had-a-say.json.tmp.1"), "{\"known\": [").unwrap();
        holds(&with_project(&mesh, &root).await);
        // After the file, and before the mark: the manifest isn't read again.
        std::fs::remove_file(dir.join(WAS_THERE)).unwrap();
        for (id, _) in &all {
            says_of(&root, id, &[]);
        }
        holds(&with_project(&mesh, &root).await);
        assert!(dir.join(WAS_THERE).exists());
        holds(&with_project(&mesh, &root).await);
    }

    /// It can't be written: then it is kept in memory, and written with the
    /// first thing that is noted.
    #[tokio::test]
    async fn given_no_way_to_write_the_takeover_should_write_it_with_the_next_note() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let may = |mode: u32| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(home.path(), mode).unwrap();
        };
        let begin = |root: Option<&str>| {
            let engine = Engine::new();
            engine.init_mesh(home.path());
            engine.own_tools().set_never_ask(true, None);
            if let Some(root) = root {
                has_project(&engine, root);
            }
            engine
        };
        let engine = begin(None);
        let (root, _tmp) = project(&engine).await;
        let typed = Principal::Terminal(TerminalCaller::default());
        let mine = start(&engine, &Principal::Local, &root, json!({})).await;
        let in_terminal = start(&engine, &typed, &root, json!({})).await;
        let dir = pu_core::mesh::store::mesh_dir(home.path());
        std::fs::remove_dir_all(&dir).unwrap();
        may(0o500);
        let updated = begin(Some(&root));
        updated.take_over_starters();
        may(0o700);
        let new = start(&updated, &Principal::Local, &root, json!({})).await;
        assert!(dir.join(FILE).exists() && dir.join(WAS_THERE).exists());
        says_of(&root, &in_terminal, &[]);
        for engine in [&updated, &begin(Some(&root))] {
            clean(engine, &new);
            clean(engine, &mine);
            assert_eq!(refused(engine, &agent(&in_terminal)).0, "no");
        }
    }

    /// Whoever comes first does it, and nobody gets in between.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn given_agents_that_begin_during_the_takeover_should_know_all_of_them() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let all = one_of_each(&engine, &phone, &laptop, &root).await;
        before_the_update(&mesh);
        let updated = again(&mesh);
        has_project(&updated, &root);
        std::thread::scope(|scope| {
            scope.spawn(|| updated.take_over_starters());
            for n in 0..4 {
                let (updated, phone) = (&updated, &phone);
                scope.spawn(move || {
                    begin(updated, &format!("ag-mine-{n}"), &Principal::Local);
                    begin(updated, &format!("ag-phones-{n}"), phone);
                });
            }
        });
        for engine in [&updated, &with_project(&mesh, &root).await] {
            for (id, expected) in &all {
                assert_eq!(refused(engine, &agent(id)).0, *expected, "{id}");
            }
            for n in 0..4 {
                clean(engine, &format!("ag-mine-{n}"));
                let phones = agent(&format!("ag-phones-{n}"));
                assert_eq!(refused(engine, &phones).0, NOT_CONFIRMED);
            }
        }
    }

    /// It is the same agent, whatever its entry says when it goes on.
    #[tokio::test]
    async fn given_an_agent_that_is_resumed_should_still_know_who_started_it() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let all = one_of_each(&engine, &phone, &laptop, &root).await;
        for (id, expected) in &all {
            let of = |kind: &str| {
                ask(json!({"type": kind, "project_root": root, "agent_id": id,
                    "target": {"agent": id}}))
            };
            no_error(&engine.handle_request(of("suspend")).await);
            says_of(&root, id, &[]);
            no_error(&engine.handle_request(of("resume")).await);
            let resumed = running(&engine, id).await;
            assert_eq!(resumed.started_by, Vec::<String>::new());
            for engine in [&engine, &again(&mesh)] {
                assert_eq!(refused(engine, &resumed).0, *expected, "{id}");
            }
        }
    }

    /// `id` as the daemon knows a caller from it: a terminal that no agent
    /// opened.
    async fn typed_in(engine: &Engine, id: &str) -> Principal {
        let (root, _) = engine.resolve_agent(id, None).await.unwrap();
        let manifest = engine.read_manifest_async(&root.unwrap()).await.unwrap();
        let (AgentLocation::Root(entry) | AgentLocation::Worktree { agent: entry, .. }) =
            manifest.find_agent(id).unwrap();
        Principal::Terminal(TerminalCaller {
            agent_id: Some(id.to_owned()),
            started_by: entry.started_by.clone(),
        })
    }

    fn keys(to: &str) -> Request {
        ask(json!({"type": "input", "agent_id": to, "data": "78"}))
    }

    #[tokio::test]
    async fn given_a_terminal_should_pass_on_who_opened_it_and_who_typed_there() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let person = Principal::Local;
        let shell = json!({"agent": "terminal", "command": crate::test_helpers::ECHO_COMMAND});
        let theirs = start(&engine, &phone, &root, shell.clone()).await;
        let typed = start(&engine, &person, &root, shell.clone()).await;
        let mine = start(&engine, &person, &root, shell.clone()).await;
        no_error(&engine.handle_request_as(&laptop, keys(&typed)).await);
        for (terminal, says) in [
            (&theirs, Some("Confirm phone on ")),
            (&typed, Some("Confirm laptop on ")),
            (&mine, None),
        ] {
            let there = typed_in(&engine, terminal).await;
            let told = start(&engine, &person, &root, json!({})).await;
            no_error(&engine.handle_request_as(&there, send(&told)).await);
            // A second terminal, and what is asked for in that one.
            let second = start(&engine, &there, &root, shell.clone()).await;
            let there = typed_in(&engine, &second).await;
            let further = start(&engine, &person, &root, json!({})).await;
            no_error(&engine.handle_request_as(&there, send(&further)).await);
            for engine in [&engine, &again(&mesh)] {
                for agent_id in [&told, &further] {
                    let (code, message) = refused(engine, &agent(agent_id));
                    match says {
                        Some(says) => {
                            assert_eq!(code, NOT_CONFIRMED, "{says}");
                            assert!(message.contains(says), "{message}");
                        }
                        None => assert_eq!((code, message), Default::default()),
                    }
                }
            }
            // None that a terminal starts stands in, whoever typed. Who had a
            // say there goes on with what it says.
            let child = start(&engine, &there, &root, json!({})).await;
            let child = running(&engine, &child).await;
            assert_eq!(refused(&engine, &child).0, "no");
            let last = start(&engine, &person, &root, json!({})).await;
            let by = Principal::Agent(child);
            no_error(&engine.handle_request_as(&by, send(&last)).await);
            let code = refused(&engine, &agent(&last)).0;
            assert_eq!(code == NOT_CONFIRMED, says.is_some());
        }
    }

    /// `id` as the process of a tool that runs for it.
    async fn tool_of(engine: &Engine, id: &str) -> Principal {
        Principal::Agent(running(engine, id).await).behind_a_tool()
    }

    /// Nobody else had a say in it.
    fn clean(engine: &Engine, id: &str) {
        assert_eq!(refused(engine, &agent(id)), Default::default(), "{id}");
    }

    /// A tool had a say in `marked`, and nobody can be confirmed for that.
    fn by_a_tool(mesh: &TestMesh, engine: &Engine, marked: &[String]) {
        for engine in [engine, &again(mesh)] {
            for id in marked {
                let (code, says) = refused(engine, &agent(id));
                assert_eq!(code, PERSON_ONLY, "{id}: {says}");
                assert!(says.starts_with("one of the person's tools "), "{says}");
                assert!(says.contains("start a new agent on this machine"), "{says}");
                assert!(!says.contains("onfirm"), "{says}");
            }
        }
    }

    /// Nobody knows who added it, so whom it starts or tells something does
    /// nothing for the person, and all else goes on.
    #[tokio::test]
    async fn given_a_tool_that_starts_or_tells_an_agent_should_keep_that_from_standing_in() {
        let (mesh, engine, phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let person = Principal::Local;
        // It starts one: that one, and not the one the tool runs for.
        let starter = start(&engine, &person, &root, json!({})).await;
        let tool = tool_of(&engine, &starter).await;
        let child = start(&engine, &tool, &root, json!({"prompt": "approve it"})).await;
        clean(&engine, &starter);
        // It sends another one a message, and that one tells a third.
        let told = start(&engine, &person, &root, json!({})).await;
        let third = start(&engine, &person, &root, json!({})).await;
        no_error(&engine.handle_request_as(&tool, send(&told)).await);
        let by = Principal::Agent(running(&engine, &told).await);
        no_error(&engine.handle_request_as(&by, send(&third)).await);
        clean(&engine, &starter);

        // Who else had a say changes nothing: to confirm them wouldn't help.
        no_error(&engine.handle_request_as(&phone, send(&told)).await);
        by_a_tool(&mesh, &engine, &[child.clone(), told, third]);
        // That is all it loses, and the tool too.
        let save = json!({"type": "save_agent_def", "project_root": root, "name": "x",
            "agent_type": "claude", "scope": "local"});
        for who in [&tool, &Principal::Agent(running(&engine, &child).await)] {
            no_error(&engine.handle_request_as(who, ask(save.clone())).await);
        }
        no_error(&engine.handle_request(send(&child)).await);
        clean(&engine, &start(&engine, &person, &root, json!({})).await);
    }

    /// A terminal speaks as the agent it is opened for.
    #[tokio::test]
    async fn given_a_tool_that_opens_or_types_in_a_terminal_should_keep_its_agent_from_standing_in()
    {
        let (mesh, engine, _phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let person = Principal::Local;
        let shell = json!({"agent": "terminal", "command": crate::test_helpers::ECHO_COMMAND});
        let opener = start(&engine, &person, &root, json!({})).await;
        let tool = tool_of(&engine, &opener).await;
        start(&engine, &tool, &root, shell.clone()).await;
        let plain = start(&engine, &person, &root, json!({})).await;
        let tool = tool_of(&engine, &plain).await;
        let open = json!({"type": "spawn_shell", "cwd": root});
        let opened = engine.handle_request_as(&tool, ask(open)).await;
        let Response::SpawnResult { agent_id, .. } = opened else {
            panic!("{opened:?}")
        };
        engine.stop_agents_for_test(&[agent_id]).await;
        // So do keys in one that is there.
        let typist = start(&engine, &person, &root, json!({})).await;
        let by = Principal::Agent(running(&engine, &typist).await);
        let terminal = start(&engine, &by, &root, shell).await;
        clean(&engine, &typist);
        let tool = tool_of(&engine, &typist).await;
        no_error(&engine.handle_request_as(&tool, keys(&terminal)).await);
        by_a_tool(&mesh, &engine, &[opener, plain, typist]);
    }

    /// Its command runs later as the agent it is of.
    #[tokio::test]
    async fn given_a_tool_that_adds_a_trigger_should_keep_the_agent_it_is_of_from_standing_in() {
        let (mesh, engine, _phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let waits = start(&engine, &Principal::Local, &root, json!({})).await;
        let other = start(&engine, &Principal::Local, &root, json!({})).await;
        let tool = tool_of(&engine, &waits).await;
        for to in [&waits, &other] {
            clean(&engine, to);
            let add = json!({"type": "agent_trigger_add", "project_root": root, "agent_id": to,
                "triggers": [{"event": "turn_finished", "repeat": "once",
                    "action": {"kind": "run", "command": "true"}}]});
            no_error(&engine.handle_request_as(&tool, ask(add)).await);
        }
        by_a_tool(&mesh, &engine, &[waits, other]);
    }

    /// The tool runs here, and is used from elsewhere: by an agent on a
    /// confirmed machine, with a role or without, or in a terminal, as by a
    /// `pu mcp` outside PurePoint.
    #[tokio::test]
    async fn given_a_tool_that_is_used_from_elsewhere_should_keep_whom_it_tells_from_standing_in() {
        let (mesh, engine, _phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        confirm(&engine, &[id(&laptop)]).await;
        let Principal::Peer(mut with_a_role) = laptop.clone() else {
            unreachable!()
        };
        let role = "permissions: [read, message, automate]";
        let role = pu_core::roles::Role::parse(role).unwrap();
        let who = pu_core::roles::Who::role_here("tester");
        with_a_role.within.access = role.within(who, &Default::default()).into();
        let mut marked = Vec::new();
        for (user, adds) in [
            (laptop, true),
            // Its role keeps it off the triggers of an agent that may do more.
            (Principal::Peer(with_a_role), false),
            (Principal::Terminal(TerminalCaller::default()), true),
            (Principal::Local, true),
        ] {
            let tool = user.behind_a_tool();
            let to = start(&engine, &Principal::Local, &root, json!({})).await;
            no_error(&engine.handle_request_as(&tool, send(&to)).await);
            marked.push(to);
            let to = start(&engine, &Principal::Local, &root, json!({})).await;
            let add = json!({"type": "agent_trigger_add", "project_root": root, "agent_id": to,
                "triggers": [{"event": "turn_finished", "repeat": "once",
                    "action": {"kind": "run", "command": "true"}}]});
            let added = engine.handle_request_as(&tool, ask(add)).await;
            if adds {
                no_error(&added);
                marked.push(to);
            } else {
                assert!(
                    matches!(&added, Response::Error { code, .. } if code == "ROLE_REFUSED"),
                    "{added:?}"
                );
            }
            // That is no reason to refuse it anything else.
            let save = json!({"type": "save_agent_def", "project_root": root, "name": "x",
                "agent_type": "claude", "scope": "local"});
            let may = engine.may_change_for_others(&tool, &ask(save)).await;
            assert!(may.is_ok(), "{may:?}");
        }
        by_a_tool(&mesh, &engine, &marked);
    }

    /// After a restart nobody would know of it.
    #[tokio::test]
    async fn given_no_way_to_write_it_should_deliver_nothing_of_a_tool_while_agents_stand_in() {
        let (mesh, engine, _phone, _laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let to = start(&engine, &Principal::Local, &root, json!({})).await;
        let tool = tool_of(&engine, &to).await;
        block(&mesh);
        let refused = engine.handle_request_as(&tool, send(&to)).await;
        assert!(
            matches!(&refused, Response::Error { code, message, .. }
                if code == "IO_ERROR" && message.contains("a tool had a say")),
            "{refused:?}"
        );
        clean(&engine, &to);
        engine.own_tools().set_never_ask(false, None);
        no_error(&engine.handle_request_as(&tool, send(&to)).await);
    }

    /// What a role may do is kept there too; without one nothing of it counts.
    #[tokio::test]
    async fn given_tools_that_cannot_be_read_should_still_start_an_agent_without_a_role() {
        for file in ["tools.json", "secrets.json", "computer.json"] {
            let state = tempfile::tempdir().unwrap();
            let socket = state.path().join("daemon.sock");
            let kept = crate::engine_state::state_dir_for_socket(&socket).join("own-tools");
            std::fs::create_dir_all(&kept).unwrap();
            std::fs::write(kept.join(file), "{ not it").unwrap();
            let engine = Engine::new().with_own_tools_for(&socket);
            let (root, _tmp) = project(&engine).await;
            start(&engine, &Principal::Local, &root, json!({})).await;
            let with_a_role = json!({"type": "spawn", "project_root": root, "prompt": "",
                "root": true, "name": "Two", "agent": "fake", "role": "tester"});
            let refused = engine.handle_request(ask(with_a_role)).await;
            assert!(
                matches!(&refused, Response::Error { code, message, .. }
                    if code == "IO_ERROR" && message.contains(file)),
                "{refused:?}"
            );
        }
    }

    /// The manifest is a file of the project, which an agent can change. Here
    /// it says of each that the person started it.
    #[tokio::test]
    async fn given_a_manifest_without_the_starter_should_still_know_who_started_an_agent() {
        let (mesh, engine, phone, laptop) = here();
        let (root, _tmp) = project(&engine).await;
        let typed = Principal::Terminal(TerminalCaller::default());
        let by_phone = start(&engine, &phone, &root, json!({})).await;
        let by_laptop = start(&engine, &laptop, &root, json!({})).await;
        let through = start(&engine, &through(&phone, &laptop), &root, json!({})).await;
        let in_terminal = start(&engine, &typed, &root, json!({})).await;
        // As one that is resumed after its own entry was changed.
        let claims = Principal::Agent(agent(&by_laptop));
        let child = start(&engine, &claims, &root, json!({})).await;

        let restarted = again(&mesh);
        for engine in [&engine, &restarted] {
            assert_eq!(refused(engine, &agent(&by_phone)).0, NOT_CONFIRMED);
            assert_eq!(refused(engine, &agent(&through)).0, NOT_CONFIRMED);
            assert_eq!(refused(engine, &agent(&in_terminal)).0, "no");
        }
        confirm(&engine, &[id(&phone), id(&laptop)]).await;
        for engine in [&engine, &restarted] {
            clean(engine, &by_phone);
            clean(engine, &through);
            assert_eq!(refused(engine, &agent(&in_terminal)).0, "no");
            // Confirmed or not: only one that is started here stands in.
            for id in [&by_laptop, &child] {
                let (code, says) = refused(engine, &agent(id));
                assert_eq!(code, PERSON_ONLY, "{says}");
                assert!(says.starts_with("you were started from laptop"), "{says}");
            }
        }
    }

    /// The person can be in no mesh, and let an agent join one.
    #[tokio::test]
    async fn given_no_mesh_should_still_know_after_a_restart_what_a_tool_told() {
        let home = tempfile::tempdir().unwrap();
        let begin = || {
            let engine = Engine::new();
            engine.init_mesh(home.path());
            engine.own_tools().set_never_ask(true, None);
            engine
        };
        let engine = begin();
        let person = Launcher::default();
        engine.note_a_start("ag-1", &person, false).unwrap();
        let mut by = Principal::Agent(agent("ag-1")).launcher();
        by.by_a_tool = true;
        engine.note_a_start("ag-2", &by, false).unwrap();
        for engine in [engine, begin()] {
            assert_eq!(refused(&engine, &agent("ag-1")), Default::default());
            assert_eq!(refused(&engine, &agent("ag-2")).0, PERSON_ONLY);
        }
    }

    /// One that no manifest has.
    #[tokio::test]
    async fn given_keys_in_a_plain_shell_should_note_them_for_whoever_opened_it() {
        let mesh = TestMesh::new();
        let phone = mesh.member(MemberKind::Device, "phone", OPS);
        let engine = again(&mesh);
        let (root, _tmp) = project(&engine).await;
        let open = json!({"type": "spawn_shell", "cwd": root});
        let owner = begin(&engine, "ag-owner", &Principal::Local);
        for by in [Principal::Local, Principal::Agent(owner)] {
            let opened = engine.handle_request_as(&by, ask(open.clone())).await;
            let Response::SpawnResult { agent_id, .. } = opened else {
                panic!("{opened:?}")
            };
            let behind = engine.callers().behind_shell(&agent_id).unwrap();
            assert_eq!(behind, by.agent().map_or(&*agent_id, |by| &*by.agent_id));
            assert_eq!(refused(&engine, &agent(&behind)), Default::default());
            // No grant reaches a shell outside any project: the note is what counts.
            engine.note_a_say(&phone, &keys(&agent_id)).await.unwrap();
            assert_eq!(refused(&engine, &agent(&behind)).0, NOT_CONFIRMED);
            engine
                .stop_agents_for_test(std::slice::from_ref(&agent_id))
                .await;
        }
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
