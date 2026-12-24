//! Engine git identity against disposable repositories. The tests run git to
//! set repositories up; the engine itself only reads `.git`.

use super::*;
use crate::engine::projects_push::PUSH_INTERVAL;
use pu_core::protocol::{InventoryKind, InventoryReport, Request, Response};

const TOKEN: &str = "ghp_TESTSECRET0123456789";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = pu_core::git_env::git()
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A repository with one commit on `main`, at `dir` (canonical).
fn repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    dir.canonical().unwrap()
}

fn set_origin(dir: &Path, url: &str) {
    git(dir, &["remote", "add", "origin", url]);
    // As a clone leaves it: origin's default branch is main.
    git(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(
        dir,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
}

async fn register(engine: &Engine, root: &Path) -> String {
    let root = root.to_string_lossy().into_owned();
    let response = engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );
    root
}

async fn inventory(engine: &Engine, kind: InventoryKind) -> InventoryReport {
    match engine
        .handle_request(Request::Inventory {
            project_root: None,
            kind,
            state: None,
        })
        .await
    {
        Response::Inventory(report) => report,
        other => panic!("unexpected response: {other:?}"),
    }
}

fn project<'a>(
    report: &'a InventoryReport,
    root: &str,
) -> &'a pu_core::protocol::ProjectInventoryEntry {
    report
        .projects
        .iter()
        .find(|p| p.project_root == root)
        .expect("project in inventory")
}

/// Waits for the identity of `root` to satisfy `done` (a watched refresh).
async fn until_identity(
    engine: &Engine,
    pushes: &mut tokio::sync::broadcast::Receiver<()>,
    root: &str,
    done: impl Fn(&ProjectGitIdentity) -> bool,
) -> ProjectGitIdentity {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(identity) = engine.cached_git_identity(root).filter(|i| done(i)) {
            return identity;
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !left.is_zero(),
            "identity of {root} never changed: {:?}",
            engine.cached_git_identity(root)
        );
        let _ = tokio::time::timeout(left.min(Duration::from_millis(500)), pushes.recv()).await;
    }
}

#[tokio::test]
async fn given_two_checkouts_of_one_repository_should_report_one_project_id() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let first = repo(&tmp.path().join("first"));
    set_origin(&first, "git@github.com:2witstudios/PurePoint.git");
    let second = repo(&tmp.path().join("second"));
    set_origin(&second, "https://github.com/2witstudios/purepoint");
    let (first, second) = (
        register(&engine, &first).await,
        register(&engine, &second).await,
    );

    let report = inventory(&engine, InventoryKind::Projects).await;
    let (a, b) = (
        &project(&report, &first).identity,
        &project(&report, &second).identity,
    );
    assert_eq!(
        a.remote_key.as_deref(),
        Some("github.com/2witstudios/purepoint")
    );
    assert_eq!(a.project_id, b.project_id);
    assert_eq!(
        a.project_id.as_deref(),
        Some(pu_core::git_identity::project_id("github.com/2witstudios/purepoint").as_str())
    );
    assert_eq!(
        a.remote_url.as_deref(),
        Some("git@github.com:2witstudios/PurePoint.git")
    );
    assert_eq!(a.default_branch.as_deref(), Some("main"));
    assert_eq!(a.current_branch.as_deref(), Some("main"));
    assert_eq!(
        a.head.as_deref(),
        Some(git(Path::new(&first), &["rev-parse", "HEAD"]).as_str())
    );
    assert_eq!(a.git_identity_error, None);
}

#[tokio::test]
async fn given_a_git_worktree_as_a_root_should_read_its_gitdir_and_share_the_id() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let main = repo(&tmp.path().join("main"));
    set_origin(&main, "https://github.com/o/r.git");
    let linked = tmp.path().join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            linked.to_str().unwrap(),
        ],
    );
    let main = register(&engine, &main).await;
    let linked = register(&engine, &linked.canonical().unwrap()).await;

    let report = inventory(&engine, InventoryKind::Projects).await;
    let (a, b) = (
        &project(&report, &main).identity,
        &project(&report, &linked).identity,
    );
    assert_eq!(a.project_id, b.project_id);
    assert_eq!(b.current_branch.as_deref(), Some("feature"));
    assert_eq!(b.default_branch.as_deref(), Some("main"));
    assert_eq!(b.head, a.head);
    assert_eq!(b.git_identity_error, None);
}

#[tokio::test]
async fn given_no_remote_should_report_a_local_id_until_one_is_added() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let first = repo(&tmp.path().join("first"));
    let second = repo(&tmp.path().join("second"));
    let mut pushes = engine.subscribe_projects();
    let (first_root, second_root) = (
        register(&engine, &first).await,
        register(&engine, &second).await,
    );

    let report = inventory(&engine, InventoryKind::Projects).await;
    let (a, b) = (
        &project(&report, &first_root).identity,
        &project(&report, &second_root).identity,
    );
    assert!(a.project_id.as_deref().unwrap().starts_with("l-"));
    assert_ne!(a.project_id, b.project_id, "never merged by path or name");
    assert_eq!(
        a.project_id.as_deref(),
        Some(pu_core::git_identity::local_project_id(engine.install_id(), &first_root).as_str())
    );
    assert_eq!(a.remote_key, None);
    assert_eq!(a.remote_url, None);
    assert_eq!(
        a.default_branch.as_deref(),
        Some("main"),
        "the current branch"
    );
    assert_eq!(a.git_identity_error, None);

    // Adding a remote joins the project, and the change is pushed.
    git(
        &first,
        &["remote", "add", "origin", "https://github.com/o/r"],
    );
    let identity = until_identity(&engine, &mut pushes, &first_root, |i| {
        i.remote_key.is_some()
    })
    .await;
    assert_eq!(
        identity.project_id,
        Some(pu_core::git_identity::project_id("github.com/o/r"))
    );

    // Changing it re-keys the project; removing it goes back to local.
    git(
        &first,
        &["remote", "set-url", "origin", "https://github.com/o/fork"],
    );
    let identity = until_identity(&engine, &mut pushes, &first_root, |i| {
        i.remote_key.as_deref() == Some("github.com/o/fork")
    })
    .await;
    assert_eq!(
        identity.project_id,
        Some(pu_core::git_identity::project_id("github.com/o/fork"))
    );
    git(&first, &["remote", "remove", "origin"]);
    let identity = until_identity(&engine, &mut pushes, &first_root, |i| {
        i.remote_key.is_none()
    })
    .await;
    assert_eq!(identity.project_id, a.project_id);
}

