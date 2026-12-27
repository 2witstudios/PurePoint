use super::*;

// --- Request round-trips ---

#[test]
fn given_health_request_should_round_trip() {
    let req = Request::Health;
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, Request::Health));
}

#[test]
fn given_init_request_should_round_trip() {
    let req = Request::Init {
        project_root: "/test".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Init { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected Init"),
    }
}

#[test]
fn given_remove_project_wire_form_should_default_to_refusing_live_agents() {
    let req: Request =
        serde_json::from_str(r#"{"type":"remove_project","project_root":"/test"}"#).unwrap();
    match req {
        Request::RemoveProject {
            project_root,
            suspend_agents,
        } => {
            assert_eq!(project_root, "/test");
            assert!(!suspend_agents);
        }
        _ => panic!("expected RemoveProject"),
    }
}

#[test]
fn given_project_list_change_should_serialize_with_its_roots() {
    let json = serde_json::to_value(Response::ProjectsChanged {
        projects: vec!["/a".into()],
        identities: None,
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({"type": "projects_changed", "projects": ["/a"]})
    );
    let req: Request = serde_json::from_str(r#"{"type":"subscribe_projects"}"#).unwrap();
    assert!(matches!(req, Request::SubscribeProjects));
}

// --- Git identity (MESH-PROJ.1) ---

fn identity() -> ProjectGitIdentity {
    ProjectGitIdentity {
        project_id: Some("p-abcdefghijklmnop".into()),
        remote_key: Some("github.com/o/r".into()),
        remote_url: Some("https://github.com/O/Repo.git".into()),
        repo_name: Some("Repo".into()),
        default_branch: Some("main".into()),
        current_branch: None,
        head: Some("0123456789abcdef0123456789abcdef01234567".into()),
        git_identity_error: None,
        upstream: None,
    }
}

fn identity_entry() -> ProjectIdentityEntry {
    ProjectIdentityEntry {
        project_root: "/a".into(),
        identity: identity(),
    }
}

fn inventory_entry() -> ProjectInventoryEntry {
    ProjectInventoryEntry {
        project_root: "/a".into(),
        name: "a".into(),
        available: true,
        error: None,
        counts: InventoryCounts {
            projects: 1,
            ..Default::default()
        },
        identity: identity(),
        tcc_protected: false,
    }
}

#[test]
fn given_project_list_with_identities_should_round_trip_flat_fields() {
    let response = Response::ProjectsChanged {
        projects: vec!["/a".into()],
        identities: Some(vec![identity_entry()]),
    };
    let json = serde_json::to_value(&response).unwrap();
    let entry = &json["identities"][0];
    assert_eq!(
        entry.as_object().unwrap().len(),
        7,
        "only set fields: {entry}"
    );
    assert_eq!(entry["project_root"], "/a");
    assert_eq!(entry["project_id"], "p-abcdefghijklmnop");
    assert_eq!(entry["remote_key"], "github.com/o/r");
    assert_eq!(entry["remote_url"], "https://github.com/O/Repo.git");
    assert_eq!(entry["default_branch"], "main");
    assert_eq!(entry["head"], "0123456789abcdef0123456789abcdef01234567");
    assert!(
        entry.get("current_branch").is_none(),
        "None fields are left out"
    );
    assert!(entry.get("git_identity_error").is_none());
    match serde_json::from_value::<Response>(json).unwrap() {
        Response::ProjectsChanged {
            projects,
            identities,
        } => {
            assert_eq!(projects, vec!["/a".to_string()]);
            assert_eq!(identities.unwrap(), vec![identity_entry()]);
        }
        other => panic!("expected ProjectsChanged, got {other:?}"),
    }
}

#[test]
fn given_an_older_daemons_project_list_should_read_no_identities() {
    let old: Response =
        serde_json::from_str(r#"{"type":"projects_changed","projects":["/a"]}"#).unwrap();
    assert!(matches!(
        old,
        Response::ProjectsChanged { identities: None, ref projects } if projects == &vec!["/a".to_string()]
    ));
}

/// An older client reads a v23 push as it always did: it knows only
/// `projects` and ignores `identities` and the identity fields.
#[test]
fn given_an_older_client_should_read_a_new_project_list_by_its_roots() {
    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum OldResponse {
        ProjectsChanged { projects: Vec<String> },
    }
    #[derive(serde::Deserialize)]
    struct OldProjectEntry {
        project_root: String,
        available: bool,
    }
    let json = serde_json::to_string(&Response::ProjectsChanged {
        projects: vec!["/a".into()],
        identities: Some(vec![identity_entry()]),
    })
    .unwrap();
    let OldResponse::ProjectsChanged { projects } = serde_json::from_str(&json).unwrap();
    assert_eq!(projects, vec!["/a".to_string()]);
    let entry: OldProjectEntry =
        serde_json::from_value(serde_json::to_value(inventory_entry()).unwrap()).unwrap();
    assert_eq!(entry.project_root, "/a");
    assert!(entry.available);
}

#[test]
fn given_an_upstream_status_should_round_trip_flat_and_omit_what_is_unknown() {
    // C16: optional on the identity, so no protocol bump.
    let on_branch = ProjectGitIdentity {
        current_branch: Some("main".into()),
        upstream: Some(UpstreamStatus {
            upstream_ref: "origin/main".into(),
            ahead: 2,
            behind: 3,
            fetched_at_ms: Some(1_765_300_000_000),
            gone: false,
        }),
        ..identity()
    };
    let entry = ProjectIdentityEntry {
        project_root: "/a".into(),
        identity: on_branch.clone(),
    };
    let json = serde_json::to_value(&entry).unwrap();
    assert_eq!(
        json["upstream"],
        serde_json::json!({
            "upstream_ref": "origin/main",
            "ahead": 2,
            "behind": 3,
            "fetched_at_ms": 1_765_300_000_000u64,
        })
    );
    let back: ProjectIdentityEntry = serde_json::from_value(json).unwrap();
    assert_eq!(back.identity, on_branch);

    // Never fetched: no fetched_at_ms on the wire, and None back.
    let never = UpstreamStatus {
        upstream_ref: "origin/main".into(),
        ahead: 0,
        behind: 0,
        fetched_at_ms: None,
        gone: false,
    };
    let json = serde_json::to_value(&never).unwrap();
    assert!(json.get("fetched_at_ms").is_none(), "{json}");
    assert_eq!(
        serde_json::from_value::<UpstreamStatus>(json).unwrap(),
        never
    );

    // No upstream, and an older daemon: no field at all.
    assert!(
        serde_json::to_value(identity())
            .unwrap()
            .get("upstream")
            .is_none()
    );
    let old: ProjectGitIdentity = serde_json::from_str(r#"{"project_id":"p-x"}"#).unwrap();
    assert_eq!(old.upstream, None);
}

#[test]
fn given_a_gone_upstream_should_send_gone_and_read_its_absence_as_false() {
    // C16 Rev 2.3.2 (MESH-ISSUE.26): serde-optional, so no protocol bump.
    let gone = UpstreamStatus {
        upstream_ref: "origin/topic".into(),
        ahead: 0,
        behind: 0,
        fetched_at_ms: Some(5),
        gone: true,
    };
    let json = serde_json::to_value(&gone).unwrap();
    assert_eq!(json["gone"], serde_json::json!(true));
    assert_eq!(
        serde_json::from_value::<UpstreamStatus>(json).unwrap(),
        gone
    );

    // Not gone: not on the wire; absent (an older daemon) reads as false.
    let present = UpstreamStatus {
        gone: false,
        ..gone
    };
    assert!(
        serde_json::to_value(&present)
            .unwrap()
            .get("gone")
            .is_none()
    );
    let old: UpstreamStatus =
        serde_json::from_str(r#"{"upstream_ref":"origin/main","ahead":1,"behind":0}"#).unwrap();
    assert!(!old.gone);
}

#[test]
fn given_inventory_entries_should_carry_identity_and_read_old_entries() {
    let entry = ProjectInventoryEntry {
        project_root: "/a".into(),
        name: "a".into(),
        available: true,
        error: None,
        counts: InventoryCounts::default(),
        identity: identity(),
        tcc_protected: false,
    };
    let json = serde_json::to_value(&entry).unwrap();
    assert_eq!(json["project_id"], "p-abcdefghijklmnop");
    assert_eq!(json["remote_key"], "github.com/o/r");
    // C1 Rev 2.1.2: the name keeps its case; the key does not.
    assert_eq!(json["repo_name"], "Repo");
    assert!(json.get("current_branch").is_none());
    assert!(json.get("identity").is_none(), "flattened");
    let back: ProjectInventoryEntry = serde_json::from_value(json).unwrap();
    assert_eq!(back.identity, identity());

    // An older daemon's entry has none of the fields.
    let old: ProjectInventoryEntry = serde_json::from_str(
        r#"{"project_root":"/a","name":"a","available":true,"error":null,"counts":{"projects":1,"worktrees":0,"agents":0,"running":0,"suspended":0,"broken":0,"unknown":0,"running_ai_agents":0,"running_terminals":0}}"#,
    )
    .unwrap();
    assert_eq!(old.identity, ProjectGitIdentity::default());

    let worktree: WorktreeInventoryEntry = serde_json::from_str(
        r#"{"project_root":"/a","id":"wt-1","name":"w","path":"/a/w","branch":"pu/w","status":"active","agent_ids":[]}"#,
    )
    .unwrap();
    assert_eq!(worktree.project_id, None);
    let mut worktree = worktree;
    worktree.project_id = Some("p-abcdefghijklmnop".into());
    let json = serde_json::to_value(&worktree).unwrap();
    assert_eq!(json["project_id"], "p-abcdefghijklmnop");
}

#[test]
fn given_spawn_request_without_an_agent_should_leave_it_to_the_config() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":"fix bug"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Spawn {
            agent, name, root, ..
        } => {
            assert_eq!(agent, "");
            assert!(name.is_none());
            assert!(!root);
        }
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_with_placement_should_parse() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":"","placement":{"workspace":"ws-ag-1","surface":2}}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Spawn { placement, .. } => assert_eq!(
            placement,
            Some(crate::types::SpawnPlacement {
                workspace: "ws-ag-1".into(),
                surface: 2,
            })
        ),
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_without_placement_should_omit_it() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":""}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    let Request::Spawn { placement, .. } = &req else {
        panic!("expected Spawn")
    };
    assert!(placement.is_none());
    assert!(!serde_json::to_string(&req).unwrap().contains("placement"));
}

#[test]
fn given_spawn_request_with_all_fields_should_round_trip() {
    let req = Request::Spawn {
        prefer_chat: Default::default(),
        mode: None,
        project_root: "/test".into(),
        prompt: "fix auth".into(),
        agent: "codex".into(),
        name: Some("fix-auth".into()),
        base: Some("develop".into()),
        root: false,
        worktree: None,
        command: None,
        no_auto: false,
        extra_args: vec![],
        plan_mode: false,
        trigger: None,
        placement: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
        op_id: None,
        role: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Spawn {
            agent, name, base, ..
        } => {
            assert_eq!(agent, "codex");
            assert_eq!(name.unwrap(), "fix-auth");
            assert_eq!(base.unwrap(), "develop");
        }
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_without_no_auto_should_default_to_false() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":"fix bug"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Spawn { no_auto, .. } => assert!(!no_auto),
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_should_default_plan_mode_to_false() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":"fix bug"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Spawn { plan_mode, .. } => assert!(!plan_mode),
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_with_no_auto_true_should_round_trip() {
    let req = Request::Spawn {
        prefer_chat: Default::default(),
        mode: None,
        project_root: "/test".into(),
        prompt: "fix".into(),
        agent: "claude".into(),
        name: None,
        base: None,
        root: true,
        worktree: None,
        command: None,
        no_auto: true,
        extra_args: vec![],
        plan_mode: false,
        trigger: None,
        placement: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
        op_id: None,
        role: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Spawn { no_auto, .. } => assert!(no_auto),
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_without_extra_args_should_default_to_empty() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":"fix bug"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Spawn { extra_args, .. } => assert!(extra_args.is_empty()),
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_with_extra_args_should_round_trip() {
    let req = Request::Spawn {
        prefer_chat: Default::default(),
        mode: None,
        project_root: "/test".into(),
        prompt: "fix".into(),
        agent: "claude".into(),
        name: None,
        base: None,
        root: true,
        worktree: None,
        command: None,
        no_auto: false,
        extra_args: vec!["--model".into(), "opus".into()],
        plan_mode: false,
        trigger: None,
        placement: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
        op_id: None,
        role: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Spawn { extra_args, .. } => {
            assert_eq!(extra_args, vec!["--model", "opus"]);
        }
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_spawn_request_with_plan_mode_should_round_trip() {
    let req = Request::Spawn {
        prefer_chat: Default::default(),
        mode: None,
        project_root: "/test".into(),
        prompt: "research auth".into(),
        agent: "claude".into(),
        name: Some("plan-auth".into()),
        base: None,
        root: false,
        worktree: None,
        command: None,
        no_auto: false,
        extra_args: vec![],
        plan_mode: true,
        trigger: None,
        placement: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
        op_id: None,
        role: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Spawn { plan_mode, .. } => assert!(plan_mode),
        _ => panic!("expected Spawn"),
    }
}

#[test]
fn given_status_request_with_agent_id_should_round_trip() {
    let req = Request::Status {
        project_root: "/test".into(),
        agent_id: Some("ag-abc".into()),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Status { agent_id, .. } => assert_eq!(agent_id.unwrap(), "ag-abc"),
        _ => panic!("expected Status"),
    }
}

#[test]
fn given_kill_request_with_agent_target_should_round_trip() {
    let req = Request::Kill {
        project_root: "/test".into(),
        target: KillTarget::Agent("ag-abc".into()),
        exclude: vec![],
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Kill {
            target: KillTarget::Agent(id),
            ..
        } => assert_eq!(id, "ag-abc"),
        _ => panic!("expected Kill with Agent target"),
    }
}

#[test]
fn given_kill_target_all_should_round_trip() {
    let target = KillTarget::All;
    let json = serde_json::to_string(&target).unwrap();
    let parsed: KillTarget = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, KillTarget::All));
}

#[test]
fn given_logs_request_should_default_tail_to_500() {
    let json = r#"{"type":"logs","agent_id":"ag-abc"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Logs { tail, .. } => assert_eq!(tail, 500),
        _ => panic!("expected Logs"),
    }
}

#[test]
fn given_attach_request_should_round_trip() {
    let req = Request::Attach {
        agent_id: "ag-abc".into(),
        replay: None,
        client_id: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Attach {
            agent_id,
            replay: None,
            client_id: None,
        } => assert_eq!(agent_id, "ag-abc"),
        _ => panic!("expected Attach"),
    }
}

#[test]
fn given_shutdown_request_should_round_trip() {
    let req = Request::Shutdown;
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, Request::Shutdown));
}

#[test]
fn given_diff_request_should_round_trip() {
    let req = Request::Diff {
        project_root: "/test".into(),
        worktree_id: Some("wt-abc".into()),
        stat: true,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Diff {
            project_root,
            worktree_id,
            stat,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(worktree_id.unwrap(), "wt-abc");
            assert!(stat);
        }
        _ => panic!("expected Diff"),
    }
}

#[test]
fn given_diff_request_with_defaults_should_round_trip() {
    let json = r#"{"type":"diff","project_root":"/test"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Diff {
            worktree_id, stat, ..
        } => {
            assert!(worktree_id.is_none());
            assert!(!stat);
        }
        _ => panic!("expected Diff"),
    }
}

#[test]
fn given_diff_result_should_round_trip() {
    let resp = Response::DiffResult {
        diffs: vec![WorktreeDiffEntry {
            worktree_id: "wt-1".into(),
            worktree_name: "fix-bug".into(),
            branch: "pu/fix-bug".into(),
            base_branch: Some("main".into()),
            diff_output: "+added line\n-removed line\n".into(),
            files_changed: 2,
            insertions: 5,
            deletions: 3,
            error: None,
        }],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::DiffResult { diffs } => {
            assert_eq!(diffs.len(), 1);
            assert_eq!(diffs[0].worktree_id, "wt-1");
            assert_eq!(diffs[0].files_changed, 2);
            assert_eq!(diffs[0].insertions, 5);
            assert_eq!(diffs[0].deletions, 3);
        }
        _ => panic!("expected DiffResult"),
    }
}

#[test]
fn given_empty_diff_result_should_round_trip() {
    let resp = Response::DiffResult { diffs: vec![] };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::DiffResult { diffs } => assert!(diffs.is_empty()),
        _ => panic!("expected DiffResult"),
    }
}

#[test]
fn given_reorder_projects_request_should_round_trip() {
    let req = Request::ReorderProjects {
        project_roots: vec!["/b".into(), "/a".into()],
    };
    let json = serde_json::to_string(&req).unwrap();
    assert_eq!(
        json,
        r#"{"type":"reorder_projects","project_roots":["/b","/a"]}"#
    );
    match serde_json::from_str(&json).unwrap() {
        Request::ReorderProjects { project_roots } => assert_eq!(project_roots, ["/b", "/a"]),
        other => panic!("expected ReorderProjects, got {other:?}"),
    }
}

// --- Response round-trips ---

#[test]
fn given_project_order_should_round_trip() {
    let resp = Response::ProjectOrder {
        project_roots: vec!["/b".into(), "/a".into()],
    };
    let json = serde_json::to_string(&resp).unwrap();
    assert_eq!(
        json,
        r#"{"type":"project_order","project_roots":["/b","/a"]}"#
    );
    match serde_json::from_str(&json).unwrap() {
        Response::ProjectOrder { project_roots } => assert_eq!(project_roots, ["/b", "/a"]),
        other => panic!("expected ProjectOrder, got {other:?}"),
    }
}

#[test]
fn given_health_report_should_round_trip() {
    let resp = Response::HealthReport {
        home_scope: None,
        daemon_version: None,
        pid: 1234,
        uptime_seconds: 3600,
        protocol_version: PROTOCOL_VERSION,
        projects: vec!["/test".into()],
        agent_count: 5,
        machine_id: None,
        machine_identity_error: None,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::HealthReport {
            pid,
            protocol_version,
            ..
        } => {
            assert_eq!(pid, 1234);
            assert_eq!(protocol_version, PROTOCOL_VERSION);
        }
        _ => panic!("expected HealthReport"),
    }
}

#[test]
fn given_error_response_should_round_trip() {
    let resp = Response::Error {
        code: "NOT_INITIALIZED".into(),
        message: "run pu init".into(),
        detail: None,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::Error {
            code,
            message,
            detail: _,
        } => {
            assert_eq!(code, "NOT_INITIALIZED");
            assert_eq!(message, "run pu init");
        }
        _ => panic!("expected Error"),
    }
}

#[test]
fn given_spawn_result_should_round_trip() {
    let resp = Response::SpawnResult {
        worktree_id: Some("wt-abc".into()),
        agent_id: "ag-xyz".into(),
        status: crate::types::AgentStatus::Running,
        missing_env: vec![],
        env_files_not_copied: vec![],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::SpawnResult {
            worktree_id,
            agent_id,
            ..
        } => {
            assert_eq!(worktree_id.unwrap(), "wt-abc");
            assert_eq!(agent_id, "ag-xyz");
        }
        _ => panic!("expected SpawnResult"),
    }
}

#[test]
fn given_kill_result_should_round_trip() {
    let mut exit_codes = std::collections::HashMap::new();
    exit_codes.insert("ag-abc".to_string(), Some(0i32));
    let resp = Response::KillResult {
        killed: vec!["ag-abc".into()],
        exit_codes,
        skipped: vec![],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::KillResult {
            killed,
            exit_codes,
            skipped,
        } => {
            assert_eq!(killed, vec!["ag-abc"]);
            assert_eq!(exit_codes["ag-abc"], Some(0));
            assert!(skipped.is_empty());
        }
        _ => panic!("expected KillResult"),
    }
}

#[test]
fn given_kill_result_with_skipped_should_round_trip() {
    let resp = Response::KillResult {
        killed: vec!["ag-abc".into()],
        exit_codes: std::collections::HashMap::new(),
        skipped: vec!["ag-root".into()],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::KillResult { skipped, .. } => {
            assert_eq!(skipped, vec!["ag-root"]);
        }
        _ => panic!("expected KillResult"),
    }
}

#[test]
fn given_kill_result_without_skipped_field_should_default_empty() {
    let json = r#"{"type":"kill_result","killed":["ag-abc"],"exit_codes":{}}"#;
    let parsed: Response = serde_json::from_str(json).unwrap();
    match parsed {
        Response::KillResult { skipped, .. } => {
            assert!(skipped.is_empty());
        }
        _ => panic!("expected KillResult"),
    }
}

#[test]
fn given_kill_target_all_worktrees_should_round_trip() {
    let target = KillTarget::AllWorktrees;
    let json = serde_json::to_string(&target).unwrap();
    let parsed: KillTarget = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, KillTarget::AllWorktrees));
}

