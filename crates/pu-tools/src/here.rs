//! Where a caller stands on this machine, and which project that is.

use std::path::{Path, PathBuf};

use pu_core::canon::canonicalize;
use pu_core::manifest;
use pu_core::worktree_layout::same_dir;

use crate::Error;
use crate::project_root::resolve_root;

/// The place a caller works from. Paths are this machine's.
#[derive(Debug, Clone)]
pub struct Here {
    /// The project it named.
    pub named: Option<String>,
    /// The project its session belongs to (`PU_PROJECT_ROOT`).
    pub session: Option<String>,
    pub cwd: PathBuf,
}

impl Here {
    fn given(&self) -> Option<&String> {
        self.named
            .as_ref()
            .or(self.session.as_ref().filter(|root| !root.is_empty()))
    }

    /// Whether only the folder says which project this is.
    pub fn is_only_a_folder(&self) -> bool {
        self.given().is_none()
    }

    /// The project named, then the session's, then the one whose worktree
    /// home holds the folder (its marker names it), then the folder itself.
    pub fn root(&self) -> String {
        if let Some(root) = self.given() {
            return root.clone();
        }
        pu_core::worktree_layout::project_for_worktree(&self.cwd)
            .unwrap_or_else(|| self.cwd.clone())
            .to_string_lossy()
            .into_owned()
    }

    /// The project's main checkout. A folder in no managed session is asked
    /// of Git, which finds it from a subdirectory or a linked worktree.
    pub fn project(&self) -> Result<String, Error> {
        let root = self.root();
        if !self.is_only_a_folder() {
            return Ok(root);
        }
        match resolve_root(None, None, Path::new(&root)) {
            Ok(root) => Ok(root),
            Err(error @ Error::WorkspaceManifest(_)) => Err(error),
            Err(_) => Ok(root),
        }
    }
}

/// `program`, to run in a project, with no Git variables from the caller.
pub fn project_command(program: &str, directory: &Path) -> std::process::Command {
    let mut command = pu_core::process::command(program);
    command
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_NAMESPACE")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS");
    command
}

/// What a spawn on another machine starts from, when `cwd` is in a worktree
/// of the project, whoever made it: that worktree's branch (its commit, with
/// none checked out), and whether it has changes no commit holds.
pub fn worktree_start(project_root: &str, cwd: &Path) -> Result<Option<(String, bool)>, Error> {
    let git_in = |dir: &Path, args: &[&str]| -> Result<Option<String>, Error> {
        let output = project_command("git", dir).args(args).output()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok((output.status.success() && !text.is_empty()).then_some(text))
    };
    let git = |args: &[&str]| git_in(cwd, args);
    let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let (Some(own), Some(shared), Some(projects)) = (
        git(&["rev-parse", "--absolute-git-dir"])?,
        git(&common)?,
        git_in(Path::new(project_root), &common)?,
    ) else {
        return Ok(None);
    };
    // The main checkout, or another repository.
    if same_dir(&own, Path::new(&shared)) || !same_dir(&shared, Path::new(&projects)) {
        return Ok(None);
    }
    let start = match git(&["symbolic-ref", "--quiet", "--short", "HEAD"])? {
        Some(branch) => branch,
        None => git(&["rev-parse", "HEAD"])?
            .ok_or_else(|| Error::Other("this worktree has no commit to start from".into()))?,
    };
    let uncommitted = git(&["status", "--porcelain"])?.is_some();
    Ok(Some((start, uncommitted)))
}

