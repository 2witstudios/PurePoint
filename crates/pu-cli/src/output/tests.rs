use super::*;
use pu_core::protocol::{AgentStatusReport, PROTOCOL_VERSION, WorkspaceCommand};
use pu_core::types::{CommitCheck, CommitCheckPhase, CommitChecks, CommitHooks};

fn make_agent_report(id: &str, status: AgentStatus) -> AgentStatusReport {
    AgentStatusReport {
        mode: Default::default(),
        signal: None,
        id: id.into(),
        name: format!("{id}-name"),
        agent_type: "claude".into(),
        status,
        pid: Some(1234),
        exit_code: None,
        idle_seconds: None,
        worktree_id: None,
        started_at: chrono::Utc::now(),
        session_id: None,
        prompt: None,
        command: None,
        suspended: false,
        placement: None,
        triggers: None,
        run: Default::default(),
    }
}

// --- check_response ---

#[test]
fn given_ok_response_check_response_should_return_ok() {
    let resp = Response::Ok;
    let result = check_response(resp, false);
    assert!(result.is_ok());
    assert!(matches!(result.unwrap(), Response::Ok));
}

#[test]
fn given_error_response_check_response_should_return_err() {
    let resp = Response::Error {
        code: "NOT_FOUND".into(),
        message: "agent not found".into(),
        detail: None,
    };
    let result = check_response(resp, false);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("NOT_FOUND"));
    assert!(err.to_string().contains("agent not found"));
}

#[test]
fn given_non_error_response_check_response_should_pass_through() {
    let resp = Response::ShuttingDown;
    let result = check_response(resp, false);
    assert!(matches!(result.unwrap(), Response::ShuttingDown));
}

#[test]
fn given_error_response_in_json_mode_check_response_should_print_and_return_err() {
    let resp = Response::Error {
        code: "TEST_ERR".into(),
        message: "json mode error".into(),
        detail: None,
    };
    let result = check_response(resp, true);
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(err.contains("TEST_ERR"));
}

// --- print_response (json mode) ---

#[test]
fn given_json_mode_should_produce_valid_json() {
    // Exercise the print_response JSON path (which calls serde internally)
    let resp = Response::InitResult { created: true };
    print_response(&resp, true).unwrap();
    // Verify it round-trips through serde correctly
    let json = serde_json::to_string_pretty(&resp).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["type"], "init_result");
    assert_eq!(parsed["created"], true);
}

// --- print_response (human mode, smoke tests that they don't panic) ---

