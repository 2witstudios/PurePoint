#![cfg(unix)]

use super::Engine;
use pu_core::protocol::{Request, Response};
use serde_json::json;
use std::path::Path;
use tempfile::TempDir;

async fn request(engine: &Engine, value: serde_json::Value) -> Response {
    engine
        .handle_request(serde_json::from_value::<Request>(value).unwrap())
        .await
}

#[tokio::test]
async fn given_a_gitless_daemon_should_track_home_agents_outside_project_inventory() {
    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let engine = engine_for(sandbox.path(), &home);
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    assert_eq!(info["type"], "machine_home");
    assert_eq!(
        info["cwd"],
        home.canonicalize().unwrap().to_string_lossy().as_ref()
    );
    let scope = &info["scope"];
    let launch = json!({
        "type":"spawn_machine_home", "scope":scope, "request_id":"home-first-launch",
        "launch":{"type":"spawn","project_root":"","prompt":"","agent":"terminal"}
    });
    let first = serde_json::to_value(request(&engine, launch.clone()).await).unwrap();
    assert_eq!(first["type"], "spawn_result", "{first}");
    assert_eq!(first["worktree_id"], serde_json::Value::Null);
    assert_eq!(
        first,
        serde_json::to_value(request(&engine, launch).await).unwrap()
    );
    let status =
        serde_json::to_value(request(&engine, json!({"type":"status","project_root":scope})).await)
            .unwrap();
    assert_eq!(status["agents"][0]["id"], first["agent_id"]);
    assert!(engine.registered_projects().is_empty());
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
    engine
        .shutdown(
            std::time::Duration::from_secs(4),
            std::time::Duration::from_millis(500),
        )
        .await;
    let restarted = engine_for(sandbox.path(), &home);
    let info_again =
        serde_json::to_value(request(&restarted, json!({"type":"open_machine_home"})).await)
            .unwrap();
    assert_eq!(info_again["scope"], *scope);
    let status = serde_json::to_value(
        request(&restarted, json!({"type":"status","project_root":scope})).await,
    )
    .unwrap();
    assert_eq!(status["agents"][0]["id"], first["agent_id"]);
    let resolved = request(
        &restarted,
        json!({"type":"resolve_agent","agent_id":first["agent_id"]}),
    )
    .await;
    assert!(
        matches!(resolved, Response::AgentResolved { project_root: Some(root), .. }
        if root == scope.as_str().unwrap())
    );
}

fn engine_for(state: &Path, home: &Path) -> Engine {
    let mut engine = Engine::with_project_registry(state.join("projects.json")).unwrap();
    engine.home = Some(home.into());
    engine
}

/// Whether Home exists at startup or is made later, its folder is known by
/// its real path from then on. The link is moved after startup: a request
/// that looked the path up again would no longer find the folder.
#[tokio::test]
async fn given_a_daemon_folder_behind_a_link_should_refuse_home_state_without_a_path_lookup() {
    for exists in [false, true] {
        let tmp = TempDir::new().unwrap();
        let real = pu_core::canon::canonicalize(tmp.path())
            .unwrap()
            .join("real");
        let private = real.join("projects.json.home/private");
        let link = tmp.path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        if exists {
            std::fs::create_dir_all(&private).unwrap();
        }
        let engine = engine_for(&link, tmp.path());
        std::fs::create_dir_all(&private).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(tmp.path(), &link).unwrap();

        let refused = request(&engine, json!({"type": "init", "project_root": private})).await;
        assert!(
            matches!(&refused, Response::Error { code, .. } if code == "HOME_SCOPE_REQUIRED"),
            "Home there at startup: {exists}: {refused:?}"
        );
    }
}

#[tokio::test]
async fn given_a_link_in_place_of_the_home_state_should_not_open_home_through_it() {
    let tmp = TempDir::new().unwrap();
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, tmp.path().join("projects.json.home")).unwrap();

    let opened = request(
        &engine_for(tmp.path(), tmp.path()),
        json!({"type": "open_machine_home"}),
    )
    .await;

    assert!(
        matches!(&opened, Response::Error { code, .. } if code == "HOME_UNAVAILABLE"),
        "{opened:?}"
    );
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

