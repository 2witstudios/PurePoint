use std::path::Path;
use std::sync::Arc;

use pu_core::error::PuError;
use pu_core::paths;
use pu_core::trigger_migration::{self, Migration};

use super::Engine;

impl Engine {
    /// Start the per-project background work: Git hooks are brought in line
    /// with the commit checks once, and chats run their triggers from here on.
    /// `global_pu_dir` (`~/.pu` for the daemon, `None` in tests) has its
    /// schedule definitions removed too.
    pub fn start_project_upkeep(self: &Arc<Self>, global_pu_dir: Option<std::path::PathBuf>) {
        let _ = self.chat_trigger_engine.set(Arc::downgrade(self));
        let migrator = Arc::clone(self);
        tokio::spawn(async move {
            remove_schedule_definitions(global_pu_dir).await;
            for root in migrator.registered_projects() {
                remove_schedule_definitions(Some(paths::pu_dir(Path::new(&root)))).await;
                migrator.migrate_hook_triggers(&root).await;
                migrator.sync_project_hooks(&root).await;
            }
        });
    }
}

impl Engine {
    /// Convert every project's old triggers, and the global files in
    /// `global_pu_dir`, which agents in any project may be using.
    pub async fn migrate_all_triggers(&self, global_pu_dir: Option<&Path>) {
        for root in self.agent_storage_roots() {
            if let Err(error) = self.migrate_triggers(&root, false).await {
                tracing::warn!(root, %error, "could not convert triggers");
            }
        }
        if let Some(dir) = global_pu_dir.map(|dir| dir.join("triggers")) {
            let shown = dir.display().to_string();
            if let Err(error) =
                migrate(&shown, move || trigger_migration::migrate_files(&dir)).await
            {
                tracing::warn!(place = shown, %error, "could not convert triggers");
            }
        }
    }

    /// `added` says the project is only now being added to this computer.
    pub(super) async fn migrate_triggers(
        &self,
        project_root: &str,
        added: bool,
    ) -> Result<(), PuError> {
        let root = std::path::PathBuf::from(project_root);
        migrate(project_root, move || {
            let migration = trigger_migration::migrate_project(&root, added)?;
            if added {
                super::pr_watch::discard_watches(&root)?;
            }
            Ok(migration)
        })
        .await
    }
}

async fn migrate(
    place: &str,
    migration: impl FnOnce() -> Result<Migration, PuError> + Send + 'static,
) -> Result<(), PuError> {
    let migration = tokio::task::spawn_blocking(migration)
        .await
        .map_err(|error| PuError::Io(std::io::Error::other(error)))??;
    for file in migration.converted {
        tracing::info!(file = %file.display(), "converted a trigger to a preset");
    }
    for (what, reason) in migration.left {
        tracing::warn!(place, what, reason, "could not convert a trigger");
    }
    Ok(())
}

/// Schedules were removed: delete the `schedules/` definitions a previous
/// daemon kept under `dir` (`~/.pu/` or a project's `.pu/`).
async fn remove_schedule_definitions(dir: Option<std::path::PathBuf>) {
    let Some(dir) = dir.map(|d| d.join("schedules")) else {
        return;
    };
    match tokio::fs::remove_dir_all(&dir).await {
        Ok(()) => tracing::info!(dir = %dir.display(), "removed schedule definitions"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(dir = %dir.display(), %error, "could not remove schedule definitions");
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn given_schedule_definitions_should_remove_only_that_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let pu = tmp.path().join(".pu");
        std::fs::create_dir_all(pu.join("schedules")).unwrap();
        std::fs::write(pu.join("schedules/nightly.yaml"), "name: nightly\n").unwrap();
        std::fs::create_dir_all(pu.join("triggers")).unwrap();

        super::remove_schedule_definitions(Some(pu.clone())).await;
        super::remove_schedule_definitions(Some(pu.clone())).await;

        assert!(!pu.join("schedules").exists());
        assert!(pu.join("triggers").is_dir());
    }

    #[tokio::test]
    async fn given_an_old_global_trigger_should_become_a_preset() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("triggers/tidy.yaml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let old = "name: tidy\non: agent_idle\nsequence:\n  - inject: /simplify\n";
        std::fs::write(&file, old).unwrap();

        let engine = crate::engine::Engine::new();
        engine.migrate_all_triggers(Some(tmp.path())).await;

        let new = std::fs::read_to_string(&file).unwrap();
        assert!(new.contains("on: turn_finished"), "{new}");
        assert!(new.contains("/simplify"), "{new}");
    }
}
