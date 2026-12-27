use std::collections::BTreeSet;
use std::path::Path;

use indexmap::IndexMap;
use pu_core::canon::CanonicalPath;
use pu_core::config;
use pu_core::manifest;
use pu_core::protocol::{AgreedLoss, Response};
use pu_core::types::{WorktreeEntry, WorktreeStatus};
use pu_core::worktree_layout::WorktreeLayout;

use crate::git;
use crate::principal::Launcher;

use super::Engine;
use super::status::WORKTREE_MISSING;

pub(super) struct WorktreeBase {
    pub branch: String,
    /// What to branch from when it is not `branch` itself: the
    /// remote-tracking ref a fetch-first creation fetched (C6).
    pub start: Option<String>,
    pub pinned_commit: Option<String>,
    pub parent_worktree_id: Option<String>,
    pub _parent_activity: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
}

/// A worktree to create: its name, where it starts, and under which parent.
#[derive(Default)]
pub(super) struct NewWorktree {
    pub name: Option<String>,
    pub base: Option<String>,
    pub parent_worktree_id: Option<String>,
    /// Fetch `base` first (C6).
    pub fetch_base: bool,
    /// Start at exactly this commit (MESH-BRIDGE).
    pub base_commit: Option<String>,
}

impl Engine {
    /// Serializes this project's worktree adds and removals made by spawns
    /// and worktree creation. Git reads every worktree's admin files while
    /// adding one, and fails on one another add has half written.
    pub(super) async fn lock_worktree_git(&self, root: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.worktree_git.lock().unwrap();
            locks.retain(|_, lock| lock.strong_count() > 0);
            let slot = locks
                .entry(root.to_string_lossy().into_owned())
                .or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
                *slot = std::sync::Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }

