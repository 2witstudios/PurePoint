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
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({"type": "projects_changed", "projects": ["/a"]})
    );
    let req: Request = serde_json::from_str(r#"{"type":"subscribe_projects"}"#).unwrap();
    assert!(matches!(req, Request::SubscribeProjects));
}

#[test]
fn given_spawn_request_should_default_agent_to_claude() {
    let json = r#"{"type":"spawn","project_root":"/test","prompt":"fix bug"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::Spawn {
            agent, name, root, ..
        } => {
            assert_eq!(agent, "claude");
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
        no_trigger: false,
        trigger: None,
        placement: None,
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
        no_trigger: false,
        trigger: None,
        placement: None,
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
        no_trigger: false,
        trigger: None,
        placement: None,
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
        no_trigger: false,
        trigger: None,
        placement: None,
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
        pid: 1234,
        uptime_seconds: 3600,
        protocol_version: PROTOCOL_VERSION,
        projects: vec!["/test".into()],
        agent_count: 5,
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
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::Error { code, message } => {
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
    assert_eq!(PROTOCOL_VERSION, 19);
}

// --- GridCommand round-trips ---

#[test]
fn given_grid_split_command_should_round_trip() {
    let cmd = GridCommand::Split {
        workspace_id: None,
        leaf_id: Some(2),
        axis: "v".into(),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    match parsed {
        GridCommand::Split { leaf_id, axis, .. } => {
            assert_eq!(leaf_id, Some(2));
            assert_eq!(axis, "v");
        }
        _ => panic!("expected Split"),
    }
}

#[test]
fn given_grid_close_command_should_round_trip() {
    let cmd = GridCommand::Close {
        workspace_id: None,
        leaf_id: None,
    };
    let json = serde_json::to_string(&cmd).unwrap();
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, GridCommand::Close { leaf_id: None, .. }));
}