#[tokio::test]
async fn given_a_branch_switch_or_detached_head_should_refresh_branch_and_head() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let dir = repo(&tmp.path().join("repo"));
    let first_commit = git(&dir, &["rev-parse", "HEAD"]);
    let mut pushes = engine.subscribe_projects();
    let root = register(&engine, &dir).await;
    assert_eq!(
        engine.git_identity(&root).await.current_branch.as_deref(),
        Some("main")
    );

    git(&dir, &["checkout", "-q", "-b", "topic"]);
    until_identity(&engine, &mut pushes, &root, |i| {
        i.current_branch.as_deref() == Some("topic")
    })
    .await;

    git(&dir, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let second_commit = git(&dir, &["rev-parse", "HEAD"]);
    until_identity(&engine, &mut pushes, &root, |i| {
        i.head.as_deref() == Some(second_commit.as_str())
    })
    .await;

    git(&dir, &["checkout", "-q", "--detach", &first_commit]);
    let identity =
        until_identity(&engine, &mut pushes, &root, |i| i.current_branch.is_none()).await;
    assert_eq!(identity.head.as_deref(), Some(first_commit.as_str()));
}

#[tokio::test]
async fn given_packed_refs_should_resolve_head() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(&tmp.path().join("repo"));
    git(&dir, &["pack-refs", "--all"]);
    assert!(!dir.join(".git/refs/heads/main").exists());
    let (identity, _) = read_identity(&dir, "install", None, None);
    assert_eq!(
        identity.head.as_deref(),
        Some(git(&dir, &["rev-parse", "HEAD"]).as_str())
    );
}

#[tokio::test]
async fn given_a_broken_config_or_no_repository_should_stay_available_with_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let broken = repo(&tmp.path().join("broken"));
    std::fs::write(
        broken.join(".git/config"),
        format!("[remote \"origin\"\n\turl = https://{TOKEN}@github.com/o/r\n"),
    )
    .unwrap();
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let plain = plain.canonical().unwrap();
    let (broken, plain) = (
        register(&engine, &broken).await,
        register(&engine, &plain).await,
    );

    let report = inventory(&engine, InventoryKind::Projects).await;
    for root in [&broken, &plain] {
        let entry = project(&report, root);
        assert!(entry.available, "{root}");
        assert!(
            entry
                .identity
                .project_id
                .as_deref()
                .unwrap()
                .starts_with("l-")
        );
        assert_eq!(entry.identity.remote_key, None);
        assert!(entry.identity.git_identity_error.is_some());
    }
    let error = project(&report, &broken)
        .identity
        .git_identity_error
        .clone()
        .unwrap();
    assert!(error.contains("git config line 1"), "{error}");
    assert!(!error.contains(TOKEN));
    assert_eq!(
        project(&report, &broken).identity.current_branch.as_deref(),
        Some("main")
    );
    assert_eq!(
        project(&report, &plain)
            .identity
            .git_identity_error
            .as_deref(),
        Some("not a git repository")
    );
}

#[tokio::test]
async fn given_a_token_bearing_remote_should_never_send_it() {
    // Logs are checked in tests/git_identity_logs.rs, in a process of its own.
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let dir = repo(&tmp.path().join("repo"));
    set_origin(
        &dir,
        &format!("https://x-access-token:{TOKEN}@github.com/o/r.git"),
    );
    register(&engine, &dir).await;

    let projects =
        serde_json::to_string(&inventory(&engine, InventoryKind::Projects).await).unwrap();
    let worktrees =
        serde_json::to_string(&inventory(&engine, InventoryKind::Worktrees).await).unwrap();
    let push = serde_json::to_string(&engine.project_list().await).unwrap();
    for json in [&projects, &worktrees, &push] {
        assert!(!json.contains(TOKEN), "token leaked: {json}");
        assert!(!json.contains("x-access-token"), "userinfo leaked: {json}");
    }
    assert!(
        projects.contains(r#""remote_url":"https://github.com/o/r.git""#),
        "{projects}"
    );
    assert!(push.contains(r#""remote_key":"github.com/o/r""#), "{push}");
}

#[tokio::test]
async fn given_worktrees_in_the_manifest_should_carry_the_project_id() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let dir = repo(&tmp.path().join("repo"));
    set_origin(&dir, "https://github.com/o/r");
    let root = register(&engine, &dir).await;
    pu_core::manifest::update_manifest(Path::new(&root), |mut m| {
        let wt = pu_core::types::WorktreeEntry {
            id: "wt-1".into(),
            name: "one".into(),
            path: format!("{root}/.pu/worktrees/wt-1"),
            branch: "pu/one".into(),
            base_branch: None,
            parent_worktree_id: None,
            status: pu_core::types::WorktreeStatus::Active,
            agents: Default::default(),
            created_at: chrono::Utc::now(),
            merged_at: None,
            error: None,
        };
        m.worktrees.insert(wt.id.clone(), wt);
        m
    })
    .unwrap();
    let report = inventory(&engine, InventoryKind::Worktrees).await;
    assert_eq!(report.worktrees.len(), 1);
    assert_eq!(
        report.worktrees[0].project_id,
        Some(pu_core::git_identity::project_id("github.com/o/r"))
    );
}

#[tokio::test]
async fn given_a_registry_daemon_should_keep_its_install_id_across_restarts() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.sock.projects.json");
    let first = Engine::with_project_registry(path.clone()).unwrap();
    let id = first.install_id().to_owned();
    assert!(tmp.path().join("install-id").exists());
    let second = Engine::with_project_registry(path).unwrap();
    assert_eq!(second.install_id(), id);
}

#[tokio::test]
async fn given_a_removed_project_should_forget_its_identity_and_watch() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let dir = repo(&tmp.path().join("repo"));
    let root = register(&engine, &dir).await;
    assert!(engine.cached_git_identity(&root).is_some());
    let response = engine
        .handle_request(Request::RemoveProject {
            project_root: root.clone(),
            suspend_agents: false,
        })
        .await;
    assert!(
        matches!(response, Response::ProjectRemoved { .. }),
        "{response:?}"
    );
    // Removal itself forgets it, before any inventory or subscriber.
    assert!(engine.cached_git_identity(&root).is_none());
}

