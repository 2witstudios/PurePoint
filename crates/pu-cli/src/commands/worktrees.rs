use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pu_core::canon::{canonicalize, same_path};
use pu_core::error::PuError;
use pu_core::protocol::{InventoryKind, Request, Response};
use pu_core::worktree_layout::same_dir;
use pu_core::{manifest, paths};

use crate::{client, commands, daemon_ctrl, error::CliError, output};

pub(super) fn project() -> Result<String, CliError> {
    project_from(commands::project_root_string()?)
}

/// [`project`] here, even when the command is routed to a mesh machine.
pub(super) fn local_project() -> Result<String, CliError> {
    project_from(commands::local_project_root_string()?)
}

fn project_from(route: String) -> Result<String, CliError> {
    if commands::explicit_project().is_some()
        || std::env::var_os("PU_PROJECT_ROOT").is_some_and(|value| !value.is_empty())
    {
        return Ok(route);
    }
    // Local terminals have no managed-agent environment. Ask Git to find
    // the primary checkout from a subdirectory or a linked worktree.
    match commands::project_root::resolve_root(None, None, Path::new(&route)) {
        Ok(root) => Ok(root),
        Err(error @ CliError::WorkspaceManifest(_)) => Err(error),
        Err(_) => Ok(route),
    }
}

pub(super) fn current_worktree(project_root: &str) -> Result<Option<String>, CliError> {
    let cwd = std::env::current_dir()?;
    worktree_at(Path::new(project_root), &cwd)
}