/// MGUARD-1 review fix: machine views discover Home through health and list
/// its sessions with a Home-scoped inventory query. Health never provisions,
/// and the scoped inventory answers instead of refusing with
/// HOME_SCOPE_REQUIRED once the Home exists.
#[tokio::test]
async fn given_a_restored_home_health_should_expose_its_scope_and_scoped_inventory_should_list_its_sessions()
 {
    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let engine = engine_for(sandbox.path(), &home);

    // No Home state yet: health does not provision, so no scope is exposed
    // and machine views never query one.
    let health = serde_json::to_value(request(&engine, json!({"type":"health"})).await).unwrap();
    assert_eq!(health["home_scope"], serde_json::Value::Null);

    // After Home opens (as `pu --home` does), health exposes the scope.
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    let scope = info["scope"].as_str().unwrap().to_owned();
    let health = serde_json::to_value(request(&engine, json!({"type":"health"})).await).unwrap();
    assert_eq!(health["home_scope"], json!(scope));

    // The Home-scoped inventory answers, instead of HOME_SCOPE_REQUIRED.
    let launch = json!({
        "type":"spawn_machine_home", "scope":scope, "request_id":"home-scope-probe",
        "launch":{"type":"spawn","project_root":"","prompt":"","agent":"terminal"}
    });
    let spawned = serde_json::to_value(request(&engine, launch).await).unwrap();
    let inventory = serde_json::to_value(
        request(
            &engine,
            json!({"type":"inventory", "project_root":scope, "kind":"agents"}),
        )
        .await,
    )
    .unwrap();
    assert_eq!(inventory["type"], "inventory");
    let ids: Vec<&str> = inventory["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [spawned["agent_id"].as_str().unwrap()]);

    engine
        .shutdown(
            std::time::Duration::from_secs(4),
            std::time::Duration::from_millis(500),
        )
        .await;
}

#[tokio::test]
async fn given_a_selected_folder_should_prepare_its_first_worktree_without_staging_files() {
    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    let folder = home.join("Field Notes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("local.txt"), "keep me local").unwrap();
    let engine = engine_for(sandbox.path(), &home);
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    let add = json!({"type":"add_project", "project_root":folder, "scope":info["scope"]});
    let root = folder.canonicalize().unwrap();
    let wrong_owner = request(
        &engine,
        json!({"type":"add_project", "project_root":folder, "scope":"different-owner"}),
    )
    .await;
    assert!(matches!(wrong_owner, Response::Error { code, .. } if code == "HOME_SCOPE_CHANGED"));
    assert!(!folder.join(".git").exists());

    let added = request(&engine, add.clone()).await;
    assert!(
        matches!(added, Response::InitResult { created: true }),
        "{added:?}"
    );
    let head = git(&folder, &["rev-parse", "HEAD"]);
    assert_eq!(git(&folder, &["ls-tree", "-r", "--name-only", "HEAD"]), "");
    assert_eq!(
        std::fs::read_to_string(folder.join("local.txt")).unwrap(),
        "keep me local"
    );
    assert!(matches!(
        request(&engine, add).await,
        Response::InitResult { created: false }
    ));
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        engine.registered_projects(),
        [root.to_string_lossy().into_owned()]
    );

    let worktree = request(
        &engine,
        json!({"type":"create_worktree", "project_root":folder, "name":"first"}),
    )
    .await;
    assert!(
        matches!(worktree, Response::CreateWorktreeResult { .. }),
        "{worktree:?}"
    );
}

#[tokio::test]
async fn given_home_recreated_at_the_same_path_should_stay_available_with_its_scope() {
    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let engine = engine_for(sandbox.path(), &home);
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    let scope = &info["scope"];
    std::fs::rename(&home, sandbox.path().join("previous-home")).unwrap();
    std::fs::create_dir(&home).unwrap();
    let refreshed =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    assert_eq!(refreshed["scope"], *scope);
    assert_eq!(refreshed["available"], true);
}

#[tokio::test]
async fn given_a_recorded_identity_from_another_volume_number_should_stay_available() {
    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let engine = engine_for(sandbox.path(), &home);
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    let scope = info["scope"].clone();
    // What a macOS restart or update does: the volume's device number changes.
    let state = std::path::Path::new(scope.as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    let owner_path = state.join("owner.json");
    let mut owner: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&owner_path).unwrap()).unwrap();
    owner["directory"][0] = json!(owner["directory"][0].as_u64().unwrap() + 3);
    std::fs::write(&owner_path, serde_json::to_vec(&owner).unwrap()).unwrap();
    let restarted = engine_for(sandbox.path(), &home);
    let reopened =
        serde_json::to_value(request(&restarted, json!({"type":"open_machine_home"})).await)
            .unwrap();
    assert_eq!(reopened["scope"], scope);
    assert_eq!(reopened["available"], true);
}