fn entries(push: Response) -> Vec<pu_core::protocol::ProjectIdentityEntry> {
    match push {
        Response::ProjectsChanged {
            projects,
            identities,
        } => {
            let entries = identities.expect("identities pushed");
            let roots: Vec<_> = entries.iter().map(|e| e.project_root.clone()).collect();
            assert_eq!(roots, projects, "identities follow projects");
            entries
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn given_an_identity_change_should_push_identities_but_not_for_a_new_commit_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let dir = repo(&tmp.path().join("repo"));
    let other = repo(&tmp.path().join("other"));
    let root = register(&engine, &dir).await;
    register(&engine, &other).await;
    let pushed = entries(engine.project_list().await);
    assert_eq!(pushed.len(), 2);
    assert!(
        pushed[0]
            .identity
            .project_id
            .as_deref()
            .unwrap()
            .starts_with("l-")
    );

    // Let the registrations' coalesced push (MESH-ISSUE.25) go out first.
    tokio::time::sleep(PUSH_INTERVAL + Duration::from_millis(100)).await;
    let mut pushes = engine.subscribe_projects();
    // A new commit on the same branch: kept in the cache, not pushed.
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while engine.cached_git_identity(&root).unwrap().head.as_deref() != Some(head.as_str()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "head never refreshed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(matches!(
        pushes.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    // A remote: pushed, with the root list unchanged.
    git(&dir, &["remote", "add", "origin", "git@github.com:o/r.git"]);
    tokio::time::timeout(Duration::from_secs(10), pushes.recv())
        .await
        .expect("identity change pushed")
        .unwrap();
    let pushed = entries(engine.project_list().await);
    assert_eq!(
        pushed[0].identity.remote_key.as_deref(),
        Some("github.com/o/r")
    );
    assert_eq!(pushed[0].identity.head.as_deref(), Some(head.as_str()));
}

#[tokio::test]
async fn given_a_global_instead_of_rule_should_key_the_remote_by_its_expansion() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[url \"https://github.com/\"]\n\tinsteadOf = gh:\n",
    )
    .unwrap();
    let mut engine = Engine::new();
    engine.home = Some(home);
    let dir = repo(&tmp.path().join("repo"));
    git(&dir, &["remote", "add", "origin", "gh:o/r"]);
    let root = register(&engine, &dir).await;

    let identity = engine.git_identity(&root).await;
    assert_eq!(identity.remote_key.as_deref(), Some("github.com/o/r"));
    assert_eq!(
        identity.remote_url.as_deref(),
        Some("https://github.com/o/r")
    );
    assert_eq!(
        identity.project_id,
        Some(pu_core::git_identity::project_id("github.com/o/r"))
    );
}

#[tokio::test]
async fn given_a_folder_that_becomes_a_repository_should_rearm_its_watch() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let dir = tmp.path().join("later");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonical().unwrap();
    let mut pushes = engine.subscribe_projects();
    let root = register(&engine, &dir).await;
    assert_eq!(
        engine
            .git_identity(&root)
            .await
            .git_identity_error
            .as_deref(),
        Some("not a git repository")
    );

    // `git init` is seen through the root's own watch...
    git(&dir, &["init", "-q", "-b", "main"]);
    until_identity(&engine, &mut pushes, &root, |i| {
        i.git_identity_error.is_none() && i.current_branch.as_deref() == Some("main")
    })
    .await;
    // ...and the re-armed watch then sees inside `.git`.
    git(&dir, &["checkout", "-q", "-b", "topic"]);
    until_identity(&engine, &mut pushes, &root, |i| {
        i.current_branch.as_deref() == Some("topic")
    })
    .await;
    git(&dir, &["remote", "add", "origin", "https://github.com/o/r"]);
    until_identity(&engine, &mut pushes, &root, |i| {
        i.remote_key.as_deref() == Some("github.com/o/r")
    })
    .await;
}

#[test]
fn given_a_ref_outside_the_git_directory_should_not_resolve_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(&tmp.path().join("repo"));
    let dirs = git_dirs(&dir).unwrap();
    assert!(resolve_ref(&dirs, "refs/heads/main", 0).is_some());
    let outside = tmp.path().join("outside");
    std::fs::write(&outside, format!("{}\n", "a".repeat(40))).unwrap();
    for refname in [
        outside.to_string_lossy().into_owned(),
        "../outside".to_owned(),
        "refs\\heads\\main".to_owned(),
        "C:refs/heads/main".to_owned(),
        "refs//heads/main".to_owned(),
        String::new(),
    ] {
        assert_eq!(resolve_ref(&dirs, &refname, 0), None, "{refname:?}");
    }
}

#[test]
fn given_only_the_head_moving_should_not_count_as_an_identity_change() {
    let on = |branch: Option<&str>, head: &str| ProjectGitIdentity {
        project_id: Some("p-x".into()),
        current_branch: branch.map(str::to_owned),
        head: Some(head.into()),
        ..ProjectGitIdentity::default()
    };
    assert!(same_except_head(
        &on(Some("main"), "a"),
        &on(Some("main"), "b")
    ));
    // A rebase step while detached.
    assert!(same_except_head(&on(None, "a"), &on(None, "b")));
    assert!(!same_except_head(&on(Some("main"), "a"), &on(None, "a")));
    assert!(!same_except_head(
        &on(Some("main"), "a"),
        &on(Some("topic"), "a")
    ));
}

