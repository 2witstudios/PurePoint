use std::collections::BTreeSet;

use serde_json::json;

use pu_core::mesh::policy::{Grant, ProjectScope, RosterEntry};
use pu_core::mesh::root::MemberKind;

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

/// An operation outside the default reads (P3 ruling 6), so a peer needs a
/// grant for it.
fn pulse() -> serde_json::Value {
    json!({"type": "pulse", "project_root": "/p"})
}

/// One instance of every admin request.
fn admin_samples() -> Vec<Request> {
    let root = "/nonexistent/mesh-ops";
    [
        json!({"type": "shutdown"}),
        json!({"type": "recover_run", "agent_id": "ag-x", "mark_interrupted": true}),
        json!({"type": "get_global_agent_settings"}),
        json!({"type": "update_global_agent_settings"}),
        json!({"type": "update_agent_config", "project_root": root, "agent_name": "claude", "remove": true}),
        json!({"type": "save_template", "project_root": root, "name": "t", "description": "",
               "agent": "claude", "body": "", "scope": "local"}),
        json!({"type": "delete_template", "project_root": root, "name": "t", "scope": "local"}),
        json!({"type": "save_agent_def", "project_root": root, "name": "a", "agent_type": "claude",
               "tags": [], "scope": "local", "available_in_command_dialog": false}),
        json!({"type": "delete_agent_def", "project_root": root, "name": "a", "scope": "local"}),
        json!({"type": "skill_import", "path": "/tmp/skills"}),
        json!({"type": "save_swarm_def", "project_root": root, "name": "s", "worktree_count": 1,
               "worktree_template": "", "roster": [], "include_terminal": false, "scope": "local"}),
        json!({"type": "delete_swarm_def", "project_root": root, "name": "s", "scope": "local"}),
        json!({"type": "save_trigger_preset", "project_root": root, "name": "t",
               "description": "", "triggers": [], "scope": "local"}),
        json!({"type": "delete_trigger_preset", "project_root": root, "name": "t",
               "scope": "local"}),
        json!({"type": "commit_check_set", "project_root": root, "phase": "before_commit",
               "command": "true", "enabled": true}),
        json!({"type": "push_devices"}),
        json!({"type": "push_test", "device_id": "device-0001"}),
        json!({"type": "evaluate_hook_gate", "project_root": root, "worktree_path": root,
               "git_dir": root, "input": {"phase": "pre_push", "updates": ""}}),
        // Mesh membership and policy (MESH-ROOT): local admin only.
        json!({"type": "mesh_create", "name": "home"}),
        json!({"type": "mesh_status"}),
        json!({"type": "mesh_join", "code": "pu-x"}),
        json!({"type": "mesh_leave"}),
        json!({"type": "mesh_grant", "grant": {"from": "m-x", "to": "m-y", "ops": ["status"]}}),
        json!({"type": "mesh_ungrant", "from": "m-x", "to": "m-y"}),
        json!({"type": "mesh_revoke", "member": "m-x"}),
        json!({"type": "mesh_rename", "member": "m-x", "name": "studio"}),
        json!({"type": "mesh_stop_admin", "member": "m-x"}),
        json!({"type": "mesh_add_admin", "member": "m-x"}),
        json!({"type": "mesh_admin_check"}),
        json!({"type": "mesh_recover", "recovery_key": ""}),
        json!({"type": "mesh_policy_get"}),
        // Explicit peers and relayed calls (MESH-EDGE C23).
        json!({"type": "mesh_peer_add", "member": "m-x", "address": "10.0.0.2"}),
        json!({"type": "mesh_peer_remove", "member": "m-x"}),
        json!({"type": "mesh_peers"}),
        json!({"type": "mesh_hub_set", "member": "m-x", "addresses": ["h:1"]}),
        json!({"type": "mesh_presence"}),
        json!({"type": "mesh_restart", "member": "m-x"}),
        json!({"type": "mesh_update", "member": "m-x"}),
        json!({"type": "mesh_update_status", "member": "m-x"}),
        // The desktop app's own requests (C51): a peer naming a path the
        // daemon would run, or reporting an update, is refused.
        json!({"type": "register_app", "path": "/a", "version": "1", "can_update": true}),
        json!({"type": "report_app_update", "id": "up-1", "phase": "installing"}),
        json!({"type": "mesh_wake", "member": "m-x"}),
        // Who calls this machine, and what they did (ROLE-1, ROLE-3).
        json!({"type": "identify"}),
        json!({"type": "who_am_i"}),
        json!({"type": "app_proof"}),
        json!({"type": "audit", "limit": 1}),
        // How much agents may do with the apps here (HAND-5.1).
        json!({"type": "computer_trust_set", "trust": "ask"}),
        json!({"type": "computer_rule_add", "rule": {"answer": "never", "about": {"what": "pay"}}}),
        json!({"type": "computer_rule_remove", "id": "cr-0001"}),
        // What is run to fetch a secret of a tool's (HAND-5.9).
        json!({"type": "own_tool_fetch", "name": "mail", "secret": "KEY",
            "runs": {"kind": "program", "command": "mail"},
            "from": {"from": "command", "run": ["pass", "show", "mail"]}}),
        // Enrolment (C46, V8): invites and an admin's approvals.
        json!({"type": "mesh_invite", "for": "computer"}),
        json!({"type": "mesh_pending"}),
        json!({"type": "mesh_approve", "member": "d-x"}),
        json!({"type": "mesh_confirm", "members": ["d-x"]}),
        json!({"type": "mesh_not_mine", "member": "d-x"}),
        json!({"type": "mesh_refuse", "member": "d-x"}),
        json!({"type": "check_grant", "op": "status"}),
        json!({"type": "device_hello", "protocol_version": 24}),
        json!({"type": "device_grants", "subscribe": true}),
        json!({"type": "as_device", "device": "d-x", "request": {"type": "health"}}),
        json!({"type": "within", "access": pu_core::roles::Access::full(), "request": {"type": "health"}}),
        json!({"type": "role_approve", "project_root": "/p", "name": "builder", "digest": "d"}),
        json!({"type": "role_trust_set", "project_root": "/p", "name": "builder", "digest": "d", "trust": "ask"}),
        // MESH-PROJ.6: a client's change to the hub-side project settings.
        json!({"type": "project_settings_update", "change": {"kind": "order", "order": []}}),
        json!({"type": "mesh_effective_grants", "member": "m-x"}),
        json!({"type": "project_locations", "project_root": "/p"}),
        json!({"type": "mirror_publish", "project_root": "/p", "commit": "c"}),
        json!({"type": "subscribe_mesh"}),
        json!({"type": "mesh_peer_call", "member": "m-x", "request": {"type": "health"}}),
    ]
    .into_iter()
    .map(request)
    .collect()
}