#[tokio::test]
async fn given_home_is_also_a_git_project_should_keep_its_shell_when_the_project_is_removed() {
    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    git(&home, &["init", "--quiet"]);
    let mut engine = Engine::with_project_registry(sandbox.path().join("projects.json")).unwrap();
    let project = home.canonicalize().unwrap();
    // Load the same entry a legacy installation could have registered before Home was guarded.
    engine.home = None;
    let initialized = request(&engine, json!({"type":"init","project_root":project})).await;
    assert!(
        matches!(initialized, Response::InitResult { .. }),
        "{initialized:?}"
    );
    assert_eq!(engine.registered_projects().len(), 1);
    engine.home = Some(home.clone());
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    let scope = &info["scope"];

    let launch = request(
        &engine,
        json!({
            "type":"spawn_machine_home", "scope":scope, "request_id":"home-also-project",
            "launch":{"type":"spawn","project_root":"","prompt":"","agent":"terminal"}
        }),
    )
    .await;
    let Response::SpawnResult { agent_id, .. } = launch else {
        panic!("{launch:?}");
    };
    let removed = request(
        &engine,
        json!({
            "type":"remove_project", "project_root":project, "suspend_agents":true,
        }),
    )
    .await;
    assert!(matches!(
        removed,
        Response::ProjectRemoved { removed: true, .. }
    ));
    assert!(engine.registered_projects().is_empty());
    let status = request(
        &engine,
        json!({
            "type":"status", "project_root":scope, "agent_id":agent_id,
        }),
    )
    .await;
    assert!(
        matches!(status, Response::AgentStatus(agent) if agent.pid.is_some() && !agent.suspended)
    );
    engine
        .shutdown(
            std::time::Duration::from_secs(4),
            std::time::Duration::from_millis(500),
        )
        .await;
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = pu_core::git_env::git()
        .current_dir(folder)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
async fn given_an_ended_home_terminal_should_reopen_it_under_the_same_agent_id() {
    use std::time::Duration;

    let sandbox = TempDir::new().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let engine = engine_for(sandbox.path(), &home);
    let info =
        serde_json::to_value(request(&engine, json!({"type":"open_machine_home"})).await).unwrap();
    let scope = &info["scope"];
    let spawn = request(&engine, json!({
        "type":"spawn_machine_home", "scope":scope, "request_id":"pwd-and-exit",
        "launch":{"type":"spawn","project_root":"","prompt":"","agent":"terminal","command":"pwd"}
    })).await;
    let Response::SpawnResult { agent_id, .. } = spawn else {
        panic!("{spawn:?}")
    };
    let mut exit = engine.sessions.lock().await[&agent_id].exit_rx.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        exit.wait_for(|code| code.is_some()),
    )
    .await
    .unwrap()
    .unwrap();
    // The exit is reported when waitpid returns, which can be before the PTY
    // reader has drained the last output (issue #500), so wait for it here.
    let expected = home.canonicalize().unwrap().to_string_lossy().into_owned();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let logs = loop {
        let logs = request(&engine, json!({"type":"logs","agent_id":agent_id})).await;
        if format!("{logs:?}").contains(&expected) || tokio::time::Instant::now() >= deadline {
            break logs;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(format!("{logs:?}").contains(&expected), "{logs:?}");

    let reopened = request(
        &engine,
        json!({"type":"resume","project_root":scope,"agent_id":agent_id}),
    )
    .await;
    assert!(
        matches!(reopened, Response::ResumeResult { agent_id: ref id, .. } if id == &agent_id),
        "{reopened:?}"
    );
    let status =
        serde_json::to_value(request(&engine, json!({"type":"status","project_root":scope})).await)
            .unwrap();
    assert_eq!(status["agents"][0]["id"], agent_id);
    assert_eq!(status["agents"][0]["status"], "running");
    engine
        .shutdown(Duration::from_secs(4), Duration::from_millis(500))
        .await;
}