    pub(super) async fn checkout_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base_branch: &str,
        pinned_commit: Option<&str>,
    ) -> std::io::Result<()> {
        let _wait = crate::perf::span("worktree_git_wait");
        let _git = self.lock_worktree_git(root).await;
        drop(_wait);
        let _perf = crate::perf::span("worktree_add");
        let layout = WorktreeLayout::for_project(root)?;
        tokio::task::spawn_blocking(move || layout.ensure_home())
            .await
            .map_err(std::io::Error::other)??;
        if let Some(commit) = pinned_commit {
            git::create_child_worktree(root, path, branch, commit).await
        } else {
            git::create_worktree(root, path, branch, base_branch).await
        }
    }

    pub(super) fn worktree_activity(
        &self,
        project_root: &str,
        worktree_id: &str,
    ) -> std::sync::Arc<tokio::sync::RwLock<()>> {
        let mut active = self.worktree_activity.lock().unwrap();
        active.retain(|_, gate| gate.strong_count() > 0);
        let slot = active
            .entry((project_root.to_owned(), worktree_id.to_owned()))
            .or_default();
        slot.upgrade().unwrap_or_else(|| {
            let gate = std::sync::Arc::new(tokio::sync::RwLock::new(()));
            *slot = std::sync::Arc::downgrade(&gate);
            gate
        })
    }

    /// C6 fetch-first, before any project lock is taken (a fetch can take up
    /// to the git timeout): the base branch (resolved from HEAD when not
    /// given) and the remote-tracking ref fetched for it. Without
    /// `fetch_base`, `base` as given and no start.
    pub(super) async fn prefetch_worktree_base(
        &self,
        project_root: &str,
        base: Option<String>,
        fetch_base: bool,
    ) -> Result<(Option<String>, Option<String>), Response> {
        if !fetch_base {
            return Ok((base, None));
        }
        let branch = match base {
            Some(b) => b,
            None => git::resolve_base_ref(Path::new(project_root), "HEAD")
                .await
                .unwrap_or_else(|_| "HEAD".into()),
        };
        let start = self.fetch_worktree_base(project_root, &branch).await?;
        Ok((Some(branch), Some(start)))
    }

    /// `start`: the ref [`Self::prefetch_worktree_base`] fetched, for a
    /// top-level worktree; a nested one never fetches and ignores it.
    pub(super) async fn resolve_worktree_base(
        &self,
        project_root: &str,
        base: Option<String>,
        parent_worktree_id: Option<String>,
        start: Option<String>,
    ) -> Result<WorktreeBase, Response> {
        let root_path = Path::new(project_root);
        let Some(parent_id) = parent_worktree_id else {
            let branch = match base {
                Some(b) => b,
                None => git::resolve_base_ref(root_path, "HEAD")
                    .await
                    .unwrap_or_else(|_| "HEAD".into()),
            };
            return Ok(WorktreeBase {
                branch,
                start,
                pinned_commit: None,
                parent_worktree_id: None,
                _parent_activity: None,
            });
        };

        // Deletion takes the exclusive side of this same gate. Publish the
        // child before releasing the guard so removal sees the new edge.
        let guard = self
            .worktree_activity(project_root, &parent_id)
            .try_read_owned()
            .map_err(|_| {
                Self::inventory_error(
                    "WORKTREE_BUSY",
                    format!("parent worktree {parent_id} is being removed"),
                )
            })?;
        let manifest = self
            .read_manifest_async(project_root)
            .await
            .map_err(|error| Self::error_response(&error))?;
        let parent = manifest.worktrees.get(&parent_id).ok_or_else(|| {
            Self::inventory_error(
                "WORKTREE_NOT_FOUND",
                format!("parent worktree {parent_id} was not found in this project"),
            )
        })?;
        if base.as_ref().is_some_and(|base| {
            base != &parent.branch
                && base.strip_prefix("refs/heads/") != Some(parent.branch.as_str())
        }) {
            return Err(Self::inventory_error(
                "INVALID_ARGUMENT",
                format!(
                    "a nested worktree must use the parent branch {}",
                    parent.branch
                ),
            ));
        }

        let layout = WorktreeLayout::for_project(root_path)
            .map_err(|error| Self::inventory_error("CONFIG_ERROR", error.to_string()))?;
        let path = layout.locate(&parent_id, Some(Path::new(&parent.path)));
        if !pu_core::canon::same_path(&path, &parent.path)
            || !super::fs_ops::is_trusted_worktree(project_root, &path).await
        {
            return Err(Self::inventory_error(
                "WORKTREE_NOT_FOUND",
                format!("parent worktree {parent_id} has no trusted checkout in this project"),
            ));
        }
        let commit = git::worktree_branch_tip(root_path, &path, &parent.branch)
            .await
            .map_err(|error| {
                Self::inventory_error(
                    "WORKTREE_INVALID_PARENT",
                    format!("parent worktree {parent_id} cannot start a child: {error}"),
                )
            })?;
        Ok(WorktreeBase {
            branch: parent.branch.clone(),
            start: None,
            pinned_commit: Some(commit),
            parent_worktree_id: Some(parent_id),
            _parent_activity: Some(guard),
        })
    }

    pub(super) async fn handle_create_worktree(
        &self,
        project_root: &str,
        new: NewWorktree,
        launched_by: &Launcher,
    ) -> Response {
        let NewWorktree {
            name,
            base,
            parent_worktree_id,
            fetch_base,
            base_commit,
        } = new;
        if let Some(error) = self.project_removed(project_root) {
            return error;
        }
        // MESH-BRIDGE: an exact base commit is the whole start point of a
        // new top-level worktree: nothing is fetched by branch.
        if let Some(commit) = &base_commit {
            if parent_worktree_id.is_some() || fetch_base {
                return Self::inventory_error(
                    "INVALID_ARGUMENT",
                    "base_commit starts a new top-level worktree; it can't be used with a \
                     parent worktree or fetch_base"
                        .into(),
                );
            }
            if let Err(error) = self.obtain_commit(project_root, commit, launched_by).await {
                return error;
            }
        }
        // The network first, without the project lock: a slow or offline
        // fetch must not hold up removal or other creates (gate review #5).
        let (base, start) = match self
            .prefetch_worktree_base(project_root, base, fetch_base)
            .await
        {
            Ok(fetched) => fetched,
            Err(error) => return error,
        };
        let activity = self.lock_project(project_root).await;
        if let Some(error) = self.project_removed(project_root) {
            return error;
        }
        let root_path = Path::new(project_root);

        if let Err(error) = self.read_manifest_async(project_root).await {
            return Self::error_response(&error);
        }

        // Load config for env_files
        let cfg = match config::load_config_strict(root_path) {
            Ok(c) => c,
            Err(e) => {
                return Response::Error {
                    code: "CONFIG_ERROR".into(),
                    message: format!("failed to load config: {e}"),
                    detail: None,
                };
            }
        };

        // Resolve name
        let Some(raw) = name else {
            return Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: "worktree creation requires a name".into(),
                detail: None,
            };
        };
        let worktree_name = pu_core::id::normalize_worktree_name(&raw);
        if worktree_name.is_empty() {
            return Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: "worktree creation requires a name".into(),
                detail: None,
            };
        }

        let WorktreeBase {
            branch: base_branch,
            start,
            pinned_commit,
            parent_worktree_id,
            _parent_activity,
        } = match self
            .resolve_worktree_base(project_root, base, parent_worktree_id, start)
            .await
        {
            Ok(base) => base,
            Err(error) => return error,
        };
        let pinned_commit = base_commit.or(pinned_commit);
        let wt_id = pu_core::id::worktree_id();
        let wt_path = match WorktreeLayout::for_project(root_path) {
            Ok(layout) => layout.new_path(&wt_id),
            Err(e) => {
                return Response::Error {
                    code: "CONFIG_ERROR".into(),
                    message: format!("cannot place the worktree: {e}"),
                    detail: None,
                };
            }
        };
        let branch = format!("pu/{worktree_name}");
        let rollback_branch = branch.clone();

        if let Err(e) = self
            .checkout_worktree(
                root_path,
                &wt_path,
                &branch,
                start.as_deref().unwrap_or(&base_branch),
                pinned_commit.as_deref(),
            )
            .await
        {
            return Response::Error {
                code: "CREATE_WORKTREE_FAILED".into(),
                message: format!("failed to create worktree: {e}"),
                detail: None,
            };
        }

        let env_files_not_copied = self.furnish_worktree(root_path, &wt_path, &cfg).await;
        // Setup can take minutes, and the project lock would hold up its
        // removal and every other new worktree.
        drop(activity);
        let ready = self
            .set_up_worktree(project_root, &wt_path, &cfg, launched_by)
            .await;
        let _activity = self.lock_project(project_root).await;
        let removed = self.project_removed(project_root);
        if let Some(error) = ready.err().or(removed) {
            let removed = self
                .rollback_worktree(root_path, Some(&wt_id), Some(&rollback_branch))
                .await;
            return Self::after_rollback(error, removed, &wt_path);
        }

        // Write manifest entry (worktree only, no agents)
        let cwd = wt_path.to_string_lossy().to_string();
        let wt_id_clone = wt_id.clone();
        // Off the runtime: on Windows the rename retries while the manifest
        // is locked (`pu_core::fs_retry`).
        let manifest_root = root_path.to_path_buf();
        let manifest_result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(&manifest_root, move |mut m| {
                m.worktrees
                    .entry(wt_id_clone.clone())
                    .or_insert_with(|| WorktreeEntry {
                        id: wt_id_clone,
                        name: worktree_name.clone(),
                        path: cwd,
                        branch,
                        base_branch: Some(base_branch.clone()),
                        parent_worktree_id,
                        status: WorktreeStatus::Active,
                        agents: IndexMap::new(),
                        created_at: chrono::Utc::now(),
                        merged_at: None,
                        error: None,
                    });
                m
            })
        })
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e).into()));

        if let Err(e) = manifest_result {
            // Rollback: remove worktree + branch
            self.rollback_worktree(root_path, Some(&wt_id), Some(&rollback_branch))
                .await;
            return Response::Error {
                code: "CREATE_WORKTREE_FAILED".into(),
                message: format!("failed to update manifest: {e}"),
                detail: None,
            };
        }

        self.notify_status_change(project_root).await;

        Response::CreateWorktreeResult {
            worktree_id: wt_id,
            env_files_not_copied,
        }
    }

    pub(super) async fn handle_delete_worktree(
        &self,
        project_root: &str,
        worktree_id: &str,
        delete_remote: bool,
        agreed: Option<&AgreedLoss>,
    ) -> Response {
        // Wait for in-flight spawns to publish their agents before taking the snapshot.
        let _removing = self
            .worktree_activity(project_root, worktree_id)
            .write_owned()
            .await;
        let m = match self.read_manifest_async(project_root).await {
            Ok(m) => m,
            Err(e) => return Self::error_response(&e),
        };

        let wt = match m.worktrees.get(worktree_id) {
            Some(wt) => wt.clone(),
            None => {
                return Response::Error {
                    code: "WORKTREE_NOT_FOUND".into(),
                    message: format!("worktree {worktree_id} not found"),
                    detail: None,
                };
            }
        };
        if let Some(child) = m
            .worktrees
            .values()
            .find(|entry| entry.parent_worktree_id.as_deref() == Some(worktree_id))
        {
            return Self::inventory_error(
                "WORKTREE_HAS_CHILDREN",
                format!(
                    "worktree {worktree_id} still has child worktree {} ({})",
                    child.id, child.branch
                ),
            );
        }

        let root_path = Path::new(project_root);
        let layout = match WorktreeLayout::for_project(root_path) {
            Ok(layout) => layout,
            Err(e) => {
                return Response::Error {
                    code: "CONFIG_ERROR".into(),
                    message: format!("cannot find the worktree home: {e}"),
                    detail: None,
                };
            }
        };

        // 1. Kill all agents in the worktree, and wait for them to be gone: on
        // Windows an exiting agent's open handles block deleting its files.
        let agent_ids: Vec<String> = wt.agents.keys().cloned().collect();
        if let Some(agreed) = agreed {
            let same_agents = agreed.agents.iter().collect::<BTreeSet<_>>()
                == agent_ids.iter().collect::<BTreeSet<_>>();
            if !same_agents {
                return changed_since("other agents are in it now", &[]);
            }
            if let Err(refusal) = self
                .still_agreed(project_root, worktree_id, agreed, &[])
                .await
            {
                return refusal;
            }
        }
        // The chats stay listed until the end, so an event must not start
        // another check. If the deletion fails, they may again.
        let _held = self.checks.hold(&agent_ids);
        let killed = self.kill_agents(&agent_ids).await;
        wait_for_agents_to_exit(&killed, AGENT_EXIT_WAIT).await;
        self.stop_chats(project_root, &agent_ids).await;
        #[cfg(test)]
        {
            let probe = self.worktree_delete_probe.lock().unwrap().take();
            if let Some((stopped, go_on)) = probe {
                let _ = stopped.send(());
                let _ = go_on.await;
            }
        }

        // An agent may have worked on until it was stopped.
        if let Some(agreed) = agreed
            && !agent_ids.is_empty()
            && let Err(refusal) = self
                .still_agreed(project_root, worktree_id, agreed, &agent_ids)
                .await
        {
            self.notify_status_change(project_root).await;
            return refusal;
        }

        // 2. Remove git worktree directory: move it to the trash, so the reply
        // does not wait for its files (a `target/` can be gigabytes), and let
        // git forget it. The files are deleted in the background.
        let wt_path = layout.locate(worktree_id, Some(Path::new(&wt.path)));
        let mut directory_error: Option<String> = None;

        let removing = crate::perf::span("worktree_remove");
        let trashed = match move_to_trash(&layout, worktree_id, &wt_path).await {
            Ok(trashed) => Some(trashed),
            Err(e) => {
                tracing::debug!(
                    worktree_id,
                    "cannot move worktree to the trash ({e}); deleting it in place"
                );
                None
            }
        };
        if let Some(trashed) = trashed {
            // Unregister this worktree alone. A repo-wide `git worktree prune`
            // would also drop the user's own worktrees that are missing for
            // now (an unmounted disk), leaving their branches unprotected.
            let (repo, original) = (root_path.to_path_buf(), wt_path.clone());
            let unregistered = tokio::task::spawn_blocking(move || {
                unregister_worktree(&repo, &trashed, &original)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(why) = unregistered {
                tracing::warn!(
                    worktree_id,
                    "git still registers the worktree ({why}), so its branch is not deleted"
                );
            }
            self.empty_trash_in_background(layout);
        } else if let Err(e) = git::remove_worktree(root_path, &wt_path).await {
            tracing::warn!(worktree_id, "git worktree remove failed: {e}");
            if wt_path.exists() {
                // Fallback: force-remove the directory directly (waiting out
                // sharing locks; the error names a file still held open), then
                // unregister it so git does not keep its branch checked out.
                let target = wt_path.clone();
                let removed =
                    tokio::task::spawn_blocking(move || pu_core::fs_retry::remove_dir_all(&target))
                        .await
                        .unwrap_or_else(|e| Err(std::io::Error::other(e)));
                if let Err(fs_err) = removed {
                    tracing::error!(
                        worktree_id,
                        "worktree directory still present after fallback removal: {fs_err}"
                    );
                    directory_error = Some(format!(
                        "git worktree remove failed ({e}); fallback removal also failed: {fs_err}"
                    ));
                } else {
                    // Forget this worktree alone: a repo-wide prune would also
                    // drop the user's worktrees that are missing for now.
                    let _git = self.lock_worktree_git(root_path).await;
                    git::unregister_missing_worktree(root_path, &wt_path)
                        .await
                        .ok();
                }
            }
            // else: directory is actually gone — transient git warning, not a real problem.
        }
        drop(removing);

        // If the directory is still on disk, don't delete the branch or the manifest
        // entry — keep it visible and retryable via `pu status`/`pu clean` instead of
        // orphaning it with no way to find it again.
        if let Some(err) = directory_error {
            let wt_id = worktree_id.to_string();
            let pr = project_root.to_string();
            let err_for_manifest = err.clone();
            tokio::task::spawn_blocking(move || {
                manifest::update_manifest(Path::new(&pr), move |mut m| {
                    if let Some(entry) = m.worktrees.get_mut(&wt_id) {
                        entry.status = WorktreeStatus::Failed;
                        entry.error = Some(err_for_manifest);
                    }
                    m
                })
                .ok();
            })
            .await
            .ok();

            self.notify_status_change(project_root).await;

            return Response::DeleteWorktreeResult {
                worktree_id: worktree_id.to_string(),
                killed_agents: agent_ids,
                branch_deleted: false,
                remote_deleted: false,
                directory_removed: false,
                error: Some(err),
            };
        }

        // Keep branch cleanup pending until the project's inventory is updated.
        // A failed manifest write can then be retried without repeating a push.
        let wt_id = worktree_id.to_string();
        let pr = project_root.to_string();
        let manifest_result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(Path::new(&pr), move |mut m| {
                m.worktrees.shift_remove(&wt_id);
                m
            })
        })
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error).into()));
        // The row goes now; branch cleanup below does not hold it up.
        self.notify_status_change(project_root).await;
        if let Err(error) = manifest_result {
            return Response::DeleteWorktreeResult {
                worktree_id: worktree_id.to_string(),
                killed_agents: agent_ids,
                branch_deleted: false,
                remote_deleted: false,
                directory_removed: true,
                error: Some(format!(
                    "Worktree directory was removed, but PurePoint could not update the project manifest: {error}. Resolve the manifest error and retry the same removal option."
                )),
            };
        }
        self.remove_chats(project_root, &agent_ids).await;

        let branch = wt.branch;
        let branch_deleted = git::delete_local_branch(root_path, &branch).await.is_ok();
        // Only the explicit remote-removal operation may push, and only what
        // was agreed to.
        let (remote_deleted, error) = match (delete_remote, agreed) {
            (false, _) => (false, None),
            (true, None) => {
                let deleted = git::delete_remote_branch(root_path, &branch, None).await;
                (deleted.is_ok(), None)
            }
            (true, Some(agreed)) => match agreed.host_branch.as_deref() {
                None => (false, None),
                tip => match git::delete_remote_branch(root_path, &branch, tip).await {
                    Ok(()) => (true, None),
                    Err(error) => {
                        let why = format!("the branch on the git host was not deleted: {error}");
                        (false, Some(why))
                    }
                },
            },
        };

        Response::DeleteWorktreeResult {
            worktree_id: worktree_id.to_string(),
            killed_agents: agent_ids,
            branch_deleted,
            remote_deleted,
            directory_removed: true,
            error,
        }
    }

    /// Whether removing the worktree would still lose only what `agreed` says.
    /// `ended` are the agents stopped for it.
    async fn still_agreed(
        &self,
        project_root: &str,
        worktree_id: &str,
        agreed: &AgreedLoss,
        ended: &[String],
    ) -> Result<(), Response> {
        let now = self.handle_worktree_changes(project_root, worktree_id, None);
        let state = match now.await {
            Response::WorktreeChanges { changes } => Some(changes.state),
            Response::Error { code, .. } if code == WORKTREE_MISSING => None,
            refusal => return Err(refusal),
        };
        if state == agreed.state {
            Ok(())
        } else {
            Err(changed_since("its files or commits changed", ended))
        }
    }

    pub(super) async fn rollback_worktree(
        &self,
        root_path: &Path,
        worktree_id: Option<&str>,
        branch: Option<&str>,
    ) -> bool {
        let mut removed = true;
        let _git = self.lock_worktree_git(root_path).await;
        if let Some(wt_id) = worktree_id {
            match WorktreeLayout::for_project(root_path) {
                Ok(layout) => {
                    let wt_path = layout.new_path(wt_id);
                    if let Err(e) = git::remove_worktree(root_path, &wt_path).await {
                        tracing::warn!("rollback: failed to remove worktree directory: {e}");
                        removed = !wt_path.exists();
                    }
                }
                Err(e) => {
                    tracing::warn!("rollback: no worktree layout: {e}");
                    removed = false;
                }
            }
        }
        if let Some(b) = branch {
            git::delete_local_branch(root_path, b).await.ok();
        }
        removed
    }
}