#[test]
fn given_kill_request_with_exclude_should_round_trip() {
    let req = Request::Kill {
        project_root: "/test".into(),
        target: KillTarget::All,
        exclude: vec!["ag-self".into()],
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Kill { exclude, .. } => {
            assert_eq!(exclude, vec!["ag-self"]);
        }
        _ => panic!("expected Kill"),
    }
}

#[test]
fn given_kill_request_without_exclude_should_default_empty() {
    let json = r#"{"type":"kill","project_root":"/test","target":"all"}"#;
    let parsed: Request = serde_json::from_str(json).unwrap();
    match parsed {
        Request::Kill { exclude, .. } => {
            assert!(exclude.is_empty());
        }
        _ => panic!("expected Kill"),
    }
}

#[test]
fn given_protocol_version_should_be_current() {
    // Intentional hardcoded check — update when the protocol version is bumped.
    assert_eq!(PROTOCOL_VERSION, 28);
}

#[test]
fn given_a_minimal_push_registration_should_default_to_questions_permissions_and_previews() {
    let request: Request = serde_json::from_str(
        r#"{"type":"push_register","device":{"device_id":"device-0001","label":"iPad","relay":"https://r","ticket":"pt1.x","preview_key":"k"}}"#,
    )
    .unwrap();
    let Request::PushRegister { device } = request else {
        panic!("expected push_register");
    };
    assert_eq!(
        device.kinds,
        PushKinds {
            question: true,
            permission: true,
            finished: false,
            error: false
        }
    );
    assert!(device.previews);
    assert_eq!(device.host_tag, "");
    let kinds: PushKinds = serde_json::from_str(r#"{"error":true}"#).unwrap();
    assert_eq!(
        kinds,
        PushKinds {
            question: true,
            permission: true,
            finished: false,
            error: true
        }
    );
    for json in [
        r#"{"type":"push_devices"}"#,
        r#"{"type":"push_unregister","device_id":"device-0001"}"#,
        r#"{"type":"push_test","device_id":"device-0001"}"#,
    ] {
        let request: Request = serde_json::from_str(json).unwrap();
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            serde_json::from_str::<serde_json::Value>(json).unwrap()
        );
    }
    let response: Response =
        serde_json::from_str(r#"{"type":"push_test_result","result":"sent"}"#).unwrap();
    assert!(
        matches!(response, Response::PushTestResult { ref result, reason: None } if result == "sent")
    );
}

// --- Workspace commands ---

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

#[test]
fn given_bare_split_pane_should_split_the_callers_pane_to_the_right() {
    let parsed: WorkspaceCommand = serde_json::from_str(r#"{"action":"split_pane"}"#).unwrap();
    assert_eq!(
        parsed,
        WorkspaceCommand::SplitPane {
            pane: None,
            side: PaneSide::Right
        }
    );
}

#[test]
fn given_each_workspace_command_should_round_trip() {
    let commands = [
        WorkspaceCommand::Snapshot { all: true },
        WorkspaceCommand::SplitPane {
            pane: Some(2),
            side: PaneSide::Below,
        },
        WorkspaceCommand::ClosePane { pane: 3 },
        WorkspaceCommand::FocusPane {
            pane: None,
            direction: Some(FocusDirection::Left),
        },
        WorkspaceCommand::OpenTab {
            pane: Some(1),
            new_pane: Some(PaneSide::Right),
            agent_id: Some("ag-b".into()),
        },
        WorkspaceCommand::SelectTab { tab: 4 },
        WorkspaceCommand::MoveTab {
            tab: 4,
            to_pane: Some(1),
            index: Some(2),
            new_pane: None,
        },
        WorkspaceCommand::CloseTab { tab: 4 },
        WorkspaceCommand::ShowPage {
            browser_tab: "T1".into(),
        },
        WorkspaceCommand::ShowSim {
            sim_id: "S1".into(),
        },
    ];
    for command in commands {
        assert_eq!(round_trip(&command), command);
    }
}

#[test]
fn given_a_snapshot_without_all_should_omit_it_on_the_wire() {
    let json = serde_json::to_string(&WorkspaceCommand::Snapshot { all: false }).unwrap();
    assert_eq!(json, r#"{"action":"snapshot"}"#);
}

#[test]
fn given_a_workspace_request_from_an_agent_should_carry_the_caller() {
    let req = Request::Workspace {
        project_root: "/p".into(),
        caller: Some("ag-a".into()),
        workspace: None,
        command: WorkspaceCommand::ShowPage {
            browser_tab: "T1".into(),
        },
    };
    let json = serde_json::to_string(&req).unwrap();
    assert_eq!(
        json,
        r#"{"type":"workspace","project_root":"/p","caller":"ag-a","command":{"action":"show_page","browser_tab":"T1"}}"#
    );
    assert!(matches!(
        serde_json::from_str::<Request>(&json).unwrap(),
        Request::Workspace { caller: Some(ref c), workspace: None, .. } if c == "ag-a"
    ));
}

#[test]
fn given_a_workspace_event_should_carry_its_request_id() {
    let resp = Response::WorkspaceEvent {
        project_root: "/p".into(),
        request_id: "w-1".into(),
        caller: None,
        workspace: Some("ws-ag-a".into()),
        command: WorkspaceCommand::CloseTab { tab: 2 },
    };
    let json = serde_json::to_string(&resp).unwrap();
    assert_eq!(
        json,
        r#"{"type":"workspace_event","project_root":"/p","request_id":"w-1","workspace":"ws-ag-a","command":{"action":"close_tab","tab":2}}"#
    );
}

fn sample_answer() -> WorkspaceAnswer {
    WorkspaceAnswer {
        outcome: WorkspaceOutcome::Applied,
        message: "Opened the page in a new pane to the right (p1).".into(),
        snapshot: Some(WorkspaceSnapshot {
            id: "ws-ag-a".into(),
            name: "question-interface".into(),
            on_screen: false,
            person_in: Some("perf-ops".into()),
            panes: vec![PaneSnapshot {
                id: 1,
                x: 0.5,
                y: 0.0,
                width: 0.5,
                height: 1.0,
                focused: false,
                tabs: vec![TabSnapshot {
                    id: 3,
                    shown: true,
                    content: TabContent::Page,
                    title: "Question card".into(),
                    agent_id: None,
                    url: Some("file:///q.html".into()),
                    path: None,
                    sim_id: None,
                    opened_by: Some("ag-a".into()),
                    opened_at_ms: Some(1),
                }],
            }],
        }),
        others: vec![],
    }
}

#[test]
fn given_an_answer_should_round_trip_through_request_and_result() {
    let answer = sample_answer();
    let req = Request::AnswerWorkspace {
        project_root: "/p".into(),
        request_id: "w-1".into(),
        answer: answer.clone(),
    };
    match round_trip(&req) {
        Request::AnswerWorkspace { answer: back, .. } => assert_eq!(back, answer),
        other => panic!("expected AnswerWorkspace, got {other:?}"),
    }
    match round_trip(&Response::WorkspaceResult {
        answer: answer.clone(),
    }) {
        Response::WorkspaceResult { answer: back } => assert_eq!(back, answer),
        other => panic!("expected WorkspaceResult, got {other:?}"),
    }
}

#[test]
fn given_subscribe_workspace_should_round_trip() {
    let json = r#"{"type":"subscribe_workspace","project_root":"/p"}"#;
    assert!(matches!(
        serde_json::from_str::<Request>(json).unwrap(),
        Request::SubscribeWorkspace { .. }
    ));
    assert_eq!(
        serde_json::to_string(&Response::WorkspaceSubscribed).unwrap(),
        r#"{"type":"workspace_subscribed"}"#
    );
}

#[test]
fn given_a_browser_open_without_opener_should_default_to_the_person() {
    let op: BrowserOp = serde_json::from_str(r#"{"action":"open","url":"x"}"#).unwrap();
    assert_eq!(
        op,
        BrowserOp::Open {
            url: Some("x".into()),
            opener: None
        }
    );
}

// --- Suspend/Resume round-trips ---

#[test]
fn given_suspend_request_with_all_target_should_round_trip() {
    let req = Request::Suspend {
        project_root: "/test".into(),
        target: SuspendTarget::All,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Suspend {
            project_root,
            target,
        } => {
            assert_eq!(project_root, "/test");
            assert!(matches!(target, SuspendTarget::All));
        }
        _ => panic!("expected Suspend"),
    }
}

#[test]
fn given_suspend_request_with_agent_target_should_round_trip() {
    let req = Request::Suspend {
        project_root: "/test".into(),
        target: SuspendTarget::Agent("ag-abc".into()),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Suspend {
            target: SuspendTarget::Agent(id),
            ..
        } => {
            assert_eq!(id, "ag-abc");
        }
        _ => panic!("expected Suspend with Agent target"),
    }
}

#[test]
fn given_resume_request_should_round_trip() {
    let req = Request::Resume {
        project_root: "/test".into(),
        agent_id: "ag-abc".into(),
        op_id: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Resume {
            project_root,
            agent_id,
            op_id: _,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(agent_id, "ag-abc");
        }
        _ => panic!("expected Resume"),
    }
}

#[test]
fn given_suspend_result_should_round_trip() {
    let resp = Response::SuspendResult {
        suspended: vec!["ag-abc".into(), "ag-def".into()],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::SuspendResult { suspended } => {
            assert_eq!(suspended, vec!["ag-abc", "ag-def"]);
        }
        _ => panic!("expected SuspendResult"),
    }
}

#[test]
fn given_resume_result_should_round_trip() {
    let resp = Response::ResumeResult {
        agent_id: "ag-abc".into(),
        status: crate::types::AgentStatus::Running,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::ResumeResult { agent_id, status } => {
            assert_eq!(agent_id, "ag-abc");
            assert_eq!(status, crate::types::AgentStatus::Running);
        }
        _ => panic!("expected ResumeResult"),
    }
}

// --- Rename round-trips ---

#[test]
fn given_rename_request_should_round_trip() {
    let req = Request::Rename {
        project_root: "/test".into(),
        agent_id: "ag-abc".into(),
        name: "new-name".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Rename {
            project_root,
            agent_id,
            name,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(agent_id, "ag-abc");
            assert_eq!(name, "new-name");
        }
        _ => panic!("expected Rename"),
    }
}

#[test]
fn given_rename_result_should_round_trip() {
    let resp = Response::RenameResult {
        agent_id: "ag-abc".into(),
        name: "new-name".into(),
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::RenameResult { agent_id, name } => {
            assert_eq!(agent_id, "ag-abc");
            assert_eq!(name, "new-name");
        }
        _ => panic!("expected RenameResult"),
    }
}

// --- Chat triggers ---

#[test]
fn given_trigger_requests_should_read_as_the_apps_write_them() {
    use crate::types::{MessageDraft, TriggerAction, TriggerEvent, TriggerRepeat};

    let request: Request = serde_json::from_str(
        r#"{"type":"agent_trigger_add","project_root":"/test","agent_id":"ag-1","triggers":[
            {"event":"turn_finished","repeat":"until_passes","limit":5,"action":{"kind":"run",
             "command":"cargo test","timeout_secs":900,"on_fail":{"prompt":"fix"}}}]}"#,
    )
    .unwrap();
    assert_eq!(request.project_root(), Some("/test"));
    let Request::AgentTriggerAdd { triggers, .. } = request else {
        panic!("expected AgentTriggerAdd");
    };
    assert_eq!(triggers[0].event, TriggerEvent::TurnFinished);
    assert_eq!(triggers[0].repeat, TriggerRepeat::UntilPasses);
    assert_eq!(triggers[0].command(), Some("cargo test"));
    assert!(matches!(
        &triggers[0].action,
        TriggerAction::Run {
            on_fail: Some(MessageDraft::Prompt { prompt, variables }),
            ..
        } if prompt == "fix" && variables.is_empty()
    ));

    let report: Request = serde_json::from_str(
        r#"{"type":"agent_trigger_report","project_root":"","agent_id":"ag-1","report":"done"}"#,
    )
    .unwrap();
    assert!(matches!(
        report,
        Request::AgentTriggerReport {
            trigger_id: None,
            report: TriggerReport::Done,
            reason: None,
            ..
        }
    ));
}

// --- DeleteWorktree round-trips ---

#[test]
fn given_delete_worktree_request_should_round_trip() {
    let req = Request::DeleteWorktree {
        project_root: "/test".into(),
        worktree_id: "wt-abc".into(),
        agreed: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::DeleteWorktree {
            project_root,
            worktree_id,
            agreed: None,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(worktree_id, "wt-abc");
        }
        _ => panic!("expected DeleteWorktree"),
    }
}

#[test]
fn given_delete_worktree_result_should_round_trip() {
    let resp = Response::DeleteWorktreeResult {
        worktree_id: "wt-abc".into(),
        killed_agents: vec!["ag-1".into(), "ag-2".into()],
        branch_deleted: true,
        remote_deleted: false,
        directory_removed: true,
        error: None,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::DeleteWorktreeResult {
            worktree_id,
            killed_agents,
            branch_deleted,
            remote_deleted,
            directory_removed,
            error,
        } => {
            assert_eq!(worktree_id, "wt-abc");
            assert_eq!(killed_agents, vec!["ag-1", "ag-2"]);
            assert!(branch_deleted);
            assert!(!remote_deleted);
            assert!(directory_removed);
            assert!(error.is_none());
        }
        _ => panic!("expected DeleteWorktreeResult"),
    }
}

#[test]
fn given_delete_worktree_result_with_directory_failure_should_round_trip() {
    let resp = Response::DeleteWorktreeResult {
        worktree_id: "wt-abc".into(),
        killed_agents: vec![],
        branch_deleted: false,
        remote_deleted: false,
        directory_removed: false,
        error: Some("permission denied".into()),
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::DeleteWorktreeResult {
            directory_removed,
            error,
            ..
        } => {
            assert!(!directory_removed);
            assert_eq!(error.as_deref(), Some("permission denied"));
        }
        _ => panic!("expected DeleteWorktreeResult"),
    }
}

#[test]
fn given_suspend_target_all_should_round_trip() {
    let target = SuspendTarget::All;
    let json = serde_json::to_string(&target).unwrap();
    let parsed: SuspendTarget = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, SuspendTarget::All));
}

