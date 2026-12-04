use std::collections::BTreeMap;
use std::path::Path;

use pu_core::canon::{canonicalize, same_path};
use pu_core::manifest;
use pu_core::protocol::{InventoryKind, Request, Response};

use crate::{client, commands, daemon_ctrl, error::CliError, output};

pub(super) fn project() -> Result<String, CliError> {
    let route = commands::project_root_string()?;
    if crate::machine_target::is_remote()
        || commands::explicit_project().is_some()
        || std::env::var_os("PU_PROJECT_ROOT").is_some_and(|value| !value.is_empty())
    {
        return Ok(route);
    }
    // Local terminals have no managed-agent environment. Ask Git to find
    // the primary checkout from a subdirectory or a linked worktree.
    match commands::channel::resolve_root(None, None, Path::new(&route)) {
        Ok(root) => Ok(root),
        Err(error @ CliError::WorkspaceManifest(_)) => Err(error),
        Err(_) => Ok(route),
    }
}

pub(super) fn current_worktree(project_root: &str) -> Result<Option<String>, CliError> {
    let cwd = std::env::current_dir()?;
    worktree_at(Path::new(project_root), &cwd)
}

fn checked_out_branch(cwd: &Path) -> Result<String, CliError> {
    let head = commands::project_command("git", cwd)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .output()?;
    if !head.status.success() {
        return Err(CliError::Other(
            "the worktree has no checked-out branch; restore the recorded branch before opening a PR".into(),
        ));
    }
    Ok(String::from_utf8_lossy(&head.stdout).trim_end().to_owned())
}

