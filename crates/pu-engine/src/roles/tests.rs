use std::path::Path;

use serde_json::json;

use super::*;
use crate::principal::ApprovedThere;

const PROJECT: &str = "/work";

fn role(yaml: &str) -> Arc<Access> {
    Arc::new(
        Role::parse(yaml)
            .unwrap()
            .within(pu_core::roles::Who::role_here("tester"), &Access::full()),
    )
}

fn agent(access: &Arc<Access>) -> AgentCaller {
    AgentCaller {
        agent_id: "ag-1".into(),
        run_id: "r-1".into(),
        project_root: PROJECT.into(),
        started_by: Vec::new(),
        call: None,
        access: Arc::clone(access),
        by_a_tool: false,
    }
}

fn request(value: serde_json::Value) -> Request {
    serde_json::from_value(value).unwrap()
}

/// What `access` is told of `value`, or nothing when it may.
fn told(access: &Arc<Access>, value: serde_json::Value) -> Option<String> {
    let refused = check(&agent(access), &request(value), false).err()?;
    match *refused {
        Response::Error { code, message, .. } => {
            assert_eq!(code, ROLE_REFUSED);
            Some(message)
        }
        other => panic!("{other:?}"),
    }
}

fn permitted(names: &str) -> Arc<Access> {
    role(&format!("permissions: [{names}]"))
}

fn confined(names: &str) -> Arc<Access> {
    role(&format!("permissions: [{names}]\ncommands: [git status]"))
}

fn spawn(more: serde_json::Value) -> serde_json::Value {
    let mut spawn = json!({"type": "spawn", "project_root": PROJECT, "prompt": "go"});
    spawn
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    spawn
}

#[test]
fn given_a_request_should_need_its_permission_wherever_it_is_carried() {
    let kill = json!({"type": "kill", "project_root": PROJECT, "target": {"agent": "ag-2"}});
    let there = json!({"type": "mesh_peer_call", "member": "m-1", "request": kill});
    for request in [kill, there] {
        let refused = told(&permitted("read, message"), request.clone()).unwrap();
        assert!(
            refused.contains("`tester`") && refused.contains("`control`"),
            "{refused}"
        );
        assert_eq!(told(&permitted("control"), request), None);
    }
}

#[test]
fn given_a_spawn_should_also_need_what_it_brings() {
    let access = permitted("read, start");
    assert_eq!(told(&access, spawn(json!({}))), None);
    for (more, needs) in [
        (json!({"command": "make"}), "terminal_input"),
        (json!({"agent": "terminal"}), "terminal_input"),
        (json!({"trigger": "ci"}), "automate"),
    ] {
        let nested = json!({
            "type": "nested_worktree", "project_root": PROJECT,
            "parent_worktree_id": "wt-1", "request": spawn(more.clone()),
        });
        for request in [spawn(more), nested] {
            let refused = told(&access, request).unwrap();
            assert!(refused.contains(&format!("`{needs}`")), "{refused}");
        }
    }
}

#[test]
fn given_an_agent_should_never_answer_itself_or_approve_a_role() {
    let full = Arc::new(Access::full());
    let respond = |id: &str| {
        json!({"type": "conversation_respond", "agent_id": id, "request_id": "q",
               "decision": {"option_id": "allow"}})
    };
    assert_eq!(told(&full, respond("ag-2")), None);
    assert!(
        told(&full, respond("ag-1"))
            .unwrap()
            .contains("own questions")
    );
    let mode = |id: &str| json!({"type": "conversation_set_mode", "agent_id": id, "mode": "auto"});
    assert_eq!(told(&full, mode("ag-2")), None);
    assert!(
        told(&full, mode("ag-1"))
            .unwrap()
            .contains("asked approval for")
    );
    let model = json!({"type": "conversation_set_model", "agent_id": "ag-1", "model": "m"});
    assert_eq!(told(&full, model), None);
    let approve =
        json!({"type": "role_approve", "project_root": PROJECT, "name": "x", "digest": "d"});
    assert!(told(&full, approve).unwrap().contains("only the person"));
}