/// What a spawn on another machine starts from, when `cwd` is in a worktree
/// of the project, whoever made it: that worktree's branch (its commit, with
/// none checked out), and whether it has changes no commit holds.
pub(super) fn worktree_start(
    project_root: &str,
    cwd: &Path,
) -> Result<Option<(String, bool)>, CliError> {
    let git_in = |dir: &Path, args: &[&str]| -> Result<Option<String>, CliError> {
        let output = commands::project_command("git", dir).args(args).output()?;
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
            .ok_or_else(|| CliError::Other("this worktree has no commit to start from".into()))?,
    };
    let uncommitted = git(&["status", "--porcelain"])?.is_some();
    Ok(Some((start, uncommitted)))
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
    let layout = pu_core::worktree_layout::WorktreeLayout::for_project(project_root)?;
    let cwd = canonicalize(cwd)?;
    let Some(worktree) = layout.worktree_dir_of(&cwd) else {
        return Ok(None);
    };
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
        let named = worktree.file_name().is_some_and(|name| name == id.as_str());
        if named && same_dir(&worktree, &checkout) && same_dir(&entry.path, &checkout) {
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
    if verify_pr.is_some() && crate::address::is_remote() {
        return Err(CliError::Other(
            "run --verify-pr on the host that owns the checkout".into(),
        ));
    }
    let project_root = tokio::task::spawn_blocking(project)
        .await
        .map_err(std::io::Error::other)??;
    let (worktree_id, checked_out_ref) = match worktree {
        Some(id) => (id, None),
        None if crate::address::is_remote() => {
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

pub fn migrate(all: bool, apply: bool, parent: Vec<String>, json: bool) -> Result<(), CliError> {
    if all {
        return migrate_registered_projects(apply, json);
    }

    let overrides = migration_overrides(parent)?;
    // Locating a v1 checkout must not deserialize its manifest as v2.
    let report = manifest::migrate_worktrees(
        Path::new(&commands::project_root_string()?),
        apply,
        &overrides,
    )
    .map_err(CliError::WorkspaceManifest)?;
    print_migration_report(&report, json)?;
    if report.applied {
        migration_applied();
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum MigrationRegistry {
    Current {
        registered: Vec<PathBuf>,
        #[serde(default)]
        removed: Vec<PathBuf>,
        #[serde(default)]
        legacy_pending: Vec<PathBuf>,
    },
    Legacy(Vec<PathBuf>),
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectMigration {
    project_root: PathBuf,
    #[serde(flatten)]
    outcome: MigrationOutcome,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum MigrationOutcome {
    Report(manifest::WorktreeMigrationReport),
    Failed { error: String },
}

fn migrate_registered_projects(apply: bool, json: bool) -> Result<(), CliError> {
    let registry = paths::project_registry_path(&paths::daemon_socket_path()?);
    let (registered, excluded) = match std::fs::read(&registry) {
        Ok(bytes) => match serde_json::from_slice(&bytes)? {
            MigrationRegistry::Current {
                registered,
                mut removed,
                legacy_pending,
            } => {
                removed.extend(legacy_pending);
                (registered, removed)
            }
            MigrationRegistry::Legacy(registered) => (registered, Vec::new()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let home = canonicalize(paths::home_dir()?)?;
    let home_state = paths::machine_home_state_path(&registry);
    let home_state = canonicalize(&home_state).unwrap_or(home_state);
    let excluded: Vec<_> = excluded
        .into_iter()
        .map(|root| canonicalize(&root).unwrap_or(root))
        .collect();
    let mut seen = Vec::<PathBuf>::new();
    let mut results = Vec::new();
    let mut applied = false;
    let mut failed = false;
    for registered_root in registered {
        if !registered_root.is_absolute() {
            continue;
        }
        let root = canonicalize(&registered_root);
        let project_root = root.as_ref().unwrap_or(&registered_root).clone();
        if project_root.parent().is_none()
            || home.starts_with(&project_root)
            || project_root.starts_with(&home_state)
            || excluded.iter().any(|root| same_path(root, &project_root))
            || seen.iter().any(|root| same_path(root, &project_root))
        {
            continue;
        }
        seen.push(project_root.clone());
        let outcome = match root
            .map_err(PuError::from)
            .and_then(|root| manifest::migrate_worktrees(&root, apply, &BTreeMap::new()))
        {
            Ok(report) => {
                applied |= report.applied;
                MigrationOutcome::Report(report)
            }
            Err(PuError::NotInitialized) => continue,
            Err(error) => {
                failed = true;
                MigrationOutcome::Failed {
                    error: error.to_string(),
                }
            }
        };
        results.push(ProjectMigration {
            project_root,
            outcome,
        });
    }
    print_migration_report(&results, json)?;
    if applied {
        migration_applied();
    }
    if failed {
        return Err(CliError::Other(
            "worktree migration failed for one or more projects".into(),
        ));
    }
    Ok(())
}

fn print_migration_report(report: &impl serde::Serialize, json: bool) -> Result<(), CliError> {
    if json {
        println!("{}", serde_json::to_string(report)?);
    } else {
        println!("{}", serde_json::to_string_pretty(report)?);
    }
    Ok(())
}

fn migration_applied() {
    eprintln!(
        "Migration applied. Refresh affected projects in PurePoint. If saved agent sessions or held messages need startup recovery, relaunch PurePoint and its daemon once after finishing all migrations."
    );
}

/// `pu migrate-worktrees --machine <machine>`: the same migration of one of
/// that machine's projects (`--project`), run by its daemon. The daemon
/// says whether its startup recovery skipped any of the project's agents.
pub async fn migrate_on_daemon(socket: &Path, apply: bool, json: bool) -> Result<(), CliError> {
    let project_root = commands::project_root_string()?;
    daemon_ctrl::ensure_daemon(socket).await?;
    let response = client::send_request(
        socket,
        &Request::MigrateWorktrees {
            project_root,
            apply,
        },
    )
    .await?;
    let Response::WorktreeMigration {
        report,
        recovery_needed,
        ..
    } = output::check_response(response, json)?
    else {
        return Err(CliError::Other(
            "unexpected response to migrate_worktrees".into(),
        ));
    };
    print_migration_report(&report, json)?;
    if report.applied {
        eprintln!(
            "{}",
            if recovery_needed {
                "Migration applied. Some of the project's agents were waiting for startup recovery: relaunch PurePoint and its daemon on that machine once to recover them."
            } else {
                "Migration applied. Refresh the project in PurePoint."
            }
        );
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
            commands::project_root::resolve_root(None, None, &nested),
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