#[test]
fn given_health_report_should_not_panic() {
    let resp = Response::HealthReport {
        daemon_version: None,
        home_scope: None,
        pid: 42,
        uptime_seconds: 3600,
        protocol_version: PROTOCOL_VERSION,
        projects: vec!["/test".into()],
        agent_count: 3,
        machine_id: None,
        machine_identity_error: None,
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_init_result_created_should_not_panic() {
    print_response(&Response::InitResult { created: true }, false).unwrap();
}

#[test]
fn given_init_result_already_should_not_panic() {
    print_response(&Response::InitResult { created: false }, false).unwrap();
}

#[test]
fn given_spawn_result_with_worktree_should_not_panic() {
    let resp = Response::SpawnResult {
        worktree_id: Some("wt-abc".into()),
        agent_id: "ag-xyz".into(),
        status: AgentStatus::Running,
        missing_env: vec![],
        env_files_not_copied: vec![],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_spawn_result_without_worktree_should_not_panic() {
    let resp = Response::SpawnResult {
        worktree_id: None,
        agent_id: "ag-xyz".into(),
        status: AgentStatus::Running,
        missing_env: vec![],
        env_files_not_copied: vec![],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_empty_status_report_should_not_panic() {
    let resp = Response::StatusReport {
        worktrees: vec![],
        agents: vec![],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_status_report_with_agents_should_not_panic() {
    let resp = Response::StatusReport {
        worktrees: vec![],
        agents: vec![
            make_agent_report("ag-1", AgentStatus::Running),
            make_agent_report("ag-2", AgentStatus::Broken),
        ],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_status_report_with_worktree_should_not_panic() {
    let now = chrono::Utc::now();
    // Deserialize a worktree entry from JSON to avoid needing indexmap dependency
    let wt_json = serde_json::json!({
        "id": "wt-1",
        "name": "test",
        "path": "/tmp",
        "branch": "pu/test",
        "baseBranch": null,
        "status": "active",
        "agents": {
            "ag-1": {
                "id": "ag-1",
                "name": "claude",
                "agentType": "claude",
                "status": "running",
                "prompt": null,
                "startedAt": now.to_rfc3339()
            }
        },
        "createdAt": now.to_rfc3339(),
        "mergedAt": null
    });
    let wt: pu_core::types::WorktreeEntry = serde_json::from_value(wt_json).unwrap();
    let resp = Response::StatusReport {
        worktrees: vec![wt],
        agents: vec![],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_agent_status_should_not_panic() {
    let resp = Response::AgentStatus(make_agent_report("ag-1", AgentStatus::Running));
    print_response(&resp, false).unwrap();
}

#[test]
fn given_kill_result_should_not_panic() {
    let resp = Response::KillResult {
        killed: vec!["ag-1".into(), "ag-2".into()],
        exit_codes: std::collections::HashMap::new(),
        skipped: vec![],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_suspend_result_should_not_panic() {
    let resp = Response::SuspendResult {
        suspended: vec!["ag-1".into()],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_empty_suspend_result_should_not_panic() {
    let resp = Response::SuspendResult { suspended: vec![] };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_resume_result_should_not_panic() {
    let resp = Response::ResumeResult {
        agent_id: "ag-1".into(),
        status: AgentStatus::Running,
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_rename_result_should_not_panic() {
    let resp = Response::RenameResult {
        agent_id: "ag-1".into(),
        name: "new-name".into(),
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_delete_worktree_result_should_not_panic() {
    let resp = Response::DeleteWorktreeResult {
        worktree_id: "wt-1".into(),
        killed_agents: vec!["ag-1".into()],
        branch_deleted: true,
        remote_deleted: false,
        directory_removed: true,
        error: None,
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_delete_worktree_result_with_directory_failure_should_not_panic() {
    let resp = Response::DeleteWorktreeResult {
        worktree_id: "wt-1".into(),
        killed_agents: vec![],
        branch_deleted: false,
        remote_deleted: false,
        directory_removed: false,
        error: Some("permission denied".into()),
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_logs_result_should_not_panic() {
    let resp = Response::LogsResult {
        agent_id: "ag-1".into(),
        data: "some log output\n".into(),
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_shutting_down_should_not_panic() {
    print_response(&Response::ShuttingDown, false).unwrap();
}

#[test]
fn given_error_response_should_not_panic() {
    let resp = Response::Error {
        code: "ERR".into(),
        message: "something failed".into(),
        detail: None,
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_ok_response_should_not_panic() {
    print_response(&Response::Ok, false).unwrap();
}

#[test]
fn given_output_response_should_not_panic() {
    let resp = Response::Output {
        agent_id: "ag-1".into(),
        data: b"hello world".to_vec(),
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_attach_ready_should_not_panic() {
    let resp = Response::AttachReady {
        buffered_bytes: 1024,
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_workspace_subscribed_should_not_panic() {
    print_response(&Response::WorkspaceSubscribed, false).unwrap();
}

#[test]
fn given_workspace_event_should_not_panic() {
    let resp = Response::WorkspaceEvent {
        project_root: "/test".into(),
        request_id: "w1".into(),
        caller: None,
        workspace: None,
        command: WorkspaceCommand::Snapshot { all: false },
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_status_subscribed_should_not_panic() {
    print_response(&Response::StatusSubscribed, false).unwrap();
}

#[test]
fn given_status_event_should_not_panic() {
    let resp = Response::StatusEvent {
        agents: vec![],
        worktrees: vec![],
    };
    print_response(&resp, false).unwrap();
}

// --- status_colored ---

#[test]
fn given_broken_with_exit_0_should_show_done() {
    let s = status_colored(AgentStatus::Broken, Some(0));
    assert!(s.contains("done"));
}

/// A command that failed shows as failed with its code, not
/// as broken (which is for a process that ended without one).
#[test]
fn given_broken_with_nonzero_exit_should_show_failed_with_its_code() {
    let s = status_colored(AgentStatus::Broken, Some(2));
    assert!(s.contains("failed (exit 2)"), "{s}");
    assert!(!s.contains("broken"), "{s}");
}

#[test]
fn given_broken_with_no_exit_should_show_broken() {
    let s = status_colored(AgentStatus::Broken, None);
    assert!(s.contains("broken"));
}

#[test]
fn given_running_should_show_running() {
    let s = status_colored(AgentStatus::Running, None);
    assert!(s.contains("running"));
}

// --- status_colored_with_suspended (bench) ---

#[test]
fn given_suspended_running_should_show_benched() {
    let s = status_colored_with_suspended(AgentStatus::Running, None, true);
    assert!(s.contains("benched"));
}

#[test]
fn given_suspended_broken_should_not_show_benched() {
    let s = status_colored_with_suspended(AgentStatus::Broken, Some(0), true);
    assert!(!s.contains("benched"));
    assert!(s.contains("done"));
}

#[test]
fn given_not_suspended_should_show_normal_status() {
    let s = status_colored_with_suspended(AgentStatus::Running, None, false);
    assert!(s.contains("running"));
}

// --- diff output ---

#[test]
fn given_diff_result_should_not_panic() {
    let resp = Response::DiffResult {
        diffs: vec![pu_core::protocol::WorktreeDiffEntry {
            worktree_id: "wt-1".into(),
            worktree_name: "fix-bug".into(),
            branch: "pu/fix-bug".into(),
            base_branch: Some("main".into()),
            diff_output: "+line\n".into(),
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            error: None,
        }],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_empty_diff_result_should_not_panic() {
    let resp = Response::DiffResult { diffs: vec![] };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_diff_result_no_changes_should_not_panic() {
    let resp = Response::DiffResult {
        diffs: vec![pu_core::protocol::WorktreeDiffEntry {
            worktree_id: "wt-1".into(),
            worktree_name: "clean".into(),
            branch: "pu/clean".into(),
            base_branch: None,
            diff_output: String::new(),
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            error: None,
        }],
    };
    print_response(&resp, false).unwrap();
}

// --- pulse output ---

#[test]
fn given_pulse_report_should_not_panic() {
    let resp = Response::PulseReport {
        worktrees: vec![pu_core::protocol::WorktreePulseEntry {
            worktree_id: "wt-1".into(),
            worktree_name: "feature-5".into(),
            branch: "pu/feature-5".into(),
            parent_worktree_id: None,
            elapsed_seconds: 3661,
            agents: vec![pu_core::protocol::AgentPulseEntry {
                id: "ag-1".into(),
                name: "claude".into(),
                agent_type: "claude".into(),
                status: AgentStatus::Running,
                exit_code: None,
                runtime_seconds: 120,
                idle_seconds: Some(5),
                prompt_snippet: Some("Add pulse command to CLI".into()),
            }],
            files_changed: 3,
            insertions: 42,
            deletions: 7,
            diff_error: None,
        }],
        root_agents: vec![pu_core::protocol::AgentPulseEntry {
            id: "ag-2".into(),
            name: "point-guard".into(),
            agent_type: "claude".into(),
            status: AgentStatus::Running,
            exit_code: None,
            runtime_seconds: 7200,
            idle_seconds: Some(30),
            prompt_snippet: None,
        }],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_empty_pulse_report_should_not_panic() {
    let resp = Response::PulseReport {
        worktrees: vec![],
        root_agents: vec![],
    };
    print_response(&resp, false).unwrap();
}

#[test]
fn given_pulse_report_json_should_produce_valid_json() {
    let resp = Response::PulseReport {
        worktrees: vec![pu_core::protocol::WorktreePulseEntry {
            worktree_id: "wt-1".into(),
            worktree_name: "test".into(),
            branch: "pu/test".into(),
            parent_worktree_id: None,
            elapsed_seconds: 60,
            agents: vec![],
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            diff_error: None,
        }],
        root_agents: vec![],
    };
    let json = serde_json::to_string_pretty(&resp).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["type"], "pulse_report");
}

#[test]
fn given_format_duration_under_60s() {
    assert_eq!(format_duration(45), "45s");
}

#[test]
fn given_format_duration_minutes() {
    assert_eq!(format_duration(125), "2m 5s");
}

#[test]
fn given_format_duration_hours() {
    assert_eq!(format_duration(3661), "1h 1m");
}

fn companion(
    running: bool,
    port: Option<u16>,
    loopback: bool,
) -> pu_core::protocol::CompanionHealth {
    pu_core::protocol::CompanionHealth {
        agent_id: "ag-1".into(),
        agent: "opencode".into(),
        kind: "opencode serve".into(),
        directory: "/w".into(),
        running,
        pid: Some(7),
        port,
        loopback,
        last_refresh_ms: None,
        last_error: None,
    }
}

#[test]
fn given_sidecar_rows_should_print_state_address_re_read_and_error() {
    // given
    let healthy = companion(true, Some(4100), true);
    let exposed = companion(true, Some(4100), false);
    let failed = pu_core::protocol::CompanionHealth {
        last_error: Some("opencode not found".into()),
        ..companion(false, None, false)
    };

    // when
    let lines = companion_lines(&[healthy, exposed, failed]);

    // then
    assert_eq!(
        lines[0],
        "  opencode opencode serve for ag-1: running, loopback:4100, never re-read"
    );
    assert!(lines[1].contains("port 4100 NOT loopback"), "{}", lines[1]);
    assert!(
        lines[2].ends_with("not running, no address, never re-read  error: opencode not found"),
        "{}",
        lines[2]
    );
}

fn project_entry(
    identity: pu_core::protocol::ProjectGitIdentity,
) -> pu_core::protocol::ProjectInventoryEntry {
    pu_core::protocol::ProjectInventoryEntry {
        project_root: "/work/repo".into(),
        name: "repo".into(),
        available: true,
        error: None,
        counts: pu_core::protocol::InventoryCounts {
            projects: 1,
            running: 2,
            worktrees: 3,
            ..Default::default()
        },
        identity,
        tcc_protected: false,
    }
}

#[test]
fn given_a_project_with_a_remote_should_show_its_remote_key() {
    let line = super::system::project_line(&project_entry(pu_core::protocol::ProjectGitIdentity {
        project_id: Some("p-abcdefghijklmnop".into()),
        remote_key: Some("github.com/o/r".into()),
        ..Default::default()
    }));
    assert_eq!(
        line,
        "/work/repo (github.com/o/r): 2 running, 0 suspended, 3 worktrees"
    );
}

#[test]
fn given_a_local_only_or_older_daemons_project_should_say_so_or_show_nothing() {
    let local =
        super::system::project_line(&project_entry(pu_core::protocol::ProjectGitIdentity {
            project_id: Some("l-abcdefghijklmnop".into()),
            ..Default::default()
        }));
    assert_eq!(
        local,
        "/work/repo (no remote): 2 running, 0 suspended, 3 worktrees"
    );
    let old = super::system::project_line(&project_entry(Default::default()));
    assert_eq!(old, "/work/repo: 2 running, 0 suspended, 3 worktrees");
}

#[test]
fn given_an_unreadable_identity_should_show_why_not_no_remote() {
    let line = super::system::project_line(&project_entry(pu_core::protocol::ProjectGitIdentity {
        project_id: Some("l-abcdefghijklmnop".into()),
        git_identity_error: Some("git config line 3: unterminated section".into()),
        ..Default::default()
    }));
    assert_eq!(
        line,
        "/work/repo (git config line 3: unterminated section): 2 running, 0 suspended, 3 worktrees"
    );
}

// BSI-9
#[test]
fn given_a_page_only_a_person_can_sign_in_to_should_tell_the_agent_what_to_ask() {
    use pu_core::protocol::BrowserTabInfo;
    let mut tab: BrowserTabInfo = serde_json::from_value(serde_json::json!({
        "tab_id": "T1", "url": "https://app.test/login", "title": "", "loading": false,
        "driver": "agent", "can_go_back": false, "can_go_forward": false,
        "width": 1, "height": 1,
        "sign_in_needed": {
            "site": "app.test", "reason": "passkey", "url": "https://app.test/login"
        },
    }))
    .unwrap();
    let hint = sign_in_hint(&tab).unwrap();
    for part in [
        "app.test needs the person to sign in",
        "pu browser show --tab T1",
        "Sign In…",
        "Never ask for a password",
    ] {
        assert!(hint.contains(part), "{part}: {hint}");
    }
    tab.sign_in_needed = None;
    assert_eq!(sign_in_hint(&tab), None);
    tab.sign_in = true;
    assert!(browser_tab_line(&tab).contains("a person is signing in on this machine"));
}

#[test]
fn given_commit_checks_should_show_what_is_on_what_is_invalid_and_missing_hooks() {
    let check = |phase, command: &str, enabled, error: Option<&str>| CommitCheck {
        phase,
        command: command.into(),
        timeout_secs: 300,
        enabled,
        error: error.map(Into::into),
    };
    let checks = CommitChecks {
        hooks: CommitHooks::CustomHooksPath,
        checks: vec![
            check(
                CommitCheckPhase::BeforeCommit,
                "cargo fmt --check",
                true,
                None,
            ),
            check(
                CommitCheckPhase::BeforePush,
                "",
                false,
                Some("the command is empty"),
            ),
        ],
    };
    assert_eq!(
        execution::commit_check_lines(&checks),
        "not installed: core.hooksPath names your own hooks folder\n\
         on   before-commit  cargo fmt --check\n\
         off  before-push  invalid: the command is empty\n"
    );
    let none = CommitChecks {
        hooks: CommitHooks::Installed,
        checks: vec![],
    };
    assert_eq!(execution::commit_check_lines(&none), "no commit checks\n");
}

#[test]
fn given_a_refusal_should_leave_it_said_once_in_the_form_asked_for() {
    let refusal = || CliError::Refused {
        code: "COMMIT_NEEDED",
        message: "a commit is needed".into(),
        command_hint: "",
    };
    assert!(matches!(refused(refusal(), true), CliError::Reported));
    assert!(matches!(
        refused(refusal(), false),
        CliError::Refused { .. }
    ));
}