#[test]
fn given_a_project_inside_a_folder_named_refs_should_ignore_index_writes() {
    let root = Path::new("/work/refs/app");
    let dirs = vec![
        (root.to_path_buf(), notify::RecursiveMode::NonRecursive),
        (root.join(".git"), notify::RecursiveMode::NonRecursive),
        (root.join(".git/refs"), notify::RecursiveMode::NonRecursive),
        (
            root.join(".git/refs/heads"),
            notify::RecursiveMode::Recursive,
        ),
    ];
    for noise in [
        ".git/index",
        ".git/ORIG_HEAD",
        "src/main.rs",
        "config",
        "HEAD",
        "refs",
    ] {
        assert!(!is_identity_change(&root.join(noise), &dirs), "{noise}");
    }
    for change in [
        ".git",
        ".git/HEAD",
        ".git/config.lock",
        ".git/packed-refs",
        // When the remote view was fetched (C16), even if no ref moved.
        ".git/FETCH_HEAD",
        ".git/refs/remotes",
        ".git/refs/heads/topic/x",
    ] {
        assert!(is_identity_change(&root.join(change), &dirs), "{change}");
    }
}

#[tokio::test]
async fn given_a_local_path_remote_should_share_an_id_here_but_not_across_installs() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("bare.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    let (first, second) = (repo(&tmp.path().join("a")), repo(&tmp.path().join("b")));
    for dir in [&first, &second] {
        git(dir, &["remote", "add", "origin", &bare.to_string_lossy()]);
    }
    let (a, _) = read_identity(&first, "install-1", None, None);
    let (b, _) = read_identity(&second, "install-1", None, None);
    let (elsewhere, _) = read_identity(&first, "install-2", None, None);
    assert!(a.remote_key.as_deref().unwrap().starts_with("file:"));
    assert!(a.project_id.as_deref().unwrap().starts_with("l-"), "{a:?}");
    assert_eq!(
        a.project_id, b.project_id,
        "one repository on this computer"
    );
    assert_ne!(
        a.project_id, elsewhere.project_id,
        "the same path on another computer is another repository"
    );
}

#[tokio::test]
async fn given_a_reftable_repository_should_report_an_error_not_a_bogus_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(&tmp.path().join("repo"));
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/.invalid\n").unwrap();
    let (identity, _) = read_identity(&dir, "install", None, None);
    assert_eq!(identity.current_branch, None);
    assert_eq!(identity.head, None);
    assert!(
        identity
            .git_identity_error
            .as_deref()
            .is_some_and(|e| e.contains("reftable")),
        "{identity:?}"
    );
}

#[tokio::test]
async fn given_an_included_global_config_should_apply_its_instead_of_but_never_push_instead_of() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".config/git")).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[include]\n\tpath = ~/.config/git/urls\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".config/git/urls"),
        "[url \"https://github.com/\"]\n\tinsteadOf = gh:\n\
         [url \"https://push.example.com/\"]\n\tpushInsteadOf = https://github.com/\n",
    )
    .unwrap();
    let mut engine = Engine::new();
    engine.home = Some(home);
    let dir = repo(&tmp.path().join("repo"));
    git(&dir, &["remote", "add", "origin", "gh:o/r"]);
    let root = register(&engine, &dir).await;

    let identity = engine.git_identity(&root).await;
    assert_eq!(identity.remote_key.as_deref(), Some("github.com/o/r"));
    assert_eq!(
        identity.remote_url.as_deref(),
        Some("https://github.com/o/r"),
        "pushInsteadOf is for pushing, not naming"
    );
}

#[tokio::test]
async fn given_a_token_in_any_scheme_should_never_reach_inventory_push_or_error() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let forms = [
        "https://u:{T}@github.com/o/r",
        "https://{T}@github.com/o/r",
        "http://u:{T}@example.com:8080/o/r",
        "persistent-https://{T}@host.example/o/r",
        "foo+https://u:{T}@host.example/o/r",
        "ftp://u:{T}@example.com/o/r",
        "gcrypt::https://u:{T}@github.com/o/r",
        "hg::https://{T}@hg.example.com/r",
        "ssh://git:{T}@example.com/o/r",
        "git://git:{T}@example.com/o/r",
        "git:{T}@github.com:o/r",
        "file://u:{T}@host/srv/r",
        "user:to/{T}@host:o/r",
        "ssh://us/er:{T}@host/o/r",
        "weird::thing::https://{T}@host/o/r",
    ];
    let mut roots = Vec::new();
    for (index, form) in forms.iter().enumerate() {
        let dir = repo(&tmp.path().join(format!("r{index}")));
        git(
            &dir,
            &["remote", "add", "origin", &form.replace("{T}", TOKEN)],
        );
        roots.push(register(&engine, &dir).await);
    }
    let projects =
        serde_json::to_string(&inventory(&engine, InventoryKind::Projects).await).unwrap();
    let push = serde_json::to_string(&engine.project_list().await).unwrap();
    for json in [&projects, &push] {
        assert!(!json.contains(TOKEN), "token leaked: {json}");
    }
    for (root, form) in roots.iter().zip(forms) {
        let identity = engine.git_identity(root).await;
        let shown = format!("{identity:?}");
        assert!(!shown.contains(TOKEN), "{form}: {shown}");
        assert!(!shown.contains("u:"), "{form}: userinfo kept in {shown}");
    }
}

#[tokio::test]
async fn given_a_repository_include_under_home_should_apply_its_instead_of() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("urls.inc"),
        "[url \"https://github.com/\"]\n\tinsteadOf = gh:\n",
    )
    .unwrap();
    let dir = repo(&tmp.path().join("repo"));
    git(&dir, &["config", "include.path", "~/urls.inc"]);
    git(&dir, &["remote", "add", "origin", "gh:o/r"]);
    let (identity, _) = read_identity(&dir, "install", None, Some(&home));
    assert_eq!(identity.remote_key.as_deref(), Some("github.com/o/r"));
}

#[tokio::test]
async fn given_a_home_relative_local_remote_should_key_it_under_home_for_every_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bare = home.join("bare.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    let home = home.canonical().unwrap();
    let (first, second) = (repo(&tmp.path().join("a")), repo(&tmp.path().join("b")));
    for dir in [&first, &second] {
        git(dir, &["remote", "add", "origin", "~/bare.git"]);
    }
    let (a, _) = read_identity(&first, "install", None, Some(&home));
    let (b, _) = read_identity(&second, "install", None, Some(&home));
    let expected = pu_core::git_identity::local_remote_key(
        &home.join("bare.git").canonical().unwrap().to_string_lossy(),
    );
    assert_eq!(a.remote_key.as_deref(), Some(expected.as_str()));
    assert_eq!(a.project_id, b.project_id);
}

