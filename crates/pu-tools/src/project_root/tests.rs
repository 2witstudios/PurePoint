use super::*;
fn git(root: &Path, args: &[&str]) {
    let output = pu_core::git_env::git()
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
fn given_root_subdirectory_and_linked_worktree_should_route_to_primary_project() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    std::fs::create_dir(root.join(".pu")).unwrap();
    pu_core::manifest::write_manifest(
        &root,
        &pu_core::types::Manifest::new(root.to_string_lossy().into_owned()),
    )
    .unwrap();
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    let sub = root.join("deep/path");
    std::fs::create_dir_all(&sub).unwrap();
    let linked = temp.path().join("linked");
    git(
        &root,
        &["worktree", "add", "-b", "feature", linked.to_str().unwrap()],
    );
    let linked_sub = linked.join("sub");
    std::fs::create_dir(&linked_sub).unwrap();
    let expected = pu_core::canon::canonicalize(&root)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    for cwd in [&root, &sub, &linked, &linked_sub] {
        assert_eq!(resolve_root(None, None, cwd).unwrap(), expected);
    }
    assert_eq!(
        resolve_root(
            Some(root.to_str().unwrap()),
            Some("/does/not/exist"),
            &linked
        )
        .unwrap(),
        expected
    );
    assert_eq!(
        resolve_root(None, Some(root.to_str().unwrap()), temp.path()).unwrap(),
        expected
    );
    assert!(resolve_root(None, None, temp.path()).is_err());
}
#[test]
fn given_separate_git_dir_should_route_to_primary_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let metadata = temp.path().join("metadata/.git");
    std::fs::create_dir(metadata.parent().unwrap()).unwrap();
    git(
        &root,
        &["init", "--separate-git-dir", metadata.to_str().unwrap()],
    );
    let expected = pu_core::canon::canonicalize(&root)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(resolve_root(None, None, &root).unwrap(), expected);
    let sub = root.join("nested");
    std::fs::create_dir(&sub).unwrap();
    assert_eq!(resolve_root(None, None, &sub).unwrap(), expected);
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    let linked = temp.path().join("linked");
    git(
        &root,
        &["worktree", "add", "-b", "feature", linked.to_str().unwrap()],
    );
    let unavailable = resolve_root(None, None, &linked).unwrap_err().to_string();
    assert!(unavailable.contains("use --project-root or PU_PROJECT_ROOT"));
    // Git does not record the primary path in separate metadata. An explicit
    // project path remains authoritative for agents in such linked worktrees.
    assert_eq!(
        resolve_root(Some(root.to_str().unwrap()), None, &linked).unwrap(),
        expected
    );
    assert_eq!(
        resolve_root(None, Some(root.to_str().unwrap()), &linked).unwrap(),
        expected
    );
}
