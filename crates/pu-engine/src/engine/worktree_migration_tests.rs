use std::path::Path;

use pu_core::canon::CanonicalPath;
use pu_core::paths;
use pu_core::protocol::{InventoryKind, Request, Response};

use crate::engine::Engine;

/// A registered project whose manifest is back at version 1, as a project
/// last opened by PurePoint before v0.14 has it.
async fn v1_project(tmp: &Path) -> (Engine, String) {
    let engine = Engine::with_project_registry(tmp.join("registry.json")).unwrap();
    let root = tmp.join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonical().unwrap().to_string_lossy().into_owned();
    let response = engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );
    let project = Path::new(&root);
    let current_path = paths::manifest_path(project);
    let legacy_path = paths::legacy_manifest_path(project);
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&current_path).unwrap()).unwrap();
    legacy["worktrees"] = serde_json::json!({
        "wt-a": {"id": "wt-a", "name": "a", "path": "/x/wt-a", "branch": "pu/a",
                 "baseBranch": "main", "status": "active", "agents": {},
                 "createdAt": "2026-01-01T00:00:00Z"}
    });
    legacy.as_object_mut().unwrap().remove("worktreesById");
    legacy["version"] = 1.into();
    std::fs::remove_file(&current_path).unwrap();
    #[cfg(unix)]
    std::fs::remove_file(&legacy_path).unwrap();
    #[cfg(windows)]
    std::fs::remove_dir(&legacy_path).unwrap();
    std::fs::write(&legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    (engine, root)
}

async fn migrate(engine: &Engine, root: &str, apply: bool) -> Response {
    engine
        .handle_request(Request::MigrateWorktrees {
            project_root: root.into(),
            apply,
        })
        .await
}

#[tokio::test]
async fn given_a_v1_project_should_preview_then_apply_its_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, root) = v1_project(tmp.path()).await;
    let project = Path::new(&root);
    let legacy = std::fs::read(paths::legacy_manifest_path(project)).unwrap();

    let Response::WorktreeMigration {
        project_root,
        report,
        recovery_needed,
    } = migrate(&engine, &root, false).await
    else {
        panic!("expected WorktreeMigration");
    };
    assert_eq!(project_root, root);
    assert!(!report.applied && !report.already_migrated && !recovery_needed);
    assert_eq!(report.worktrees.len(), 1);
    assert_eq!(
        report.backup.as_deref(),
        Some(paths::manifest_backup_path(project).as_path())
    );
    // A preview changes nothing.
    assert_eq!(
        std::fs::read(paths::legacy_manifest_path(project)).unwrap(),
        legacy
    );
    assert!(!paths::manifest_path(project).exists());

    let Response::WorktreeMigration {
        report,
        recovery_needed,
        ..
    } = migrate(&engine, &root, true).await
    else {
        panic!("expected WorktreeMigration");
    };
    assert!(report.applied && !recovery_needed);
    assert_eq!(std::fs::read(report.backup.unwrap()).unwrap(), legacy);
    let manifest = pu_core::manifest::read_manifest(project).unwrap();
    assert!(manifest.worktrees.contains_key("wt-a"));
    let Response::Inventory(inventory) = engine
        .handle_request(Request::Inventory {
            kind: InventoryKind::Projects,
            state: None,
            project_root: None,
        })
        .await
    else {
        panic!("expected InventoryReport");
    };
    assert!(inventory.projects.iter().all(|project| project.available));

    let Response::WorktreeMigration { report, .. } = migrate(&engine, &root, false).await else {
        panic!("expected WorktreeMigration");
    };
    assert!(report.already_migrated && !report.applied);
}

#[tokio::test]
async fn given_a_v1_project_with_triggers_on_should_come_out_with_them_off() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, root) = v1_project(tmp.path()).await;
    let project = Path::new(&root);
    let legacy_path = paths::legacy_manifest_path(project);
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&legacy_path).unwrap()).unwrap();
    legacy["agents"] = serde_json::json!({"ag-1": {
        "id": "ag-1", "name": "a", "agentType": "claude", "status": "idle",
        "startedAt": "2026-01-01T00:00:00Z", "mode": "chat",
        "triggers": [{
            "id": "tr-1", "enabled": true, "round": 0, "due": true,
            "spec": {"event": "turn_finished", "repeat": "every",
                     "action": {"kind": "run", "command": "touch ran"}}
        }]
    }});
    std::fs::write(&legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();

    let migrated = migrate(&engine, &root, true).await;
    assert!(
        matches!(&migrated, Response::WorktreeMigration { report, .. } if report.applied),
        "{migrated:?}"
    );
    let manifest = pu_core::manifest::read_manifest(project).unwrap();
    let [stored] = &manifest.agents["ag-1"].triggers[..] else {
        panic!("{manifest:?}");
    };
    assert!(!stored.trigger.enabled && !stored.due, "{stored:?}");
}

#[tokio::test]
async fn given_a_folder_without_a_project_should_refuse_the_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
    let root = tmp
        .path()
        .canonical()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let response = migrate(&engine, &root, true).await;
    assert!(
        matches!(&response, Response::Error { code, .. } if code == "NOT_INITIALIZED"),
        "{response:?}"
    );
}
