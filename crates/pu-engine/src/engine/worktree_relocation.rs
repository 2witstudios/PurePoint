//! The one-time move of worktrees out of the project folder.
//!
//! Worktrees used to live in `<project>/.pu/worktrees/<id>`, inside the
//! main checkout. They now live in the project's worktree home
//! (`pu_core::worktree_layout`). On startup the daemon moves every worktree
//! still in the old folder there, once:
//!
//! - same volume: `git worktree move`;
//! - another volume: copy, `git worktree repair`, check that HEAD, the branch
//!   and `git status` match, then delete the old folder;
//! - then the manifest `path` is updated under the manifest lock, the
//!   Claude transcript folder (`~/.claude/projects/<encoded cwd>`) is copied
//!   to the new cwd's folder, and every agent's stored read binding gets the
//!   new cwd, so `pu read` and resume keep working.
//!
//! A worktree with a running agent waits until the agent stops (checked
//! every [`RETRY_EVERY`]) or the next start. A worktree that cannot be moved
//! is logged with the reason and left where it is; nothing else reads the
//! old folder.
//!
//! Everything about the old location is in this module. Delete it in the
//! next release, with its one caller (the start of chat recovery).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use pu_core::canon::{CanonicalPath, same_path};
use pu_core::manifest;
use pu_core::read::Runtime;
use pu_core::types::WorktreeEntry;
use pu_core::worktree_layout::WorktreeLayout;

use super::Engine;

/// How often worktrees that wait for an agent to stop are tried again.
const RETRY_EVERY: Duration = Duration::from_secs(30);

/// Projects whose relocation is running or waiting to be retried.
static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// `<root>/.pu/worktrees`, the old folder.
fn old_home(project_root: &Path) -> PathBuf {
    pu_core::paths::pu_dir(project_root).join("worktrees")
}

/// `<root>/.pu/trash`, the old folder's trash.
fn old_trash(project_root: &Path) -> PathBuf {
    pu_core::paths::pu_dir(project_root).join("trash")
}

/// What one pass did for a project.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Relocation {
    /// Worktree ids now in the worktree home.
    pub moved: Vec<String>,
    /// Worktree ids that wait for a running agent.
    pub waiting: Vec<String>,
    /// Worktree ids that cannot be moved, with the reason.
    pub failed: Vec<(String, String)>,
}

impl Engine {
    /// Moves the old worktrees of every registered project, at startup,
    /// before chats are recovered into them.
    pub(super) async fn relocate_all_legacy_worktrees(self: &Arc<Self>) {
        for project in self.registered_projects() {
            self.relocate_legacy_worktrees_and_retry(&project).await;
        }
    }

