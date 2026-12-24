use std::io::Read;
use std::path::Path;

use crate::client;
use crate::commands;
use crate::daemon_ctrl;
use crate::error::CliError;
use pu_core::git_hook::{self, GitHookInput, MAX_PUSH_INPUT};
use pu_core::protocol::{Request, Response};

/// How the checks of one phase are run.
#[derive(clap::Args)]
pub struct Gate {
    /// Project root path
    #[arg(long)]
    project_root: Option<String>,
    #[arg(long, hide = true, requires = "project_root")]
    git_hook: bool,
    #[arg(long, hide = true, requires = "git_hook")]
    remote_name: Option<String>,
}

impl Gate {
    pub async fn run(self, socket: &Path, event: &str) -> Result<(), CliError> {
        run(socket, event, self).await
    }
}

async fn run(socket: &Path, event: &str, gate: Gate) -> Result<(), CliError> {
    let Gate {
        project_root,
        git_hook,
        remote_name,
    } = gate;
    let project_root = match project_root {
        Some(pr) => pr,
        None => commands::project_root_string()?,
    };

    let worktree_path = commands::cwd_string()?;
    let request = if git_hook {
        Request::EvaluateHookGate {
            input: hook_input(event, Path::new(&worktree_path), remote_name)?,
            git_dir: hook_git_dir(Path::new(&worktree_path))?,
            project_root,
            worktree_path,
        }
    } else {
        Request::EvaluateGate {
            event: event.to_string(),
            project_root,
            worktree_path,
        }
    };
    daemon_ctrl::ensure_daemon(socket)
        .await
        .map_err(|error| match error {
            // Git says nothing itself when its hook refuses.
            CliError::Incompatible(why) if git_hook => {
                let refused = match event {
                    "pre-push" => "push",
                    _ => "commit",
                };
                CliError::Incompatible(format!("{why}\nThe {refused} was not made."))
            }
            error => error,
        })?;
    match client::send_request(socket, &request).await? {
        Response::GateResult { passed, output } => {
            if !output.is_empty() {
                eprint!("{output}");
            }
            if !passed {
                return Err(CliError::Other("commit check failed".into()));
            }
            if let Request::EvaluateHookGate {
                input:
                    GitHookInput::PreCommit {
                        index_path,
                        index_digest,
                    },
                ..
            } = &request
                && git_hook::capture_index(Path::new(index_path), std::io::sink())? != *index_digest
            {
                return Err(CliError::Other(
                    "Git index changed during the commit checks".into(),
                ));
            }
            Ok(())
        }
        Response::Error {
            code,
            message,
            detail,
        } => Err(CliError::DaemonError {
            code,
            message,
            detail,
        }),
        _ => Err(CliError::Other("unexpected response".into())),
    }
}

fn hook_input(
    event: &str,
    cwd: &Path,
    remote_name: Option<String>,
) -> Result<GitHookInput, CliError> {
    match event {
        "pre-commit" => {
            let index = git_hook::commit_index_path(cwd)?;
            let digest = git_hook::capture_index(&index, std::io::sink())?;
            let index_path = index
                .into_os_string()
                .into_string()
                .map_err(|_| CliError::Other("Git index path must be UTF-8".into()))?;
            Ok(GitHookInput::PreCommit {
                index_path,
                index_digest: digest,
            })
        }
        "pre-push" => {
            let mut updates = String::new();
            std::io::stdin()
                .lock()
                .take(MAX_PUSH_INPUT as u64 + 1)
                .read_to_string(&mut updates)?;
            git_hook::push_updates(&updates)?;
            Ok(GitHookInput::PrePush {
                remote_name: remote_name.filter(|name| git_hook::safe_remote_name(name)),
                updates,
            })
        }
        _ => Err(CliError::Other("unsupported managed Git hook phase".into())),
    }
}

fn hook_git_dir(cwd: &Path) -> Result<String, CliError> {
    let output = pu_core::process::command("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(cwd)
        .output()?;
    if !output.status.success() {
        return Err(CliError::Other(
            "Git could not identify the hook repository".into(),
        ));
    }
    let path = String::from_utf8(output.stdout)
        .map_err(|_| CliError::Other("Git hook repository path must be UTF-8".into()))?;
    Ok(path.trim_end_matches(['\r', '\n']).to_owned())
}
