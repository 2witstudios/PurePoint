use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use pu_core::protocol::{AgentStatusReport, ChangedFile, Request, Response};
use pu_core::types::{AgentEntry, AgentStatus, WorktreeEntry, WorktreeStatus};

use crate::agent_monitor;
use crate::git;
use crate::parts::TooLarge;
use crate::pty_manager::AgentHandle;

use super::Engine;

/// A worktree's folder is gone.
pub(super) const WORKTREE_MISSING: &str = "WORKTREE_MISSING";

/// Reported for a manifest worktree path the daemon would not have created.
const UNTRUSTED_WORKTREE: &str = "worktree path is outside the project's worktree home; not diffed";

fn diff_base(worktree: &WorktreeEntry) -> Option<std::borrow::Cow<'_, str>> {
    let base = worktree.base_branch.as_deref()?;
    Some(
        if worktree.parent_worktree_id.is_some() && !base.starts_with("refs/") {
            format!("refs/heads/{base}").into()
        } else {
            base.into()
        },
    )
}

/// The most an `inventory` for a peer is made from: the manifests it reads,
/// together. What it takes while it is made is about four times that. An
/// agent takes 2 KB of a manifest, 5 KB with a long prompt, so this is about
/// 8,000 agents, or 3,300 with long prompts.
const INVENTORY_MAX: usize = 16 * 1024 * 1024;

/// The size of `project_root`'s manifest, which says how much a reply made
/// from it may take. 0 when it can't be told soon: a disk that hangs is
/// noticed by whoever reads it.
pub(super) async fn manifest_len(project_root: &str) -> usize {
    let path = pu_core::paths::manifest_path(Path::new(project_root));
    match tokio::time::timeout(Duration::from_secs(2), tokio::fs::metadata(path)).await {
        Ok(Ok(meta)) => usize::try_from(meta.len()).unwrap_or(usize::MAX),
        _ => 0,
    }
}

impl Engine {
    /// Whether an inventory of `project_root`, or of every project, is one a
    /// peer may ask for.
    pub(super) async fn inventory_fits(&self, project_root: Option<&str>) -> Result<(), TooLarge> {
        let roots = match project_root {
            Some(root) => vec![root.to_owned()],
            None => self.registered_projects(),
        };
        let sizes = futures_util::future::join_all(roots.iter().map(|root| manifest_len(root)));
        let all = sizes.await.into_iter().fold(0, usize::saturating_add);
        if all > INVENTORY_MAX {
            return Err(TooLarge {
                bytes: all,
                most: INVENTORY_MAX,
            });
        }
        Ok(())
    }

    pub(super) async fn handle_status(
        &self,
        project_root: &str,
        agent_id: Option<&str>,
    ) -> Response {
        // On the first status call per project, reconcile exactly as init does.
        // A fresh daemon may get status before (or instead of) init, e.g. from the
        // CLI; agents it does not own must be retired or have their orphaned
        // process stopped either way. Awaited, so this very response already
        // reflects it: a `send` right after must not see a stale Running entry.
        // A project this computer doesn't have may name any process as its own.
        let ours = self.is_machine_home(project_root) || self.is_registered_root(project_root);
        let should_reconcile = ours && {
            let mut reaped = self.reaped_projects.lock().unwrap();
            reaped.insert(project_root.to_string())
        }; // MutexGuard dropped here — before any .await
        if should_reconcile {
            let pr = project_root.to_string();
            let sessions = self.sessions.clone();
            tokio::task::spawn_blocking(move || {
                Self::reconcile_agents_on_init(&pr, |id| sessions.blocking_lock().contains_key(id))
            })
            .await
            .ok();
        }

        if let Some(id) = agent_id {
            let m = match self.read_manifest_async(project_root).await {
                Ok(m) => m,
                Err(e) => return Self::error_response(&e),
            };
            match m.find_agent(id) {
                Some(loc) => {
                    let (agent, wt_id) = match loc {
                        pu_core::types::AgentLocation::Root(a) => (a, None),
                        pu_core::types::AgentLocation::Worktree { worktree, agent } => {
                            (agent, Some(worktree.id.clone()))
                        }
                    };
                    let sessions = self.sessions.lock().await;
                    Response::AgentStatus(self.build_agent_status_report(agent, &sessions, wt_id))
                }
                None => Self::agent_not_found(id),
            }
        } else {
            match self.compute_full_status(project_root).await {
                Ok((worktrees, agents)) => Response::StatusReport { worktrees, agents },
                Err(e) => Self::error_response(&e),
            }
        }
    }

