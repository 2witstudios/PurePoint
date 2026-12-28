use std::sync::Arc;

use pu_core::protocol::{Request, Response};
use pu_core::roles::{Access, Role, Who};
use serde_json::{Value, json};

use super::acts_through;
use crate::engine::Engine;
use crate::principal::Principal;
use crate::roles::ROLE_REFUSED;
use crate::test_helpers::agent_caller;

const LEAD: &str = "read, message, control, configure, approve, terminal_input, automate";

fn access(permissions: &str) -> Arc<Access> {
    let role = Role::parse(&format!("permissions: [{permissions}]")).unwrap();
    Arc::new(role.within(Who::role_here("tester"), &Access::full()))
}

/// What acts through an agent, by what the refusal calls it.
fn acts(agent: &str, root: &str) -> Vec<(&'static str, Request)> {
    let trigger = json!({"event": "turn_finished", "repeat": "once",
        "action": {"kind": "send", "message": {"text": "go on"}}});
    let of = |kind: &str, more: Value| {
        let mut request = json!({"type": kind, "agent_id": agent, "project_root": root});
        let more = more.as_object().unwrap().clone();
        request.as_object_mut().unwrap().extend(more);
        serde_json::from_value(request).unwrap()
    };
    let plan = json!({"action": {"type": "implement_plan", "item_id": "i"}});
    let setting = json!({"setting_id": "sandbox", "value": "full"});
    let answer = json!({"request_id": "r", "decision": {}});
    let changed = json!({"trigger_id": "t", "trigger": trigger});
    let run = "run a command in it";
    [
        (run, "conversation_send", json!({"text": "/clear"})),
        (run, "conversation_send", json!({"text": "!ls"})),
        (
            run,
            "conversation_submit",
            json!({"request_id": "r", "text": "\u{feff}\n /goal x"}),
        ),
        (
            run,
            "conversation_submit",
            json!({"request_id": "r", "text": "/plan x", "follow_up": true}),
        ),
        (
            run,
            "conversation_submit_steered",
            json!({"request_id": "r", "text": "/apps/web:deploy x"}),
        ),
        (
            "type into it",
            "input",
            json!({"data": "78", "submit": false}),
        ),
        (
            "type into it",
            "input",
            json!({"data": "78", "submit": true}),
        ),
        ("answer for it", "conversation_respond", answer),
        ("approve its plan", "conversation_action", plan),
        (
            "change what it may do",
            "conversation_set_mode",
            json!({"mode": "auto"}),
        ),
        ("change what it may do", "conversation_set_setting", setting),
        (
            "change its triggers",
            "agent_trigger_add",
            json!({"triggers": [trigger]}),
        ),
        (
            "change its triggers",
            "agent_trigger_add_preset",
            json!({"name": "x"}),
        ),
        ("change its triggers", "agent_trigger_update", changed),
        (
            "change its triggers",
            "agent_trigger_set",
            json!({"trigger_id": "t", "state": "on"}),
        ),
        (
            "change its triggers",
            "agent_trigger_set",
            json!({"trigger_id": "t", "state": "resume"}),
        ),
        (
            "change its triggers",
            "agent_trigger_set",
            json!({"trigger_id": "t", "state": "off"}),
        ),
        (
            "change its triggers",
            "agent_trigger_remove",
            json!({"trigger_id": "t"}),
        ),
        ("change its triggers", "agent_pr_subscribe", json!({})),
        (
            "say how its loop went",
            "agent_trigger_report",
            json!({"report": "done"}),
        ),
    ]
    .into_iter()
    .map(|(what, kind, more)| (what, of(kind, more)))
    .collect()
}