// --- SwarmRosterEntryPayload ---

#[test]
fn given_swarm_roster_entry_payload_should_round_trip() {
    // given
    let entry = SwarmRosterEntryPayload {
        agent_def: "reviewer".into(),
        role: "review".into(),
        quantity: 2,
    };

    // when
    let json = serde_json::to_string(&entry).unwrap();
    let parsed: SwarmRosterEntryPayload = serde_json::from_str(&json).unwrap();

    // then
    assert_eq!(parsed.agent_def, "reviewer");
    assert_eq!(parsed.role, "review");
    assert_eq!(parsed.quantity, 2);
}

#[test]
fn given_swarm_roster_entry_payload_should_default_quantity_to_1() {
    // given
    let json = r#"{"agent_def":"builder","role":"build"}"#;

    // when
    let parsed: SwarmRosterEntryPayload = serde_json::from_str(json).unwrap();

    // then
    assert_eq!(parsed.quantity, 1);
}

// --- TemplateInfo ---

#[test]
fn given_template_info_should_round_trip() {
    // given
    let info = TemplateInfo {
        name: "review".into(),
        description: "Code review".into(),
        agent: "claude".into(),
        source: "local".into(),
        variables: vec!["BRANCH".into()],
        command: None,
    };

    // when
    let json = serde_json::to_string(&info).unwrap();
    let parsed: TemplateInfo = serde_json::from_str(&json).unwrap();

    // then
    assert_eq!(parsed.name, "review");
    assert_eq!(parsed.description, "Code review");
    assert_eq!(parsed.agent, "claude");
    assert_eq!(parsed.source, "local");
    assert_eq!(parsed.variables, vec!["BRANCH"]);
}

// --- AgentDefInfo ---

#[test]
fn given_agent_def_info_should_round_trip() {
    // given
    let info = AgentDefInfo {
        name: "reviewer".into(),
        agent_type: "claude".into(),
        template: Some("review-template".into()),
        inline_prompt: None,
        tags: vec!["review".into()],
        scope: "local".into(),
        available_in_command_dialog: true,
        icon: Some("magnifyingglass".into()),
        command: None,
        role: None,
    };

    // when
    let json = serde_json::to_string(&info).unwrap();
    let parsed: AgentDefInfo = serde_json::from_str(&json).unwrap();

    // then
    assert_eq!(parsed.name, "reviewer");
    assert_eq!(parsed.agent_type, "claude");
    assert_eq!(parsed.template, Some("review-template".into()));
    assert_eq!(parsed.tags, vec!["review"]);
    assert_eq!(parsed.scope, "local");
    assert!(parsed.available_in_command_dialog);
    assert_eq!(parsed.icon, Some("magnifyingglass".into()));
}