impl Engine {
    /// Delete everything in the trash of `layout`, off the request path.
    fn empty_trash_in_background(&self, layout: WorktreeLayout) {
        let lock = self.trash_lock.clone();
        tokio::task::spawn_blocking(move || empty_trash(&lock, &layout));
    }

    /// Finish deleting the worktrees in every registered project's trash: a
    /// daemon that stopped mid-deletion leaves them there.
    pub async fn sweep_worktree_trash(&self) {
        let lock = self.trash_lock.clone();
        let projects = self.registered_projects();
        tokio::task::spawn_blocking(move || {
            for project in projects {
                if let Ok(layout) = WorktreeLayout::for_project(Path::new(&project)) {
                    empty_trash(&lock, &layout);
                }
            }
        })
        .await
        .ok();
    }

    /// Start [`Self::sweep_worktree_trash`] in the background at startup.
    pub fn start_trash_sweeper(self: &std::sync::Arc<Self>) {
        let engine = std::sync::Arc::clone(self);
        tokio::spawn(async move { engine.sweep_worktree_trash().await });
    }
    /// Start [`Self::sweep_orphan_worktrees`] in the background at startup.
    pub fn start_orphan_worktree_sweep(self: &std::sync::Arc<Self>) {
        let before = std::time::SystemTime::now();
        let engine = std::sync::Arc::clone(self);
        tokio::spawn(async move { engine.sweep_orphan_worktrees(before).await });
    }

    /// Removes worktrees a spawn added but never published, because the
    /// daemon stopped in between. A worktree is removed, with its branch,
    /// only when every rule holds:
    ///
    /// - it is a linked checkout directly in the project's worktree home,
    ///   on a `pu/` branch;
    /// - the manifest does not list it, by id or by path, read again under
    ///   the repository's worktree-git lock right before removing it;
    /// - its `.git` is older than `started` less [`ORPHAN_MIN_AGE`], so it is
    ///   no spawn still preparing, here or in another daemon on another
    ///   socket;
    /// - it has no `.gitmodules` (submodules keep their own work);
    /// - it holds no work: no changes, no untracked files, and no ignored
    ///   files outside the usual build directories;
    /// - every commit on its branch is also on another branch, a tag or a
    ///   remote-tracking ref.
    ///
    /// Anything else is logged and left for the user.
    pub async fn sweep_orphan_worktrees(&self, started: std::time::SystemTime) {
        let cut_off = started
            .checked_sub(ORPHAN_MIN_AGE)
            .unwrap_or(std::time::UNIX_EPOCH);
        for project in self.registered_projects() {
            let root = Path::new(&project);
            let Some(managed) = WorktreeLayout::for_project(root)
                .ok()
                .and_then(|layout| layout.canonical_home())
            else {
                continue;
            };
            let Ok(linked) = git::linked_worktrees(root).await else {
                continue;
            };
            for (path, branch) in linked {
                let Some(branch) = branch.filter(|b| b.starts_with("pu/")) else {
                    continue;
                };
                let Some(id) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let in_managed = path
                    .parent()
                    .and_then(|p| p.canonical().ok())
                    .is_some_and(|parent| parent == managed);
                let old_enough = std::fs::metadata(path.join(".git"))
                    .and_then(|m| m.modified())
                    .is_ok_and(|made| made < cut_off);
                if !in_managed || !old_enough || path.join(".gitmodules").exists() {
                    continue;
                }
                let _git = self.lock_worktree_git(root).await;
                let Ok(manifest) = self.read_manifest_async(&project).await else {
                    break;
                };
                let real = path.canonical().ok();
                let published = manifest.worktrees.contains_key(id)
                    || manifest.worktrees.values().any(|wt| {
                        Path::new(&wt.path)
                            .canonical()
                            .ok()
                            .is_some_and(|p| Some(&p) == real.as_ref())
                            || Path::new(&wt.path) == path
                    });
                if published {
                    continue;
                }
                if !git::holds_no_work(&path).await.unwrap_or(false)
                    || !git::branch_is_contained(root, &branch)
                        .await
                        .unwrap_or(false)
                {
                    tracing::info!(
                        worktree = %path.display(),
                        "unpublished worktree kept: it holds changes or commits"
                    );
                    continue;
                }
                match git::remove_worktree(root, &path).await {
                    Ok(()) => {
                        git::delete_local_branch(root, &branch).await.ok();
                        tracing::info!(worktree = %path.display(), "removed unpublished worktree");
                    }
                    Err(e) => tracing::warn!(
                        worktree = %path.display(),
                        "cannot remove unpublished worktree: {e}"
                    ),
                }
            }
        }
    }
}

/// How old an unpublished worktree must be before the orphan sweep may
/// remove it: older than any spawn still preparing, in this daemon or in
/// another one on another socket.
const ORPHAN_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(600);

