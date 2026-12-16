use std::path::{Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;
use pu_core::canon::{CanonicalPath, same_path};
use pu_core::protocol::{Request, Response};
use pu_core::types::{AgentEntry, WorktreeEntry, WorktreeStatus};

use super::*;
use crate::read_source::{Binding, load_binding, save_binding};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = pu_core::git_env::git()
        .args(["-c", "user.name=T", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The worktrees git has registered for `root`, as git spells them (`C:/…`
/// on Windows).
fn registered(root: &Path) -> Vec<PathBuf> {
    git(root, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

struct Fixture {
    engine: Arc<Engine>,
    root: PathBuf,
    claude: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    /// A project with no worktrees, its agents' Claude storage in the temp dir.
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonical().unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["commit", "--allow-empty", "-qm", "fixture"]);
        let claude = base.join("claude");
        let engine = Arc::new(Engine::new());
        let mut env: Vec<(String, String)> = std::env::vars().collect();
        env.push(("CLAUDE_CONFIG_DIR".into(), claude.to_string_lossy().into()));
        engine.login_env.set(env).unwrap();
        assert!(matches!(
            engine
                .handle_request(Request::Init {
                    project_root: root.to_string_lossy().into_owned()
                })
                .await,
            Response::InitResult { .. }
        ));
        Self {
            engine,
            root,
            claude,
            _temp: temp,
        }
    }

    fn project(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    fn layout(&self) -> WorktreeLayout {
        WorktreeLayout::for_project(&self.root).unwrap()
    }

    /// A worktree where every worktree used to be, `<root>/.pu/worktrees`,
    /// recorded in the manifest with `agents`.
    fn old_worktree(&self, id: &str, agents: Vec<AgentEntry>) -> PathBuf {
        let path = old_home(&self.root).join(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let branch = format!("pu/{id}");
        git(
            &self.root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                path.to_str().unwrap(),
            ],
        );
        let (id, cwd) = (id.to_owned(), path.to_string_lossy().into_owned());
        manifest::update_manifest(&self.root, move |mut m| {
            m.worktrees.insert(
                id.clone(),
                WorktreeEntry {
                    id: id.clone(),
                    name: id,
                    path: cwd,
                    branch,
                    base_branch: Some("main".into()),
                    parent_worktree_id: None,
                    status: WorktreeStatus::Active,
                    agents: agents
                        .into_iter()
                        .map(|a| (a.id.clone(), a))
                        .collect::<IndexMap<_, _>>(),
                    created_at: chrono::Utc::now(),
                    merged_at: None,
                    error: None,
                },
            );
            m
        })
        .unwrap();
        path
    }

    fn recorded_path(&self, id: &str) -> PathBuf {
        PathBuf::from(&manifest::read_manifest(&self.root).unwrap().worktrees[id].path)
    }
}

fn agent(id: &str, agent_type: &str, pid: Option<u32>) -> AgentEntry {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "name": id,
        "agentType": agent_type,
        "status": "running",
        "startedAt": "2026-12-01T00:00:00Z",
        "pid": pid,
    }))
    .unwrap()
}

#[tokio::test]
async fn given_an_old_worktree_should_move_it_with_its_work_and_conversations() {
    let f = Fixture::new().await;
    let old = f.old_worktree(
        "wt-a",
        vec![
            agent("ag-claude", "claude", None),
            agent("ag-codex", "codex", None),
        ],
    );
    std::fs::write(old.join("tracked.txt"), "committed").unwrap();
    git(&old, &["add", "tracked.txt"]);
    git(&old, &["commit", "-qm", "work"]);
    std::fs::write(old.join("tracked.txt"), "uncommitted").unwrap();
    std::fs::write(old.join("untracked.txt"), "untracked").unwrap();
    let head = git(&old, &["rev-parse", "HEAD"]);
    // Claude's transcript for the old cwd, and both agents' read bindings.
    let old_cwd = old.to_string_lossy().into_owned();
    let transcripts = f.claude.join("projects").join(claude_folder(&old_cwd));
    std::fs::create_dir_all(&transcripts).unwrap();
    std::fs::write(transcripts.join("s-1.jsonl"), "{}\n").unwrap();
    for (agent, runtime, path) in [
        ("ag-claude", Runtime::Claude, transcripts.join("s-1.jsonl")),
        ("ag-codex", Runtime::Codex, f.root.join("rollout.jsonl")),
    ] {
        let binding = Binding {
            version: 1,
            runtime,
            session_id: "s-1".into(),
            path,
            cwd: old_cwd.clone(),
        };
        save_binding(&f.root, agent, &binding).unwrap();
    }
    let trash = old_trash(&f.root).join("wt-gone-1");
    std::fs::create_dir_all(&trash).unwrap();

    let report = f.engine.relocate_legacy_worktrees(&f.project()).await;

    assert_eq!(report.moved, ["wt-a"], "{report:?}");
    let new = f.layout().new_path("wt-a");
    assert_eq!(f.recorded_path("wt-a"), new);
    assert!(!old.exists());
    assert_eq!(
        std::fs::read_to_string(new.join("tracked.txt")).unwrap(),
        "uncommitted"
    );
    assert_eq!(
        std::fs::read_to_string(new.join("untracked.txt")).unwrap(),
        "untracked"
    );
    assert_eq!(git(&new, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&new, &["symbolic-ref", "HEAD"]), "refs/heads/pu/wt-a");
    let listed = registered(&f.root);
    assert!(listed.iter().any(|p| same_path(p, &new)), "{listed:?}");
    // The old folder and its trash are gone; no project folder is above it.
    assert!(!old_home(&f.root).exists());
    assert!(!old_trash(&f.root).exists());
    assert!(!new.starts_with(&f.root));
    // Conversations follow the new cwd.
    let new_cwd = new.to_string_lossy().into_owned();
    let copied = f
        .claude
        .join("projects")
        .join(claude_folder(&new_cwd))
        .join("s-1.jsonl");
    assert!(copied.is_file());
    let claude = load_binding(&f.root, "ag-claude").unwrap();
    assert_eq!(
        (claude.cwd.as_str(), claude.path.as_path()),
        (new_cwd.as_str(), copied.as_path())
    );
    let codex = load_binding(&f.root, "ag-codex").unwrap();
    assert_eq!(codex.cwd, new_cwd);
    assert_eq!(codex.path, f.root.join("rollout.jsonl"));

    // A second pass has nothing left to do.
    assert_eq!(
        f.engine.relocate_legacy_worktrees(&f.project()).await,
        Relocation::default()
    );
}

#[tokio::test]
async fn given_a_worktree_with_a_running_agent_should_wait_for_it() {
    let f = Fixture::new().await;
    let old = f.old_worktree(
        "wt-busy",
        vec![agent("ag-live", "terminal", Some(std::process::id()))],
    );

    let report = f.engine.relocate_legacy_worktrees(&f.project()).await;

    assert_eq!(report.waiting, ["wt-busy"], "{report:?}");
    assert!(report.moved.is_empty());
    assert!(old.is_dir());
    assert_eq!(f.recorded_path("wt-busy"), old);

    // Once the agent has stopped, the next pass moves it.
    manifest::update_manifest(&f.root, |mut m| {
        m.worktrees.get_mut("wt-busy").unwrap().agents["ag-live"].pid = None;
        m
    })
    .unwrap();
    let report = f.engine.relocate_legacy_worktrees(&f.project()).await;
    assert_eq!(report.moved, ["wt-busy"], "{report:?}");
}

#[tokio::test]
async fn given_a_locked_worktree_should_leave_it_and_say_why() {
    let f = Fixture::new().await;
    let old = f.old_worktree("wt-locked", Vec::new());
    git(&f.root, &["worktree", "lock", old.to_str().unwrap()]);

    let report = f.engine.relocate_legacy_worktrees(&f.project()).await;

    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.failed[0].0, "wt-locked");
    assert!(report.failed[0].1.contains("locked"), "{report:?}");
    assert!(old.is_dir());
    assert_eq!(f.recorded_path("wt-locked"), old);
}

#[tokio::test]
async fn given_a_move_that_stopped_before_the_manifest_should_finish_it() {
    let f = Fixture::new().await;
    let old = f.old_worktree("wt-half", Vec::new());
    let new = f.layout().new_path("wt-half");
    f.layout().ensure_home().unwrap();
    git(
        &f.root,
        &[
            "worktree",
            "move",
            old.to_str().unwrap(),
            new.to_str().unwrap(),
        ],
    );

    let report = f.engine.relocate_legacy_worktrees(&f.project()).await;

    assert_eq!(report.moved, ["wt-half"], "{report:?}");
    assert_eq!(f.recorded_path("wt-half"), new);
}

#[tokio::test]
async fn given_another_volume_should_copy_repair_and_check_the_worktree() {
    let f = Fixture::new().await;
    let old = f.old_worktree("wt-copy", Vec::new());
    std::fs::write(old.join("dirty.txt"), "untracked").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("dirty.txt", old.join("link")).unwrap();
    let head = git(&old, &["rev-parse", "HEAD"]);
    let new = f.layout().new_path("wt-copy");
    f.layout().ensure_home().unwrap();

    // The copy path, as across volumes.
    copy_checkout(&f.root, &old, &new).await.unwrap();

    assert!(!old.exists());
    assert_eq!(git(&new, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(new.join("dirty.txt")).unwrap(),
        "untracked"
    );
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_link(new.join("link")).unwrap(),
        Path::new("dirty.txt")
    );
    let listed = registered(&f.root);
    assert!(listed.iter().any(|p| same_path(p, &new)), "{listed:?}");
    assert!(!listed.iter().any(|p| same_path(p, &old)), "{listed:?}");
}

#[tokio::test]
async fn given_worktrees_dir_naming_the_old_folder_should_leave_everything() {
    let f = Fixture::new().await;
    let old = f.old_worktree("wt-stay", Vec::new());
    std::fs::write(
        pu_core::paths::config_path(&f.root),
        "worktrees:\n  dir: .pu/worktrees\n",
    )
    .unwrap();

    let report = f.engine.relocate_legacy_worktrees(&f.project()).await;

    assert_eq!(report, Relocation::default());
    assert_eq!(f.recorded_path("wt-stay"), old);
}
