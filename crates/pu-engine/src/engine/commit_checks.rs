//! A project's commit checks: which are on, and running them when Git asks.

use std::io;
use std::path::{Path, PathBuf};

use pu_core::commit_checks;
use pu_core::error::PuError;
use pu_core::git_hook::GitHookInput;
use pu_core::protocol::Response;
use pu_core::types::{CommitCheck, CommitCheckPhase, CommitChecks, CommitHooks};

use super::Engine;
use crate::gate::{self, HookSnapshot};
use crate::principal::Principal;

type CheckResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// This machine's switches, beside its list of projects.
const SWITCHES_FILE: &str = "commit-checks.json";

impl Engine {
    fn commit_check_switches(&self) -> io::Result<PathBuf> {
        self.project_registry_path
            .as_ref()
            .map(|registry| registry.with_file_name(SWITCHES_FILE))
            .ok_or_else(|| io::Error::other("this daemon keeps no settings"))
    }

    async fn commit_checks(&self, project_root: &Path) -> CheckResult<Vec<CommitCheck>> {
        let switches = self.commit_check_switches()?;
        let root = project_root.to_owned();
        Ok(tokio::task::spawn_blocking(move || commit_checks::list(&root, &switches)).await??)
    }

    async fn is_migrated(&self, project_root: &Path) -> CheckResult<bool> {
        let switches = self.commit_check_switches()?;
        let root = project_root.to_owned();
        let read = move || commit_checks::is_migrated(&root, &switches);
        Ok(tokio::task::spawn_blocking(read).await??)
    }

    pub(super) async fn handle_commit_checks_get(&self, project_root: &str) -> Response {
        let root = Path::new(project_root);
        match self.commit_checks(root).await {
            Ok(checks) => Response::CommitChecks(CommitChecks {
                // A project outside Git has no hooks to install.
                hooks: crate::git::hooks_state(root)
                    .await
                    .unwrap_or(CommitHooks::NotInstalled),
                checks,
            }),
            Err(error) => failed("COMMIT_CHECKS_UNREADABLE", error.to_string()),
        }
    }

    pub(super) async fn handle_commit_check_set(
        &self,
        project_root: &str,
        phase: CommitCheckPhase,
        command: String,
        enabled: bool,
    ) -> Response {
        let switches = match self.commit_check_switches() {
            Ok(switches) => switches,
            Err(error) => return failed("IO_ERROR", error.to_string()),
        };
        let root = PathBuf::from(project_root);
        let set = tokio::task::spawn_blocking(move || {
            commit_checks::set(&root, &switches, phase, &command, enabled)
        })
        .await;
        match set {
            Ok(Ok(())) => {}
            Ok(Err(PuError::InvalidArgument(reason))) => return failed("INVALID_ARGUMENT", reason),
            Ok(Err(error)) => return failed("IO_ERROR", error.to_string()),
            Err(error) => return failed("INTERNAL_ERROR", error.to_string()),
        }
        self.sync_project_hooks(project_root).await;
        self.handle_commit_checks_get(project_root).await
    }

    /// Bring the hooks of the project's checkout and worktrees in line with
    /// its commit checks.
    pub(super) async fn sync_project_hooks(&self, project_root: &str) {
        let root = Path::new(project_root);
        self.sync_hooks(root, root).await;
        if let Ok(manifest) = self.read_manifest_async(project_root).await {
            for worktree in manifest.worktrees.values() {
                let path = Path::new(&worktree.path);
                if path.is_dir() {
                    self.sync_hooks(path, root).await;
                }
            }
        }
    }

    /// PurePoint's hooks are in a repository only while a check is on.
    pub(super) async fn sync_hooks(&self, worktree: &Path, root: &Path) {
        // Held from reading the switches to changing the hooks, so the last
        // switch decides.
        static HOOKS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _hooks = HOOKS.lock().await;
        // With the switches unreadable the hooks stay, and refuse.
        let synced = match self.commit_checks(root).await {
            Ok(checks) if checks.iter().any(|check| check.enabled) => {
                crate::git::install_hooks(worktree, root).await.map(drop)
            }
            Ok(_) => match self.is_migrated(root).await {
                Ok(true) => crate::git::remove_hooks(worktree, root).await,
                // They say which of its old Git triggers were at work.
                Ok(false) => Ok(()),
                Err(error) => Err(io::Error::other(error)),
            },
            Err(error) => Err(io::Error::other(error)),
        };
        if let Err(error) = synced {
            tracing::warn!(worktree = %worktree.display(), %error, "could not update Git hooks");
        }
    }

