#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_core::commit_checks;
use pu_core::protocol::{Request, Response};
use pu_core::types::CommitCheckPhase::{self, BeforeCommit, BeforePush};
use pu_engine::test_isolation;
use pu_engine::{engine::Engine, ipc_server::IpcServer};
use tempfile::TempDir;
use tokio::process::Command;

/// Only a hang takes this long: a daemon's first check waits for the login
/// shell, which is slow on a busy machine.
const HANG: Duration = Duration::from_secs(60);

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    socket: PathBuf,
    server: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonical().unwrap();
        let socket = root.join("test.sock");
        let registry = pu_core::paths::project_registry_path(&socket);
        let server =
            IpcServer::bind(&socket, Engine::with_project_registry(registry).unwrap()).unwrap();
        assert!(matches!(
            server
                .engine()
                .handle_request(Request::Init {
                    project_root: root.to_string_lossy().into_owned(),
                })
                .await,
            Response::InitResult { .. }
        ));
        let server = tokio::spawn(async move { server.run().await.unwrap() });
        let fixture = Self {
            _temp: temp,
            root,
            socket,
            server,
        };
        fixture
            .git_ok(&["init", "-q", "--object-format=sha1"])
            .await;
        std::fs::write(fixture.root.join("tracked"), "base\n").unwrap();
        fixture.git_ok(&["add", "tracked"]).await;
        fixture.git_ok(&["commit", "-qm", "base"]).await;
        fixture
    }

    fn git_command(&self) -> Command {
        let mut command = Command::from(test_isolation::git());
        command
            .current_dir(&self.root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=.git/hooks",
            ])
            // Reaches the hook's `pu`: a daemon it auto-starts dies with this test.
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .kill_on_drop(true);
        command
    }

    async fn git(&self, args: &[&str]) -> Output {
        tokio::time::timeout(HANG, self.git_command().args(args).output())
            .await
            .expect("disposable Git command finished")
            .unwrap()
    }

    async fn git_ok(&self, args: &[&str]) -> String {
        let output = self.git(args).await;
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn hook(&self, phase: &str) {
        let hook = self.root.join(".git/hooks").join(phase);
        let args = match phase {
            "pre-push" => " --git-hook --remote-name=\"$1\"",
            _ => " --git-hook",
        };
        let executable = env!("CARGO_BIN_EXE_pu");
        std::fs::write(&hook, format!(
            "#!/bin/sh\nexec '{executable}' --socket '{}' gate {phase} --project-root '{}'{args}\n",
            self.socket.display(), self.root.display()
        )).unwrap();
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn pu(&self, args: &[&str]) -> Command {
        let mut command = Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            test_isolation::home(),
        ));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .arg("--socket")
            .arg(&self.socket)
            .args(args)
            .current_dir(&self.root);
        command
    }

    /// Make `command` the phase's only check, turned on.
    fn check(&self, phase: CommitCheckPhase, command: &str) {
        self.config(phase, &serde_json::to_string(command).unwrap());
        let switches = self.root.join("commit-checks.json");
        commit_checks::set(&self.root, &switches, phase, command, true).unwrap();
    }

    /// Make `entry` the project's only check, as it is in `config.yaml`.
    fn config(&self, phase: CommitCheckPhase, entry: &str) {
        let list = match phase {
            BeforeCommit => "beforeCommit",
            BeforePush => "beforePush",
        };
        std::fs::write(
            pu_core::paths::config_path(&self.root),
            format!("commitChecks:\n  {list}: [{entry}]\n"),
        )
        .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn wait_for_file(path: &Path) {
    tokio::time::timeout(HANG, async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture reached barrier");
}

#[tokio::test]
async fn given_commit_all_should_check_the_index_git_selected() {
    let fixture = Fixture::new().await;
    fixture.hook("pre-commit");
    fixture.check(
        BeforeCommit,
        "test \"$PU_GIT_HOOK\" = pre-commit && test \"$(git show :tracked)\" = work && git write-tree",
    );
    // A commit with a conventional index would see the previous content.
    std::fs::write(fixture.root.join("tracked"), "work\n").unwrap();
    assert_eq!(fixture.git_ok(&["show", ":tracked"]).await.trim(), "base");
    fixture.git_ok(&["commit", "-qam", "work"]).await;
    assert_eq!(
        fixture.git_ok(&["show", "HEAD:tracked"]).await.trim(),
        "work"
    );
}

#[tokio::test]
async fn given_staged_state_changes_during_gate_should_refuse_the_invocation() {
    let fixture = Fixture::new().await;
    fixture.hook("pre-commit");
    fixture.check(
        BeforeCommit,
        "touch checking; while [ ! -f release ]; do sleep 0.02; done",
    );
    std::fs::write(fixture.root.join("tracked"), "staged\n").unwrap();
    fixture.git_ok(&["add", "tracked"]).await;
    let mut command = fixture.git_command();
    command.args(["commit", "-qm", "must refuse"]);
    let commit = tokio::spawn(async move { command.output().await.unwrap() });
    wait_for_file(&fixture.root.join("checking")).await;
    std::fs::write(fixture.root.join("tracked"), "raced\n").unwrap();
    fixture.git_ok(&["add", "tracked"]).await;
    std::fs::write(fixture.root.join("release"), "").unwrap();
    let output = tokio::time::timeout(HANG, commit).await.unwrap().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Git hook state changed"));
    assert_eq!(
        fixture.git_ok(&["log", "-1", "--format=%s"]).await.trim(),
        "base"
    );
}

#[tokio::test]
async fn given_push_should_check_git_ref_updates_per_invocation_and_refuse_wrong_objects() {
    let fixture = Fixture::new().await;
    let remote = fixture.root.join("remote");
    std::fs::create_dir(&remote).unwrap();
    fixture.git_ok(&["init", "--bare", "-q", "remote"]).await;
    fixture
        .git_ok(&["remote", "add", "origin", remote.to_str().unwrap()])
        .await;
    fixture.hook("pre-push");
    let head = fixture.git_ok(&["rev-parse", "HEAD"]).await;
    let head = head.trim();
    let zero = "0".repeat(head.len());
    fixture.check(BeforePush, &format!(
        "test \"$PU_GIT_HOOK\" = pre-push && test \"$PU_GIT_REMOTE_NAME\" = origin && test \"$(cat \"$PU_GIT_PUSH_UPDATES_FILE\")\" = 'HEAD {head} refs/heads/exact {zero}'"
    ));
    fixture
        .git_ok(&["push", "-q", "origin", "HEAD:refs/heads/exact"])
        .await;
    let failed = fixture
        .git(&["push", "-q", "origin", "HEAD:refs/heads/wrong"])
        .await;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("commit check failed"));
}

#[tokio::test]
async fn given_remote_branch_deletion_should_check_its_git_tuple_and_skip_local_deletion() {
    let fixture = Fixture::new().await;
    fixture.git_ok(&["init", "--bare", "-q", "remote"]).await;
    fixture
        .git_ok(&[
            "remote",
            "add",
            "origin",
            fixture.root.join("remote").to_str().unwrap(),
        ])
        .await;
    fixture.git_ok(&["branch", "remove-locally"]).await;
    fixture
        .git_ok(&["push", "-q", "origin", "HEAD:refs/heads/remove-remotely"])
        .await;
    fixture.hook("pre-push");
    let head = fixture.git_ok(&["rev-parse", "HEAD"]).await;
    let head = head.trim();
    let zero = "0".repeat(head.len());
    fixture.check(BeforePush, &format!(
        "test \"$(cat \"$PU_GIT_PUSH_UPDATES_FILE\")\" = '(delete) {zero} refs/heads/remove-remotely {head}' && touch pre-push-ran"
    ));
    pu_engine::git::delete_local_branch(&fixture.root, "remove-locally")
        .await
        .unwrap();
    assert!(!fixture.root.join("pre-push-ran").exists());
    pu_engine::git::delete_remote_branch(&fixture.root, "remove-remotely", None)
        .await
        .unwrap();
    assert!(fixture.root.join("pre-push-ran").exists());
    assert!(
        fixture
            .git_ok(&[
                "ls-remote",
                "--heads",
                "origin",
                "refs/heads/remove-remotely"
            ])
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn given_overlapping_pushes_should_keep_separate_hook_inputs() {
    let fixture = Fixture::new().await;
    for remote in ["one", "two"] {
        fixture.git_ok(&["init", "--bare", "-q", remote]).await;
        fixture
            .git_ok(&[
                "remote",
                "add",
                remote,
                fixture.root.join(remote).to_str().unwrap(),
            ])
            .await;
    }
    fixture.hook("pre-push");
    fixture.check(BeforePush,
        r#"if [ "$PU_GIT_REMOTE_NAME" = one ]; then touch first-push; while [ ! -f release ]; do sleep 0.02; done; fi; test "$(cut -d' ' -f3 "$PU_GIT_PUSH_UPDATES_FILE")" = "refs/heads/$PU_GIT_REMOTE_NAME""#,
    );
    let mut first = fixture.git_command();
    first.args(["push", "-q", "one", "HEAD:refs/heads/one"]);
    let first = tokio::spawn(async move { first.output().await.unwrap() });
    wait_for_file(&fixture.root.join("first-push")).await;
    fixture
        .git_ok(&["push", "-q", "two", "HEAD:refs/heads/two"])
        .await;
    std::fs::write(fixture.root.join("release"), "").unwrap();
    let output = tokio::time::timeout(HANG, first).await.unwrap().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn given_a_hook_for_an_unrelated_repository_should_refuse_the_project_gate() {
    let fixture = Fixture::new().await;
    fixture.hook("pre-commit");
    fixture.check(BeforeCommit, "touch mismatched");
    let unrelated = fixture.root.join("unrelated");
    std::fs::create_dir(&unrelated).unwrap();
    fixture.git_ok(&["init", "-q", "unrelated"]).await;
    std::fs::copy(
        fixture.root.join(".git/hooks/pre-commit"),
        unrelated.join(".git/hooks/pre-commit"),
    )
    .unwrap();
    let mut command = fixture.git_command();
    let output = command
        .current_dir(&unrelated)
        .args(["commit", "--allow-empty", "-qm", "must refuse"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("repository or worktree does not match")
    );
    assert!(!unrelated.join("mismatched").exists());
}

#[tokio::test]
async fn given_manual_gate_should_preserve_phase_and_exit_status_without_hook_context() {
    let fixture = Fixture::new().await;
    fixture.check(BeforeCommit, "test -z \"$PU_GIT_HOOK\"");
    let run = |phase: &str| {
        fixture.pu(&[
            "gate",
            phase,
            "--project-root",
            fixture.root.to_str().unwrap(),
        ])
    };
    assert!(run("pre-commit").output().await.unwrap().status.success());
    fixture.check(BeforePush, "exit 9");
    let denied = run("pre-push").output().await.unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("exited 9"));
}

#[tokio::test]
async fn given_a_check_nobody_turned_on_should_let_the_commit_through_without_running_it() {
    let fixture = Fixture::new().await;
    fixture.hook("pre-commit");
    fixture.check(BeforeCommit, "touch ran; exit 1");
    // Editing the command turns it off again.
    fixture.config(BeforeCommit, "\"touch ran; exit 2\"");
    fixture
        .git_ok(&["commit", "--allow-empty", "-qm", "allowed"])
        .await;
    assert!(!fixture.root.join("ran").exists());
}

#[tokio::test]
async fn given_an_invalid_check_that_is_on_should_refuse_the_commit_and_say_how_to_fix_it() {
    let fixture = Fixture::new().await;
    fixture.hook("pre-commit");
    fixture.check(BeforeCommit, "true");
    fixture.config(BeforeCommit, "{ run: 'true', timeout: soon }");
    let refused = fixture
        .git(&["commit", "--allow-empty", "-qm", "refused"])
        .await;
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    for part in [
        "commit check `true` can't run",
        "timeout: `soon`",
        ".pu/config.yaml",
        "pu gate off before-commit 'true'",
    ] {
        assert!(message.contains(part), "{message}");
    }
}

#[tokio::test]
async fn given_a_check_past_its_time_limit_should_refuse_the_commit_with_the_output_so_far() {
    let fixture = Fixture::new().await;
    fixture.hook("pre-commit");
    fixture.check(BeforeCommit, "echo started; sleep 30");
    fixture.config(
        BeforeCommit,
        "{ run: 'echo started; sleep 30', timeout: 1s }",
    );
    let refused = fixture
        .git(&["commit", "--allow-empty", "-qm", "refused"])
        .await;
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains("timed out after 1s\nstarted"), "{message}");
}

#[tokio::test]
async fn given_a_check_switched_with_the_cli_should_decide_whether_git_commits() {
    let fixture = Fixture::new().await;
    fixture.config(BeforeCommit, "exit 7");
    // Installed for the test's daemon, where `on` would leave them alone.
    fixture.hook("pre-commit");
    let root = fixture.root.to_str().unwrap();
    let gate = async |args: &[&str]| {
        let args = [&["--project", root, "gate"], args].concat();
        let output = fixture.pu(&args).output().await.unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let commit = ["commit", "--allow-empty", "-qm", "work"];

    assert!(gate(&["list"]).await.contains("off  before-commit  exit 7"));
    let on = gate(&["on", "before-commit", "exit 7"]).await;
    assert!(on.contains("on   before-commit  exit 7"), "{on}");
    assert!(!fixture.git(&commit).await.status.success());
    gate(&["off", "before-commit", "exit 7"]).await;
    assert!(fixture.git(&commit).await.status.success());
}

#[tokio::test]
async fn given_a_daemon_of_another_version_should_refuse_and_say_nothing_was_made() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut fixture = Fixture::new().await;
    let remote = fixture.root.join("remote.git");
    fixture
        .git_ok(&["init", "-q", "--bare", remote.to_str().unwrap()])
        .await;
    fixture.socket = fixture.root.join("other.sock");
    let listener = tokio::net::UnixListener::bind(&fixture.socket).unwrap();
    let version = pu_core::protocol::PROTOCOL_VERSION - 1;
    let reply = format!(
        "{{\"type\":\"health_report\",\"pid\":1,\"uptime_seconds\":0,\"protocol_version\":{version},\"projects\":[],\"agent_count\":0}}\n"
    );
    let daemon = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            stream.read_line(&mut String::new()).await.ok();
            stream.write_all(reply.as_bytes()).await.ok();
        }
    });
    fixture.hook("pre-commit");
    fixture.hook("pre-push");
    let head = fixture.git_ok(&["rev-parse", "HEAD"]).await;

    std::fs::write(fixture.root.join("tracked"), "new\n").unwrap();
    let commit = fixture.git(&["commit", "-qam", "new"]).await;
    let push = fixture
        .git(&["push", remote.to_str().unwrap(), "HEAD:refs/heads/main"])
        .await;

    for (output, says) in [
        (&commit, "\nThe commit was not made."),
        (&push, "\nThe push was not made."),
    ] {
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{error}");
        assert!(error.contains("restart it: pu daemon stop"), "{error}");
        assert!(error.contains(says), "{error}");
    }
    assert_eq!(fixture.git_ok(&["rev-parse", "HEAD"]).await, head);
    let pushed = fixture
        .git(&[
            "--git-dir",
            remote.to_str().unwrap(),
            "rev-parse",
            "--verify",
            "main",
        ])
        .await;
    assert!(!pushed.status.success());
    daemon.abort();
}
