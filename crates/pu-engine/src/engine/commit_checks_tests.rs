use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_core::protocol::Request;
use tempfile::TempDir;

use super::*;

struct Project {
    engine: Arc<Engine>,
    root: PathBuf,
    _tmp: TempDir,
}

fn git(dir: &Path, args: &[&str]) {
    let output = crate::test_isolation::git()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

impl Project {
    async fn new(config: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let root = root.canonical().unwrap();
        let registry = tmp.path().join("projects.json");
        let project = Self {
            engine: Arc::new(Engine::with_project_registry(registry).unwrap()),
            root,
            _tmp: tmp,
        };
        project.open().await;
        std::fs::write(
            pu_core::paths::config_path(&project.root),
            format!("worktrees:\n  dir: ../worktrees\n{config}"),
        )
        .unwrap();
        project
    }

    fn name(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    async fn open(&self) {
        let project_root = self.name();
        let opened = self
            .engine
            .handle_request(Request::Init { project_root })
            .await;
        assert!(matches!(opened, Response::InitResult { .. }), "{opened:?}");
    }

    async fn get(&self) -> CommitChecks {
        let project_root = self.name();
        match self
            .engine
            .handle_request(Request::CommitChecksGet { project_root })
            .await
        {
            Response::CommitChecks(checks) => checks,
            other => panic!("{other:?}"),
        }
    }

    async fn set(&self, command: &str, enabled: bool) -> Response {
        self.engine
            .handle_request(Request::CommitCheckSet {
                project_root: self.name(),
                phase: CommitCheckPhase::BeforeCommit,
                command: command.into(),
                enabled,
            })
            .await
    }

    async fn gate(&self, cwd: &Path) -> (bool, String) {
        match self
            .engine
            .handle_request(Request::EvaluateGate {
                event: "pre-commit".into(),
                project_root: self.name(),
                worktree_path: cwd.to_string_lossy().into_owned(),
            })
            .await
        {
            Response::GateResult { passed, output } => (passed, output),
            other => panic!("{other:?}"),
        }
    }

    fn old_trigger(&self) -> PathBuf {
        let dir = pu_core::paths::triggers_dir(&self.root);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.yaml");
        std::fs::write(
            &path,
            "name: old\non: pre_commit\nsequence:\n  - gate: { run: exit 7 }\n",
        )
        .unwrap();
        path
    }
}

#[tokio::test]
async fn given_a_check_turned_on_should_install_the_hooks_and_run_it() {
    let project = Project::new("commitChecks:\n  beforeCommit: [exit 7]\n").await;
    let before = project.get().await;
    assert_eq!(before.hooks, CommitHooks::NotInstalled);
    assert!(!before.checks[0].enabled);
    assert!(project.gate(&project.root).await.0);

    let Response::CommitChecks(on) = project.set("exit 7", true).await else {
        panic!("not turned on");
    };

    assert_eq!(on.hooks, CommitHooks::Installed);
    assert!(on.checks[0].enabled);
    assert_eq!(project.get().await, on);
    let (passed, output) = project.gate(&project.root).await;
    assert!(!passed);
    assert!(output.contains("`exit 7` exited 7"), "{output}");

    let Response::CommitChecks(off) = project.set("exit 7", false).await else {
        panic!("not turned off");
    };
    assert_eq!(off.hooks, CommitHooks::NotInstalled);
    assert!(!project.root.join(".git/hooks/pre-commit").exists());
    assert!(project.gate(&project.root).await.0);
}

#[tokio::test]
async fn given_two_checks_on_should_keep_the_hooks_until_the_last_is_off() {
    let project = Project::new("commitChecks:\n  beforeCommit: [a, b]\n").await;
    let hook = project.root.join(".git/hooks/pre-commit");
    project.set("a", true).await;
    project.set("b", true).await;
    project.set("a", false).await;
    assert!(hook.exists());
    project.set("b", false).await;
    assert!(!hook.exists());
}

#[tokio::test]
async fn given_hooks_from_before_should_remove_them_at_daemon_start_when_no_check_is_on() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n").await;
    crate::git::install_hooks(&project.root, &project.root)
        .await
        .unwrap();
    project.engine.sync_project_hooks(&project.name()).await;
    assert!(!project.root.join(".git/hooks/pre-commit").exists());
    assert!(!project.root.join(".git/hooks/pre-push").exists());
}

impl Project {
    /// The project as a daemon from before left it: known to this machine,
    /// its switches never written.
    async fn from_before() -> Self {
        let project = Self::new("").await;
        std::fs::remove_file(project.switches()).unwrap();
        project
    }

    fn switches(&self) -> PathBuf {
        self.root.with_file_name(SWITCHES_FILE)
    }

    fn hook(&self) -> PathBuf {
        self.root.join(".git/hooks/pre-commit")
    }

    async fn start(&self) {
        self.engine.migrate_hook_triggers(&self.name(), false).await;
        self.engine.sync_project_hooks(&self.name()).await;
    }
}

#[tokio::test]
async fn given_old_checks_git_was_running_should_keep_enforcing_them() {
    let project = Project::from_before().await;
    let old = project.old_trigger();
    crate::git::install_hooks(&project.root, &project.root)
        .await
        .unwrap();
    // A worktree made before they are moved leaves the hooks.
    project
        .engine
        .sync_hooks(&project.root, &project.root)
        .await;
    assert!(project.hook().exists());

    project.start().await;

    assert!(!old.exists() && project.hook().exists());
    let checks = project.get().await;
    assert_eq!(checks.hooks, CommitHooks::Installed);
    assert!(checks.checks[0].enabled);
    assert!(!project.gate(&project.root).await.0);

    // Turned off, then back through git: it stays off.
    project.set("exit 7", false).await;
    let old = project.old_trigger();
    project.start().await;
    assert!(!old.exists() && !project.hook().exists());
    assert!(!project.get().await.checks[0].enabled);
}

#[tokio::test]
async fn given_old_checks_git_never_ran_should_leave_them_off() {
    // No hook, a person's own hook, a folder of their own, one Git skips.
    for case in ["none", "own", "folder", "skipped"] {
        #[cfg(windows)]
        if case == "skipped" {
            continue;
        }
        let project = Project::from_before().await;
        project.old_trigger();
        let root = &project.root;
        match case {
            "none" => {}
            "own" => std::fs::write(project.hook(), "#!/bin/sh\nexit 0\n").unwrap(),
            _ => drop(crate::git::install_hooks(root, root).await.unwrap()),
        }
        match case {
            "folder" => git(root, &["config", "core.hooksPath", ".husky"]),
            #[cfg(unix)]
            "skipped" => {
                use std::os::unix::fs::PermissionsExt;
                let plain = std::fs::Permissions::from_mode(0o644);
                std::fs::set_permissions(project.hook(), plain).unwrap();
            }
            _ => {}
        }
        project.start().await;
        assert!(!project.get().await.checks[0].enabled, "{case}");
    }
}

/// The folder has a hook, as a copy of another machine's would.
#[tokio::test]
async fn given_a_project_only_now_added_should_leave_its_old_checks_off() {
    let project = Project::from_before().await;
    project.old_trigger();
    crate::git::install_hooks(&project.root, &project.root)
        .await
        .unwrap();
    let registry = project.root.with_file_name("other").join("projects.json");
    std::fs::create_dir(registry.parent().unwrap()).unwrap();
    let project = Project {
        engine: Arc::new(Engine::with_project_registry(registry).unwrap()),
        ..project
    };
    project.open().await;
    assert!(!project.get().await.checks[0].enabled);
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_commit_before_the_daemon_has_moved_its_checks_should_still_refuse_it() {
    let project = Project::from_before().await;
    project.old_trigger();
    crate::git::install_hooks(&project.root, &project.root)
        .await
        .unwrap();
    let index = project.root.join(".git/index");
    let digest = pu_core::git_hook::capture_index(&index, io::sink()).unwrap();
    let root = project.name();
    let git_dir = project.root.join(".git").to_string_lossy().into_owned();
    let input = GitHookInput::PreCommit {
        index_path: index.to_string_lossy().into_owned(),
        index_digest: digest,
    };
    let answer = project
        .engine
        .handle_evaluate_hook_gate(
            &crate::principal::Principal::Local,
            &root,
            &root,
            &git_dir,
            input,
        )
        .await;
    let Response::GateResult { passed, output } = answer else {
        panic!("{answer:?}");
    };
    assert!(!passed && output.contains("`exit 7` exited 7"), "{output}");
}

#[tokio::test]
async fn given_a_custom_hooks_folder_should_say_so_and_leave_it_alone() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n").await;
    git(&project.root, &["config", "core.hooksPath", ".husky"]);
    let Response::CommitChecks(on) = project.set("make", true).await else {
        panic!("not turned on");
    };
    assert_eq!(on.hooks, CommitHooks::CustomHooksPath);
    assert!(!project.root.join(".husky").exists());
}

#[tokio::test]
async fn given_a_check_the_project_does_not_have_should_refuse_to_turn_it_on() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n").await;
    let refused = project.set("make all", true).await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "INVALID_ARGUMENT"),
        "{refused:?}"
    );
}