const ME: &str = "m-me";
const PEER: &str = "m-peer";

fn cert(member_id: &str) -> MemberCert {
    MemberCert {
        member_id: member_id.into(),
        kind: MemberKind::Computer,
        mesh_id: "x-test".into(),
        serial: format!("s-{member_id}"),
        spki: Vec::new(),
        se_spki: None,
        expires_at: i64::MAX,
    }
}

fn entry(member_id: &str, admin: bool) -> RosterEntry {
    RosterEntry {
        cert_not_after: None,
        id: member_id.into(),
        kind: MemberKind::Computer,
        name: member_id.into(),
        cert_serial: format!("s-{member_id}"),
        admin,
    }
}

fn grant(ops: &[&str]) -> Grant {
    Grant {
        from: PEER.into(),
        to: ME.into(),
        ops: ops.iter().map(|op| op.to_string()).collect(),
        projects: None,
        expires_at: None,
    }
}

/// The signed policy as this computer (`m-me`, an admin) holds it: the
/// default reads between computers, `m-peer` in the roster, and `grants`.
fn grants_with(grants: Vec<Grant>) -> Grants {
    let mut policy = Policy::initial("x-test", "home", entry(ME, true), 100);
    policy.members.push(entry(PEER, false));
    // These tests check what grants allow, from the reads alone (a new mesh
    // grants full use between computers; an admin may narrow it to this).
    policy.grants = vec![Grant {
        from: pu_core::mesh::policy::ALL_COMPUTERS.into(),
        to: pu_core::mesh::policy::ALL_COMPUTERS.into(),
        ops: pu_core::mesh::policy::DEFAULT_READS
            .iter()
            .map(|op| op.to_string())
            .collect(),
        projects: None,
        expires_at: None,
    }];
    policy.grants.extend(grants);
    Grants {
        policy,
        local: LocalRestrictions::default(),
        me: ME.into(),
        now: 1_000,
    }
}

fn granted(ops: &[&str]) -> Grants {
    grants_with(vec![grant(ops)])
}

fn peer() -> Principal {
    Principal::Peer(PeerContext::new(cert(PEER)))
}

/// `peer()` asking for `request` under a policy granting it `ops`.
fn ask(ops: &[&str], request: &Request) -> Result<(), Denied> {
    peer().authorize(request, Some(&granted(ops)), ProjectScope::None)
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
        json!({"type": "mirror_push", "project_id": "p-aaaaaaaaaaaaaaaa", "commit": "c"}),
    ]
    .into_iter()
    .chain(grouped_samples().into_iter().map(|(sample, _)| sample))
    .map(request)
    .collect()
}

/// The C42 requests (Rev 2.8 ruling 2) and the group name a grant names.
fn grouped_samples() -> Vec<(serde_json::Value, &'static str)> {
    let root = "/nonexistent/mesh-ops";
    vec![
        (
            json!({"type": "add_project", "project_root": root, "scope": "s"}),
            "projects",
        ),
        (json!({"type": "init", "project_root": root}), "projects"),
        (
            json!({"type": "reopen_project", "project_root": root}),
            "projects",
        ),
        (
            json!({"type": "migrate_worktrees", "project_root": root, "apply": true}),
            "projects",
        ),
        (
            json!({"type": "reorder_projects", "project_roots": [root]}),
            "projects",
        ),
        (
            json!({"type": "remove_project", "project_root": root, "suspend_agents": false}),
            "projects",
        ),
        (json!({"type": "open_machine_home"}), "machine_home"),
        (
            json!({"type": "spawn_machine_home", "scope": "s", "request_id": "r", "launch": health()}),
            "machine_home",
        ),
        (json!({"type": "spawn_shell", "cwd": "/"}), "machine_home"),
        (
            json!({"type": "push_register", "device": {"device_id": "device-0001", "label": "l",
                   "relay": "https://relay.invalid", "ticket": "t", "preview_key": "k"}}),
            "push_register",
        ),
        (
            json!({"type": "push_unregister", "device_id": "device-0001"}),
            "push_register",
        ),
        // Rev 2.8.5 ruling 23: an admin claims and answers a held join.
        (
            json!({"type": "mesh_join_claim", "member": "d-x"}),
            "mesh_join",
        ),
        (
            json!({"type": "mesh_join_deliver", "member": "d-x"}),
            "mesh_join",
        ),
        // C51: an admin looks after a computer from another.
        (json!({"type": "daemon_restart"}), "daemon_restart"),
        (json!({"type": "daemon_update"}), "daemon_update"),
        (json!({"type": "daemon_update_status"}), "daemon_update"),
        (json!({"type": "wake", "member": "m-x"}), "wake"),
    ]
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

    // Between daemons, neither a client's nor any grant's (plan A7).
    assert_eq!(DAEMON_REQUESTS, ["MeshRootKeyGet"]);
    let mut classified: BTreeSet<&str> = admin.union(&operations).copied().collect();
    assert!(classified.is_disjoint(&DAEMON_REQUESTS.iter().copied().collect()));
    classified.extend(DAEMON_REQUESTS);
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
        assert!(
            Principal::Local
                .authorize(&sample, None, ProjectScope::None)
                .is_ok(),
            "{sample:?}"
        );
    }
    assert!(
        Principal::Local
            .authorize(&request(health()), None, ProjectScope::None)
            .is_ok()
    );
}