// --- SwarmDefInfo ---

#[test]
fn given_swarm_def_info_should_round_trip() {
    // given
    let info = SwarmDefInfo {
        name: "full-stack".into(),
        worktree_count: 3,
        worktree_template: "feature".into(),
        roster: vec![SwarmRosterEntryPayload {
            agent_def: "reviewer".into(),
            role: "review".into(),
            quantity: 2,
        }],
        include_terminal: true,
        scope: "local".into(),
    };

    // when
    let json = serde_json::to_string(&info).unwrap();
    let parsed: SwarmDefInfo = serde_json::from_str(&json).unwrap();

    // then
    assert_eq!(parsed.name, "full-stack");
    assert_eq!(parsed.worktree_count, 3);
    assert_eq!(parsed.worktree_template, "feature");
    assert_eq!(parsed.roster.len(), 1);
    assert_eq!(parsed.roster[0].agent_def, "reviewer");
    assert!(parsed.include_terminal);
    assert_eq!(parsed.scope, "local");
}

// --- New Request round-trips ---

#[test]
fn given_list_templates_request_should_round_trip() {
    // given
    let req = Request::ListTemplates {
        project_root: "/test".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::ListTemplates { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected ListTemplates"),
    }
}

#[test]
fn given_get_template_request_should_round_trip() {
    // given
    let req = Request::GetTemplate {
        project_root: "/test".into(),
        name: "review".into(),
        scope: Some("global".into()),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::GetTemplate {
            project_root,
            name,
            scope,
        } => {
            assert_eq!(scope.as_deref(), Some("global"));
            assert_eq!(project_root, "/test");
            assert_eq!(name, "review");
        }
        _ => panic!("expected GetTemplate"),
    }
}

#[test]
fn given_save_template_request_should_round_trip() {
    // given
    let req = Request::SaveTemplate {
        project_root: "/test".into(),
        name: "review".into(),
        description: "Code review".into(),
        agent: "claude".into(),
        body: "Review {{BRANCH}}.".into(),
        scope: "local".into(),
        command: None,
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::SaveTemplate {
            project_root,
            name,
            description,
            agent,
            body,
            scope,
            ..
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(name, "review");
            assert_eq!(description, "Code review");
            assert_eq!(agent, "claude");
            assert_eq!(body, "Review {{BRANCH}}.");
            assert_eq!(scope, "local");
        }
        _ => panic!("expected SaveTemplate"),
    }
}

#[test]
fn given_delete_template_request_should_round_trip() {
    // given
    let req = Request::DeleteTemplate {
        project_root: "/test".into(),
        name: "review".into(),
        scope: "local".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::DeleteTemplate {
            project_root,
            name,
            scope,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(name, "review");
            assert_eq!(scope, "local");
        }
        _ => panic!("expected DeleteTemplate"),
    }
}

#[test]
fn given_list_agent_defs_request_should_round_trip() {
    // given
    let req = Request::ListAgentDefs {
        project_root: "/test".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::ListAgentDefs { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected ListAgentDefs"),
    }
}

#[test]
fn given_save_agent_def_request_should_round_trip() {
    // given
    let req = Request::SaveAgentDef {
        project_root: "/test".into(),
        name: "reviewer".into(),
        agent_type: "claude".into(),
        template: Some("review-tpl".into()),
        inline_prompt: None,
        tags: vec!["review".into()],
        scope: "local".into(),
        available_in_command_dialog: true,
        icon: Some("magnifyingglass".into()),
        command: None,
        role: None,
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::SaveAgentDef {
            name,
            agent_type,
            template,
            tags,
            scope,
            available_in_command_dialog,
            icon,
            ..
        } => {
            assert_eq!(name, "reviewer");
            assert_eq!(agent_type, "claude");
            assert_eq!(template, Some("review-tpl".into()));
            assert_eq!(tags, vec!["review"]);
            assert_eq!(scope, "local");
            assert!(available_in_command_dialog);
            assert_eq!(icon, Some("magnifyingglass".into()));
        }
        _ => panic!("expected SaveAgentDef"),
    }
}

#[test]
fn given_save_agent_def_request_should_default_available_in_command_dialog_to_true() {
    // given
    let json = r#"{"type":"save_agent_def","project_root":"/test","name":"x","agent_type":"claude","scope":"local"}"#;

    // when
    let parsed: Request = serde_json::from_str(json).unwrap();

    // then
    match parsed {
        Request::SaveAgentDef {
            available_in_command_dialog,
            ..
        } => {
            assert!(available_in_command_dialog);
        }
        _ => panic!("expected SaveAgentDef"),
    }
}

#[test]
fn given_delete_agent_def_request_should_round_trip() {
    // given
    let req = Request::DeleteAgentDef {
        project_root: "/test".into(),
        name: "reviewer".into(),
        scope: "local".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::DeleteAgentDef {
            project_root,
            name,
            scope,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(name, "reviewer");
            assert_eq!(scope, "local");
        }
        _ => panic!("expected DeleteAgentDef"),
    }
}

#[test]
fn given_list_swarm_defs_request_should_round_trip() {
    // given
    let req = Request::ListSwarmDefs {
        project_root: "/test".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::ListSwarmDefs { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected ListSwarmDefs"),
    }
}

#[test]
fn given_save_swarm_def_request_should_round_trip() {
    // given
    let req = Request::SaveSwarmDef {
        project_root: "/test".into(),
        name: "full-stack".into(),
        worktree_count: 3,
        worktree_template: "feature".into(),
        roster: vec![SwarmRosterEntryPayload {
            agent_def: "reviewer".into(),
            role: "review".into(),
            quantity: 2,
        }],
        include_terminal: true,
        scope: "local".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::SaveSwarmDef {
            name,
            worktree_count,
            roster,
            include_terminal,
            scope,
            ..
        } => {
            assert_eq!(name, "full-stack");
            assert_eq!(worktree_count, 3);
            assert_eq!(roster.len(), 1);
            assert_eq!(roster[0].agent_def, "reviewer");
            assert!(include_terminal);
            assert_eq!(scope, "local");
        }
        _ => panic!("expected SaveSwarmDef"),
    }
}

#[test]
fn given_save_swarm_def_request_should_default_worktree_count_to_1() {
    // given
    let json = r#"{"type":"save_swarm_def","project_root":"/test","name":"x","scope":"local"}"#;

    // when
    let parsed: Request = serde_json::from_str(json).unwrap();

    // then
    match parsed {
        Request::SaveSwarmDef {
            worktree_count,
            worktree_template,
            roster,
            include_terminal,
            ..
        } => {
            assert_eq!(worktree_count, 1);
            assert_eq!(worktree_template, "");
            assert!(roster.is_empty());
            assert!(!include_terminal);
        }
        _ => panic!("expected SaveSwarmDef"),
    }
}

#[test]
fn given_delete_swarm_def_request_should_round_trip() {
    // given
    let req = Request::DeleteSwarmDef {
        project_root: "/test".into(),
        name: "full-stack".into(),
        scope: "local".into(),
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::DeleteSwarmDef {
            project_root,
            name,
            scope,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(name, "full-stack");
            assert_eq!(scope, "local");
        }
        _ => panic!("expected DeleteSwarmDef"),
    }
}

#[test]
fn given_run_swarm_request_should_round_trip() {
    // given
    let mut vars = std::collections::HashMap::new();
    vars.insert("ENV".into(), "staging".into());
    let req = Request::RunSwarm {
        project_root: "/test".into(),
        swarm_name: "full-stack".into(),
        vars,
        base_commit: None,
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::RunSwarm {
            project_root,
            swarm_name,
            vars,
            base_commit: _,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(swarm_name, "full-stack");
            assert_eq!(vars["ENV"], "staging");
        }
        _ => panic!("expected RunSwarm"),
    }
}

#[test]
fn given_run_swarm_request_should_default_vars_to_empty() {
    // given
    let json = r#"{"type":"run_swarm","project_root":"/test","swarm_name":"x"}"#;

    // when
    let parsed: Request = serde_json::from_str(json).unwrap();

    // then
    match parsed {
        Request::RunSwarm { vars, .. } => {
            assert!(vars.is_empty());
        }
        _ => panic!("expected RunSwarm"),
    }
}

// --- New Response round-trips ---

#[test]
fn given_template_list_response_should_round_trip() {
    // given
    let resp = Response::TemplateList {
        templates: vec![TemplateInfo {
            name: "review".into(),
            description: "Code review".into(),
            agent: "claude".into(),
            source: "local".into(),
            variables: vec!["BRANCH".into()],
            command: None,
        }],
    };

    // when
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Response::TemplateList { templates } => {
            assert_eq!(templates.len(), 1);
            assert_eq!(templates[0].name, "review");
            assert_eq!(templates[0].variables, vec!["BRANCH"]);
        }
        _ => panic!("expected TemplateList"),
    }
}

#[test]
fn given_template_detail_response_should_round_trip() {
    // given
    let resp = Response::TemplateDetail {
        name: "review".into(),
        description: "Code review".into(),
        agent: "claude".into(),
        body: "Review {{BRANCH}}.".into(),
        source: "local".into(),
        variables: vec!["BRANCH".into()],
        command: None,
    };

    // when
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Response::TemplateDetail {
            name,
            description,
            agent,
            body,
            source,
            variables,
            ..
        } => {
            assert_eq!(name, "review");
            assert_eq!(description, "Code review");
            assert_eq!(agent, "claude");
            assert_eq!(body, "Review {{BRANCH}}.");
            assert_eq!(source, "local");
            assert_eq!(variables, vec!["BRANCH"]);
        }
        _ => panic!("expected TemplateDetail"),
    }
}

#[test]
fn given_agent_def_list_response_should_round_trip() {
    // given
    let resp = Response::AgentDefList {
        agent_defs: vec![AgentDefInfo {
            name: "reviewer".into(),
            agent_type: "claude".into(),
            template: None,
            inline_prompt: None,
            tags: vec![],
            scope: "local".into(),
            available_in_command_dialog: true,
            icon: None,
            command: None,
            role: None,
        }],
    };

    // when
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Response::AgentDefList { agent_defs } => {
            assert_eq!(agent_defs.len(), 1);
            assert_eq!(agent_defs[0].name, "reviewer");
        }
        _ => panic!("expected AgentDefList"),
    }
}

#[test]
fn given_swarm_def_list_response_should_round_trip() {
    // given
    let resp = Response::SwarmDefList {
        swarm_defs: vec![SwarmDefInfo {
            name: "full-stack".into(),
            worktree_count: 3,
            worktree_template: "feature".into(),
            roster: vec![],
            include_terminal: false,
            scope: "local".into(),
        }],
    };

    // when
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Response::SwarmDefList { swarm_defs } => {
            assert_eq!(swarm_defs.len(), 1);
            assert_eq!(swarm_defs[0].name, "full-stack");
            assert_eq!(swarm_defs[0].worktree_count, 3);
        }
        _ => panic!("expected SwarmDefList"),
    }
}

#[test]
fn given_run_swarm_result_response_should_round_trip() {
    // given
    let resp = Response::RunSwarmResult {
        spawned_agents: vec!["ag-abc".into(), "ag-def".into()],
    };

    // when
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Response::RunSwarmResult { spawned_agents } => {
            assert_eq!(spawned_agents, vec!["ag-abc", "ag-def"]);
        }
        _ => panic!("expected RunSwarmResult"),
    }
}

// --- Input submit field ---

#[test]
fn given_input_with_submit_should_round_trip() {
    let req = Request::Input {
        agent_id: "ag-abc".into(),
        data: b"hello world".to_vec(),
        submit: true,
        cancel_on_disconnect: false,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Input {
            agent_id,
            data,
            submit,
            ..
        } => {
            assert_eq!(agent_id, "ag-abc");
            assert_eq!(data, b"hello world");
            assert!(submit);
        }
        _ => panic!("expected Input"),
    }
}

#[test]
fn given_update_agent_config_request_with_none_should_round_trip() {
    let req = Request::UpdateAgentConfig {
        project_root: "/test".into(),
        agent_name: "codex".into(),
        launch_args: None,
        command: None,
        remove: false,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::UpdateAgentConfig { launch_args, .. } => {
            assert!(launch_args.is_none());
        }
        _ => panic!("expected UpdateAgentConfig"),
    }
}

