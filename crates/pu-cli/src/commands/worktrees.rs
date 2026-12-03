use std::collections::BTreeMap;
use std::path::Path;

use pu_core::canon::{canonicalize, same_path};
use pu_core::manifest;
use pu_core::protocol::{InventoryKind, Request, Response};

use crate::{client, commands, error::CliError, output};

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
    Ok(commands::channel::resolve_root(None, None, Path::new(&route)).unwrap_or(route))
}

pub(super) fn current_worktree(project_root: &str) -> Result<Option<String>, CliError> {
    let cwd = std::env::current_dir()?;
    worktree_at(Path::new(project_root), &cwd)
}

fn worktree_at(project_root: &Path, cwd: &Path) -> Result<Option<String>, CliError> {
    let Ok(managed) = canonicalize(pu_core::paths::pu_dir(project_root).join("worktrees")) else {
        return Ok(None);
    };
    let cwd = canonicalize(cwd)?;
    if !cwd.starts_with(&managed) || cwd == managed {
        return Ok(None);
    }
    let top = pu_core::process::command("git")
        .current_dir(cwd)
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

pub async fn base(socket: &Path, worktree: Option<String>, json: bool) -> Result<(), CliError> {
    let project_root = tokio::task::spawn_blocking(project)
        .await
        .map_err(std::io::Error::other)??;
    let worktree_id = match worktree {
        Some(id) => id,
        None if crate::machine_target::is_remote() => {
            return Err(CliError::Other(
                "pass --worktree ID to query a worktree on another machine".into(),
            ));
        }
        None => {
            let root = project_root.clone();
            tokio::task::spawn_blocking(move || current_worktree(&root))
                .await
                .map_err(std::io::Error::other)??
                .ok_or_else(|| {
                    CliError::Other("run inside a managed worktree or pass --worktree ID".into())
                })?
        }
    };
    let request = Request::Inventory {
        project_root: Some(project_root),
        kind: InventoryKind::Worktrees,
        state: None,
    };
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
    let base = entry.base_branch.ok_or_else(|| {
        CliError::Other(format!("worktree {worktree_id} has no recorded Git base"))
    })?;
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
}