#[test]
fn given_a_peer_granted_an_operation_should_allow_it() {
    let status = request(json!({"type": "status", "project_root": "/p"}));
    assert_eq!(classify(&status), RequestClass::Operation);
    assert!(ask(&["health"], &request(health())).is_ok());
}

#[test]
fn given_a_peer_principal_should_check_a_nested_request_too() {
    let nested = |inner: serde_json::Value| {
        request(json!({"type": "nested_worktree", "project_root": "/p",
                       "parent_worktree_id": "wt-1", "request": inner}))
    };
    let create = json!({"type": "create_worktree", "project_root": "/p"});
    assert!(
        ask(
            &["nested_worktree", "create_worktree"],
            &nested(create.clone())
        )
        .is_ok()
    );
    assert_eq!(
        ask(&["nested_worktree"], &nested(create)),
        Err(Denied::NotGranted),
        "the inner request needs its own grant"
    );
    assert_eq!(
        ask(
            &["nested_worktree", "shutdown"],
            &nested(json!({"type": "shutdown"}))
        ),
        Err(Denied::NotGranted)
    );
}

/// Admin requests stay local, whatever the policy says: even a roster admin
/// (who holds every grant) cannot call one as a peer.
#[test]
fn given_a_peer_even_a_roster_admin_should_reach_no_admin_request() {
    let mut grants = granted(&[]);
    grants.policy.members[1].admin = true;
    for sample in admin_samples() {
        assert_eq!(
            peer().authorize(&sample, Some(&grants), ProjectScope::None),
            Err(Denied::NotGranted),
            "{sample:?}"
        );
    }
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

/// MESH-ISSUE.24: the engine authorizes a peer against the signed policy on
/// disk: granted, it reaches the operation; without the policy it reaches
/// nothing (fail closed).
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_should_reach_an_operation_only_through_the_signed_policy() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Engine::new();
    let granted = mesh.peer("granted", &["pulse"]);
    let bare = mesh.peer("bare", &[]);
    // No mesh state in this daemon: nothing is allowed, not even a read.
    assert_not_granted(&engine.handle_request_as(&granted, request(pulse())).await);
    assert_not_granted(&engine.handle_request_as(&bare, request(health())).await);
    mesh.install(&engine);
    // Granted, the request reaches the operation (which then answers for
    // itself: "/p" is no project here).
    let response = engine.handle_request_as(&granted, request(pulse())).await;
    assert!(
        !matches!(&response, Response::Error { code, .. } if code == NOT_GRANTED),
        "{response:?}"
    );
    assert_not_granted(&engine.handle_request_as(&bare, request(pulse())).await);
    // The default reads need no grant between computers (P3 ruling 6).
    let response = engine.handle_request_as(&bare, request(health())).await;
    assert!(
        matches!(response, Response::HealthReport { .. }),
        "{response:?}"
    );
}

/// P0 gate A6, under the signed policy: a peer with no grant of its own
/// gets the default reads between computers (C19) and nothing else.
#[test]
fn given_a_peer_with_no_grants_should_get_only_the_default_reads() {
    let status = request(json!({"type": "status", "project_root": "/p"}));
    assert!(ask(&[], &status).is_ok());
    // P3 ruling 6: the widened reads need no grant either.
    assert!(ask(&[], &request(health())).is_ok());
    for sample in [request(pulse())]
        .into_iter()
        .chain(explicit_grant_samples())
    {
        assert_eq!(ask(&[], &sample), Err(Denied::NotGranted), "{sample:?}");
    }
}

#[test]
fn given_a_named_grant_should_cover_only_that_operation() {
    let suggest = request(json!({"type": "suggest_clone_dir", "remote_url": "u"}));
    assert!(ask(&["health"], &request(health())).is_ok());
    assert_eq!(ask(&["health"], &suggest), Err(Denied::NotGranted));
}

/// MESH-ISSUE.24: there is no wildcard. A grant naming `*` covers nothing,
/// and an explicit-grant operation is covered only by a grant naming it.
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
    assert_eq!(ask(&["*"], &request(pulse())), Err(Denied::NotGranted));
    for sample in &samples {
        assert_eq!(classify(sample), RequestClass::Operation, "{sample:?}");
        assert!(needs_explicit_grant(sample), "{sample:?}");
        assert_eq!(
            ask(&["*", "health"], sample),
            Err(Denied::NotGranted),
            "{sample:?}"
        );
        let name = operation_name(sample);
        assert!(ask(&[name.as_str()], sample).is_ok(), "{name}");
    }
    assert!(!needs_explicit_grant(&request(health())));
}