    /// The environment a check runs in: the person's own, and in a worktree
    /// its build cache.
    pub(super) async fn check_env(&self, worktree: Option<&Path>) -> Vec<(String, String)> {
        let mut env = self.terminal_env().await;
        crate::build_cache::apply_cargo_target_env(&mut env, worktree);
        env
    }

    /// The same, for a check of a chat that has `access`, run in `cwd`.
    pub(super) async fn chat_check_env(
        &self,
        access: &pu_core::roles::Access,
        cwd: &Path,
        project_root: &Path,
    ) -> Vec<(String, String)> {
        let worktree = (cwd != project_root).then_some(cwd);
        let mut env = self.check_env(worktree).await;
        if access.is_confined() {
            let hooks = crate::git::own_hooks(cwd).await;
            crate::roles::git_env(&mut env, &hooks);
        }
        env
    }

    /// `pu gate pre-commit` or `pre-push` run by hand.
    pub(super) async fn handle_evaluate_gate(
        &self,
        caller: &Principal,
        event: &str,
        project_root: &str,
        worktree_path: &str,
    ) -> Response {
        let phase = match event {
            "pre-commit" => CommitCheckPhase::BeforeCommit,
            "pre-push" => CommitCheckPhase::BeforePush,
            other => {
                return failed(
                    "INVALID_ARGUMENT",
                    format!("unsupported gate event: {other}"),
                );
            }
        };
        let (root, cwd) = (Path::new(project_root), Path::new(worktree_path));
        gate_result(
            self.run_enabled_checks(caller, root, cwd, phase, None)
                .await,
        )
    }

    pub(super) async fn handle_evaluate_hook_gate(
        &self,
        caller: &Principal,
        project: &str,
        worktree: &str,
        git_dir: &str,
        input: GitHookInput,
    ) -> Response {
        gate_result(
            self.evaluate_hook_gate(caller, project, worktree, git_dir, input)
                .await,
        )
    }

    async fn evaluate_hook_gate(
        &self,
        caller: &Principal,
        project: &str,
        worktree: &str,
        git_dir: &str,
        input: GitHookInput,
    ) -> CheckResult<Option<String>> {
        use pu_core::canon::{canonicalize, same_path};

        let root = canonicalize(project)?;
        let cwd = canonicalize(worktree)?;
        let location = crate::git::hook_location(&cwd).await?;
        let project_location = crate::git::hook_location(&root).await?;
        if !same_path(&location.0, &cwd)
            || !same_path(&project_location.0, &root)
            || !same_path(&location.2, &project_location.2)
            || !same_path(&location.1, canonicalize(git_dir)?)
        {
            return Err(io::Error::other("Git hook repository or worktree does not match").into());
        }
        let manifest = self.read_manifest_async(project).await?;
        if !same_path(&root, canonicalize(&manifest.project_root)?) {
            return Err(io::Error::other("Git hook project does not match its manifest").into());
        }
        // Default hooks are shared with unmanaged worktrees in the same Git repository.
        if !same_path(&root, &cwd)
            && !manifest
                .worktrees
                .values()
                .any(|entry| canonicalize(&entry.path).is_ok_and(|path| same_path(path, &cwd)))
        {
            return Ok(None);
        }
        // The daemon has only just started: the checks this hook stands for
        // may not have been moved yet.
        if !self.is_migrated(&root).await? && self.is_registered(project).await {
            self.migrate_hook_triggers(project, false).await;
        }
        let phase = match &input {
            GitHookInput::PreCommit { .. } => CommitCheckPhase::BeforeCommit,
            GitHookInput::PrePush { .. } => CommitCheckPhase::BeforePush,
        };
        let refused = self
            .run_enabled_checks(caller, &root, &cwd, phase, Some(input))
            .await?;
        if location != crate::git::hook_location(&cwd).await? {
            return Err(io::Error::other(
                "Git hook state changed while commit checks were running",
            )
            .into());
        }
        Ok(refused)
    }

