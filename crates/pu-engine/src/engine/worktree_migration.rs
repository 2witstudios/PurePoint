//! `MigrateWorktrees`: the one-time worktree manifest migration of a project
//! on this computer, as `pu migrate-worktrees` runs it in the primary
//! checkout. The apps' Convert action reaches it here, on this computer or,
//! through the mesh with the `projects` grant, on another.

use std::collections::BTreeMap;
use std::path::Path;

use pu_core::error::PuError;
use pu_core::protocol::Response;

use super::Engine;

impl Engine {
    pub(super) async fn handle_migrate_worktrees(
        &self,
        project_root: &str,
        apply: bool,
    ) -> Response {
        self.wait_for_registry_scan().await;
        // Not while the project opens: its `Init` reads the manifest.
        let _activity = self.lock_project(project_root).await;
        let root = project_root.to_owned();
        let result = tokio::task::spawn_blocking(move || {
            let root = Path::new(&root);
            let report = pu_core::manifest::migrate_worktrees(root, apply, &BTreeMap::new())?;
            // Nobody could see them until now, and a peer may have asked for
            // this: none starts running because of it.
            if report.applied {
                pu_core::trigger_migration::migrate_project(root, true)?;
            }
            // Startup recovery skipped these while the manifest was unreadable.
            let recovery_needed = report.applied && !Self::startup_recoveries(root).is_empty();
            Ok::<_, PuError>((report, recovery_needed))
        })
        .await
        .unwrap_or_else(|error| Err(PuError::Io(std::io::Error::other(error))));
        match result {
            Ok((report, recovery_needed)) => {
                if report.applied {
                    self.projects_changed.notify();
                }
                Response::WorktreeMigration {
                    project_root: project_root.to_owned(),
                    report,
                    recovery_needed,
                }
            }
            Err(error) => Self::error_response(&error),
        }
    }
}

#[cfg(test)]
#[path = "worktree_migration_tests.rs"]
mod tests;
