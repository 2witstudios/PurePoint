use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// An engine with one project in a git repository, configured by `config`.
async fn project(config: &str) -> (Engine, TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let root = root.canonical().unwrap();
    let engine = Engine::new();
    engine
        .handle_request(Request::Init {
            project_root: root.to_string_lossy().into_owned(),
        })
        .await;
    let homes = tmp.path().join("worktrees");
    std::fs::write(
        pu_core::paths::config_path(&root),
        format!("worktrees:\n  dir: {}\n{config}", homes.display()),
    )
    .unwrap();
    (engine, tmp, root)
}

fn worktrees(root: &Path) -> Vec<PathBuf> {
    pu_core::manifest::read_manifest(root)
        .unwrap()
        .worktrees
        .values()
        .map(|w| PathBuf::from(&w.path))
        .collect()
}

fn spawn(root: &Path, more: serde_json::Value) -> Request {
    let mut request = serde_json::json!({
        "type": "spawn", "project_root": root, "prompt": "", "agent": "terminal",
        "name": "work", "command": "cat ready > seen; sleep 60",
    });
    request
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    serde_json::from_value(request).unwrap()
}

#[tokio::test]
async fn given_a_setup_command_should_finish_it_before_the_new_worktrees_command_starts() {
    let (engine, _tmp, root) = project("setup: sleep 0.5; pwd > ready\n").await;

    let reply = engine
        .handle_request(spawn(&root, serde_json::json!({})))
        .await;

    assert!(matches!(reply, Response::SpawnResult { .. }), "{reply:?}");
    let worktree = worktrees(&root).remove(0);
    let ready = std::fs::read_to_string(worktree.join("ready")).unwrap();
    assert_eq!(
        Path::new(ready.trim()).canonical().unwrap(),
        worktree.canonical().unwrap()
    );
    tokio::time::timeout(Duration::from_secs(20), async {
        while std::fs::read_to_string(worktree.join("seen")).unwrap_or_default() != ready {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command saw what setup made");
    assert!(
        !root.join("ready").exists(),
        "never in the project's own checkout"
    );
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

#[tokio::test]
async fn given_an_agent_in_the_main_checkout_should_not_run_setup() {
    let (engine, _tmp, root) = project("setup: touch ready\n").await;

    let reply = engine
        .handle_request(spawn(
            &root,
            serde_json::json!({"root": true, "command": "sleep 60"}),
        ))
        .await;

    assert!(matches!(reply, Response::SpawnResult { .. }), "{reply:?}");
    assert!(!root.join("ready").exists());
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

#[tokio::test]
async fn given_a_setup_that_fails_should_show_its_output_and_leave_no_worktree() {
    let (engine, _tmp, root) = project("setup: echo no such lockfile >&2; exit 3\n").await;
    let create = Request::CreateWorktree {
        project_root: root.to_string_lossy().into_owned(),
        name: Some("bare".into()),
        base: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
    };

    for request in [spawn(&root, serde_json::json!({})), create] {
        let reply = engine.handle_request(request).await;

        let Response::Error { code, message, .. } = reply else {
            panic!("expected an error, got {reply:?}");
        };
        assert_eq!(code, "WORKTREE_SETUP_FAILED");
        assert!(message.contains("no such lockfile"), "{message}");
        assert!(message.contains("exit code 3"), "{message}");
        assert!(worktrees(&root).is_empty());
        assert_eq!(git(&root, &["branch", "--list", "pu/*"]), "");
        assert_eq!(git(&root, &["worktree", "list"]).lines().count(), 1);
    }
}

#[tokio::test]
async fn given_a_setup_past_its_limit_should_stop_everything_it_started() {
    let tmp = TempDir::new().unwrap();
    let env = std::env::vars().collect();

    let error = run_setup(
        "(sleep 2; touch late) & echo started; sleep 60",
        tmp.path(),
        env,
        Duration::from_millis(700),
    )
    .await
    .unwrap_err();

    assert!(error.contains("was stopped"), "{error}");
    assert!(error.contains("started"), "{error}");
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert!(!tmp.path().join("late").exists());
}

#[tokio::test]
async fn given_a_setup_that_fails_should_stop_what_it_left_running() {
    let tmp = TempDir::new().unwrap();
    let env = std::env::vars().collect();

    let error = run_setup(
        "(sleep 1; touch late) & exit 3",
        tmp.path(),
        env,
        Duration::from_secs(20),
    )
    .await
    .unwrap_err();

    assert!(error.contains("exit code 3"), "{error}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!tmp.path().join("late").exists());
}

#[tokio::test]
async fn given_a_variable_this_machine_lacks_a_spawn_should_name_it() {
    let (engine, _tmp, root) = project("env: [PU_TEST_ABSENT, PU_TEST_SET]\n").await;
    std::fs::write(root.join(".env"), "PU_TEST_SET=1\n").unwrap();

    let reply = engine
        .handle_request(spawn(&root, serde_json::json!({"command": "sleep 60"})))
        .await;

    let Response::SpawnResult { missing_env, .. } = reply else {
        panic!("expected SpawnResult, got {reply:?}");
    };
    assert_eq!(missing_env, ["PU_TEST_ABSENT"]);
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

/// Opening a project moves its agents out of a config nobody shares yet, and
/// leaves one that is in git as the project wrote it.
#[tokio::test]
async fn given_a_project_opening_should_move_agents_only_out_of_an_untracked_config() {
    let agents = "agents:\n  claude:\n    name: claude\n    launchArgs: --yes\n";
    for tracked in [false, true] {
        let (engine, _tmp, root) = project(agents).await;
        if tracked {
            git(&root, &["add", "-f", ".pu/config.yaml"]);
        }
        engine
            .handle_request(Request::Init {
                project_root: root.to_string_lossy().into_owned(),
            })
            .await;

        let shared = std::fs::read_to_string(pu_core::paths::config_path(&root)).unwrap();
        assert_eq!(shared.contains("--yes"), tracked, "{shared}");
        assert_eq!(pu_core::paths::local_config_path(&root).exists(), !tracked);
        let config = pu_core::config::load_config_strict(&root).unwrap();
        assert_eq!(
            config.agents["claude"].launch_args.as_deref(),
            Some(&["--yes".to_string()][..])
        );
    }
}
