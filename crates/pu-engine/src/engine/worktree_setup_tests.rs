use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use super::*;
use crate::principal::Principal;

/// For a command whose caller doesn't matter.
fn unknown(pid: u32) -> crate::callers::Registered {
    std::sync::Arc::<crate::callers::Callers>::default().register(pid, &Principal::Local)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = crate::test_isolation::git()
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
        unknown,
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
        unknown,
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

#[cfg(unix)]
fn link(target: &Path, at: &Path) {
    let _ = std::fs::remove_file(at);
    std::os::unix::fs::symlink(target, at).unwrap();
}

/// The repository has `.env` as a link: to the file the checkout reads its
/// own from, then to one that is not the checkout's.
#[cfg(unix)]
#[tokio::test]
async fn given_an_env_file_tracked_as_a_link_should_leave_the_link_and_say_so() {
    for own in [false, true] {
        let (engine, tmp, root) = project("").await;
        let target = tmp.path().join("target");
        std::fs::write(&target, "KEY=target\n").unwrap();
        let env = root.join(".env");
        link(&target, &env);
        git(&root, &["add", "-f", ".env"]);
        git(&root, &["commit", "-q", "-m", "a link"]);
        if own {
            std::fs::remove_file(&env).unwrap();
            std::fs::write(&env, "KEY=own\n").unwrap();
        }

        let reply = engine
            .handle_request(spawn(&root, serde_json::json!({"command": "sleep 60"})))
            .await;

        let Response::SpawnResult {
            env_files_not_copied,
            ..
        } = reply
        else {
            panic!("expected SpawnResult, got {reply:?}");
        };
        assert_eq!(env_files_not_copied, [".env"]);
        let worktree = worktrees(&root).remove(0);
        assert_eq!(std::fs::read_link(worktree.join(".env")).unwrap(), target);
        assert_eq!(git(&worktree, &["status", "--porcelain", ".env"]), "");
        let source = if own { "KEY=own\n" } else { "KEY=target\n" };
        assert_eq!(std::fs::read_to_string(&env).unwrap(), source);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "KEY=target\n");
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn given_an_env_file_in_a_folder_tracked_as_a_link_should_not_copy_it_and_say_so() {
    let (engine, tmp, root) = project("envFiles: [config/.env, .env]\n").await;
    let target = tmp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join(".env"), "KEY=target\n").unwrap();
    let config = root.join("config");
    link(&target, &config);
    git(&root, &["add", "config"]);
    git(&root, &["commit", "-q", "-m", "a link"]);
    // The checkout has a folder of its own there.
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join(".env"), "KEY=own\n").unwrap();
    std::fs::write(root.join(".env"), "KEY=root\n").unwrap();
    let create = Request::CreateWorktree {
        project_root: root.to_string_lossy().into_owned(),
        name: Some("bare".into()),
        base: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
    };

    for request in [
        spawn(&root, serde_json::json!({"command": "sleep 60"})),
        create,
    ] {
        let reply = engine.handle_request(request).await;

        let (Response::SpawnResult {
            env_files_not_copied,
            ..
        }
        | Response::CreateWorktreeResult {
            env_files_not_copied,
            ..
        }) = reply
        else {
            panic!("expected a worktree, got {reply:?}");
        };
        assert_eq!(env_files_not_copied, ["config/.env"]);
    }

    let made = worktrees(&root);
    assert_eq!(made.len(), 2);
    for worktree in made {
        let env = std::fs::read_to_string(worktree.join(".env")).unwrap();
        assert_eq!(env, "KEY=root\n");
    }
    let names: Vec<_> = std::fs::read_dir(&target)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, [".env"]);
    let kept = std::fs::read_to_string(target.join(".env")).unwrap();
    assert_eq!(kept, "KEY=target\n");
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

/// The checkout tracks links the new worktree's base does not have.
#[cfg(unix)]
#[tokio::test]
async fn given_env_files_behind_links_should_copy_only_through_the_persons_own() {
    let config = "envFiles: [.env.own, ./.env.tracked, folder/.env, .env.pipe]\nenv: [ABSENT]\n";
    let (engine, tmp, root) = project(config).await;
    git(&root, &["branch", "before"]);
    let target = tmp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join(".env"), "KEY=target\n").unwrap();
    link(&target.join(".env"), &root.join(".env.tracked"));
    link(&target, &root.join("folder"));
    git(&root, &["add", "-f", ".env.tracked", "folder"]);
    link(&target.join(".env"), &root.join(".env.own"));
    let pipe = std::process::Command::new("mkfifo")
        .arg(root.join(".env.pipe"))
        .status();
    assert!(pipe.unwrap().success());

    let request = spawn(
        &root,
        serde_json::json!({"command": "sleep 60", "base": "before"}),
    );
    let reply = tokio::time::timeout(Duration::from_secs(20), engine.handle_request(request))
        .await
        .expect("the pipe is not waited for");

    let Response::SpawnResult {
        env_files_not_copied,
        missing_env,
        ..
    } = reply
    else {
        panic!("expected SpawnResult, got {reply:?}");
    };
    assert_eq!(
        env_files_not_copied,
        ["./.env.tracked", "folder/.env", ".env.pipe"]
    );
    assert_eq!(missing_env, ["ABSENT"]);
    let worktree = worktrees(&root).remove(0);
    let own = worktree.join(".env.own");
    assert!(own.symlink_metadata().unwrap().is_file());
    assert_eq!(std::fs::read_to_string(own).unwrap(), "KEY=target\n");
    for name in [".env.tracked", "folder", ".env.pipe"] {
        assert!(worktree.join(name).symlink_metadata().is_err(), "{name}");
    }
    let kept = std::fs::read_to_string(target.join(".env")).unwrap();
    assert_eq!(kept, "KEY=target\n");
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

/// One spelling of a tracked link's name is as good as another where the
/// file system takes both, and a folder may have a repository of its own.
#[cfg(unix)]
#[test]
fn given_a_tracked_link_should_be_known_by_any_spelling_and_in_a_nested_repository() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    let nested = root.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let target = tmp.path().join("target");
    std::fs::write(&target, "").unwrap();
    for repository in [&root, &nested] {
        git(repository, &["init", "-q"]);
        link(&target, &repository.join(".env"));
        git(repository, &["add", "-f", ".env"]);
        link(&target, &repository.join(".env.own"));
    }

    for file in [".env", "nested/.env", "./nested/../.env"] {
        assert!(
            through_tracked_link(&root, &root.join(file)).unwrap(),
            "{file}"
        );
    }
    let shouted = root.join(".ENV");
    assert_eq!(
        through_tracked_link(&root, &shouted).unwrap(),
        shouted.is_symlink()
    );
    for file in [".env.own", "nested/.env.own", "nested/absent"] {
        assert!(
            !through_tracked_link(&root, &root.join(file)).unwrap(),
            "{file}"
        );
    }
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