#[test]
fn given_config_report_response_should_round_trip() {
    let resp = Response::ConfigReport {
        terminal_available: Some(true),
        default_agent: "claude".into(),
        agents: vec![
            AgentConfigInfo {
                id: None,
                available: None,
                name: "claude".into(),
                command: "claude".into(),
                launch_args: Some(vec!["--verbose".into()]),
                resolved_launch_args: vec!["--verbose".into()],
                interactive: true,
                project_launch_args: Some("--verbose".into()),
                machine_launch_args: None,
                resolved_command: Some("claude --verbose".into()),
                project_command: None,
                inherited_command: Some("claude".into()),
                origin: Some("builtin".into()),
            },
            AgentConfigInfo {
                id: None,
                available: None,
                name: "codex".into(),
                command: "codex".into(),
                launch_args: None,
                resolved_launch_args: vec!["--sandbox".into(), "workspace-write".into()],
                interactive: true,
                project_launch_args: None,
                machine_launch_args: Some("--sandbox workspace-write".into()),
                resolved_command: None,
                project_command: None,
                inherited_command: None,
                origin: None,
            },
        ],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::ConfigReport {
            default_agent,
            agents,
            ..
        } => {
            assert_eq!(default_agent, "claude");
            assert_eq!(agents.len(), 2);
            assert_eq!(agents[0].name, "claude");
            assert_eq!(agents[0].launch_args, Some(vec!["--verbose".to_string()]));
            assert_eq!(agents[1].name, "codex");
            assert!(agents[1].launch_args.is_none());
            assert_eq!(
                agents[1].resolved_launch_args,
                vec!["--sandbox", "workspace-write"]
            );
        }
        _ => panic!("expected ConfigReport"),
    }
}

#[test]
fn given_input_without_submit_field_should_default_false() {
    let json = r#"{"type":"input","agent_id":"ag-abc","data":"68656c6c6f"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Input { submit, .. } => assert!(!submit),
        _ => panic!("expected Input"),
    }
}

#[test]
fn given_input_with_submit_false_should_round_trip() {
    let req = Request::Input {
        agent_id: "ag-abc".into(),
        data: b"raw keys".to_vec(),
        submit: false,
        cancel_on_disconnect: false,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Input { submit, .. } => assert!(!submit),
        _ => panic!("expected Input"),
    }
}

// --- File and git requests (protocol 9) ---

#[test]
fn given_minimal_fs_requests_should_apply_spec_defaults() {
    let parsed: Request = serde_json::from_str(r#"{"type":"fs_list","path":"/p"}"#).unwrap();
    match parsed {
        Request::FsList {
            path,
            recursive,
            include_hidden,
            max_entries,
            directories_only,
        } => {
            assert_eq!(path, "/p");
            assert!(!recursive);
            assert!(include_hidden);
            assert_eq!(max_entries, 20_000);
            assert!(!directories_only);
        }
        other => panic!("expected FsList, got {other:?}"),
    }
    let parsed: Request = serde_json::from_str(r#"{"type":"fs_read","path":"/p/a"}"#).unwrap();
    assert!(matches!(
        parsed,
        Request::FsRead {
            max_bytes: 1_048_576,
            ..
        }
    ));
    let parsed: Request =
        serde_json::from_str(r#"{"type":"fs_write","path":"/p/a","data_base64":"aGk="}"#).unwrap();
    assert!(matches!(
        parsed,
        Request::FsWrite {
            expected_modified_ms: None,
            create_dirs: false,
            ..
        }
    ));
    let parsed: Request = serde_json::from_str(
        r#"{"type":"attach_file","upload_id":"u1","name":"a.png","data_base64":"aGk="}"#,
    )
    .unwrap();
    assert!(matches!(
        parsed,
        Request::AttachFile {
            offset: 0,
            done: false,
            ..
        }
    ));
    let parsed: Request = serde_json::from_str(r#"{"type":"subscribe_fs","root":"/p"}"#).unwrap();
    assert!(matches!(
        parsed,
        Request::SubscribeFs {
            recursive: true,
            ..
        }
    ));
    let parsed: Request =
        serde_json::from_str(r#"{"type":"git_exec","cwd":"/p","program":"git","args":["status"]}"#)
            .unwrap();
    match parsed {
        Request::GitExec {
            args,
            stdin_base64,
            timeout_ms,
            ..
        } => {
            assert_eq!(args, vec!["status".to_string()]);
            assert!(stdin_base64.is_none());
            assert_eq!(timeout_ms, 30_000);
        }
        other => panic!("expected GitExec, got {other:?}"),
    }
}

#[test]
fn given_fs_and_git_requests_should_round_trip_with_snake_case_tags() {
    let requests = [
        (
            Request::FsList {
                path: "/p".into(),
                recursive: true,
                include_hidden: false,
                max_entries: 5,
                directories_only: true,
            },
            "fs_list",
        ),
        (Request::FsStat { path: "/p".into() }, "fs_stat"),
        (
            Request::FsRead {
                path: "/p/a".into(),
                max_bytes: 10,
            },
            "fs_read",
        ),
        (
            Request::FsWrite {
                path: "/p/a".into(),
                data_base64: "aGk=".into(),
                expected_modified_ms: Some(42),
                create_dirs: true,
            },
            "fs_write",
        ),
        (
            Request::FsDelete {
                path: "/p/a".into(),
            },
            "fs_delete",
        ),
        (
            Request::AttachFile {
                upload_id: "u1".into(),
                name: "shot.png".into(),
                offset: 4,
                data_base64: "aGk=".into(),
                done: true,
            },
            "attach_file",
        ),
        (
            Request::SubscribeFs {
                root: "/p".into(),
                recursive: false,
            },
            "subscribe_fs",
        ),
        (
            Request::GitExec {
                cwd: "/p".into(),
                program: "gh".into(),
                args: vec!["pr".into(), "list".into()],
                stdin_base64: Some("eA==".into()),
                timeout_ms: 5,
            },
            "git_exec",
        ),
    ];
    for (request, tag) in requests {
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["type"], tag);
        let parsed: Request = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
    }
}

#[test]
fn given_fs_and_git_responses_should_round_trip_with_spec_shapes() {
    let responses = [
        (
            Response::FsListResult {
                path: "/p".into(),
                entries: vec![FsEntry {
                    name: "a".into(),
                    path: "/p/a".into(),
                    is_dir: false,
                    is_symlink: false,
                    size: 3,
                    modified_ms: 1_700_000_000_000,
                    ignored: true,
                }],
                truncated: false,
            },
            "fs_list_result",
        ),
        (
            Response::FsStatResult {
                path: "/p".into(),
                exists: true,
                is_dir: true,
                size: 0,
                modified_ms: 1,
                supports_exclusive_create: Some(true),
            },
            "fs_stat_result",
        ),
        (
            Response::FsReadResult {
                path: "/p/a".into(),
                data_base64: "aGk=".into(),
                size: 2,
                modified_ms: 1,
                truncated: false,
            },
            "fs_read_result",
        ),
        (
            Response::FsWriteResult {
                path: "/p/a".into(),
                size: 2,
                modified_ms: 1,
            },
            "fs_write_result",
        ),
        (Response::FsSubscribed, "fs_subscribed"),
        (
            Response::FsEvent {
                root: "/p".into(),
                paths: vec!["/p/a".into()],
            },
            "fs_event",
        ),
        (
            Response::AttachFileResult {
                received: 6,
                path: Some("/h/.pu/attachments/u1/shot.png".into()),
            },
            "attach_file_result",
        ),
        (
            Response::GitExecResult {
                exit_code: 0,
                stdout_base64: "b2s=".into(),
                stderr_base64: String::new(),
                truncated: false,
            },
            "git_exec_result",
        ),
    ];
    for (response, tag) in responses {
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["type"], tag);
        let parsed: Response = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
    }
    let entry = serde_json::to_value(FsEntry {
        name: "a".into(),
        path: "/p/a".into(),
        is_dir: false,
        is_symlink: true,
        size: 1,
        modified_ms: 2,
        ignored: false,
    })
    .unwrap();
    for key in [
        "name",
        "path",
        "is_dir",
        "is_symlink",
        "size",
        "modified_ms",
        "ignored",
    ] {
        assert!(entry.get(key).is_some(), "missing {key}");
    }
}

#[test]
fn given_browser_ops_should_parse_from_the_wire_and_round_trip() {
    let cases = [
        r#"{"type":"browser","project_root":"/p","op":{"action":"open"}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"list"}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"click","ref":"e3"}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"type","text":"hi"}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"history","direction":"back"}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"input","tab_id":"T","event":{"kind":"wheel","x":1,"y":2,"dx":0,"dy":-120}}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"input","event":{"kind":"text","text":"é"}}}"#,
        r#"{"type":"browser","project_root":"/p","op":{"action":"resize","width":10,"height":20}}"#,
        r#"{"type":"browser_attach","project_root":"/p"}"#,
    ];
    for json in cases {
        let request: Request = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        let again: Request =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&again).unwrap(),
            serde_json::to_value(&request).unwrap()
        );
    }
    let mut request: Request = serde_json::from_str(cases[2]).unwrap();
    assert_eq!(request.project_root_mut().map(|r| r.as_str()), Some("/p"));
    match serde_json::from_str::<Request>(cases[7]).unwrap() {
        Request::Browser {
            op: BrowserOp::Resize { scale, .. },
            ..
        } => assert_eq!(scale, 1.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_browser_ops_should_say_which_act_on_the_page_and_default_their_tab() {
    let click = BrowserOp::Click {
        tab_id: None,
        element: "e1".into(),
    };
    assert!(click.acts_on_page());
    assert!(!BrowserOp::Snapshot { tab_id: None }.acts_on_page());
    assert!(
        !BrowserOp::Control {
            tab_id: None,
            driver: BrowserDriver::Human
        }
        .acts_on_page()
    );
    let mut op = BrowserOp::Navigate {
        tab_id: None,
        url: "x".into(),
    };
    op.default_tab("T1");
    assert_eq!(op.tab_id(), Some("T1"));
    let mut named = BrowserOp::Navigate {
        tab_id: Some("T2".into()),
        url: "x".into(),
    };
    named.default_tab("T1");
    assert_eq!(named.tab_id(), Some("T2"));
    assert!(
        BrowserOp::FrameAck {
            tab_id: None,
            seq: 1
        }
        .is_quiet_on_stream()
    );
    assert!(
        !BrowserOp::Navigate {
            tab_id: None,
            url: "x".into()
        }
        .is_quiet_on_stream()
    );
}

#[test]
fn given_a_respond_with_no_decision_should_refuse_it_rather_than_dismiss_the_request() {
    // given
    let json = r#"{"type":"conversation_respond","agent_id":"ag-1","request_id":"r1"}"#;

    // when
    let parsed = serde_json::from_str::<Request>(json);

    // then
    assert!(parsed.is_err(), "{parsed:?}");
    let explicit =
        r#"{"type":"conversation_respond","agent_id":"ag-1","request_id":"r1","decision":{}}"#;
    assert!(serde_json::from_str::<Request>(explicit).is_ok());
}

#[test]
fn given_an_update_with_an_event_type_this_client_does_not_know_should_read_it_and_change_nothing()
{
    // given: a newer daemon on the same protocol sends an event added later
    let json = r#"{"type":"conversation_update","agent_id":"ag-1","revision":7,"event":{"type":"something_new","detail":1}}"#;

    // when
    let parsed = serde_json::from_str::<Response>(json);

    // then
    let Ok(Response::ConversationUpdate { event, .. }) = parsed else {
        panic!("{parsed:?}");
    };
    let mut conversation = crate::conversation::Conversation::new(
        "ag-1",
        crate::conversation::Thread {
            agent_version: Default::default(),
            driver: crate::conversation::DriverKind::Acp,
            native_session_id: None,
            model: None,
        },
        Default::default(),
    );
    let before = conversation.snapshot().clone();
    assert!(!conversation.apply(&event, 1));
    assert_eq!(conversation.snapshot(), &before);
}

#[test]
fn given_a_conversation_with_an_item_type_this_client_does_not_know_should_read_the_rest() {
    // given: a snapshot and an update from a newer daemon on the same protocol
    let snapshot = r#"{"type":"conversation","snapshot":{"schema_version":1,"agent_id":"ag-1","revision":2,
        "thread":{"driver":"acp"},"capabilities":{},"items":[
        {"id":"m1","status":"completed","type":"assistant_message","text":"hi"},
        {"id":"h1","status":"completed","type":"hologram","frames":3}],"requests":[]}}"#;
    let update = r#"{"type":"conversation_update","agent_id":"ag-1","revision":3,
        "event":{"type":"item","item":{"id":"h2","status":"running","type":"hologram"}}}"#;

    // when
    let snapshot = serde_json::from_str::<Response>(snapshot);
    let update = serde_json::from_str::<Response>(update);

    // then
    let Ok(Response::Conversation { snapshot, .. }) = snapshot else {
        panic!("{snapshot:?}");
    };
    assert!(
        matches!(&snapshot.items[0].body, crate::conversation::ItemBody::AssistantMessage { text } if text == "hi")
    );
    assert_eq!(
        snapshot.items[1].body,
        crate::conversation::ItemBody::Unknown
    );
    assert!(
        matches!(update, Ok(Response::ConversationUpdate { .. })),
        "{update:?}"
    );
}

#[test]
fn given_a_protocol_16_snapshot_should_decode_with_empty_session_queue_and_new_capabilities_off() {
    // given: what a protocol 16 daemon stored and sent
    let json = r#"{"type":"conversation","snapshot":{"schema_version":1,"agent_id":"ag-1","revision":4,
        "thread":{"driver":"claude"},
        "capabilities":{"streaming":true,"interrupt":true,"approvals":true,"questions":true,"resume":true},
        "turn":{"id":"t1","status":"completed","started_at_ms":1,"ended_at_ms":2},
        "items":[{"id":"e1","turn_id":"t1","status":"completed","type":"file_change",
                  "changes":[{"path":"/a","kind":"add","diff":"+x\n"}]}],
        "requests":[]}}"#;

    // when
    let parsed = serde_json::from_str::<Response>(json);

    // then
    let Ok(Response::Conversation { snapshot, .. }) = parsed else {
        panic!("{parsed:?}");
    };
    assert!(snapshot.session.is_empty());
    assert!(snapshot.queued.is_empty());
    let caps = snapshot.capabilities;
    assert!(caps.streaming && caps.resume);
    assert!(
        !(caps.set_model
            || caps.set_mode
            || caps.attachments
            || caps.steer
            || caps.compact
            || caps.cost)
    );
    let item = &snapshot.items[0];
    assert_eq!(
        (
            item.parent_item_id.as_ref(),
            item.started_at_ms,
            item.ended_at_ms
        ),
        (None, None, None)
    );
    let crate::conversation::ItemBody::FileChange { changes } = &item.body else {
        panic!("{item:?}");
    };
    assert!(changes[0].hunks.is_empty());
    assert_eq!(snapshot.turn.unwrap().usage, None);
}