    /// One pass, then a retry every [`RETRY_EVERY`] while worktrees wait for
    /// their agents.
    async fn relocate_legacy_worktrees_and_retry(self: &Arc<Self>, project_root: &str) {
        if !ACTIVE.lock().unwrap().insert(project_root.to_owned()) {
            return;
        }
        let pass = self.relocate_legacy_worktrees(project_root).await;
        if pass.waiting.is_empty() {
            ACTIVE.lock().unwrap().remove(project_root);
            return;
        }
        let engine = Arc::clone(self);
        let root = project_root.to_owned();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(RETRY_EVERY).await;
                if engine
                    .relocate_legacy_worktrees(&root)
                    .await
                    .waiting
                    .is_empty()
                {
                    break;
                }
            }
            ACTIVE.lock().unwrap().remove(&root);
        });
    }

    /// One pass over `project_root`: moves each worktree the manifest still
    /// records in the old folder, then clears the old folder and its trash.
    pub(crate) async fn relocate_legacy_worktrees(&self, project_root: &str) -> Relocation {
        let mut report = Relocation::default();
        let root = Path::new(project_root);
        let old = old_home(root);
        if !old.is_dir() && !old_trash(root).exists() {
            return report;
        }
        let layout = match WorktreeLayout::for_project(root) {
            Ok(layout) => layout,
            Err(error) => {
                tracing::warn!(
                    project = project_root,
                    "worktrees not moved out of the project: {error}"
                );
                return report;
            }
        };
        if same_path(layout.home(), &old) {
            // `worktrees.dir` names the old folder: nothing to move.
            return report;
        }
        let Ok(manifest) = self.read_manifest_async(project_root).await else {
            return report;
        };
        let pending: Vec<String> = manifest
            .worktrees
            .values()
            .filter(|wt| in_old_home(root, Path::new(&wt.path)))
            .map(|wt| wt.id.clone())
            .collect();
        for id in pending {
            match self.relocate_worktree(project_root, &layout, &id).await {
                Ok(Outcome::Moved) => report.moved.push(id),
                Ok(Outcome::Waiting) => report.waiting.push(id),
                Ok(Outcome::Gone) => {}
                Err(reason) => {
                    tracing::warn!(
                        project = project_root,
                        worktree = id,
                        "worktree not moved out of the project: {reason}"
                    );
                    report.failed.push((id, reason));
                }
            }
        }
        if !report.moved.is_empty() {
            self.notify_status_change(project_root).await;
        }
        let (root, waiting) = (root.to_path_buf(), !report.waiting.is_empty());
        tokio::task::spawn_blocking(move || clear_old_folders(&root, waiting))
            .await
            .ok();
        for id in &report.moved {
            tracing::info!(
                project = project_root,
                worktree = id,
                "worktree moved out of the project"
            );
        }
        report
    }

    async fn relocate_worktree(
        &self,
        project_root: &str,
        layout: &WorktreeLayout,
        id: &str,
    ) -> Result<Outcome, String> {
        let root = Path::new(project_root);
        // No spawn, creation or removal in the project while it moves.
        let _activity = self.lock_project(project_root).await;
        let Ok(_removal) = self.worktree_activity(project_root, id).try_write_owned() else {
            return Ok(Outcome::Waiting);
        };
        let manifest = self
            .read_manifest_async(project_root)
            .await
            .map_err(|e| format!("cannot read the manifest: {e}"))?;
        let Some(entry) = manifest.worktrees.get(id).cloned() else {
            return Ok(Outcome::Gone);
        };
        if !in_old_home(root, Path::new(&entry.path)) {
            return Ok(Outcome::Gone);
        }
        if self.has_running_agent(&entry).await {
            return Ok(Outcome::Waiting);
        }
        let from = PathBuf::from(&entry.path);
        let to = layout.new_path(id);
        if from.file_name() != to.file_name() {
            return Err(format!(
                "{} is not named after the worktree",
                from.display()
            ));
        }
        match (from.exists(), to.exists()) {
            (true, true) => {
                return Err(format!("{} already exists", to.display()));
            }
            (false, false) => {
                return Err(format!("{} is missing", from.display()));
            }
            // An earlier pass moved it and stopped before the manifest.
            (false, true) => {}
            (true, false) => {
                let home = layout.clone();
                tokio::task::spawn_blocking(move || home.ensure_home())
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| format!("cannot create {}: {e}", layout.home().display()))?;
                let _git = self.lock_worktree_git(root).await;
                move_checkout(root, &from, &to).await?;
            }
        }
        let new_path = to.to_string_lossy().into_owned();
        let (pr, wt, path) = (project_root.to_owned(), id.to_owned(), new_path.clone());
        tokio::task::spawn_blocking(move || {
            manifest::update_manifest(Path::new(&pr), move |mut m| {
                if let Some(entry) = m.worktrees.get_mut(&wt) {
                    entry.path = path;
                }
                m
            })
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("moved to {new_path}, but the manifest was not updated: {e}"))?;
        let env = self.agent_env().await;
        let pr = project_root.to_owned();
        let agents: Vec<String> = entry.agents.keys().cloned().collect();
        let (old_cwd, new_cwd) = (entry.path.clone(), new_path);
        tokio::task::spawn_blocking(move || {
            carry_conversations(Path::new(&pr), &agents, &old_cwd, &new_cwd, &env)
        })
        .await
        .ok();
        Ok(Outcome::Moved)
    }

    /// Whether an agent of `entry` has a process: a terminal session or
    /// chat in this daemon, or a recorded process still alive.
    async fn has_running_agent(&self, entry: &WorktreeEntry) -> bool {
        let sessions = self.sessions.lock().await;
        let chats = self.chats.lock().unwrap();
        entry.agents.values().any(|agent| {
            sessions.contains_key(&agent.id)
                || chats.contains_key(&agent.id)
                || agent
                    .pid
                    .is_some_and(crate::daemon_lifecycle::is_process_alive)
        })
    }
}

