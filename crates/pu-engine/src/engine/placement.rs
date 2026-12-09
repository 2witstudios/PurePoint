//! Placing a project (plan §9 C4, C5): publish a local-only project to a
//! remote. Publishing runs git, which is how a remote is contacted; the
//! identity that results is read from `.git` as always.

use pu_core::git_identity::{redact_credentials, strip_credentials};
use pu_core::protocol::{self as protocol, Response};
use std::path::Path;

use super::Engine;
use crate::git::{local_git, remote_git_output};

/// A remote name git accepts and no option parser can mistake for a flag.
fn valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.', '/'])
        && !name.ends_with(['.', '/'])
        && !name.contains("..")
        && !name.contains("//")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

/// A URL git can be handed as a remote: one the identity parser reads, and
/// never one an option parser could take for a flag.
fn valid_remote_url(url: &str) -> bool {
    !url.is_empty() && !url.starts_with('-') && strip_credentials(url).is_some()
}

impl Engine {
    /// `PublishProject`: add `remote_url` as `remote_name` (default `origin`)
    /// once `git ls-remote` reads it, optionally push the current branch,
    /// then report and push the new identity.
    pub(super) async fn handle_publish_project(
        &self,
        project_root: &str,
        remote_url: &str,
        remote_name: Option<String>,
        push: bool,
    ) -> Response {
        if !self.registered_projects().iter().any(|r| r == project_root) {
            return Self::inventory_error(
                "NOT_FOUND",
                format!("{project_root} is not a registered project"),
            );
        }
        let name = remote_name.unwrap_or_else(|| "origin".into());
        if !valid_remote_name(&name) {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                format!("{name:?} is not a valid remote name"),
            );
        }
        let url = remote_url.trim();
        if !valid_remote_url(url) {
            return Self::inventory_error(
                protocol::INVALID_REMOTE,
                format!("{} is not a git remote URL", redact_credentials(url, url)),
            );
        }
        let root = Path::new(project_root);
        let redact = |text: &str| redact_credentials(text.trim(), url);

        match local_git(&["remote"], root).await {
            Ok(names) if names.lines().any(|line| line.trim() == name) => {
                return Self::inventory_error(
                    protocol::REMOTE_EXISTS,
                    format!("this project already has a remote named {name}"),
                );
            }
            Ok(_) => {}
            Err(error) => return Self::inventory_error("IO_ERROR", redact(&error.to_string())),
        }
        // Checked before anything changes: a push needs a branch.
        let branch = if push {
            match local_git(&["symbolic-ref", "--short", "-q", "HEAD"], root).await {
                Ok(branch) if !branch.is_empty() => Some(branch),
                _ => {
                    return Self::inventory_error(
                        protocol::PUSH_FAILED,
                        "HEAD is detached: check out a branch to push it".into(),
                    );
                }
            }
        } else {
            None
        };

        match remote_git_output(&["ls-remote", "--", url], root).await {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                return Self::inventory_error(
                    protocol::INVALID_REMOTE,
                    redact(&String::from_utf8_lossy(&output.stderr)),
                );
            }
            Err(error) => {
                return Self::inventory_error(protocol::INVALID_REMOTE, redact(&error.to_string()));
            }
        }
        if let Err(error) = local_git(&["remote", "add", "--", &name, url], root).await {
            // Another publish may have added it meanwhile.
            let exists = local_git(&["remote"], root)
                .await
                .is_ok_and(|names| names.lines().any(|line| line.trim() == name));
            let code = if exists {
                protocol::REMOTE_EXISTS
            } else {
                "IO_ERROR"
            };
            return Self::inventory_error(code, redact(&error.to_string()));
        }
        if let Some(branch) = &branch {
            let refspec = format!("HEAD:refs/heads/{branch}");
            let pushed =
                remote_git_output(&["push", "--set-upstream", "--", &name, &refspec], root).await;
            let failure = match pushed {
                Ok(output) if output.status.success() => None,
                Ok(output) => Some(String::from_utf8_lossy(&output.stderr).into_owned()),
                Err(error) => Some(error.to_string()),
            };
            if let Some(failure) = failure {
                // The remote stays: the project is published, not pushed.
                self.refresh_identity_after_change(project_root).await;
                return Self::inventory_error(
                    protocol::PUSH_FAILED,
                    format!(
                        "added remote {name}, but pushing {branch} failed: {}",
                        redact(&failure)
                    ),
                );
            }
        }
        let identity = self.refresh_identity_after_change(project_root).await;
        Response::PublishProjectResult {
            project_root: project_root.to_owned(),
            identity,
            pushed_branch: branch,
        }
    }

    /// Re-reads `root`'s identity after this daemon changed its `.git`, and
    /// pushes the project list. Only a read that starts now can see the
    /// change, so the watch's own read (if it started earlier) is not reused.
    async fn refresh_identity_after_change(
        &self,
        root: &str,
    ) -> pu_core::protocol::ProjectGitIdentity {
        let since = self.git_identity_generation();
        let (_, identity) = self.refresh_git_identity_since(root, since).await;
        let _ = self.projects_changed.send(());
        identity
    }
}

#[cfg(test)]
#[path = "placement_tests.rs"]
mod tests;
