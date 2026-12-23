use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::build_cache::{
    SWEEP_INTERVAL, free_bytes, legacy_target_dirs, remove_idle, remove_idle_next_caches,
    sweep_policy, tmp_roots, worktree_target_dirs,
};

use super::Engine;

impl Engine {
    /// Start a background task that deletes abandoned agent build caches at
    /// startup and every [`SWEEP_INTERVAL`] after.
    pub fn start_build_cache_sweeper(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let projects = engine.registered_projects();
                tokio::task::spawn_blocking(move || sweep_build_caches(&projects))
                    .await
                    .ok();
            }
        });
    }
}

/// Each place is judged by the free space of the disk it is on.
fn sweep_build_caches(projects: &[String]) {
    let now = SystemTime::now();
    let mut removed = Vec::new();
    for root in tmp_roots() {
        let policy = sweep_policy(free_bytes(&root));
        removed.extend(remove_idle(
            &legacy_target_dirs(&root),
            now,
            policy.idle_after,
        ));
    }
    let mut worktrees = Vec::new();
    for project in projects.iter().map(Path::new) {
        let Ok(layout) = pu_core::worktree_layout::WorktreeLayout::for_project(project) else {
            continue;
        };
        let policy = sweep_policy(free_bytes(layout.home()));
        if !policy.include_worktree_caches {
            continue;
        }
        removed.extend(remove_idle(
            &worktree_target_dirs(project),
            now,
            policy.idle_after,
        ));
        worktrees.extend(registered_worktrees(project, layout.home()));
    }
    // Together, as finding what is in use lists every process once.
    removed.extend(remove_idle_next_caches(
        &worktrees,
        now,
        crate::build_cache::LOW_DISK_IDLE_AFTER,
    ));
    if !removed.is_empty() {
        tracing::info!(
            count = removed.len(),
            dirs = ?removed,
            "removed idle agent build caches"
        );
    }
}

/// The worktrees PurePoint made for `project`, in its worktree home.
fn registered_worktrees(project: &Path, home: &Path) -> Vec<PathBuf> {
    pu_core::manifest::read_manifest(project)
        .map(|manifest| {
            manifest
                .worktrees
                .values()
                .map(|worktree| PathBuf::from(&worktree.path))
                .filter(|path| path.parent() == Some(home))
                // Never through a link, which could lead to a checkout.
                .filter(|path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()))
                .collect()
        })
        .unwrap_or_default()
}