/// C8 for project placement (PF-2): a clone-destination suggestion is a
/// plain operation that still needs a grant.
#[test]
fn given_a_clone_dir_suggestion_should_be_a_plain_peer_operation() {
    let suggest = request(json!({"type": "suggest_clone_dir", "remote_url": "u"}));
    assert_eq!(classify(&suggest), RequestClass::Operation);
    assert!(!needs_explicit_grant(&suggest));
    assert!(ask(&["suggest_clone_dir"], &suggest).is_ok());
    assert_eq!(ask(&[], &suggest), Err(Denied::NotGranted));
}

/// MESH-ISSUE.24: the grant's project scope, its expiry, local denies, the
/// roster serial, the certificate's mesh and expiry, and revocation all
/// apply per request; unreadable policy fails closed.
#[test]
fn given_the_signed_policy_should_apply_scope_expiry_denies_and_revocation() {
    let health = request(pulse());
    // Project scope: only the named project, and never an unidentified one.
    let mut scoped = grant(&["pulse"]);
    scoped.projects = Some(vec!["p-one".into()]);
    let grants = grants_with(vec![scoped]);
    assert!(
        peer()
            .authorize(&health, Some(&grants), ProjectScope::Id("p-one"))
            .is_ok()
    );
    assert_eq!(
        peer().authorize(&health, Some(&grants), ProjectScope::Id("p-two")),
        Err(Denied::NotGranted)
    );
    assert_eq!(
        peer().authorize(&health, Some(&grants), ProjectScope::None),
        Err(Denied::NotGranted)
    );
    // Expiry.
    let mut expired = grant(&["pulse"]);
    expired.expires_at = Some(1_000);
    assert_eq!(
        peer().authorize(
            &health,
            Some(&grants_with(vec![expired])),
            ProjectScope::None
        ),
        Err(Denied::NotGranted)
    );
    // A local deny narrows the policy.
    let mut denied = granted(&["pulse"]);
    denied.local.deny.push(pu_core::mesh::policy::Deny {
        from: Some(PEER.into()),
        ops: Some(vec!["pulse".into()]),
        projects: None,
    });
    assert_eq!(
        peer().authorize(&health, Some(&denied), ProjectScope::None),
        Err(Denied::NotGranted)
    );
    // A certificate the roster doesn't hold (another serial), or from
    // another mesh.
    let mut stale = cert(PEER);
    stale.serial = "s-old".into();
    let as_peer = |cert: MemberCert| Principal::Peer(PeerContext::new(cert));
    assert_eq!(
        as_peer(stale).authorize(&health, Some(&granted(&["pulse"])), ProjectScope::None),
        Err(Denied::NotGranted)
    );
    let mut foreign = cert(PEER);
    foreign.mesh_id = "x-other".into();
    assert_eq!(
        as_peer(foreign).authorize(&health, Some(&granted(&["pulse"])), ProjectScope::None),
        Err(Denied::NotGranted)
    );
    let mut old = cert(PEER);
    old.expires_at = 1_000;
    // Expired: CERT_EXPIRED (C25), not not_granted.
    let expired = as_peer(old).authorize(&health, Some(&granted(&["pulse"])), ProjectScope::None);
    assert_eq!(expired, Err(Denied::CertExpired));
    assert!(matches!(
        Denied::CertExpired.into_response(),
        Response::Error { code, .. } if code == crate::engine_state::codes::CERT_EXPIRED
    ));
    // Revoked in the policy: REVOKED.
    let mut revoked = granted(&["pulse"]);
    revoked.policy.revoked.push(pu_core::mesh::policy::Revoked {
        id: Some(PEER.into()),
        cert_serial: None,
        at: 500,
        reason: "lost".into(),
        by: None,
        via: None,
        sig: None,
    });
    assert_eq!(
        peer().authorize(&health, Some(&revoked), ProjectScope::None),
        Err(Denied::Revoked)
    );
    // No readable policy: nothing.
    assert_eq!(
        peer().authorize(&health, None, ProjectScope::None),
        Err(Denied::PolicyUnavailable)
    );
    assert_not_granted(&Denied::PolicyUnavailable.into_response());
}

#[test]
fn given_every_variant_should_name_its_operation_by_its_wire_tag() {
    let grouped: BTreeSet<String> = grouped_samples()
        .into_iter()
        .map(|(sample, _)| sample["type"].as_str().unwrap().to_owned())
        .collect();
    let samples = admin_samples()
        .into_iter()
        .chain(explicit_grant_samples())
        .chain([request(health())])
        .filter(|sample| !grouped.contains(&tag_of(sample)));
    for sample in samples {
        assert_eq!(operation_name(&sample), tag_of(&sample));
    }
}

/// C42 (Rev 2.8 ruling 2): adding, ordering and removing projects, machine
/// Home and shells, and a client's own push token are each one grant by group
/// name, which covers its requests and nothing else. Listing push devices and
/// test pushes stay local.
#[test]
fn given_a_c42_group_grant_should_cover_its_requests_only() {
    for (sample, group) in grouped_samples() {
        let sample = request(sample);
        assert_eq!(operation_name(&sample), group, "{sample:?}");
        assert!(ask(&[group], &sample).is_ok(), "{sample:?}");
        // Its own tag is no grant (unless the group is named after it).
        if tag_of(&sample) != group {
            assert_eq!(ask(&[&tag_of(&sample)], &sample), Err(Denied::NotGranted));
        }
        let other = ["projects", "machine_home", "push_register", "mesh_join"]
            .into_iter()
            .filter(|name| *name != group)
            .collect::<Vec<_>>();
        assert_eq!(ask(&other, &sample), Err(Denied::NotGranted), "{sample:?}");
    }
    for local in [
        json!({"type": "push_devices"}),
        json!({"type": "push_test", "device_id": "device-0001"}),
    ] {
        let local = request(local);
        assert_eq!(classify(&local), RequestClass::Admin, "{local:?}");
        assert_eq!(
            ask(&["projects", "machine_home", "push_register"], &local),
            Err(Denied::NotGranted)
        );
    }
}

