use std::path::Path;
use std::sync::Arc;

use pu_core::canon::CanonicalPath;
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
                migrator.migrate_hook_triggers(&root, false).await;
                migrator.sync_project_hooks(&root).await;
            }
        });
    }
}

impl Engine {
    /// Convert every project's old triggers, and the global files in
    /// `global_pu_dir`. An agent reads the steps it has left from its file, so
    /// those wait until no project's agents may still need them.
    pub async fn migrate_all_triggers(&self, global_pu_dir: Option<&Path>) {
        let roots = self.agent_storage_roots();
        let mut folders: Vec<_> = roots
            .iter()
            .map(|root| paths::pu_dir(Path::new(root)))
            .chain(global_pu_dir.map(Path::to_path_buf))
            .collect();
        folders.extend(folders.clone().iter().map(|dir| dir.join("triggers")));
        for folder in folders {
            pu_core::private_fs::remove_stale_temporaries(&folder);
        }
        let mut all_converted = true;
        for root in roots {
            if let Err(error) = self.migrate_triggers(&root).await {
                tracing::warn!(root, %error, "could not convert triggers");
                all_converted = false;
            }
        }
        if !all_converted {
            tracing::warn!("global triggers wait until every project's are converted");
            return;
        }
        if let Some(dir) = global_pu_dir.map(|dir| dir.join("triggers")) {
            let shown = dir.display().to_string();
            if let Err(error) = migrate(&shown, move || {
                trigger_migration::migrate_global_files(&dir)
            })
            .await
            {
                tracing::warn!(place = shown, %error, "could not convert triggers");
            }
        }
    }

    pub(super) async fn migrate_triggers(&self, project_root: &str) -> Result<(), PuError> {
        let root = std::path::PathBuf::from(project_root);
        migrate(project_root, move || {
            trigger_migration::migrate_project(&root, false)
        })
        .await
    }

    /// Nothing a project brings along acts by itself on a computer it is only
    /// now being added to: no trigger, terminal, running chat, waiting message
    /// or watched pull request. For before anything of it is loaded; after an
    /// error the project may not be added.
    pub(super) async fn make_inert(&self, project_root: &str) -> Result<(), PuError> {
        let root = std::path::PathBuf::from(project_root);
        migrate(project_root, move || {
            refuse_folders_elsewhere(&root)?;
            let migration = trigger_migration::migrate_project(&root, true)?;
            Self::make_chats_inert(&root)?;
            super::pr_watch::discard_watches(&root)?;
            Ok(migration)
        })
        .await
    }
}

/// Adding a project, and running agents in it, writes to its own folders only:
/// through a link it would change another project.
fn refuse_folders_elsewhere(root: &Path) -> Result<(), PuError> {
    let project = root.canonical()?;
    let pu = paths::pu_dir(&project);
    let written = [
        Engine::chats_dir(&project),
        paths::triggers_dir(&project),
        pu.join("agent-context"),
        Engine::finished_output_dir(&project),
    ];
    for folder in std::iter::once(pu).chain(written) {
        let in_place = match folder.canonical() {
            Ok(real) => real == folder,
            // A link to a folder that isn't there (yet) is an entry too.
            Err(_) => matches!(
                folder.symlink_metadata(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ),
        };
        if !in_place {
            return Err(PuError::InvalidArgument(format!(
                "{} must be a folder, not a link; replace it, then add the project again",
                folder.display()
            )));
        }
    }
    Ok(())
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

        let project = tmp.path().join("project");
        std::fs::create_dir_all(project.join(".pu")).unwrap();
        let manifest = pu_core::paths::manifest_path(&project);
        std::fs::write(&manifest, "not json").unwrap();
        let registry = tmp.path().join("projects.json");
        let known = serde_json::json!({"registered": [project], "removed": []});
        std::fs::write(&registry, known.to_string()).unwrap();

        // An agent of the project may be part way through it.
        let engine = crate::engine::Engine::with_project_registry(registry).unwrap();
        engine.migrate_all_triggers(Some(tmp.path())).await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), old);

        std::fs::remove_file(&manifest).unwrap();
        engine.migrate_all_triggers(Some(tmp.path())).await;
        let new = std::fs::read_to_string(&file).unwrap();
        assert!(new.contains("on: turn_finished"), "{new}");
        assert!(new.contains("/simplify"), "{new}");
    }

    #[tokio::test]
    async fn given_old_leftovers_of_a_killed_write_should_remove_them_at_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let folders = [
            project.join(".pu"),
            project.join(".pu/triggers"),
            tmp.path().join("triggers"),
        ];
        let name = "config.yaml.tmp.0b0e7a4c-7f0c-4e57-9d0c-3a1f6c1d2e3f";
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        for folder in &folders {
            std::fs::create_dir_all(folder).unwrap();
            let file = std::fs::File::create(folder.join(name)).unwrap();
            file.set_modified(old).unwrap();
        }
        let registry = tmp.path().join("projects.json");
        let known = serde_json::json!({"registered": [project], "removed": []});
        std::fs::write(&registry, known.to_string()).unwrap();
        let engine = crate::engine::Engine::with_project_registry(registry).unwrap();

        engine.migrate_all_triggers(Some(tmp.path())).await;

        for folder in &folders {
            assert!(!folder.join(name).exists(), "{}", folder.display());
        }
    }
}