/// Move a worktree directory into the trash beside it (same volume, so a
/// rename), under a unique name. The trash ignores itself in git. Fails (and
/// the caller deletes in place) when the directory is missing, the trash is a
/// link, the name would not be one [`is_trashed_worktree`] knows, or the
/// rename is refused, e.g. a file in it is held open on Windows.
async fn move_to_trash(
    layout: &WorktreeLayout,
    worktree_id: &str,
    worktree: &Path,
) -> std::io::Result<std::path::PathBuf> {
    let layout = layout.clone();
    let name = format!("{worktree_id}-{}", chrono::Utc::now().timestamp_millis());
    if !is_trashed_worktree(&name) {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    let worktree = worktree.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if !worktree.is_dir() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
        std::fs::create_dir_all(layout.trash())?;
        let trash = layout.real_trash()?;
        // `create_new` never writes through a link.
        match std::fs::File::create_new(trash.join(".gitignore")) {
            Ok(mut ignore) => std::io::Write::write_all(&mut ignore, b"*\n")?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let target = trash.join(name);
        std::fs::rename(&worktree, &target)?;
        Ok(target)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Unregister the worktree moved from `original` to `trashed`, as
/// `git worktree prune` would for it alone: remove its admin dir
/// `<repo>/.git/worktrees/<name>`. The admin dir comes from the worktree's
/// own `.git` file and must point back at `original` and belong to `repo`;
/// otherwise nothing is removed. A locked worktree stays registered, as git
/// keeps it, so its branch stays protected.
fn unregister_worktree(repo: &Path, trashed: &Path, original: &Path) -> Result<(), String> {
    let canonical = |p: &Path| {
        p.canonical()
            .map_err(|e| format!("cannot resolve {}: {e}", p.display()))
    };
    let link = std::fs::read_to_string(trashed.join(".git"))
        .map_err(|e| format!("cannot read the worktree's .git file: {e}"))?;
    let admin = link
        .trim()
        .strip_prefix("gitdir:")
        .map(|p| original.join(p.trim()))
        .ok_or("the worktree's .git file names no gitdir")?;
    let admin = canonical(&admin)?;
    // It is a linked worktree's admin dir in this repository...
    let worktrees = admin.parent().ok_or("admin dir has no parent")?;
    let common = repo.join(".git");
    if worktrees.file_name() != Some("worktrees".as_ref())
        || (common.is_dir() && worktrees.parent() != Some(canonical(&common)?.as_path()))
    {
        return Err(format!(
            "{} is not under {}/worktrees",
            admin.display(),
            common.display()
        ));
    }
    // ...and it records this worktree's location.
    let back = std::fs::read_to_string(admin.join("gitdir"))
        .map_err(|e| format!("cannot read {}/gitdir: {e}", admin.display()))?;
    let back = Path::new(back.trim());
    let original_parent = original.parent().ok_or("worktree path has no parent")?;
    let points_back = back.file_name() == Some(".git".as_ref())
        && back.parent().and_then(Path::file_name) == original.file_name()
        && back
            .parent()
            .and_then(Path::parent)
            .is_some_and(|dir| canonical(dir).ok() == canonical(original_parent).ok());
    if !points_back {
        return Err(format!(
            "{} records {}, not this worktree",
            admin.display(),
            back.display()
        ));
    }
    if admin.join("locked").exists() {
        return Err("it is locked (git worktree unlock releases it)".into());
    }
    pu_core::fs_retry::remove_dir_all(&admin)
        .map_err(|e| format!("cannot remove {}: {e}", admin.display()))
}

/// Whether [`move_to_trash`] gave a trash entry this name:
/// `<worktree id>-<milliseconds>`.
fn is_trashed_worktree(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(id, millis)| {
        id.strip_prefix("wt-").is_some_and(|id| !id.is_empty())
            && millis.len() == 13
            && millis.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Delete the worktrees in the trash of `layout`, one caller at a time. One
/// that cannot be deleted now stays for the next sweep. Anything else is left
/// alone: the folder may have had a `.trash` of its own. So is a trash that is
/// a link, and what it points at.
fn empty_trash(lock: &std::sync::Mutex<()>, layout: &WorktreeLayout) {
    let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
    let trash = match layout.real_trash() {
        Ok(trash) => trash,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!("worktree trash not emptied: {e}");
            return;
        }
    };
    let Ok(entries) = std::fs::read_dir(trash) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(is_trashed_worktree) {
            continue;
        }
        let path = entry.path();
        let removed = if entry.file_type().is_ok_and(|t| t.is_dir()) {
            pu_core::fs_retry::remove_dir_all(&path)
        } else {
            pu_core::fs_retry::remove_file(&path)
        };
        match removed {
            Ok(()) => tracing::debug!(path = %path.display(), "deleted trashed worktree"),
            Err(e) => {
                tracing::warn!(path = %path.display(), "could not delete trashed worktree: {e}")
            }
        }
    }
}

/// How long worktree removal waits for each killed agent's process tree to
/// exit (REQ-WINAPP-044).
const AGENT_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn changed_since(what: &str, ended: &[String]) -> Response {
    let ended = match ended {
        [] => String::new(),
        ended => format!("; these agents in it were ended: {}", ended.join(", ")),
    };
    Response::error(
        "WORKTREE_CHANGED",
        format!("the worktree is not removed: {what} since that was agreed to{ended}"),
    )
}

/// Wait until every killed agent's exit has been observed (its exit watch
/// holds a status), up to `limit` each. Returns at once for agents that
/// already exited, so a completed kill adds no delay.
async fn wait_for_agents_to_exit(
    killed: &[(String, crate::pty_manager::AgentHandle)],
    limit: std::time::Duration,
) {
    for (id, handle) in killed {
        let mut exit = handle.exit_rx.clone();
        let exited = async {
            while exit.borrow_and_update().is_none() {
                if exit.changed().await.is_err() {
                    break;
                }
            }
        };
        if tokio::time::timeout(limit, exited).await.is_err() {
            tracing::warn!(
                agent_id = id,
                "agent still exiting; removing its worktree anyway"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::canon::CanonicalPath;
    use pu_core::paths;
    use pu_core::protocol::{Request, Response};
    #[cfg(windows)]
    use std::io::{BufRead, Write};
    use std::sync::Arc;
    use std::time::Duration;

    fn git(dir: &Path, args: &[&str]) {
        let out = pu_core::git_env::git()
            .args(["-c", "user.name=T", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    async fn worktree_fixture() -> (Arc<Engine>, String, String, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.canonical().unwrap();
        git(&project, &["init", "-q"]);
        git(&project, &["commit", "--allow-empty", "-qm", "fixture"]);
        let engine = Arc::new(Engine::new());
        engine.login_env.set(std::env::vars().collect()).unwrap();
        let root = project.to_string_lossy().into_owned();
        assert!(matches!(
            engine
                .handle_request(Request::Init {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { .. }
        ));
        // Created directly (not through CreateWorktree, whose path handling
        // is WIN-3.11's), exactly as the engine records it.
        let worktree_id = pu_core::id::worktree_id();
        let wt_path = pu_core::worktree_layout::new_worktree_path(&project, &worktree_id).unwrap();
        git(
            &project,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "pu/locked",
                wt_path.to_str().unwrap(),
            ],
        );
        let (id, cwd) = (worktree_id.clone(), wt_path.to_string_lossy().into_owned());
        manifest::update_manifest(&project, move |mut m| {
            m.worktrees.insert(
                id.clone(),
                WorktreeEntry {
                    id,
                    name: "locked".into(),
                    path: cwd,
                    branch: "pu/locked".into(),
                    base_branch: None,
                    parent_worktree_id: None,
                    status: WorktreeStatus::Active,
                    agents: IndexMap::new(),
                    created_at: chrono::Utc::now(),
                    merged_at: None,
                    error: None,
                },
            );
            m
        })
        .unwrap();
        (engine, root, worktree_id, temp)
    }

    fn terminal_spawn(root: &str, worktree_id: &str) -> Request {
        #[cfg(unix)]
        let command = "/bin/sleep 30";
        #[cfg(windows)]
        let command = "powershell.exe -NoProfile -NonInteractive -Command Start-Sleep 30";
        serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "worktree": worktree_id,
            "agent": "terminal", "prompt": "", "command": command,
        }))
        .unwrap()
    }

    fn remove_local(root: &str, worktree_id: &str) -> Request {
        Request::DeleteWorktreeLocal {
            project_root: root.into(),
            worktree_id: worktree_id.into(),
            agreed: None,
        }
    }

    fn create_child(root: &str, parent: &str, name: &str, base: Option<&str>) -> Request {
        Request::NestedWorktree {
            project_root: root.into(),
            parent_worktree_id: parent.into(),
            request: Box::new(Request::CreateWorktree {
                project_root: root.into(),
                name: Some(name.into()),
                base: base.map(str::to_owned),
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            }),
        }
    }

    #[tokio::test]
    async fn given_a_pending_or_conflicting_migration_should_refuse_init_and_mutations_before_git()
    {
        let (engine, root, parent, _temp) = worktree_fixture().await;
        let project = Path::new(&root);
        let current_path = paths::manifest_path(project);
        let legacy_path = paths::legacy_manifest_path(project);
        let backup_path = paths::manifest_backup_path(project);
        let current = std::fs::read(&current_path).unwrap();
        let mut legacy: serde_json::Value = serde_json::from_slice(&current).unwrap();
        legacy["worktrees"] = legacy["worktreesById"].take();
        legacy.as_object_mut().unwrap().remove("worktreesById");
        legacy["version"] = 1.into();
        let legacy = serde_json::to_vec(&legacy).unwrap();
        std::fs::remove_file(&current_path).unwrap();
        #[cfg(unix)]
        std::fs::remove_file(&legacy_path).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&legacy_path).unwrap();
        std::fs::write(&legacy_path, &legacy).unwrap();
        git(project, &["branch", "pu/colliding"]);

        for (location, has_v2, expected) in [
            (&legacy_path, false, "MANIFEST_MIGRATION_REQUIRED"),
            (&backup_path, false, "MANIFEST_MIGRATION_REQUIRED"),
            (&legacy_path, true, "MANIFEST_LEGACY_CONFLICT"),
        ] {
            let mut spawn = terminal_spawn(&root, &parent);
            if let Request::Spawn { worktree, name, .. } = &mut spawn {
                *worktree = None;
                *name = Some("colliding".into());
            }
            if has_v2 {
                std::fs::write(&current_path, &current).unwrap();
                std::fs::write(location, &legacy).unwrap();
            } else if location == &backup_path {
                std::fs::rename(&legacy_path, &backup_path).unwrap();
            }

            for request in [
                Request::Init {
                    project_root: root.clone(),
                },
                Request::ReopenProject {
                    project_root: root.clone(),
                },
                Request::CreateWorktree {
                    project_root: root.clone(),
                    name: Some("colliding".into()),
                    base: None,
                    fetch_base: false,
                    allow_local_base: false,
                    base_commit: None,
                },
                spawn,
                create_child(&root, &parent, "colliding", None),
            ] {
                let response = engine.handle_request(request).await;
                assert!(
                    matches!(
                        &response, Response::Error { code, .. } if code == expected
                    ),
                    "{response:?}"
                );
            }
            assert_eq!(current_path.exists(), has_v2);
            assert_eq!(std::fs::read(location).unwrap(), legacy);
            assert_eq!(engine.registered_projects(), [root.as_str()]);
            git(
                project,
                &["show-ref", "--verify", "refs/heads/pu/colliding"],
            );
        }
    }

    #[tokio::test]
    async fn given_an_initial_chat_send_error_should_remove_only_the_new_child_checkout() {
        let (engine, root, parent, _temp) = worktree_fixture().await;
        let project = Path::new(&root);
        let parent_path = pu_core::worktree_layout::new_worktree_path(project, &parent).unwrap();
        std::fs::write(
            paths::config_path(project),
            "agents:\n  fake:\n    name: fake\n    command: git\n    driver: acp\n",
        )
        .unwrap();
        let spawn = |worktree: Option<&str>| {
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "worktree": worktree,
                "name": "chat-child", "agent": "fake", "mode": "chat",
                "prompt": "/new unexpected",
            }))
            .unwrap()
        };
        let nested = Request::NestedWorktree {
            project_root: root.clone(),
            parent_worktree_id: parent.clone(),
            request: Box::new(spawn(None)),
        };

        // This invalid native-chat command is rejected by the real send path
        // after registration and before starting the configured program.
        for request in [nested, spawn(Some(&parent))] {
            let response = engine.handle_request(request).await;
            assert!(
                matches!(
                    &response, Response::Error { code, message, .. }
                        if code == "SPAWN_FAILED" && message.contains("Usage: /new")
                            && !message.contains("cleanup")
                ),
                "{response:?}"
            );
        }

        let snapshot = manifest::read_manifest(project).unwrap();
        assert_eq!(snapshot.worktrees.len(), 1);
        assert!(snapshot.worktrees[&parent].agents.is_empty());
        assert!(parent_path.is_dir());
        let checkouts = std::fs::read_dir(parent_path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .count();
        assert_eq!(checkouts, 1);
        let branches = pu_core::git_env::git()
            .args(["branch", "--list", "pu/chat-child"])
            .current_dir(project)
            .output()
            .unwrap();
        assert!(branches.status.success());
        assert!(branches.stdout.is_empty(), "{branches:?}");
        assert!(matches!(
            engine.handle_request(remove_local(&root, &parent)).await,
            Response::DeleteWorktreeResult {
                directory_removed: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn given_a_parent_with_its_own_commit_should_create_children_at_that_tip_and_require_leaf_first_cleanup()
     {
        let (engine, root, parent, _temp) = worktree_fixture().await;
        let project = Path::new(&root);
        let parent_dir = pu_core::worktree_layout::new_worktree_path(project, &parent).unwrap();
        std::fs::write(parent_dir.join("parent.txt"), "committed in parent\n").unwrap();
        git(&parent_dir, &["add", "parent.txt"]);
        git(&parent_dir, &["commit", "-qm", "parent only"]);
        // This local modification may only enter a child via a commit.
        std::fs::write(parent_dir.join("parent.txt"), "uncommitted\n").unwrap();

        let response = engine
            .handle_request(create_child(
                &root,
                &parent,
                "slice",
                Some("refs/heads/pu/locked"),
            ))
            .await;
        let Response::CreateWorktreeResult {
            worktree_id: child, ..
        } = response
        else {
            panic!("{response:?}");
        };
        let snapshot = manifest::read_manifest(project).unwrap();
        let entry = &snapshot.worktrees[&child];
        assert_eq!(entry.parent_worktree_id.as_deref(), Some(parent.as_str()));
        assert_eq!(entry.base_branch.as_deref(), Some("pu/locked"));
        assert_eq!(
            std::fs::read_to_string(Path::new(&entry.path).join("parent.txt"))
                .unwrap()
                .trim_end(),
            "committed in parent"
        );
        assert!(matches!(
            engine.handle_request(remove_local(&root, &parent)).await,
            Response::Error { code, .. } if code == "WORKTREE_HAS_CHILDREN"
        ));
        assert!(parent_dir.is_dir());
        for id in [child, parent] {
            assert!(matches!(
                engine.handle_request(remove_local(&root, &id)).await,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    remote_deleted: false,
                    ..
                }
            ));
        }
    }

    #[tokio::test]
    async fn given_incompatible_parent_requests_should_preserve_existing_branches_and_checkouts() {
        let (engine, root, parent, temp) = worktree_fixture().await;
        let project = Path::new(&root);
        let mut cross_project = create_child(&root, &parent, "wrong-project", None);
        if let Request::NestedWorktree { request, .. } = &mut cross_project {
            *request.project_root_mut().unwrap() = temp.path().to_string_lossy().into_owned();
        }
        assert!(matches!(
            engine.handle_request(cross_project).await,
            Response::Error { code, .. } if code == "INVALID_ARGUMENT"
        ));
        git(project, &["branch", "pu/already"]);
        for (name, base, expected) in [
            ("mismatch", Some("HEAD"), "INVALID_ARGUMENT"),
            ("already", None, "CREATE_WORKTREE_FAILED"),
        ] {
            assert!(matches!(
                engine.handle_request(create_child(&root, &parent, name, base)).await,
                Response::Error { code, .. } if code == expected
            ));
        }
        git(project, &["show-ref", "--verify", "refs/heads/pu/already"]);

        let parent_dir = pu_core::worktree_layout::new_worktree_path(project, &parent).unwrap();
        git(&parent_dir, &["checkout", "--detach"]);
        let detached = engine
            .handle_request(create_child(&root, &parent, "detached", None))
            .await;
        assert!(
            matches!(
                &detached, Response::Error { code, .. } if code == "WORKTREE_INVALID_PARENT"
            ),
            "{detached:?}"
        );
        assert_eq!(manifest::read_manifest(project).unwrap().worktrees.len(), 1);
        let home = WorktreeLayout::for_project(project).unwrap();
        let checkouts = std::fs::read_dir(home.home())
            .unwrap()
            .flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .count();
        assert_eq!(checkouts, 1);
    }

    #[tokio::test]
    async fn given_a_child_spawn_is_registering_should_refuse_concurrent_parent_removal() {
        let (engine, root, parent, _temp) = worktree_fixture().await;
        let activity = engine.worktree_activity(&root, &parent);
        let sessions = engine.sessions.lock().await;
        let mut spawn = terminal_spawn(&root, &parent);
        if let Request::Spawn { worktree, name, .. } = &mut spawn {
            *worktree = None;
            *name = Some("racing-child".into());
        }
        let launch = tokio::spawn({
            let engine = engine.clone();
            let root = root.clone();
            let parent = parent.clone();
            async move {
                engine
                    .handle_request(Request::NestedWorktree {
                        project_root: root,
                        parent_worktree_id: parent,
                        request: Box::new(spawn),
                    })
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while activity.try_write().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("child spawn claimed the parent");

        let removal = engine.handle_request(remove_local(&root, &parent));
        tokio::pin!(removal);
        let while_spawning = tokio::time::timeout(Duration::from_millis(50), &mut removal).await;
        drop(sessions);
        assert!(while_spawning.is_err());
        let (spawned, removed) = tokio::join!(launch, removal);
        let Response::SpawnResult {
            worktree_id: Some(child),
            agent_id,
            ..
        } = spawned.unwrap()
        else {
            panic!("expected a terminal spawn in a child worktree");
        };
        assert!(matches!(
            removed, Response::Error { code, .. } if code == "WORKTREE_HAS_CHILDREN"
        ));
        let manifest = manifest::read_manifest(Path::new(&root)).unwrap();
        let entry = &manifest.worktrees[&child];
        assert_eq!(entry.parent_worktree_id.as_deref(), Some(parent.as_str()));
        assert!(entry.agents.contains_key(&agent_id));
        assert!(matches!(
            engine.handle_request(remove_local(&root, &child)).await,
            Response::DeleteWorktreeResult {
                directory_removed: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn given_a_manifest_write_failure_should_report_partial_removal_and_allow_retry() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let lock_path = paths::manifest_lock_path(root_path);
        pu_core::fs_retry::remove_file(&lock_path).unwrap();
        std::fs::create_dir(&lock_path).unwrap();

        let remove = remove_local(&root, &worktree_id);
        let result = engine.handle_request(remove.clone()).await;
        assert!(
            matches!(&result, Response::DeleteWorktreeResult {
                directory_removed: true, branch_deleted: false, remote_deleted: false,
                error: Some(error), ..
            } if error.contains("manifest") && error.contains("retry the same removal option")),
            "{result:?}"
        );
        assert!(
            !pu_core::worktree_layout::new_worktree_path(root_path, &worktree_id)
                .unwrap()
                .exists()
        );
        assert!(
            manifest::read_manifest(root_path)
                .unwrap()
                .worktrees
                .contains_key(&worktree_id)
        );
        git(root_path, &["show-ref", "--verify", "refs/heads/pu/locked"]);

        pu_core::fs_retry::remove_dir_all(&lock_path).unwrap();
        let retry = engine.handle_request(remove).await;
        assert!(
            matches!(
                retry,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    branch_deleted: true,
                    remote_deleted: false,
                    error: None,
                    ..
                }
            ),
            "{retry:?}"
        );
        assert!(
            !manifest::read_manifest(root_path)
                .unwrap()
                .worktrees
                .contains_key(&worktree_id)
        );
    }

    /// A `target/`-like tree of `files` small files.
    fn write_build_tree(dir: &Path, files: usize) {
        for n in 0..files {
            let sub = dir.join(format!("deps-{}", n / 100));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join(format!("obj-{n}.o")), [0u8; 512]).unwrap();
        }
    }

    fn trash_entries(root: &Path) -> Vec<std::path::PathBuf> {
        let trash = WorktreeLayout::for_project(root).unwrap().trash();
        let Ok(entries) = std::fs::read_dir(trash) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| e.file_name() != ".gitignore")
            .map(|e| e.path())
            .collect()
    }

    async fn wait_for_empty_trash(root: &Path) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !trash_entries(root).is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the trash was emptied");
    }

    /// PERF-AG-7: the row goes and the command returns without waiting for
    /// the worktree's files to be deleted; they are deleted afterwards.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_a_worktree_delete_should_drop_its_row_and_reply_before_deleting_its_files() {
        // The budgets are the macOS daemon's; a Windows CI runner spends
        // more than that starting the two git processes alone. The held trash
        // lock, not the reply budget, shows the reply did not wait for the
        // files. Inside the full parallel suite the reply comes 69-97 ms after
        // the request on a Mac (21 ms alone), and a loaded Linux runner once
        // took 322.7 ms (MESH-ISSUE.36), so the reply has 500 ms there.
        //
        // The row goes in about 18 ms alone: the move to the trash, the
        // manifest write and one status build, with no lock or queue between
        // them. Under load each of those, and the wakes of the request and of
        // this test, stretch: 15 of 60 deletes on a loaded Mac took over
        // 100 ms (at most 236 ms), and a Linux runner took 123.5 ms
        // (MESH-ISSUE.61). A regression stretches every delete; load seldom
        // stretches three in a row, so the best of up to three is timed.
        let mut timings = Vec::new();
        for _ in 0..3 {
            let (row_gone, replied) = delete_a_worktree_holding_its_files().await;
            timings.push((row_gone, replied));
            if row_gone < Duration::from_millis(100) && replied < Duration::from_millis(500) {
                break;
            }
            if !cfg!(unix) {
                break;
            }
        }
        if cfg!(unix) {
            let (row_gone, replied) = *timings.iter().min().expect("one delete");
            assert!(
                row_gone < Duration::from_millis(100),
                "the row gone after {row_gone:?} at best: {timings:?}"
            );
            assert!(
                replied < Duration::from_millis(500),
                "replied after {replied:?}, the row gone after {row_gone:?}: {timings:?}"
            );
        }
    }

    /// Delete a worktree whose files the trash may not delete yet; how long
    /// until the status feed dropped its row, and until the reply.
    async fn delete_a_worktree_holding_its_files() -> (Duration, Duration) {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let root_path = Path::new(&root).to_path_buf();
        let wt_path =
            pu_core::worktree_layout::new_worktree_path(&root_path, &worktree_id).unwrap();
        write_build_tree(&wt_path.join("target"), 2000);
        let mut status = engine.subscribe_status(&root).await;
        // Hold background deletion so the reply cannot have waited for it.
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel();
        let holder = std::thread::spawn({
            let lock = engine.trash_lock.clone();
            move || {
                let _deleting = lock.lock().unwrap();
                held.send(()).unwrap();
                released.recv().ok();
            }
        });
        holding.recv().unwrap();

        // The feed lists the worktree before the delete.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let listed = status.borrow_and_update().as_ref().is_some_and(|frame| {
                    String::from_utf8_lossy(&frame.line).contains(&worktree_id)
                });
                if listed {
                    break;
                }
                status.changed().await.unwrap();
            }
        })
        .await
        .expect("a status frame listing the worktree");
        // Past that build's coalescing window, so the delete's change is built
        // at once, as after any quiet spell. Inside it the row would wait for
        // the window's end, and the budget would time the window, not the
        // delete (MESH-ISSUE.36).
        tokio::time::sleep(super::super::status_feed::STATUS_COALESCE).await;

        let started = std::time::Instant::now();
        let removal = tokio::spawn({
            let engine = engine.clone();
            let request = remove_local(&root, &worktree_id);
            async move { engine.handle_request(request).await }
        });
        // The first status frame published without the worktree's row.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let gone = status.borrow_and_update().as_ref().is_some_and(|frame| {
                    !String::from_utf8_lossy(&frame.line).contains(&worktree_id)
                });
                if gone {
                    break;
                }
                status.changed().await.unwrap();
            }
        })
        .await
        .expect("a status frame without the row");
        let row_gone = started.elapsed();
        let result = removal.await.unwrap();
        let replied = started.elapsed();

        assert!(
            matches!(
                result,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    branch_deleted: true,
                    remote_deleted: false,
                    error: None,
                    ..
                }
            ),
            "{result:?}"
        );
        assert!(!wt_path.exists());
        let worktrees = pu_core::git_env::git()
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&root_path)
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&worktrees.stdout).contains(&worktree_id));
        let trashed = trash_entries(&root_path);
        assert_eq!(trashed.len(), 1, "{trashed:?}");
        assert!(trashed[0].join("target").is_dir());
        assert!(
            !trashed[0].starts_with(&root_path),
            "the trash is outside the project"
        );

        release.send(()).unwrap();
        holder.join().unwrap();
        wait_for_empty_trash(&root_path).await;
        (row_gone, replied)
    }

    fn registered_worktrees(root: &Path) -> String {
        let out = pu_core::git_env::git()
            .args(["worktree", "list", "--porcelain"])
            .current_dir(root)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Deleting a pu worktree unregisters only that worktree: a user's own
    /// worktree whose directory is missing for now (an unmounted disk) keeps
    /// its registration, so git still protects its branch.
    #[tokio::test]
    async fn given_another_worktree_is_missing_should_keep_it_registered() {
        let (engine, root, worktree_id, temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let external = temp.path().join("external-disk").join("feature");
        std::fs::create_dir_all(external.parent().unwrap()).unwrap();
        git(
            root_path,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                external.to_str().unwrap(),
            ],
        );
        std::fs::remove_dir_all(external.parent().unwrap()).unwrap();

        let result = engine
            .handle_request(remove_local(&root, &worktree_id))
            .await;

        assert!(
            matches!(
                result,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    branch_deleted: true,
                    error: None,
                    ..
                }
            ),
            "{result:?}"
        );
        let registered = registered_worktrees(root_path);
        assert!(!registered.contains(&worktree_id), "{registered}");
        assert!(registered.contains("refs/heads/feature"), "{registered}");
        // git still protects the missing worktree's branch.
        let out = pu_core::git_env::git()
            .args(["branch", "-D", "feature"])
            .current_dir(root_path)
            .output()
            .unwrap();
        assert!(!out.status.success());
    }

    /// A locked pu worktree keeps its lock and registration: its directory is
    /// removed, but git refuses to delete its branch until it is unlocked.
    #[tokio::test]
    async fn given_a_locked_worktree_should_keep_its_registration_and_branch() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let wt_path = pu_core::worktree_layout::new_worktree_path(root_path, &worktree_id).unwrap();
        git(root_path, &["worktree", "lock", wt_path.to_str().unwrap()]);

        let result = engine
            .handle_request(remove_local(&root, &worktree_id))
            .await;

        assert!(
            matches!(
                result,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    branch_deleted: false,
                    ..
                }
            ),
            "{result:?}"
        );
        assert!(!wt_path.exists());
        assert!(registered_worktrees(root_path).contains(&worktree_id));
        git(root_path, &["show-ref", "--verify", "refs/heads/pu/locked"]);
    }

    #[tokio::test]
    async fn given_the_trash_cannot_be_created_should_delete_the_worktree_inline() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let wt_path = pu_core::worktree_layout::new_worktree_path(root_path, &worktree_id).unwrap();
        write_build_tree(&wt_path.join("target"), 50);
        let trash = WorktreeLayout::for_project(root_path).unwrap().trash();
        std::fs::write(&trash, b"not a directory").unwrap();

        let result = engine
            .handle_request(remove_local(&root, &worktree_id))
            .await;

        assert!(
            matches!(
                result,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    branch_deleted: true,
                    error: None,
                    ..
                }
            ),
            "{result:?}"
        );
        assert!(!wt_path.exists());
        assert!(trash.is_file());
    }

    /// A daemon that stopped mid-deletion left a worktree in the trash; the
    /// next daemon finishes deleting it.
    #[tokio::test]
    async fn given_a_restart_mid_deletion_should_finish_deleting_the_leftover_directory() {
        let (_engine, root, _worktree_id, _temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let leftover = WorktreeLayout::for_project(root_path)
            .unwrap()
            .trash()
            .join("wt-old-1700000000000");
        write_build_tree(&leftover.join("target"), 50);

        let restarted = Engine::new();
        assert!(matches!(
            restarted
                .handle_request(Request::Init {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { .. }
        ));
        restarted.sweep_worktree_trash().await;

        assert!(!leftover.exists());
        assert!(trash_entries(root_path).is_empty());
    }

    /// A directory link: on Windows a junction, which needs no privilege.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()
                .unwrap()
                .success()
        );
    }

    /// A folder with a file and a folder in it, and the project's trash as a
    /// link to it.
    fn link_the_trash(root: &Path, temp: &Path) -> std::path::PathBuf {
        let target = temp.join("target-of-the-link");
        std::fs::create_dir_all(target.join("folder")).unwrap();
        std::fs::write(target.join("file"), b"kept").unwrap();
        std::fs::write(target.join("folder/file"), b"kept").unwrap();
        let layout = WorktreeLayout::for_project(root).unwrap();
        layout.ensure_home().unwrap();
        link_dir(&target, &layout.trash());
        target
    }

    fn assert_untouched(target: &Path) {
        assert_eq!(std::fs::read_dir(target).unwrap().count(), 2);
        assert_eq!(std::fs::read(target.join("file")).unwrap(), b"kept");
        assert_eq!(std::fs::read(target.join("folder/file")).unwrap(), b"kept");
    }

    #[tokio::test]
    async fn given_the_trash_is_a_link_a_restart_should_leave_what_it_points_at() {
        let (engine, root, _worktree_id, temp) = worktree_fixture().await;
        let target = link_the_trash(Path::new(&root), temp.path());

        engine.sweep_worktree_trash().await;

        assert_untouched(&target);
    }

    #[tokio::test]
    async fn given_the_trash_is_a_link_should_delete_the_worktree_in_place() {
        let (engine, root, worktree_id, temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let wt_path = pu_core::worktree_layout::new_worktree_path(root_path, &worktree_id).unwrap();
        write_build_tree(&wt_path.join("target"), 50);
        let target = link_the_trash(root_path, temp.path());

        let result = engine
            .handle_request(remove_local(&root, &worktree_id))
            .await;

        assert!(
            matches!(
                result,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    branch_deleted: true,
                    error: None,
                    ..
                }
            ),
            "{result:?}"
        );
        assert!(!wt_path.exists());
        // Whatever still runs in the background has had its turn.
        engine.sweep_worktree_trash().await;
        assert_untouched(&target);
    }

    /// `worktrees.dir` can name a folder that already had a `.trash`.
    #[tokio::test]
    async fn given_a_folder_with_a_trash_of_its_own_should_delete_only_worktrees_from_it() {
        let (engine, root, _worktree_id, _temp) = worktree_fixture().await;
        let layout = WorktreeLayout::for_project(Path::new(&root)).unwrap();
        layout.ensure_home().unwrap();
        let trash = layout.trash();
        let own = [
            "note.md",
            "notes",
            "wt-notes",
            "wt-notes-2026",
            "-1700000000000",
            "wt--1700000000000",
            "2026-1700000000000",
            "wt-old-170000000000x",
        ];
        for name in own {
            std::fs::create_dir_all(trash.join(name)).unwrap();
            std::fs::write(trash.join(name).join("file"), b"kept").unwrap();
        }
        let leftover = trash.join("wt-old-1700000000000");
        write_build_tree(&leftover.join("target"), 50);

        engine.sweep_worktree_trash().await;

        assert!(!leftover.exists());
        for name in own {
            assert!(trash.join(name).join("file").is_file(), "{name}");
        }
    }

    /// A link to an ordinary folder, on another disk say, is a fine place
    /// for worktrees.
    #[tokio::test]
    async fn given_a_linked_worktree_folder_should_still_empty_its_trash() {
        let (engine, root, _worktree_id, temp) = worktree_fixture().await;
        let root_path = Path::new(&root);
        let (real, link) = (temp.path().join("real-trees"), temp.path().join("trees"));
        std::fs::create_dir(&real).unwrap();
        link_dir(&real, &link);
        std::fs::write(
            pu_core::paths::config_path(root_path),
            format!("worktrees:\n  dir: {:?}\n", link.to_str().unwrap()),
        )
        .unwrap();
        let leftover = real.join(".trash/wt-old-1700000000000");
        write_build_tree(&leftover.join("target"), 50);

        engine.sweep_worktree_trash().await;

        assert!(!leftover.exists());
    }

    #[tokio::test]
    async fn given_a_deleted_worktree_should_reject_spawn_even_if_its_path_exists() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let removed = engine
            .handle_request(remove_local(&root, &worktree_id))
            .await;
        assert!(matches!(
            removed,
            Response::DeleteWorktreeResult {
                directory_removed: true,
                ..
            }
        ));
        std::fs::create_dir_all(
            pu_core::worktree_layout::new_worktree_path(Path::new(&root), &worktree_id).unwrap(),
        )
        .unwrap();

        let response = engine
            .handle_request(terminal_spawn(&root, &worktree_id))
            .await;
        engine.kill_all_sessions(Duration::from_millis(50)).await;
        assert!(
            matches!(&response, Response::Error { code, message, .. }
            if code == "SPAWN_FAILED" && message.contains(&worktree_id)),
            "{response:?}"
        );
        assert!(
            !manifest::read_manifest(Path::new(&root))
                .unwrap()
                .worktrees
                .contains_key(&worktree_id)
        );
    }

    /// What was agreed to is all that may go.
    #[tokio::test]
    async fn given_work_since_it_was_agreed_to_should_keep_the_worktree() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let changes = Request::WorktreeChanges {
            project_root: root.clone(),
            worktree_id: worktree_id.clone(),
            file: None,
        };
        let changes = async || match engine.handle_request(changes.clone()).await {
            Response::WorktreeChanges { changes } => changes,
            other => panic!("{other:?}"),
        };
        let remove = async |state: Option<String>, agents: &[&str]| {
            let request = Request::DeleteWorktreeLocal {
                project_root: root.clone(),
                worktree_id: worktree_id.clone(),
                agreed: Some(AgreedLoss {
                    state,
                    agents: agents.iter().map(|id| (*id).to_owned()).collect(),
                    host_branch: None,
                }),
            };
            engine.handle_request(request).await
        };
        let kept = |answer: Response| matches!(answer, Response::Error { code, .. } if code == "WORKTREE_CHANGED");
        let empty = changes().await.state;
        let manifest = manifest::read_manifest(Path::new(&root)).unwrap();
        let folder = Path::new(&manifest.worktrees[&worktree_id].path).to_owned();

        std::fs::write(folder.join("new"), "work").unwrap();
        assert!(kept(remove(Some(empty), &[]).await));
        assert!(kept(remove(None, &[]).await), "its folder is still there");
        let now = changes().await.state;
        assert!(kept(remove(Some(now.clone()), &["ag-gone"]).await));
        assert!(folder.join("new").exists());

        let removed = remove(Some(now), &[]).await;
        assert!(
            matches!(
                removed,
                Response::DeleteWorktreeResult {
                    directory_removed: true,
                    ..
                }
            ),
            "{removed:?}"
        );
    }

    #[tokio::test]
    async fn given_removal_is_in_progress_should_refuse_a_spawn_in_that_worktree() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let activity = engine.worktree_activity(&root, &worktree_id);
        // Pause removal after it has claimed the worktree, before it kills agents.
        let sessions = engine.sessions.lock().await;
        let delete = remove_local(&root, &worktree_id);
        let removal = tokio::spawn({
            let engine = engine.clone();
            async move { engine.handle_request(delete).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while activity.try_read().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("removal claimed the worktree");

        let response = tokio::time::timeout(
            Duration::from_secs(5),
            engine.handle_request(terminal_spawn(&root, &worktree_id)),
        )
        .await;
        drop(sessions);
        let removed = removal.await.unwrap();
        assert!(matches!(response, Ok(Response::Error { code, .. }) if code == "WORKTREE_BUSY"));
        assert!(matches!(
            removed,
            Response::DeleteWorktreeResult {
                directory_removed: true,
                ..
            }
        ));
        assert!(engine.sessions.lock().await.is_empty());
    }

    #[tokio::test]
    async fn given_spawn_is_in_progress_should_remove_the_agent_it_registers() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let activity = engine.worktree_activity(&root, &worktree_id);
        // Keep the spawn from registering its PTY until removal is queued.
        let sessions = engine.sessions.lock().await;
        let spawn = terminal_spawn(&root, &worktree_id);
        let launch = tokio::spawn({
            let engine = engine.clone();
            async move { engine.handle_request(spawn).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while activity.try_write().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("spawn claimed the worktree");

        let removal = engine.handle_request(remove_local(&root, &worktree_id));
        tokio::pin!(removal);
        let while_spawning = tokio::time::timeout(Duration::from_millis(50), &mut removal).await;
        drop(sessions);
        assert!(
            while_spawning.is_err(),
            "removal completed before the spawn registered"
        );
        let (spawned, removed) = tokio::join!(launch, removal);
        let Response::SpawnResult { agent_id, .. } = spawned.unwrap() else {
            panic!("expected a terminal spawn");
        };
        assert!(
            matches!(removed, Response::DeleteWorktreeResult { directory_removed: true, ref killed_agents, .. }
                if killed_agents == &[agent_id]),
            "{removed:?}"
        );
        assert!(engine.sessions.lock().await.is_empty());
    }

    #[cfg(windows)]
    /// PowerShell opens `path` with no sharing until a line arrives on stdin.
    fn hold_open(path: &Path) -> std::process::Child {
        let script = format!(
            "$f = [System.IO.File]::Open('{}', 'Open', 'Read', 'None'); \
             [Console]::Out.WriteLine('ready'); [Console]::Out.Flush(); \
             [void][Console]::In.ReadLine(); $f.Close()",
            path.display().to_string().replace('\'', "''")
        );
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
        child
    }

    /// WIN-3.13: a file in the worktree held open by another process makes
    /// deletion fail with an error naming that file, and keeps the worktree
    /// retryable; once the file is closed, the retried delete succeeds.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_file_held_open_in_worktree_should_name_it_then_delete_after_close() {
        let (engine, root, worktree_id, _temp) = worktree_fixture().await;
        let wt_path =
            pu_core::worktree_layout::new_worktree_path(Path::new(&root), &worktree_id).unwrap();
        let held = wt_path.join("held.log");
        std::fs::write(&held, b"busy").unwrap();
        let mut holder = hold_open(&held);

        let delete = Request::DeleteWorktreeLocal {
            project_root: root.clone(),
            worktree_id: worktree_id.clone(),
            agreed: None,
        };
        let Response::DeleteWorktreeResult {
            directory_removed,
            error,
            ..
        } = engine.handle_request(delete.clone()).await
        else {
            panic!("expected a delete result");
        };
        assert!(!directory_removed);
        let error = error.unwrap();
        // Name the file the way the engine does (canonical), so an 8.3 TEMP
        // spelling such as RUNNER~1 on CI still matches.
        let held_name = pu_core::canon::canonicalize(&held).unwrap_or_else(|_| held.clone());
        assert!(error.contains(&held_name.display().to_string()), "{error}");
        assert!(error.contains("locked"), "{error}");
        assert!(held.exists());

        writeln!(holder.stdin.take().unwrap()).unwrap();
        assert!(holder.wait().unwrap().success());
        let Response::DeleteWorktreeResult {
            directory_removed,
            error,
            ..
        } = engine.handle_request(delete).await
        else {
            panic!("expected a delete result");
        };
        assert!(directory_removed, "{error:?}");
        assert!(!wt_path.exists());
    }
}

#[cfg(all(test, unix))]
mod orphan_sweep_tests {
    use std::path::Path;
    use std::time::Duration;

    use pu_core::protocol::Response;

    use crate::test_helpers::fake_claude_project;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = pu_core::git_env::git()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn add_orphan(root: &Path, id: &str) -> std::path::PathBuf {
        let path = pu_core::worktree_layout::new_worktree_path(root, id).unwrap();
        git(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("pu/{id}"),
                &path.to_string_lossy(),
                "HEAD",
            ],
        );
        path
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_unpublished_worktrees_should_remove_only_clean_ones_without_their_own_commits() {
        // given: a published worktree, one the manifest records under another
        // key, and worktrees it does not list: one clean but for build output,
        // one with an ignored secret, one with a commit, one with an untracked
        // file, and one too young to sweep
        let (engine, pr, _tmp) = fake_claude_project(0).await;
        let root = Path::new(&pr);
        let published = engine
            .handle_request(
                serde_json::from_value(serde_json::json!({
                    "type": "spawn", "project_root": pr, "agent": "claude",
                    "prompt": "", "name": "published",
                }))
                .unwrap(),
            )
            .await;
        let Response::SpawnResult {
            worktree_id: Some(published),
            ..
        } = published
        else {
            panic!("{published:?}");
        };
        let exclude = root.join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(&exclude, "target/\n*.secret\n").unwrap();
        let clean = add_orphan(root, "wt-clean");
        std::fs::create_dir_all(clean.join("target/debug")).unwrap();
        std::fs::write(clean.join("target/debug/out"), "build output").unwrap();
        let secret = add_orphan(root, "wt-secret");
        std::fs::write(secret.join("local.secret"), "api key").unwrap();
        let listed = add_orphan(root, "wt-listed");
        let listed_path = listed.display().to_string();
        let pr_for_manifest = pr.clone();
        tokio::task::spawn_blocking(move || {
            pu_core::manifest::update_manifest(Path::new(&pr_for_manifest), move |mut m| {
                // Recorded under another key: matched by its path.
                m.worktrees.insert(
                    "wt-other-key".into(),
                    pu_core::types::WorktreeEntry {
                        id: "wt-other-key".into(),
                        name: "listed".into(),
                        path: listed_path,
                        branch: "pu/wt-listed".into(),
                        base_branch: None,
                        parent_worktree_id: None,
                        status: pu_core::types::WorktreeStatus::Active,
                        agents: Default::default(),
                        created_at: chrono::Utc::now(),
                        merged_at: None,
                        error: None,
                    },
                );
                m
            })
            .unwrap();
        })
        .await
        .unwrap();
        let committed = add_orphan(root, "wt-committed");
        // The spawn installed pu's gate hooks, which need `pu` on PATH.
        git(
            &committed,
            &["commit", "-q", "--no-verify", "--allow-empty", "-m", "work"],
        );
        let dirty = add_orphan(root, "wt-dirty");
        std::fs::write(dirty.join("notes.txt"), "unsaved").unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        // As if the daemon started 10 minutes from now: everything so far is
        // old enough, and anything made after this is not.
        let started = std::time::SystemTime::now() + super::ORPHAN_MIN_AGE;
        tokio::time::sleep(Duration::from_millis(20)).await;
        let late = add_orphan(root, "wt-late");

        // when
        engine.sweep_orphan_worktrees(started).await;

        // then
        let branches = git(root, &["branch", "--list", "pu/*"]);
        assert!(!clean.exists());
        assert!(!branches.contains("pu/wt-clean"), "{branches}");
        for kept in [
            &committed,
            &dirty,
            &late,
            &secret,
            &listed,
            &pu_core::worktree_layout::new_worktree_path(root, &published).unwrap(),
        ] {
            assert!(kept.exists(), "{} was removed", kept.display());
        }
        assert!(branches.contains("pu/wt-committed"), "{branches}");
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }
}
