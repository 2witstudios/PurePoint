use std::path::Path;
use std::process::Command;

use pu_core::manifest::read_manifest;
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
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
        .unwrap();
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
    let bytes = format!("{}\n", serde_json::to_string(request).unwrap());
    stream.get_mut().write_all(bytes.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_line(&mut reply).await.unwrap();
    serde_json::from_str(&reply).unwrap()
}

fn cli(socket: Option<&Path>, root: &Path, cwd: &Path, args: &[&str]) -> serde_json::Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pu"));
    if let Some(socket) = socket {
        command.arg("--socket").arg(socket);
    }
    let output = command
        .arg("--project")
        .arg(root)
        .args(args)
        .current_dir(cwd)
        .env_remove("PU_PROJECT_ROOT")
        .env_remove("PU_AGENT_ID")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_migrated_parent_should_land_two_child_reviews_in_one_integration_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    let remote = tmp.path().join("remote.git");
    let review = tmp.path().join("review");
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

    let create = |name: &str| Request::CreateWorktree {
        project_root: project_root.clone(),
        name: Some(name.into()),
        base: None,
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
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert!(matches!(
        send(&socket, &Request::Status { project_root: project_root.clone(), agent_id: None }).await,
        Response::Error { code, .. } if code == "MANIFEST_MIGRATION_REQUIRED"
    ));
    assert_eq!(
        cli(
            None,
            &root,
            &root,
            &["migrate-worktrees", "--apply", "--json"]
        )["applied"],
        true
    );

    let parent = pu_core::paths::worktree_path(&root, &parent_id);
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
        let checkout = pu_core::paths::worktree_path(&root, &worktree_id);
        let base = cli(
            Some(&socket),
            &root,
            &checkout,
            &["worktree-base", "--json"],
        );
        assert_eq!(base["base_branch"], "pu/integration");
        assert_eq!(base["parent_worktree_id"], parent_id);
        assert!(checkout.join("parent.txt").is_file());
        std::fs::write(checkout.join(file), "reviewed change\n").unwrap();
        git(&checkout, &["add", file]);
        git(&checkout, &["commit", "-m", file]);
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