#[tokio::test]
async fn given_a_worktree_should_run_checks_with_its_own_build_cache() {
    let command = "test \"$CARGO_TARGET_DIR\" = \"$EXPECTED\"";
    let project = Project::new("").await;
    let worktree = project.root.with_file_name("wt");
    let env = project.engine.check_env(Some(&worktree)).await;
    let target = worktree.join("target").to_string_lossy().into_owned();
    assert!(env.contains(&("CARGO_TARGET_DIR".into(), target.clone())));

    let mut env = env;
    env.push(("EXPECTED".into(), target));
    let limit = Duration::from_secs(60);
    let run = gate::RunningChecks::default()
        .start(
            gate::Whose::persons(None),
            command,
            &project.root,
            &env,
            &[],
        )
        .unwrap()
        .finish(limit)
        .await
        .unwrap();
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
}

/// The check of a chat held to its role's lists runs on the branch, which
/// may bring hooks of its own.
#[tokio::test]
async fn given_a_confined_chats_check_should_take_no_hooks_of_the_branch() {
    let project = Project::new("").await;
    let worktree = project.root.with_file_name("wt");
    let path = worktree.to_str().unwrap();
    git(&project.root, &["worktree", "add", "-q", path]);
    git(&project.root, &["config", "core.hooksPath", ".husky"]);
    let asks = async |yaml: &str| {
        let role = pu_core::roles::Role::parse(yaml).unwrap();
        let access = role.within("tester", &pu_core::roles::Access::full());
        let env = project
            .engine
            .chat_check_env(&access, &worktree, &project.root)
            .await;
        assert!(env.iter().any(|(name, _)| name == "CARGO_TARGET_DIR"));
        let asked = pu_core::git_env::git()
            .args(["config", "core.hooksPath"])
            .current_dir(&worktree)
            .env_clear()
            .envs(env)
            .output()
            .unwrap();
        String::from_utf8(asked.stdout).unwrap().trim().to_owned()
    };
    let own = project.root.join(".git").join("hooks");
    let is_own = |hooks: &str| pu_core::canon::same_path(Path::new(hooks), &own);
    assert_eq!(asks("permissions: [read]").await, ".husky");
    let hooks = asks("permissions: [read]\ncommands: [git status]").await;
    let own = project.root.join(".git").join("hooks");
    assert!(
        pu_core::canon::same_path(Path::new(&hooks), &own),
        "{hooks}"
    );
}

#[tokio::test]
async fn given_old_hook_triggers_should_move_them_when_the_daemon_starts() {
    let project = Project::new("").await;
    let old = project.old_trigger();

    Arc::clone(&project.engine).start_project_upkeep(None);

    tokio::time::timeout(Duration::from_secs(20), async {
        while old.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the old trigger was moved");
    let checks = project.get().await.checks;
    assert_eq!(checks.len(), 1);
    assert_eq!(
        (checks[0].command.as_str(), checks[0].enabled),
        ("exit 7", false)
    );
    assert!(project.gate(&project.root).await.0);
}

#[tokio::test]
async fn given_old_hook_triggers_should_move_them_when_the_project_opens() {
    let project = Project::new("").await;
    let old = project.old_trigger();
    project.open().await;
    assert!(!old.exists());
    assert_eq!(project.get().await.checks[0].command, "exit 7");
}