#[test]
fn given_a_report_should_need_nothing_more_about_its_own_loop_alone() {
    let report = |id: &str| {
        json!({"type": "agent_trigger_report", "project_root": PROJECT, "agent_id": id,
               "report": "stuck"})
    };
    let access = permitted("message");
    assert_eq!(told(&access, report("ag-1")), None);
    assert!(
        told(&access, report("ag-2"))
            .unwrap()
            .contains("`automate`")
    );
}

#[test]
fn given_an_address_that_runs_code_should_need_browser_script() {
    let open = |url: &str| json!({"type": "browser", "project_root": PROJECT, "op": {"action": "open", "url": url}});
    let access = permitted("browser");
    assert_eq!(told(&access, open("https://example.com/javascript:")), None);
    for url in ["javascript:alert(1)", " JaVa\nscript:alert(1)"] {
        assert!(
            told(&access, open(url))
                .unwrap()
                .contains("`browser_script`"),
            "{url:?}"
        );
    }
}

#[test]
fn given_a_confined_role_should_not_reach_past_its_lists_through_the_daemon() {
    let names = "read, start, files, browser, browser_script, automate";
    let (held, free) = (
        confined(names),
        permitted(&format!("{names}, terminal_input")),
    );
    for request in [
        json!({"type": "fs_write", "project_root": PROJECT, "path": "a", "data_base64": ""}),
        json!({"type": "browser", "project_root": PROJECT,
               "op": {"action": "screenshot", "path": "/x.png"}}),
        json!({"type": "browser", "project_root": PROJECT,
               "op": {"action": "open", "url": "FILE:///etc/passwd"}}),
        json!({"type": "browser", "project_root": PROJECT,
               "op": {"action": "navigate", "url": "data:text/html,x"}}),
        spawn(json!({"extra_args": ["--dangerously-skip-permissions"]})),
        spawn(json!({"no_auto": true})),
        spawn(json!({"mode": "terminal"})),
        json!({"type": "evaluate_gate", "event": "pre-commit", "project_root": PROJECT,
               "worktree_path": "/other"}),
        json!({"type": "open_machine_home"}),
        json!({"type": "mesh_peer_call", "member": "m-1", "request":
               {"type": "spawn_machine_home", "scope": "s", "request_id": "r",
                "launch": spawn(json!({"project_root": ""}))}}),
        spawn(json!({"project_root": "/other"})),
        json!({"type": "run_swarm", "project_root": "/other", "swarm_name": "s"}),
    ] {
        let refused = told(&held, request.clone());
        assert!(
            refused.as_ref().is_some_and(|said| said.contains("lists")),
            "{request} {refused:?}"
        );
        assert_eq!(told(&free, request), None);
    }
    let open = |url: &str| json!({"type": "browser", "project_root": PROJECT, "op": {"action": "open", "url": url}});
    for request in [
        spawn(json!({})),
        json!({"type": "mesh_peer_call", "member": "m-1",
               "request": spawn(json!({"project_root": "/there"}))}),
        open("localhost:3000/a"),
        open("example.com"),
        open("https://example.com/file:/x"),
    ] {
        assert_eq!(told(&held, request), None);
    }
}

async fn state(dir: &Path) -> EngineState {
    EngineState::open(dir, "none", None, Default::default()).unwrap()
}

