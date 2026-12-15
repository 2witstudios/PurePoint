//! Source preparation for a launch at an exact commit (MESH-BRIDGE; R2
//! "Worker admission and source preparation"): authorize → obtain the
//! source → verify the exact commit → create the worktree → launch.
//!
//! A commit comes from this computer's own objects first, then from each
//! [`Source`] in turn, until one has it. Whatever source supplied it, the
//! commit is verified here before anything is created, and a launch whose
//! commit no source can supply fails with `SOURCE_UNAVAILABLE`: it never
//! starts from a branch tip instead. Credentials stay where they are
//! configured: a fetch uses this computer's own git setup.
//!
//! The sources today are the project's identifying remote (D-H17). The hub
//! mirror (MESH-MIRROR) is one more [`Source`], tried after it.

use std::path::Path;

use pu_core::git_identity::redact_credentials;
use pu_core::protocol::{Response, SOURCE_UNAVAILABLE};

use super::Engine;
use crate::git::{local_git, remote_git_output};

/// Somewhere this computer can fetch a commit from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Source {
    /// A git remote configured in the repository, by name.
    Remote(String),
}

impl Source {
    fn label(&self) -> String {
        match self {
            Self::Remote(name) => format!("remote {name}"),
        }
    }
}

/// Whether `text` is a full commit ID (SHA-1 or SHA-256, lowercase hex):
/// an abbreviation or a ref name is not exact.
pub(super) fn is_full_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether the repository at `root` holds `commit` as a commit object.
async fn has_commit(root: &Path, commit: &str) -> bool {
    local_git(&["cat-file", "-e", &format!("{commit}^{{commit}}")], root)
        .await
        .is_ok()
}

impl Engine {
    /// The sources this project's commits can be fetched from, in order.
    async fn sources(&self, project_root: &str) -> Vec<Source> {
        self.identifying_remote_name(project_root)
            .await
            .map(Source::Remote)
            .into_iter()
            .collect()
    }

    /// Make sure `project_root`'s repository holds `commit`: present
    /// already, or fetched from one of its sources and verified. Nothing is
    /// changed but the object store and remote-tracking refs.
    pub(super) async fn obtain_commit(
        &self,
        project_root: &str,
        commit: &str,
    ) -> Result<(), Response> {
        if !is_full_commit(commit) {
            return Err(Self::inventory_error(
                "INVALID_ARGUMENT",
                format!("base_commit must be a full commit ID, not {commit:?}"),
            ));
        }
        let root = Path::new(project_root);
        if has_commit(root, commit).await {
            return Ok(());
        }
        let sources = self.sources(project_root).await;
        let mut tried = Vec::new();
        for source in &sources {
            match self.fetch_from(root, source, commit).await {
                Ok(()) if has_commit(root, commit).await => return Ok(()),
                Ok(()) => tried.push(format!("{}: it does not have {commit}", source.label())),
                Err(reason) => tried.push(format!("{}: {reason}", source.label())),
            }
        }
        let why = if tried.is_empty() {
            "this project has no source to fetch it from (no remote)".to_owned()
        } else {
            tried.join("; ")
        };
        Err(Self::inventory_error(
            SOURCE_UNAVAILABLE,
            format!(
                "commit {commit} is not on this computer and could not be fetched ({why}); \
                 push it first. Nothing was created"
            ),
        ))
    }

    /// Fetch `commit` from `source`: by its ID (servers that allow it), else
    /// the source's branches, after which the caller checks again.
    async fn fetch_from(&self, root: &Path, source: &Source, commit: &str) -> Result<(), String> {
        match source {
            Source::Remote(remote) => {
                // Our own fetches of this repository take turns (C6).
                let _fetching = self.lock_repository_fetch(root).await;
                let by_id = [
                    "fetch",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--",
                    remote,
                    commit,
                ];
                if matches!(remote_git_output(&by_id, root).await, Ok(o) if o.status.success()) {
                    return Ok(());
                }
                let all = ["fetch", "--no-tags", "--", remote.as_str()];
                match remote_git_output(&all, root).await {
                    Ok(output) if output.status.success() => Ok(()),
                    Ok(output) => Err(redact_credentials(
                        String::from_utf8_lossy(&output.stderr).trim(),
                        "",
                    )),
                    Err(error) => Err(error.to_string()),
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