#[tokio::test]
async fn given_an_init_default_branch_the_repository_lacks_should_use_the_current_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[init]\n\tdefaultBranch = master\n",
    )
    .unwrap();
    let dir = repo(&tmp.path().join("repo"));
    let global = global_config(Some(&home));
    let (identity, _) = read_identity(&dir, "install", global.as_ref(), Some(&home));
    assert_eq!(identity.default_branch.as_deref(), Some("main"));

    // With that branch present, it is the default.
    git(&dir, &["branch", "master"]);
    let (identity, _) = read_identity(&dir, "install", global.as_ref(), Some(&home));
    assert_eq!(identity.default_branch.as_deref(), Some("master"));
}

#[test]
fn given_a_read_that_timed_out_or_panicked_should_report_no_project_id_and_watch_the_root() {
    // C1 Rev 2.1.2: never a substitute l- ID, so clients keep the last
    // identity instead of moving the checkout into a project of its own.
    let (identity, watch) = fallback_identity("/work/repo", "git identity read failed");
    assert_eq!(identity.project_id, None);
    assert_eq!(
        identity.git_identity_error.as_deref(),
        Some("git identity read failed")
    );
    assert_eq!(watch.dirs.len(), 1);
}

#[tokio::test]
async fn given_a_plain_codecommit_remote_should_report_a_project_id() {
    // MESH-ISSUE.2: the region comes from the AWS profile, not the URL.
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let checkout = repo(&tmp.path().join("app"));
    git(
        &checkout,
        &["remote", "add", "origin", "codecommit://MyRepo"],
    );
    let root = register(&engine, &checkout).await;

    let report = inventory(&engine, InventoryKind::Projects).await;
    let identity = &project(&report, &root).identity;
    assert_eq!(identity.remote_key.as_deref(), Some("codecommit/myrepo"));
    assert_eq!(identity.remote_url.as_deref(), Some("codecommit://MyRepo"));
    assert_eq!(
        identity.project_id,
        Some(pu_core::git_identity::project_id("codecommit/myrepo"))
    );
    assert_eq!(identity.git_identity_error, None);
}

// --- Upstream divergence (MESH-DIVERGE, C16) ---

/// A bare `origin` with one commit on `main`, a clone of it at `app`
/// tracking `origin/main`, and a second clone at `other` to push from.
fn tracked_clone(tmp: &Path) -> (PathBuf, PathBuf) {
    let seed = repo(&tmp.join("seed"));
    git(tmp, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    let origin = tmp.join("origin.git").canonical().unwrap();
    let origin = origin.to_string_lossy().into_owned();
    git(&seed, &["push", "-q", &origin, "main"]);
    git(tmp, &["clone", "-q", &origin, "app"]);
    git(tmp, &["clone", "-q", &origin, "other"]);
    (
        tmp.join("app").canonical().unwrap(),
        tmp.join("other").canonical().unwrap(),
    )
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
}

fn upstream(identity: &ProjectGitIdentity) -> Option<(String, u32, u32)> {
    identity
        .upstream
        .as_ref()
        .map(|u| (u.upstream_ref.clone(), u.ahead, u.behind))
}

#[tokio::test]
async fn given_a_tracked_branch_should_report_ahead_behind_and_when_it_was_fetched() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, other) = tracked_clone(tmp.path());
    let root = register(&engine, &app).await;
    let mut pushes = engine.subscribe_projects();

    let report = inventory(&engine, InventoryKind::Projects).await;
    let identity = &project(&report, &root).identity;
    assert_eq!(upstream(identity), Some(("origin/main".into(), 0, 0)));
    assert_eq!(
        identity.upstream.as_ref().unwrap().fetched_at_ms,
        None,
        "a fresh clone was never fetched"
    );

    // A local commit is pushed: ahead moved.
    commit(&app, "local");
    until_identity(&engine, &mut pushes, &root, |i| {
        upstream(i) == Some(("origin/main".into(), 1, 0))
    })
    .await;

    // The remote moves on; nothing changes until a fetch (never by the daemon).
    commit(&other, "remote 1");
    commit(&other, "remote 2");
    git(&other, &["push", "-q", "origin", "main"]);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        upstream(&engine.cached_git_identity(&root).unwrap()),
        Some(("origin/main".into(), 1, 0)),
        "the daemon never fetches"
    );
    let before_fetch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    git(&app, &["fetch", "-q"]);
    let identity = until_identity(&engine, &mut pushes, &root, |i| {
        upstream(i) == Some(("origin/main".into(), 1, 2))
    })
    .await;
    let fetched_at = identity.upstream.unwrap().fetched_at_ms.expect("fetched");
    // File times can be coarser than the clock.
    assert!(
        fetched_at + 2_000 >= before_fetch,
        "{fetched_at} vs {before_fetch}"
    );
}

#[tokio::test]
async fn given_no_upstream_a_detached_head_or_an_unborn_branch_should_report_none() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    // A remote-tracking ref alone is not an upstream: main does not track it.
    let untracked = repo(&tmp.path().join("untracked"));
    set_origin(&untracked, "https://github.com/o/r");
    let root = register(&engine, &app).await;
    let untracked_root = register(&engine, &untracked).await;
    let mut pushes = engine.subscribe_projects();

    let report = inventory(&engine, InventoryKind::Projects).await;
    assert!(project(&report, &root).identity.upstream.is_some());
    assert_eq!(project(&report, &untracked_root).identity.upstream, None);

    git(&app, &["checkout", "-q", "--detach"]);
    let detached =
        until_identity(&engine, &mut pushes, &root, |i| i.current_branch.is_none()).await;
    assert_eq!(detached.upstream, None, "detached");

    git(&app, &["checkout", "-q", "main"]);
    until_identity(&engine, &mut pushes, &root, |i| i.upstream.is_some()).await;

    git(&app, &["checkout", "-q", "--orphan", "fresh"]);
    let unborn = until_identity(&engine, &mut pushes, &root, |i| {
        i.current_branch.as_deref() == Some("fresh")
    })
    .await;
    assert_eq!(unborn.head, None);
    assert_eq!(unborn.upstream, None, "unborn");
}

