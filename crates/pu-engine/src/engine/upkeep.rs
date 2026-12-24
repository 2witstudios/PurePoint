use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::paths;

use super::Engine;

impl Engine {
    /// Start the per-project background work: managed Git hooks are refreshed
    /// once, and idle triggers are evaluated every second. `global_pu_dir`
    /// (`~/.pu` for the daemon, `None` in tests) has its schedule definitions
    /// removed too.
    pub fn start_project_upkeep(self: &Arc<Self>, global_pu_dir: Option<std::path::PathBuf>) {
        let _ = self.chat_trigger_engine.set(Arc::downgrade(self));
        let migrator = Arc::clone(self);
        tokio::spawn(async move {
            remove_schedule_definitions(global_pu_dir).await;
            for root in migrator.registered_projects() {
                remove_schedule_definitions(Some(paths::pu_dir(Path::new(&root)))).await;
                migrator.migrate_hook_triggers(&root).await;
                migrator.refresh_git_hooks(&root).await;
            }
        });
        let idle_engine = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                for root in idle_engine.registered_projects() {
                    idle_engine.evaluate_idle_triggers(&root).await;
                }
            }
        });
    }

    pub(super) async fn refresh_git_hooks(&self, root: &str) {
        if let Ok(manifest) = self.read_manifest_async(root).await {
            for worktree in manifest.worktrees.values() {
                if Path::new(&worktree.path).is_dir()
                    && let Err(error) =
                        crate::git::install_hooks(Path::new(&worktree.path), Path::new(root)).await
                {
                    tracing::warn!(worktree = %worktree.id, %error, "could not update managed Git hooks");
                }
            }
        }
    }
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
}