    /// Build a status report for a single agent, using live PTY state when available.
    pub(super) fn build_agent_status_report(
        &self,
        agent: &AgentEntry,
        sessions: &HashMap<String, AgentHandle>,
        worktree_id: Option<String>,
    ) -> AgentStatusReport {
        let (status, exit_code, idle_seconds) =
            self.live_agent_status_sync(&agent.id, agent, sessions);
        AgentStatusReport {
            mode: agent.mode,
            signal: self
                .signal_snapshot(&agent.id, worktree_id.as_deref())
                .map(Box::new),
            id: agent.id.clone(),
            name: agent.name.clone(),
            agent_type: agent.agent_type.clone(),
            status,
            pid: agent.pid,
            exit_code,
            idle_seconds,
            worktree_id,
            started_at: agent.started_at,
            session_id: agent.session_id.clone(),
            prompt: agent.prompt.clone(),
            command: agent.command.clone(),
            suspended: agent.suspended,
            triggers: agent.summarize_triggers(),
            placement: agent.placement.clone(),
            role: agent.role.clone(),
            run: self.run_state(&agent.id),
        }
    }

    /// Compute live agent status from PTY state.
    /// Returns (status, exit_code, idle_seconds).
    pub(super) fn live_agent_status_sync(
        &self,
        id: &str,
        agent: &AgentEntry,
        sessions: &HashMap<String, AgentHandle>,
    ) -> (AgentStatus, Option<i32>, Option<u64>) {
        match sessions.get(id) {
            Some(handle) => {
                let exit_code = *handle.exit_rx.borrow();
                let status = agent_monitor::effective_status(exit_code);
                let idle_seconds = Some(handle.output_buffer.content_idle_seconds());
                (status, exit_code, idle_seconds)
            }
            // No live session — use manifest (agent already exited/killed/etc.)
            None => (agent.status, agent.exit_code, None),
        }
    }