#[cfg(unix)]
#[tokio::test]
async fn given_an_upstream_read_that_hangs_the_identity_should_be_read_without_upstream() {
    // Gate review #2: `rev-list` blocks opening the object alternates (here
    // a FIFO, as a dead network mount would). The upstream read gives up at
    // its own deadline; the identity keeps its project ID and no error.
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    // HEAD and its upstream differ, so the counts need rev-list.
    commit(&app, "local");
    let alternates = app.join(".git/objects/info/alternates");
    let status = std::process::Command::new("mkfifo")
        .arg(&alternates)
        .status()
        .unwrap();
    assert!(status.success());

    // The read itself costs one upstream deadline, no more. Timed on its
    // own: registration also arms the file watch, whose cost is the host's
    // load, not the upstream's (MESH-ISSUE.32).
    let started = std::time::Instant::now();
    let (direct, _) = read_identity(&app, "install", None, None);
    let took = started.elapsed();
    assert_eq!(direct.upstream, None, "the slow upstream is dropped");
    assert!(
        took < UPSTREAM_READ_TIMEOUT + Duration::from_millis(900),
        "within the upstream deadline: {took:?}"
    );

    // Through the engine, the read finishes inside its own timeout: one
    // that ran out would have no project ID.
    let root = register(&engine, &app).await;
    let report = inventory(&engine, InventoryKind::Projects).await;
    let identity = &project(&report, &root).identity;
    assert!(identity.project_id.is_some(), "{identity:?}");
    assert_eq!(identity.git_identity_error, None);
    assert_eq!(identity.current_branch.as_deref(), Some("main"));
    assert_eq!(identity.upstream, None, "the slow upstream is dropped");
    // Unblocked, the next read (a commit) has its upstream again.
    std::fs::remove_file(&alternates).unwrap();
    commit(&app, "local 2");
    until_cached(&engine, &root, |i| {
        upstream(i) == Some(("origin/main".into(), 2, 0))
    })
    .await;
}

/// The upstream count runs out of time, at registration and then after a
/// change, and what held it up clears with nothing in `.git` changing:
/// ahead and behind come back by themselves.
#[cfg(unix)]
#[tokio::test]
async fn given_an_upstream_read_that_ran_out_of_time_should_read_it_again_unprompted() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    commit(&app, "local 1");
    let first = git(&app, &["rev-parse", "HEAD"]);
    commit(&app, "local 2");
    let second = git(&app, &["rev-parse", "HEAD"]);
    let branch = app.join(".git/refs/heads/main");
    std::fs::write(&branch, format!("{first}\n")).unwrap();
    // `rev-list` blocks opening this FIFO, and so would `git commit`: the
    // change below is written by hand. The FIFO's folder isn't watched.
    let alternates = app.join(".git/objects/info/alternates");
    let block = || {
        let made = std::process::Command::new("mkfifo")
            .arg(&alternates)
            .status()
            .unwrap();
        assert!(made.success());
    };

    block();
    let root = register(&engine, &app).await;
    let late = kept_identity(&engine, &root).await;
    assert_eq!(late.head.as_ref(), Some(&first));
    assert_eq!(late.upstream, None, "the slow upstream is dropped");
    std::fs::remove_file(&alternates).unwrap();
    until_cached(&engine, &root, |i| {
        upstream(i) == Some(("origin/main".into(), 1, 0))
    })
    .await;

    block();
    std::fs::write(&branch, format!("{second}\n")).unwrap();
    until_cached(&engine, &root, |i| {
        i.head.as_ref() == Some(&second) && i.upstream.is_none()
    })
    .await;
    std::fs::remove_file(&alternates).unwrap();
    until_cached(&engine, &root, |i| {
        upstream(i) == Some(("origin/main".into(), 2, 0))
    })
    .await;
}

#[test]
fn given_more_attempts_should_wait_longer_up_to_a_limit() {
    let waits = [0, 1, 2, 8, 9, 40, u32::MAX].map(|attempt| retry_wait(attempt).as_secs());
    assert_eq!(waits, [1, 2, 4, 256, 300, 300, 300]);
}

// Multi-threaded: the test thread blocks in `git commit` (slow on Windows),
// and the recorder must stamp each push as it arrives meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_upstream_changes_in_a_burst_should_push_at_most_once_a_second() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    let root = register(&engine, &app).await;
    // Past the registration's push, so the first change leads (MESH-ISSUE.25).
    tokio::time::sleep(PUSH_INTERVAL + Duration::from_millis(100)).await;
    // Timestamped as they arrive, not when the test gets round to them.
    let mut pushes = engine.subscribe_projects();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let recorder = {
        let sent = sent.clone();
        tokio::spawn(async move {
            while pushes.recv().await.is_ok() {
                sent.lock().unwrap().push(tokio::time::Instant::now());
            }
        })
    };

    // Three commits, each read on its own (past the 200 ms read debounce),
    // so each is an upstream change of its own.
    for n in 1..=3u32 {
        commit(&app, &format!("local {n}"));
        until_cached(&engine, &root, |i| {
            upstream(i).is_some_and(|(_, ahead, _)| ahead == n)
        })
        .await;
    }
    // The last push may still be waiting for its slot.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    recorder.abort();
    let sent = sent.lock().unwrap().clone();
    assert!(sent.len() >= 2, "every change is pushed: {}", sent.len());
    for pair in sent.windows(2) {
        assert!(
            pair[1] - pair[0] >= Duration::from_millis(950),
            "pushes {:?} apart",
            pair[1] - pair[0]
        );
    }
    assert_eq!(
        upstream(&engine.cached_git_identity(&root).unwrap()),
        Some(("origin/main".into(), 3, 0))
    );
}

/// `root`'s cached identity once the watch has re-read it to `done`.
async fn refreshed_until(
    engine: &Engine,
    root: &str,
    done: impl Fn(&ProjectGitIdentity) -> bool,
) -> ProjectGitIdentity {
    until_cached(engine, root, &done).await;
    engine.cached_git_identity(root).unwrap()
}