/// A skill change is judged by where the skills are (`Need`): no grant names
/// it, and by its own name alone even a roster admin is refused.
#[test]
fn given_a_skill_change_should_be_allowed_by_no_grant_of_its_own_name() {
    for sample in [
        json!({"type": "skill_create", "name": "a"}),
        json!({"type": "skill_duplicate", "name": "a", "new_name": "b"}),
        json!({"type": "skill_delete", "name": "a"}),
        json!({"type": "skill_resolve_conflict", "id": "a", "keep": "current"}),
    ] {
        let sample = request(sample);
        let name = operation_name(&sample);
        assert_eq!(classify(&sample), RequestClass::Operation);
        assert!(!is_grantable(&name), "{name}");
        assert_eq!(ask(&[&name], &sample), Err(Denied::NotGranted), "{name}");
        let mut admin = granted(&[]);
        admin.policy.members[1].admin = true;
        assert_eq!(
            peer().authorize(&sample, Some(&admin), ProjectScope::None),
            Err(Denied::NotGranted),
            "{name}"
        );
    }
}

/// Every operation a preset grants is one a peer can call, by the name a
/// grant uses (C42): a preset never names an admin request or a typo.
#[test]
fn given_the_presets_should_name_only_peer_operations() {
    // By the name a grant allows: a grouped request's own tag (`init`)
    // allows nothing, only its group's name (`projects`) does.
    let manage = pu_core::mesh::policy::presets::ops("manage").unwrap();
    for op in &manage {
        assert!(
            crate::principal::is_grantable(op),
            "{op} is not a grantable operation"
        );
    }
    let control = pu_core::mesh::policy::presets::ops("control").unwrap();
    assert!(
        !control.iter().any(|op| op == "machine_home"),
        "Manage only"
    );
    assert!(control.iter().any(|op| op == "input"));
    let view = pu_core::mesh::policy::presets::ops("view").unwrap();
    assert!(view.iter().any(|op| op == "attach") && !view.iter().any(|op| op == "input"));
}

/// Rev 2.8.2 ruling 10: each preset covers every request its user-facing
/// actions send, in order, and the action one preset up is refused by the
/// one below it.
#[test]
fn given_each_preset_should_cover_its_user_facing_actions_end_to_end() {
    use pu_core::mesh::policy::presets;
    let actions: &[(&str, &str, Vec<serde_json::Value>)] = &[
        (
            "view",
            "watch an agent",
            vec![
                json!({"type": "resolve_agent", "agent_id": "ag-1"}),
                json!({"type": "status", "project_root": "/p"}),
                json!({"type": "attach", "agent_id": "ag-1"}),
                json!({"type": "logs", "agent_id": "ag-1"}),
            ],
        ),
        (
            "view",
            "browse files",
            vec![
                json!({"type": "fs_list", "path": "/p"}),
                json!({"type": "fs_read", "path": "/p/f", "max_bytes": 10}),
            ],
        ),
        (
            "control",
            "pu send --steer",
            vec![
                json!({"type": "resolve_agent", "agent_id": "ag-1"}),
                json!({"type": "conversation_submit_steered", "agent_id": "ag-1", "request_id": "r1", "text": "t"}),
                json!({"type": "conversation_delivery", "agent_id": "ag-1", "request_id": "r1"}),
            ],
        ),
        (
            "control",
            "type into a terminal",
            vec![
                json!({"type": "attach", "agent_id": "ag-1"}),
                json!({"type": "input", "agent_id": "ag-1", "data": ""}),
                json!({"type": "resize", "agent_id": "ag-1", "cols": 80, "rows": 24}),
            ],
        ),
        (
            "control",
            "spawn an agent",
            vec![
                json!({"type": "get_config", "project_root": "/p"}),
                json!({"type": "list_agent_defs", "project_root": "/p"}),
                json!({"type": "spawn", "project_root": "/p", "prompt": "p", "agent": "claude"}),
            ],
        ),
        (
            "view",
            "watch a browser tab",
            vec![
                json!({"type": "browser", "project_root": "/p", "op": {"action": "list"}}),
                json!({"type": "browser_attach", "project_root": "/p", "tab_id": "t1"}),
            ],
        ),
        (
            "control",
            "drive a browser tab",
            vec![json!({"type": "browser", "project_root": "/p",
                        "op": {"action": "click", "tab_id": "t1", "ref": "e1"}})],
        ),
        (
            "view",
            "watch a simulator",
            vec![
                json!({"type": "sim", "project_root": "/p", "op": {"action": "list"}}),
                json!({"type": "sim_attach", "project_root": "/p", "sim_id": "s1"}),
            ],
        ),
        (
            "control",
            "drive a simulator",
            vec![
                json!({"type": "sim", "project_root": "/p", "op": {"action": "open"}}),
                json!({"type": "sim", "project_root": "/p", "op": {"action": "screenshot"}}),
                json!({"type": "sim", "project_root": "/p",
                       "op": {"action": "pick", "x": 0.5, "y": 0.5}}),
            ],
        ),
        (
            "manage",
            "clone a project",
            vec![
                json!({"type": "suggest_clone_dir", "remote_url": "u"}),
                json!({"type": "clone_project", "request_id": "c1", "remote_url": "u", "dest_dir": "/d/r"}),
            ],
        ),
        (
            "manage",
            "edit a file",
            vec![json!({"type": "fs_write", "path": "/p/f", "data_base64": ""})],
        ),
        (
            "manage",
            "open a shell at home",
            vec![json!({"type": "open_machine_home"})],
        ),
    ];
    let below = |preset: &str| match preset {
        "control" => Some("view"),
        "manage" => Some("control"),
        _ => None,
    };
    for (preset, action, requests) in actions {
        let ops = presets::ops(preset).unwrap();
        let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
        for sample in requests {
            assert!(
                ask(&ops, &request(sample.clone())).is_ok(),
                "{preset}: {action}: {sample}"
            );
        }
        if let Some(lower) = below(preset) {
            let ops = presets::ops(lower).unwrap();
            let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
            assert!(
                requests
                    .iter()
                    .any(|sample| ask(&ops, &request(sample.clone())).is_err()),
                "{lower} should not {action}"
            );
        }
    }
}