#[test]
fn given_protocol_17_shapes_should_write_the_names_clients_read() {
    // given
    use crate::conversation::{
        CommandKind, Event, Item, ItemBody, ItemStatus, McpServerStatus, QueuedMessage,
        RateLimitStatus, SessionCommand, SessionInfoUpdate,
    };
    let mut item = Item::new(
        "s1:read",
        None,
        ItemStatus::Running,
        ItemBody::Subagent {
            title: "Explore".into(),
            agent: None,
            progress: None,
            duration_ms: None,
        },
    );
    item.parent_item_id = Some("s1".into());
    let session = Event::SessionInfo {
        session: Box::new(SessionInfoUpdate {
            commands: Some(vec![SessionCommand {
                name: "review".into(),
                description: String::new(),
                argument_hint: None,
                kind: CommandKind::Skill,
            }]),
            ..Default::default()
        }),
    };

    // when
    let written = [
        serde_json::to_value(Event::Item { item }).unwrap(),
        serde_json::to_value(session).unwrap(),
        serde_json::to_value(Event::Queued {
            message: QueuedMessage {
                sender: None,
                id: "q1".into(),
                text: "hi".into(),
                state: crate::conversation::QueueState::HandedOver,
            },
        })
        .unwrap(),
        serde_json::to_value(Event::Unqueued { id: "q1".into() }).unwrap(),
        serde_json::to_value(ItemBody::Compaction {
            summary: None,
            stats: None,
        })
        .unwrap(),
        serde_json::to_value(RateLimitStatus::Limited).unwrap(),
    ];

    // then
    assert_eq!(
        written[0],
        serde_json::json!({"type":"item","item":{"id":"s1:read","status":"running",
            "parent_item_id":"s1","type":"subagent","title":"Explore"}})
    );
    assert_eq!(
        written[1],
        serde_json::json!({"type":"session_info","session":{"commands":[{"name":"review","kind":"skill"}]}})
    );
    assert_eq!(
        written[2],
        serde_json::json!({"type":"queued","message":{"id":"q1","text":"hi","state":"handed_over"}})
    );
    assert_eq!(written[3], serde_json::json!({"type":"unqueued","id":"q1"}));
    assert_eq!(written[4], serde_json::json!({"type":"compaction"}));
    assert_eq!(written[5], "limited");
    let unknown: McpServerStatus = serde_json::from_str(r#""tunnelling""#).unwrap();
    assert_eq!(unknown, McpServerStatus::Other);
    let held: QueuedMessage = serde_json::from_str(r#"{"id":"q","text":"t"}"#).unwrap();
    assert_eq!(
        held.state,
        crate::conversation::QueueState::Held,
        "held unless the daemon says"
    );
}

// --- Clients that hard-code the version ---

/// The macOS app declares the protocol it speaks in Swift; it must be this one, or
/// the app treats a current daemon as incompatible (or an old one as current).
#[test]
fn given_macos_app_source_should_speak_this_protocol_version() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/purepoint-macos/purepoint-macos/Services/DaemonProtocol.swift");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    let declared: Vec<u32> = source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("static let version = "))
        .map(|value| value.trim().parse().expect("a number"))
        .collect();
    assert_eq!(declared, vec![PROTOCOL_VERSION], "in {}", path.display());
}

#[test]
fn given_a_text_only_send_should_read_with_no_attachments_or_mentions_and_write_none() {
    // given: a client from before attachments
    let json = r#"{"type":"conversation_send","agent_id":"ag-1","text":"hi"}"#;

    // when
    let parsed: Request = serde_json::from_str(json).unwrap();

    // then
    let Request::ConversationSend {
        attachments,
        mentions,
        ..
    } = &parsed
    else {
        panic!("{parsed:?}");
    };
    assert!(attachments.is_empty() && mentions.is_empty());
    assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
}

#[test]
fn given_each_conversation_control_should_round_trip_with_its_wire_name() {
    // given
    let cases = [
        (
            r#"{"type":"conversation_send","agent_id":"ag-1","text":"see","attachments":[{"path":"/u/a.png","mime":"image/png"}],"mentions":[{"path":"src/lib.rs"}]}"#,
            "conversation_send",
        ),
        (
            r#"{"type":"conversation_set_model","agent_id":"ag-1","model":"opus"}"#,
            "conversation_set_model",
        ),
        (
            r#"{"type":"conversation_set_mode","agent_id":"ag-1","mode":"acceptEdits"}"#,
            "conversation_set_mode",
        ),
        (
            r#"{"type":"conversation_set_effort","agent_id":"ag-1","effort":"high"}"#,
            "conversation_set_effort",
        ),
        (
            r#"{"type":"conversation_set_setting","agent_id":"ag-1","setting_id":"fast_mode","value":"true"}"#,
            "conversation_set_setting",
        ),
        (
            r#"{"type":"conversation_action","agent_id":"ag-1","action":{"type":"fork","at_item_id":"u1"}}"#,
            "conversation_action",
        ),
        (
            r#"{"type":"conversation_action","agent_id":"ag-1","action":{"type":"review","target":{"type":"base_branch","branch":"main"}}}"#,
            "conversation_action",
        ),
        (
            r#"{"type":"conversation_steer","agent_id":"ag-1","queued_id":"user-1"}"#,
            "conversation_steer",
        ),
        (
            r#"{"type":"conversation_steer_tracked","agent_id":"ag-1","queued_id":"user-1","expected_turn_id":"active"}"#,
            "conversation_steer_tracked",
        ),
        (
            r#"{"type":"conversation_submit_steered","agent_id":"ag-1","request_id":"req","text":"hi","expected_turn_id":"active"}"#,
            "conversation_submit_steered",
        ),
        (
            r#"{"type":"conversation_submit","agent_id":"ag-1","request_id":"req","text":"hi"}"#,
            "legacy conversation_submit",
        ),
        (
            r#"{"type":"conversation_unqueue","agent_id":"ag-1","queued_id":"user-1"}"#,
            "conversation_unqueue",
        ),
        (
            r#"{"type":"conversation_compact","agent_id":"ag-1"}"#,
            "conversation_compact",
        ),
        (
            r#"{"type":"conversation_retry","agent_id":"ag-1"}"#,
            "conversation_retry",
        ),
    ];

    for (json, name) in cases {
        // when
        let parsed: Request = serde_json::from_str(json).unwrap_or_else(|e| panic!("{name}: {e}"));

        // then
        assert_eq!(serde_json::to_string(&parsed).unwrap(), json, "{name}");
    }
}

#[test]
fn given_a_conversation_attachment_preview_should_round_trip_chunk_requests_and_replies() {
    let request = r#"{"type":"conversation_attachment_read","agent_id":"ag-a","item_id":"user-a","attachment_index":2,"offset":65536}"#;
    let response = r#"{"type":"conversation_attachment_data","data_base64":"YQ==","done":true}"#;
    let request: Request = serde_json::from_str(request).unwrap();
    let response: Response = serde_json::from_str(response).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap()["offset"], 65536);
    assert_eq!(
        serde_json::to_value(response).unwrap()["data_base64"],
        "YQ=="
    );
}

#[test]
fn given_an_action_result_should_round_trip_as_a_response() {
    let json = r#"{"type":"conversation_action_result","agent_id":"ag-1","result":{"type":"sessions","sessions":[{"id":"s1","cwd":"/work","label":"Fix the parser","updated_at_ms":1796618781159,"created_at_ms":1796618000000},{"id":"s2","cwd":"/work","label":"Older"}]}}"#;
    let response: Response = serde_json::from_str(json).unwrap();
    assert!(matches!(
        response,
        Response::ConversationActionResult { .. }
    ));
    assert_eq!(serde_json::to_string(&response).unwrap(), json);
}

#[test]
fn given_an_action_this_daemon_does_not_know_should_still_read_the_request() {
    let json = r#"{"type":"conversation_action","agent_id":"ag-1","action":{"type":"teleport","to":"mars"}}"#;
    let request: Request = serde_json::from_str(json).unwrap();
    assert!(matches!(
        request,
        Request::ConversationAction {
            action: crate::conversation::ConversationAction::Unknown,
            ..
        }
    ));
}

#[test]
fn given_review_sources_should_round_trip_the_request_and_reply() {
    let request = r#"{"type":"conversation_review_sources","agent_id":"ag-1"}"#;
    assert!(matches!(
        serde_json::from_str::<Request>(request).unwrap(),
        Request::ConversationReviewSources { ref agent_id } if agent_id == "ag-1"
    ));
    let reply = r#"{"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":2,"added":10,"removed":3},"base_branch":"main","branches":["main","pu/other"],"commits":[{"sha":"fb71e83d218b0a365c059d9f7c0daa7dba2c685c","title":"Change add","author":"Ada","at_ms":1796615396000}]}}"#;
    let response: Response = serde_json::from_str(reply).unwrap();
    assert_eq!(serde_json::to_string(&response).unwrap(), reply);
    // No recorded base: the field is left out.
    let bare = r#"{"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":0,"added":0,"removed":0},"branches":[],"commits":[]}}"#;
    let response: Response = serde_json::from_str(bare).unwrap();
    assert_eq!(serde_json::to_string(&response).unwrap(), bare);
}

// Protocol 24: project placement (plan §9 C4 to C6).

fn round_trip_request(json: &str) -> Request {
    let parsed: Request = serde_json::from_str(json).unwrap();
    let again: Request = serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&parsed).unwrap(),
        serde_json::to_value(&again).unwrap()
    );
    parsed
}

fn round_trip_response(json: &str) -> Response {
    let parsed: Response = serde_json::from_str(json).unwrap();
    let again: Response = serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&parsed).unwrap(),
        serde_json::to_value(&again).unwrap()
    );
    parsed
}

#[test]
fn given_a_publish_project_request_should_default_the_remote_name_and_push() {
    let req = round_trip_request(
        r#"{"type":"publish_project","project_root":"/p","remote_url":"git@github.com:o/r.git"}"#,
    );
    let Request::PublishProject {
        project_root,
        remote_url,
        remote_name,
        push,
    } = req
    else {
        panic!("{req:?}")
    };
    assert_eq!(project_root, "/p");
    assert_eq!(remote_url, "git@github.com:o/r.git");
    assert_eq!(remote_name, None);
    assert!(!push);

    let full = round_trip_request(
        r#"{"type":"publish_project","project_root":"/p","remote_url":"u","remote_name":"up","push":true}"#,
    );
    assert!(matches!(
        full,
        Request::PublishProject { remote_name: Some(ref n), push: true, .. } if n == "up"
    ));
}