/// `root`'s identity once a read of it has been kept. The registration's own
/// read is reported but not kept when it outruns its deadline (a loaded
/// Windows runner, MESH-ISSUE.41); the daemon's next caller reads again, and
/// so does this, as inventory would.
async fn kept_identity(engine: &Engine, root: &str) -> ProjectGitIdentity {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let read = engine.git_identity(root).await;
        if let Some(kept) = engine.cached_git_identity(root) {
            return kept;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no read of {root} was kept: {read:?}"
        );
    }
}

/// Waits for the cached identity of `root` to satisfy `done`, without
/// taking pushes off a receiver.
async fn until_cached(engine: &Engine, root: &str, done: impl Fn(&ProjectGitIdentity) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !engine.cached_git_identity(root).is_some_and(|i| done(&i)) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "identity of {root} never changed: {:?}",
            engine.cached_git_identity(root)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn given_only_the_fetch_time_moving_should_count_as_a_change_to_push() {
    // C16 Rev 2.3.1: a fetch that moved nothing still freshens "as of".
    let with = |ahead: u32, fetched_at_ms: Option<u64>| ProjectGitIdentity {
        project_id: Some("p-x".into()),
        current_branch: Some("main".into()),
        head: Some("a".into()),
        upstream: Some(UpstreamStatus {
            upstream_ref: "origin/main".into(),
            ahead,
            behind: 0,
            fetched_at_ms,
            gone: false,
        }),
        ..ProjectGitIdentity::default()
    };
    assert!(!same_except_head(&with(0, None), &with(0, Some(5))));
    assert!(!same_except_head(&with(0, Some(5)), &with(1, Some(5))));
    let moved = ProjectGitIdentity {
        head: Some("b".into()),
        ..with(0, Some(5))
    };
    assert!(same_except_head(&with(0, Some(5)), &moved));
    let none = ProjectGitIdentity {
        upstream: None,
        ..with(0, None)
    };
    assert!(!same_except_head(&none, &with(0, None)));
}

#[tokio::test]
async fn given_a_fetch_that_moves_nothing_should_push_the_new_fetch_time() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    let root = register(&engine, &app).await;
    let mut pushes = engine.subscribe_projects();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recorder = {
        let count = count.clone();
        tokio::spawn(async move {
            while pushes.recv().await.is_ok() {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        })
    };

    git(&app, &["fetch", "-q"]);
    let fetched = refreshed_until(&engine, &root, |i| {
        i.upstream
            .as_ref()
            .is_some_and(|u| u.fetched_at_ms.is_some())
    })
    .await;
    assert_eq!(upstream(&fetched), Some(("origin/main".into(), 0, 0)));
    // Pushed, not only cached (its slot may be up to a second away).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while count.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "a fetch-time change is pushed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    recorder.abort();
}

#[test]
fn given_branch_config_the_upstream_should_resolve_as_git_does_without_a_process() {
    let config = GitConfig::parse(
        "[remote \"origin\"]\n\turl = https://h/o/r\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
         [remote \"fork\"]\n\turl = https://h/f/r\n\tfetch = ^refs/heads/skip\n\tfetch = +refs/heads/*:refs/remotes/mine/*\n\
         [branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n\
         [branch \"topic\"]\n\tremote = fork\n\tmerge = refs/heads/feature/x\n\
         [branch \"local\"]\n\tremote = .\n\tmerge = refs/heads/main\n\
         [branch \"nofetch\"]\n\tremote = https://h/o/r\n\tmerge = refs/heads/main\n\
         [branch \"bare\"]\n\tremote = origin\n",
    )
    .unwrap();
    let of = |branch: &str| upstream_of(&config, branch);
    assert_eq!(
        of("main"),
        Some(("refs/remotes/origin/main".into(), "origin/main".into()))
    );
    assert_eq!(
        of("topic"),
        Some((
            "refs/remotes/mine/feature/x".into(),
            "mine/feature/x".into()
        ))
    );
    assert_eq!(of("local"), Some(("refs/heads/main".into(), "main".into())));
    assert_eq!(of("nofetch"), None, "a URL remote has no tracking refs");
    assert_eq!(of("bare"), None, "no merge");
    assert_eq!(of("absent"), None);
}

#[tokio::test]
async fn given_a_gone_upstream_should_report_it_gone_with_no_counts() {
    // C16 Rev 2.3.2 (MESH-ISSUE.26): branch.main.merge is still set but the
    // tracking ref was pruned (the remote branch deleted after a merge).
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    commit(&app, "local");
    let root = register(&engine, &app).await;
    let before = kept_identity(&engine, &root).await.upstream.unwrap();
    assert_eq!((before.ahead, before.gone), (1, false));

    git(&app, &["update-ref", "-d", "refs/remotes/origin/main"]);
    git(&app, &["pack-refs", "--all"]);
    let identity = refreshed_until(&engine, &root, |i| {
        i.upstream.as_ref().is_some_and(|u| u.gone)
    })
    .await;
    let upstream = identity.upstream.clone().unwrap();
    assert_eq!(upstream.upstream_ref, "origin/main");
    assert_eq!((upstream.ahead, upstream.behind), (0, 0));
    assert!(identity.project_id.is_some());
    assert_eq!(identity.git_identity_error, None);

    // No upstream configured at all stays None, not gone.
    git(&app, &["branch", "--unset-upstream"]);
    let identity = refreshed_until(&engine, &root, |i| i.upstream.is_none()).await;
    assert_eq!(identity.upstream, None);
}

#[cfg(unix)]
#[tokio::test]
async fn given_the_same_head_and_upstream_the_counts_should_be_reused_without_rev_list() {
    // C16 Rev 2.3.1: rev-list runs only when the (HEAD, upstream) pair
    // changed. With rev-list blocked (a FIFO alternates), a read for the
    // same pair still has its counts.
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    commit(&app, "local");
    let root = register(&engine, &app).await;
    assert_eq!(
        upstream(&kept_identity(&engine, &root).await),
        Some(("origin/main".into(), 1, 0))
    );
    let alternates = app.join(".git/objects/info/alternates");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&alternates)
            .status()
            .unwrap()
            .success()
    );

    // Something else changes (a fetch time), not the pair.
    assert_eq!(
        engine
            .cached_git_identity(&root)
            .unwrap()
            .upstream
            .unwrap()
            .fetched_at_ms,
        None
    );
    std::fs::write(app.join(".git/FETCH_HEAD"), "").unwrap();
    let identity = refreshed_until(&engine, &root, |i| {
        i.upstream
            .as_ref()
            .is_some_and(|u| u.fetched_at_ms.is_some())
    })
    .await;
    assert_eq!(upstream(&identity), Some(("origin/main".into(), 1, 0)));
    std::fs::remove_file(&alternates).unwrap();
}