    fn agent_pulse_entry(
        &self,
        agent: &AgentEntry,
        sessions: &HashMap<String, AgentHandle>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> pu_core::protocol::AgentPulseEntry {
        let (status, exit_code, idle_seconds) =
            self.live_agent_status_sync(&agent.id, agent, sessions);
        let runtime = (now - agent.started_at).num_seconds();
        let snippet = agent.prompt.as_ref().map(|p| {
            let trimmed = p.trim();
            let truncated: String = trimmed.chars().take(77).collect();
            if truncated.len() < trimmed.len() {
                format!("{truncated}...")
            } else {
                truncated
            }
        });
        pu_core::protocol::AgentPulseEntry {
            id: agent.id.clone(),
            name: agent.name.clone(),
            agent_type: agent.agent_type.clone(),
            status,
            exit_code,
            runtime_seconds: runtime,
            idle_seconds,
            prompt_snippet: snippet,
        }
    }

    pub(super) async fn handle_pulse(&self, project_root: &str) -> Response {
        let m = match self.read_manifest_async(project_root).await {
            Ok(m) => m,
            Err(e) => return Self::error_response(&e),
        };

        let sessions = self.sessions.lock().await;
        let now = chrono::Utc::now();

        // Build root-level agents
        let root_agents: Vec<pu_core::protocol::AgentPulseEntry> = m
            .agents
            .values()
            .map(|a| self.agent_pulse_entry(a, &sessions, now))
            .collect();

        // Build worktree entries — collect all agent data in one lock acquisition
        let active_worktrees: Vec<_> = m
            .worktrees
            .values()
            .filter(|wt| wt.status == WorktreeStatus::Active)
            .cloned()
            .collect();

        let wt_agents: Vec<Vec<pu_core::protocol::AgentPulseEntry>> = active_worktrees
            .iter()
            .map(|wt| {
                wt.agents
                    .values()
                    .map(|a| self.agent_pulse_entry(a, &sessions, now))
                    .collect()
            })
            .collect();

        // Drop sessions lock before shelling out to git
        drop(sessions);

        let mut worktrees = Vec::new();
        for (wt, agents) in active_worktrees.iter().zip(wt_agents) {
            let elapsed = (now - wt.created_at).num_seconds();

            // Get git diff stats
            let wt_path = std::path::PathBuf::from(&wt.path);
            // Only a worktree the daemon made: the manifest is client-writable.
            let untrusted = wt_path.exists()
                && !super::fs_ops::is_trusted_worktree(project_root, &wt_path).await;
            let (files_changed, insertions, deletions, diff_error) = if untrusted {
                (0, 0, 0, Some(UNTRUSTED_WORKTREE.to_string()))
            } else if wt_path.exists() {
                let base = diff_base(wt);
                match git::diff_worktree(&wt_path, base.as_deref(), true, git::MAX_DIFF).await {
                    Ok(output) => (
                        output.files_changed,
                        output.insertions,
                        output.deletions,
                        None,
                    ),
                    Err(e) => (0, 0, 0, Some(format!("{e}"))),
                }
            } else {
                (0, 0, 0, None)
            };

            worktrees.push(pu_core::protocol::WorktreePulseEntry {
                worktree_id: wt.id.clone(),
                worktree_name: wt.name.clone(),
                branch: wt.branch.clone(),
                parent_worktree_id: wt.parent_worktree_id.clone(),
                elapsed_seconds: elapsed,
                agents,
                files_changed,
                insertions,
                deletions,
                diff_error,
            });
        }

        Response::PulseReport {
            worktrees,
            root_agents,
        }
    }

    /// Reading a file, when that is what `answer` comes to: the patch of one
    /// Git doesn't track is all of it, which a grant for diffs doesn't cover.
    pub(super) fn whole_file(answer: &Response, file: Option<&str>) -> Option<Request> {
        let Response::WorktreeChanges { changes } = answer else {
            return None;
        };
        let whole = |one: &&ChangedFile| one.untracked && Some(&*one.path) == file;
        let found = changes.files.iter().find(whole)?;
        Some(Request::FsRead {
            path: found.path.clone(),
            max_bytes: 0,
        })
    }

    /// `WorktreeChanges`.
    pub(super) async fn handle_worktree_changes(
        &self,
        project_root: &str,
        worktree_id: &str,
        file: Option<&str>,
    ) -> Response {
        let manifest = match self.read_manifest_async(project_root).await {
            Ok(manifest) => manifest,
            Err(error) => return Self::error_response(&error),
        };
        let Some(worktree) = manifest.worktrees.get(worktree_id) else {
            return Response::error(
                "WORKTREE_NOT_FOUND",
                format!("worktree {worktree_id} not found"),
            );
        };
        let path = std::path::PathBuf::from(&worktree.path);
        if !path.exists() {
            return Response::error(
                WORKTREE_MISSING,
                format!("its folder is gone: {}", worktree.path),
            );
        }
        // Only a worktree the daemon made: the manifest is client-writable.
        if !super::fs_ops::is_trusted_worktree(project_root, &path).await {
            return Response::error("WORKTREE_UNTRUSTED", UNTRUSTED_WORKTREE);
        }
        let base = diff_base(worktree);
        match git::worktree_changes(
            &path,
            std::path::Path::new(project_root),
            &worktree.branch,
            base.as_deref(),
            file,
        )
        .await
        {
            Ok(mut changes) => {
                changes.worktree_id = worktree_id.into();
                Response::WorktreeChanges { changes }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Response::error("FILE_NOT_CHANGED", error.to_string())
            }
            Err(error) => Response::error("GIT_FAILED", error.to_string()),
        }
    }

    /// `HostBranch`.
    pub(super) async fn handle_host_branch(
        &self,
        project_root: &str,
        worktree_id: &str,
    ) -> Response {
        let manifest = match self.read_manifest_async(project_root).await {
            Ok(manifest) => manifest,
            Err(error) => return Self::error_response(&error),
        };
        let Some(worktree) = manifest.worktrees.get(worktree_id) else {
            return Response::error(
                "WORKTREE_NOT_FOUND",
                format!("worktree {worktree_id} not found"),
            );
        };
        match git::host_branch(std::path::Path::new(project_root), &worktree.branch).await {
            Ok(branch) => Response::HostBranch { branch },
            Err(error) => Response::error("GIT_FAILED", error.to_string()),
        }
    }

    pub(super) async fn handle_diff(
        &self,
        project_root: &str,
        worktree_id: Option<&str>,
        stat: bool,
    ) -> Response {
        let m = match self.read_manifest_async(project_root).await {
            Ok(m) => m,
            Err(e) => return Self::error_response(&e),
        };

        let worktrees: Vec<WorktreeEntry> = if let Some(wt_id) = worktree_id {
            match m.worktrees.get(wt_id) {
                Some(wt) => vec![wt.clone()],
                None => {
                    return Response::Error {
                        code: "NOT_FOUND".into(),
                        message: format!("worktree '{wt_id}' not found"),
                        detail: None,
                    };
                }
            }
        } else {
            m.worktrees
                .into_values()
                .filter(|wt| wt.status == WorktreeStatus::Active)
                .collect()
        };

        if worktrees.is_empty() {
            return Response::DiffResult { diffs: vec![] };
        }

        let is_targeted = worktree_id.is_some();
        let mut diffs = Vec::new();
        let mut left = git::MAX_DIFF;
        for wt in &worktrees {
            let wt_path = std::path::PathBuf::from(&wt.path);
            // Only a worktree the daemon made: the manifest is client-writable.
            if wt_path.exists() && !super::fs_ops::is_trusted_worktree(project_root, &wt_path).await
            {
                if is_targeted {
                    diffs.push(pu_core::protocol::WorktreeDiffEntry {
                        worktree_id: wt.id.clone(),
                        worktree_name: wt.name.clone(),
                        branch: wt.branch.clone(),
                        base_branch: wt.base_branch.clone(),
                        diff_output: String::new(),
                        files_changed: 0,
                        insertions: 0,
                        deletions: 0,
                        error: Some(UNTRUSTED_WORKTREE.to_string()),
                    });
                }
                continue;
            }
            if !wt_path.exists() {
                if is_targeted {
                    // Targeted query: report the error so callers can distinguish
                    // a deleted worktree from a clean one.
                    diffs.push(pu_core::protocol::WorktreeDiffEntry {
                        worktree_id: wt.id.clone(),
                        worktree_name: wt.name.clone(),
                        branch: wt.branch.clone(),
                        base_branch: wt.base_branch.clone(),
                        diff_output: String::new(),
                        files_changed: 0,
                        insertions: 0,
                        deletions: 0,
                        error: Some(format!("worktree directory not found: {}", wt.path)),
                    });
                }
                // Bulk query: skip missing dirs (best-effort)
                continue;
            }
            let base = diff_base(wt);
            match git::diff_worktree(&wt_path, base.as_deref(), stat, left).await {
                Ok(output) => {
                    left = left.saturating_sub(output.diff.len());
                    diffs.push(pu_core::protocol::WorktreeDiffEntry {
                        worktree_id: wt.id.clone(),
                        worktree_name: wt.name.clone(),
                        branch: wt.branch.clone(),
                        base_branch: wt.base_branch.clone(),
                        diff_output: output.diff,
                        files_changed: output.files_changed,
                        insertions: output.insertions,
                        deletions: output.deletions,
                        error: None,
                    });
                }
                Err(e) => {
                    tracing::warn!("failed to diff worktree {}: {}", wt.id, e);
                    diffs.push(pu_core::protocol::WorktreeDiffEntry {
                        worktree_id: wt.id.clone(),
                        worktree_name: wt.name.clone(),
                        branch: wt.branch.clone(),
                        base_branch: wt.base_branch.clone(),
                        diff_output: String::new(),
                        files_changed: 0,
                        insertions: 0,
                        deletions: 0,
                        error: Some(format!("{e}")),
                    });
                }
            }
        }

        Response::DiffResult { diffs }
    }
}