/// A project with an agent of each kind, by its ID.
async fn project(engine: &Engine) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::canonicalize(dir.path()).unwrap();
    let project_root = root.to_string_lossy().into_owned();
    let init = Request::Init {
        project_root: project_root.clone(),
    };
    engine.handle_request(init).await;
    let entry = |id: &str, more: Value| {
        let mut entry = json!({"id": id, "name": id, "agentType": "claude", "status": "streaming",
            "startedAt": "2026-01-01T00:00:00Z", "mode": "chat"});
        let more = more.as_object().unwrap().clone();
        entry.as_object_mut().unwrap().extend(more);
        serde_json::from_value::<pu_core::types::AgentEntry>(entry).unwrap()
    };
    let entries = [
        entry("ag-persons", json!({})),
        entry("ag-less", json!({"role": "tester"})),
        entry("ag-same", json!({"role": "tester"})),
        entry("ag-other", json!({"role": "tester"})),
        // The person's terminal, and one that the lead opened.
        entry(
            "ag-shell",
            json!({"agentType": "terminal", "mode": "terminal"}),
        ),
        entry(
            "ag-own-shell",
            json!({"agentType": "terminal", "mode": "terminal", "startedBy": ["ag-lead"], "role": "tester"}),
        ),
        entry("ag-gone", json!({"role": "tester"})),
    ];
    pu_core::manifest::update_manifest(&root, |mut manifest| {
        for entry in &entries {
            manifest.agents.insert(entry.id.clone(), entry.clone());
        }
        manifest
    })
    .unwrap();
    for (id, permissions) in [
        ("ag-less", "read, message"),
        ("ag-same", LEAD),
        ("ag-other", "read, delete"),
        ("ag-own-shell", LEAD),
    ] {
        engine.roles().give(id, &access(permissions)).await.unwrap();
    }
    (dir, project_root)
}

fn lead(root: &str, access: Arc<Access>) -> Principal {
    let Principal::Agent(mut lead) = agent_caller("ag-lead", root) else {
        unreachable!()
    };
    lead.access = access;
    Principal::Agent(lead)
}

fn said(answer: Result<(), Box<Response>>) -> (String, String) {
    match answer {
        Ok(()) => Default::default(),
        Err(refusal) => match *refusal {
            Response::Error { code, message, .. } => (code, message),
            other => panic!("{other:?}"),
        },
    }
}

#[tokio::test]
async fn given_a_role_should_act_only_through_agents_that_may_do_no_more() {
    let engine = Engine::new();
    let (_dir, root) = project(&engine).await;
    let by = lead(&root, access(LEAD));
    for (agent, may) in [
        ("ag-less", true),
        ("ag-same", true),
        ("ag-own-shell", true),
        ("ag-persons", false),
        ("ag-other", false),
        ("ag-shell", false),
    ] {
        for (what, request) in acts(agent, &root) {
            let (code, says) = said(engine.may_act_through(&by, &request).await);
            assert_eq!(code == ROLE_REFUSED, !may, "{agent}: {request:?}: {says}");
            if !may {
                assert!(says.contains(&format!("you can't {what}")), "{says}");
                assert!(
                    says.contains("the person, or ask an agent that may"),
                    "{says}"
                );
            }
        }
    }
    // What it may do is gone, or it is: neither is a yes.
    for agent in ["ag-gone", "ag-never-was"] {
        for (_, request) in acts(agent, &root) {
            let (code, _) = said(engine.may_act_through(&by, &request).await);
            assert!(!code.is_empty(), "{agent}: {request:?}");
        }
    }
}

/// No manifest has a plain shell: what is typed there may do what the agent
/// that opened it may, or all.
#[tokio::test]
async fn given_a_plain_shell_should_type_only_into_one_that_may_do_no_more() {
    let engine = Engine::new();
    let (_dir, root) = project(&engine).await;
    let by = lead(&root, access(LEAD));
    for (opener, may) in [
        (by.clone(), true),
        (lead(&root, access("read, terminal_input")), true),
        (lead(&root, access("read, terminal_input, delete")), false),
        (lead(&root, Arc::default()), false),
        (Principal::Local, false),
    ] {
        let open = asks(&json!({"type": "spawn_shell", "cwd": root}));
        let opened = engine.handle_request_as(&opener, open).await;
        let Response::SpawnResult { agent_id, .. } = opened else {
            panic!("{opened:?}")
        };
        let types = json!({"type": "input", "agent_id": agent_id, "data": "", "submit": false});
        let (code, says) = match engine.handle_request_as(&by, asks(&types)).await {
            Response::Ok => Default::default(),
            other => said(Err(Box::new(other))),
        };
        assert_eq!(
            code,
            if may { "" } else { ROLE_REFUSED },
            "{opener:?}: {says}"
        );
        engine.stop_agents_for_test(&[agent_id]).await;
    }
}

