use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};

use crate::error::PuError;
use crate::paths;
use crate::trigger_migration::convert_switched_off;
use crate::types::{Manifest, WORKTREE_MANIFEST_VERSION};

use super::{lock_manifest, read_manifest, write_atomic};

type Object = IndexMap<String, Box<RawValue>>;
const LEGACY_GUARD_TARGET: &str = ".manifest-v1-disabled";

/// What `pu migrate-worktrees` and the daemon's `MigrateWorktrees` report.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMigrationReport {
    pub applied: bool,
    pub already_migrated: bool,
    /// Where the v1 manifest is kept: where it will go on a preview, where
    /// it went once applied. None when the project was already migrated.
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub backup: Option<PathBuf>,
    pub worktrees: Vec<WorktreeMigrationEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMigrationEntry {
    pub worktree_id: String,
    pub branch: String,
    pub previous_base: Option<String>,
    pub parent_worktree_id: Option<String>,
    pub disposition: String,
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
    if !paths::pu_dir(project_root).try_exists()? {
        return Err(PuError::NotInitialized);
    }
    // Preview only reads the atomic file. Apply shares the lock used by all
    // manifest transactions so the backup reflects the exact replaced bytes.
    let _lock = apply.then(|| lock_manifest(project_root)).transpose()?;
    let current = paths::manifest_path(project_root);
    let legacy_path = paths::legacy_manifest_path(project_root);
    let backup_path = paths::manifest_backup_path(project_root);
    let legacy_exists = legacy_path.try_exists()?;
    let mut report = WorktreeMigrationReport {
        applied: false,
        already_migrated: current.try_exists()?,
        backup: None,
        worktrees: Vec::new(),
    };
    if report.already_migrated {
        read_manifest(project_root)?;
        if !overrides.is_empty() {
            return Err(PuError::InvalidArgument(
                "worktree parent overrides require a version 1 manifest".into(),
            ));
        }
        if apply {
            install_legacy_guard(&legacy_path)?;
        }
        return Ok(report);
    }
    let source = if legacy_exists {
        &legacy_path
    } else {
        &backup_path
    };
    let original = std::fs::read_to_string(source).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            PuError::NotInitialized
        } else {
            PuError::Io(error)
        }
    })?;
    let mut document: Object = serde_json::from_str(&original)?;
    let version = field::<u32>(&document, "version")?;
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
    let refs = repository_refs(project_root);
    let mut by_branch = BTreeMap::<&str, Vec<&str>>::new();
    for (id, entry) in &legacy {
        by_branch.entry(&entry.branch).or_default().push(id);
    }
    for (id, entry) in &legacy {
        let base = entry.base_branch.as_deref();
        let (parent, disposition) = if let Some(parent) = overrides.get(id) {
            (parent.as_deref(), "override")
        } else if let Some(base) = base {
            match recorded_branch(base, &refs) {
                Err(()) => (None, "ambiguous_base"),
                Ok(branch) => match branch
                    .and_then(|name| by_branch.get(name))
                    .map_or(&[][..], Vec::as_slice)
                {
                    [parent] if *parent != id => (Some(*parent), "matched_base"),
                    [] => (None, "unmatched_base"),
                    _ => (None, "ambiguous_base"),
                },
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
        switch_triggers_off(project_root, fields)?;
        report.worktrees.push(WorktreeMigrationEntry {
            worktree_id: id.clone(),
            branch: entry.branch.clone(),
            previous_base: entry.base_branch.clone(),
            parent_worktree_id: parent.map(str::to_owned),
            disposition: disposition.into(),
        });
    }

    switch_triggers_off(project_root, &mut document)?;
    document.shift_remove("worktrees");
    document.insert("version".into(), to_raw_value(&WORKTREE_MANIFEST_VERSION)?);
    document.insert("worktreesById".into(), to_raw_value(&entries)?);
    document.insert("updatedAt".into(), to_raw_value(&chrono::Utc::now())?);
    let migrated = serde_json::to_string_pretty(&document)? + "\n";
    serde_json::from_str::<Manifest>(&migrated)?.validate_worktrees()?;

    if apply {
        let target = paths::pu_dir(project_root).join(LEGACY_GUARD_TARGET);
        if target.symlink_metadata().is_ok() {
            return Err(PuError::InvalidArgument(format!(
                "the reserved migration guard target {} already exists",
                target.display()
            )));
        }
        if legacy_exists {
            // Old creation code checks only for the legacy pathname before
            // touching Git. Withdraw that pathname before publishing v2.
            match std::fs::read(&backup_path) {
                Ok(data) if data == original.as_bytes() => {
                    crate::fs_retry::remove_file(&legacy_path)?;
                }
                Ok(_) => {
                    return Err(PuError::InvalidArgument(format!(
                        "a different backup already exists at {}",
                        backup_path.display()
                    )));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    crate::fs_retry::rename(&legacy_path, &backup_path)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        install_legacy_guard(&legacy_path)?;
        // An interrupted migration can resume from the backup alone.
        write_atomic(&current, migrated.as_bytes())?;
        report.applied = true;
    }
    report.backup = Some(backup_path);
    Ok(report)
}

/// Nobody could see the triggers of `owner`'s agents until now: a person
/// switches on the ones they want.
fn switch_triggers_off(project_root: &Path, owner: &mut Object) -> Result<(), PuError> {
    if !owner.contains_key("agents") {
        return Ok(());
    }
    let mut agents: Object = field(owner, "agents")?;
    let mut left = Vec::new();
    for raw in agents.values_mut() {
        let mut agent = serde_json::from_str(raw.get())?;
        if convert_switched_off(project_root, &mut agent, &mut left)? {
            *raw = to_raw_value(&agent)?;
        }
    }
    for (agent, reason) in left {
        tracing::warn!(agent, reason, "could not convert a trigger");
    }
    owner.insert("agents".into(), to_raw_value(&agents)?);
    Ok(())
}

pub(super) fn install_legacy_guard(legacy: &Path) -> Result<(), PuError> {
    // An existing pathname that resolves to no file stops both old mutation
    // paths: create/spawn use Path::exists and init uses open(create_new).
    match std::fs::read_link(legacy) {
        Ok(target)
            if target
                .file_name()
                .is_some_and(|name| name == LEGACY_GUARD_TARGET)
                && !legacy.exists() =>
        {
            return Ok(());
        }
        Ok(_) => return Err(PuError::ManifestLegacyConflict),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let target = legacy.with_file_name(LEGACY_GUARD_TARGET);
    if target.symlink_metadata().is_ok() {
        return Err(PuError::ManifestLegacyConflict);
    }
    create_inactive_link(legacy, &target).map_err(|error| {
        PuError::Io(std::io::Error::new(
            error.kind(),
            format!("could not install the v1 manifest guard: {error}"),
        ))
    })
}

#[cfg(unix)]
fn create_inactive_link(legacy: &Path, _target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(LEGACY_GUARD_TARGET, legacy)
}

#[cfg(windows)]
fn create_inactive_link(legacy: &Path, target: &Path) -> std::io::Result<()> {
    junction::create(target, legacy).inspect_err(|error| {
        // The junction API may have made an empty directory before its
        // reparse-point call failed. Leave unrelated or nonempty paths intact.
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            let _ = std::fs::remove_dir(legacy);
        }
    })
}

fn field<T: serde::de::DeserializeOwned>(document: &Object, name: &str) -> Result<T, PuError> {
    let value = document
        .get(name)
        .ok_or_else(|| PuError::InvalidArgument(format!("manifest is missing {name}")))?;
    Ok(serde_json::from_str(value.get())?)
}

fn recorded_branch<'a>(base: &str, refs: &'a HashSet<String>) -> Result<Option<&'a str>, ()> {
    // Git also accepts tags and other namespaces as short start points. A
    // matching managed branch alone says nothing about which ref v1 used.
    let names = [
        base.to_owned(),
        format!("refs/{base}"),
        format!("refs/tags/{base}"),
        format!("refs/heads/{base}"),
        format!("refs/remotes/{base}"),
        format!("refs/remotes/{base}/HEAD"),
    ];
    let mut matches = names.iter().filter_map(|name| refs.get(name));
    let Some(name) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(());
    }
    let branch = name.strip_prefix("refs/heads/").or_else(|| {
        let (_, branch) = name.strip_prefix("refs/remotes/")?.split_once('/')?;
        refs.contains(&format!("refs/heads/{branch}"))
            .then_some(branch)
    });
    Ok(branch)
}

fn repository_refs(project_root: &Path) -> HashSet<String> {
    let mut command = crate::git_env::git();
    command
        .args(["for-each-ref", "--format=%(refname)"])
        .current_dir(project_root);
    if let Some(parent) = project_root.parent() {
        command.env("GIT_CEILING_DIRECTORIES", parent);
    }
    command
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AgentLocation;
    use serde_json::json;

    fn git(root: &Path, args: &[&str]) {
        let out = crate::git_env::git()
            .current_dir(root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(["-c", "core.hooksPath=.git/unused-hooks"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn repo(root: &Path) {
        git(root, &["init", "-b", "main"]);
        git(root, &["commit", "--allow-empty", "-m", "initial"]);
    }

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
        std::fs::write(paths::legacy_manifest_path(root), &original).unwrap();
        original
    }

    #[test]
    fn given_an_old_manifest_with_triggers_on_should_convert_it_with_them_off() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let agent = |id: &str, more: serde_json::Value| {
            let mut agent = json!({
                "id": id, "name": id, "agentType": "claude", "mode": "chat",
                "status": "waiting", "startedAt": "2026-01-01T00:00:00Z",
            });
            let fields = agent.as_object_mut().unwrap();
            fields.extend(more.as_object().unwrap().clone());
            agent
        };
        let on = json!({"triggerTurn": "", "triggers": [{
            "id": "tr-1", "enabled": true, "round": 0, "due": true,
            "spec": {"event": "turn_finished", "repeat": "every",
                     "action": {"kind": "run", "command": "touch ran"}},
        }]});
        // As a chat part way through an old trigger file has it.
        let older = json!({"triggerName": "ship", "triggerState": "active", "triggerSeqIndex": 0});
        let mut worktree = legacy_worktree("wt-a", "pu/a", "main");
        worktree["agents"]["ag-in"] = agent("ag-in", on.clone());
        let original = write_legacy(path, json!({"wt-a": worktree}));
        let mut original: serde_json::Value = serde_json::from_str(&original).unwrap();
        original["agents"] =
            json!({"ag-on": agent("ag-on", on), "ag-older": agent("ag-older", older)});
        // Serde reads a struct from a list of its fields as well.
        original["agents"]["ag-list"] = json!([
            "ag-list", "ag-list", null, "claude", "waiting", null, "2026-01-01T00:00:00Z", null,
            null, null, null, null, null, false, null, false, {"kind": "local"},
            original["agents"]["ag-on"]["triggers"], 1, "", null, null, false, false, null, null, "chat"
        ]);
        std::fs::write(paths::legacy_manifest_path(path), original.to_string()).unwrap();
        std::fs::create_dir_all(paths::triggers_dir(path)).unwrap();
        std::fs::write(
            paths::triggers_dir(path).join("ship.yaml"),
            "name: ship\non: agent_idle\nsequence:\n  - inject: ship it\n",
        )
        .unwrap();

        let report = migrate_worktrees(path, true, &BTreeMap::new()).unwrap();
        assert!(report.applied);
        // What the daemon does when it next starts.
        crate::trigger_migration::migrate_project(path, false).unwrap();
        let manifest = read_manifest(path).unwrap();
        for id in ["ag-in", "ag-on", "ag-older", "ag-list"] {
            let (AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. }) =
                manifest.find_agent(id).unwrap();
            let [stored] = &agent.triggers[..] else {
                panic!("{agent:?}");
            };
            assert!(!stored.trigger.enabled && !stored.due, "{stored:?}");
            assert_eq!(agent.trigger_turn, None);
        }
    }

    #[test]
    fn given_old_manifest_should_preview_and_migrate_once_without_guessing_from_names() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        repo(path);
        git(path, &["branch", "pu/integration"]);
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
        assert_eq!(
            preview.backup.as_deref(),
            Some(paths::manifest_backup_path(path).as_path())
        );
        assert_eq!(
            std::fs::read_to_string(paths::legacy_manifest_path(path)).unwrap(),
            original
        );

        let applied = migrate_worktrees(path, true, &BTreeMap::new()).unwrap();
        let legacy = paths::legacy_manifest_path(path);
        assert!(!legacy.exists());
        assert!(std::fs::read_link(&legacy).is_ok());
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&legacy)
                .is_err()
        );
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
        let current = std::fs::read_to_string(paths::manifest_path(path)).unwrap();
        assert!(serde_json::from_str::<OldReader>(&current).is_err());
    }

    #[test]
    fn given_inferred_cycle_should_require_explicit_correction_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        repo(path);
        git(path, &["branch", "pu/a"]);
        git(path, &["branch", "pu/b"]);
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
        assert_eq!(
            std::fs::read_to_string(paths::legacy_manifest_path(path)).unwrap(),
            original
        );
        migrate_worktrees(path, true, &BTreeMap::from([("wt-b".into(), None)])).unwrap();
        let updated = super::super::read_manifest(path).unwrap();
        assert_eq!(
            updated.worktrees["wt-a"].parent_worktree_id.as_deref(),
            Some("wt-b")
        );
        assert_eq!(updated.worktrees["wt-b"].parent_worktree_id, None);
    }

    #[test]
    fn given_interrupted_cutover_should_resume_without_recreating_the_legacy_path() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let original = write_legacy(path, json!({}));
        let backup = paths::manifest_backup_path(path);
        std::fs::rename(paths::legacy_manifest_path(path), &backup).unwrap();
        assert!(matches!(
            read_manifest(path),
            Err(PuError::ManifestMigrationRequired)
        ));
        let applied = migrate_worktrees(path, true, &BTreeMap::new()).unwrap();
        assert_eq!(applied.backup.as_deref(), Some(backup.as_path()));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        assert!(!paths::legacy_manifest_path(path).exists());
        #[cfg(unix)]
        std::fs::remove_file(paths::legacy_manifest_path(path)).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(paths::legacy_manifest_path(path)).unwrap();
        std::fs::write(paths::legacy_manifest_path(path), original).unwrap();
        assert!(matches!(
            read_manifest(path),
            Err(PuError::ManifestLegacyConflict)
        ));
        assert!(matches!(
            migrate_worktrees(path, true, &BTreeMap::new()),
            Err(PuError::ManifestLegacyConflict)
        ));
    }

    #[test]
    fn given_short_base_matching_a_tag_and_branch_should_preserve_unresolved_base() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        repo(path);
        git(path, &["tag", "pu/integration"]);
        git(
            path,
            &["commit", "--allow-empty", "-m", "different parent tip"],
        );
        git(path, &["branch", "pu/integration"]);
        git(
            path,
            &["update-ref", "refs/remotes/origin/pu/integration", "HEAD"],
        );
        write_legacy(
            path,
            json!({
                "wt-parent": legacy_worktree("wt-parent", "pu/integration", "main"),
                "wt-legacy": legacy_worktree("wt-legacy", "pu/legacy", "pu/integration"),
                "wt-tracking": legacy_worktree("wt-tracking", "pu/tracking", "origin/pu/integration"),
            }),
        );
        let report = migrate_worktrees(path, true, &BTreeMap::new()).unwrap();
        let unresolved = report
            .worktrees
            .iter()
            .find(|entry| entry.worktree_id == "wt-legacy")
            .unwrap();
        assert_eq!(unresolved.disposition, "ambiguous_base");
        let manifest = super::super::read_manifest(path).unwrap();
        let legacy = &manifest.worktrees["wt-legacy"];
        assert_eq!(legacy.base_branch.as_deref(), Some("pu/integration"));
        assert_eq!(legacy.parent_worktree_id, None);
        let tracking = &manifest.worktrees["wt-tracking"];
        assert_eq!(tracking.parent_worktree_id.as_deref(), Some("wt-parent"));
    }
}
