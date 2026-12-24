// Talks to the daemon over its Unix socket.
#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use pu_engine::test_isolation;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn wire(socket: &Path, request: Request) -> Response {
    let stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all(format!("{}\n", serde_json::to_string(&request).unwrap()).as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(reader).read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn read_response(reader: &mut BufReader<tokio::net::UnixStream>) -> Response {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("client waited for a daemon response")
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn subscribe_projects(socket: &Path) -> BufReader<tokio::net::UnixStream> {
    let stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    let mut reader = BufReader::new(stream);
    reader
        .get_mut()
        .write_all(b"{\"type\":\"subscribe_projects\"}\n")
        .await
        .unwrap();
    assert!(matches!(
        read_response(&mut reader).await,
        Response::ProjectsSubscribed
    ));
    reader
}

async fn roots(reader: &mut BufReader<tokio::net::UnixStream>) -> Vec<String> {
    match read_response(reader).await {
        Response::ProjectsChanged { projects, .. } => projects,
        other => panic!("unexpected {other:?}"),
    }
}

async fn cli(socket: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(socket)
    .args(args)
    .current_dir(cwd)
    .output()
    .await
    .unwrap()
}

async fn json(socket: &Path, cwd: &Path, args: &[&str]) -> serde_json::Value {
    let output = cli(socket, cwd, args).await;
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

async fn git(root: &Path, args: &[&str]) {
    let output = tokio::process::Command::from(test_isolation::git())
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_cli_outside_projects_should_query_and_control_agents_globally_with_explicit_scope() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry.clone()).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let first = tmp.path().join("first");
    let second = tmp.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let first_root = first.canonical().unwrap();
    let first_s = first_root.to_str().unwrap();
    let second_root = second.canonical().unwrap();
    let second_s = second_root.to_str().unwrap();
    for root in [first_s, second_s] {
        let result = json(&socket, &outside, &["--project", root, "init", "--json"]).await;
        assert_eq!(result["created"], true);
    }
    // Explicit project takes precedence over a builder's inherited project.
    let output = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(&socket)
    .args(["--project", first_s, "status", "--json"])
    .env("PU_PROJECT_ROOT", "/nonexistent-inherited-project")
    .current_dir(&outside)
    .output()
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let projects = json(&socket, &outside, &["projects", "list", "--json"]).await;
    assert_eq!(projects["summary"]["projects"], 2);
    assert_eq!(projects["complete"], true);
    assert_eq!(projects["projects"][0]["project_root"], first_s);
    let inherited = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(&socket)
    .args(["agents", "list", "--json"])
    .env("PU_PROJECT_ROOT", "/unrelated-builder-project")
    .current_dir(&outside)
    .output()
    .await
    .unwrap();
    assert!(inherited.status.success());
    let inherited: serde_json::Value = serde_json::from_slice(&inherited.stdout).unwrap();
    assert!(inherited["project_root"].is_null());
    assert_eq!(inherited["summary"]["projects"], 2);
    git(&first, &["init", "-b", "main"]).await;
    git(
        &first,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )
    .await;
    let root_agent = json(
        &socket,
        &outside,
        &[
            "--project",
            second_s,
            "spawn",
            "--root",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--json",
        ],
    )
    .await;
    let root_id = root_agent["agent_id"].as_str().unwrap();
    let worktree_agent = json(
        &socket,
        &outside,
        &[
            "--project",
            first_s,
            "spawn",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--name",
            "feature",
            "--json",
        ],
    )
    .await;
    let wt_id = worktree_agent["agent_id"].as_str().unwrap();
    let board = json(&socket, &outside, &["status", "--json"]).await;
    assert_eq!(board["type"], "machine_status");
    let board_projects = board["projects"].as_array().unwrap();
    assert_eq!(board_projects.len(), 2);
    let first_section = board_projects
        .iter()
        .find(|p| p["project_root"] == first_s)
        .unwrap();
    assert_eq!(first_section["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(
        first_section["worktrees"][0]["agents"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    let second_section = board_projects
        .iter()
        .find(|p| p["project_root"] == second_s)
        .unwrap();
    assert_eq!(second_section["agents"].as_array().unwrap().len(), 1);
    let agents = json(
        &socket,
        &outside,
        &["agents", "list", "--global", "--state", "running", "--json"],
    )
    .await;
    assert_eq!(agents["agents"].as_array().unwrap().len(), 2);
    assert!(
        agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == wt_id
                && a["project_root"] == first_s
                && !a["worktree_id"].is_null())
    );
    let worktrees = json(&socket, &outside, &["worktrees", "list", "--json"]).await;
    assert_eq!(worktrees["worktrees"][0]["project_root"], first_s);
    let status = json(&socket, &outside, &["status", "--agent", wt_id, "--json"]).await;
    assert_eq!(status["id"], wt_id);
    let inherited_target = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(&socket)
    .args(["status", "--agent", wt_id, "--json"])
    .env("PU_PROJECT_ROOT", "/unrelated-builder-project")
    .current_dir(&outside)
    .output()
    .await
    .unwrap();
    assert!(
        inherited_target.status.success(),
        "{}",
        String::from_utf8_lossy(&inherited_target.stderr)
    );
    let inherited_target: serde_json::Value =
        serde_json::from_slice(&inherited_target.stdout).unwrap();
    assert_eq!(inherited_target["id"], wt_id);

    // Scoped session actions must reject an agent belonging to another project.
    let rejected = cli(
        &socket,
        &outside,
        &["--project", first_s, "send", root_id, "wrong", "--json"],
    )
    .await;
    assert!(!rejected.status.success());
    let rejected_json: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(rejected_json["type"], "error");
    json(
        &socket,
        &outside,
        &["send", root_id, "hello-global", "--json"],
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let logs = json(&socket, &outside, &["logs", root_id, "--json"]).await;
            if logs["data"].as_str().unwrap().contains("hello-global") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    json(
        &socket,
        &outside,
        &[
            "--project",
            second_s,
            "trigger",
            "preset",
            "create",
            "global-routing",
            "--on",
            "turn-finished",
            "--send",
            "continue",
            "--json",
        ],
    )
    .await;
    let preset = json(
        &socket,
        &outside,
        &[
            "--project",
            second_s,
            "trigger",
            "preset",
            "show",
            "global-routing",
            "--json",
        ],
    )
    .await;
    assert_eq!(preset["preset"]["triggers"][0]["event"], "turn_finished");
    let bench = json(&socket, &outside, &["bench", root_id, "--json"]).await;
    assert_eq!(bench["suspended"][0], root_id);
    let after = json(&socket, &outside, &["agents", "list", "--json"]).await;
    assert_eq!(after["summary"]["running"], 1);
    assert_eq!(after["summary"]["suspended"], 1);
    let scoped = json(
        &socket,
        &outside,
        &["--project", second_s, "agents", "list", "--json"],
    )
    .await;
    assert_eq!(scoped["agents"].as_array().unwrap().len(), 1);
    let resumed = json(&socket, &outside, &["play", root_id, "--json"]).await;
    assert_eq!(resumed["agent_id"], root_id);
    let resumed_agents = json(
        &socket,
        &outside,
        &["agents", "list", "--state", "running", "--json"],
    )
    .await;
    assert!(
        resumed_agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == root_id && a["project_root"] == second_s)
    );
    json(&socket, &outside, &["kill", "--agent", root_id, "--json"]).await;
    let killed = json(&socket, &outside, &["kill", "--agent", wt_id, "--json"]).await;
    assert_eq!(killed["killed"][0], wt_id);
    // Live standalone shells remain visible without a project manifest.
    let shell_id = match wire(
        &socket,
        Request::SpawnShell {
            cwd: outside.to_string_lossy().into_owned(),
        },
    )
    .await
    {
        Response::SpawnResult { agent_id, .. } => agent_id,
        other => panic!("unexpected response: {other:?}"),
    };
    let shells = json(
        &socket,
        &outside,
        &["agents", "list", "--state", "running", "--json"],
    )
    .await;
    assert!(
        shells["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == shell_id && a["project_root"].is_null())
    );
    assert_eq!(
        json(
            &socket,
            &outside,
            &["status", "--agent", &shell_id, "--json"]
        )
        .await["id"],
        shell_id
    );
    assert_eq!(
        json(&socket, &outside, &["kill", "--agent", &shell_id, "--json"]).await["killed"][0],
        shell_id
    );
    assert!(matches!(
        wire(&socket, Request::Shutdown).await,
        Response::ShuttingDown
    ));
    handle.await.unwrap();
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let restored = json(&socket, &outside, &["status", "--json"]).await;
    assert_eq!(restored["type"], "machine_status");
    let restored_projects = restored["projects"].as_array().unwrap();
    assert_eq!(restored_projects.len(), 2);
    let none_running = restored_projects.iter().all(|p| {
        p["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["status"] != "running")
            && p["worktrees"].as_array().unwrap().iter().all(|wt| {
                wt["agents"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|a| a["status"] != "running")
            })
    });
    assert!(none_running);
    wire(&socket, Request::Shutdown).await;
    handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_projects_add_and_remove_should_change_what_every_client_lists() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let root = project.canonical().unwrap();
    let root_s = root.to_str().unwrap();

    // A relative path resolves against the current directory.
    let added = json(
        &socket,
        tmp.path(),
        &["projects", "add", "project", "--json"],
    )
    .await;
    assert_eq!(added["created"], true);
    let listed = json(&socket, tmp.path(), &["projects", "list", "--json"]).await;
    assert_eq!(listed["projects"][0]["project_root"], root_s);

    // An agent's inherited PU_PROJECT_ROOT never chooses what to remove.
    let inherited = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    .arg("--socket")
    .arg(&socket)
    .args(["projects", "remove", "--json"])
    .current_dir(tmp.path())
    .env("PU_PROJECT_ROOT", root_s)
    .output()
    .await
    .unwrap();
    assert!(
        inherited.status.success(),
        "{}",
        String::from_utf8_lossy(&inherited.stderr)
    );
    let inherited: serde_json::Value = serde_json::from_slice(&inherited.stdout).unwrap();
    assert_eq!(inherited["removed"], false);
    let listed = json(&socket, tmp.path(), &["projects", "list", "--json"]).await;
    assert_eq!(listed["projects"][0]["project_root"], root_s);

    let removed = json(
        &socket,
        tmp.path(),
        &["projects", "remove", root_s, "--json"],
    )
    .await;
    assert_eq!(removed["removed"], true);
    assert!(pu_core::paths::manifest_path(&root).exists());
    let listed = json(&socket, tmp.path(), &["projects", "list", "--json"]).await;
    assert_eq!(listed["projects"], serde_json::json!([]));
    match wire(&socket, Request::Health).await {
        Response::HealthReport { projects, .. } => assert!(projects.is_empty()),
        other => panic!("unexpected {other:?}"),
    }
    handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_global_removal_should_notify_two_clients_and_survive_reconnect_and_restart() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("removal.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let start = || {
        let engine = pu_engine::engine::Engine::with_project_registry(registry.clone()).unwrap();
        let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
        tokio::spawn(async move { server.run().await.unwrap() })
    };
    let server = start();
    let mut first = subscribe_projects(&socket).await;
    let mut second = subscribe_projects(&socket).await;
    assert!(roots(&mut first).await.is_empty());
    assert!(roots(&mut second).await.is_empty());

    let root = tmp.path().join("project");
    let unrelated = tmp.path().join("unrelated");
    let worktree = tmp.path().join("worktree");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonical().unwrap();
    let root_s = root.to_str().unwrap();
    git(&root, &["init", "-b", "main"]).await;
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    )
    .await;
    git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "fixture",
            worktree.to_str().unwrap(),
        ],
    )
    .await;
    std::fs::write(root.join("checkout.txt"), "checkout").unwrap();
    json(&socket, tmp.path(), &["projects", "add", root_s, "--json"]).await;
    let layout = root.join(".pu/workspaces.json");
    let saved_layout = r#"{"workspaces":[],"fixture":"remember me"}"#;
    std::fs::write(&layout, saved_layout).unwrap();
    let project_data = root.join(".pu/fixture.txt");
    std::fs::write(&project_data, "keep project data").unwrap();
    let manifest = std::fs::read(pu_core::paths::manifest_path(&root)).unwrap();
    assert_eq!(roots(&mut first).await, [root_s]);
    assert_eq!(roots(&mut second).await, [root_s]);

    std::fs::create_dir(&unrelated).unwrap();
    let unrelated = unrelated.canonical().unwrap();
    let unrelated_s = unrelated.to_str().unwrap();
    json(
        &socket,
        tmp.path(),
        &["projects", "add", unrelated_s, "--json"],
    )
    .await;
    assert_eq!(roots(&mut first).await, [root_s, unrelated_s]);
    assert_eq!(roots(&mut second).await, [root_s, unrelated_s]);
    // Keep an unrelated, unavailable project in the registry while removing the target.
    std::fs::remove_file(pu_core::paths::manifest_path(&unrelated)).unwrap();
    let removed = json(
        &socket,
        tmp.path(),
        &["projects", "remove", root_s, "--json"],
    )
    .await;
    assert_eq!(removed["removed"], true);
    assert_eq!(roots(&mut first).await, [unrelated_s]);
    assert_eq!(roots(&mut second).await, [unrelated_s]);
    let mut second = subscribe_projects(&socket).await;
    assert_eq!(roots(&mut second).await, [unrelated_s]);

    drop(first);
    drop(second);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    let restarted = start();
    let mut first = subscribe_projects(&socket).await;
    let mut second = subscribe_projects(&socket).await;
    assert_eq!(roots(&mut first).await, [unrelated_s]);
    assert_eq!(roots(&mut second).await, [unrelated_s]);

    // This is the original v17 wire shape sent by both automatic and explicit opens.
    let mut legacy = BufReader::new(tokio::net::UnixStream::connect(&socket).await.unwrap());
    let init = serde_json::json!({"type": "init", "project_root": root_s}).to_string() + "\n";
    legacy.get_mut().write_all(init.as_bytes()).await.unwrap();
    let refusal = read_response(&mut legacy).await;
    assert!(
        matches!(&refusal, Response::Error { code, message, .. }
        if code == "PROJECT_REMOVED" && message.contains("updated PurePoint") && message.contains("pu projects add")),
        "{refusal:?}"
    );
    let listing = json(&socket, tmp.path(), &["projects", "list", "--json"]).await;
    assert_eq!(listing["projects"].as_array().unwrap().len(), 1);

    assert_eq!(
        std::fs::read_to_string(root.join("checkout.txt")).unwrap(),
        "checkout"
    );
    assert_eq!(
        std::fs::read(pu_core::paths::manifest_path(&root)).unwrap(),
        manifest
    );
    assert_eq!(
        std::fs::read_to_string(&project_data).unwrap(),
        "keep project data"
    );
    assert_eq!(std::fs::read_to_string(&layout).unwrap(), saved_layout);
    git(&root, &["show-ref", "--verify", "refs/heads/fixture"]).await;
    git(&worktree, &["rev-parse", "--verify", "HEAD"]).await;

    let reopened = json(&socket, tmp.path(), &["projects", "add", root_s, "--json"]).await;
    assert_eq!(reopened["created"], false);
    assert_eq!(roots(&mut first).await, [unrelated_s, root_s]);
    assert_eq!(roots(&mut second).await, [unrelated_s, root_s]);
    let reply = wire(
        &socket,
        Request::FsRead {
            path: layout.to_string_lossy().into_owned(),
            max_bytes: 4096,
        },
    )
    .await;
    assert!(
        matches!(&reply, Response::FsReadResult { data_base64, truncated: false, .. } if data_base64 == "eyJ3b3Jrc3BhY2VzIjpbXSwiZml4dHVyZSI6InJlbWVtYmVyIG1lIn0="),
        "{reply:?}"
    );
    restarted.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_managed_caller_should_exclude_it_from_direct_and_group_stops() {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("managed.sock");
    let project = pu_core::canon::canonicalize(tmp.path())
        .unwrap()
        .join("project");
    std::fs::create_dir(&project).unwrap();
    let root = project.to_str().unwrap();
    let engine = pu_engine::engine::Engine::with_project_registry(
        pu_core::paths::project_registry_path(&socket),
    )
    .unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let server = tokio::spawn(async move { server.run().await.unwrap() });
    json(&socket, &project, &["init", "--json"]).await;
    git(&project, &["init", "-b", "main"]).await;
    git(
        &project,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )
    .await;

    let worker = json(
        &socket,
        &project,
        &[
            "spawn",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--name",
            "worker",
            "--json",
        ],
    )
    .await;
    let worker_id = worker["agent_id"].as_str().unwrap();
    let worktree_id = worker["worktree_id"].as_str().unwrap();
    let peer = json(
        &socket,
        &project,
        &[
            "spawn",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--worktree",
            worktree_id,
            "--name",
            "peer",
            "--json",
        ],
    )
    .await;
    let peer_id = peer["agent_id"].as_str().unwrap();
    let root_agent = json(
        &socket,
        &project,
        &[
            "spawn",
            "--root",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--name",
            "root",
            "--json",
        ],
    )
    .await;
    let root_id = root_agent["agent_id"].as_str().unwrap();

    // Use the actual CLI and injected identity, against this test's daemon only.
    let managed = |id: &str, args: &[&str]| {
        let mut command = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            test_isolation::home(),
        ));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .arg("--socket")
            .arg(&socket)
            .args(args)
            .current_dir(tmp.path())
            .env("PU_PROJECT_ROOT", root)
            .env("PU_AGENT_ID", id);
        command.output()
    };
    for (args, message) in [
        (vec!["kill", "--agent", worker_id], "cannot kill self"),
        (vec!["bench", worker_id], "cannot bench self"),
    ] {
        let output = managed(worker_id, &args).await.unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
    }

    let output = managed(worker_id, &["bench", "--all", "--json"])
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bench: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let suspended = bench["suspended"].as_array().unwrap();
    assert_eq!(suspended.len(), 2);
    assert!(suspended.iter().any(|id| id == peer_id));
    assert!(suspended.iter().any(|id| id == root_id));

    let output = managed(worker_id, &["kill", "--worktree", worktree_id, "--json"])
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let kill: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(kill["skipped"], serde_json::json!([worker_id]));
    assert_eq!(kill["killed"], serde_json::json!([peer_id]));

    let owner_bench = json(&socket, &project, &["bench", "--all", "--json"]).await;
    assert_eq!(owner_bench["suspended"], serde_json::json!([worker_id]));

    let output = managed(root_id, &["kill", "--all", "--include-root", "--json"])
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bulk: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(bulk["skipped"], serde_json::json!([root_id]));
    assert_eq!(bulk["killed"], serde_json::json!([worker_id]));

    let owner = json(&socket, &project, &["kill", "--agent", root_id, "--json"]).await;
    assert_eq!(owner["killed"], serde_json::json!([root_id]));
    wire(&socket, Request::Shutdown).await;
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_any_cwd_plain_status_should_show_the_machine_board_and_project_commands_should_ask_for_one()
 {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let first = tmp.path().join("first");
    let second = tmp.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let first_root = first.canonical().unwrap();
    let first_s = first_root.to_str().unwrap();
    let second_root = second.canonical().unwrap();
    let second_s = second_root.to_str().unwrap();
    for root in [first_s, second_s] {
        let result = json(&socket, &outside, &["--project", root, "init", "--json"]).await;
        assert_eq!(result["created"], true);
    }
    let agent = json(
        &socket,
        &outside,
        &[
            "--project",
            second_s,
            "spawn",
            "--root",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--json",
        ],
    )
    .await;
    let agent_id = agent["agent_id"].as_str().unwrap();

    // Machine board from an unrelated cwd with no inherited project: both
    // registered projects appear, each with its own agents.
    let board = json(&socket, &outside, &["status", "--json"]).await;
    assert_eq!(board["type"], "machine_status");
    let projects = board["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    let second_section = projects
        .iter()
        .find(|p| p["project_root"] == second_s)
        .expect("board should include the project holding the agent");
    assert_eq!(second_section["agents"].as_array().unwrap().len(), 1);
    assert_eq!(second_section["agents"][0]["id"], agent_id);
    assert!(
        projects
            .iter()
            .find(|p| p["project_root"] == first_s)
            .expect("board should include the empty project")["worktrees"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // --project narrows back to the single-project report.
    let scoped = json(
        &socket,
        &outside,
        &["--project", second_s, "status", "--json"],
    )
    .await;
    assert_ne!(scoped["type"], "machine_status");
    assert_eq!(scoped["agents"].as_array().unwrap().len(), 1);

    // A folder-inherent command from an unregistered cwd names the real
    // options instead of surfacing a manifest error.
    let rejected = cli(&socket, &outside, &["spawn", "--json"]).await;
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        stderr.contains("not a project this daemon serves"),
        "{stderr}"
    );
    assert!(stderr.contains(first_s), "{stderr}");
    // The same command with an explicit project proceeds past the check.
    let routed = cli(
        &socket,
        &outside,
        &["--project", second_s, "spawn", "--json"],
    )
    .await;
    let routed_stderr = String::from_utf8_lossy(&routed.stderr);
    assert!(
        !routed_stderr.contains("not a project this daemon serves"),
        "{routed_stderr}"
    );

    // Machine pulse and diff cover both projects from an unrelated cwd.
    let pulse = json(&socket, &outside, &["pulse", "--json"]).await;
    assert_eq!(pulse["type"], "machine_pulse");
    assert_eq!(pulse["projects"].as_array().unwrap().len(), 2);
    let diff = json(&socket, &outside, &["diff", "--json"]).await;
    assert_eq!(diff["type"], "machine_diff");
    assert_eq!(diff["projects"].as_array().unwrap().len(), 2);

    // A worktree target resolves across the machine: the owning project's
    // section renders, projects without it stay out of the report as healthy
    // nonmatches, and a target nobody owns is an error, not a success.
    git(&first, &["init", "-b", "main"]).await;
    git(
        &first,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )
    .await;
    let lane = json(
        &socket,
        &outside,
        &[
            "--project",
            first_s,
            "spawn",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--name",
            "diff-lane",
            "--json",
        ],
    )
    .await;
    let wt_target = lane["worktree_id"].as_str().unwrap().to_owned();
    let targeted = json(
        &socket,
        &outside,
        &["diff", "--worktree", &wt_target, "--json"],
    )
    .await;
    assert_eq!(targeted["type"], "machine_diff");
    let targeted_projects = targeted["projects"].as_array().unwrap();
    assert_eq!(targeted_projects.len(), 1, "{targeted}");
    assert_eq!(targeted_projects[0]["project_root"], first_s);
    let missing = cli(
        &socket,
        &outside,
        &["diff", "--worktree", "wt-nowhere", "--json"],
    )
    .await;
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("not found on any registered project"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
    json(
        &socket,
        &outside,
        &[
            "kill",
            "--agent",
            lane["agent_id"].as_str().unwrap(),
            "--json",
        ],
    )
    .await;

    // Machine definition lists label each project's locals and hoist globals.
    let templates = json(&socket, &outside, &["prompt", "list", "--json"]).await;
    assert_eq!(templates["type"], "machine_templates");
    assert!(templates["global"].is_array());
    for section in templates["projects"].as_array().unwrap() {
        assert_eq!(section["templates"], serde_json::json!([]));
    }

    json(&socket, &outside, &["kill", "--agent", agent_id, "--json"]).await;
    wire(&socket, Request::Shutdown).await;
    handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_token_bearing_remote_cli_should_show_its_identity_without_the_token() {
    const TOKEN: &str = "ghp_CLITESTSECRET0123456789";
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let root = repo.canonical().unwrap();
    let root_s = root.to_str().unwrap();
    git(&root, &["init", "-q", "-b", "main"]).await;
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            &format!("https://{TOKEN}@github.com/Owner/Repo.git"),
        ],
    )
    .await;
    let result = json(&socket, &root, &["--project", root_s, "init", "--json"]).await;
    assert_eq!(result["created"], true);
    let key = "github.com/owner/repo";
    let id = pu_core::git_identity::project_id(key);

    let listed = json(&socket, &root, &["projects", "list", "--json"]).await;
    let project = &listed["projects"][0];
    assert_eq!(project["remote_key"], key);
    assert_eq!(project["project_id"], id.as_str());
    assert_eq!(project["remote_url"], "https://github.com/Owner/Repo.git");
    assert_eq!(project["current_branch"], "main");

    let status = json(&socket, &root, &["--project", root_s, "status", "--json"]).await;
    assert_eq!(status["type"], "status_report");
    assert_eq!(status["remote_key"], key);
    assert_eq!(status["project_id"], id.as_str());

    let human = cli(&socket, &root, &["projects", "list"]).await;
    let human_out = String::from_utf8_lossy(&human.stdout).into_owned();
    assert!(
        human_out.contains(&format!("{root_s} ({key})")),
        "{human_out}"
    );

    let mut pushes = subscribe_projects(&socket).await;
    let pushed = match read_response(&mut pushes).await {
        Response::ProjectsChanged { identities, .. } => identities.expect("identities pushed"),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(pushed[0].identity.project_id.as_deref(), Some(id.as_str()));

    for text in [
        listed.to_string(),
        status.to_string(),
        human_out,
        String::from_utf8_lossy(&human.stderr).into_owned(),
        serde_json::to_string(&pushed).unwrap(),
    ] {
        assert!(!text.contains(TOKEN), "token leaked: {text}");
    }
    handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_branch_ahead_of_its_upstream_status_json_should_show_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
    ];
    let seed = tmp.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]).await;
    git(
        &seed,
        &[&commit[..], &["-q", "--allow-empty", "-m", "init"]].concat(),
    )
    .await;
    git(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    )
    .await;
    let origin = tmp.path().join("origin.git");
    git(&seed, &["push", "-q", origin.to_str().unwrap(), "main"]).await;
    git(
        tmp.path(),
        &["clone", "-q", origin.to_str().unwrap(), "app"],
    )
    .await;
    let root = tmp.path().join("app").canonical().unwrap();
    let root_s = root.to_str().unwrap();
    git(
        &root,
        &[&commit[..], &["-q", "--allow-empty", "-m", "local"]].concat(),
    )
    .await;
    let result = json(&socket, &root, &["--project", root_s, "init", "--json"]).await;
    assert_eq!(result["created"], true);

    let status = json(&socket, &root, &["--project", root_s, "status", "--json"]).await;
    assert_eq!(status["type"], "status_report");
    assert_eq!(
        status["upstream"],
        serde_json::json!({"upstream_ref": "origin/main", "ahead": 1, "behind": 0}),
        "{status}"
    );
    handle.abort();
}