/// What the person has lowered since counts for both, also while they run.
#[tokio::test]
async fn given_a_lowered_role_should_compare_what_is_left_of_it() {
    use pu_core::roles::Trust;
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let (_dir, root) = project(&engine).await;
    let role = Role::parse(&format!("permissions: [{LEAD}]")).unwrap();
    let above = role.within(Who::role_here("above"), &Access::full());
    let by = lead(&root, Arc::new(above));
    let add = &acts("ag-same", &root)
        .into_iter()
        .find(|(what, _)| *what == "change its triggers")
        .unwrap()
        .1;
    let may = async || said(engine.may_act_through(&by, add).await).0;
    assert_eq!(may().await, "");
    let lower = |name: &str| {
        let tools = engine.own_tools();
        tools.lower_role(Who::role_here(name), Trust::Ask).unwrap();
    };
    lower("above");
    assert_eq!(may().await, ROLE_REFUSED);
    lower("tester");
    assert_eq!(may().await, "");
}

/// Also through the daemon's own way in, before anything is carried out.
#[tokio::test]
async fn given_a_refused_request_should_not_reach_the_agent() {
    let engine = Engine::new();
    let (_dir, root) = project(&engine).await;
    let by = lead(&root, access(LEAD));
    for (what, request) in acts("ag-persons", &root) {
        let answer = engine.handle_request_as(&by, request).await;
        assert!(
            matches!(&answer, Response::Error { code, message, .. }
                if code == ROLE_REFUSED && message.contains(what)),
            "{what}: {answer:?}"
        );
    }
}

#[tokio::test]
async fn given_nobodys_role_should_notice_nothing() {
    let engine = Engine::new();
    let (_dir, root) = project(&engine).await;
    for by in [lead(&root, Arc::default()), Principal::Local] {
        for agent in ["ag-persons", "ag-other", "ag-gone", "ag-never-was"] {
            for (_, request) in acts(agent, &root) {
                assert_eq!(said(engine.may_act_through(&by, &request).await).0, "");
            }
        }
    }
}

/// What stays with the permission alone: the other decides what it does with
/// a message that is no command, and the rest gives it nothing new to do.
#[test]
fn given_what_carries_no_rights_over_should_ask_only_for_the_permission() {
    for request in [
        json!({"type": "conversation_send", "agent_id": "a", "text": "x"}),
        json!({"type": "conversation_send", "agent_id": "a", "text": "Run /clear, or see /a/b!"}),
        json!({"type": "conversation_submit", "agent_id": "a", "request_id": "r", "text": "In /a/b"}),
        json!({"type": "conversation_submit_steered", "agent_id": "a", "request_id": "r", "text": ""}),
        json!({"type": "conversation_interrupt", "agent_id": "a"}),
        json!({"type": "conversation_compact", "agent_id": "a"}),
        json!({"type": "conversation_retry", "agent_id": "a"}),
        json!({"type": "conversation_set_model", "agent_id": "a", "model": "m"}),
        json!({"type": "conversation_action", "agent_id": "a", "action": {"type": "fork"}}),
        json!({"type": "conversation_action", "agent_id": "a", "action": {"type": "open_session", "session_id": "s"}}),
        json!({"type": "conversation_action", "agent_id": "a", "action": {"type": "redo"}}),
        json!({"type": "resume", "project_root": "/p", "agent_id": "a"}),
        json!({"type": "agent_triggers_get", "project_root": "/p", "agent_id": "a"}),
    ] {
        let request: Request = serde_json::from_value(request).unwrap();
        assert_eq!(acts_through(&request), None, "{request:?}");
    }
}