    /// Run the phase's checks that are on. `Some` is why they refuse.
    async fn run_enabled_checks(
        &self,
        caller: &Principal,
        root: &Path,
        cwd: &Path,
        phase: CommitCheckPhase,
        hook: Option<GitHookInput>,
    ) -> CheckResult<Option<String>> {
        let mut checks = self.commit_checks(root).await?;
        checks.retain(|check| check.enabled && check.phase == phase);
        if checks.is_empty() {
            return Ok(None);
        }
        let invalid: String = checks.iter().filter_map(cannot_run).collect();
        if !invalid.is_empty() {
            return Ok(Some(invalid));
        }
        let hook = match hook {
            Some(input) => Some(HookSnapshot::capture(input, cwd).await?),
            None => None,
        };
        let worktree = (!pu_core::canon::same_path(root, cwd)).then_some(cwd);
        let env = self.check_env(worktree).await;
        let report =
            gate::run_commit_checks(&self.checks, caller, &checks, cwd, &env, hook.as_ref())
                .await?;
        Ok((!report.passed).then_some(report.output))
    }

    /// Move the project's old `pre_commit` and `pre_push` trigger files into
    /// its commit checks: on where Git was running them on this machine, but
    /// not in a project only now being `added` to it.
    pub(super) async fn migrate_hook_triggers(&self, project_root: &str, added: bool) {
        // One pass at a time, so none finds a file another is deleting.
        static MOVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _moving = MOVING.lock().await;
        let migration = match self.move_hook_triggers(project_root, added).await {
            Ok(migration) => migration,
            Err(error) => {
                tracing::warn!(project_root, %error, "could not move Git triggers to commit checks");
                return;
            }
        };
        for file in migration.converted {
            tracing::info!(file = %file.display(), "moved a Git trigger to commit checks");
        }
        if migration.turned_on > 0 {
            tracing::info!(
                project_root,
                checks = migration.turned_on,
                "commit checks that Git was running here stay on"
            );
        }
        for (file, reason) in migration.left {
            tracing::warn!(file = %file.display(), reason, "could not move a Git trigger to commit checks");
        }
    }

    async fn move_hook_triggers(
        &self,
        project_root: &str,
        added: bool,
    ) -> CheckResult<commit_checks::Migration> {
        let switches = self.commit_check_switches()?;
        let root = PathBuf::from(project_root);
        let enforced = if added || self.is_migrated(&root).await? {
            Vec::new()
        } else {
            crate::git::enforced_phases(&root).await?
        };
        let migrate = move || commit_checks::migrate_triggers(&root, &switches, &enforced);
        Ok(tokio::task::spawn_blocking(migrate).await??)
    }
}

/// How to fix a check that is on but can't run.
fn cannot_run(check: &CommitCheck) -> Option<String> {
    let reason = check.error.as_deref()?;
    let phase = match check.phase {
        CommitCheckPhase::BeforeCommit => "before-commit",
        CommitCheckPhase::BeforePush => "before-push",
    };
    let command = &check.command;
    let quoted = command.replace('\'', "'\\''");
    Some(format!(
        "commit check `{command}` can't run: {reason}\nFix it in .pu/config.yaml, or turn it off: pu gate off {phase} '{quoted}'\n"
    ))
}

fn failed(code: &str, message: String) -> Response {
    Response::Error {
        code: code.into(),
        message,
        detail: None,
    }
}

fn gate_result(refused: CheckResult<Option<String>>) -> Response {
    match refused {
        Ok(refused) => Response::GateResult {
            passed: refused.is_none(),
            output: refused.unwrap_or_default(),
        },
        Err(error) => Response::GateResult {
            passed: false,
            output: format!("commit checks: {error}\n"),
        },
    }
}

#[cfg(test)]
#[path = "commit_checks_tests.rs"]
mod tests;