// Multi-threaded: the test thread blocks in `git commit` (slow on Windows),
// and the recorder must stamp each push as it arrives meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_changes_in_several_roots_at_once_the_daemon_should_push_at_most_once_a_second() {
    // MESH-ISSUE.25: the limit is per daemon, not per root, so N checkouts
    // changing together cost one push a second, not N.
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let mut roots = Vec::new();
    for n in 0..3 {
        let dir = tmp.path().join(format!("c{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        let (app, _) = tracked_clone(&dir);
        roots.push((app.clone(), register(&engine, &app).await));
    }
    let mut pushes = engine.subscribe_projects();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let recorder = {
        let sent = sent.clone();
        tokio::spawn(async move {
            while pushes.recv().await.is_ok() {
                sent.lock().unwrap().push(tokio::time::Instant::now());
            }
        })
    };

    for (app, _) in &roots {
        commit(app, "local");
    }
    for (_, root) in &roots {
        until_cached(&engine, root, |i| {
            upstream(i).is_some_and(|(_, ahead, _)| ahead == 1)
        })
        .await;
    }
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    recorder.abort();
    let sent = sent.lock().unwrap().clone();
    assert!(!sent.is_empty(), "the changes are pushed");
    assert!(sent.len() <= 3, "{}", sent.len());
    for pair in sent.windows(2) {
        assert!(
            pair[1] - pair[0] >= Duration::from_millis(950),
            "pushes {:?} apart",
            pair[1] - pair[0]
        );
    }
}

#[tokio::test]
async fn given_a_registration_push_right_after_a_watch_push_they_should_be_a_second_apart() {
    // C16 Rev 2.3.1: registration pushes through the watch's limiter, now
    // the daemon's coalesced push (MESH-ISSUE.25).
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let (app, _) = tracked_clone(tmp.path());
    let root = register(&engine, &app).await;
    // Past the registration's own push: the first change goes out at once
    // (leading edge), the second a second later.
    tokio::time::sleep(PUSH_INTERVAL + Duration::from_millis(100)).await;
    let mut pushes = engine.subscribe_projects();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let recorder = {
        let sent = sent.clone();
        tokio::spawn(async move {
            while pushes.recv().await.is_ok() {
                sent.lock().unwrap().push(tokio::time::Instant::now());
            }
        })
    };
    engine.push_identity_change(&root);
    engine.push_identity_change(&root);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    recorder.abort();
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[1] - sent[0] >= Duration::from_millis(950), "{sent:?}");
}

#[tokio::test]
async fn given_a_remote_should_report_the_repository_name_in_its_original_case() {
    // C1 Rev 2.1.2: titles use repo_name; the key lowercases GitHub paths.
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let checkout = repo(&tmp.path().join("app"));
    set_origin(&checkout, "git@github.com:2witstudios/PurePoint.git");
    let local = repo(&tmp.path().join("local"));
    let root = register(&engine, &checkout).await;
    let local_root = register(&engine, &local).await;

    let report = inventory(&engine, InventoryKind::Projects).await;
    let identity = &project(&report, &root).identity;
    assert_eq!(identity.repo_name.as_deref(), Some("PurePoint"));
    assert_eq!(
        identity.remote_key.as_deref(),
        Some("github.com/2witstudios/purepoint")
    );
    assert_eq!(project(&report, &local_root).identity.repo_name, None);
}

/// MESH-ISSUE.24: a project-scoped grant covers a peer's request on that
/// project, identified by its C1 project ID, and nothing on another project
/// or a root this computer has not registered.
#[tokio::test]
async fn given_a_project_scoped_grant_should_cover_only_that_project() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let scoped = repo(&tmp.path().join("scoped"));
    set_origin(&scoped, "git@github.com:owner/scoped.git");
    let other = repo(&tmp.path().join("other"));
    set_origin(&other, "git@github.com:owner/other.git");
    let (scoped, other) = (
        register(&engine, &scoped).await,
        register(&engine, &other).await,
    );
    let report = inventory(&engine, InventoryKind::Projects).await;
    let project_id = project(&report, &scoped)
        .identity
        .project_id
        .clone()
        .unwrap();

    let list = |root: &str| Request::ListTemplates {
        project_root: root.into(),
    };
    let granted = |response: &Response| !matches!(response, Response::Error { code, .. } if code == crate::principal::NOT_GRANTED);
    let unregistered = tmp.path().join("nowhere").to_string_lossy().into_owned();
    // The operation's own grant, and that of an action that needs it.
    let mesh = crate::test_helpers::TestMesh::read_only();
    mesh.install(&engine);
    for op in ["list_templates", "conversation_submit"] {
        let peer = mesh.peer(op, &[]);
        let before = engine.handle_request_as(&peer, list(&scoped)).await;
        assert!(!granted(&before), "{op}: {before:?}");
        mesh.grant(&peer, &[op], Some(vec![project_id.clone()]));
        let on_scoped = engine.handle_request_as(&peer, list(&scoped)).await;
        assert!(granted(&on_scoped), "{op}: {on_scoped:?}");
        let on_other = engine.handle_request_as(&peer, list(&other)).await;
        assert!(!granted(&on_other), "{op}: {on_other:?}");
        let on_unregistered = engine.handle_request_as(&peer, list(&unregistered)).await;
        assert!(!granted(&on_unregistered), "{op}: {on_unregistered:?}");
    }
}
