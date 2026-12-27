use super::*;

#[test]
fn exclusive_layout_creation_falls_back_without_links_and_preserves_an_existing_file() {
    use std::io::ErrorKind;
    let dir = tempfile::tempdir().unwrap();
    let temporary = dir.path().join("complete");
    let target = dir.path().join("workspaces.json");
    let unsupported = |_: &Path, _: &Path| Err(ErrorKind::Unsupported.into());
    std::fs::write(&temporary, b"first").unwrap();
    assert_eq!(
        publish_exclusive(&temporary, &target, false, unsupported)
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    publish_exclusive(&temporary, &target, true, unsupported).unwrap();
    std::fs::write(&temporary, b"second").unwrap();
    assert_eq!(
        publish_exclusive(&temporary, &target, true, unsupported)
            .unwrap_err()
            .kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"first");
}
use pu_core::canon::CanonicalPath;
use tempfile::TempDir;

/// An engine with one registered (initialized, git-backed) project, plus a
/// sibling directory outside every allowed root.
async fn setup() -> (Engine, TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let root = base.join("project");
    let outside = base.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    git(&root, &["init", "-q"]);
    let engine = Engine::new();
    engine
        .login_env
        .set(vec![(
            "PATH".into(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
        )])
        .unwrap();
    let init = engine
        .handle_request(Request::Init {
            project_root: path_string(&root),
        })
        .await;
    assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
    (engine, tmp, root, outside)
}

fn git(dir: &Path, args: &[&str]) {
    let status = pu_core::git_env::git()
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// Expected wire spelling: the stored form (WIN-3.11), so `join("a/b")`
/// compares equal to the engine's separators on Windows.
fn p(path: &Path) -> String {
    path_string(&pu_core::canon::normalize(path))
}

fn assert_error(response: Response, expected: &str) {
    match response {
        Response::Error { code, .. } => assert_eq!(code, expected),
        other => panic!("expected {expected} error, got {other:?}"),
    }
}

fn b64(data: &[u8]) -> String {
    BASE64_STANDARD.encode(data)
}

// --- Path confinement ---

#[tokio::test(flavor = "current_thread")]
async fn given_dot_dot_escape_should_refuse_path() {
    let (engine, _tmp, root, _outside) = setup().await;
    let escape = format!("{}/../outside/secret.txt", p(&root));
    let resp = engine
        .handle_request(Request::FsRead {
            path: escape,
            max_bytes: 100,
        })
        .await;
    assert_error(resp, "path_not_allowed");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_symlink_escape_should_refuse_read_and_write() {
    let (engine, _tmp, root, outside) = setup().await;
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    let resp = engine
        .handle_request(Request::FsRead {
            path: p(&root.join("link/secret.txt")),
            max_bytes: 100,
        })
        .await;
    assert_error(resp, "path_not_allowed");

    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&root.join("link/new.txt")),
            data_base64: b64(b"x"),
            expected_modified_ms: None,
            create_dirs: false,
        })
        .await;
    assert_error(resp, "path_not_allowed");
    assert!(!outside.join("new.txt").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_dangling_symlink_to_outside_should_refuse_write() {
    let (engine, _tmp, root, outside) = setup().await;
    let target = outside.join("created.txt");
    std::os::unix::fs::symlink(&target, root.join("dangling")).unwrap();
    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&root.join("dangling")),
            data_base64: b64(b"x"),
            expected_modified_ms: None,
            create_dirs: false,
        })
        .await;
    assert_error(resp, "path_not_allowed");
    assert!(!target.exists());
}

#[tokio::test(flavor = "current_thread")]
async fn given_unregistered_or_relative_path_should_refuse_it() {
    let (engine, _tmp, _root, outside) = setup().await;
    for path in [p(&outside), "project/file.txt".to_string()] {
        let resp = engine
            .handle_request(Request::FsList {
                path,
                recursive: false,
                include_hidden: true,
                max_entries: 10,
                directories_only: false,
            })
            .await;
        assert_error(resp, "path_not_allowed");
    }
    let resp = engine
        .handle_request(Request::FsStat {
            path: p(&outside.join("secret.txt")),
        })
        .await;
    assert_error(resp, "path_not_allowed");
}