#[tokio::test]
async fn given_a_daemon_that_starts_again_should_know_what_each_agent_may_do() {
    let dir = tempfile::tempdir().unwrap();
    let access = confined("read");
    {
        let kept = Roles::default();
        kept.open(state(dir.path()).await).await.unwrap();
        kept.give("ag-1", &access).await.unwrap();
        kept.give("ag-full", &Arc::default()).await.unwrap();
        kept.give("ag-gone", &access).await.unwrap();
        kept.forget("ag-gone").await;
        kept.state.get().unwrap().release();
    }
    let opened = state(dir.path()).await;
    opened
        .call(|conn| {
            conn.execute(
                "INSERT INTO agent_access VALUES ('ag-odd', '{\"role\": 1}', 0)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let kept = Roles::default();
    kept.open(opened).await.unwrap();

    assert_eq!(kept.of("ag-1", Some("tester"), &[]).unwrap(), access);
    // Its manifest entry says nothing: what was kept counts.
    assert_eq!(kept.of("ag-1", None, &[]).unwrap(), access);
    assert!(kept.of("ag-full", None, &[]).unwrap().is_full());
    // Nobody knows any more what these may do.
    for (id, role) in [("ag-gone", Some("tester")), ("ag-odd", None)] {
        let refused = kept.of(id, role, &[]).unwrap_err();
        assert!(matches!(*refused, Response::Error { code, .. } if code == ROLE_INVALID));
    }
}

fn launcher(access: &Arc<Access>) -> Launcher {
    Launcher {
        access: Arc::clone(access),
        ..Launcher::default()
    }
}

fn code(answer: &Response) -> &str {
    match answer {
        Response::Error { code, .. } => code,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn given_a_project_role_should_start_agents_only_as_it_was_approved() {
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let root = project.path().to_str().unwrap();
    let dir = project.path().join(".pu/roles");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |content: &str| std::fs::write(dir.join("builder.yaml"), content).unwrap();
    write("permissions: [read]");

    let full = launcher(&Arc::default());
    let start = async || settle(engine.roles(), root, Some("builder"), &full, false, 0).await;
    assert_eq!(code(&start().await.unwrap_err()), ROLE_NOT_APPROVED);

    let Response::RoleList { roles } = engine.handle_role_list(root).await else {
        panic!("no roles");
    };
    let listed = roles.iter().find(|role| role.name == "builder").unwrap();
    assert!(!listed.approved);
    let approve = async |digest: &str| {
        let person = Principal::Local;
        engine
            .handle_role_approve(&person, root, "builder", digest)
            .await
    };
    assert_eq!(code(&approve("something else").await), "ROLE_CHANGED");
    assert!(matches!(approve(&listed.digest).await, Response::Ok));
    let access = start().await.unwrap();
    assert_eq!(access.name(), Some("builder"));
    assert!(access.allows(Permission::Read) && !access.allows(Permission::Start));

    // One word more, and it is another role.
    write("permissions: [read, start]");
    assert_eq!(code(&start().await.unwrap_err()), ROLE_NOT_APPROVED);
    let Response::RoleList { roles } = engine.handle_role_list(root).await else {
        panic!("no roles");
    };
    let changed = roles.iter().find(|role| role.name == "builder").unwrap();
    let before = changed.approved_before.as_deref();
    assert_eq!(
        (changed.approved, before),
        (false, Some("permissions: [read]"))
    );
    // Unless it was approved where the start comes from.
    let role = roles::find(Some(project.path()), "builder")
        .unwrap()
        .unwrap();
    let there = Launcher {
        approved: ApprovedThere {
            digests: vec![digest(&role.content)].into(),
            confirm_first: None,
        },
        ..full.clone()
    };
    // Not by a computer that isn't confirmed here, which it says.
    let mut unconfirmed = there.clone();
    unconfirmed.approved.confirm_first = Some("Confirm Laptop on Desk first.".into());
    // Who names no role never hears of it.
    let free = settle(engine.roles(), root, None, &unconfirmed, false, 0).await;
    let as_ever = settle(engine.roles(), root, None, &there, false, 0).await;
    assert_eq!(free.unwrap(), as_ever.unwrap());
    let refused = settle(
        engine.roles(),
        root,
        Some("builder"),
        &unconfirmed,
        false,
        0,
    )
    .await;
    let Err(Response::Error { code, message, .. }) = refused else {
        panic!("{refused:?}")
    };
    assert_eq!(code, ROLE_NOT_APPROVED);
    assert!(
        message.ends_with("Tell them: Confirm Laptop on Desk first."),
        "{message}"
    );
    let access = settle(engine.roles(), root, Some("builder"), &there, false, 0).await;
    let access = access.unwrap();
    assert!(access.allows(Permission::Start));
    // Whose role it is: this project's.
    let who = Who::Role {
        name: "builder".into(),
        project: Some(root.to_owned()),
        machine: None,
    };
    assert_eq!(access.chain.len(), 1);
    assert_eq!(access.chain[0].who, who);
}

#[tokio::test]
async fn given_who_starts_an_agent_should_note_who_is_above_it() {
    use pu_core::types::LaunchedBy;
    let kept = Roles::default();
    let by = |by: LaunchedBy, agents: &[&str], access: Access| Launcher {
        by,
        agents: agents.iter().map(|it| (*it).to_owned()).collect(),
        access: Arc::new(access),
        ..Launcher::default()
    };
    let member = |id: &str| LaunchedBy::Peer { member: id.into() };
    let agent = Access::without_a_role(None);
    let there = Who::NoRoleOn {
        machine: "m-1".into(),
    };
    let of_there = Access::full().asked_by(there.clone());
    for (by, above) in [
        (by(LaunchedBy::Local, &[], Access::full()), None),
        (by(LaunchedBy::Local, &["ag-1"], agent), Some(Who::NoRole)),
        // An agent can type in a terminal of the person's.
        (
            by(LaunchedBy::Local, &["terminal"], Access::full()),
            Some(Who::NoRole),
        ),
        // A phone is the person's. Of another machine nobody says who asked.
        (by(member("d-1"), &["d-1"], Access::full()), None),
        // Also where a machine passes it on, and what one starts of theirs.
        (by(member("d-1"), &["d-1", "m-1"], Access::full()), None),
        (
            by(
                LaunchedBy::Local,
                &["ag-1", "d-1", "m-1"],
                Access::without_a_role(None),
            ),
            Some(Who::NoRole),
        ),
        (
            by(member("m-1"), &["m-1"], Access::full()),
            Some(there.clone()),
        ),
        (
            by(member("m-1"), &["m-1"], of_there.clone()),
            Some(there.clone()),
        ),
        (
            by(LaunchedBy::Local, &["ag-1", "m-1"], of_there),
            Some(there),
        ),
    ] {
        let settled = settle(&kept, PROJECT, None, &by, false, 0).await.unwrap();
        assert_eq!(*settled, Access::without_a_role(above.clone()), "{by:?}");
        // It has no row of its own, and is the same after a restart.
        assert_eq!(kept.of("ag-x", None, &by.agents).unwrap(), settled);
        let reviewer = settle(&kept, PROJECT, Some(roles::REVIEWER), &by, false, 0);
        let reviewer = reviewer.await.unwrap();
        let above: Vec<_> = above.into_iter().collect();
        assert_eq!(
            pu_core::roles::SaidOf::of(&reviewer.chain).unwrap().above,
            above
        );
        // A terminal is its owner's.
        assert_eq!(
            settle(&kept, PROJECT, None, &by, true, 0).await.unwrap(),
            by.access
        );
    }
}

#[tokio::test]
async fn given_a_role_kept_by_a_daemon_from_before_should_note_once_that_nobody_knows_whose() {
    let dir = tempfile::tempdir().unwrap();
    let mut access = (*role("permissions: [read]")).clone();
    access.chain.clear();
    let row = serde_json::to_string(&access).unwrap();
    assert!(!row.contains("chain"), "{row}");
    let opened = state(dir.path()).await;
    opened
        .call(move |conn| {
            conn.execute("INSERT INTO agent_access VALUES ('ag-old', ?1, 0)", [row])?;
            Ok(())
        })
        .await
        .unwrap();
    let kept = Roles::default();
    kept.open(opened.clone()).await.unwrap();
    let read = kept.of("ag-old", Some("tester"), &[]).unwrap();
    let name = "tester".to_owned();
    assert_eq!(read.chain[0].who, Who::Unknown { name });
    assert_eq!(read.permissions, access.permissions);
    let row = opened.call(|conn| {
        let sql = "SELECT access FROM agent_access WHERE agent_id = 'ag-old'";
        Ok(conn.query_row(sql, [], |row| row.get::<_, String>(0))?)
    });
    let row = row.await.unwrap();
    assert_eq!(serde_json::from_str::<Access>(&row).unwrap(), *read);
}

#[tokio::test]
async fn given_a_role_should_tell_another_machine_whose_it_is_only_where_that_matters() {
    let kept = Roles::default();
    let send = async |access: &Arc<Access>, what: serde_json::Value| {
        let caller = Principal::Agent(agent(access));
        let sent = kept
            .sent(
                &caller,
                &caller.access(),
                request(what),
                None,
                Some("m-here"),
            )
            .await;
        match sent.unwrap() {
            Request::Within { access, .. } => Some(access),
            _ => None,
        }
    };
    let call =
        json!({"type": "own_tool_call", "call": {"entry": "hand", "tool": "act", "chat": "x"}});
    let start = json!({"type": "create_worktree", "project_root": "/p"});
    let look = json!({"type": "status", "project_root": "/p"});
    let plain = role("permissions: [read, start]");
    let here = Who::role_here("tester").told_by("m-here");
    for what in [&call, &start] {
        let sent = send(&plain, what.clone()).await.unwrap();
        assert_eq!(sent.chain[0].who, here, "{what}");
    }
    assert!(send(&plain, look.clone()).await.unwrap().chain.is_empty());
    // One that keeps it from something is never left out.
    let held = role("permissions: [read]\ncomputer: {level: ask}");
    let sent = send(&held, look.clone()).await.unwrap();
    assert_eq!(
        (&sent.chain[0].who, sent.computer()),
        (&here, roles::Trust::Ask)
    );
    // Without a role there is nothing to say of what it only looks at.
    let any = Arc::new(Access::without_a_role(Some(Who::NoRole)));
    assert_eq!(send(&any, look).await, None);
    assert_eq!(send(&any, call).await.unwrap(), *any);
}

#[tokio::test]
async fn given_an_agent_with_a_role_should_start_no_one_above_it() {
    let kept = Roles::default();
    let start = async |yaml: &str, name: Option<&str>| {
        settle(&kept, PROJECT, name, &launcher(&role(yaml)), false, 0).await
    };
    // Its own role goes on, whole.
    let own = "permissions: [read, start]";
    assert_eq!(*start(own, None).await.unwrap(), role(own).starts());
    // Another only if its role says so, and never with more than it has.
    assert_eq!(
        code(&start(own, Some(roles::REVIEWER)).await.unwrap_err()),
        ROLE_REFUSED
    );
    let lead = "permissions: [read, start]\nmay_start: [reviewer]";
    let reviewer = start(lead, Some(roles::REVIEWER)).await.unwrap();
    assert!(reviewer.is_confined());
    assert!(!reviewer.allows(Permission::Message));
    assert_eq!(code(&start(lead, None).await.unwrap_err()), ROLE_REFUSED);
    let none = start("permissions: [read]", None).await.unwrap_err();
    assert!(matches!(&none, Response::Error { message, .. } if message.contains("`start`")));
}

#[tokio::test]
async fn given_another_machine_should_be_told_of_a_role_and_never_ignore_it() {
    let kept = Roles::default();
    let person = Principal::Local;
    let plain = kept
        .sent(
            &person,
            &person.access(),
            request(spawn(json!({}))),
            None,
            Some("m-here"),
        )
        .await
        .unwrap();
    assert!(matches!(plain, Request::Spawn { .. }));
    let named = request(spawn(json!({"role": "reviewer"})));
    let sent = kept
        .sent(&person, &person.access(), named, None, Some("m-here"))
        .await
        .unwrap();
    assert!(matches!(&sent, Request::Within { access, .. } if access.is_full()));
    let limited = Principal::Agent(agent(&permitted("read, start")));
    let sent = kept
        .sent(
            &limited,
            &limited.access(),
            request(spawn(json!({}))),
            None,
            Some("m-here"),
        )
        .await
        .unwrap();
    assert!(matches!(&sent, Request::Within { access, .. } if access.role == "tester"));
    // An agent without limits there is still no person.
    let change = || {
        let runs = json!({"kind": "web", "url": "https://x.com"});
        request(json!({"type": "own_tool_save", "tool": {"name": "x", "runs": runs}}))
    };
    let any = Principal::Agent(agent(&Arc::new(Access::full())));
    let sent = kept
        .sent(&any, &any.access(), change(), None, Some("m-here"))
        .await
        .unwrap();
    assert!(
        matches!(&sent, Request::Within { agent: Some(agent), .. } if agent.agent_id == "ag-1"),
        "{sent:?}"
    );
    // Nor does its steer cut off a turn there.
    let steer = || {
        let steer = json!({"type": "conversation_submit_steered", "agent_id": "ag-2", "request_id": "r", "text": "x"});
        request(steer)
    };
    let sent = kept
        .sent(&any, &any.access(), steer(), None, Some("m-here"))
        .await
        .unwrap();
    assert!(
        matches!(&sent, Request::Within { agent: Some(agent), .. } if agent.agent_id == "ag-1")
    );
    let queued = json!({"type": "conversation_steer", "agent_id": "ag-2", "queued_id": "q"});
    let terminal = Principal::Terminal(Default::default());
    for (who, asked) in [(&any, request(queued)), (&terminal, steer())] {
        let sent = kept
            .sent(who, &who.access(), asked, None, Some("m-here"))
            .await
            .unwrap();
        assert!(
            matches!(&sent, Request::Within { agent: Some(_), .. }),
            "{sent:?}"
        );
    }
    let sent = kept
        .sent(&person, &person.access(), steer(), None, Some("m-here"))
        .await
        .unwrap();
    assert!(matches!(sent, Request::ConversationSubmitSteered { .. }));
    let sent = kept
        .sent(&person, &person.access(), change(), None, Some("m-here"))
        .await
        .unwrap();
    assert!(matches!(sent, Request::OwnToolSave { .. }));
}

#[test]
fn given_a_sign_in_to_a_tool_should_leave_it_to_the_person() {
    let full = Arc::new(Access::full());
    for ask in [
        json!({"type": "own_tool_sign_in", "name": "x", "return_to": "http://127.0.0.1:1/"}),
        json!({"type": "own_tool_signed_in", "name": "x", "address": "http://127.0.0.1:1/?code=1"}),
    ] {
        assert!(told(&full, ask).unwrap().contains("only the person"));
    }
}

/// Each agent of a chain may be on another machine: its access goes there
/// as it is, and no role further down gives back what one above took.
#[tokio::test]
async fn given_a_chain_of_agents_should_never_give_back_what_one_above_lacks() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(".pu/roles");
    std::fs::create_dir_all(&dir).unwrap();
    let builder = "permissions: [read, start, message, files]\nmay_start: [helper]";
    let helper = "permissions: [read, start, message, terminal_input]\nmay_start: [builder]";
    std::fs::write(dir.join("builder.yaml"), builder).unwrap();
    std::fs::write(dir.join("helper.yaml"), helper).unwrap();
    let root = project.path().to_str().unwrap();
    let kept = Roles::default();
    let start = async |by: &Arc<Access>, name: &str| {
        let sent = serde_json::to_string(&**by).unwrap();
        let by = Launcher {
            access: Arc::new(serde_json::from_str(&sent).unwrap()),
            approved: ApprovedThere {
                digests: vec![digest(builder), digest(helper)].into(),
                confirm_first: None,
            },
            ..Launcher::default()
        };
        settle(&kept, root, Some(name), &by, false, 0).await
    };

    let lead =
        role("permissions: [read, start, message, terminal_input]\nmay_start: [builder, helper]");
    let first = start(&lead, "builder").await.unwrap();
    let second = start(&first, "helper").await.unwrap();
    for (permission, has) in [
        (Permission::Read, true),
        (Permission::Start, true),
        (Permission::Message, true),
        // The builder had none, so the helper has none, whatever its role says.
        (Permission::TerminalInput, false),
        (Permission::Files, false),
    ] {
        assert_eq!(second.allows(permission), has, "{permission:?}");
    }
    // Nor does it start what only its own role names.
    let third = start(&second, "builder").await;
    assert!(third.is_err(), "{third:?}");
}

#[tokio::test]
async fn given_a_level_the_person_chose_should_write_and_approve_only_that() {
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let root = project.path().to_str().unwrap();
    let dir = project.path().join(".pu").join("roles");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("builder.yaml");
    let before = "# Mine\npermissions: [read]\ncomputer:\n  level: full # why\n  rules:\n    - {what: pay, answer: never}\n";
    std::fs::write(&file, before).unwrap();
    let info = async || {
        let Response::RoleList { roles } = engine.handle_role_list(root).await else {
            panic!("no roles");
        };
        let found = roles.into_iter().find(|role| role.name == "builder");
        found.unwrap()
    };
    let choose = async |who: &Principal, digest: &str, trust| {
        engine
            .handle_role_trust_set(who, (root, "builder", digest), trust)
            .await
    };
    let person = Principal::Local;
    let role = info().await;
    assert_eq!(role.path.as_deref(), file.to_str());
    assert_eq!(role.rules[0].about, "pay anywhere");
    // What they haven't looked at isn't approved on the way.
    let refused = choose(&person, &role.digest, Some(Trust::Off)).await;
    assert_eq!(code(&refused), ROLE_NOT_APPROVED);
    engine
        .handle_role_approve(&person, root, "builder", &role.digest)
        .await;
    for who in [
        Principal::Agent(agent(&Arc::default())),
        Principal::Terminal(Default::default()),
    ] {
        let refused = choose(&who, &role.digest, Some(Trust::Off)).await;
        assert_eq!(code(&refused), PERSON_ONLY);
    }
    let refused = choose(&person, "another", Some(Trust::Off)).await;
    assert_eq!(code(&refused), "ROLE_CHANGED");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert_eq!(engine.own_tools().lowerings().unwrap(), 0);

    let full = launcher(&Arc::default());
    let start = async || {
        let lowerings = engine.own_tools().lowerings().unwrap();
        settle(
            engine.roles(),
            root,
            Some("builder"),
            &full,
            false,
            lowerings,
        )
        .await
        .unwrap()
    };
    let allows = |access: &Access| engine.own_tools().held(access).unwrap().computer();
    let first = start().await;
    for (trust, level, first_has, lowerings) in [
        (Some(Trust::Ask), "ask", Trust::Ask, 1),
        (Some(Trust::Off), "off", Trust::Off, 2),
        // More is for whom starts from now on.
        (Some(Trust::Full), "full", Trust::Off, 2),
        (Some(Trust::Full), "full", Trust::Off, 2),
    ] {
        let chosen = choose(&person, &info().await.digest, trust).await;
        assert!(matches!(chosen, Response::RoleList { .. }), "{chosen:?}");
        let written = std::fs::read_to_string(&file).unwrap();
        assert_eq!(written, before.replace("full", level));
        assert!(info().await.approved);
        assert_eq!(engine.own_tools().lowerings().unwrap(), lowerings);
        assert_eq!(allows(&first), first_has);
        assert_eq!(Some(allows(&*start().await)), trust);
    }
    choose(&person, &info().await.digest, None).await;
    let role = info().await.role.unwrap().computer.unwrap();
    assert_eq!((role.level, role.rules.len()), (None, 1));
    let built_in = engine
        .handle_role_trust_set(&person, (root, roles::REVIEWER, "x"), None)
        .await;
    assert_eq!(code(&built_in), ROLE_INVALID);
}

/// The file can't be written, or becomes another meanwhile: whoever runs is
/// held to less, and nobody starts with what it said.
#[cfg(unix)]
#[tokio::test]
async fn given_a_lower_level_that_cant_be_written_should_start_nobody_with_the_old() {
    use std::os::unix::fs::PermissionsExt as _;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let root = project.path().to_str().unwrap();
    let dir = project.path().join(".pu/roles");
    std::fs::create_dir_all(&dir).unwrap();
    let before = "permissions: [read]\ncomputer: {level: full}\n";
    std::fs::write(dir.join("builder.yaml"), before).unwrap();
    let person = Principal::Local;
    let digest = digest(before);
    engine
        .handle_role_approve(&person, root, "builder", &digest)
        .await;
    let full = launcher(&Arc::default());
    let start = async || settle(engine.roles(), root, Some("builder"), &full, false, 0).await;
    let runs = start().await.unwrap();

    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let role = (root, "builder", digest.as_str());
    let refused = engine
        .handle_role_trust_set(&person, role, Some(Trust::Ask))
        .await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code(&refused), "IO_ERROR");
    let held = engine.own_tools().held(&runs).unwrap();
    assert_eq!(held.computer(), Trust::Ask);
    assert_eq!(code(&start().await.unwrap_err()), ROLE_NOT_APPROVED);
}

/// A pipe that nobody writes to holds up nobody.
#[cfg(unix)]
#[tokio::test]
async fn given_a_pipe_for_a_role_should_refuse_it_at_once() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(".pu/roles");
    std::fs::create_dir_all(&dir).unwrap();
    let pipe = dir.join("builder.yaml");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let root = project.path().to_str().unwrap();
    let found = find(root, "builder");
    let found = tokio::time::timeout(std::time::Duration::from_secs(5), found).await;
    // Whoever waits for the pipe goes on, so that a failure ends too.
    if found.is_err() {
        let _ = std::fs::OpenOptions::new().write(true).open(&pipe);
    }
    assert_eq!(code(&found.expect("it waits").unwrap_err()), ROLE_INVALID);
}

/// What an agent approved is said beside the role, with the level that the
/// person had set, until they approve it themselves.
#[tokio::test]
async fn given_a_role_that_an_agent_approved_should_say_so_and_what_the_person_had_set() {
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let root = project.path().to_str().unwrap();
    let dir = project.path().join(".pu/roles");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |content: &str| {
        let content = format!("permissions: [read]\n{content}");
        std::fs::write(dir.join("builder.yaml"), content).unwrap();
    };
    let set = engine.own_tools().set_never_ask(true, None);
    assert!(matches!(
        set,
        Response::ComputerTrust {
            never_ask: true,
            ..
        }
    ));
    let listed = async || {
        let Response::RoleList { roles } = engine.handle_role_list(root).await else {
            panic!("no roles");
        };
        roles
            .into_iter()
            .find(|role| role.name == "builder")
            .unwrap()
    };
    let agent = |id: &str| crate::test_helpers::agent_caller(id, root);
    let approve = async |who: &Principal, content: &str| {
        write(content);
        let digest = listed().await.digest;
        let answer = engine.handle_role_approve(who, root, "builder", &digest);
        let answer = answer.await;
        assert!(matches!(answer, Response::Ok), "{content}: {answer:?}");
        let role = listed().await;
        assert!(role.approved);
        role.approved_by.map(|by| (by.agent, by.raised_from))
    };
    let (ask, full) = ("computer: {level: ask}", "computer: {level: full}");
    let by = |agent: &str, from| Some((agent.to_owned(), from));

    // Nothing of the person's was there before.
    assert_eq!(approve(&agent("ag-0"), full).await, by("ag-0", None));
    assert_eq!(approve(&Principal::Local, ask).await, None);
    // To approve what is approved changes nothing.
    assert_eq!(approve(&agent("ag-1"), ask).await, None);
    let less = "computer: {level: off}";
    assert_eq!(approve(&agent("ag-1"), less).await, by("ag-1", None));
    // It is their level that counts, not what another agent made of it.
    let was = Some(Trust::Ask);
    assert_eq!(approve(&agent("ag-2"), full).await, by("ag-2", was));
    let open = "description: As much as the computer allows";
    assert_eq!(approve(&agent("ag-3"), open).await, by("ag-3", was));

    // It isn't said of a file that changed since, nor of what they approve.
    write("description: Else");
    assert_eq!(listed().await.approved_by, None);
    write(open);
    assert!(listed().await.approved_by.is_some());
    assert_eq!(approve(&Principal::Local, full).await, None);
    assert_eq!(engine.own_tools().role_approvals().unwrap(), []);
}

#[tokio::test]
async fn given_a_rule_for_every_file_should_name_file_and_line_and_let_the_rest_count() {
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let root = project.path().to_str().unwrap();
    let dir = project.path().join(".pu").join("roles");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("builder.yaml");
    let rules = "    - {what: delete, answer: never}\n    - {what: upload, answer: allow}\n";
    let content = format!("permissions: [read]\ncomputer:\n  rules:\n{rules}");
    std::fs::write(&file, content).unwrap();

    let Response::RoleList { roles } = engine.handle_role_list(root).await else {
        panic!("no roles");
    };
    let listed = roles.iter().find(|role| role.name == "builder").unwrap();
    let why = listed.left_out.as_deref().unwrap();
    let place = format!("{}, line 5: ", file.display());
    assert!(why.starts_with(&place), "{why}");
    assert_eq!((&listed.problem, listed.rules.len()), (&None, 1));

    let digest = &listed.digest;
    let person = Principal::Local;
    let approved = engine.handle_role_approve(&person, root, "builder", digest);
    assert!(matches!(approved.await, Response::Ok));
    let full = launcher(&Arc::default());
    let access = settle(engine.roles(), root, Some("builder"), &full, false, 0);
    assert_eq!(access.await.unwrap().chain[0].rules.len(), 1);
}