fn asks(request: &Value) -> Request {
    serde_json::from_value(request.clone()).unwrap_or_else(|error| panic!("{request}: {error}"))
}

/// What others get later with more rights than a role has is the person's.
#[tokio::test]
async fn given_a_role_should_leave_to_the_person_what_every_agent_gets() {
    let engine = Engine::new();
    let (_dir, root) = project(&engine).await;
    let tool = json!({"name": "x", "runs": {"kind": "server", "command": "true"}});
    let trigger = json!({"event": "turn_finished", "repeat": "once",
        "action": {"kind": "send", "message": {"text": "go on"}}});
    let check = |enabled: bool| {
        json!({"type": "commit_check_set", "project_root": root, "phase": "before_commit",
            "command": "true", "enabled": enabled})
    };
    let persons = [
        json!({"type": "own_tool_save", "tool": tool}),
        json!({"type": "own_tool_save", "tool": tool, "change": "x"}),
        json!({"type": "own_tool_switch", "name": "x", "on": true}),
        json!({"type": "own_tools_bring_in", "names": ["x"]}),
        json!({"type": "skill_create", "name": "x"}),
        json!({"type": "skill_import", "path": "/x"}),
        json!({"type": "skill_duplicate", "name": "x", "new_name": "y"}),
        json!({"type": "save_template", "project_root": root, "name": "x", "description": "",
            "agent": "claude", "body": "x", "scope": "local"}),
        json!({"type": "save_trigger_preset", "project_root": root, "name": "x",
            "triggers": [trigger], "scope": "local"}),
        check(true),
        check(false),
        json!({"type": "update_agent_config", "project_root": root, "agent_name": "claude",
            "launch_args": null}),
        json!({"type": "update_global_agent_settings", "agent_tools": true}),
        json!({"type": "mesh_grant", "grant": {"from": "*devices", "to": "*computers",
            "ops": ["spawn"]}}),
    ];
    let in_purepoints_place = [
        json!({"type": "register_app", "path": "/x/PurePoint.app", "version": "1.0.0",
            "can_update": true}),
        json!({"type": "daemon_update", "version": "0.20.0"}),
        json!({"type": "mesh_update", "member": "m-1", "version": "0.20.0"}),
    ];
    let open = [
        json!({"type": "own_tool_switch", "name": "x", "on": false}),
        json!({"type": "own_tool_remove", "name": "x"}),
        json!({"type": "skill_create", "name": "x", "project_root": root}),
        json!({"type": "skill_import", "path": "/x", "project_root": root}),
        json!({"type": "delete_template", "project_root": root, "name": "x", "scope": "local"}),
        json!({"type": "delete_agent_def", "project_root": root, "name": "x", "scope": "local"}),
        json!({"type": "commit_checks_get", "project_root": root}),
        json!({"type": "mesh_ungrant", "from": "*devices", "to": "*computers"}),
        json!({"type": "daemon_update"}),
        json!({"type": "mesh_update", "member": "m-1"}),
    ];
    let by = lead(&root, access(LEAD));
    for request in &persons {
        let answer = engine.may_leave_for_others(&by, &asks(request)).await;
        let (code, says) = said(answer);
        assert_eq!(code, ROLE_REFUSED, "{request}");
        assert!(says.starts_with("your role `tester` can't "), "{says}");
        assert!(says.contains("Ask the person to do it, in "), "{says}");
    }
    for request in &in_purepoints_place {
        let answer = engine.may_leave_for_others(&by, &asks(request)).await;
        let (code, says) = said(answer);
        assert_eq!(code, ROLE_REFUSED, "{request}");
        assert!(says.starts_with("your role `tester` can't "), "{says}");
    }
    for request in &open {
        let answer = engine.may_leave_for_others(&by, &asks(request)).await;
        assert_eq!(said(answer), Default::default(), "{request}");
    }
    for by in [lead(&root, Arc::default()), Principal::Local] {
        for request in persons.iter().chain(&in_purepoints_place).chain(&open) {
            let answer = engine.may_leave_for_others(&by, &asks(request)).await;
            assert_eq!(said(answer), Default::default(), "{request}");
        }
    }
}