/// Every request the iPhone and iPad app names in its sources, by wire type,
/// is one Manage lets a device make (v0.18.5 sent `get_config`, which no
/// preset granted, so New Tab was refused). Read from the Swift itself, so a
/// request added there fails here until a grant covers it.
#[test]
fn given_the_phones_requests_should_all_be_granted_by_manage() {
    /// Answered on a device's own session whatever it is granted
    /// (`ipc_server/device.rs`).
    const SESSION: &[&str] = &[
        "device_hello",
        "device_grants",
        "mesh_policy_get",
        "mesh_presence",
    ];

    let apps = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps");
    let read = |path: &std::path::Path| {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };

    // Each `DaemonRequest` case and the wire types it encodes.
    let protocol =
        read(&apps.join("purepoint-macos/purepoint-macos/Services/DaemonProtocol.swift"));
    let mut cases: std::collections::HashMap<&str, Vec<&str>> = Default::default();
    let mut case = "";
    for line in protocol.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("case .") {
            case = name.split(|c: char| !c.is_alphanumeric()).next().unwrap();
        } else if let Some((value, _)) = line.split_once(", forKey: .key(\"type\")") {
            cases
                .entry(case)
                .or_default()
                .extend(value.split('"').skip(1).step_by(2));
        }
    }

    // What the app compiles: its own sources, the shared ones and the Mac's
    // files its project lists.
    let mut dirs = vec![apps.join("shared"), apps.join("purepoint-mobile/PurePoint")];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "swift") {
                files.push(path);
            }
        }
    }
    let mobile = apps.join("purepoint-mobile");
    let project = read(&mobile.join("PurePoint.xcodeproj/project.pbxproj"));
    files.extend(
        project
            .split('"')
            .filter(|path| {
                path.starts_with("../purepoint-macos/purepoint-macos/") && path.ends_with(".swift")
            })
            .filter(|path| !path.contains("DaemonProtocol"))
            .map(|path| mobile.join(path)),
    );

    let mut sent = std::collections::BTreeMap::new();
    for file in &files {
        let source = read(file);
        let code = source.lines().map(|line| line.split("//").next().unwrap());
        for word in code.flat_map(|line| line.split('.').skip(1)) {
            let name = word.split(|c: char| !c.is_alphanumeric()).next().unwrap();
            for op in cases.get(name).into_iter().flatten() {
                sent.entry(*op).or_insert_with(|| file.clone());
            }
        }
    }
    for op in ["get_config", "spawn", "device_grants", "push_register"] {
        assert!(sent.contains_key(op), "the scan missed {op}: {sent:?}");
    }

    let mut phone = cert("d-phone");
    phone.kind = MemberKind::Device;
    let mut policy = Policy::initial("x-test", "home", entry(ME, true), 100);
    policy.members.push(RosterEntry {
        kind: MemberKind::Device,
        ..entry("d-phone", false)
    });
    policy.grants = vec![Grant {
        from: "d-phone".into(),
        to: ME.into(),
        ops: policy::presets::ops("manage").unwrap(),
        projects: None,
        expires_at: None,
    }];
    let granted = policy::effective_grants(&policy, &phone, ME, 1_000).unwrap();
    let refused: Vec<_> = sent
        .iter()
        .filter(|(op, _)| !SESSION.contains(op))
        .filter(|(op, _)| {
            // The name a grant uses: a grouped request's is its group's.
            let name = match **op {
                "init" | "add_project" | "reopen_project" | "migrate_worktrees"
                | "reorder_projects" | "remove_project" => "projects",
                "open_machine_home" | "spawn_machine_home" | "spawn_shell" => "machine_home",
                "push_unregister" => "push_register",
                // For whoever may answer the questions about it.
                "conversation_computer"
                | "computer_trust"
                | "never_ask_set"
                | "agents_whose"
                | "agents_say_whose"
                | "own_tool_phone_connect"
                | "own_tool_phones" => "conversation_respond",
                // The most a skill change takes; a project's is `fs_write`.
                "skill_create" | "skill_duplicate" | "skill_delete" | "skill_resolve_conflict" => {
                    "machine_home"
                }
                op => op,
            };
            !granted.iter().any(|grant| grant.op == name)
        })
        .collect();
    assert!(
        refused.is_empty(),
        "the phone sends what Manage doesn't grant: {refused:?}"
    );
}

