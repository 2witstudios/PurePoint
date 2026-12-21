use crate::error::CliError;
use std::path::{Path, PathBuf};

// Explicit and environment paths identify the project directly. Git discovery
// follows common metadata, so linked worktrees and root subdirectories agree.
pub(crate) fn resolve_root(
    explicit: Option<&str>,
    env_root: Option<&str>,
    cwd: &Path,
) -> Result<String, CliError> {
    if let Some(root) = explicit.or(env_root.filter(|r| !r.is_empty())) {
        return Ok(pu_core::canon::canonicalize(root)?
            .to_string_lossy()
            .into_owned());
    }
    let git = super::project_command("git", cwd)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()?;
    if !git.status.success() {
        return Err(CliError::Other(
            "cannot resolve project; use --project-root or PU_PROJECT_ROOT".into(),
        ));
    }
    let common = PathBuf::from(String::from_utf8_lossy(&git.stdout).trim());
    // The primary checkout can use a separate metadata directory. Its own
    // gitdir equals common-dir, so show-toplevel is safe for that checkout.
    let own = super::project_command("git", cwd)
        .args(["rev-parse", "--absolute-git-dir"])
        .output()?;
    if own.status.success() && Path::new(String::from_utf8_lossy(&own.stdout).trim()) == common {
        let top = super::project_command("git", cwd)
            .args(["rev-parse", "--show-toplevel"])
            .output()?;
        if top.status.success() {
            return Ok(pu_core::canon::canonicalize(Path::new(
                String::from_utf8_lossy(&top.stdout).trim(),
            ))?
            .to_string_lossy()
            .into_owned());
        }
    }
    // Separate git dirs have no predictable parent: ask Git for the primary
    // worktree instead of treating the metadata directory as the project.
    let list = super::project_command("git", cwd)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()?;
    if list.status.success()
        && let Some(root) = list
            .stdout
            .split(|b| *b == 0)
            .find_map(|field| field.strip_prefix(b"worktree "))
    {
        let candidate =
            pu_core::canon::canonicalize(Path::new(&String::from_utf8_lossy(root).into_owned()))?;
        let manifest = pu_core::manifest::read_manifest(&candidate).map_err(|error| match error {
            error @ (pu_core::error::PuError::ManifestMigrationRequired
            | pu_core::error::PuError::ManifestLegacyConflict) => CliError::WorkspaceManifest(error),
            error => CliError::Other(format!(
                "Git cannot identify an initialized primary project ({error}); use --project-root or PU_PROJECT_ROOT"
            )),
        })?;
        if pu_core::canon::canonicalize(&manifest.project_root)? != candidate {
            return Err(CliError::Other("Git primary checkout does not match its project manifest; use --project-root or PU_PROJECT_ROOT".into()));
        }
        return Ok(candidate.to_string_lossy().into_owned());
    }
    Err(CliError::Other(
        "cannot resolve primary Git worktree; use --project-root".into(),
    ))
}

#[cfg(test)]
mod tests;