#[test]
fn given_grid_focus_command_should_round_trip() {
    let cmd = GridCommand::Focus {
        workspace_id: None,
        leaf_id: None,
        direction: Some("right".into()),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    match parsed {
        GridCommand::Focus {
            leaf_id, direction, ..
        } => {
            assert!(leaf_id.is_none());
            assert_eq!(direction.unwrap(), "right");
        }
        _ => panic!("expected Focus"),
    }
}

#[test]
fn given_grid_set_agent_command_should_round_trip() {
    let cmd = GridCommand::SetAgent {
        workspace_id: None,
        leaf_id: Some(3),
        agent_id: "ag-abc".into(),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    match parsed {
        GridCommand::SetAgent {
            leaf_id, agent_id, ..
        } => {
            assert_eq!(leaf_id, Some(3));
            assert_eq!(agent_id, "ag-abc");
        }
        _ => panic!("expected SetAgent"),
    }
}

#[test]
fn given_grid_set_agent_without_leaf_should_target_focused_pane() {
    // given
    let cmd = GridCommand::SetAgent {
        workspace_id: None,
        leaf_id: None,
        agent_id: "ag-abc".into(),
    };

    // when
    let json = serde_json::to_string(&cmd).unwrap();
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();

    // then
    assert_eq!(json, r#"{"action":"set_agent","agent_id":"ag-abc"}"#);
    match parsed {
        GridCommand::SetAgent {
            leaf_id, agent_id, ..
        } => {
            assert_eq!(leaf_id, None);
            assert_eq!(agent_id, "ag-abc");
        }
        _ => panic!("expected SetAgent"),
    }
}

#[test]
fn given_legacy_set_agent_payload_with_leaf_should_still_parse() {
    let json = r#"{"action":"set_agent","leaf_id":2,"agent_id":"x"}"#;
    let parsed: GridCommand = serde_json::from_str(json).unwrap();
    match parsed {
        GridCommand::SetAgent {
            leaf_id, agent_id, ..
        } => {
            assert_eq!(leaf_id, Some(2));
            assert_eq!(agent_id, "x");
        }
        _ => panic!("expected SetAgent"),
    }
}

#[test]
fn given_grid_new_tab_command_should_round_trip() {
    let cmd = GridCommand::NewTab {
        workspace_id: None,
        leaf_id: Some(1),
        agent_id: Some("ag-a".into()),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(
        json,
        r#"{"action":"new_tab","leaf_id":1,"agent_id":"ag-a"}"#
    );
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    match parsed {
        GridCommand::NewTab {
            leaf_id, agent_id, ..
        } => {
            assert_eq!(leaf_id, Some(1));
            assert_eq!(agent_id.as_deref(), Some("ag-a"));
        }
        _ => panic!("expected NewTab"),
    }
}

#[test]
fn given_bare_new_tab_payload_should_open_empty_tab_in_focused_pane() {
    let parsed: GridCommand = serde_json::from_str(r#"{"action":"new_tab"}"#).unwrap();
    assert!(matches!(
        parsed,
        GridCommand::NewTab {
            leaf_id: None,
            agent_id: None,
            ..
        }
    ));
    assert_eq!(
        serde_json::to_string(&parsed).unwrap(),
        r#"{"action":"new_tab"}"#
    );
}

#[test]
fn given_grid_select_tab_by_index_should_round_trip() {
    let cmd = GridCommand::SelectTab {
        workspace_id: None,
        leaf_id: Some(2),
        index: Some(3),
        direction: None,
    };
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(json, r#"{"action":"select_tab","leaf_id":2,"index":3}"#);
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    match parsed {
        GridCommand::SelectTab {
            leaf_id,
            index,
            direction,
            ..
        } => {
            assert_eq!(leaf_id, Some(2));
            assert_eq!(index, Some(3));
            assert_eq!(direction, None);
        }
        _ => panic!("expected SelectTab"),
    }
}

#[test]
fn given_grid_select_tab_by_direction_should_round_trip() {
    let json = r#"{"action":"select_tab","direction":"next"}"#;
    let parsed: GridCommand = serde_json::from_str(json).unwrap();
    match &parsed {
        GridCommand::SelectTab {
            leaf_id,
            index,
            direction,
            ..
        } => {
            assert_eq!(*leaf_id, None);
            assert_eq!(*index, None);
            assert_eq!(direction.as_deref(), Some("next"));
        }
        _ => panic!("expected SelectTab"),
    }
    assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
}

#[test]
fn given_grid_close_tab_command_should_round_trip() {
    let cmd = GridCommand::CloseTab {
        workspace_id: None,
        leaf_id: None,
        tab_id: Some(7),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(json, r#"{"action":"close_tab","tab_id":7}"#);
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    assert!(matches!(
        parsed,
        GridCommand::CloseTab {
            leaf_id: None,
            tab_id: Some(7),
            ..
        }
    ));
}

#[test]
fn given_grid_move_tab_command_should_round_trip() {
    let cmd = GridCommand::MoveTab {
        workspace_id: None,
        tab_id: 4,
        to_leaf: 1,
        index: Some(2),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(
        json,
        r#"{"action":"move_tab","tab_id":4,"to_leaf":1,"index":2}"#
    );
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    assert!(matches!(
        parsed,
        GridCommand::MoveTab {
            tab_id: 4,
            to_leaf: 1,
            index: Some(2),
            ..
        }
    ));
}

#[test]
fn given_move_tab_without_index_should_append() {
    let parsed: GridCommand =
        serde_json::from_str(r#"{"action":"move_tab","tab_id":4,"to_leaf":1}"#).unwrap();
    assert!(matches!(
        parsed,
        GridCommand::MoveTab {
            tab_id: 4,
            to_leaf: 1,
            index: None,
            ..
        }
    ));
}

#[test]
fn given_move_tab_without_destination_should_be_rejected() {
    let result = serde_json::from_str::<GridCommand>(r#"{"action":"move_tab","tab_id":4}"#);
    assert!(result.is_err());
}

#[test]
fn given_grid_break_tab_command_should_round_trip() {
    let cmd = GridCommand::BreakTab {
        workspace_id: None,
        tab_id: Some(5),
        axis: "h".into(),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(json, r#"{"action":"break_tab","tab_id":5,"axis":"h"}"#);
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    match parsed {
        GridCommand::BreakTab { tab_id, axis, .. } => {
            assert_eq!(tab_id, Some(5));
            assert_eq!(axis, "h");
        }
        _ => panic!("expected BreakTab"),
    }
}

#[test]
fn given_bare_break_tab_payload_should_default_to_vertical_active_tab() {
    let parsed: GridCommand = serde_json::from_str(r#"{"action":"break_tab"}"#).unwrap();
    match parsed {
        GridCommand::BreakTab { tab_id, axis, .. } => {
            assert_eq!(tab_id, None);
            assert_eq!(axis, "v");
        }
        _ => panic!("expected BreakTab"),
    }
}

#[test]
fn given_workspace_id_should_round_trip_and_be_omitted_when_none() {
    let cmd = GridCommand::CloseTab {
        workspace_id: Some("ws-ag-b".into()),
        leaf_id: None,
        tab_id: Some(0),
    };
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(
        json,
        r#"{"action":"close_tab","workspace_id":"ws-ag-b","tab_id":0}"#
    );
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    assert!(matches!(
        parsed,
        GridCommand::CloseTab { workspace_id: Some(ref ws), tab_id: Some(0), .. } if ws == "ws-ag-b"
    ));
}

#[test]
fn given_grid_get_layout_command_should_round_trip() {
    let cmd = GridCommand::GetLayout;
    let json = serde_json::to_string(&cmd).unwrap();
    let parsed: GridCommand = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed, GridCommand::GetLayout));
}

#[test]
fn given_subscribe_grid_request_should_round_trip() {
    let req = Request::SubscribeGrid {
        project_root: "/test".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::SubscribeGrid { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected SubscribeGrid"),
    }
}

#[test]
fn given_grid_command_request_should_round_trip() {
    let req = Request::GridCommand {
        project_root: "/test".into(),
        command: GridCommand::Split {
            workspace_id: None,
            leaf_id: Some(1),
            axis: "h".into(),
        },
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::GridCommand {
            project_root,
            command,
        } => {
            assert_eq!(project_root, "/test");
            assert!(matches!(command, GridCommand::Split { .. }));
        }
        _ => panic!("expected GridCommand"),
    }
}

#[test]
fn given_grid_event_response_should_round_trip() {
    let resp = Response::GridEvent {
        project_root: "/test".into(),
        command: GridCommand::Focus {
            workspace_id: None,
            leaf_id: Some(2),
            direction: None,
        },
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::GridEvent {
            project_root,
            command,
        } => {
            assert_eq!(project_root, "/test");
            assert!(matches!(command, GridCommand::Focus { .. }));
        }
        _ => panic!("expected GridEvent"),
    }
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
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::Resume {
            project_root,
            agent_id,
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

// --- AssignTrigger round-trips ---

#[test]
fn given_assign_trigger_request_should_round_trip() {
    let req = Request::AssignTrigger {
        project_root: "/test".into(),
        agent_id: "ag-abc123".into(),
        trigger_name: "review-bot".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::AssignTrigger {
            project_root,
            agent_id,
            trigger_name,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(agent_id, "ag-abc123");
            assert_eq!(trigger_name, "review-bot");
        }
        _ => panic!("expected AssignTrigger"),
    }
}

#[test]
fn given_assign_trigger_result_should_round_trip() {
    let resp = Response::AssignTriggerResult {
        agent_id: "ag-abc".into(),
        trigger_name: "review-bot".into(),
        sequence_len: 3,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::AssignTriggerResult {
            agent_id,
            trigger_name,
            sequence_len,
        } => {
            assert_eq!(agent_id, "ag-abc");
            assert_eq!(trigger_name, "review-bot");
            assert_eq!(sequence_len, 3);
        }
        _ => panic!("expected AssignTriggerResult"),
    }
}

// --- DeleteWorktree round-trips ---

#[test]
fn given_delete_worktree_request_should_round_trip() {
    let req = Request::DeleteWorktree {
        project_root: "/test".into(),
        worktree_id: "wt-abc".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::DeleteWorktree {
            project_root,
            worktree_id,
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
    };

    // when
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Request::GetTemplate { project_root, name } => {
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

// --- Schedule round-trips ---

#[test]
fn given_list_schedules_request_should_round_trip() {
    let req = Request::ListSchedules {
        project_root: "/test".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::ListSchedules { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected ListSchedules"),
    }
}

#[test]
fn given_save_schedule_request_should_round_trip() {
    let req = Request::SaveSchedule {
        project_root: "/test".into(),
        name: "nightly".into(),
        enabled: true,
        recurrence: "daily".into(),
        start_at: Utc::now(),
        trigger: ScheduleTriggerPayload::AgentDef {
            name: "reviewer".into(),
        },
        target: String::new(),
        scope: "local".into(),
        root: true,
        agent_name: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::SaveSchedule {
            name, recurrence, ..
        } => {
            assert_eq!(name, "nightly");
            assert_eq!(recurrence, "daily");
        }
        _ => panic!("expected SaveSchedule"),
    }
}

#[test]
fn given_delete_schedule_request_should_round_trip() {
    let req = Request::DeleteSchedule {
        project_root: "/test".into(),
        name: "nightly".into(),
        scope: "local".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::DeleteSchedule { name, scope, .. } => {
            assert_eq!(name, "nightly");
            assert_eq!(scope, "local");
        }
        _ => panic!("expected DeleteSchedule"),
    }
}

#[test]
fn given_enable_schedule_request_should_round_trip() {
    let req = Request::EnableSchedule {
        project_root: "/test".into(),
        name: "nightly".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::EnableSchedule { name, .. } => assert_eq!(name, "nightly"),
        _ => panic!("expected EnableSchedule"),
    }
}

#[test]
fn given_disable_schedule_request_should_round_trip() {
    let req = Request::DisableSchedule {
        project_root: "/test".into(),
        name: "nightly".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::DisableSchedule { name, .. } => assert_eq!(name, "nightly"),
        _ => panic!("expected DisableSchedule"),
    }
}

#[test]
fn given_schedule_list_response_should_round_trip() {
    let resp = Response::ScheduleList {
        schedules: vec![ScheduleInfo {
            name: "nightly".into(),
            enabled: true,
            recurrence: "daily".into(),
            start_at: Utc::now(),
            next_run: Some(Utc::now()),
            trigger: ScheduleTriggerPayload::AgentDef {
                name: "reviewer".into(),
            },
            project_root: "/test".into(),
            target: String::new(),
            scope: "local".into(),
            root: true,
            agent_name: None,
            created_at: Utc::now(),
        }],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::ScheduleList { schedules } => {
            assert_eq!(schedules.len(), 1);
            assert_eq!(schedules[0].name, "nightly");
        }
        _ => panic!("expected ScheduleList"),
    }
}

#[test]
fn given_schedule_detail_response_should_round_trip() {
    let resp = Response::ScheduleDetail {
        name: "nightly".into(),
        enabled: true,
        recurrence: "daily".into(),
        start_at: Utc::now(),
        next_run: None,
        trigger: ScheduleTriggerPayload::InlinePrompt {
            prompt: "Review deps".into(),
            agent: "claude".into(),
        },
        project_root: "/test".into(),
        target: String::new(),
        scope: "local".into(),
        root: false,
        agent_name: Some("overnight-build".into()),
        created_at: Utc::now(),
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::ScheduleDetail { name, trigger, .. } => {
            assert_eq!(name, "nightly");
            assert!(matches!(
                trigger,
                ScheduleTriggerPayload::InlinePrompt { .. }
            ));
        }
        _ => panic!("expected ScheduleDetail"),
    }
}

#[test]
fn given_run_swarm_partial_response_should_round_trip() {
    // given
    let resp = Response::RunSwarmPartial {
        spawned_agents: vec!["ag-abc".into()],
        error_code: "SPAWN_FAILED".into(),
        error_message: "could not spawn agent ag-def".into(),
    };

    // when
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();

    // then
    match parsed {
        Response::RunSwarmPartial {
            spawned_agents,
            error_code,
            error_message,
        } => {
            assert_eq!(spawned_agents, vec!["ag-abc"]);
            assert_eq!(error_code, "SPAWN_FAILED");
            assert_eq!(error_message, "could not spawn agent ag-def");
        }
        _ => panic!("expected RunSwarmPartial"),
    }
}

#[test]
fn given_create_worktree_request_should_round_trip() {
    let req = Request::CreateWorktree {
        project_root: "/test".into(),
        name: Some("feature-x".into()),
        base: Some("develop".into()),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::CreateWorktree {
            project_root,
            name,
            base,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(name.as_deref(), Some("feature-x"));
            assert_eq!(base.as_deref(), Some("develop"));
        }
        _ => panic!("expected CreateWorktree"),
    }
}

#[test]
fn given_create_worktree_request_should_default_optional_fields() {
    let json = r#"{"type":"create_worktree","project_root":"/test"}"#;
    let req: Request = serde_json::from_str(json).unwrap();
    match req {
        Request::CreateWorktree { name, base, .. } => {
            assert!(name.is_none());
            assert!(base.is_none());
        }
        _ => panic!("expected CreateWorktree"),
    }
}

#[test]
fn given_create_worktree_result_should_round_trip() {
    let resp = Response::CreateWorktreeResult {
        worktree_id: "wt-abc".into(),
    };
    let json = serde_json::to_string(&resp).unwrap();
    let parsed: Response = serde_json::from_str(&json).unwrap();
    match parsed {
        Response::CreateWorktreeResult { worktree_id } => {
            assert_eq!(worktree_id, "wt-abc");
        }
        _ => panic!("expected CreateWorktreeResult"),
    }
}

#[test]
fn given_get_config_request_should_round_trip() {
    let req = Request::GetConfig {
        project_root: "/test".into(),
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::GetConfig { project_root } => assert_eq!(project_root, "/test"),
        _ => panic!("expected GetConfig"),
    }
}

#[test]
fn given_update_agent_config_request_with_args_should_round_trip() {
    let req = Request::UpdateAgentConfig {
        project_root: "/test".into(),
        agent_name: "claude".into(),
        launch_args: Some(vec!["--verbose".into(), "--model".into(), "opus".into()]),
        command: Some("scripts/wrap.sh claude".into()),
        remove: false,
    };
    let json = serde_json::to_string(&req).unwrap();
    let parsed: Request = serde_json::from_str(&json).unwrap();
    match parsed {
        Request::UpdateAgentConfig {
            project_root,
            agent_name,
            launch_args,
            command,
            remove,
        } => {
            assert_eq!(project_root, "/test");
            assert_eq!(agent_name, "claude");
            assert_eq!(launch_args.unwrap(), vec!["--verbose", "--model", "opus"]);
            assert_eq!(command.as_deref(), Some("scripts/wrap.sh claude"));
            assert!(!remove);
        }
        _ => panic!("expected UpdateAgentConfig"),
    }
}

#[test]
fn given_update_agent_config_request_with_string_args_should_split_them() {
    // given — the Settings text field sends the free-form string
    let json = r#"{"type":"update_agent_config","project_root":"/test","agent_name":"claude","launch_args":"--model opus --append-system-prompt 'be terse'"}"#;
    // when
    let parsed: Request = serde_json::from_str(json).unwrap();
    // then
    match parsed {
        Request::UpdateAgentConfig { launch_args, .. } => assert_eq!(
            launch_args.unwrap(),
            vec!["--model", "opus", "--append-system-prompt", "be terse"]
        ),
        _ => panic!("expected UpdateAgentConfig"),
    }
}

#[test]
fn given_update_agent_config_request_with_unbalanced_quote_should_be_rejected() {
    let json = r#"{"type":"update_agent_config","project_root":"/test","agent_name":"claude","launch_args":"--x 'oops"}"#;
    assert!(serde_json::from_str::<Request>(json).is_err());
}

#[test]
fn given_update_global_agent_settings_with_launch_args_should_round_trip() {
    let req = Request::UpdateGlobalAgentSettings {
        agent_status_tracking: None,
        launch_args: Some(
            [(
                "claude".to_string(),
                "--dangerously-skip-permissions".to_string(),
            )]
            .into_iter()
            .collect(),
        ),
        commands: Some(
            [("aider".to_string(), "aider".to_string())]
                .into_iter()
                .collect(),
        ),
        remove_agents: Some(vec!["goose".into()]),
    };
    let json = serde_json::to_string(&req).unwrap();
    match serde_json::from_str::<Request>(&json).unwrap() {
        Request::UpdateGlobalAgentSettings {
            launch_args,
            commands,
            remove_agents,
            ..
        } => {
            assert_eq!(
                launch_args.unwrap()["claude"],
                "--dangerously-skip-permissions"
            );
            assert_eq!(commands.unwrap()["aider"], "aider");
            assert_eq!(remove_agents.unwrap(), ["goose"]);
        }
        _ => panic!("expected UpdateGlobalAgentSettings"),
    }
}

#[test]
fn given_legacy_update_global_agent_settings_with_codex_yolo_should_ignore_it() {
    // Clients from before Codex YOLO was removed still send `codex_yolo`.
    let json = r#"{"type":"update_global_agent_settings","codex_yolo":true,"agent_status_tracking":false}"#;
    match serde_json::from_str::<Request>(json).unwrap() {
        Request::UpdateGlobalAgentSettings {
            agent_status_tracking,
            launch_args,
            commands,
            remove_agents,
        } => {
            assert_eq!(agent_status_tracking, Some(false));
            assert!(launch_args.is_none());
            assert!(commands.is_none());
            assert!(remove_agents.is_none());
        }
        _ => panic!("expected UpdateGlobalAgentSettings"),
    }
}

#[test]
fn given_global_agent_settings_report_should_still_send_codex_yolo_false_for_protocol_12_apps() {
    let report = Response::GlobalAgentSettingsReport {
        codex_yolo: false,
        agent_status_tracking: true,
        launch_args: IndexMap::new(),
        commands: Some(IndexMap::new()),
    };
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["codex_yolo"], serde_json::Value::Bool(false));
}

#[test]
fn given_legacy_global_agent_settings_report_should_default_launch_args() {
    let json = r#"{"type":"global_agent_settings_report","codex_yolo":false}"#;
    match serde_json::from_str::<Response>(json).unwrap() {
        Response::GlobalAgentSettingsReport {
            launch_args,
            commands,
            ..
        } => {
            assert!(launch_args.is_empty());
            assert!(commands.is_none());
        }
        _ => panic!("expected GlobalAgentSettingsReport"),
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
    let Ok(Response::Conversation { snapshot }) = snapshot else {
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
    let Ok(Response::Conversation { snapshot }) = parsed else {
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
        serde_json::to_value(ItemBody::Compaction { summary: None }).unwrap(),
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