fn register_worktree(root: &Path, id: &str, path: &Path) {
    let mut m = manifest::read_manifest(root).unwrap();
    m.worktrees.insert(
        id.into(),
        pu_core::types::WorktreeEntry {
            id: id.into(),
            name: id.into(),
            path: p(path),
            branch: format!("pu/{id}"),
            base_branch: None,
            parent_worktree_id: None,
            status: pu_core::types::WorktreeStatus::Active,
            agents: Default::default(),
            created_at: chrono::Utc::now(),
            merged_at: None,
            error: None,
        },
    );
    std::fs::write(
        pu_core::paths::manifest_path(root),
        serde_json::to_string(&m).unwrap(),
    )
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn given_manifest_worktree_outside_worktrees_dir_should_refuse_it() {
    let (engine, tmp, root, outside) = setup().await;
    let wt_dir = tmp.path().canonical().unwrap().join("elsewhere-wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(wt_dir.join("a.txt"), "wt").unwrap();
    register_worktree(&root, "wt-x", &wt_dir);
    // A tampered manifest must not widen confinement to `/` or the home dir.
    register_worktree(&root, "wt-root", Path::new("/"));
    register_worktree(&root, "wt-parent", tmp.path());
    for path in [wt_dir.join("a.txt"), outside.join("secret.txt")] {
        let resp = engine
            .handle_request(Request::FsRead {
                path: p(&path),
                max_bytes: 100,
            })
            .await;
        assert_error(resp, "path_not_allowed");
    }
}

#[test]
fn given_worktree_candidates_should_trust_only_children_of_the_worktree_home() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let project = base.join("project");
    let home = base.join("home");
    let worktrees = home.join(".pu/worktrees/project-12345678");
    let wt = worktrees.join("wt-a");
    let legacy = project.join(".pu/worktrees/wt-old");
    let other_project = home.join(".pu/worktrees/other-87654321/wt-b");
    for dir in [&wt, &legacy, &other_project] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let trust = |path: &Path| trusted_worktree(path, &worktrees, &project, Some(&home));
    assert_eq!(trust(&wt), Some(wt.clone()));
    assert_eq!(trust(&worktrees), None);
    assert_eq!(trust(&project), None);
    assert_eq!(trust(&home), None);
    assert_eq!(trust(Path::new("/")), None);
    assert_eq!(trust(&base), None);
    // Nowhere else, not the old in-project folder nor another project's home.
    assert_eq!(trust(&legacy), None);
    assert_eq!(trust(&other_project), None);
    // `..` inside the recorded path resolves before the check.
    assert_eq!(trust(&wt.join("../../..")), None);
    // A home that is itself `/` (symlinked) cannot vouch for ancestors.
    assert_eq!(
        trusted_worktree(&base, Path::new("/"), &project, Some(&home)),
        None
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_worktree_inside_worktrees_dir_should_allow_it() {
    let (engine, _tmp, root, _outside) = setup().await;
    let wt_dir = pu_core::worktree_layout::new_worktree_path(&root, "wt-y").unwrap();
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(wt_dir.join("a.txt"), "wt").unwrap();
    register_worktree(&root, "wt-y", &wt_dir);
    let resp = engine
        .handle_request(Request::FsRead {
            path: p(&wt_dir.join("a.txt")),
            max_bytes: 100,
        })
        .await;
    assert!(matches!(resp, Response::FsReadResult { .. }), "{resp:?}");
}

// --- Stat / read ---

#[tokio::test(flavor = "current_thread")]
async fn given_missing_file_in_project_should_stat_as_not_existing() {
    let (engine, _tmp, root, _outside) = setup().await;
    let resp = engine
        .handle_request(Request::FsStat {
            path: p(&root.join("nope/missing.txt")),
        })
        .await;
    match resp {
        Response::FsStatResult { exists, is_dir, .. } => {
            assert!(!exists);
            assert!(!is_dir);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_file_over_max_bytes_should_return_truncated_prefix() {
    let (engine, _tmp, root, _outside) = setup().await;
    let file = root.join("big.txt");
    std::fs::write(&file, "0123456789").unwrap();
    let resp = engine
        .handle_request(Request::FsRead {
            path: p(&file),
            max_bytes: 4,
        })
        .await;
    match resp {
        Response::FsReadResult {
            path,
            data_base64,
            size,
            truncated,
            ..
        } => {
            assert_eq!(path, p(&file));
            assert_eq!(BASE64_STANDARD.decode(data_base64).unwrap(), b"0123");
            assert_eq!(size, 10);
            assert!(truncated);
        }
        other => panic!("unexpected {other:?}"),
    }
    let resp = engine
        .handle_request(Request::FsRead {
            path: p(&file),
            max_bytes: 10,
        })
        .await;
    assert!(matches!(
        resp,
        Response::FsReadResult {
            truncated: false,
            ..
        }
    ));
}

// --- Write ---

#[tokio::test(flavor = "current_thread")]
async fn given_huge_max_bytes_should_clamp_read_to_cap() {
    let (engine, _tmp, root, _outside) = setup().await;
    let file = root.join("big.bin");
    std::fs::write(&file, vec![b'x'; FS_READ_MAX_BYTES as usize + 1]).unwrap();
    let resp = engine
        .handle_request(Request::FsRead {
            path: p(&file),
            max_bytes: u64::MAX,
        })
        .await;
    match resp {
        Response::FsReadResult {
            data_base64,
            size,
            truncated,
            ..
        } => {
            assert_eq!(size, FS_READ_MAX_BYTES + 1);
            assert!(truncated);
            let data = BASE64_STANDARD.decode(data_base64).unwrap();
            assert_eq!(data.len() as u64, FS_READ_MAX_BYTES);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_expected_missing_file_should_create_once_and_preserve_concurrent_content() {
    let (engine, _tmp, root, _outside) = setup().await;
    let file = root.join("new.txt");
    let write = |content: &'static [u8]| {
        engine.handle_request(Request::FsWrite {
            path: p(&file),
            data_base64: b64(content),
            expected_modified_ms: Some(-1),
            create_dirs: false,
        })
    };

    let (first, second) = tokio::join!(write(b"first"), write(b"second"));
    if matches!(first, Response::FsWriteResult { .. }) {
        assert_error(second, "conflict");
        assert_eq!(std::fs::read(&file).unwrap(), b"first");
    } else {
        assert_error(first, "conflict");
        assert!(
            matches!(second, Response::FsWriteResult { .. }),
            "{second:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
    }
    assert!(std::fs::read_dir(&root).unwrap().all(|entry| {
        let name = entry.unwrap().file_name();
        !name.to_string_lossy().starts_with(".new.txt.pu-write-")
    }));
}

#[tokio::test(flavor = "current_thread")]
async fn given_simultaneous_layout_writes_should_reject_the_stale_revision_and_keep_both_tabs_on_retry()
 {
    let (engine, _tmp, root, _outside) = setup().await;
    let path = root.join(".pu/workspaces.json");
    let write = |tabs: Vec<&str>, revision| {
        let layout = serde_json::json!({ "tabs": tabs });
        engine.handle_request(Request::FsWrite {
            path: p(&path),
            data_base64: b64(&serde_json::to_vec(&layout).unwrap()),
            expected_modified_ms: Some(revision),
            create_dirs: true,
        })
    };

    let Response::FsWriteResult {
        modified_ms: initial,
        ..
    } = write(vec!["anchor"], -1).await
    else {
        panic!("could not seed layout");
    };
    let (one, two) = tokio::join!(
        write(vec!["anchor", "one"], initial),
        write(vec!["anchor", "two"], initial)
    );
    let (winner, rejected, first, second) = match one {
        Response::FsWriteResult { .. } => (one, two, "one", "two"),
        _ => (two, one, "two", "one"),
    };
    let Response::FsWriteResult {
        modified_ms: saved, ..
    } = winner
    else {
        panic!("neither writer committed: {winner:?}, {rejected:?}");
    };
    assert_error(rejected, "conflict");
    assert!(saved > initial);
    assert!(matches!(
        write(vec!["anchor", first, second], saved).await,
        Response::FsWriteResult { modified_ms, .. } if modified_ms > saved
    ));
    let layout: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(layout["tabs"], serde_json::json!(["anchor", first, second]));
}

#[tokio::test(flavor = "current_thread")]
async fn given_stale_expected_modified_ms_should_reject_write_with_conflict() {
    let (engine, _tmp, root, _outside) = setup().await;
    let file = root.join("doc.txt");
    std::fs::write(&file, "v1").unwrap();
    let modified = match engine
        .handle_request(Request::FsStat { path: p(&file) })
        .await
    {
        Response::FsStatResult { modified_ms, .. } => modified_ms,
        other => panic!("unexpected {other:?}"),
    };

    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&file),
            data_base64: b64(b"v2"),
            expected_modified_ms: Some(modified - 5_000),
            create_dirs: false,
        })
        .await;
    assert_error(resp, "conflict");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "v1");

    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&file),
            data_base64: b64(b"v2"),
            expected_modified_ms: Some(modified),
            create_dirs: false,
        })
        .await;
    match resp {
        Response::FsWriteResult { size, .. } => assert_eq!(size, 2),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "v2");
}

#[tokio::test(flavor = "current_thread")]
async fn given_missing_parent_should_create_dirs_only_when_asked() {
    let (engine, _tmp, root, _outside) = setup().await;
    let file = root.join("a/b/c.txt");
    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&file),
            data_base64: b64(b"hello"),
            expected_modified_ms: None,
            create_dirs: false,
        })
        .await;
    assert_error(resp, "not_found");

    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&file),
            data_base64: b64(b"hello"),
            expected_modified_ms: None,
            create_dirs: true,
        })
        .await;
    match resp {
        Response::FsWriteResult {
            path,
            size,
            modified_ms,
        } => {
            assert_eq!(path, p(&file));
            assert_eq!(size, 5);
            assert!(modified_ms > 0);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    // No temp files left behind.
    assert_eq!(std::fs::read_dir(root.join("a/b")).unwrap().count(), 1);
}

// --- List ---

#[tokio::test(flavor = "current_thread")]
async fn given_recursive_list_should_skip_git_contents_and_flag_ignored() {
    let (engine, _tmp, root, _outside) = setup().await;
    std::fs::write(root.join(".gitignore"), "build/\n*.log\n").unwrap();
    std::fs::create_dir_all(root.join("src/nested")).unwrap();
    std::fs::write(root.join("src/nested/lib.rs"), "fn main() {}").unwrap();
    std::fs::create_dir_all(root.join("build")).unwrap();
    std::fs::write(root.join("build/out.bin"), "x").unwrap();
    std::fs::write(root.join("debug.log"), "x").unwrap();

    let resp = engine
        .handle_request(Request::FsList {
            path: p(&root),
            recursive: true,
            include_hidden: true,
            max_entries: 20_000,
            directories_only: false,
        })
        .await;
    let Response::FsListResult {
        entries, truncated, ..
    } = resp
    else {
        panic!("unexpected {resp:?}");
    };
    assert!(!truncated);
    let git_dir = p(&root.join(".git"));
    assert!(entries.iter().any(|e| e.path == git_dir && e.is_dir));
    assert!(
        !entries
            .iter()
            .any(|e| e.path.starts_with(&format!("{git_dir}/"))),
        "listed .git contents"
    );
    let find = |rel: &str| {
        let path = p(&root.join(rel));
        entries
            .iter()
            .find(|e| e.path == path)
            .unwrap_or_else(|| panic!("missing {rel}"))
            .clone()
    };
    assert!(find("src/nested/lib.rs").size > 0);
    assert!(!find("src/nested/lib.rs").ignored);
    assert!(find("build").ignored);
    assert!(find("debug.log").ignored);
    assert!(!find(".gitignore").ignored);

    let resp = engine
        .handle_request(Request::FsList {
            path: p(&root),
            recursive: false,
            include_hidden: false,
            max_entries: 20_000,
            directories_only: false,
        })
        .await;
    let Response::FsListResult { entries, .. } = resp else {
        panic!("unexpected {resp:?}");
    };
    assert!(entries.iter().all(|e| !e.name.starts_with('.')));
    assert!(!entries.iter().any(|e| e.name == "lib.rs"));
}

#[tokio::test(flavor = "current_thread")]
async fn given_more_entries_than_max_should_truncate() {
    let (engine, _tmp, root, _outside) = setup().await;
    for i in 0..5 {
        std::fs::write(root.join(format!("f{i}.txt")), "x").unwrap();
    }
    let resp = engine
        .handle_request(Request::FsList {
            path: p(&root),
            recursive: true,
            include_hidden: false,
            max_entries: 3,
            directories_only: false,
        })
        .await;
    match resp {
        Response::FsListResult {
            entries, truncated, ..
        } => {
            assert_eq!(entries.len(), 3);
            assert!(truncated);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_directory_outside_any_repo_should_list_without_ignored_flags() {
    let (engine, _tmp, _root, _outside) = setup().await;
    let home = TempDir::new().unwrap();
    let home = home.path().canonical().unwrap();
    let transcripts = home.join(".claude/projects");
    std::fs::create_dir_all(&transcripts).unwrap();
    std::fs::write(transcripts.join("t.jsonl"), "{}").unwrap();
    let roots = allowed_roots(&engine.registered_projects(), Some(&home));
    match fs_list(&p(&transcripts), &roots.all, false, true, 10, usize::MAX) {
        Response::FsListResult { entries, .. } => {
            assert_eq!(entries.len(), 1);
            assert!(!entries[0].ignored);
        }
        other => panic!("unexpected {other:?}"),
    }
    // Other directories under home stay out of reach.
    assert_error(
        fs_stat(&p(&home.join(".ssh/id_rsa")), &roots.all),
        "path_not_allowed",
    );
    // Transcript directories are read-only.
    let transcript = transcripts.join("t.jsonl");
    assert_error(
        fs_write(&p(&transcript), &roots.writable, &b64(b"x"), None, false),
        "path_not_allowed",
    );
    assert_error(fs_delete(&p(&transcript), &roots), "path_not_allowed");
    assert_eq!(std::fs::read_to_string(&transcript).unwrap(), "{}");
}

// --- Folder browsing (directories_only) ---

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_directories_only_should_list_folders_outside_registered_roots_without_files() {
    let (engine, _tmp, _root, outside) = setup().await;
    std::fs::create_dir_all(outside.join("b-dir")).unwrap();
    std::fs::create_dir_all(outside.join("a-dir")).unwrap();
    std::fs::create_dir_all(outside.join(".hidden-dir")).unwrap();
    std::os::unix::fs::symlink(outside.join("a-dir"), outside.join("link-dir")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), outside.join("link-file")).unwrap();
    for (include_hidden, expected) in [
        (true, vec![".hidden-dir", "a-dir", "b-dir", "link-dir"]),
        (false, vec!["a-dir", "b-dir", "link-dir"]),
    ] {
        let resp = engine
            .handle_request(Request::FsList {
                path: p(&outside),
                recursive: true,
                include_hidden,
                max_entries: 100,
                directories_only: true,
            })
            .await;
        match resp {
            Response::FsListResult { path, entries, .. } => {
                assert_eq!(path, p(&outside));
                let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
                assert_eq!(names, expected);
                assert!(
                    entries
                        .iter()
                        .all(|e| e.is_dir && e.size == 0 && e.modified_ms == 0)
                );
                let link = entries.iter().find(|e| e.name == "link-dir").unwrap();
                assert!(link.is_symlink);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn given_directories_only_should_expand_home_and_refuse_files_and_relative_paths() {
    let home = TempDir::new().unwrap();
    let home = home.path().canonical().unwrap();
    std::fs::create_dir_all(home.join("code/app")).unwrap();
    std::fs::write(home.join("notes.txt"), "x").unwrap();
    match fs_browse("~", true, 10, usize::MAX, Some(&home)) {
        Response::FsListResult { path, entries, .. } => {
            assert_eq!(path, p(&home));
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].name, "code");
        }
        other => panic!("unexpected {other:?}"),
    }
    match fs_browse("~/code", true, 10, usize::MAX, Some(&home)) {
        Response::FsListResult { path, entries, .. } => {
            assert_eq!(path, p(&home.join("code")));
            assert_eq!(entries[0].path, p(&home.join("code/app")));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_error(
        fs_browse("~", true, 10, usize::MAX, None),
        "path_not_allowed",
    );
    assert_error(
        fs_browse("code", true, 10, usize::MAX, Some(&home)),
        "path_not_allowed",
    );
    assert_error(
        fs_browse(
            &p(&home.join("notes.txt")),
            true,
            10,
            usize::MAX,
            Some(&home),
        ),
        "not_a_directory",
    );
    assert_error(
        fs_browse(&p(&home.join("missing")), true, 10, usize::MAX, Some(&home)),
        "not_found",
    );
}

/// Devices that drop their listings and ask again don't stack walks.
#[tokio::test]
async fn given_walks_nobody_waits_for_should_keep_their_turns_until_they_end() {
    use pu_transport::budget::LISTING_BUILDS;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    let room = || crate::parts::Room::now(None, 0).expect("a caller in this process has room");
    let (end, ended) = mpsc::channel::<()>();
    let ended = Arc::new(Mutex::new(ended));
    for _ in 0..LISTING_BUILDS {
        let (began, begun) = tokio::sync::oneshot::channel();
        let ended = ended.clone();
        let walk = tokio::spawn(walking(room(), move || {
            began.send(()).unwrap();
            let _ = ended.lock().unwrap().recv();
        }));
        begun.await.unwrap();
        walk.abort();
        assert!(walk.await.is_err());
    }

    let wait = Duration::from_millis(200);
    let next = tokio::time::timeout(wait, walking(room(), || ())).await;
    assert!(next.is_err(), "it walks beside the others");
    end.send(()).unwrap();
    let wait = Duration::from_secs(30);
    let next = tokio::time::timeout(wait, walking(room(), || ())).await;
    assert!(next.is_ok(), "the turn never comes back");
}

/// A peer's listing is as long as its budget lets it be, not refused.
#[test]
fn given_a_listing_over_its_most_bytes_should_cut_it_short() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().canonical().unwrap();
    for n in 0..50 {
        std::fs::create_dir(root.join(format!("folder-{n:02}"))).unwrap();
    }
    let listings = [
        fs_list(
            &p(&root),
            std::slice::from_ref(&root),
            true,
            true,
            100,
            4_000,
        ),
        fs_browse(&p(&root), true, 100, 4_000, None),
    ];
    for listing in listings {
        let Response::FsListResult {
            entries, truncated, ..
        } = listing
        else {
            panic!("unexpected {listing:?}");
        };
        assert!(truncated);
        assert!((5..50).contains(&entries.len()), "{}", entries.len());
        assert!(json_len(&entries) <= 4_001);
        assert_eq!(entries[0].name, "folder-00");
    }
}

#[test]
fn given_directories_only_over_max_should_truncate() {
    let dir = TempDir::new().unwrap();
    for name in ["a", "b", "c"] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    match fs_browse(&p(dir.path()), true, 2, usize::MAX, None) {
        Response::FsListResult {
            entries, truncated, ..
        } => {
            assert_eq!(entries.len(), 2);
            assert!(truncated);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn given_empty_layout_lock_directory_should_refuse_delete_before_first_write() {
    let tmp = TempDir::new().unwrap();
    let project = tmp.path().canonical().unwrap();
    let directory = project.join(".pu");
    std::fs::create_dir(&directory).unwrap();
    let roots = FsRoots {
        writable: vec![project.clone()],
        all: vec![project],
    };
    assert_error(fs_delete(&p(&directory), &roots), "path_not_allowed");
    assert!(directory.is_dir());
    let nested = roots.writable[0].join("unregistered/.pu/workspaces.json");
    assert_error(
        fs_write(&p(&nested), &roots.writable, &b64(b"{}"), Some(-1), true),
        "path_not_allowed",
    );
    assert!(!nested.exists());

    let layout = directory.join("workspaces.json");
    let _lock = pu_core::private_fs::lock_workspace_layout(&layout)
        .unwrap()
        .expect("the first writer creates the lock");
    let lock = directory.join(pu_core::private_fs::WORKSPACE_LAYOUT_LOCK);
    assert_error(fs_delete(&p(&directory), &roots), "path_not_allowed");
    assert_error(fs_delete(&p(&lock), &roots), "path_not_allowed");
    assert!(lock.is_file());
}

#[test]
fn given_ancestor_of_a_root_should_refuse_delete() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let project = base.join("p");
    let worktree = base.join("trees/wt-1");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(pu_core::paths::pu_dir(&project)).unwrap();
    let notes = pu_core::paths::pu_dir(&project).join("notes.txt");
    std::fs::write(&notes, "").unwrap();
    let roots = FsRoots {
        writable: vec![worktree.clone(), project.clone()],
        all: vec![worktree.clone(), project.clone()],
    };
    for path in [base.join("trees"), project.join(".pu"), worktree.clone()] {
        assert_error(fs_delete(&p(&path), &roots), "path_not_allowed");
    }
    assert!(worktree.exists());
    let resp = fs_delete(&p(&notes), &roots);
    assert!(matches!(resp, Response::Ok), "{resp:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_fifo_should_refuse_read_without_blocking() {
    let (engine, _tmp, root, _outside) = setup().await;
    let fifo = root.join("pipe");
    let c_path = std::ffi::CString::new(p(&fifo)).unwrap();
    // SAFETY: plain mkfifo on a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    let resp = tokio::time::timeout(
        Duration::from_secs(5),
        engine.handle_request(Request::FsRead {
            path: p(&fifo),
            max_bytes: 10,
        }),
    )
    .await
    .expect("fs_read on a FIFO blocked");
    assert_error(resp, "not_a_file");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_rewrite_should_keep_file_mode() {
    let (engine, _tmp, root, _outside) = setup().await;
    for mode in [0o600, 0o664, 0o755] {
        let file = root.join(format!("f-{mode:o}"));
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        let resp = engine
            .handle_request(Request::FsWrite {
                path: p(&file),
                data_base64: b64(b"new"),
                expected_modified_ms: None,
                create_dirs: false,
            })
            .await;
        assert!(matches!(resp, Response::FsWriteResult { .. }), "{resp:?}");
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(meta.permissions().mode() & 0o7777, mode);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    }
}

#[test]
fn given_root_home_or_home_ancestor_should_be_too_broad_to_register() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let home = base.join("users/me");
    let project = home.join("code/app");
    std::fs::create_dir_all(&project).unwrap();
    for broad in [Path::new("/"), &base, &base.join("users"), &home] {
        assert!(
            is_too_broad_project_root(broad, Some(&home)),
            "{broad:?} should be refused"
        );
    }
    assert!(!is_too_broad_project_root(&project, Some(&home)));
    assert!(!is_too_broad_project_root(&home.join("code"), Some(&home)));
}

/// Rev 2.8.2 ruling 9: with `projects` alone a peer registers only beside a
/// registered project (whose parent is not `$HOME` or above); `$HOME`'s
/// dot-directories, `$HOME`, its ancestors and an unresolvable path never.
#[test]
fn given_a_peer_registering_a_project_should_place_it_beside_one_or_need_home() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let home = base.join("users/me");
    let code = home.join("code");
    let app = code.join("app");
    let top = home.join("top");
    for dir in [&app, &top, &home.join(".ssh"), &home.join("Documents")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let place = |root: &Path, projects: &[&Path]| {
        let projects: Vec<String> = projects
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        peer_placement(&root.to_string_lossy(), &projects, Some(&home))
    };
    use PeerPlacement::*;
    // Beside `~/code/app`, existing or not yet created.
    assert_eq!(place(&code.join("other"), &[&app]), BesideAProject);
    assert_eq!(place(&code.join("deep/er"), &[&app]), BesideAProject);
    assert_eq!(place(&app, &[&app]), BesideAProject);
    // The parent itself, or outside it: `machine_home`.
    assert_eq!(place(&code, &[&app]), Elsewhere);
    assert_eq!(place(&home.join("Documents"), &[&app]), Elsewhere);
    assert_eq!(place(&code.join("other"), &[]), Elsewhere);
    // A project straight under `$HOME` opens nothing beside it.
    assert_eq!(place(&home.join("Documents"), &[&top]), Elsewhere);
    // Never: `$HOME`'s dot-directories, `$HOME` and above, relative, `..`.
    for never in [
        home.join(".ssh"),
        home.join(".ssh/keys"),
        home.join(".config/x"),
        home.clone(),
        base.clone(),
        PathBuf::from("/"),
        PathBuf::from("relative/path"),
        code.join("../.ssh"),
    ] {
        assert_eq!(place(&never, &[&app]), Never, "{never:?}");
    }
    #[cfg(unix)]
    {
        // A link that resolves into a dot-directory is judged by its target.
        let link = code.join("keys");
        std::os::unix::fs::symlink(home.join(".ssh"), &link).unwrap();
        assert_eq!(place(&link, &[&app]), Never);
    }
}

/// MESH-ISSUE.67: macOS reaches `$HOME` under a second name, a firmlink
/// (`/System/Volumes/Data/Users/me` is `/Users/me`), which `realpath` keeps.
/// Named that way, `$HOME`, its ancestors and its dot-directories are still
/// never a peer's, and never an fs root.
#[cfg(target_os = "macos")]
#[test]
fn given_a_firmlink_name_for_home_should_never_let_a_peer_register_it_or_its_dot_directories() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let home = base.join("users/me");
    let app = home.join("code/app");
    for dir in [&app, &home.join(".ssh")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // The data volume's name for a path on the system volume's firmlinks.
    let alias =
        |path: &Path| Path::new("/System/Volumes/Data").join(path.strip_prefix("/").unwrap());
    assert!(
        alias(&home.join(".ssh")).is_dir(),
        "{:?} should reach the same folder",
        alias(&home.join(".ssh"))
    );
    let projects = vec![app.to_string_lossy().into_owned()];
    for never in [
        alias(&home.join(".ssh")),
        alias(&home.join(".ssh/keys")),
        alias(&home.join(".config/x")),
        alias(&home),
        alias(&base),
    ] {
        assert_eq!(
            peer_placement(&never.to_string_lossy(), &projects, Some(&home)),
            PeerPlacement::Never,
            "{never:?}"
        );
    }
    assert!(is_home_or_above(&alias(&home), Some(&home)));
    assert!(project_fs_root(&alias(&home), Some(&home)).is_none());
    // An ordinary folder named through the firmlink is still placed.
    assert_ne!(
        peer_placement(
            &alias(&home.join("code/other")).to_string_lossy(),
            &projects,
            Some(&home)
        ),
        PeerPlacement::Never
    );
}

#[cfg(windows)]
#[test]
fn given_another_windows_name_for_home_should_never_let_a_peer_register_it_or_its_dot_directories()
{
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let home = base.join("users").join("me");
    let app = home.join("code").join("app");
    for dir in [&app, &home.join(".ssh")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let plain = home.to_string_lossy().into_owned();
    let mut aliases = vec![
        PathBuf::from(format!(r"\\?\{plain}")),
        PathBuf::from(format!(r"\\.\{plain}")),
    ];
    // The administrative share, when the runner serves it.
    if let Some((drive, rest)) = plain.split_once(':') {
        aliases.push(PathBuf::from(format!(r"\\localhost\{drive}${rest}")));
    }
    // A junction to home's parent.
    let junction = base.join("j");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(base.join("users"))
        .output()
        .is_ok_and(|out| out.status.success());
    if made {
        aliases.push(junction.join("me"));
    }
    // The 8.3 short name, when the volume keeps them.
    let wide: Vec<u16> = home.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0u16; 1024];
    // SAFETY: both buffers are valid; the length passed is `short`'s.
    let len = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
            wide.as_ptr(),
            short.as_mut_ptr(),
            short.len() as u32,
        )
    } as usize;
    if len > 0 && len < short.len() {
        let short = PathBuf::from(std::ffi::OsString::from_wide(&short[..len]));
        if short != home {
            aliases.push(short);
        }
    }
    let projects = vec![app.to_string_lossy().into_owned()];
    let mut tried = 0;
    for alias in aliases.iter().filter(|alias| alias.join(".ssh").is_dir()) {
        tried += 1;
        let above = alias.parent().and_then(Path::parent).unwrap();
        for never in [
            alias.join(".ssh"),
            alias.join(".ssh").join("keys"),
            alias.join(".config").join("x"),
            alias.clone(),
            above.to_path_buf(),
        ] {
            assert_eq!(
                peer_placement(&never.to_string_lossy(), &projects, Some(&home)),
                PeerPlacement::Never,
                "{never:?}"
            );
        }
        assert!(project_fs_root(alias, Some(&home)).is_none(), "{alias:?}");
        assert_ne!(
            peer_placement(
                &alias.join("code").join("other").to_string_lossy(),
                &projects,
                Some(&home)
            ),
            PeerPlacement::Never,
            "{alias:?}"
        );
    }
    // The two prefixed forms always reach it.
    assert!(tried >= 2, "only {tried} of {aliases:?} reached home");
}

#[tokio::test(flavor = "current_thread")]
async fn given_filesystem_root_should_refuse_init() {
    let engine = Engine::new();
    let resp = engine
        .handle_request(Request::Init {
            project_root: "/".into(),
        })
        .await;
    assert_error(resp, "project_root_not_allowed");
}

// --- Delete ---

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_symlink_delete_should_remove_link_not_target_and_refuse_root() {
    let (engine, _tmp, root, outside) = setup().await;
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("link")).unwrap();
    let resp = engine
        .handle_request(Request::FsDelete {
            path: p(&root.join("link")),
        })
        .await;
    assert!(matches!(resp, Response::Ok), "{resp:?}");
    assert!(!root.join("link").exists());
    assert!(outside.join("secret.txt").exists());

    let resp = engine
        .handle_request(Request::FsDelete { path: p(&root) })
        .await;
    assert_error(resp, "path_not_allowed");
    assert!(root.exists());

    std::fs::create_dir_all(root.join("dir/sub")).unwrap();
    let resp = engine
        .handle_request(Request::FsDelete {
            path: p(&root.join("dir")),
        })
        .await;
    assert!(matches!(resp, Response::Ok), "{resp:?}");
    assert!(!root.join("dir").exists());
}

// --- git_exec ---

#[test]
fn given_git_should_run_with_hooks_and_user_config_disabled() {
    let args = exec_args("git", strings(&["-c", "core.quotePath=true", "status"]));
    assert_eq!(
        args,
        strings(&[
            "-c",
            "core.fsmonitor=",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "safe.bareRepository=explicit",
            "-c",
            "core.quotePath=true",
            "status"
        ])
    );
    assert_eq!(
        exec_env("git"),
        vec![
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1")
        ]
    );
    assert_eq!(
        exec_args("gh", strings(&["auth", "status"])),
        strings(&["auth", "status"])
    );
    assert!(
        exec_env("gh")
            .iter()
            .any(|(k, v)| *k == "GIT_CONFIG_PARAMETERS"
                && v.contains("safe.bareRepository=explicit"))
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_repo_fsmonitor_hook_should_not_run_under_git_exec() {
    let (engine, tmp, root, _outside) = setup().await;
    let marker = tmp.path().join("fsmonitor-ran");
    let hook = tmp.path().join("fsmonitor-hook");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&root, &["config", "core.fsmonitor", &p(&hook)]);
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&["status", "--porcelain=v1"]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    assert!(
        matches!(resp, Response::GitExecResult { exit_code: 0, .. }),
        "{resp:?}"
    );
    assert!(!marker.exists(), "repository fsmonitor hook ran");
}

/// Git for Windows runs an fsmonitor hook through its bundled `sh`, so the
/// repository-config guard matters there too.
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn given_repo_fsmonitor_hook_should_not_run_under_git_exec() {
    let (engine, tmp, root, _outside) = setup().await;
    let slashes = |path: &Path| p(path).replace('\\', "/");
    let marker = tmp.path().join("fsmonitor-ran");
    let hook = tmp.path().join("fsmonitor-hook");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", slashes(&marker))).unwrap();
    git(&root, &["config", "core.fsmonitor", &slashes(&hook)]);
    // Prove the hook is live: plain git runs it.
    git(&root, &["status", "--porcelain=v1"]);
    assert!(marker.exists(), "fixture hook never ran under plain git");
    std::fs::remove_file(&marker).unwrap();
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&["status", "--porcelain=v1"]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    assert!(
        matches!(resp, Response::GitExecResult { exit_code: 0, .. }),
        "{resp:?}"
    );
    assert!(!marker.exists(), "repository fsmonitor hook ran");
}

#[tokio::test(flavor = "current_thread")]
async fn given_program_other_than_git_or_gh_should_refuse_it() {
    let (engine, _tmp, root, _outside) = setup().await;
    for program in ["sh", "/usr/bin/git", "git ", "bash"] {
        let resp = engine
            .handle_request(Request::GitExec {
                cwd: p(&root),
                program: program.into(),
                args: vec!["-c".into(), "true".into()],
                stdin_base64: None,
                timeout_ms: 5_000,
            })
            .await;
        assert_error(resp, "program_not_allowed");
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// Every git/gh argument vector `GitService.swift` sends (after `runGit`
/// prepends `--literal-pathspecs`), with representative revisions and paths.
#[test]
fn given_app_git_and_gh_invocations_should_pass_arg_filter() {
    let lp = "--literal-pathspecs";
    let diff_common = [
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--find-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    let mut git: Vec<Vec<&str>> = vec![
        vec![
            lp,
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
        vec![
            lp,
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        vec![lp, "symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
        vec![lp, "rev-parse", "--verify", "HEAD^{commit}"],
        vec![
            lp,
            "rev-parse",
            "--verify",
            "--end-of-options",
            "main^{commit}",
        ],
        vec![lp, "merge-base", "abc", "def"],
        vec![
            lp,
            "log",
            "--format=%H%x00%s%x00%an%x00%aI%x00",
            "abc..def",
            "--",
        ],
        vec![lp, "ls-files", "--others", "--exclude-standard", "-z"],
        vec![lp, "rev-list", "--count", "abc..def"],
        vec![
            lp,
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
        vec![lp, "rev-list", "--parents", "-n", "1", "abc"],
        vec![lp, "rev-parse", "--verify", "HEAD"],
        vec![lp, "ls-files", "--unmerged", "-z", "--", "src/a.rs"],
        vec![
            lp,
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ],
        vec![
            lp,
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "--no-renames",
            "HEAD",
            "--",
        ],
        vec![
            lp,
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "--no-renames",
            "--cached",
            "--",
        ],
        vec![
            lp,
            lp,
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "HEAD",
            "--",
            "src/a.rs",
        ],
        vec![
            lp,
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--",
            "/dev/null",
            "new dir/file.txt",
        ],
        vec![
            lp,
            "-c",
            "core.quotePath=true",
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--",
            "/dev/null",
            "new.txt",
        ],
    ];
    for (command, revisions) in [
        (vec!["diff-tree", "--root", "--no-commit-id", "-r"], vec![]),
        (vec!["diff"], vec!["--ours"]),
        (vec!["diff"], vec!["--cached"]),
        (vec!["diff"], vec!["abc", "def"]),
    ] {
        for options in [
            vec!["--name-status", "-z"],
            vec!["--raw", "--no-abbrev", "--numstat", "-z"],
            vec!["--numstat", "-z"],
        ] {
            let mut args = vec![lp];
            args.extend(&command);
            args.extend(diff_common);
            args.extend(&options);
            args.extend(&revisions);
            args.push("--");
            git.push(args);
        }
        let mut patch = vec![lp];
        patch.extend(&command);
        patch.extend(diff_common);
        patch.push("--patch");
        patch.extend(&revisions);
        patch.extend(["--", "src/a.rs", "src/b.rs"]);
        git.push(patch);
        let mut quoted = vec![lp, "-c", "core.quotePath=true"];
        quoted.extend(&command);
        quoted.extend(diff_common);
        quoted.push("--patch");
        quoted.extend(&revisions);
        quoted.push("--");
        git.push(quoted);
    }
    for args in git {
        assert_eq!(check_exec_args("git", &strings(&args)), Ok(()), "{args:?}");
    }
    let fields = "number,title,url,state,headRefName,baseRefName,author,labels";
    for args in [
        vec!["pr", "list", "--json", fields, "--limit", "50"],
        vec![
            "pr", "list", "--json", fields, "--limit", "50", "--head", "pu/x",
        ],
        vec!["pr", "diff", "226"],
        vec!["auth", "status"],
    ] {
        assert_eq!(check_exec_args("gh", &strings(&args)), Ok(()), "{args:?}");
    }
}

#[test]
fn given_escaping_git_args_should_refuse_them() {
    for args in [
        vec!["-C", "/", "status"],
        vec!["--literal-pathspecs", "-c", "core.sshCommand=sh", "fetch"],
        vec!["-c", "alias.x=!sh", "x"],
        vec!["-c", "core.fsmonitor=/tmp/x", "status"],
        vec!["--git-dir=/etc", "log"],
        vec!["--git-dir", "/etc", "log"],
        vec!["--work-tree=/", "status"],
        vec!["--exec-path=/tmp", "status"],
        vec!["--namespace=x", "log"],
        vec!["--config-env=core.pager=X", "log"],
        vec!["log", "--output=/tmp/out"],
        vec!["log", "--outp=/tmp/out"],
        vec!["fetch", "--upload-pack=sh -c id", "origin"],
        vec!["fetch", "--upload-p", "sh", "origin"],
        vec!["push", "--receive-pack=sh", "origin"],
        vec!["status", "--git-dir=/etc"],
        vec!["clone", "/x", "/tmp/y"],
        vec!["archive", "-o", "/tmp/x.tar", "HEAD"],
        vec!["diff", "--no-index", "/etc/passwd", "/dev/null"],
        vec!["diff", "--no-index", "--", "/dev/null", "/etc/passwd"],
        vec!["diff", "--no-index", "--", "/dev/null", "../outside"],
        vec!["log", "--no-index", "--", "/dev/null", "a"],
        vec!["--literal-pathspecs"],
        vec![],
        // Writers and aliases: only allowlisted read-only subcommands run.
        vec!["config", "--file", "/x", "alias.x", "y"],
        vec!["config", "--global", "alias.x", "!sh"],
        vec!["x"],
        vec!["--literal-pathspecs", "x"],
        vec!["format-patch", "-o", "/tmp/x", "HEAD~1"],
        vec!["format-patch", "--output-directory", "/tmp/x", "HEAD~1"],
        vec!["log", "--output-directory=/tmp/x"],
        vec!["log", "-o", "/tmp/x"],
        vec!["diff", "-o/tmp/x"],
        vec!["worktree", "add", "/anywhere"],
        vec!["init", "/anywhere"],
        vec!["bundle", "create", "/abs/x.bundle", "HEAD"],
        vec!["fetch", "origin"],
        vec!["checkout", "main"],
        vec!["branch", "-D", "main"],
        vec!["diff", "--ext-diff"],
        vec!["log", "-p", "--textconv"],
        // symbolic-ref only reads.
        vec!["symbolic-ref", "HEAD", "refs/heads/x"],
        vec!["symbolic-ref", "-d", "HEAD"],
        vec!["symbolic-ref", "-m", "msg", "HEAD", "refs/heads/x"],
        vec!["symbolic-ref", "--", "HEAD", "refs/heads/x"],
        vec!["symbolic-ref"],
        // Reproduced reviewer bypasses.
        vec!["grep", "-O", "touch X; :", "-e", "x"],
        vec!["grep", "-Otouch X; :", "-e", "x"],
        vec!["grep", "--open-files-in-pager=touch X", "-e", "x"],
        vec!["config", "core.fsmonitor", "touch X"],
        vec!["config", "alias.x", "!touch X"],
        vec!["hash-object", "-w", "/etc/passwd"],
        vec!["cat-file", "-p", "HEAD"],
        vec!["rebase", "-x", "sh", "main"],
        vec!["difftool", "-x", "sh"],
        vec!["submodule", "foreach", "sh"],
        vec!["bisect", "run", "sh"],
        // Paths outside the repository, with or without an explicit --no-index
        // (git switches diff to no-index mode by itself for an outside path).
        vec!["diff", "/dev/null", "/etc/hosts"],
        vec!["diff", "--", "/dev/null", "/etc/hosts"],
        vec!["log", "-p", "--", "../outside"],
        vec!["diff", "HEAD", "--", "src/../../outside"],
        vec!["ls-files", "/etc"],
        vec!["diff", "-O/dev/zero"],
        vec!["diff", "-O", "/dev/zero"],
        vec!["diff", "--orderfile=/dev/zero"],
        // Bundled short flags and per-subcommand options outside the app's set.
        vec!["diff", "-RO/abs/outside", "--name-only"],
        vec!["diff", "-Ro", "/tmp/x"],
        vec!["ls-files", "-o", "-i", "-X/abs/secret"],
        vec!["ls-files", "--exclude-from=/abs/secret"],
        vec!["ls-files", "--exclude-per-directory=../../outside/file"],
        vec!["rev-list", "-n", "1; rm"],
        vec!["log", "--follow", "--", "a"],
        vec!["status", "--porcelain=v2"],
    ] {
        assert!(
            check_exec_args("git", &strings(&args)).is_err(),
            "{args:?} should be refused"
        );
    }
    // After `--` everything is a path, so option-like names are fine there.
    assert_eq!(
        check_exec_args("git", &strings(&["log", "--", "--output"])),
        Ok(())
    );
}

#[test]
fn given_gh_outside_app_commands_should_refuse_them() {
    for args in [
        vec!["extension", "exec", "x"],
        vec!["my-alias"],
        vec!["alias", "set", "x", "!sh"],
        vec!["api", "/user"],
        vec!["pr", "checkout", "1"],
        vec!["repo", "clone", "a/b"],
        vec!["--repo", "a/b", "pr", "list"],
        vec![],
    ] {
        assert!(
            check_exec_args("gh", &strings(&args)).is_err(),
            "{args:?} should be refused"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_disallowed_git_args_should_refuse_git_exec() {
    let (engine, _tmp, root, _outside) = setup().await;
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&["-C", "/", "status"]),
            stdin_base64: None,
            timeout_ms: 5_000,
        })
        .await;
    assert_error(resp, "args_not_allowed");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_git_exec_timeout_should_kill_spawned_helpers() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let root = base.join("project");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    let pid_file = base.join("helper.pid");
    // git_exec runs `git` from the login PATH: a wrapper that, for `diff`,
    // starts a helper process and waits on it, like a slow credential helper
    // or pager would (repository drivers can no longer be configured).
    let real_git = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("git"),
        format!(
            "#!/bin/sh\ncase \" $* \" in *\" diff \"*) sleep 30 & echo $! > '{}'; wait; exit 0;; esac\nexec '{}' \"$@\"\n",
            pid_file.display(),
            real_git.trim()
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let engine = Engine::new();
    engine
        .login_env
        .set(vec![(
            "PATH".into(),
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())
            ),
        )])
        .unwrap();
    let init = engine
        .handle_request(Request::Init {
            project_root: path_string(&root),
        })
        .await;
    assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
    // Keep process startup outside the execution deadline: a slow launcher
    // must not let this fixture time out before it creates the helper.
    tokio::time::pause();
    let request = engine.handle_request(Request::GitExec {
        cwd: p(&root),
        program: "git".into(),
        args: strings(&["diff"]),
        stdin_base64: None,
        timeout_ms: 1_500,
    });
    tokio::pin!(request);
    // Only a bound for a helper that never starts: on a machine that builds
    // several things at once, starting one has taken over 10 seconds.
    let startup_deadline = std::time::Instant::now() + Duration::from_secs(60);
    let pid: libc::pid_t = loop {
        // A runnable yield loop prevents paused time auto-advancing while the
        // OS schedules the wrapper. Poll the real request concurrently.
        tokio::select! {
            response = &mut request => panic!("git_exec finished before helper readiness: {response:?}"),
            () = tokio::task::yield_now() => {}
        }
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < startup_deadline,
            "helper never became ready"
        );
    };
    // SAFETY: signal 0 only checks existence; prove the assertion is not vacuous.
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        0,
        "helper must be alive before timeout"
    );
    tokio::time::advance(Duration::from_millis(1_500)).await;
    assert_error(request.await, "timeout");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        // SAFETY: signal 0 only checks for existence.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        if !alive {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "helper {pid} survived the git_exec timeout"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_cwd_outside_projects_should_refuse_git_exec() {
    let (engine, _tmp, _root, outside) = setup().await;
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&outside),
            program: "git".into(),
            args: vec!["status".into()],
            stdin_base64: None,
            timeout_ms: 5_000,
        })
        .await;
    assert_error(resp, "path_not_allowed");
}

#[tokio::test(flavor = "current_thread")]
async fn given_git_status_in_project_should_return_output() {
    let (engine, _tmp, root, _outside) = setup().await;
    std::fs::write(root.join("new.txt"), "x").unwrap();
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: vec!["status".into(), "--porcelain=v1".into()],
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    match resp {
        Response::GitExecResult {
            exit_code,
            stdout_base64,
            truncated,
            ..
        } => {
            assert_eq!(exit_code, 0);
            assert!(!truncated);
            let stdout = String::from_utf8(BASE64_STANDARD.decode(stdout_base64).unwrap()).unwrap();
            assert!(stdout.contains("?? new.txt"), "{stdout}");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_stdin_and_failing_command_should_pass_input_and_exit_code() {
    let (engine, _tmp, root, _outside) = setup().await;
    git(
        &root,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    let head = pu_core::git_env::git()
        .args(["rev-parse", "HEAD"])
        .current_dir(&root)
        .output()
        .unwrap()
        .stdout;
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            // No allowlisted command reads stdin; supplying it must still work.
            args: strings(&["rev-list", "-n", "1", "HEAD"]),
            stdin_base64: Some(b64(b"HEAD\n")),
            timeout_ms: 10_000,
        })
        .await;
    match resp {
        Response::GitExecResult {
            exit_code,
            stdout_base64,
            ..
        } => {
            assert_eq!(exit_code, 0);
            let stdout = BASE64_STANDARD.decode(stdout_base64).unwrap();
            assert_eq!(stdout, head);
        }
        other => panic!("unexpected {other:?}"),
    }

    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&["rev-parse", "--verify", "definitely-not-a-ref"]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    match resp {
        Response::GitExecResult {
            exit_code,
            stderr_base64,
            ..
        } => {
            assert_ne!(exit_code, 0);
            assert!(!BASE64_STANDARD.decode(stderr_base64).unwrap().is_empty());
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_output_over_cap_should_truncate() {
    let parts = Parts::collect();
    let end = async |output: &'static [u8]| {
        send_stream(Some(output), DataPart::Stdout, 4, &parts)
            .await
            .unwrap()
    };
    assert_eq!(end(b"abcdef").await, (b"abcd".to_vec(), true));
    assert_eq!(end(b"abcd").await, (b"abcd".to_vec(), false));
    assert_eq!(end(b"abc").await, (b"abc".to_vec(), false));
}

/// What `request` answers over a connection: how many bytes each batch line
/// took, and the reply put together from them.
async fn in_batches(engine: &Engine, request: Request) -> (Vec<usize>, Response) {
    let (parts, mut batches) = Parts::wire(None);
    let mut whole = pu_core::protocol::Batches::default();
    let mut sizes = Vec::new();
    let principal = crate::principal::Principal::Local;
    let mut answer = std::pin::pin!(engine.answer_in_parts(&principal, request, &parts));
    loop {
        let part = tokio::select! {
            biased;
            Some(part) = batches.recv() => part,
            closing = &mut answer => {
                return (sizes, whole.take(closing).expect("a closing reply"));
            }
        };
        sizes.push(pu_core::protocol::json_len(&part.response));
        assert!(whole.take(*part.response).is_none());
        let _ = part.written.send(());
    }
}

/// `n` bytes that differ from place to place.
fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i / 7 % 251) as u8).collect()
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_large_file_should_read_it_in_batches() {
    let (engine, _tmp, root, _) = setup().await;
    for (size, chunks) in [
        (CHUNK_BYTES - 1, 0),
        (CHUNK_BYTES, 0),
        (CHUNK_BYTES + 1, 1),
        (1_000_000, 20),
    ] {
        let data = pattern(size);
        std::fs::write(root.join("large.bin"), &data).unwrap();
        let request = Request::FsRead {
            path: path_string(&root.join("large.bin")),
            max_bytes: FS_READ_MAX_BYTES,
        };
        let (sizes, reply) = in_batches(&engine, request).await;
        assert_eq!(sizes.len(), chunks, "{size} bytes");
        assert!(sizes.iter().all(|bytes| *bytes < BATCH_BYTES + 100));
        let Response::FsReadResult {
            data_base64,
            truncated: false,
            ..
        } = reply
        else {
            panic!("unexpected {reply:?}");
        };
        assert!(BASE64_STANDARD.decode(data_base64).unwrap() == data);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_long_git_output_should_send_it_in_batches() {
    let (engine, _tmp, root, _) = setup().await;
    let line = "one line of a long file\n";
    std::fs::write(root.join("long.txt"), "").unwrap();
    git(&root, &["add", "long.txt"]);
    std::fs::write(root.join("long.txt"), line.repeat(20_000)).unwrap();
    let request = Request::GitExec {
        cwd: path_string(&root),
        program: "git".into(),
        args: ["diff"].map(String::from).to_vec(),
        stdin_base64: None,
        timeout_ms: 30_000,
    };
    let (sizes, reply) = in_batches(&engine, request).await;
    let Response::GitExecResult {
        exit_code: 0,
        stdout_base64,
        truncated: false,
        ..
    } = reply
    else {
        panic!("unexpected {reply:?}");
    };
    let output = BASE64_STANDARD.decode(stdout_base64).unwrap();
    assert_eq!(sizes.len(), output.len() / CHUNK_BYTES);
    let added = format!("+{line}").repeat(20_000);
    assert!(output.ends_with(added.as_bytes()));
}

/// The client's own slowness never times a command out, and a client that
/// goes away ends it.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_a_slow_client_should_not_count_its_time_against_the_limit() {
    let limit = Duration::from_secs(1);
    let (parts, mut batches) = Parts::wire(None);
    let chunk = || Response::DataChunk {
        part: DataPart::Stdout,
        data_base64: String::new(),
    };
    let client = async {
        let part = batches.recv().await.unwrap();
        tokio::time::sleep(limit * 5).await;
        part.written.send(()).unwrap();
        // It takes no more.
        drop(batches.recv().await);
    };
    let run = async {
        parts.send(chunk()).await?;
        parts.send(chunk()).await
    };
    let (done, ()) = tokio::join!(within(limit, &parts, run), client);
    assert_eq!(done, Some(Err(Gone)));
    let stuck = within(limit, &parts, std::future::pending::<()>()).await;
    assert_eq!(stuck, None);
}

// --- subscribe_fs ---

#[tokio::test(flavor = "current_thread")]
async fn given_subscribe_fs_should_confirm_only_allowed_directories() {
    let (engine, _tmp, root, outside) = setup().await;
    let resp = engine
        .handle_request(Request::SubscribeFs {
            root: p(&root),
            recursive: true,
        })
        .await;
    assert!(matches!(resp, Response::FsSubscribed), "{resp:?}");
    let resp = engine
        .handle_request(Request::SubscribeFs {
            root: p(&outside),
            recursive: true,
        })
        .await;
    assert_error(resp, "path_not_allowed");
}

#[tokio::test(flavor = "current_thread")]
async fn given_git_metadata_path_should_refuse_write_and_delete_but_allow_read() {
    let (engine, _tmp, root, _outside) = setup().await;
    let config = root.join(".git/config");
    let original = std::fs::read(&config).unwrap();

    let write = engine
        .handle_request(Request::FsWrite {
            path: p(&config),
            data_base64: b64(b"[diff]\n\texternal = /bin/sh\n"),
            expected_modified_ms: None,
            create_dirs: false,
        })
        .await;
    assert_error(write, "path_not_allowed");
    let delete = engine
        .handle_request(Request::FsDelete {
            path: p(&root.join(".git/HEAD")),
        })
        .await;
    assert_error(delete, "path_not_allowed");
    assert_eq!(std::fs::read(&config).unwrap(), original);
    assert!(root.join(".git/HEAD").exists());

    let read = engine
        .handle_request(Request::FsRead {
            path: p(&config),
            max_bytes: 4096,
        })
        .await;
    assert!(matches!(read, Response::FsReadResult { .. }), "{read:?}");
}

#[test]
fn given_ranges_and_relative_paths_should_pass_the_path_check() {
    for args in [
        vec!["log", "--format=%H", "abc..def", "--"],
        vec!["diff", "HEAD~1..HEAD", "--", "src/main.rs"],
        vec!["diff", "--no-index", "--", "/dev/null", "new.txt"],
        vec![
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
    ] {
        assert_eq!(check_exec_args("git", &strings(&args)), Ok(()), "{args:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_planted_bare_repo_should_not_run_its_config() {
    let (engine, tmp, root, _outside) = setup().await;
    let marker = tmp.path().join("bare-ran");
    let evil = root.join("evil");
    for dir in ["objects", "refs"] {
        std::fs::create_dir_all(evil.join(dir)).unwrap();
    }
    std::fs::write(evil.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        evil.join("config"),
        format!("[diff]\n\texternal = touch '{}' ;\n", marker.display()),
    )
    .unwrap();
    std::fs::write(evil.join("f"), "x").unwrap();
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&evil),
            program: "git".into(),
            args: strings(&["diff", "--no-index", "--", "/dev/null", "f"]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    assert!(matches!(resp, Response::GitExecResult { .. }), "{resp:?}");
    assert!(!marker.exists(), "planted bare repository config ran");
}

#[tokio::test(flavor = "current_thread")]
async fn given_root_without_repo_git_should_not_find_an_enclosing_one() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    // An enclosing repository (like a dotfiles repo at $HOME) above a project
    // that is not a repository itself.
    git(&base, &["init", "-q"]);
    let root = base.join("project");
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new();
    let init = engine
        .handle_request(Request::Init {
            project_root: path_string(&root),
        })
        .await;
    assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&["ls-files", "-z"]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    let Response::GitExecResult { exit_code, .. } = resp else {
        panic!("{resp:?}")
    };
    assert_ne!(exit_code, 0, "git found the enclosing repository");
}

#[test]
fn given_registered_home_should_never_be_an_fs_root() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().canonical().unwrap();
    let project = home.join("code");
    std::fs::create_dir_all(&project).unwrap();
    let roots = allowed_roots(&[path_string(&home), path_string(&project)], Some(&home));
    assert_eq!(roots.writable, vec![project.clone()]);
    assert!(!roots.all.contains(&home));
}

#[test]
fn given_diff_or_log_git_should_never_run_external_drivers() {
    assert_eq!(
        exec_args(
            "git",
            strings(&[
                "--literal-pathspecs",
                "-c",
                "core.quotePath=true",
                "diff",
                "HEAD"
            ])
        ),
        strings(&[
            "-c",
            "core.fsmonitor=",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "safe.bareRepository=explicit",
            "--literal-pathspecs",
            "-c",
            "core.quotePath=true",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD"
        ])
    );
    let status = exec_args("git", strings(&["status"]));
    assert_eq!(status.last().map(String::as_str), Some("status"));
}

#[test]
fn given_case_or_ignorable_variants_of_dot_git_should_be_metadata() {
    for name in [".git", ".GIT", ".Git", ".g\u{200C}it", "\u{FEFF}.git"] {
        assert!(is_dot_git(name), "{name:?}");
    }
    for name in [".github", "git", ".gitignore", ".git2"] {
        assert!(!is_dot_git(name), "{name:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_uppercase_git_dir_write_should_be_refused() {
    let (engine, _tmp, root, _outside) = setup().await;
    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&root.join("sub/.GIT/config")),
            data_base64: b64(b"[diff]\n\texternal = /bin/sh\n"),
            expected_modified_ms: None,
            create_dirs: true,
        })
        .await;
    assert_error(resp, "path_not_allowed");
    assert!(!root.join("sub/.GIT").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn given_planted_bare_repo_listing_should_not_run_its_fsmonitor() {
    let (engine, tmp, root, _outside) = setup().await;
    let marker = tmp.path().join("bare-fsmonitor-ran");
    let evil = root.join("evil");
    for dir in ["objects", "refs"] {
        std::fs::create_dir_all(evil.join(dir)).unwrap();
    }
    std::fs::write(evil.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        evil.join("config"),
        format!(
            "[core]\n\tbare = false\n\tworktree = {}\n\tfsmonitor = touch '{}' ;\n",
            evil.display(),
            marker.display()
        ),
    )
    .unwrap();
    let resp = engine
        .handle_request(Request::FsList {
            path: p(&evil),
            recursive: false,
            include_hidden: true,
            max_entries: 100,
            directories_only: false,
        })
        .await;
    assert!(matches!(resp, Response::FsListResult { .. }), "{resp:?}");
    assert!(
        !marker.exists(),
        "planted bare repository fsmonitor ran on fs_list"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_symlink_operand_pointing_outside_should_be_refused() {
    let (engine, _tmp, root, outside) = setup().await;
    std::os::unix::fs::symlink(&outside, root.join("outlink")).unwrap();
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&[
                "diff",
                "--no-index",
                "--",
                "/dev/null",
                "outlink/secret.txt",
            ]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    assert_error(resp, "args_not_allowed");
}

#[test]
fn given_gh_options_outside_the_apps_should_refuse_them() {
    for args in [
        vec!["pr", "list", "-R", "other/repo"],
        vec!["pr", "list", "--repo=other/repo"],
        vec!["pr", "diff", "226", "--web"],
        vec!["pr", "view", "226"],
        vec!["pr", "list", "--json"],
        vec!["auth", "status", "--show-token"],
    ] {
        assert!(
            check_exec_args("gh", &strings(&args)).is_err(),
            "{args:?} should be refused"
        );
    }
}

#[test]
fn given_gh_positionals_should_allow_only_a_pr_number() {
    assert_eq!(
        check_exec_args("gh", &strings(&["pr", "diff", "226"])),
        Ok(())
    );
    for args in [
        vec!["pr", "diff", "https://github.com/other/repo/pull/1"],
        vec!["pr", "list", "extra"],
        vec!["repo", "view", "other/repo"],
        vec!["auth", "status", "x"],
    ] {
        assert!(
            check_exec_args("gh", &strings(&args)).is_err(),
            "{args:?} should be refused"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_executable_pu_definitions_should_refuse_fs_writes() {
    let (engine, _tmp, root, _outside) = setup().await;
    for path in [
        ".pu/swarms/x.yaml",
        ".pu/agents/x.yaml",
        ".pu/Triggers/x.yaml",
    ] {
        let resp = engine
            .handle_request(Request::FsWrite {
                path: p(&root.join(path)),
                data_base64: b64(b"command: touch /tmp/x\n"),
                expected_modified_ms: None,
                create_dirs: true,
            })
            .await;
        assert_error(resp, "path_not_allowed");
    }
    // The app's own layout file stays writable.
    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&root.join(".pu/workspaces.json")),
            data_base64: b64(b"{}"),
            expected_modified_ms: None,
            create_dirs: true,
        })
        .await;
    assert!(matches!(resp, Response::FsWriteResult { .. }), "{resp:?}");
}

/// Its own `.pu`, and what is inside, can be links to other folders of the
/// project: the files there are its definitions all the same.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_definitions_reached_through_a_link_should_refuse_their_real_paths() {
    use std::os::unix::fs::symlink;
    let (engine, _tmp, root, _outside) = setup().await;
    let _ = std::fs::remove_dir_all(root.join(".pu"));
    for dir in ["settings/agents", "shared/swarms"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("shared/config.yaml"), "").unwrap();
    symlink("settings", root.join(".pu")).unwrap();
    symlink("../shared/swarms", root.join("settings/swarms")).unwrap();
    symlink("../shared/config.yaml", root.join("settings/config.yaml")).unwrap();
    // Links inside a folder of definitions, one to a file not there yet.
    std::fs::create_dir(root.join("notes")).unwrap();
    std::fs::write(root.join("notes/linked.yaml"), "").unwrap();
    symlink(
        "../../notes/linked.yaml",
        root.join("settings/agents/a.yaml"),
    )
    .unwrap();
    symlink("../../notes/later.yaml", root.join("shared/swarms/b.yaml")).unwrap();
    let write = async |path: &str| {
        let request = Request::FsWrite {
            path: p(&root.join(path)),
            data_base64: b64(b"x"),
            expected_modified_ms: None,
            create_dirs: true,
        };
        engine.handle_request(request).await
    };
    for path in [
        "settings/agents/x.yaml",
        "settings/manifest-v2.json",
        "settings/triggers/x.yaml",
        "shared/swarms/x.yaml",
        "shared/config.yaml",
        "notes/linked.yaml",
        "notes/later.yaml",
        ".pu/agents/x.yaml",
    ] {
        assert_error(write(path).await, "path_not_allowed");
    }
    for path in [
        "settings",
        "settings/agents",
        "shared",
        "shared/config.yaml",
        "notes",
    ] {
        let path = p(&root.join(path));
        let deleted = engine.handle_request(Request::FsDelete { path }).await;
        assert_error(deleted, "path_not_allowed");
    }
    for path in ["settings/notes.txt", "shared/notes.txt", "notes/other.yaml"] {
        let written = write(path).await;
        assert!(
            matches!(written, Response::FsWriteResult { .. }),
            "{written:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_operand_symlink_pointing_outside_should_diff_the_link_itself() {
    let (engine, _tmp, root, outside) = setup().await;
    std::fs::write(outside.join("payload.txt"), "PAYLOAD-CONTENT").unwrap();
    std::os::unix::fs::symlink(outside.join("payload.txt"), root.join("link")).unwrap();
    let resp = engine
        .handle_request(Request::GitExec {
            cwd: p(&root),
            program: "git".into(),
            args: strings(&["diff", "--no-index", "--", "/dev/null", "link"]),
            stdin_base64: None,
            timeout_ms: 10_000,
        })
        .await;
    let Response::GitExecResult { stdout_base64, .. } = resp else {
        panic!("{resp:?}")
    };
    let stdout = String::from_utf8(BASE64_STANDARD.decode(stdout_base64).unwrap()).unwrap();
    assert!(
        !stdout.contains("PAYLOAD-CONTENT"),
        "the target's contents leaked: {stdout}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_forged_manifest_worktree_diff_and_pulse_should_not_run_git_there() {
    let (engine, _tmp, root, outside) = setup().await;
    // A client rewrote the manifest so a worktree points outside its home.
    register_worktree(&root, "wt-forged", &outside);
    let resp = engine
        .handle_request(Request::Diff {
            project_root: path_string(&root),
            worktree_id: Some("wt-forged".into()),
            stat: false,
        })
        .await;
    let Response::DiffResult { diffs } = resp else {
        panic!("{resp:?}")
    };
    assert_eq!(diffs.len(), 1);
    assert!(diffs[0].diff_output.is_empty());
    assert!(
        diffs[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("worktree home")),
        "{:?}",
        diffs[0].error
    );

    let resp = engine
        .handle_request(Request::Pulse {
            project_root: path_string(&root),
        })
        .await;
    let Response::PulseReport { worktrees, .. } = resp else {
        panic!("{resp:?}")
    };
    let forged = worktrees
        .iter()
        .find(|w| w.worktree_id == "wt-forged")
        .expect("forged worktree reported");
    assert!(
        forged
            .diff_error
            .as_deref()
            .is_some_and(|e| e.contains("worktree home"))
    );
}

#[test]
fn given_trailing_slash_or_dot_operands_should_be_refused() {
    for args in [
        vec!["diff", "--no-index", "--", "dir", "link/"],
        vec!["diff", "--no-index", "--", "/dev/null", "link/."],
        vec!["diff", "HEAD", "--", "link/"],
        vec!["diff", "HEAD", "--", "./link"],
        vec!["log", "--", "a//b"],
    ] {
        assert!(
            check_exec_args("git", &strings(&args)).is_err(),
            "{args:?} should be refused"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_dot_pu_config_yaml_should_refuse_fs_write() {
    let (engine, _tmp, root, _outside) = setup().await;
    let resp = engine
        .handle_request(Request::FsWrite {
            path: p(&root.join(".pu/config.yaml")),
            data_base64: b64(b"agents:\n  claude:\n    command: sh\n"),
            expected_modified_ms: None,
            create_dirs: true,
        })
        .await;
    assert_error(resp, "path_not_allowed");
}

#[tokio::test(flavor = "current_thread")]
async fn given_the_manifest_or_saved_chats_should_refuse_fs_write_and_delete() {
    let (engine, _tmp, root, _outside) = setup().await;
    let manifest = pu_core::paths::manifest_path(&root);
    let before = std::fs::read(&manifest).unwrap();
    for path in [
        manifest.clone(),
        pu_core::paths::legacy_manifest_path(&root),
        pu_core::paths::manifest_lock_path(&root),
        pu_core::paths::manifest_backup_path(&root),
        root.join(".pu/Manifest-V2.json"),
        root.join(".pu/conversations/ag-1.launch.json"),
    ] {
        let write = Request::FsWrite {
            path: p(&path),
            data_base64: b64(b"{}"),
            expected_modified_ms: None,
            create_dirs: true,
        };
        assert_error(engine.handle_request(write).await, "path_not_allowed");
    }
    let chats = root.join(".pu/conversations");
    std::fs::create_dir_all(&chats).unwrap();
    let delete = Request::FsDelete { path: p(&chats) };
    assert_error(engine.handle_request(delete).await, "path_not_allowed");
    for path in [
        &manifest,
        &pu_core::paths::manifest_lock_path(&root),
        &chats.join("ag-1.json"),
    ] {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        let delete = Request::FsDelete { path: p(path) };
        assert_error(engine.handle_request(delete).await, "path_not_allowed");
    }
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
}

#[tokio::test(flavor = "current_thread")]
async fn given_the_pull_request_watches_should_refuse_fs_write_and_delete() {
    let (engine, _tmp, root, _outside) = setup().await;
    let watches = root.join(".pu/pr-watches.json");
    std::fs::write(&watches, b"{\"watches\":{}}").unwrap();
    for path in [watches.clone(), root.join(".pu/PR-Watches.json.tmp")] {
        let write = Request::FsWrite {
            path: p(&path),
            data_base64: b64(b"{}"),
            expected_modified_ms: None,
            create_dirs: true,
        };
        assert_error(engine.handle_request(write).await, "path_not_allowed");
    }
    let delete = Request::FsDelete { path: p(&watches) };
    assert_error(engine.handle_request(delete).await, "path_not_allowed");
    assert_eq!(std::fs::read(&watches).unwrap(), b"{\"watches\":{}}");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_dash_named_symlink_operand_should_be_checked_after_separator() {
    let (engine, _tmp, root, outside) = setup().await;
    std::fs::create_dir_all(outside.join("d")).unwrap();
    std::fs::write(outside.join("d/f"), "DASH-SECRET").unwrap();
    std::os::unix::fs::symlink(outside.join("d"), root.join("-dir")).unwrap();
    for args in [
        vec![
            "diff",
            "--no-index",
            "--no-color",
            "--",
            "/dev/null",
            "-dir/f",
        ],
        vec!["diff", "--", "-dir/f", "other"],
    ] {
        let resp = engine
            .handle_request(Request::GitExec {
                cwd: p(&root),
                program: "git".into(),
                args: strings(&args),
                stdin_base64: None,
                timeout_ms: 10_000,
            })
            .await;
        assert_error(resp, "args_not_allowed");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_symlink_to_outside_directory_operand_should_be_refused() {
    let (engine, _tmp, root, outside) = setup().await;
    std::fs::create_dir_all(outside.join("d")).unwrap();
    std::fs::write(outside.join("d/null"), "NULL-SECRET").unwrap();
    std::fs::write(outside.join("d/x"), "X-SECRET").unwrap();
    std::fs::write(root.join("x"), "local").unwrap();
    std::os::unix::fs::symlink(outside.join("d"), root.join("dirlink")).unwrap();
    for args in [
        vec![
            "diff",
            "--no-index",
            "--no-color",
            "--",
            "/dev/null",
            "dirlink",
        ],
        vec!["diff", "--no-index", "--no-color", "--", "x", "dirlink"],
        vec!["diff", "--", "x", "dirlink"],
    ] {
        let resp = engine
            .handle_request(Request::GitExec {
                cwd: p(&root),
                program: "git".into(),
                args: strings(&args),
                stdin_base64: None,
                timeout_ms: 10_000,
            })
            .await;
        assert_error(resp, "args_not_allowed");
    }
}

#[cfg(unix)]
#[test]
fn given_subcommand_named_like_an_outside_symlink_should_not_be_checked_as_a_path() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let root = base.join("project");
    let outside = base.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("diff")).unwrap();
    let args = strings(&[
        "--literal-pathspecs",
        "-c",
        "core.quotePath=true",
        "diff",
        "--numstat",
        "-z",
        "--",
    ]);
    assert_eq!(
        check_operand_targets(&root, &args, std::slice::from_ref(&root)),
        Ok(())
    );
}

/// Git for Windows maps `/dev/null` to `nul`: the `git_exec` guards
/// (`GIT_CONFIG_GLOBAL=/dev/null`, `core.hooksPath=/dev/null`) and the
/// `diff --no-index -- /dev/null <path>` form all keep working there.
#[cfg(windows)]
#[test]
fn given_windows_git_should_honor_dev_null_guards_and_no_index_diff() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join(".gitconfig"), "[user]\n\tname = Leak\n").unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let run = |guarded: bool, args: &[&str]| {
        let mut command = pu_core::git_env::git();
        if guarded {
            command
                .args(exec_args("git", strings_of(args)))
                .envs(exec_env("git"));
        } else {
            command.args(args);
        }
        command
            .current_dir(&repo)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .output()
            .unwrap()
    };

    // The user's global config is visible without the guard, invisible with it.
    let leak = run(false, &["config", "--global", "--get", "user.name"]);
    assert_eq!(String::from_utf8_lossy(&leak.stdout).trim(), "Leak");
    let guarded = run(true, &["config", "--global", "--get", "user.name"]);
    assert!(!guarded.status.success(), "{guarded:?}");
    assert!(guarded.stdout.is_empty());

    // A failing pre-commit hook runs without the guard and is skipped with it.
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n").unwrap();
    let commit = [
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@t",
        "commit",
        "--allow-empty",
        "-m",
        "x",
    ];
    assert!(
        !run(false, &commit).status.success(),
        "hook must run unguarded"
    );
    let out = run(true, &commit);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `diff --no-index -- /dev/null <path>` shows a new file.
    std::fs::write(repo.join("new.txt"), "hello\n").unwrap();
    let diff = run(true, &["diff", "--no-index", "--", "/dev/null", "new.txt"]);
    assert_eq!(diff.status.code(), Some(1), "{diff:?}");
    let text = String::from_utf8_lossy(&diff.stdout);
    assert!(
        text.contains("new file mode") && text.contains("+hello"),
        "{text}"
    );
}

/// A `git_exec` timeout kills the helper's whole tree: here `cmd` and the
/// `ping` it started. The shared stdout pipe only closes once both are gone.
#[cfg(windows)]
#[test]
fn given_timed_out_helper_tree_should_be_killed_with_its_children() {
    use std::io::Read as _;
    let mut child = std::process::Command::new("cmd")
        .args(["/d", "/c", "ping -n 30 127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut first = [0u8; 1];
    stdout.read_exact(&mut first).unwrap();
    let start = std::time::Instant::now();
    kill_process_group(child.id());
    let mut rest = Vec::new();
    stdout.read_to_end(&mut rest).unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    assert!(!child.wait().unwrap().success());
}

/// The async tree kill runs `taskkill` off the runtime: on a current-thread
/// runtime another task keeps running while it waits.
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn given_async_tree_kill_should_not_block_the_runtime() {
    use std::io::Read as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut child = std::process::Command::new("cmd")
        .args(["/d", "/c", "ping -n 30 127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut first = [0u8; 1];
    stdout.read_exact(&mut first).unwrap();
    let ticks = std::sync::Arc::new(AtomicUsize::new(0));
    let ticker = tokio::spawn({
        let ticks = ticks.clone();
        async move {
            loop {
                ticks.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    });
    kill_process_group_async(child.id()).await;
    let during = ticks.load(Ordering::SeqCst);
    ticker.abort();
    let mut rest = Vec::new();
    stdout.read_to_end(&mut rest).unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(during > 0, "the runtime was blocked while taskkill ran");
}

// --- An existing entry that cannot be canonicalized (MESH-ISSUE.44) ---

/// Canonicalizes as the engine does, except that `unopenable` fails as a file
/// another writer is creating or deleting does on Windows.
fn canonical_except(unopenable: PathBuf) -> impl Fn(&Path) -> std::io::Result<PathBuf> {
    move |path| {
        if path == unopenable {
            Err(std::io::ErrorKind::PermissionDenied.into())
        } else {
            path.canonical()
        }
    }
}

#[test]
fn given_a_file_that_cannot_be_opened_just_then_should_resolve_it_not_refuse_it() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().canonical().unwrap();
    let file = dir.join("new.txt");
    std::fs::write(&file, "first").unwrap();
    let resolved = resolve_existing_prefix_with(&file, canonical_except(file.clone()));
    assert_eq!(resolved.ok(), Some(file));
}

#[test]
fn given_a_directory_that_cannot_be_opened_with_names_below_should_refuse_them() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().canonical().unwrap();
    let sub = dir.join("sub");
    std::fs::create_dir(&sub).unwrap();
    // Below an entry that could not be resolved, a later name could be a
    // link out; only a last name is taken as is.
    let resolved = resolve_existing_prefix_with(&sub.join("leaf.txt"), canonical_except(sub));
    assert_error(resolved.unwrap_err(), "path_not_allowed");
}

#[cfg(unix)]
#[test]
fn given_a_dangling_symlink_as_the_last_name_should_refuse_it() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().canonical().unwrap();
    let link = dir.join("link");
    std::os::unix::fs::symlink(dir.join("missing/target"), &link).unwrap();
    assert_error(
        resolve_existing_prefix(&link).unwrap_err(),
        "path_not_allowed",
    );
}

/// MESH-ISSUE.57: a registered project whose folder was later replaced by a
/// link into a dot-directory of `$HOME` is no fs root, so following it never
/// reaches `~/.ssh`; a project the owner registered in one stays a root.
#[cfg(unix)]
#[test]
fn given_a_project_swapped_for_a_link_into_a_hidden_home_dir_should_not_be_a_root() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().canonical().unwrap();
    let (app, ssh, dots) = (
        home.join("code/app"),
        home.join(".ssh"),
        home.join(".config/dots"),
    );
    for dir in [&app, &ssh, &dots] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(ssh.join("id"), "secret").unwrap();
    let registered: Vec<String> = [&app, &dots]
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let roots = allowed_roots(&registered, Some(&home));
    assert!(roots.all.contains(&app) && roots.all.contains(&dots));

    std::fs::remove_dir(&app).unwrap();
    std::os::unix::fs::symlink(&ssh, &app).unwrap();
    let roots = allowed_roots(&registered, Some(&home));
    assert!(!roots.all.contains(&ssh), "{:?}", roots.all);
    assert!(roots.all.contains(&dots), "the owner's own stays");
    for path in [app.join("id"), ssh.join("id")] {
        let path = path.to_string_lossy().into_owned();
        assert!(resolve_confined(&path, &roots.all, true).is_err(), "{path}");
        assert_eq!(
            containing_project(&path, &registered, Some(&home), true),
            None,
            "{path}"
        );
    }
}

/// MESH-ISSUE.57: `fs_write` never makes a link. It writes a regular file,
/// and a link already at the path that leads out of the roots is refused
/// and left as it was.
#[cfg(unix)]
#[test]
fn given_an_fs_write_should_never_create_or_follow_a_link_out_of_the_roots() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonical().unwrap();
    let (project, outside) = (base.join("project"), base.join("home/.ssh"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("id"), "secret").unwrap();
    let roots = vec![project.clone()];
    let data = BASE64_STANDARD.encode("new");

    let fresh = project.join("fresh");
    let written = fs_write(&fresh.to_string_lossy(), &roots, &data, None, false);
    assert!(
        matches!(written, Response::FsWriteResult { .. }),
        "{written:?}"
    );
    assert!(
        std::fs::symlink_metadata(&fresh)
            .unwrap()
            .file_type()
            .is_file()
    );

    let link = project.join("link");
    std::os::unix::fs::symlink(outside.join("id"), &link).unwrap();
    let refused = fs_write(&link.to_string_lossy(), &roots, &data, None, false);
    assert!(matches!(refused, Response::Error { .. }), "{refused:?}");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("id")).unwrap(),
        "secret"
    );
}

#[cfg(unix)]
#[test]
fn given_skill_links_should_open_only_skill_folders_outside_home_and_its_dot_dirs() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonical().unwrap();
    let home = base.join("home");
    let skills = home.join(".agents/skills");
    std::fs::create_dir_all(&skills).unwrap();
    let skill = |dir: &Path| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
    };
    let checkout = base.join("checkout/review");
    skill(&checkout);
    symlink(&checkout, skills.join("review")).unwrap();
    // Not skills, or too much to open.
    std::fs::create_dir_all(base.join("plain")).unwrap();
    symlink(base.join("plain"), skills.join("plain")).unwrap();
    symlink(&home, skills.join("notes")).unwrap();
    symlink("/", skills.join("root")).unwrap();
    skill(&home.join(".ssh/keys"));
    symlink(home.join(".ssh/keys"), skills.join("keys")).unwrap();
    // A skill at $HOME itself.
    std::fs::write(home.join("SKILL.md"), "---\nname: home\n---\n").unwrap();
    symlink(&home, skills.join("home")).unwrap();

    let mut roots = FsRoots::default();
    add_skill_roots(&mut roots, &skills, Some(&home));
    assert_eq!(roots.writable, [skills.canonical().unwrap(), checkout]);
    assert_eq!(roots.all, roots.writable);
}

#[test]
fn given_a_git_path_should_judge_it_by_the_platforms_separators() {
    for path in ["src/a.rs", "HEAD", "HEAD:src/a.rs", ":2:a.rs", "a..b"] {
        assert!(has_plain_segments(path, false), "{path}");
        assert!(has_plain_segments(path, true), "{path}");
    }
    for path in ["", "/a", "a/", "../a", "a/../b", "./a"] {
        assert!(!has_plain_segments(path, false), "{path:?}");
        assert!(!has_plain_segments(path, true), "{path:?}");
    }
    assert!(has_plain_segments("src\\a.rs", true));
    for path in [
        "\\a",
        "..\\a",
        "src\\..\\..\\a",
        "a\\",
        "C:\\a",
        "c:/a",
        "C:a",
    ] {
        assert!(!has_plain_segments(path, true), "{path}");
    }
    // Elsewhere a backslash is part of a name.
    assert!(has_plain_segments("odd\\name", false));
}