#[test]
fn given_a_publish_project_request_should_be_project_scoped() {
    let mut req =
        round_trip_request(r#"{"type":"publish_project","project_root":"/p","remote_url":"u"}"#);
    assert_eq!(req.project_root_mut().map(|r| r.as_str()), Some("/p"));
}

#[test]
fn given_clone_requests_should_round_trip() {
    assert!(matches!(
        round_trip_request(r#"{"type":"suggest_clone_dir","remote_url":"https://h/o/r.git"}"#),
        Request::SuggestCloneDir { ref remote_url } if remote_url == "https://h/o/r.git"
    ));
    let clone = round_trip_request(
        r#"{"type":"clone_project","request_id":"c1","remote_url":"u","dest_dir":"/d/r"}"#,
    );
    assert!(matches!(
        clone,
        Request::CloneProject { ref request_id, ref dest_dir, .. }
            if request_id == "c1" && dest_dir == "/d/r"
    ));
    assert!(matches!(
        round_trip_request(r#"{"type":"cancel_clone","request_id":"c1"}"#),
        Request::CancelClone { ref request_id } if request_id == "c1"
    ));
}

#[test]
fn given_placement_responses_should_round_trip() {
    let published = round_trip_response(
        r#"{"type":"publish_project_result","project_root":"/p","identity":{"project_id":"p-abc","remote_key":"github.com/o/r","remote_url":"https://github.com/o/r.git"},"pushed_branch":"main"}"#,
    );
    let Response::PublishProjectResult {
        identity,
        pushed_branch,
        ..
    } = published
    else {
        panic!("{published:?}")
    };
    assert_eq!(identity.project_id.as_deref(), Some("p-abc"));
    assert_eq!(pushed_branch.as_deref(), Some("main"));

    assert!(matches!(
        round_trip_response(r#"{"type":"suggested_clone_dir","path":"/home/u/r"}"#),
        Response::SuggestedCloneDir { ref path } if path == "/home/u/r"
    ));
    assert!(matches!(
        round_trip_response(r#"{"type":"clone_project_result","request_id":"c1","project_root":"/d/r","identity":{"project_id":"p-abc"}}"#),
        Response::CloneProjectResult { ref request_id, .. } if request_id == "c1"
    ));
    assert!(matches!(
        round_trip_response(r#"{"type":"worktree_fetch_failed","project_root":"/p","base":"main","reason":"network","local_tip":"abc123"}"#),
        Response::WorktreeFetchFailed { local_tip: Some(ref tip), .. } if tip == "abc123"
    ));
    assert!(matches!(
        round_trip_response(
            r#"{"type":"worktree_fetch_failed","project_root":"/p","base":"main","reason":"network"}"#
        ),
        Response::WorktreeFetchFailed {
            local_tip: None,
            ..
        }
    ));
}

#[test]
fn given_clone_progress_should_carry_each_phase_by_its_wire_name() {
    for (phase, name) in [
        (ClonePhase::Connecting, "connecting"),
        (ClonePhase::Receiving, "receiving"),
        (ClonePhase::Resolving, "resolving"),
        (ClonePhase::Checkout, "checkout"),
    ] {
        assert_eq!(phase.as_str(), name);
        let json = format!(
            r#"{{"type":"clone_progress","request_id":"c1","phase":"{name}","percent":40}}"#
        );
        assert!(matches!(
            round_trip_response(&json),
            Response::CloneProgress { phase: p, percent: Some(40), .. } if p == phase
        ));
    }
    assert!(matches!(
        round_trip_response(r#"{"type":"clone_progress","request_id":"c1","phase":"connecting"}"#),
        Response::CloneProgress { percent: None, .. }
    ));
}

#[test]
fn given_fetch_flags_should_default_off_and_stay_off_the_wire_when_off() {
    // An older client's requests parse with both flags off, and a request
    // with them off serializes exactly as it did before protocol 24.
    for json in [
        r#"{"type":"create_worktree","project_root":"/p"}"#,
        r#"{"type":"spawn","project_root":"/p","prompt":"x"}"#,
    ] {
        let req = round_trip_request(json);
        let value = serde_json::to_value(&req).unwrap();
        assert!(value.get("fetch_base").is_none(), "{value}");
        assert!(value.get("allow_local_base").is_none(), "{value}");
    }
    let create = round_trip_request(
        r#"{"type":"create_worktree","project_root":"/p","base":"main","fetch_base":true,"allow_local_base":true}"#,
    );
    assert!(matches!(
        create,
        Request::CreateWorktree {
            fetch_base: true,
            allow_local_base: true,
            ..
        }
    ));
    let spawn = round_trip_request(
        r#"{"type":"spawn","project_root":"/p","prompt":"x","fetch_base":true}"#,
    );
    assert!(matches!(
        spawn,
        Request::Spawn {
            fetch_base: true,
            allow_local_base: false,
            ..
        }
    ));
}

#[test]
fn given_health_report_machine_identity_should_be_additive_on_the_wire() {
    // An older daemon's reply, without the C9 fields, still parses.
    let old = r#"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":23,"projects":[],"agent_count":0}"#;
    match serde_json::from_str::<Response>(old).unwrap() {
        Response::HealthReport {
            machine_id,
            machine_identity_error,
            ..
        } => assert_eq!((machine_id, machine_identity_error), (None, None)),
        other => panic!("expected HealthReport, got {other:?}"),
    }
    // Absent fields are skipped, so older clients see the same reply.
    let none = Response::HealthReport {
        home_scope: None,
        daemon_version: None,
        pid: 1,
        uptime_seconds: 2,
        protocol_version: PROTOCOL_VERSION,
        projects: vec![],
        agent_count: 0,
        machine_id: None,
        machine_identity_error: None,
    };
    let json = serde_json::to_value(&none).unwrap();
    assert!(json.get("machine_id").is_none() && json.get("machine_identity_error").is_none());
    let some = Response::HealthReport {
        home_scope: None,
        daemon_version: None,
        pid: 1,
        uptime_seconds: 2,
        protocol_version: PROTOCOL_VERSION,
        projects: vec![],
        agent_count: 0,
        machine_id: Some("m-cvmlefwxx7jt253v".into()),
        machine_identity_error: None,
    };
    assert_eq!(
        serde_json::to_value(&some).unwrap()["machine_id"],
        "m-cvmlefwxx7jt253v"
    );
}

/// C29: `AgentResolved.mode` is optional; an older daemon's answer has none.
#[test]
fn given_agent_resolved_should_carry_mode_and_read_its_absence_as_none() {
    let resolved = Response::AgentResolved {
        agent_id: "ag-x".into(),
        project_root: Some("/p".into()),
        worktree_id: None,
        mode: Some(crate::types::AgentMode::Terminal),
    };
    let json = serde_json::to_string(&resolved).unwrap();
    assert!(json.contains("\"mode\":\"terminal\""), "{json}");
    let back = serde_json::from_str::<Response>(&json).unwrap();
    assert!(
        matches!(
            back,
            Response::AgentResolved {
                mode: Some(crate::types::AgentMode::Terminal),
                ..
            }
        ),
        "{back:?}"
    );
    let old: Response = serde_json::from_str(
        r#"{"type":"agent_resolved","agent_id":"ag-x","project_root":null,"worktree_id":null}"#,
    )
    .unwrap();
    assert!(matches!(old, Response::AgentResolved { mode: None, .. }));
}

/// C45 (ruling 3): `check_grant` asks for any project with `any_project`,
/// which an older client leaves out (false) and a false one doesn't send.
#[test]
fn given_check_grant_should_carry_any_project_only_when_asked() {
    let any: Request =
        serde_json::from_str(r#"{"type":"check_grant","op":"attach","any_project":true}"#).unwrap();
    assert!(matches!(
        &any,
        Request::CheckGrant { op, project_id: None, any_project: true } if op == "attach"
    ));
    let older: Request = serde_json::from_str(r#"{"type":"check_grant","op":"attach"}"#).unwrap();
    assert!(matches!(
        older,
        Request::CheckGrant {
            any_project: false,
            ..
        }
    ));
    assert_eq!(
        serde_json::to_string(&older).unwrap(),
        r#"{"type":"check_grant","op":"attach","project_id":null}"#
    );
    assert_eq!(
        serde_json::to_value(&any).unwrap()["any_project"],
        serde_json::json!(true)
    );
}

/// Ruling 33's wire: `device_sessions` frames carry the whole list, each
/// row says whether it came through the hub, and a snapshot always carries
/// `pending`, `device_sessions` and `project_settings`: one without any of
/// them is no frame.
#[test]
fn given_device_sessions_frames_should_have_ruling_33s_wire() {
    let row = |via_hub: bool| MeshDeviceSession {
        session: "0123456789abcdef0123456789abcdef".into(),
        member_id: "d-abcdefghijklmnop".into(),
        since: 1_797_000_000,
        address: "127.0.0.1:50000".into(),
        via_hub,
    };
    let frame = MeshFrame::DeviceSessions {
        sessions: vec![row(false), row(true)],
    };
    assert_eq!(
        serde_json::to_value(&frame).unwrap(),
        serde_json::json!({"type": "device_sessions", "sessions": [
            {"session": "0123456789abcdef0123456789abcdef", "member_id": "d-abcdefghijklmnop",
             "since": 1_797_000_000, "address": "127.0.0.1:50000", "via_hub": false},
            {"session": "0123456789abcdef0123456789abcdef", "member_id": "d-abcdefghijklmnop",
             "since": 1_797_000_000, "address": "127.0.0.1:50000", "via_hub": true},
        ]})
    );
    let whole = r#"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"project_settings":{"version":0},"admins":[],"founding":false,"root_key":false,"added_admins":false}"#;
    assert_eq!(
        serde_json::from_str::<MeshFrame>(whole).unwrap(),
        MeshFrame::Snapshot {
            members: vec![],
            pending: vec![],
            device_sessions: vec![],
            project_settings: Default::default(),
            joining: None,
            admins: Default::default(),
        }
    );
    // Plan A24: the frame carries the snapshot's four fields.
    assert_eq!(
        serde_json::to_value(MeshFrame::Admins(Default::default())).unwrap(),
        serde_json::json!({"type": "admins", "admins": [], "founding": false, "root_key": false, "added_admins": false})
    );
    for field in ["pending", "device_sessions", "project_settings", "admins"] {
        let mut without: serde_json::Value = serde_json::from_str(whole).unwrap();
        without.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<MeshFrame>(without).is_err(),
            "a snapshot without {field}"
        );
    }
    let snapshot = MeshFrame::Snapshot {
        members: vec![],
        pending: vec![],
        device_sessions: vec![row(false)],
        project_settings: Default::default(),
        joining: None,
        admins: Default::default(),
    };
    assert_eq!(
        serde_json::to_value(&snapshot).unwrap()["device_sessions"][0]["member_id"],
        "d-abcdefghijklmnop"
    );
}

// --- Machine stats (MESH-LOAD.1, .3) ---

fn machine_stats_sample(on_battery: Option<bool>) -> MachineStats {
    MachineStats {
        cpu_count: 10,
        load_1m: 2.5,
        mem_total_bytes: 32 << 30,
        mem_used_bytes: 20 << 30,
        disk_free_bytes: 212_000_000_000,
        disk_total_bytes: 994_662_584_320,
        agents_running: 3,
        agents_resumable: Some(2),
        agents_ending: Some(1),
        heavy_builds_running: 1,
        on_battery,
        agent_clis: vec![
            AgentCli {
                name: "claude".into(),
                installed: true,
            },
            AgentCli {
                name: "codex".into(),
                installed: false,
            },
        ],
        os: Some("macos".into()),
        sampled_at: "2026-12-21T12:00:00Z".parse().unwrap(),
    }
}

#[test]
fn given_machine_stats_requests_should_round_trip_by_their_wire_tags() {
    for (request, tag) in [
        (Request::MachineStats, "machine_stats"),
        (Request::SubscribeMachineStats, "subscribe_machine_stats"),
    ] {
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value, serde_json::json!({ "type": tag }));
        let parsed: Request = serde_json::from_value(value).unwrap();
        assert_eq!(
            std::mem::discriminant(&parsed),
            std::mem::discriminant(&request)
        );
    }
}

#[test]
fn given_machine_stats_response_should_round_trip_with_flat_fields() {
    for on_battery in [None, Some(true), Some(false)] {
        let response = Response::MachineStats(machine_stats_sample(on_battery));
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["type"], "machine_stats");
        assert_eq!(value["cpu_count"], 10);
        assert_eq!(value["agent_clis"][0]["name"], "claude");
        assert_eq!(value["sampled_at"], "2026-12-21T12:00:00Z");
        // No battery is no field, not `null`.
        assert_eq!(value.get("on_battery").is_some(), on_battery.is_some());
        let parsed: Response = serde_json::from_value(value).unwrap();
        match parsed {
            Response::MachineStats(stats) => {
                assert_eq!(stats, machine_stats_sample(on_battery));
            }
            other => panic!("expected MachineStats, got {other:?}"),
        }
    }
}

/// V8: what a machine's join is on the wire, and that an invite says what
/// it is for.
#[test]
fn given_a_join_with_a_code_should_have_v8s_wire() {
    use crate::mesh::root::MemberKind;
    assert_eq!(
        serde_json::to_value(Request::MeshInvite {
            r#for: MemberKind::Computer
        })
        .unwrap(),
        serde_json::json!({"type": "mesh_invite", "for": "computer"})
    );
    assert!(
        serde_json::from_value::<Request>(serde_json::json!({"type": "mesh_invite"})).is_err(),
        "never a guess"
    );
    let joining = MeshJoining {
        member_id: "m-abcdefghijklmnop".into(),
        fingerprint: "m-abcdef".into(),
        via: "m-holder".into(),
        state: JoiningState::Refused,
        reason: Some("JOIN_REFUSED".into()),
        message: Some("an admin refused this machine".into()),
        expires_at: 7,
    };
    let wire = serde_json::json!({
        "member_id": "m-abcdefghijklmnop", "fingerprint": "m-abcdef", "via": "m-holder",
        "state": "refused", "reason": "JOIN_REFUSED",
        "message": "an admin refused this machine", "expires_at": 7});
    assert_eq!(
        serde_json::to_value(MeshFrame::Joining {
            joining: Some(Box::new(joining.clone()))
        })
        .unwrap(),
        serde_json::json!({"type": "joining", "joining": wire})
    );
    assert_eq!(
        serde_json::from_value::<MeshJoining>(wire).unwrap(),
        joining
    );
}

// --- Simulators (SIM) ---

#[test]
fn given_every_sim_op_should_round_trip_and_default_its_simulator() {
    let ops = [
        r#"{"action":"list"}"#,
        r#"{"action":"open"}"#,
        r#"{"action":"open","sim":"iPhone 17","platform":"ios","wait":false}"#,
        r#"{"action":"close"}"#,
        r#"{"action":"shutdown"}"#,
        r#"{"action":"snapshot"}"#,
        r#"{"action":"tap","target":{"by":"ref","ref":"e3"}}"#,
        r#"{"action":"tap","target":{"by":"label","label":"General"},"hold_ms":800}"#,
        r#"{"action":"tap","target":{"by":"point","x":1,"y":2.5}}"#,
        r#"{"action":"type","text":"hi","submit":true}"#,
        r#"{"action":"type","target":{"by":"ref","ref":"e5"},"text":"hi"}"#,
        r#"{"action":"swipe","from":{"x":1,"y":2},"to":{"x":3,"y":4}}"#,
        r#"{"action":"scroll","direction":"down"}"#,
        r#"{"action":"press","key":"Enter"}"#,
        r#"{"action":"button","button":"back"}"#,
        r#"{"action":"rotate","orientation":"landscape_left"}"#,
        r#"{"action":"rotate","left":true}"#,
        r#"{"action":"appearance","appearance":"dark"}"#,
        r#"{"action":"screenshot"}"#,
        r#"{"action":"record","on":true,"path":"/tmp/a.mp4"}"#,
        r#"{"action":"install","path":"/b/App.app"}"#,
        r#"{"action":"apps"}"#,
        r#"{"action":"launch","app_id":"com.example"}"#,
        r#"{"action":"terminate","app_id":"com.example"}"#,
        r#"{"action":"open_url","url":"myapp://x"}"#,
        r#"{"action":"logs"}"#,
        r#"{"action":"wait","text":"Done"}"#,
        r#"{"action":"wait","text":"Loading","gone":true}"#,
        r#"{"action":"button","button":"volume_up"}"#,
        r#"{"action":"button","button":"volume_down"}"#,
        r#"{"action":"button","button":"shake"}"#,
        r#"{"action":"pick","x":0.5,"y":0.25}"#,
        r#"{"action":"location"}"#,
        r#"{"action":"location","at":{"latitude":-33.86,"longitude":151.2}}"#,
        r#"{"action":"text_size","size":"small"}"#,
        r#"{"action":"text_size","size":"default"}"#,
        r#"{"action":"text_size","size":"large"}"#,
        r#"{"action":"text_size","size":"extra_large"}"#,
        r#"{"action":"text_size","size":"accessibility"}"#,
        r#"{"action":"permission","app":"com.example","permission":"camera","decision":"grant"}"#,
        r#"{"action":"permission","app":"com.example","permission":"microphone","decision":"revoke"}"#,
        r#"{"action":"permission","app":"com.example","permission":"photos","decision":"reset"}"#,
        r#"{"action":"permission","app":"com.example","permission":"contacts","decision":"grant"}"#,
        r#"{"action":"permission","app":"com.example","permission":"calendar","decision":"grant"}"#,
        r#"{"action":"permission","app":"com.example","permission":"location","decision":"grant"}"#,
        r#"{"action":"permission","app":"com.example","permission":"notifications","decision":"grant"}"#,
        r#"{"action":"push","app":"com.example","payload":"{\"aps\":{\"alert\":\"hi\"}}"}"#,
        r#"{"action":"control","driver":"human"}"#,
        r#"{"action":"input","event":{"kind":"touch","phase":"end","x":0.1,"y":0.2}}"#,
        r#"{"action":"input","event":{"kind":"text","text":"é"}}"#,
        r#"{"action":"input","event":{"kind":"button","button":"home"}}"#,
        r#"{"action":"resize","width":600,"height":1300}"#,
        r#"{"action":"frame_ack","seq":9}"#,
    ];
    for json in ops {
        let mut op: SimOp = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        assert_eq!(round_trip(&op), op, "{json}");
        assert_eq!(op.sim_id(), None, "{json}");
        op.default_sim("S1");
        let names_one = !matches!(op, SimOp::List | SimOp::Open { .. });
        assert_eq!(op.sim_id(), names_one.then_some("S1"), "{json}");
        op.default_sim("S2");
        assert_ne!(op.sim_id(), Some("S2"), "{json}");
    }
}

#[test]
fn given_a_rotate_should_say_left_only_when_it_is() {
    let rotate = |json| serde_json::from_str::<SimOp>(json).unwrap();
    let left = |op: &SimOp| serde_json::to_value(op).unwrap().get("left").cloned();
    let right = rotate(r#"{"action":"rotate"}"#);
    assert!(matches!(right, SimOp::Rotate { left: false, .. }));
    assert_eq!(left(&right), None);
    let turned = rotate(r#"{"action":"rotate","left":true}"#);
    assert_eq!(left(&turned), Some(true.into()));
}

#[test]
fn given_a_sim_request_should_carry_its_project_and_caller() {
    let json = r#"{"type":"sim","project_root":"/p","caller":"ag-a","op":{"action":"open"}}"#;
    let mut request: Request = serde_json::from_str(json).unwrap();
    assert_eq!(request.project_root_mut().map(|r| r.as_str()), Some("/p"));
    assert!(matches!(
        &request,
        Request::Sim { caller: Some(caller), op: SimOp::Open { sim: None, platform: None, wait: true }, .. }
            if caller == "ag-a"
    ));
    let attach = r#"{"type":"sim_attach","project_root":"/p","sim_id":"S1"}"#;
    let request: Request = serde_json::from_str(attach).unwrap();
    assert_eq!(request.project_root(), Some("/p"));
    assert_eq!(serde_json::to_string(&request).unwrap(), attach);
}

#[test]
fn given_sim_ops_should_say_which_act_and_which_need_a_stream() {
    let op = |json: &str| serde_json::from_str::<SimOp>(json).unwrap();
    for json in [
        r#"{"action":"tap","target":{"by":"ref","ref":"e1"}}"#,
        r#"{"action":"shutdown"}"#,
        r#"{"action":"install","path":"a.app"}"#,
        r#"{"action":"rotate"}"#,
        r#"{"action":"location"}"#,
        r#"{"action":"text_size","size":"large"}"#,
        r#"{"action":"permission","app":"a.b","permission":"camera","decision":"grant"}"#,
        r#"{"action":"push","app":"a.b","payload":"{}"}"#,
    ] {
        assert!(op(json).acts(), "{json}");
        assert!(!op(json).is_stream_only(), "{json}");
    }
    for json in [
        r#"{"action":"snapshot"}"#,
        r#"{"action":"screenshot"}"#,
        r#"{"action":"pick","x":0.5,"y":0.5}"#,
        r#"{"action":"wait","text":"Loading","gone":true}"#,
        r#"{"action":"logs"}"#,
        r#"{"action":"control","driver":"agent"}"#,
    ] {
        assert!(!op(json).acts(), "{json}");
    }
    assert!(op(r#"{"action":"frame_ack","seq":1}"#).is_stream_only());
}

#[test]
fn given_a_minimal_sim_info_should_read_what_is_left_out() {
    let json = r#"{"sim_id":"S1","name":"Pixel 9","platform":"android","os_version":"16","power":"off","driver":"agent"}"#;
    let info: SimInfo = serde_json::from_str(json).unwrap();
    assert_eq!(info.kind, SimKind::Simulator);
    assert!(!info.made_by_purepoint && info.claim.is_none() && info.buttons.is_empty());
    assert_eq!(round_trip(&info), info);
}

#[test]
fn given_sim_responses_should_use_their_wire_names() {
    let frame = Response::SimFrame {
        sim_id: "S1".into(),
        seq: 3,
        data: "/9j/".into(),
        width: 552,
        height: 1200,
        rotation: 90,
    };
    assert_eq!(
        serde_json::to_string(&frame).unwrap(),
        r#"{"type":"sim_frame","sim_id":"S1","seq":3,"data":"/9j/","width":552,"height":1200,"rotation":90}"#
    );
    let mut element = SimElement {
        kind: "button".into(),
        label: Some("Sign In".into()),
        value: None,
        identifier: Some("sign-in".into()),
        enabled: true,
        x: 0.25,
        y: 0.5,
        width: 0.5,
        height: 0.125,
    };
    let picked = |element: &SimElement| {
        let picked = Response::SimPicked {
            element: element.clone(),
            path: "/s/a.png".into(),
        };
        serde_json::to_string(&picked).unwrap()
    };
    assert_eq!(
        picked(&element),
        r#"{"type":"sim_picked","element":{"kind":"button","label":"Sign In","identifier":"sign-in","enabled":true,"x":0.25,"y":0.5,"width":0.5,"height":0.125},"path":"/s/a.png"}"#
    );
    (element.label, element.identifier) = (None, None);
    assert_eq!(
        picked(&element),
        r#"{"type":"sim_picked","element":{"kind":"button","enabled":true,"x":0.25,"y":0.5,"width":0.5,"height":0.125},"path":"/s/a.png"}"#
    );
    assert_eq!(round_trip(&element), element);
    let closed = Response::SimClosed {
        sim_id: "S1".into(),
        reason: SimClosedReason::InUse,
        message: "m".into(),
    };
    assert_eq!(
        serde_json::to_string(&closed).unwrap(),
        r#"{"type":"sim_closed","sim_id":"S1","reason":"in_use","message":"m"}"#
    );
    assert_eq!(
        serde_json::to_string(&TabContent::Simulator).unwrap(),
        r#""simulator""#
    );
}

/// The apps decode the same file (docs/reference/fixtures/machine-update).
#[test]
fn given_the_machine_update_fixture_should_be_exactly_what_the_daemon_reads_and_writes() {
    fn same<T: serde::Serialize + serde::de::DeserializeOwned>(cases: &serde_json::Value) {
        for case in cases.as_array().unwrap() {
            let message = &case["message"];
            let parsed: T = serde_json::from_value(message.clone())
                .unwrap_or_else(|e| panic!("{}: {e}", case["name"]));
            assert_eq!(&serde_json::to_value(&parsed).unwrap(), message);
        }
    }
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../docs/reference/fixtures/machine-update/updates.json"
    ))
    .unwrap();
    same::<Request>(&fixture["requests"]);
    same::<Response>(&fixture["responses"]);
}