enum Outcome {
    Moved,
    Waiting,
    /// Removed or moved by something else meanwhile.
    Gone,
}

/// Whether `path` is directly in `<root>/.pu/worktrees`.
fn in_old_home(root: &Path, path: &Path) -> bool {
    let old = old_home(root);
    path.parent().is_some_and(|parent| {
        same_path(parent, &old)
            || matches!(
                (parent.canonical(), old.canonical()),
                (Ok(a), Ok(b)) if a == b
            )
    })
}

/// Moves the checkout `from` to `to` and has git follow it.
async fn move_checkout(root: &Path, from: &Path, to: &Path) -> Result<(), String> {
    if same_volume(from, to) {
        let (f, t) = (from.to_string_lossy(), to.to_string_lossy());
        return crate::git::local_git(&["worktree", "move", &f, &t], root)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string());
    }
    copy_checkout(root, from, to).await
}

/// Across volumes: copies the checkout, has git follow the copy, checks
/// that HEAD, the branch and `git status` match, then deletes the original.
/// A copy that does not match is deleted and git points at the original
/// again.
async fn copy_checkout(root: &Path, from: &Path, to: &Path) -> Result<(), String> {
    let before = checkout_state(from).await?;
    let (src, dst) = (from.to_path_buf(), to.to_path_buf());
    tokio::task::spawn_blocking(move || copy_tree(&src, &dst))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("cannot copy to {}: {e}", to.display()))?;
    let repaired = repair(root, to).await;
    let after = match repaired {
        Ok(()) => checkout_state(to).await,
        Err(e) => Err(e),
    };
    if after.as_ref() != Ok(&before) {
        // Point git back at the original and drop the copy.
        let _ = repair(root, from).await;
        let copy = to.to_path_buf();
        tokio::task::spawn_blocking(move || pu_core::fs_retry::remove_dir_all(copy))
            .await
            .ok();
        return Err(match after {
            Err(e) => e,
            Ok(_) => format!("the copy in {} does not match the original", to.display()),
        });
    }
    let old = from.to_path_buf();
    let removed = tokio::task::spawn_blocking(move || pu_core::fs_retry::remove_dir_all(old))
        .await
        .map_err(std::io::Error::other)
        .and_then(|r| r);
    if let Err(e) = removed {
        tracing::warn!(
            "worktree copied to {}, but {} remains: {e}",
            to.display(),
            from.display()
        );
    }
    Ok(())
}

async fn repair(root: &Path, checkout: &Path) -> Result<(), String> {
    let path = checkout.to_string_lossy();
    crate::git::local_git(&["worktree", "repair", &path], root)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// HEAD, the checked-out branch and `git status`, to check a copy.
async fn checkout_state(checkout: &Path) -> Result<(String, String, String), String> {
    let git = |args: &'static [&'static str]| async move {
        crate::git::local_git(args, checkout)
            .await
            .map_err(|e| e.to_string())
    };
    let head = git(&["rev-parse", "HEAD"]).await?;
    let branch = git(&["symbolic-ref", "--quiet", "HEAD"])
        .await
        .unwrap_or_default();
    let status = git(&["status", "--porcelain", "--untracked-files=all"]).await?;
    Ok((head, branch, status))
}

