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
    [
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
        ("change its triggers", "agent_pr_subscribe", json!({})),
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
        let mut entry = json!({"id": id, "name": id, "agent_type": "claude", "status": "streaming",
            "started_at": "2026-01-01T00:00:00Z", "mode": "chat"});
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
            json!({"agent_type": "terminal", "mode": "terminal"}),
        ),
        entry(
            "ag-own-shell",
            json!({"agent_type": "terminal", "mode": "terminal", "started_by": ["ag-lead"], "role": "tester"}),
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
/// a message, and the rest gives it nothing new to do.
#[test]
fn given_what_carries_no_rights_over_should_ask_only_for_the_permission() {
    for request in [
        json!({"type": "conversation_send", "agent_id": "a", "text": "x"}),
        json!({"type": "conversation_interrupt", "agent_id": "a"}),
        json!({"type": "conversation_compact", "agent_id": "a"}),
        json!({"type": "conversation_retry", "agent_id": "a"}),
        json!({"type": "conversation_set_model", "agent_id": "a", "model": "m"}),
        json!({"type": "conversation_action", "agent_id": "a", "action": {"type": "fork"}}),
        json!({"type": "conversation_action", "agent_id": "a", "action": {"type": "open_session", "session_id": "s"}}),
        json!({"type": "conversation_action", "agent_id": "a", "action": {"type": "redo"}}),
        json!({"type": "resume", "project_root": "/p", "agent_id": "a"}),
        json!({"type": "agent_trigger_remove", "project_root": "/p", "agent_id": "a", "trigger_id": "t"}),
    ] {
        let request: Request = serde_json::from_value(request).unwrap();
        assert_eq!(acts_through(&request), None, "{request:?}");
    }
}