fn worktree_at(project_root: &Path, cwd: &Path) -> Result<Option<String>, CliError> {
    let Ok(managed) = canonicalize(pu_core::paths::pu_dir(project_root).join("worktrees")) else {
        return Ok(None);
    };
    let cwd = canonicalize(cwd)?;
    if !cwd.starts_with(&managed) || cwd == managed {
        return Ok(None);
    }
    let top = commands::project_command("git", &cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !top.status.success() {
        return Ok(None);
    }
    let checkout = canonicalize(String::from_utf8_lossy(&top.stdout).trim_end())?;
    let workspace = manifest::read_manifest(project_root)
        .map_err(|error| CliError::Other(error.to_string()))?;
    for (id, entry) in &workspace.worktrees {
        if same_path(managed.join(id), &checkout) && same_path(&entry.path, &checkout) {
            return Ok(Some(id.clone()));
        }
    }
    Ok(None)
}

pub async fn base(
    socket: &Path,
    worktree: Option<String>,
    verify_pr: Option<u64>,
    json: bool,
) -> Result<(), CliError> {
    if verify_pr.is_some() && crate::machine_target::is_remote() {
        return Err(CliError::Other(
            "run --verify-pr on the host that owns the checkout".into(),
        ));
    }
    let project_root = tokio::task::spawn_blocking(project)
        .await
        .map_err(std::io::Error::other)??;
    let (worktree_id, checked_out_ref) = match worktree {
        Some(id) => (id, None),
        None if crate::machine_target::is_remote() => {
            return Err(CliError::Other(
                "pass --worktree ID to query a worktree on another machine".into(),
            ));
        }
        None => {
            let root = project_root.clone();
            tokio::task::spawn_blocking(move || {
                let cwd = std::env::current_dir()?;
                let id = worktree_at(Path::new(&root), &cwd)?.ok_or_else(|| {
                    CliError::Other("run inside a managed worktree or pass --worktree ID".into())
                })?;
                Ok::<_, CliError>((id, Some(checked_out_branch(&cwd)?)))
            })
            .await
            .map_err(std::io::Error::other)??
        }
    };
    let request = Request::Inventory {
        project_root: Some(project_root.clone()),
        kind: InventoryKind::Worktrees,
        state: None,
    };
    daemon_ctrl::ensure_daemon(socket).await?;
    let response = output::check_response(client::send_request(socket, &request).await?, json)?;
    let Response::Inventory(report) = response else {
        return Err(CliError::Other(
            "daemon returned no worktree inventory".into(),
        ));
    };
    if !report.complete {
        return Err(CliError::Other(
            "daemon returned an incomplete worktree inventory".into(),
        ));
    }
    let entry = report
        .worktrees
        .into_iter()
        .find(|entry| entry.id == worktree_id)
        .ok_or_else(|| CliError::Other(format!("worktree {worktree_id} not found")))?;
    if let Some(branch) = checked_out_ref
        && branch != format!("refs/heads/{}", entry.branch)
    {
        return Err(CliError::Other(format!(
            "worktree {worktree_id} is checked out at {branch}; expected {}",
            entry.branch
        )));
    }
    let base = entry.base_branch.ok_or_else(|| {
        CliError::Other(format!("worktree {worktree_id} has no recorded Git base"))
    })?;
    if let Some(number) = verify_pr {
        if entry.parent_worktree_id.is_none() {
            return Err(CliError::Other(
                "--verify-pr requires a child worktree with a recorded parent".into(),
            ));
        }
        let pr = read_pr_branches(Path::new(&project_root), number).await?;
        verify_pr_branches(&pr, number, &entry.branch, &base)?;
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "worktree_id": entry.id,
                "branch": entry.branch,
                "base_branch": base,
                "parent_worktree_id": entry.parent_worktree_id,
            })
        );
    } else {
        println!("{base}");
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrBranches {
    base_ref_name: String,
    head_ref_name: String,
    is_cross_repository: bool,
}

async fn read_pr_branches(project: &Path, number: u64) -> Result<PrBranches, CliError> {
    let mut command = tokio::process::Command::from(commands::project_command("gh", project));
    let output = command
        .args([
            "pr",
            "view",
            &number.to_string(),
            "--json",
            "baseRefName,headRefName,isCrossRepository",
        ])
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let timeout = std::time::Duration::from_secs(30);
    let output = tokio::time::timeout(timeout, output)
        .await
        .map_err(|_| CliError::RequestTimeout(timeout.as_secs()))??;
    if !output.status.success() {
        return Err(CliError::Other(format!(
            "could not verify PR #{number}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn verify_pr_branches(
    pr: &PrBranches,
    number: u64,
    branch: &str,
    base: &str,
) -> Result<(), CliError> {
    let base = base.strip_prefix("refs/heads/").unwrap_or(base);
    if pr.is_cross_repository || pr.head_ref_name != branch || pr.base_ref_name != base {
        let suffix = if pr.is_cross_repository {
            " in a different repository"
        } else {
            ""
        };
        return Err(CliError::Other(format!(
            "PR #{number} has head {} and base {}{suffix}. Expected head {branch} and base {base} in this repository",
            pr.head_ref_name, pr.base_ref_name
        )));
    }
    Ok(())
}

pub fn migrate(apply: bool, parent: Vec<String>, json: bool) -> Result<(), CliError> {
    let overrides = migration_overrides(parent)?;
    // Unlike normal operations, locating a v1 checkout must not deserialize
    // its manifest as v2.
    let report = manifest::migrate_worktrees(
        Path::new(&commands::project_root_string()?),
        apply,
        &overrides,
    )
    .map_err(|error| CliError::Other(error.to_string()))?;
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&report)?);
    }
    Ok(())
}

fn migration_overrides(parent: Vec<String>) -> Result<BTreeMap<String, Option<String>>, CliError> {
    let mut overrides = BTreeMap::new();
    for entry in parent {
        let (child, parent) = entry
            .split_once('=')
            .filter(|(child, parent)| {
                !child.is_empty() && !parent.is_empty() && !parent.contains('=')
            })
            .ok_or_else(|| {
                CliError::Other(format!("invalid --parent {entry:?}, use CHILD=PARENT"))
            })?;
        let parent = (parent != "root").then(|| parent.to_owned());
        if overrides.insert(child.to_owned(), parent).is_some() {
            return Err(CliError::Other(format!(
                "duplicate --parent override for {child}"
            )));
        }
    }
    Ok(overrides)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::{Manifest, WorktreeEntry, WorktreeStatus};

    fn git(path: &Path, args: &[&str]) {
        let output = pu_core::process::command("git")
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
        let root = canonicalize(temp.path()).unwrap();
        git(&root, &["init", "--quiet"]);
        git(&root, &["commit", "--allow-empty", "-m", "initial"]);
        let checkout = pu_core::paths::worktree_path(&root, "wt-demo");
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
            commands::channel::resolve_root(None, None, &nested),
            Err(CliError::WorkspaceManifest(
                pu_core::error::PuError::ManifestMigrationRequired
            ))
        ));
        std::fs::rename(&legacy, &current).unwrap();

        git(&nested, &["init", "--quiet"]);
        assert_eq!(worktree_at(&root, &nested).unwrap(), None);
    }

    #[test]
    fn given_migration_choices_should_distinguish_top_level_from_parent_id() {
        let overrides = migration_overrides(vec!["wt-1=root".into(), "wt-2=wt-1".into()]).unwrap();
        assert_eq!(overrides["wt-1"], None);
        assert_eq!(overrides["wt-2"].as_deref(), Some("wt-1"));
        assert!(migration_overrides(vec!["wt-1=root".into(), "wt-1=wt-2".into()]).is_err());
    }

    #[test]
    fn given_a_child_pr_should_verify_its_expected_head_base_and_repository() {
        let pr = |head: &str, base: &str, is_cross_repository| PrBranches {
            head_ref_name: head.into(),
            base_ref_name: base.into(),
            is_cross_repository,
        };
        assert!(
            verify_pr_branches(
                &pr("pu/slice", "pu/feature", false),
                42,
                "pu/slice",
                "refs/heads/pu/feature"
            )
            .is_ok()
        );
        for wrong in [
            pr("pu/slice", "main", false),
            pr("pu/other", "pu/feature", false),
            pr("pu/slice", "pu/feature", true),
        ] {
            let error = verify_pr_branches(&wrong, 42, "pu/slice", "pu/feature").unwrap_err();
            assert!(error.to_string().contains("PR #42"), "{error}");
            assert!(
                error
                    .to_string()
                    .contains("Expected head pu/slice and base pu/feature"),
                "{error}"
            );
        }
    }
}