/// The managed worktree of the project that holds `cwd`.
pub fn worktree_at(project_root: &Path, cwd: &Path) -> Result<Option<String>, Error> {
    let layout = pu_core::worktree_layout::WorktreeLayout::for_project(project_root)?;
    let cwd = canonicalize(cwd)?;
    let Some(worktree) = layout.worktree_dir_of(&cwd) else {
        return Ok(None);
    };
    let top = project_command("git", &cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !top.status.success() {
        return Ok(None);
    }
    let checkout = canonicalize(String::from_utf8_lossy(&top.stdout).trim_end())?;
    let workspace =
        manifest::read_manifest(project_root).map_err(|error| Error::Other(error.to_string()))?;
    for (id, entry) in &workspace.worktrees {
        let named = worktree.file_name().is_some_and(|name| name == id.as_str());
        if named && same_dir(&worktree, &checkout) && same_dir(&entry.path, &checkout) {
            return Ok(Some(id.clone()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::paths;
    use pu_core::types::{Manifest, WorktreeEntry, WorktreeStatus};

    /// MESH-RUN.4: another machine starts from the worktree the command is
    /// run in, also one PurePoint didn't make.
    #[test]
    fn given_any_worktree_of_the_project_should_start_from_its_branch() {
        let temp = tempfile::tempdir().unwrap();
        let (root, other) = (temp.path().join("app"), temp.path().join("other"));
        let linked = temp.path().join("linked");
        for repository in [&root, &other] {
            std::fs::create_dir(repository).unwrap();
            git(repository, &["init", "-q", "-b", "main"]);
            git(repository, &["commit", "-q", "--allow-empty", "-m", "one"]);
        }
        let path = linked.to_string_lossy().into_owned();
        git(&root, &["worktree", "add", "-q", "-b", "feature", &path]);
        let start = |cwd: &Path| worktree_start(&root.to_string_lossy(), cwd).unwrap();

        assert_eq!(start(&linked), Some(("feature".into(), false)));
        std::fs::write(linked.join("draft"), "x").unwrap();
        assert_eq!(start(&linked), Some(("feature".into(), true)));
        git(&linked, &["checkout", "-q", "--detach"]);
        assert_eq!(start(&linked).unwrap().0.len(), 40);
        assert_eq!(start(&root), None, "the main checkout");
        assert_eq!(start(&other), None, "another repository");
        assert_eq!(start(temp.path()), None, "no repository");
    }

    fn git(path: &Path, args: &[&str]) {
        let output = pu_core::git_env::git()
            .args([
                "-c",
                "user.name=PurePoint",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=.unused-hooks-path",
                "-c",
                "core.longpaths=true",
            ])
            .args(args)
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn given_a_checkout_subdirectory_should_resolve_the_registered_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let base = canonicalize(temp.path()).unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        git(&root, &["commit", "--allow-empty", "-m", "initial"]);
        // Keep the worktree in the temp folder, not the user's ~/.pu.
        std::fs::create_dir_all(paths::pu_dir(&root)).unwrap();
        let trees = base.join("trees");
        std::fs::write(
            paths::config_path(&root),
            format!("worktrees:\n  dir: {:?}\n", trees.to_string_lossy()),
        )
        .unwrap();
        let checkout = pu_core::worktree_layout::new_worktree_path(&root, "wt-demo").unwrap();
        git(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                "pu/demo",
                checkout.to_str().unwrap(),
            ],
        );
        let nested = checkout.join("subproject");
        std::fs::create_dir(&nested).unwrap();
        let checkout_path = checkout.to_string_lossy().into_owned();
        let mut state = Manifest::new(root.to_string_lossy().into_owned());
        state.worktrees.insert(
            "wt-demo".into(),
            WorktreeEntry {
                id: "wt-demo".into(),
                name: "demo".into(),
                path: checkout_path,
                branch: "pu/demo".into(),
                base_branch: None,
                parent_worktree_id: None,
                status: WorktreeStatus::Active,
                agents: Default::default(),
                created_at: chrono::Utc::now(),
                merged_at: None,
                error: None,
            },
        );
        manifest::write_manifest(&root, &state).unwrap();
        assert_eq!(
            worktree_at(&root, &nested).unwrap().as_deref(),
            Some("wt-demo")
        );
        assert_eq!(worktree_at(&root, &root).unwrap(), None);

        let current = pu_core::paths::manifest_path(&root);
        let legacy = pu_core::paths::legacy_manifest_path(&root);
        std::fs::rename(&current, &legacy).unwrap();
        assert!(matches!(
            resolve_root(None, None, &nested),
            Err(Error::WorkspaceManifest(
                pu_core::error::PuError::ManifestMigrationRequired
            ))
        ));
        std::fs::rename(&legacy, &current).unwrap();

        git(&nested, &["init", "--quiet"]);
        assert_eq!(worktree_at(&root, &nested).unwrap(), None);
    }
}
