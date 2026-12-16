use std::path::{Path, PathBuf};

use pu_core::manifest::read_manifest;
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn git_output(root: &Path, args: &[&str]) -> std::process::Output {
    pu_core::git_env::git()
        .current_dir(root)
        .args([
            "-c",
            "user.email=review@example.invalid",
            "-c",
            "user.name=Review fixture",
        ])
        .args(["-c", "core.hooksPath=.git/unused-hooks"])
        .args(args)
        .output()
        .unwrap()
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = git_output(root, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

async fn send(socket: &Path, request: &Request) -> Response {
    let endpoint = pu_transport::Endpoint::for_socket(socket).unwrap();
    let mut stream = BufReader::new(pu_transport::connect(&endpoint).await.unwrap());
    send_on(&mut stream, request).await
}

async fn send_on(stream: &mut BufReader<pu_transport::Stream>, request: &Request) -> Response {
    let bytes = format!("{}\n", serde_json::to_string(request).unwrap());
    stream.get_mut().write_all(bytes.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_line(&mut reply).await.unwrap();
    serde_json::from_str(&reply).unwrap()
}

/// Keeps `root`'s worktrees in `dir` (`worktrees.dir`), so the test's
/// in-process daemon and its `pu` processes agree on them and the user's
/// `~/.pu/worktrees` is left alone.
fn keep_worktrees_in(root: &Path, dir: &Path) {
    let config = pu_core::paths::config_path(root);
    let mut text = std::fs::read_to_string(&config).unwrap_or_default();
    text.push_str(&format!(
        "\nworktrees:\n  dir: {:?}\n",
        dir.to_string_lossy()
    ));
    std::fs::write(config, text).unwrap();
}

fn cli_output(
    socket: Option<&Path>,
    root: Option<&Path>,
    cwd: &Path,
    args: &[&str],
) -> std::process::Output {
    let mut command = pu_core::process::command(env!("CARGO_BIN_EXE_pu"));
    command.env("PU_DAEMON_PARENT_PID", std::process::id().to_string());
    if let Some(socket) = socket {
        command.arg("--socket").arg(socket);
    }
    if let Some(root) = root {
        command.arg("--project").arg(root);
    }
    command
        .args(args)
        .current_dir(cwd)
        .env_remove("PU_PROJECT_ROOT")
        .env_remove("PU_AGENT_ID")
        .output()
        .unwrap()
}

fn cli(socket: Option<&Path>, root: Option<&Path>, cwd: &Path, args: &[&str]) -> serde_json::Value {
    let output = cli_output(socket, root, cwd, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn given_explicit_project_should_reject_batch_migration_in_either_flag_position() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_str().unwrap();
    for args in [
        ["--project", root, "migrate-worktrees", "--all", "--apply"],
        ["migrate-worktrees", "--project", root, "--all", "--apply"],
    ] {
        let output = pu_core::process::command(env!("CARGO_BIN_EXE_pu"))
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .args(args)
            .env("HOME", root)
            .env("USERPROFILE", root)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("--project"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_mixed_registered_projects_should_migrate_online_in_one_batch() {
    let temp = tempfile::tempdir().unwrap();
    let home = pu_core::canon::canonicalize(temp.path()).unwrap();
    let daemon_dir = home.join(".pu");
    std::fs::create_dir(&daemon_dir).unwrap();
    let socket = daemon_dir.join("daemon.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry.clone()).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let server_task = tokio::spawn(async move { server.run().await.unwrap() });

    let make_project = |root: &Path| {
        std::fs::create_dir_all(root).unwrap();
        git(root, &["init", "-b", "main"]);
        git(root, &["commit", "--allow-empty", "-m", "initial project"]);
    };
    let to_legacy = |root: &Path| {
        let mut old = serde_json::to_value(read_manifest(root).unwrap()).unwrap();
        old["version"] = 1.into();
        let mut entries = old
            .as_object_mut()
            .unwrap()
            .remove("worktreesById")
            .unwrap();
        for entry in entries.as_object_mut().unwrap().values_mut() {
            entry.as_object_mut().unwrap().remove("parentWorktreeId");
        }
        old["worktrees"] = entries;
        let legacy = pu_core::paths::legacy_manifest_path(root);
        #[cfg(unix)]
        std::fs::remove_file(&legacy).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&legacy).unwrap();
        std::fs::remove_file(pu_core::paths::manifest_path(root)).unwrap();
        let bytes = serde_json::to_vec(&old).unwrap();
        std::fs::write(legacy, &bytes).unwrap();
        bytes
    };

    let mut projects = Vec::new();
    for name in ["first", "second", "current", "unregistered", "removed"] {
        let root = home.join(name);
        make_project(&root);
        let project_root = root.to_str().unwrap().to_owned();
        assert!(matches!(
            send(
                &socket,
                &Request::Init {
                    project_root: project_root.clone()
                }
            )
            .await,
            Response::InitResult { created: true }
        ));
        keep_worktrees_in(&root, &home.join("worktrees").join(name));
        let Response::CreateWorktreeResult { worktree_id } = send(
            &socket,
            &Request::CreateWorktree {
                project_root,
                name: Some("existing".into()),
                base: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            },
        )
        .await
        else {
            panic!("fixture worktree was not created");
        };
        let checkout = pu_core::worktree_layout::new_worktree_path(&root, &worktree_id).unwrap();
        std::fs::write(checkout.join("local-change.txt"), name).unwrap();
        let head = git(&checkout, &["rev-parse", "HEAD"]);
        let manifest = if name == "current" {
            std::fs::read(pu_core::paths::manifest_path(&root)).unwrap()
        } else {
            to_legacy(&root)
        };
        projects.push((root, worktree_id, checkout, head, manifest));
    }

    // Exercise the durable selection independently from the already-running engine.
    let private_home = pu_core::paths::machine_home_state_path(&registry);
    for root in [&home, &private_home] {
        std::fs::create_dir_all(pu_core::paths::pu_dir(root)).unwrap();
        std::fs::write(
            pu_core::paths::legacy_manifest_path(root),
            b"exclude this scope",
        )
        .unwrap();
    }
    let broken = home.join("broken");
    make_project(&broken);
    std::fs::create_dir(pu_core::paths::pu_dir(&broken)).unwrap();
    let broken_manifest = pu_core::paths::legacy_manifest_path(&broken);
    std::fs::write(&broken_manifest, b"invalid JSON").unwrap();
    let saved_roots = [
        &projects[0].0,
        &projects[1].0,
        &projects[2].0,
        &projects[0].0,
        &projects[4].0,
        &home,
        &private_home,
    ];
    let save_registry = |roots: &[&PathBuf]| {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "registered": roots,
            "removed": [&projects[4].0],
        }))
        .unwrap();
        std::fs::write(&registry, &bytes).unwrap();
        bytes
    };
    // Report the failure first to prove the batch reaches later projects.
    let registry_bytes = save_registry(&[&[&broken], &saved_roots[..]].concat());
    let batch = |home: &Path, apply: bool, success: bool, guidance_count: usize| {
        let mut command = pu_core::process::command(env!("CARGO_BIN_EXE_pu"));
        command.env("PU_DAEMON_PARENT_PID", std::process::id().to_string());
        command.args(["migrate-worktrees", "--all", "--json"]);
        if apply {
            command.arg("--apply");
        }
        let output = command
            .current_dir(&projects[3].0)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("PU_PROJECT_ROOT", &projects[3].0)
            .env("PU_ENGINE_PATH", home.join("must-not-start-an-engine"))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), success, "{stderr}");
        assert_eq!(
            stderr
                .matches("relaunch PurePoint and its daemon once")
                .count(),
            guidance_count,
            "{stderr}"
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let status = |root: &Path| Request::Status {
        project_root: root.to_str().unwrap().to_owned(),
        agent_id: None,
    };

    let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
    let mut connection = BufReader::new(pu_transport::connect(&endpoint).await.unwrap());
    let Response::HealthReport { pid, .. } = send_on(&mut connection, &Request::Health).await
    else {
        panic!("fixture daemon was not running");
    };
    let preview = batch(&home, false, false, 0);
    assert_eq!(preview.as_array().unwrap().len(), 4);
    assert_eq!(preview[0]["projectRoot"], broken.to_str().unwrap());
    assert!(preview[0]["error"].is_string());
    for (index, (root, _, _, _, manifest)) in projects.iter().take(2).enumerate() {
        let project = &preview[index + 1];
        assert_eq!(project["projectRoot"], root.to_str().unwrap());
        assert_eq!(project["applied"], false);
        assert_eq!(project["worktrees"].as_array().unwrap().len(), 1);
        assert_eq!(
            std::fs::read(pu_core::paths::legacy_manifest_path(root)).unwrap(),
            *manifest
        );
        assert!(matches!(
            send(&socket, &status(root)).await,
            Response::Error { code, .. } if code == "MANIFEST_MIGRATION_REQUIRED"
        ));
    }
    assert_eq!(preview[3]["alreadyMigrated"], true);

    let applied = batch(&home, true, false, 1);
    assert_eq!(applied.as_array().unwrap().len(), 4);
    assert!(applied[0]["error"].is_string());
    assert_eq!(std::fs::read(&broken_manifest).unwrap(), b"invalid JSON");
    assert_eq!(std::fs::read(&registry).unwrap(), registry_bytes);
    for (index, (root, id, _, _, original)) in projects.iter().take(2).enumerate() {
        assert_eq!(applied[index + 1]["applied"], true);
        assert_eq!(
            std::fs::read(pu_core::paths::manifest_backup_path(root)).unwrap(),
            *original
        );
        let Response::StatusReport { worktrees, .. } =
            send_on(&mut connection, &status(root)).await
        else {
            panic!("the compatible engine should read v2 over the existing connection");
        };
        assert_eq!(worktrees[0].id, *id);
    }
    let snapshot = |root: &Path| std::fs::read(pu_core::paths::manifest_path(root)).unwrap();
    let migrated = [snapshot(&projects[0].0), snapshot(&projects[1].0)];
    let partial_retry = batch(&home, true, false, 0);
    assert_eq!(partial_retry.as_array().unwrap().len(), 4);
    assert!(partial_retry[0]["error"].is_string());
    assert_eq!(partial_retry[1]["alreadyMigrated"], true);
    assert_eq!(partial_retry[2]["alreadyMigrated"], true);

    let registry_bytes = save_registry(&saved_roots);
    let retry = batch(&home, true, true, 0);
    assert_eq!(retry.as_array().unwrap().len(), 3);
    for (index, (root, _, checkout, head, original)) in projects.iter().enumerate() {
        assert_eq!(git(checkout, &["rev-parse", "HEAD"]), *head);
        assert_eq!(git(checkout, &["branch", "--show-current"]), "pu/existing");
        assert_eq!(git(checkout, &["status", "--short"]), "?? local-change.txt");
        assert_eq!(
            std::fs::read_to_string(checkout.join("local-change.txt")).unwrap(),
            root.file_name().unwrap().to_str().unwrap()
        );
        if index < 3 {
            assert_eq!(retry[index]["alreadyMigrated"], true);
            assert_eq!(retry[index]["applied"], false);
            assert_eq!(snapshot(root), *migrated.get(index).unwrap_or(original));
            assert!(matches!(
                send(&socket, &status(root)).await,
                Response::StatusReport { .. }
            ));
        } else {
            assert_eq!(
                std::fs::read(pu_core::paths::legacy_manifest_path(root)).unwrap(),
                *original
            );
        }
    }
    assert!(matches!(
        send_on(&mut connection, &Request::Health).await,
        Response::HealthReport { pid: current, .. } if current == pid
    ));
    assert!(!server_task.is_finished());
    assert_eq!(std::fs::read(registry).unwrap(), registry_bytes);

    let offline_home = home.join("offline");
    let offline_dir = offline_home.join(".pu");
    std::fs::create_dir_all(&offline_dir).unwrap();
    let offline_registry = pu_core::paths::project_registry_path(&offline_dir.join("daemon.sock"));
    std::fs::write(
        offline_registry,
        serde_json::to_vec(&[&projects[2].0]).unwrap(),
    )
    .unwrap();
    let offline_preview = batch(&offline_home, false, true, 0);
    assert_eq!(offline_preview.as_array().unwrap().len(), 1);
    assert_eq!(offline_preview[0]["alreadyMigrated"], true);
    server_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_migrated_parent_should_land_two_child_reviews_in_one_integration_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    let remote = tmp.path().join("remote.git");
    let review = tmp.path().join("review");
    let divergent = tmp.path().join("divergent");
    let socket = tmp.path().join("pu.sock");
    std::fs::create_dir(&root).unwrap();
    let root = pu_core::canon::canonicalize(root).unwrap();
    let project_root = root.to_string_lossy().into_owned();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "initial project"]);
    git(tmp.path(), &["init", "--bare", remote.to_str().unwrap()]);
    git(
        &root,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&root, &["push", "origin", "main"]);

    let engine = pu_engine::engine::Engine::with_project_registry(
        pu_core::paths::project_registry_path(&socket),
    )
    .unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let server_task = tokio::spawn(async move { server.run().await.unwrap() });
    let init = Request::Init {
        project_root: project_root.clone(),
    };
    assert!(matches!(
        send(&socket, &init).await,
        Response::InitResult { created: true }
    ));
    keep_worktrees_in(&root, &tmp.path().join("worktrees"));

    let create = |name: &str| Request::CreateWorktree {
        project_root: project_root.clone(),
        name: Some(name.into()),
        base: None,
        fetch_base: false,
        allow_local_base: false,
        base_commit: None,
    };
    let Response::CreateWorktreeResult {
        worktree_id: parent_id,
    } = send(&socket, &create("integration")).await
    else {
        panic!("integration worktree was not created");
    };
    let path = pu_core::paths::manifest_path(&root);
    let mut legacy = serde_json::to_value(read_manifest(&root).unwrap()).unwrap();
    legacy["version"] = 1.into();
    let mut old_worktrees = legacy
        .as_object_mut()
        .unwrap()
        .remove("worktreesById")
        .unwrap();
    old_worktrees[&parent_id]
        .as_object_mut()
        .unwrap()
        .remove("parentWorktreeId");
    legacy["worktrees"] = old_worktrees;
    std::fs::remove_file(&path).unwrap();
    let legacy_path = pu_core::paths::legacy_manifest_path(&root);
    #[cfg(unix)]
    std::fs::remove_file(&legacy_path).unwrap();
    #[cfg(windows)]
    std::fs::remove_dir(&legacy_path).unwrap();
    std::fs::write(legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert!(matches!(
        send(&socket, &Request::Status { project_root: project_root.clone(), agent_id: None }).await,
        Response::Error { code, .. } if code == "MANIFEST_MIGRATION_REQUIRED"
    ));
    assert_eq!(
        cli(
            None,
            Some(&root),
            &root,
            &["migrate-worktrees", "--apply", "--json"]
        )["applied"],
        true
    );
    assert!(path.is_file());
    assert!(!pu_core::paths::legacy_manifest_path(&root).exists());

    let parent = pu_core::worktree_layout::new_worktree_path(&root, &parent_id).unwrap();
    std::fs::write(parent.join("parent.txt"), "integration context\n").unwrap();
    git(&parent, &["add", "parent.txt"]);
    git(&parent, &["commit", "-m", "integration context"]);
    git(&parent, &["push", "origin", "pu/integration"]);

    let mut child_ids = Vec::new();
    for (name, file) in [
        ("integration-first", "first.txt"),
        ("integration-second", "second.txt"),
    ] {
        let request = Request::NestedWorktree {
            project_root: project_root.clone(),
            parent_worktree_id: parent_id.clone(),
            request: Box::new(create(name)),
        };
        let response = send(&socket, &request).await;
        let Response::CreateWorktreeResult { worktree_id } = response else {
            panic!("child was not created: {response:?}");
        };
        let checkout = pu_core::worktree_layout::new_worktree_path(&root, &worktree_id).unwrap();
        let base = cli(Some(&socket), None, &checkout, &["worktree-base", "--json"]);
        assert_eq!(base["base_branch"], "pu/integration");
        assert_eq!(base["parent_worktree_id"], parent_id);
        git(&checkout, &["checkout", "--detach"]);
        let detached = cli_output(Some(&socket), None, &checkout, &["worktree-base", "--json"]);
        assert!(!detached.status.success());
        assert!(String::from_utf8_lossy(&detached.stderr).contains("no checked-out branch"));
        git(&checkout, &["checkout", &format!("pu/{name}")]);
        assert!(checkout.join("parent.txt").is_file());
        std::fs::write(checkout.join(file), "reviewed change\n").unwrap();
        git(&checkout, &["add", file]);
        git(&checkout, &["commit", "-m", file]);
        let response = send(
            &socket,
            &Request::Diff {
                project_root: project_root.clone(),
                worktree_id: Some(worktree_id.clone()),
                stat: false,
            },
        )
        .await;
        let Response::DiffResult { diffs } = response else {
            panic!("child diff was unavailable: {response:?}");
        };
        let [diff] = diffs.as_slice() else {
            panic!("expected one child diff")
        };
        assert_eq!(diff.error, None);
        assert_eq!(diff.base_branch.as_deref(), Some("pu/integration"));
        assert_eq!(diff.files_changed, 1);
        assert!(diff.diff_output.contains(&format!("+++ b/{file}")));
        assert!(!diff.diff_output.contains("parent.txt"));
        git(&checkout, &["push", "origin", "HEAD"]);
        child_ids.push(worktree_id);
    }

    git(
        tmp.path(),
        &[
            "clone",
            "--branch",
            "pu/integration",
            remote.to_str().unwrap(),
            review.to_str().unwrap(),
        ],
    );
    git(
        tmp.path(),
        &[
            "clone",
            "--branch",
            "pu/integration",
            remote.to_str().unwrap(),
            divergent.to_str().unwrap(),
        ],
    );
    git(
        &divergent,
        &["commit", "--allow-empty", "-m", "divergent local work"],
    );
    let divergent_tip = git(&divergent, &["rev-parse", "HEAD"]);
    for (child, file) in [
        ("integration-first", "first.txt"),
        ("integration-second", "second.txt"),
    ] {
        let remote_child = format!("origin/pu/{child}");
        assert_eq!(
            git(
                &review,
                &["diff", "--name-only", &format!("HEAD...{remote_child}")]
            ),
            file
        );
        git(&review, &["merge", "--no-ff", "--no-edit", &remote_child]);
    }
    git(&review, &["push", "origin", "pu/integration"]);
    let rejected = git_output(
        &divergent,
        &["pull", "--ff-only", "origin", "pu/integration"],
    );
    assert!(!rejected.status.success());
    assert_eq!(git(&divergent, &["rev-parse", "HEAD"]), divergent_tip);
    assert!(git(&parent, &["status", "--short"]).is_empty());
    git(&parent, &["pull", "--ff-only", "origin", "pu/integration"]);
    assert!(parent.join("first.txt").is_file() && parent.join("second.txt").is_file());
    assert!(!root.join("first.txt").exists());

    let result = send(
        &socket,
        &Request::DeleteWorktreeLocal {
            project_root: project_root.clone(),
            worktree_id: parent_id.clone(),
        },
    )
    .await;
    assert!(matches!(result, Response::Error { .. }));
    for id in child_ids.into_iter().chain(std::iter::once(parent_id)) {
        assert!(matches!(
            send(
                &socket,
                &Request::DeleteWorktreeLocal {
                    project_root: project_root.clone(),
                    worktree_id: id,
                }
            )
            .await,
            Response::DeleteWorktreeResult {
                directory_removed: true,
                remote_deleted: false,
                ..
            }
        ));
    }
    assert!(read_manifest(&root).unwrap().worktrees.is_empty());
    assert!(matches!(
        send(&socket, &Request::Shutdown).await,
        Response::ShuttingDown
    ));
    server_task.await.unwrap();
}