/// A saved agent runs with the rights of the role it names, whoever starts it.
#[tokio::test]
async fn given_a_role_should_save_agents_only_in_roles_that_may_do_no_more() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    engine.init_engine_state(home.path()).await.unwrap();
    let (_dir, root) = project(&engine).await;
    let roles = std::path::Path::new(&root).join(".pu/roles");
    std::fs::create_dir_all(&roles).unwrap();
    for (name, permissions) in [
        ("tester", LEAD),
        ("less", "read, message"),
        ("other", "read, delete"),
        ("new", "read"),
    ] {
        let content = format!("permissions: [{permissions}]");
        std::fs::write(roles.join(format!("{name}.yaml")), content).unwrap();
    }
    let Response::RoleList { roles } = engine.handle_role_list(&root).await else {
        panic!("no roles");
    };
    for role in roles.iter().filter(|role| {
        // `new` is as an agent wrote it.
        ["tester", "less", "other"].contains(&role.name.as_str())
    }) {
        let person = Principal::Local;
        let answer = engine.handle_role_approve(&person, &root, &role.name, &role.digest);
        assert!(matches!(answer.await, Response::Ok), "{}", role.name);
    }

    let by = lead(&root, access(LEAD));
    let agent = |name: &str, role: Option<&str>| {
        json!({"type": "save_agent_def", "project_root": root, "name": name,
            "agent_type": "claude", "inline_prompt": "go", "role": role, "scope": "local"})
    };
    let swarm = |name: &str, agents: &[&str]| {
        let entry = |agent: &&str| json!({"agent_def": agent, "role": "", "quantity": 1});
        let roster: Vec<_> = agents.iter().map(entry).collect();
        json!({"type": "save_swarm_def", "project_root": root, "name": name,
            "roster": roster, "scope": "local"})
    };
    let save = async |by: &Principal, request: &Value| {
        let answer = engine.handle_request_as(by, asks(request)).await;
        match answer {
            Response::Ok => Default::default(),
            other => said(Err(Box::new(other))),
        }
    };
    let ok = Default::default();
    for (name, role) in [("persons", None), ("wide", Some("other"))] {
        assert_eq!(save(&Principal::Local, &agent(name, role)).await, ok);
    }
    let persons = swarm("crew", &["persons"]);
    assert_eq!(save(&Principal::Local, &persons).await, ok);

    assert_eq!(save(&by, &agent("mine", Some("tester"))).await, ok);
    assert_eq!(save(&by, &agent("small", Some("less"))).await, ok);
    // Left out, it keeps the one it has.
    assert_eq!(save(&by, &agent("small", None)).await, ok);
    for (request, code, why) in [
        (agent("x", None), ROLE_REFUSED, "`x` has no role"),
        (agent("x", Some("full")), ROLE_REFUSED, "in the role `full`"),
        (
            agent("x", Some("other")),
            ROLE_REFUSED,
            "in the role `other`",
        ),
        (agent("x", Some("new")), "ROLE_NOT_APPROVED", "`new`"),
        (agent("x", Some("none")), "ROLE_NOT_FOUND", "`none`"),
        // Nor in the place of one that may do more.
        (
            agent("persons", Some("less")),
            ROLE_REFUSED,
            "`persons` has no role",
        ),
        (
            agent("wide", Some("less")),
            ROLE_REFUSED,
            "in the role `other`",
        ),
        (
            swarm("team", &["small", "persons"]),
            ROLE_REFUSED,
            "`persons` has no role",
        ),
        (
            swarm("team", &["nobody"]),
            ROLE_REFUSED,
            "`nobody` has no role",
        ),
        (
            swarm("crew", &["small"]),
            ROLE_REFUSED,
            "`persons` has no role",
        ),
    ] {
        let (got, says) = save(&by, &request).await;
        assert_eq!(got, code, "{request}: {says}");
        assert!(says.contains(why), "{request}: {says}");
    }
    assert_eq!(save(&by, &swarm("team", &["small", "mine"])).await, ok);
    // What is checked is what is replaced: the person can't come in between.
    let saving = engine.saving_definitions.lock().await;
    let keeps = agent("small", None);
    let mut waits = Box::pin(save(&by, &keeps));
    let moment = std::time::Duration::from_millis(300);
    assert!(tokio::time::timeout(moment, &mut waits).await.is_err());
    let dir = pu_core::paths::agents_dir(std::path::Path::new(&root));
    let mut small =
        pu_core::agent_def::find_agent_def_in(std::path::Path::new(&root), "small", Some("local"))
            .unwrap();
    small.role = Some("other".into());
    pu_core::agent_def::save_agent_def(&dir, &small).unwrap();
    drop(saving);
    let (code, says) = waits.await;
    assert_eq!(code, ROLE_REFUSED, "{says}");
    small.role = Some("less".into());
    pu_core::agent_def::save_agent_def(&dir, &small).unwrap();
    // Elsewhere the name may be a freer role's.
    let mut everywhere = agent("small", Some("less"));
    everywhere["scope"] = "global".into();
    let (code, says) = save(&by, &everywhere).await;
    assert_eq!(code, ROLE_REFUSED);
    assert!(says.contains("for every project"), "{says}");
    // Nor may it uncover one for every project that may do more. Only asked
    // here: such a one would be saved in the home of whoever runs this.
    let role = |name: &str| (!name.is_empty()).then(|| name.to_owned());
    for (gone, instead, more) in [
        (&["tester"][..], &[""][..], true),
        (&["less"], &["other"], true),
        (&["less", "tester"], &["less", ""], true),
        // It doesn't start, so it gave nothing.
        (&["new"], &[""], true),
        // No more than its own role may, than what was there, or none.
        (&["less"], &["tester"], false),
        (&[""], &[""], false),
        (&["other"], &["other"], false),
        (&["tester"], &["new"], false),
        (&["tester"], &[], false),
    ] {
        let roles = |names: &[&str]| names.iter().map(|name| role(name)).collect::<Vec<_>>();
        let lead = access(LEAD);
        let gives = engine.gives_more(&root, roles(gone), roles(instead), &lead);
        assert_eq!(gives.await, more, "{gone:?} {instead:?}");
    }
    let delete = json!({"type": "delete_agent_def", "project_root": root, "name": "small",
        "scope": "local"});
    let found = super::uncovers(&asks(&delete)).unwrap();
    assert_eq!(found[0], [role("less")]);
    let mut global = delete;
    global["scope"] = "global".into();
    assert_eq!(super::uncovers(&asks(&global)), None);
    // Nor in the other order. Its own takes nobody's place, so it may go, and
    // then a freer one can't take its place by this agent either.
    assert_eq!(save(&by, &agent("passing", Some("less"))).await, ok);
    let gone = json!({"type": "delete_agent_def", "project_root": root, "name": "passing",
        "scope": "local"});
    assert_eq!(save(&by, &gone).await, ok);
    for role in [None, Some("other"), Some("full")] {
        let mut later = agent("passing", role);
        later["scope"] = "global".into();
        let (code, says) = save(&by, &later).await;
        assert_eq!(code, ROLE_REFUSED, "{role:?}");
        assert!(says.contains("for every project"), "{says}");
    }
    // An agent without a role saves what it likes.
    let free = lead(&root, Arc::default());
    assert_eq!(save(&free, &agent("persons", Some("full"))).await, ok);
}