/// Review #1: a deny naming projects refuses a request whose project this
/// computer could not identify (fail closed).
#[test]
fn given_a_project_deny_and_an_unidentified_project_should_refuse() {
    let health = request(health());
    let mut denied = granted(&["health"]);
    denied.local.deny.push(pu_core::mesh::policy::Deny {
        from: Some(PEER.into()),
        ops: None,
        projects: Some(vec!["p-secret".into()]),
    });
    assert_eq!(
        peer().authorize(&health, Some(&denied), ProjectScope::Unknown),
        Err(Denied::NotGranted)
    );
    assert_eq!(
        peer().authorize(&health, Some(&denied), ProjectScope::Id("p-secret")),
        Err(Denied::NotGranted)
    );
    assert!(
        peer()
            .authorize(&health, Some(&denied), ProjectScope::Id("p-open"))
            .is_ok()
    );
    assert!(
        peer()
            .authorize(&health, Some(&denied), ProjectScope::None)
            .is_ok()
    );
    assert!(denied.scoped_by_project());
    assert!(!granted(&["health"]).scoped_by_project());
}

/// P3 ruling 12.2: health is a default read with no project to deny, so a
/// peer's answer lists no project roots; a local one still does.
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_health_should_list_no_project_roots() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Engine::new();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().to_string_lossy().to_string();
    engine
        .handle_request(request(json!({"type": "init", "project_root": root})))
        .await;
    let bare = mesh.peer("bare", &[]);
    mesh.install(&engine);
    let Response::HealthReport { projects, .. } = engine.handle_request(request(health())).await
    else {
        panic!()
    };
    assert!(!projects.is_empty(), "the local answer lists the project");
    let response = engine.handle_request_as(&bare, request(health())).await;
    let Response::HealthReport { projects, .. } = &response else {
        panic!("{response:?}")
    };
    assert!(projects.is_empty(), "{response:?}");
    assert!(!serde_json::to_string(&response).unwrap().contains(&root));
}

/// MESH-LOAD.2: a computer's stats are a default read between computers,
/// so a peer with no grant at all may read and subscribe to them, and the
/// answer names no project.
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_should_read_machine_stats_with_no_grant_and_get_no_roots() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Engine::new();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().to_string_lossy().to_string();
    engine
        .handle_request(request(json!({"type": "init", "project_root": root})))
        .await;
    let bare = mesh.peer("bare", &[]);
    mesh.install(&engine);
    for sample in [
        json!({"type": "machine_stats"}),
        json!({"type": "subscribe_machine_stats"}),
    ] {
        assert!(ask(&[], &request(sample.clone())).is_ok(), "{sample}");
        assert!(
            engine
                .authorize_request(&bare, &request(sample.clone()))
                .await
                .is_ok(),
            "{sample}"
        );
    }
    let response = engine
        .handle_request_as(&bare, request(json!({"type": "machine_stats"})))
        .await;
    assert!(
        matches!(response, Response::MachineStats(_)),
        "{response:?}"
    );
    assert!(!serde_json::to_string(&response).unwrap().contains(&root));
}

/// Review #4 on #545: a refusal names the channel's project only when the
/// caller may see it; a local deny naming it keeps it out.
#[tokio::test(flavor = "current_thread")]
async fn given_a_project_the_caller_may_not_see_should_leave_it_out_of_the_refusal() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Engine::new();
    let Principal::Peer(mut peer) = mesh.peer("bare", &[]) else {
        unreachable!()
    };
    mesh.install(&engine);
    let project = "p-abcdefghijklmnop";
    peer.project = Some(ResolvedProject::Id(project.into()));
    let member = peer.cert.member_id.clone();
    let peer = Principal::Peer(peer);
    let input = request(json!({"type": "input", "agent_id": "ag-x", "data": ""}));
    let refused = || async {
        match *engine.authorize_request(&peer, &input).await.unwrap_err() {
            Response::Error {
                code,
                detail: Some(detail),
                ..
            } => {
                // Refused by the grants, not for an unreadable policy.
                assert!(detail.member_id.is_some(), "{code}: {detail:?}");
                (code, detail.project_id, detail.grantable)
            }
            other => panic!("{other:?}"),
        }
    };
    // The default reads cover every project: it may see this one, and an
    // `input` grant would allow it.
    let (code, named, grantable) = refused().await;
    assert_eq!(code, NOT_GRANTED);
    assert_eq!(named.as_deref(), Some(project));
    assert_eq!(grantable, None);
    pu_core::private_fs::write_private_file(
        &pu_core::mesh::store::mesh_dir(&mesh.home).join("local.json"),
        json!({"deny": [{"from": member, "projects": [project]}]})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let (code, named, grantable) = refused().await;
    assert_eq!(code, NOT_GRANTED);
    assert_eq!(named, None);
    assert_eq!(grantable, Some(false), "a local deny: no grant helps");
}

/// Ruling 12 on #545 (code review #4): a refusal names the operation that
/// was refused, the inner one of a nested request whose wrapper is
/// granted, and says when no grant can allow it here.
#[test]
fn given_a_refusal_should_name_the_refused_operation_and_whether_a_grant_helps() {
    let nested = request(json!({"type": "nested_worktree", "project_root": "/p",
        "parent_worktree_id": "wt-1",
        "request": {"type": "create_worktree", "project_root": "/p"}}));
    let refusal = |ops: &[&str], request: &Request| {
        peer().refusal(request, Some(&granted(ops)), ProjectScope::None)
    };
    assert_eq!(
        refusal(&["nested_worktree"], &nested),
        ("create_worktree".to_string(), true),
        "the inner request is what was refused"
    );
    assert_eq!(
        refusal(&[], &nested),
        ("nested_worktree".to_string(), true),
        "the wrapper itself is not granted"
    );
    let pulse = request(pulse());
    assert_eq!(refusal(&[], &pulse), ("pulse".to_string(), true));
    // No grant allows an admin request, a request under a local deny, or
    // anything when the policy can't be read.
    assert!(!refusal(&[], &request(json!({"type": "shutdown"}))).1);
    let mut denied = granted(&[]);
    denied.local.deny.push(pu_core::mesh::policy::Deny {
        from: Some(PEER.into()),
        ops: Some(vec!["pulse".into()]),
        projects: None,
    });
    assert!(!peer().refusal(&pulse, Some(&denied), ProjectScope::None).1);
    assert!(!peer().refusal(&pulse, None, ProjectScope::None).1);
}

