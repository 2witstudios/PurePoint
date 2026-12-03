use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};

use crate::error::PuError;
use crate::paths;
use crate::types::{Manifest, WORKTREE_MANIFEST_VERSION};

use super::{lock_manifest, read_manifest_text, write_atomic};

type Object = IndexMap<String, Box<RawValue>>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMigrationReport {
    pub applied: bool,
    pub already_migrated: bool,
    pub backup: Option<PathBuf>,
    pub worktrees: Vec<WorktreeMigrationEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMigrationEntry {
    pub worktree_id: String,
    pub branch: String,
    pub previous_base: Option<String>,
    pub parent_worktree_id: Option<String>,
    pub disposition: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyWorktree {
    branch: String,
    base_branch: Option<String>,
}

pub fn migrate_worktrees(
    project_root: &Path,
    apply: bool,
    overrides: &BTreeMap<String, Option<String>>,
) -> Result<WorktreeMigrationReport, PuError> {
    // Preview only reads the atomic file. Apply shares the lock used by all
    // manifest transactions so the backup reflects the exact replaced bytes.
    let _lock = apply.then(|| lock_manifest(project_root)).transpose()?;
    let original = read_manifest_text(project_root)?;
    let mut document: Object = serde_json::from_str(&original)?;
    let version = field::<u32>(&document, "version")?;
    let mut report = WorktreeMigrationReport {
        applied: false,
        already_migrated: version == WORKTREE_MANIFEST_VERSION,
        backup: None,
        worktrees: Vec::new(),
    };
    if report.already_migrated {
        serde_json::from_str::<Manifest>(&original)?.validate_worktrees()?;
        if !overrides.is_empty() {
            return Err(PuError::InvalidArgument(
                "worktree parent overrides require a version 1 manifest".into(),
            ));
        }
        return Ok(report);
    }
    if version != 1 || document.contains_key("worktreesById") {
        return Err(PuError::InvalidArgument(format!(
            "unsupported worktree migration source (manifest version {version})"
        )));
    }

    let mut entries: IndexMap<String, Object> = field(&document, "worktrees")?;
    let legacy: IndexMap<String, LegacyWorktree> = field(&document, "worktrees")?;
    if let Some(id) = overrides.keys().find(|id| !legacy.contains_key(*id)) {
        return Err(PuError::WorktreeNotFound(id.clone()));
    }
    let remote_refs = remote_refs(project_root);
    let mut by_branch = BTreeMap::<&str, Vec<&str>>::new();
    for (id, entry) in &legacy {
        by_branch.entry(&entry.branch).or_default().push(id);
    }
    for (id, entry) in &legacy {
        let base = entry.base_branch.as_deref();
        let (parent, disposition) = if let Some(parent) = overrides.get(id) {
            (parent.as_deref(), "override")
        } else if let Some(base) = base {
            let inferred = parent_candidates(base, &by_branch, &remote_refs);
            match inferred.as_slice() {
                [parent] if *parent != id => (Some(*parent), "matched_base"),
                [] => (None, "unmatched_base"),
                _ => (None, "ambiguous_base"),
            }
        } else {
            (None, "no_base")
        };
        let fields = entries.get_mut(id).expect("same keys in both legacy views");
        fields.insert("parentWorktreeId".into(), to_raw_value(&parent)?);
        if let Some(parent) = parent {
            let branch = &legacy
                .get(parent)
                .ok_or_else(|| PuError::WorktreeNotFound(parent.into()))?
                .branch;
            fields.insert("baseBranch".into(), to_raw_value(branch)?);
        }
        report.worktrees.push(WorktreeMigrationEntry {
            worktree_id: id.clone(),
            branch: entry.branch.clone(),
            previous_base: entry.base_branch.clone(),
            parent_worktree_id: parent.map(str::to_owned),
            disposition,
        });
    }

    document.shift_remove("worktrees");
    document.insert("version".into(), to_raw_value(&WORKTREE_MANIFEST_VERSION)?);
    document.insert("worktreesById".into(), to_raw_value(&entries)?);
    document.insert("updatedAt".into(), to_raw_value(&chrono::Utc::now())?);
    let migrated = serde_json::to_string_pretty(&document)? + "\n";
    serde_json::from_str::<Manifest>(&migrated)?.validate_worktrees()?;

    if apply {
        let manifest_path = paths::manifest_path(project_root);
        let backup_path = manifest_path.with_extension("v1.json.bak");
        match std::fs::read(&backup_path) {
            Ok(data) if data == original.as_bytes() => {}
            Ok(_) => {
                return Err(PuError::InvalidArgument(format!(
                    "a different backup already exists at {}",
                    backup_path.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                write_atomic(&backup_path, original.as_bytes())?;
            }
            Err(error) => return Err(error.into()),
        }
        write_atomic(&manifest_path, migrated.as_bytes())?;
        report.applied = true;
        report.backup = Some(backup_path);
    }
    Ok(report)
}

fn field<T: serde::de::DeserializeOwned>(document: &Object, name: &str) -> Result<T, PuError> {
    let value = document
        .get(name)
        .ok_or_else(|| PuError::InvalidArgument(format!("manifest is missing {name}")))?;
    Ok(serde_json::from_str(value.get())?)
}

fn parent_candidates<'a>(
    base: &str,
    by_branch: &BTreeMap<&str, Vec<&'a str>>,
    remote_refs: &HashSet<String>,
) -> Vec<&'a str> {
    let local = base.strip_prefix("refs/heads/").unwrap_or(base);
    let remote = base.strip_prefix("refs/remotes/").unwrap_or(base);
    let mut candidates = by_branch.get(local).cloned().unwrap_or_default();
    if remote_refs.contains(remote)
        && let Some((_, branch)) = remote.split_once('/')
        && let Some(matches) = by_branch.get(branch)
    {
        candidates.extend(matches);
    }
    candidates.sort_unstable();
    candidates.dedup();
    candidates
}

fn remote_refs(project_root: &Path) -> HashSet<String> {
    Command::new("git")
        .args(["for-each-ref", "--format=%(refname)", "refs/remotes"])
        .current_dir(project_root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.strip_prefix("refs/remotes/").map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn legacy_worktree(id: &str, branch: &str, base: &str) -> serde_json::Value {
        json!({
            "id": id, "name": id, "path": format!("/test/{id}"),
            "branch": branch, "baseBranch": base, "status": "active",
            "agents": {}, "createdAt": "2026-01-01T00:00:00Z",
        })
    }

    fn write_legacy(root: &Path, worktrees: serde_json::Value) -> String {
        let original = serde_json::to_string_pretty(&json!({
            "version": 1, "projectRoot": root, "worktrees": worktrees, "agents": {},
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        std::fs::create_dir_all(paths::pu_dir(root)).unwrap();
        std::fs::write(paths::manifest_path(root), &original).unwrap();
        original
    }

    #[test]
    fn given_old_manifest_should_preview_and_migrate_once_without_guessing_from_names() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let mut child =
            legacy_worktree("wt-child", "pu/name-unrelated", "refs/heads/pu/integration");
        child["agents"]["ag-child"] = json!({
            "id": "ag-child", "name": "Child", "agentType": "claude",
            "status": "waiting", "startedAt": "2026-01-01T00:00:00Z",
        });
        let original = write_legacy(
            path,
            json!({
                "wt-child": child,
                "wt-parent": legacy_worktree("wt-parent", "pu/integration", "main"),
                "wt-alike": legacy_worktree("wt-alike", "pu/integration-other", "origin/remote-only"),
            }),
        );
        assert!(
            super::super::read_manifest(path)
                .unwrap_err()
                .to_string()
                .contains("migrate-worktrees")
        );

        let preview = migrate_worktrees(path, false, &BTreeMap::new()).unwrap();
        assert_eq!(preview.worktrees.len(), 3);
        assert!(!preview.applied);
        assert_eq!(read_manifest_text(path).unwrap(), original);

        let applied = migrate_worktrees(path, true, &BTreeMap::new()).unwrap();
        assert_eq!(
            std::fs::read_to_string(applied.backup.unwrap()).unwrap(),
            original
        );
        let updated = super::super::read_manifest(path).unwrap();
        let child = &updated.worktrees["wt-child"];
        assert_eq!(child.parent_worktree_id.as_deref(), Some("wt-parent"));
        assert_eq!(child.base_branch.as_deref(), Some("pu/integration"));
        assert_eq!(child.agents["ag-child"].id, "ag-child");
        assert_eq!(child.path, "/test/wt-child");
        let unmatched = &updated.worktrees["wt-alike"];
        assert_eq!(unmatched.parent_worktree_id, None);
        assert_eq!(unmatched.base_branch.as_deref(), Some("origin/remote-only"));
        assert!(
            migrate_worktrees(path, true, &BTreeMap::new())
                .unwrap()
                .already_migrated
        );

        #[derive(Deserialize)]
        struct OldReader {
            worktrees: IndexMap<String, LegacyWorktree>,
        }
        assert_eq!(
            serde_json::from_str::<OldReader>(&original)
                .unwrap()
                .worktrees
                .len(),
            3
        );
        assert!(serde_json::from_str::<OldReader>(&read_manifest_text(path).unwrap()).is_err());
    }

    #[test]
    fn given_inferred_cycle_should_require_explicit_correction_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let original = write_legacy(
            path,
            json!({
                "wt-a": legacy_worktree("wt-a", "pu/a", "pu/b"),
                "wt-b": legacy_worktree("wt-b", "pu/b", "pu/a"),
            }),
        );
        let error = migrate_worktrees(path, true, &BTreeMap::new())
            .err()
            .unwrap();
        assert!(error.to_string().contains("cycle"));
        assert_eq!(read_manifest_text(path).unwrap(), original);
        migrate_worktrees(path, true, &BTreeMap::from([("wt-b".into(), None)])).unwrap();
        let updated = super::super::read_manifest(path).unwrap();
        assert_eq!(
            updated.worktrees["wt-a"].parent_worktree_id.as_deref(),
            Some("wt-b")
        );
        assert_eq!(updated.worktrees["wt-b"].parent_worktree_id, None);
    }
}