#[cfg(unix)]
fn same_volume(from: &Path, to: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| {
        path.ancestors()
            .find_map(|dir| std::fs::metadata(dir).ok())
            .map(|m| m.dev())
    };
    matches!((device(from), device(to)), (Some(a), Some(b)) if a == b)
}

#[cfg(windows)]
fn same_volume(from: &Path, to: &Path) -> bool {
    let volume = |path: &Path| {
        path.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
    };
    volume(from).is_some() && volume(from) == volume(to)
}

/// Copies `from` into `to`: folders, files with their permissions, and
/// symbolic links as links. A file already in `to` is kept.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            if dst.symlink_metadata().is_ok() {
                continue;
            }
            let target = std::fs::read_link(&src)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &dst)?;
            #[cfg(windows)]
            if src.is_dir() {
                std::os::windows::fs::symlink_dir(&target, &dst)?;
            } else {
                std::os::windows::fs::symlink_file(&target, &dst)?;
            }
        } else if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else if !dst.exists() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Claude's folder for sessions run in `cwd`: every character but ASCII
/// letters and digits becomes `-`.
fn claude_folder(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Keeps the worktree's conversations reachable from its new cwd: copies
/// Claude's transcript folder for the old cwd to the new cwd's folder, and
/// moves each agent's stored read binding (Claude, Codex, OpenCode) to the
/// new cwd. Each agent's own storage is otherwise left as it is.
fn carry_conversations(
    root: &Path,
    agents: &[String],
    old_cwd: &str,
    new_cwd: &str,
    env: &[(String, String)],
) {
    let claude = crate::read_source::native_root(Runtime::Claude, env)
        .ok()
        .map(|root| root.join("projects"));
    let folders = claude.as_ref().map(|dir| {
        (
            dir.join(claude_folder(old_cwd)),
            dir.join(claude_folder(new_cwd)),
        )
    });
    if let Some((from, to)) = &folders
        && from.is_dir()
        && let Err(e) = copy_tree(from, to)
    {
        tracing::warn!("cannot copy Claude transcripts to {}: {e}", to.display());
    }
    for agent in agents {
        let Ok(mut binding) = crate::read_source::load_binding(root, agent) else {
            continue;
        };
        if !same_path(&binding.cwd, old_cwd) {
            continue;
        }
        binding.cwd = new_cwd.to_owned();
        if binding.runtime == Runtime::Claude
            && let Some((from, to)) = &folders
            && let Ok(rest) = binding.path.strip_prefix(from)
        {
            binding.path = to.join(rest);
        }
        if let Err(e) = crate::read_source::save_binding(root, agent, &binding) {
            tracing::warn!(agent, "cannot move the agent's read binding: {e}");
        }
    }
}

/// Removes the old trash, and the old folder once it holds no worktree.
/// Anything else left there is logged and kept.
fn clear_old_folders(root: &Path, waiting: bool) {
    let trash = old_trash(root);
    if trash.exists()
        && let Err(e) = pu_core::fs_retry::remove_dir_all(&trash)
    {
        tracing::warn!("cannot empty {}: {e}", trash.display());
    }
    if waiting {
        return;
    }
    let old = old_home(root);
    let Ok(entries) = std::fs::read_dir(&old) else {
        return;
    };
    let mut left = Vec::new();
    for entry in entries.flatten() {
        if entry.file_name() == ".DS_Store" {
            let _ = std::fs::remove_file(entry.path());
        } else {
            left.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    if left.is_empty() {
        let _ = std::fs::remove_dir(&old);
    } else {
        tracing::warn!(
            folder = %old.display(),
            ?left,
            "left in the project's old worktree folder: not worktrees PurePoint knows"
        );
    }
}

#[cfg(test)]
#[path = "worktree_relocation_tests.rs"]
mod tests;