/// A device's attach `client_id` (C2.1), as [`Principal::scope_client_id`]
/// leaves it.
fn scoped_client_id(kind: MemberKind, client_id: Option<&str>) -> Option<String> {
    let mut cert = cert("d-phone");
    cert.kind = kind;
    let mut request = Request::Attach {
        agent_id: "ag-1".into(),
        replay: None,
        client_id: client_id.map(str::to_string),
    };
    Principal::Peer(PeerContext::new(cert)).scope_client_id(&mut request);
    let Request::Attach { client_id, .. } = request else {
        unreachable!()
    };
    client_id
}

/// Edge cases of a device's client ID: empty, already in its own
/// namespace, or naming another member's, each stays in the device's own
/// namespace; none is left alone; a machine's and an absent one are.
#[test]
fn given_a_device_client_id_should_always_scope_it_to_the_device() {
    assert_eq!(
        scoped_client_id(MemberKind::Device, Some("tab-1")).as_deref(),
        Some("d-phone:tab-1")
    );
    assert_eq!(
        scoped_client_id(MemberKind::Device, Some("")).as_deref(),
        Some("d-phone:")
    );
    assert_eq!(
        scoped_client_id(MemberKind::Device, Some("d-phone:tab-1")).as_deref(),
        Some("d-phone:d-phone:tab-1")
    );
    assert_eq!(
        scoped_client_id(MemberKind::Device, Some("d-other:tab-1")).as_deref(),
        Some("d-phone:d-other:tab-1")
    );
    assert_eq!(scoped_client_id(MemberKind::Device, None), None);
    assert_eq!(
        scoped_client_id(MemberKind::Computer, Some("tab-1")).as_deref(),
        Some("tab-1")
    );
}

/// A change of the mesh's project settings comes with `projects`, so its
/// refusal names that, and a local deny of either means no grant helps.
#[test]
fn given_a_refused_project_settings_change_should_name_projects() {
    let change = request(json!({"type": "mesh_project_settings_update",
        "change": {"kind": "order", "order": []}}));
    assert!(ask(&["projects"], &change).is_ok());
    assert_eq!(ask(&["machine_home"], &change), Err(Denied::NotGranted));
    let mut grants = granted(&[]);
    let refusal = |grants: &Grants| peer().refusal(&change, Some(grants), ProjectScope::None);
    assert_eq!(refusal(&grants), ("projects".to_string(), true));
    for op in ["projects", "mesh_project_settings_update"] {
        grants.local.deny = vec![pu_core::mesh::policy::Deny {
            from: None,
            ops: Some(vec![op.into()]),
            projects: None,
        }];
        assert_eq!(refusal(&grants), ("projects".to_string(), false), "{op}");
    }
    // Whatever the reason: only a machine from before names the request.
    let unreadable = peer().refusal(&change, None, ProjectScope::None);
    assert_eq!(unreadable, ("projects".to_string(), false));
    grants.now = i64::MAX;
    assert_eq!(refusal(&grants), ("projects".to_string(), false));
}

/// A device reads the mesh's project settings with `projects`, to change
/// them; a computer reads them with no grant. The refusal names `projects`.
#[test]
fn given_a_device_reading_the_project_settings_should_need_projects() {
    let read = request(json!({"type": "mesh_project_settings_get"}));
    assert!(ask(&[], &read).is_ok(), "a computer");
    let mut phone = cert("d-phone");
    phone.kind = MemberKind::Device;
    let phone = Principal::Peer(PeerContext::new(phone));
    let grants = |ops: &[&str]| {
        let mut grants = grants_with(vec![Grant {
            from: "d-phone".into(),
            ..grant(ops)
        }]);
        grants.policy.members.push(RosterEntry {
            kind: MemberKind::Device,
            ..entry("d-phone", false)
        });
        grants
    };
    let asked = |ops: &[&str]| phone.authorize(&read, Some(&grants(ops)), ProjectScope::None);
    assert!(asked(&["projects"]).is_ok());
    assert_eq!(asked(&["status"]), Err(Denied::NotGranted));
    assert_eq!(
        phone.refusal(&read, Some(&grants(&["status"])), ProjectScope::None),
        ("projects".to_string(), true)
    );
}

/// The apps tell a real operation from one they don't know by the shared
/// fixture's `operations` (docs/reference/fixtures/mesh-grants): every one a
/// grant can name, and what a held one implies.
#[test]
fn given_the_grants_fixture_should_list_every_grantable_operation_and_what_each_implies() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../docs/reference/fixtures/mesh-grants/grants.json"
    ))
    .unwrap();
    let mut ops: BTreeSet<String> = super::PEER_OPERATIONS
        .iter()
        // Granted as `mesh_join`; their own names allow nothing.
        .filter(|name| !["MeshJoinClaim", "MeshJoinDeliver"].contains(name))
        .map(|name| super::snake(name))
        .filter(|op| super::is_grantable(op))
        .collect();
    ops.extend(
        pu_core::mesh::policy::GROUP_OPS
            .iter()
            .map(|op| op.to_string()),
    );
    assert_eq!(fixture["operations"], json!(ops));
    let implied: serde_json::Map<_, _> = pu_core::mesh::policy::IMPLIED
        .iter()
        .map(|(action, ops)| (action.to_string(), json!(ops)))
        .collect();
    assert_eq!(fixture["implied"], json!(implied));
}
