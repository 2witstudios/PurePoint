//! What a new worktree gets before anything runs in it: the git hooks, the
//! checkout's env files and the project's `setup` command (MESH-RUN.2).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;

use pu_core::config::SETUP_TIMEOUT;
use pu_core::protocol::Response;
use pu_core::types::Config;

use super::Engine;
use crate::git;

/// How much of a failed setup's output its error carries: the end, where
/// commands say what went wrong.
const OUTPUT_KEPT: u64 = 4 * 1024;

impl Engine {
    /// The git hooks that enforce trigger gates, and the env files that git
    /// doesn't carry, copied from the project's checkout.
    pub(super) async fn furnish_worktree(&self, root: &Path, worktree: &Path, cfg: &Config) {
        if let Err(e) = git::install_hooks(worktree, root).await {
            tracing::warn!("failed to install git hooks in worktree: {e}");
        }
        for env_file in &cfg.env_files {
            let src = root.join(env_file);
            let dst = worktree.join(env_file);
            match tokio::fs::copy(&src, &dst).await {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !src.exists() => {}
                Err(e) => tracing::warn!("failed to copy {env_file} to worktree: {e}"),
            }
        }
    }

    /// Run the project's `setup` in a new worktree, if it has one. It can
    /// take minutes: hold no project lock across it. The error carries the
    /// command's output; the caller removes the worktree.
    pub(super) async fn set_up_worktree(
        &self,
        worktree: &Path,
        cfg: &Config,
    ) -> Result<(), Response> {
        let Some(command) = cfg.setup.as_deref().filter(|c| !c.trim().is_empty()) else {
            return Ok(());
        };
        let mut env = self.terminal_env().await;
        crate::build_cache::apply_cargo_target_env(&mut env, Some(worktree));
        run_setup(command, worktree, env, SETUP_TIMEOUT)
            .await
            .map_err(|reason| Response::Error {
                code: "WORKTREE_SETUP_FAILED".into(),
                message: format!("this project's setup command `{command}` {reason}"),
                detail: None,
            })
    }

    /// `error` once its worktree is rolled back, saying where that left it.
    pub(super) fn after_rollback(mut error: Response, removed: bool, worktree: &Path) -> Response {
        if let Response::Error { code, message, .. } = &mut error
            && code == "WORKTREE_SETUP_FAILED"
        {
            message.push_str(&if removed {
                "\nThe new worktree was removed.".to_owned()
            } else {
                format!(
                    "\nThe new worktree could not be removed: delete {} yourself.",
                    worktree.display()
                )
            });
        }
        error
    }

    /// When a project opens: unless its `config.yaml` is already shared in
    /// git, move the agent settings in it to this machine's own file, so the
    /// project can be shared without them (MESH-RUN.7).
    pub(super) async fn unshare_agent_settings(&self, project_root: &str) {
        let root = std::path::PathBuf::from(project_root);
        let moved = tokio::task::spawn_blocking(move || {
            let config = pu_core::paths::config_path(&root);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let tracked = git::local_git_blocking(
                &["ls-files", "--", &config.to_string_lossy()],
                &root,
                deadline,
            );
            match tracked {
                Some(files) if files.trim().is_empty() => {
                    pu_core::config::move_agents_to_local_config(&root)
                }
                // Shared, or not in a git repository, or git can't say.
                _ => Ok(false),
            }
        })
        .await;
        match moved {
            Ok(Ok(true)) => {
                tracing::info!(
                    project_root,
                    "moved agent settings to .pu/config.local.yaml"
                );
            }
            Ok(Ok(false)) | Err(_) => {}
            Ok(Err(error)) => {
                tracing::warn!(project_root, %error, "could not move agent settings out of .pu/config.yaml");
            }
        }
    }

    /// The variables the project says it needs that this machine doesn't set.
    pub(super) async fn missing_env(&self, root: &Path, cfg: &Config) -> Vec<String> {
        if cfg.env.is_empty() {
            return Vec::new();
        }
        let env = self.terminal_env().await;
        pu_core::config::missing_env(cfg, root, |name| {
            env.iter()
                .any(|(key, value)| key == name && !value.is_empty())
        })
    }
}

/// Run `command` in the user's shell. Its output goes to a file rather than a
/// pipe, so something it leaves running in the background can't hold it open.
async fn run_setup(
    command: &str,
    worktree: &Path,
    env: Vec<(String, String)>,
    limit: std::time::Duration,
) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("could not run: {e}");
    let mut output = tempfile::tempfile().map_err(failed)?;
    let shell = crate::os::login_shell();
    let mut child = tokio::process::Command::from(pu_core::process::command(&shell));
    child
        .args(crate::os::shell_command_args(&shell, command))
        .current_dir(worktree)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(failed)?)
        .stderr(output.try_clone().map_err(failed)?)
        .kill_on_drop(true);
    // Its own session, so stopping its group reaches everything it started,
    // and its priority is not the daemon's.
    // Like an agent's build, it gives way to the rest of the machine.
    #[cfg(unix)]
    // SAFETY: setsid(2) and `lower_priority` are async-signal-safe.
    unsafe {
        child.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            crate::os::lower_priority();
            Ok(())
        });
    }
    #[cfg(windows)]
    child.creation_flags(
        crate::git::HELPER_CREATION_FLAGS
            | windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS,
    );
    let mut child = child.spawn().map_err(failed)?;
    let pid = child.id();
    let ended = match tokio::time::timeout(limit, child.wait()).await {
        Ok(status) => {
            let status = status.map_err(failed)?;
            if status.success() {
                return Ok(());
            }
            // What it left behind would write into the worktree being removed.
            stop(pid, &mut child).await;
            match status.code() {
                Some(code) => format!("failed with exit code {code}"),
                None => "was killed".to_string(),
            }
        }
        Err(_) => {
            stop(pid, &mut child).await;
            format!("was stopped after {} minutes", limit.as_secs().div_ceil(60))
        }
    };
    let tail = tail(&mut output).unwrap_or_default();
    Err(if tail.is_empty() {
        format!("{ended}, with no output.")
    } else {
        format!("{ended}:\n{tail}")
    })
}

async fn stop(pid: Option<u32>, child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) {
        let group = nix::unistd::Pid::from_raw(pid);
        let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        let _ =
            tokio::task::spawn_blocking(move || crate::pty_manager::stop_process_tree(pid)).await;
    }
    let _ = child.kill().await;
}

fn tail(output: &mut std::fs::File) -> std::io::Result<String> {
    let length = output.metadata()?.len();
    output.seek(SeekFrom::Start(length.saturating_sub(OUTPUT_KEPT)))?;
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

#[cfg(all(test, unix))]
#[path = "worktree_setup_tests.rs"]
mod tests;
