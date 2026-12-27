// Drives the daemon over its platform transport: the Unix socket, or on
// Windows the named pipe derived from the same socket path.

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{
    PROTOCOL_VERSION, Request, Response, WorkspaceAnswer, WorkspaceCommand, WorkspaceOutcome,
};
use pu_engine::test_isolation;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn connect(sock: &std::path::Path) -> std::io::Result<pu_transport::Stream> {
    pu_transport::connect(&pu_transport::Endpoint::for_socket(sock)?).await
}

async fn start_server(sock: &std::path::Path) -> tokio::task::JoinHandle<()> {
    let engine = pu_engine::engine::Engine::new();
    let server = pu_engine::ipc_server::IpcServer::bind(sock, engine).unwrap();
    tokio::spawn(async move {
        server.run().await.ok();
    })
}

async fn send(sock: &std::path::Path, req: &Request) -> Response {
    let stream = connect(sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let json = serde_json::to_string(req).unwrap();
    writer
        .write_all(format!("{json}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    serde_json::from_str(line.trim()).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn given_full_lifecycle_should_init_status_and_shutdown() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let project = tmp.path().join("myproject");
    std::fs::create_dir_all(&project).unwrap();

    let handle = start_server(&sock).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Health check
    let resp = send(&sock, &Request::Health).await;
    match resp {
        Response::HealthReport {
            protocol_version,
            pid,
            ..
        } => {
            assert_eq!(protocol_version, PROTOCOL_VERSION);
            assert!(pid > 0);
        }
        other => panic!("expected HealthReport, got {other:?}"),
    }

    // Init
    let resp = send(
        &sock,
        &Request::Init {
            project_root: project.to_string_lossy().into(),
        },
    )
    .await;
    assert!(matches!(resp, Response::InitResult { created: true }));

    // Init again (should say already initialized)
    let resp = send(
        &sock,
        &Request::Init {
            project_root: project.to_string_lossy().into(),
        },
    )
    .await;
    assert!(matches!(resp, Response::InitResult { created: false }));

    // Manifest exists on disk
    assert!(pu_core::paths::manifest_path(&project).exists());
    assert!(project.join(".pu/config.yaml").exists());

    // Status (empty)
    let resp = send(
        &sock,
        &Request::Status {
            project_root: project.to_string_lossy().into(),
            agent_id: None,
        },
    )
    .await;
    match resp {
        Response::StatusReport {
            worktrees, agents, ..
        } => {
            assert!(worktrees.is_empty());
            assert!(agents.is_empty());
        }
        other => panic!("expected StatusReport, got {other:?}"),
    }

    // Shutdown
    let resp = send(&sock, &Request::Shutdown).await;
    assert!(matches!(resp, Response::ShuttingDown));

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(handle.is_finished());
}

#[tokio::test(flavor = "current_thread")]
async fn given_manifest_should_be_readable_by_macos_app() {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();

    let handle = start_server(&sock).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Init to create manifest
    send(
        &sock,
        &Request::Init {
            project_root: project.to_string_lossy().into(),
        },
    )
    .await;

    // Read the manifest as raw JSON and verify camelCase format
    let content = std::fs::read_to_string(pu_core::paths::manifest_path(&project)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&content).unwrap();

    assert!(v.get("projectRoot").is_some());
    assert!(v.get("createdAt").is_some());
    assert!(v.get("updatedAt").is_some());
    assert!(v.get("worktreesById").is_some());
    assert_eq!(v["version"], 2);
    assert!(v.get("worktrees").is_none());

    // No snake_case keys
    assert!(v.get("project_root").is_none());
    assert!(v.get("created_at").is_none());

    send(&sock, &Request::Shutdown).await;
    handle.await.ok();
}

enum TestServer {
    Task(tokio::task::JoinHandle<()>),
    Child(Box<tokio::process::Child>),
}

/// Keeps `project`'s worktrees in `dir` (`worktrees.dir`), out of the
/// user's `~/.pu/worktrees`.
fn keep_worktrees_in(project: &std::path::Path, dir: &std::path::Path) {
    let config = pu_core::paths::config_path(project);
    let mut text = std::fs::read_to_string(&config).unwrap_or_default();
    text.push_str(&format!(
        "\nworktrees:\n  dir: {:?}\n",
        dir.to_string_lossy()
    ));
    std::fs::write(config, text).unwrap();
}

/// Test harness that handles server setup, project init, and shutdown.
struct TestHarness {
    _tmp: TempDir,
    sock: std::path::PathBuf,
    project: std::path::PathBuf,
    server: TestServer,
}

impl TestHarness {
    /// Start a server and initialise a project.
    async fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();

        let handle = start_server(&sock).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        send(
            &sock,
            &Request::Init {
                project_root: project.to_string_lossy().into(),
            },
        )
        .await;
        keep_worktrees_in(&project, &tmp.path().join("worktrees"));

        Self {
            _tmp: tmp,
            sock,
            project,
            server: TestServer::Task(handle),
        }
    }

    /// Start a server without initialising a project.
    async fn new_bare() -> Self {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let project = tmp.path().join("project");

        let handle = start_server(&sock).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        Self {
            _tmp: tmp,
            sock,
            project,
            server: TestServer::Task(handle),
        }
    }

    /// Isolate Trace2 to the fixture server and its Git subprocesses. Fixture
    /// setup pushes run in the parent and never enter the server's trace.
    async fn traced() -> Self {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("trace.sock");
        let project = tmp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let mut child = tokio::process::Command::from(test_isolation::program(
            std::env::current_exe().unwrap(),
            test_isolation::home(),
        ))
        .args(["--ignored", "--exact", "traced_worktree_fixture_server"])
        .env("PU_TEST_WORKTREE_TRACE_SOCKET", &sock)
        .env("GIT_TRACE2_EVENT", tmp.path().join("git-trace.jsonl"))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while connect(&sock).await.is_err() {
                assert!(child.try_wait().unwrap().is_none(), "fixture server exited");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fixture server bound its socket");
        let h = Self {
            _tmp: tmp,
            sock,
            project,
            server: TestServer::Child(Box::new(child)),
        };
        assert!(matches!(
            h.send(&Request::Init {
                project_root: h.project_root()
            })
            .await,
            Response::InitResult { created: true }
        ));
        keep_worktrees_in(&h.project, &h._tmp.path().join("worktrees"));
        h
    }

    fn git_pushes(&self) -> Vec<Vec<String>> {
        let trace = std::fs::read_to_string(self._tmp.path().join("git-trace.jsonl"))
            .expect("Git wrote a Trace2 event log");
        trace
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["event"] == "start")
            .filter_map(|event| {
                let args = event["argv"].as_array()?;
                let push = args.iter().position(|arg| arg == "push")?;
                Some(
                    args[push..]
                        .iter()
                        .map(|arg| arg.as_str().unwrap().to_owned())
                        .collect(),
                )
            })
            .collect()
    }

    fn project_root(&self) -> String {
        self.project.to_string_lossy().into()
    }

    async fn send(&self, req: &Request) -> Response {
        send(&self.sock, req).await
    }

    async fn shutdown(self) {
        send(&self.sock, &Request::Shutdown).await;
        match self.server {
            TestServer::Task(handle) => {
                handle.await.ok();
            }
            TestServer::Child(mut child) => {
                let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
                    .await
                    .expect("fixture server shut down")
                    .unwrap();
                assert!(status.success());
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "launched by the Trace2 worktree fixture"]
async fn traced_worktree_fixture_server() {
    let socket = std::path::PathBuf::from(
        std::env::var_os("PU_TEST_WORKTREE_TRACE_SOCKET").expect("fixture socket"),
    );
    start_server(&socket).await.await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn given_kill_all_on_empty_project_should_return_empty_killed() {
    let h = TestHarness::new().await;

    let resp = h
        .send(&Request::Kill {
            project_root: h.project_root(),
            target: pu_core::protocol::KillTarget::All,
            exclude: vec![],
        })
        .await;
    match resp {
        Response::KillResult { killed, .. } => {
            assert!(killed.is_empty());
        }
        other => panic!("expected KillResult, got {other:?}"),
    }

    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_kill_nonexistent_agent_should_return_kill_result() {
    let h = TestHarness::new().await;

    // Engine returns KillResult even for nonexistent agents (best-effort kill)
    let resp = h
        .send(&Request::Kill {
            project_root: h.project_root(),
            target: pu_core::protocol::KillTarget::Agent("ag-nonexistent".into()),
            exclude: vec![],
        })
        .await;
    match resp {
        Response::KillResult { killed, .. } => {
            assert_eq!(killed, vec!["ag-nonexistent"]);
        }
        other => panic!("expected KillResult, got {other:?}"),
    }

    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_workspace_command_should_reach_the_app_and_return_its_answer() {
    // given — an app streaming workspace commands for the project
    let h = TestHarness::new().await;
    let stream = connect(&h.sock).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let subscribe = serde_json::to_string(&Request::SubscribeWorkspace {
        project_root: h.project_root(),
    })
    .unwrap();
    writer
        .write_all(format!("{subscribe}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let subscribed: Response = serde_json::from_str(line.trim()).unwrap();
    assert!(matches!(subscribed, Response::WorkspaceSubscribed));

    // when — an agent opens a tab, and the app answers
    let command = WorkspaceCommand::OpenTab {
        pane: Some(1),
        new_pane: None,
        agent_id: Some("ag-b".into()),
    };
    let request = Request::Workspace {
        project_root: h.project_root(),
        caller: Some("ag-a".into()),
        workspace: None,
        command: command.clone(),
    };
    let agent = h.send(&request);
    let app = async {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let Response::WorkspaceEvent {
            project_root,
            request_id,
            caller,
            workspace,
            command: received,
        } = serde_json::from_str(line.trim()).unwrap()
        else {
            panic!("expected a workspace event, got {line}");
        };
        assert_eq!(
            project_root,
            pu_core::canon::canonicalize(h.project_root())
                .unwrap()
                .to_string_lossy()
        );
        assert_eq!(caller.as_deref(), Some("ag-a"));
        assert_eq!(workspace, None);
        assert_eq!(received, command);
        let answer = serde_json::to_string(&Request::AnswerWorkspace {
            project_root,
            request_id,
            answer: WorkspaceAnswer {
                outcome: WorkspaceOutcome::Applied,
                message: "Opened ag-b in p1 (t4).".into(),
                snapshot: None,
                others: vec![],
            },
        })
        .unwrap();
        writer
            .write_all(format!("{answer}\n").as_bytes())
            .await
            .unwrap();
    };
    let (resp, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(agent, app)
    })
    .await
    .expect("timed out waiting for the workspace answer");

    // then — the agent gets the app's answer
    match resp {
        Response::WorkspaceResult { answer } => {
            assert_eq!(answer.outcome, WorkspaceOutcome::Applied);
            assert_eq!(answer.message, "Opened ag-b in p1 (t4).");
        }
        other => panic!("expected WorkspaceResult, got {other:?}"),
    }

    drop(writer);
    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_logs_for_nonexistent_agent_should_return_error() {
    let h = TestHarness::new().await;

    let resp = h
        .send(&Request::Logs {
            agent_id: "ag-nonexistent".into(),
            tail: 100,
        })
        .await;
    assert!(
        matches!(resp, Response::Error { .. }),
        "expected Error for nonexistent agent logs, got {resp:?}"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_rename_nonexistent_agent_should_return_error() {
    let h = TestHarness::new().await;

    let resp = h
        .send(&Request::Rename {
            project_root: h.project_root(),
            agent_id: "ag-nonexistent".into(),
            name: "new-name".into(),
        })
        .await;
    assert!(
        matches!(resp, Response::Error { .. }),
        "expected Error for nonexistent agent rename, got {resp:?}"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_status_for_nonexistent_agent_should_return_error() {
    let h = TestHarness::new().await;

    let resp = h
        .send(&Request::Status {
            project_root: h.project_root(),
            agent_id: Some("ag-nonexistent".into()),
        })
        .await;
    assert!(
        matches!(resp, Response::Error { .. }),
        "expected Error for nonexistent agent status, got {resp:?}"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_delete_nonexistent_worktree_should_return_error() {
    let h = TestHarness::new().await;

    let resp = h
        .send(&Request::DeleteWorktree {
            project_root: h.project_root(),
            worktree_id: "wt-nonexistent".into(),
            agreed: None,
        })
        .await;
    assert!(
        matches!(resp, Response::Error { .. }),
        "expected Error for nonexistent worktree delete, got {resp:?}"
    );

    h.shutdown().await;
}

/// Minimal git repo setup, mirroring the private helper in `src/git.rs`'s test module
/// (not reusable here since this is a separate test binary).
fn init_git_repo(dir: &std::path::Path) {
    fixture_git(dir, &["init", "-q"]);
    isolate_fixture_hooks(dir);
    let output = test_isolation::git()
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@test.com",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git init commit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture_git(dir: &std::path::Path, args: &[&str]) -> Vec<u8> {
    let output = test_isolation::git()
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn isolate_fixture_hooks(repo: &std::path::Path) {
    // Pin this before the first commit or worktree creation. The hook installer
    // honors a local hooks path, and Git uses it in place of inherited hooks.
    let hooks = repo.join("fixture-hooks");
    std::fs::create_dir(&hooks).unwrap();
    fixture_git(
        repo,
        &[
            "config",
            "--local",
            "core.hooksPath",
            hooks.to_str().unwrap(),
        ],
    );
}

fn bare_fixture_remote(root: &std::path::Path) -> TempDir {
    let remote = TempDir::new().unwrap();
    fixture_git(remote.path(), &["init", "--bare", "-q"]);
    isolate_fixture_hooks(remote.path());
    fixture_git(root, &["config", "--local", "protocol.allow", "never"]);
    fixture_git(
        root,
        &["config", "--local", "protocol.file.allow", "always"],
    );
    fixture_git(
        root,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    remote
}

#[tokio::test(flavor = "current_thread")]
async fn given_published_worktrees_should_only_delete_the_explicitly_selected_remote_branch() {
    let h = TestHarness::traced().await;
    let root = std::path::PathBuf::from(h.project_root());
    init_git_repo(&root);
    let remote = bare_fixture_remote(&root);

    for (name, local_only) in [("keep-published", true), ("delete-published", false)] {
        let Response::CreateWorktreeResult { worktree_id, .. } = h
            .send(&Request::CreateWorktree {
                project_root: h.project_root(),
                name: Some(name.into()),
                base: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            })
            .await
        else {
            panic!("expected worktree");
        };
        let branch_ref = format!("refs/heads/pu/{name}");
        let path = pu_core::worktree_layout::new_worktree_path(&root, &worktree_id).unwrap();
        fixture_git(&root, &["push", "origin", &branch_ref]);
        let published = fixture_git(remote.path(), &["show-ref", "--verify", &branch_ref]);
        std::fs::write(path.join("unsaved.txt"), b"local work").unwrap();

        let request = if local_only {
            Request::DeleteWorktreeLocal {
                project_root: h.project_root(),
                worktree_id: worktree_id.clone(),
                agreed: None,
            }
        } else {
            Request::DeleteWorktree {
                project_root: h.project_root(),
                worktree_id: worktree_id.clone(),
                agreed: None,
            }
        };
        let result = h.send(&request).await;
        assert!(
            matches!(result, Response::DeleteWorktreeResult {
            directory_removed: true, branch_deleted: true, remote_deleted, error: None, ..
        } if remote_deleted != local_only),
            "{result:?}"
        );
        assert!(!path.exists());
        assert!(
            !pu_core::manifest::read_manifest(&root)
                .unwrap()
                .worktrees
                .contains_key(&worktree_id)
        );
        assert!(fixture_git(&root, &["for-each-ref", &branch_ref]).is_empty());
        let remote_refs = fixture_git(remote.path(), &["for-each-ref", &branch_ref]);
        if local_only {
            assert!(
                h.git_pushes().is_empty(),
                "local-only must start no Git push"
            );
            assert!(!remote_refs.is_empty());
            assert_eq!(
                fixture_git(remote.path(), &["show-ref", "--verify", &branch_ref]),
                published
            );
        } else {
            assert_eq!(
                h.git_pushes(),
                [vec!["push", "origin", "--delete", "pu/delete-published"]]
            );
            assert!(remote_refs.is_empty());
        }
    }

    h.shutdown().await;
}

/// With what was agreed to, the branch at the git host goes only if that is
/// part of it.
#[tokio::test(flavor = "current_thread")]
async fn given_an_agreed_removal_should_delete_only_the_agreed_branch_on_the_host() {
    let h = TestHarness::new().await;
    let root = std::path::PathBuf::from(h.project_root());
    init_git_repo(&root);
    let remote = bare_fixture_remote(&root);
    for (name, with_host) in [("host-kept", false), ("host-agreed", true)] {
        let create = Request::CreateWorktree {
            project_root: h.project_root(),
            name: Some(name.into()),
            base: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
        };
        let Response::CreateWorktreeResult { worktree_id, .. } = h.send(&create).await else {
            panic!("expected worktree");
        };
        let branch_ref = format!("refs/heads/pu/{name}");
        fixture_git(&root, &["push", "origin", &branch_ref]);
        let look = Request::HostBranch {
            project_root: h.project_root(),
            worktree_id: worktree_id.clone(),
        };
        let Response::HostBranch { branch } = h.send(&look).await else {
            panic!("expected its branch on the host");
        };
        assert!(branch.tip.is_some());
        assert_eq!(branch.commits_only_there, Some(0));
        let look = Request::WorktreeChanges {
            project_root: h.project_root(),
            worktree_id: worktree_id.clone(),
            file: None,
        };
        let Response::WorktreeChanges { changes } = h.send(&look).await else {
            panic!("expected its changes");
        };
        let delete = Request::DeleteWorktree {
            project_root: h.project_root(),
            worktree_id,
            agreed: Some(pu_core::protocol::AgreedLoss {
                state: Some(changes.state),
                agents: Vec::new(),
                host_branch: branch.tip.filter(|_| with_host),
            }),
        };
        let result = h.send(&delete).await;
        assert!(
            matches!(&result, Response::DeleteWorktreeResult {
                directory_removed: true, remote_deleted, error: None, ..
            } if *remote_deleted == with_host),
            "{result:?}"
        );
        let there = fixture_git(remote.path(), &["for-each-ref", &branch_ref]);
        assert_eq!(there.is_empty(), with_host);
    }
    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_undeletable_worktree_directory_should_mark_failed_and_keep_manifest_entry() {
    let h = TestHarness::traced().await;
    let project_path = std::path::PathBuf::from(h.project_root());
    init_git_repo(&project_path);

    let resp = h
        .send(&Request::CreateWorktree {
            project_root: h.project_root(),
            name: Some("stale-test".into()),
            base: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
        })
        .await;
    let wt_id = match resp {
        Response::CreateWorktreeResult { worktree_id, .. } => worktree_id,
        other => panic!("expected CreateWorktreeResult, got {other:?}"),
    };

    let wt_path = pu_core::worktree_layout::new_worktree_path(&project_path, &wt_id).unwrap();
    assert!(wt_path.exists());

    let remote = bare_fixture_remote(&project_path);
    let branch_ref = "refs/heads/pu/stale-test";
    fixture_git(&project_path, &["push", "origin", branch_ref]);
    let published = fixture_git(remote.path(), &["show-ref", "--verify", branch_ref]);

    // Strip write permission so neither `git worktree remove` nor the fallback
    // `remove_dir_all` can unlink the directory's contents — simulating the
    // permission-error/lingering-file-handle failure mode from issue #161.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wt_path, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    // Windows: the lingering file handle itself, opened with no sharing, so
    // the retried removal gives up on a sharing violation.
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .share_mode(0)
            .open(wt_path.join("held.log"))
            .unwrap()
    };

    let resp = h
        .send(&Request::DeleteWorktreeLocal {
            project_root: h.project_root(),
            worktree_id: wt_id.clone(),
            agreed: None,
        })
        .await;

    // Restore permissions immediately so the TempDir can clean itself up afterward.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wt_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    drop(held);

    match resp {
        Response::DeleteWorktreeResult {
            directory_removed,
            error,
            branch_deleted,
            remote_deleted,
            ..
        } => {
            assert!(
                !directory_removed,
                "directory should not be reported removed"
            );
            assert!(error.is_some(), "expected an error message");
            assert!(!branch_deleted, "branch should be kept for retry");
            assert!(!remote_deleted);
        }
        other => panic!("expected DeleteWorktreeResult, got {other:?}"),
    }
    assert!(wt_path.exists(), "directory should still be on disk");
    assert!(
        h.git_pushes().is_empty(),
        "a blocked local removal must start no Git push"
    );
    assert_eq!(
        fixture_git(remote.path(), &["show-ref", "--verify", branch_ref]),
        published
    );

    // The manifest must still list the worktree (marked Failed) so `pu status`/
    // `pu clean --all` can see and retry it, instead of orphaning it silently.
    let resp = h
        .send(&Request::Status {
            project_root: h.project_root(),
            agent_id: None,
        })
        .await;
    match resp {
        Response::StatusReport { worktrees, .. } => {
            let wt = worktrees
                .iter()
                .find(|w| w.id == wt_id)
                .expect("worktree should still be listed after failed cleanup");
            assert_eq!(wt.status, pu_core::types::WorktreeStatus::Failed);
            assert!(wt.error.is_some());
        }
        other => panic!("expected StatusReport, got {other:?}"),
    }

    let retry = h
        .send(&Request::DeleteWorktreeLocal {
            project_root: h.project_root(),
            worktree_id: wt_id,
            agreed: None,
        })
        .await;
    assert!(
        matches!(
            retry,
            Response::DeleteWorktreeResult {
                directory_removed: true,
                remote_deleted: false,
                ..
            }
        ),
        "{retry:?}"
    );
    assert!(!wt_path.exists());
    assert!(
        h.git_pushes().is_empty(),
        "a local retry must start no Git push"
    );
    assert_eq!(
        fixture_git(remote.path(), &["show-ref", "--verify", branch_ref]),
        published
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_uninitialised_project_kill_should_return_error() {
    let h = TestHarness::new_bare().await;

    let resp = h
        .send(&Request::Kill {
            project_root: "/nonexistent/project".into(),
            target: pu_core::protocol::KillTarget::All,
            exclude: vec![],
        })
        .await;
    assert!(
        matches!(resp, Response::Error { .. }),
        "expected Error for uninitialised project, got {resp:?}"
    );

    h.shutdown().await;
}

#[tokio::test]
async fn given_production_daemon_restart_should_restore_registry_without_project_discovery() {
    let tmp = TempDir::new().unwrap();
    let socket = tmp.path().join("production.sock");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    async fn launch(socket: &std::path::Path) -> tokio::process::Child {
        let mut process = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu-engine"),
            test_isolation::home(),
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                assert!(
                    process.try_wait().unwrap().is_none(),
                    "daemon exited before binding"
                );
                if connect(socket).await.is_ok() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        process
    }
    let mut process = launch(&socket).await;
    assert!(matches!(
        send(
            &socket,
            &Request::Init {
                project_root: project.to_string_lossy().into_owned()
            }
        )
        .await,
        Response::InitResult { .. }
    ));
    assert!(pu_core::paths::project_registry_path(&socket).is_file());
    send(&socket, &Request::Shutdown).await;
    assert!(process.wait().await.unwrap().success());
    let mut process = launch(&socket).await;
    match send(
        &socket,
        &Request::Inventory {
            project_root: None,
            kind: pu_core::protocol::InventoryKind::Summary,
            state: None,
        },
    )
    .await
    {
        Response::Inventory(report) => {
            assert!(report.complete);
            assert_eq!(report.summary.projects, 1);
            assert_eq!(report.summary.running, 0);
            assert_eq!(
                report.projects[0].project_root,
                project.canonical().unwrap().to_string_lossy()
            );
        }
        other => panic!("expected global inventory, got {other:?}"),
    }
    send(&socket, &Request::Shutdown).await;
    assert!(process.wait().await.unwrap().success());
}

#[tokio::test(flavor = "current_thread")]
async fn given_point_guard_folder_without_git_should_spawn_split_agents_in_that_folder() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().canonical().unwrap();
    let root_s = root.to_str().unwrap();
    let engine = pu_engine::engine::Engine::new();
    let response = engine
        .handle_request(Request::Init {
            project_root: root_s.into(),
        })
        .await;
    assert!(matches!(response, Response::InitResult { .. }));
    assert!(!root.join(".git").exists());

    #[cfg(unix)]
    let command = {
        let script = root.join("record-directory.sh");
        std::fs::write(
            &script,
            "pwd > \"$PU_PROJECT_ROOT/$PU_AGENT_ID.cwd\"\nexec /bin/sleep 30\n",
        )
        .unwrap();
        format!("/bin/sh {}", script.display())
    };
    #[cfg(windows)]
    let command = {
        let script = root.join("record-directory.ps1");
        std::fs::write(
            &script,
            "$cwd = [System.IO.Directory]::GetCurrentDirectory()\n\
             [System.IO.File]::WriteAllText(\"$env:PU_PROJECT_ROOT\\$env:PU_AGENT_ID.cwd\", \"$cwd`n\")\n\
             Start-Sleep 30\n",
        )
        .unwrap();
        format!("pwsh -NoProfile -NoLogo -File {}", script.display())
    };
    // Exercise a shell, a configured agent and a custom command without invoking providers.
    std::fs::write(
        root.join(".pu/config.yaml"),
        format!(
            "agents:\n  fixture-agent:\n    name: Fixture\n    command: {}\n    interactive: true\n    launchArgs: []\n",
            serde_json::to_string(&command).unwrap()
        ),
    )
    .unwrap();
    for (agent, custom) in [
        ("terminal", Some(command.as_str())),
        ("fixture-agent", None),
    ] {
        let request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root_s, "agent": agent, "prompt": "",
            "root": true, "command": custom
        }))
        .unwrap();
        let id = match engine.handle_request(request).await {
            Response::SpawnResult {
                agent_id,
                worktree_id,
                ..
            } => {
                assert!(worktree_id.is_none());
                agent_id
            }
            other => panic!("expected root spawn, got {other:?}"),
        };
        // pwsh can take seconds to start when the suite loads the machine.
        let recorded = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                // `>` creates the file before `pwd` writes it; wait for the full line.
                if let Some(cwd) = std::fs::read_to_string(root.join(format!("{id}.cwd")))
                    .ok()
                    .filter(|cwd| cwd.ends_with('\n'))
                {
                    break cwd;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        // Always shut down the fixture before asserting.
        let kill = serde_json::from_value(serde_json::json!({
            "type": "kill", "project_root": root_s, "target": { "agent": id }
        }))
        .unwrap();
        engine.handle_request(kill).await;
        assert_eq!(
            recorded.expect("worker should record its cwd").trim(),
            root_s
        );
    }
}

// SIGHUP is Unix's. A detached Windows daemon has no console, so closing the
// terminal that started it delivers nothing (`ipc_server::signals`).
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_standalone_daemon_should_survive_sighup() {
    // The SSH session or terminal that started the daemon hanging up must not
    // stop it (or the agents it owns).
    let tmp = TempDir::new().unwrap();
    let socket = tmp.path().join("hup.sock");
    let mut process = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu-engine"),
        test_isolation::home(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(&socket)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while connect(&socket).await.is_err() {
            assert!(
                process.try_wait().unwrap().is_none(),
                "daemon exited before binding"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let pid = nix::unistd::Pid::from_raw(process.id().unwrap() as i32);
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGHUP).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    assert!(
        process.try_wait().unwrap().is_none(),
        "SIGHUP stopped the daemon"
    );
    assert!(matches!(
        send(&socket, &Request::Health).await,
        Response::HealthReport { .. }
    ));
    send(&socket, &Request::Shutdown).await;
    assert!(process.wait().await.unwrap().success());
}
