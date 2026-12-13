use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::engine::Engine;

/// The wire protocol's source, read for the names of every `Request` variant.
const PROTOCOL_SOURCE: &str = include_str!("../../../pu-core/src/protocol/mod.rs");

/// Every variant name of `pu_core::protocol::Request`, in declaration order.
fn request_variant_names() -> Vec<String> {
    let body = PROTOCOL_SOURCE
        .split_once("pub enum Request {\n")
        .expect("pu-core declares `pub enum Request`")
        .1;
    let body = body
        .split_once("\n}\n")
        .expect("the Request enum closes at column 0")
        .0;
    body.lines()
        .filter_map(|line| line.strip_prefix("    "))
        .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|line| {
            line.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

/// `FsList` → `fs_list`, as serde's `rename_all = "snake_case"` spells the tag.
fn wire_tag(variant: &str) -> String {
    let mut tag = String::new();
    for (i, c) in variant.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                tag.push('_');
            }
            tag.push(c.to_ascii_lowercase());
        } else {
            tag.push(c);
        }
    }
    tag
}

fn tag_of(request: &Request) -> String {
    serde_json::to_value(request).unwrap()["type"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn request(value: serde_json::Value) -> Request {
    serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{value}: {e}"))
}

fn health() -> serde_json::Value {
    json!({"type": "health"})
}

/// One instance of every admin request.
fn admin_samples() -> Vec<Request> {
    let root = "/nonexistent/mesh-ops";
    [
        json!({"type": "shutdown"}),
        json!({"type": "recover_run", "agent_id": "ag-x", "mark_interrupted": true}),
        json!({"type": "add_project", "project_root": root, "scope": "s"}),
        json!({"type": "init", "project_root": root}),
        json!({"type": "reopen_project", "project_root": root}),
        json!({"type": "remove_project", "project_root": root, "suspend_agents": false}),
        json!({"type": "reorder_projects", "project_roots": [root]}),
        json!({"type": "get_global_agent_settings"}),
        json!({"type": "update_global_agent_settings"}),
        json!({"type": "update_agent_config", "project_root": root, "agent_name": "claude", "remove": true}),
        json!({"type": "save_template", "project_root": root, "name": "t", "description": "",
               "agent": "claude", "body": "", "scope": "local"}),
        json!({"type": "delete_template", "project_root": root, "name": "t", "scope": "local"}),
        json!({"type": "save_agent_def", "project_root": root, "name": "a", "agent_type": "claude",
               "tags": [], "scope": "local", "available_in_command_dialog": false}),
        json!({"type": "delete_agent_def", "project_root": root, "name": "a", "scope": "local"}),
        json!({"type": "save_swarm_def", "project_root": root, "name": "s", "worktree_count": 1,
               "worktree_template": "", "roster": [], "include_terminal": false, "scope": "local"}),
        json!({"type": "delete_swarm_def", "project_root": root, "name": "s", "scope": "local"}),
        json!({"type": "save_schedule", "project_root": root, "name": "s", "enabled": true,
               "recurrence": "none", "start_at": "2026-01-01T00:00:00Z",
               "trigger": {"type": "agent_def", "name": "a"}, "target": "", "scope": "local",
               "root": true}),
        json!({"type": "delete_schedule", "project_root": root, "name": "s", "scope": "local"}),
        json!({"type": "enable_schedule", "project_root": root, "name": "s"}),
        json!({"type": "disable_schedule", "project_root": root, "name": "s"}),
        json!({"type": "save_trigger", "project_root": root, "name": "t", "on": "agent_idle",
               "sequence": [], "variables": {}, "scope": "local"}),
        json!({"type": "delete_trigger", "project_root": root, "name": "t", "scope": "local"}),
        json!({"type": "push_register", "device": {"device_id": "device-0001", "label": "l",
               "relay": "https://relay.invalid", "ticket": "t", "preview_key": "k"}}),
        json!({"type": "push_unregister", "device_id": "device-0001"}),
        json!({"type": "push_devices"}),
        json!({"type": "push_test", "device_id": "device-0001"}),
        json!({"type": "open_machine_home"}),
        json!({"type": "spawn_machine_home", "scope": "s", "request_id": "r", "launch": health()}),
        json!({"type": "spawn_shell", "cwd": "/"}),
        json!({"type": "point_guard_conversation", "authorization": "x", "session": "s",
               "request": health()}),
        json!({"type": "evaluate_hook_gate", "project_root": root, "worktree_path": root,
               "git_dir": root, "input": {"phase": "pre_push", "updates": ""}}),
        // Mesh membership and policy (MESH-ROOT): local admin only.
        json!({"type": "mesh_create", "name": "home"}),
        json!({"type": "mesh_status"}),
        json!({"type": "mesh_sign", "request": {"request": {
            "member_id": "m-x", "kind": "computer", "name": "n", "spki_der_b64": "",
            "nonce": "n", "issued_at": 0}, "sig": ""}}),
        json!({"type": "mesh_join"}),
        json!({"type": "mesh_leave"}),
        json!({"type": "mesh_policy_apply", "envelope": {
            "format": 1, "alg": "ES256", "policy": {}, "sig": ""}}),
        json!({"type": "mesh_grant"}),
        json!({"type": "mesh_revoke", "member": "m-x"}),
        json!({"type": "mesh_admin_import", "root_key_b64": ""}),
        json!({"type": "mesh_recover", "recovery_key": ""}),
    ]
    .into_iter()
    .map(request)
    .collect()
}

/// A peer granted every plain operation.
fn peer() -> Principal {
    peer_with(&[ALL_PLAIN_OPERATIONS])
}

fn peer_with(grants: &[&str]) -> Principal {
    Principal::Peer(PeerContext {
        machine_id: "m-peer".into(),
        grants: grants.iter().map(|grant| grant.to_string()).collect(),
    })
}

/// One sample of each operation that needs an explicit grant.
fn explicit_grant_samples() -> Vec<Request> {
    vec![
        json!({"type": "fs_write", "path": "/p/f", "data_base64": ""}),
        json!({"type": "fs_delete", "path": "/p/f"}),
        json!({"type": "git_exec", "cwd": "/p", "program": "git"}),
        json!({"type": "publish_project", "project_root": "/p", "remote_url": "u"}),
        json!({"type": "clone_project", "request_id": "c1", "remote_url": "u", "dest_dir": "/d/r"}),
        json!({"type": "cancel_clone", "request_id": "c1"}),
    ]
    .into_iter()
    .map(request)
    .collect()
}

fn assert_not_granted(response: &Response) {
    assert!(
        matches!(response, Response::Error { code, .. } if code == NOT_GRANTED),
        "expected not_granted, got {response:?}"
    );
}

#[test]
fn given_every_request_variant_should_be_classified_admin_or_peer_operation_exactly_once() {
    let variants = request_variant_names();
    assert!(variants.len() > 100, "parsed only {variants:?}");
    let declared: BTreeSet<&str> = variants.iter().map(String::as_str).collect();
    assert_eq!(declared.len(), variants.len(), "duplicate variant names");

    let admin: BTreeSet<&str> = ADMIN_REQUESTS.iter().copied().collect();
    let operations: BTreeSet<&str> = PEER_OPERATIONS.iter().copied().collect();
    assert_eq!(
        admin.len(),
        ADMIN_REQUESTS.len(),
        "an admin request is listed twice"
    );
    assert_eq!(
        operations.len(),
        PEER_OPERATIONS.len(),
        "a peer operation is listed twice"
    );
    assert!(
        admin.is_disjoint(&operations),
        "both admin and peer operation: {:?}",
        admin.intersection(&operations).collect::<Vec<_>>()
    );

    let classified: BTreeSet<&str> = admin.union(&operations).copied().collect();
    assert_eq!(
        declared.difference(&classified).collect::<Vec<_>>(),
        Vec::<&&str>::new(),
        "unclassified Request variants: add each to `admin` or `operation` in principal.rs \
         and record it in docs/architecture/ipc-api.md"
    );
    assert_eq!(
        classified.difference(&declared).collect::<Vec<_>>(),
        Vec::<&&str>::new(),
        "classified names that are not Request variants"
    );
}

#[test]
fn given_the_admin_samples_should_cover_every_admin_request_and_classify_as_admin() {
    let samples = admin_samples();
    let tags: BTreeSet<String> = samples.iter().map(tag_of).collect();
    let expected: BTreeSet<String> = ADMIN_REQUESTS.iter().map(|name| wire_tag(name)).collect();
    assert_eq!(tags, expected);
    for sample in &samples {
        assert_eq!(classify(sample), RequestClass::Admin, "{sample:?}");
    }
}

#[test]
fn given_a_local_principal_should_allow_every_request() {
    for sample in admin_samples() {
        assert!(Principal::Local.authorize(&sample).is_ok(), "{sample:?}");
    }
    assert!(Principal::Local.authorize(&request(health())).is_ok());
}

#[test]
fn given_a_peer_principal_should_allow_an_allowlisted_operation() {
    let status = request(json!({"type": "status", "project_root": "/p"}));
    assert_eq!(classify(&status), RequestClass::Operation);
    assert!(peer().authorize(&status).is_ok());
    assert!(peer().authorize(&request(health())).is_ok());
}

#[test]
fn given_a_peer_principal_should_check_a_nested_request_too() {
    let nested = |inner: serde_json::Value| {
        request(json!({"type": "nested_worktree", "project_root": "/p",
                       "parent_worktree_id": "wt-1", "request": inner}))
    };
    let create = json!({"type": "create_worktree", "project_root": "/p"});
    assert!(peer().authorize(&nested(create)).is_ok());
    assert_eq!(
        peer().authorize(&nested(json!({"type": "shutdown"}))),
        Err(NotGranted)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_principal_should_reach_no_admin_request() {
    let engine = Engine::new();
    for sample in admin_samples() {
        let response = engine.handle_request_as(&peer(), sample.clone()).await;
        assert_not_granted(&response);
        let prepared = engine.handle_prepared_request_as(&peer(), sample).await;
        assert_not_granted(&prepared);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_principal_should_still_reach_an_operation() {
    let engine = Engine::new();
    let response = engine.handle_request_as(&peer(), request(health())).await;
    assert!(
        matches!(response, Response::HealthReport { .. }),
        "{response:?}"
    );
}

/// P0 gate A6: a peer with no grants may call nothing, not even a read.
#[test]
fn given_a_peer_with_no_grants_should_be_refused_every_operation() {
    let bare = peer_with(&[]);
    let status = request(json!({"type": "status", "project_root": "/p"}));
    for sample in [request(health()), status]
        .into_iter()
        .chain(explicit_grant_samples())
    {
        assert_eq!(bare.authorize(&sample), Err(NotGranted), "{sample:?}");
    }
}

#[test]
fn given_a_named_grant_should_cover_only_that_operation() {
    let reader = peer_with(&["status"]);
    let status = request(json!({"type": "status", "project_root": "/p"}));
    assert!(reader.authorize(&status).is_ok());
    assert_eq!(reader.authorize(&request(health())), Err(NotGranted));
}

/// The explicit-grant operations are covered only by a grant naming each one:
/// the plain-operations wildcard does not reach them.
#[test]
fn given_an_explicit_grant_operation_should_need_its_own_grant() {
    let samples = explicit_grant_samples();
    let tags: BTreeSet<String> = samples.iter().map(tag_of).collect();
    let expected: BTreeSet<String> = EXPLICIT_GRANT_OPERATIONS
        .iter()
        .map(|name| wire_tag(name))
        .collect();
    assert_eq!(
        tags, expected,
        "a sample for every explicit-grant operation"
    );
    for sample in &samples {
        assert_eq!(classify(sample), RequestClass::Operation, "{sample:?}");
        assert!(needs_explicit_grant(sample), "{sample:?}");
        assert_eq!(peer().authorize(sample), Err(NotGranted), "{sample:?}");
        let name = operation_name(sample);
        assert!(
            peer_with(&[name.as_str()]).authorize(sample).is_ok(),
            "{name}"
        );
    }
    assert!(!needs_explicit_grant(&request(health())));
}

/// C8 for project placement (PF-2): a clone-destination suggestion is a
/// plain operation; publishing, cloning and cancelling a clone each need
/// their own grant (covered by the explicit-grant test above).
#[test]
fn given_a_clone_dir_suggestion_should_be_a_plain_peer_operation() {
    let suggest = request(json!({"type": "suggest_clone_dir", "remote_url": "u"}));
    assert_eq!(classify(&suggest), RequestClass::Operation);
    assert!(!needs_explicit_grant(&suggest));
    assert!(peer().authorize(&suggest).is_ok());
    assert_eq!(peer_with(&[]).authorize(&suggest), Err(NotGranted));
}

#[test]
fn given_every_variant_should_name_its_operation_by_its_wire_tag() {
    let samples = admin_samples()
        .into_iter()
        .chain(explicit_grant_samples())
        .chain([request(health())]);
    for sample in samples {
        assert_eq!(operation_name(&sample), tag_of(&sample));
    }
}
