use std::path::Path;

use crate::error::PuError;
use crate::paths;
use crate::types::{AgentEntry, Manifest, TriggerCheckpoint, TriggerState};

mod snapshot;
mod worktree_migration;
pub use worktree_migration::{WorktreeMigrationReport, migrate_worktrees};

/// Open a v2 manifest or initialize it without leaving the legacy path
/// available to older daemons.
pub fn initialize_manifest(project_root: &Path, initial: &Manifest) -> Result<bool, PuError> {
    std::fs::create_dir_all(paths::pu_dir(project_root))?;
    let _lock = lock_manifest(project_root)?;
    match read_manifest(project_root) {
        Ok(_) => {
            worktree_migration::install_legacy_guard(&paths::legacy_manifest_path(project_root))?;
            Ok(false)
        }
        Err(PuError::NotInitialized) => {
            worktree_migration::install_legacy_guard(&paths::legacy_manifest_path(project_root))?;
            write_manifest(project_root, initial)?;
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

pub fn read_manifest(project_root: &Path) -> Result<Manifest, PuError> {
    let started = std::time::Instant::now();
    let path = paths::manifest_path(project_root);
    if !paths::legacy_manifest_path(project_root).try_exists()?
        && let Some(manifest) = snapshot::lookup(&path)
    {
        perf_event("manifest_snapshot_hit", started);
        return Ok(manifest);
    }
    read_manifest_from_disk(project_root, started)
}

/// Parses the file itself, never the snapshot.
fn read_manifest_from_disk(
    project_root: &Path,
    started: std::time::Instant,
) -> Result<Manifest, PuError> {
    let manifest = parse_manifest(project_root);
    perf_event("manifest_read", started);
    manifest
}

/// Logs a perf harness event (see `pu_engine::perf`); free when nobody listens.
fn perf_event(op: &'static str, started: std::time::Instant) {
    tracing::debug!(
        target: "pu_perf",
        op,
        elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        at_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |now| u64::try_from(now.as_micros()).unwrap_or(u64::MAX)),
        "perf"
    );
}

#[cfg(test)]
thread_local! {
    /// Manifest files this thread has parsed (tests assert snapshot hits).
    pub(crate) static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn parse_manifest(project_root: &Path) -> Result<Manifest, PuError> {
    #[cfg(test)]
    PARSES.with(|n| n.set(n.get() + 1));
    let path = paths::manifest_path(project_root);
    let (content, stamp) = read_manifest_text(project_root)?;
    let manifest = decode_manifest(&content)?;
    match stamp {
        Some(stamp) => snapshot::remember_read(&path, stamp, &manifest),
        None => snapshot::forget(&path),
    }
    Ok(manifest)
}

/// The manifest as every reader sees it: live-only state cleared, pending
/// trigger work restored to the vocabulary this binary uses.
fn decode_manifest(content: &str) -> Result<Manifest, PuError> {
    let mut manifest: Manifest = serde_json::from_str(content)?;
    manifest.validate_worktrees()?;
    for agent in agents_mut(&mut manifest) {
        agent.signal = None;
        if matches!(
            (&agent.trigger_state, &agent.trigger_checkpoint),
            (
                Some(TriggerState::Gating),
                Some(TriggerCheckpoint::Ready { .. } | TriggerCheckpoint::Injection { .. })
            ),
        ) {
            agent.trigger_state = Some(TriggerState::Active);
        }
    }
    Ok(manifest)
}

/// The manifest's text and the file version it came from.
fn read_manifest_text(project_root: &Path) -> Result<(String, Option<snapshot::Stamp>), PuError> {
    let legacy_exists = paths::legacy_manifest_path(project_root).try_exists()?;
    match read_with_stamp(&paths::manifest_path(project_root)) {
        Ok(_) if legacy_exists => Err(PuError::ManifestLegacyConflict),
        Ok(read) => Ok(read),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if legacy_exists || paths::manifest_backup_path(project_root).try_exists()? {
                Err(PuError::ManifestMigrationRequired)
            } else {
                Err(PuError::NotInitialized)
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Stamped from the open file, so a replacement landing mid-read cannot be
/// mistaken for the version that was read.
fn read_with_stamp(path: &Path) -> std::io::Result<(String, Option<snapshot::Stamp>)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let stamp = snapshot::Stamp::of(&file);
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    Ok((content, stamp))
}

pub fn write_manifest(project_root: &Path, manifest: &Manifest) -> Result<(), PuError> {
    let started = std::time::Instant::now();
    let written = persist_manifest(project_root, manifest);
    perf_event("manifest_write", started);
    written
}

fn persist_manifest(project_root: &Path, manifest: &Manifest) -> Result<(), PuError> {
    manifest.validate_worktrees()?;
    if paths::legacy_manifest_path(project_root).try_exists()? {
        return Err(PuError::ManifestLegacyConflict);
    }
    // AgentEntry is also live wire data. The on-disk projection preserves the
    // original state vocabulary and leaves unresolved work inert on downgrade.
    let mut persisted = manifest.clone();
    for agent in agents_mut(&mut persisted) {
        agent.signal = None;
        if matches!(
            (&agent.trigger_state, &agent.trigger_checkpoint),
            (
                Some(TriggerState::Active),
                Some(TriggerCheckpoint::Ready { .. } | TriggerCheckpoint::Injection { .. })
            ),
        ) {
            agent.trigger_state = Some(TriggerState::Gating);
        }
    }
    let content = serde_json::to_string_pretty(&persisted)? + "\n";
    let path = paths::manifest_path(project_root);
    // The remembered version stays valid until the rename replaces the file,
    // and its stamp no longer matches from then on.
    let stamp = write_atomic(&path, content.as_bytes())?;
    // Decoding the text just written yields exactly what reading the file
    // would, with no I/O.
    if let (Some(stamp), Ok(written)) = (stamp, decode_manifest(&content)) {
        snapshot::remember(&path, stamp, written);
    }
    Ok(())
}

/// Returns the stamp of the file renamed into place, taken before the rename
/// so no later writer's file can be mistaken for it.
fn write_atomic(path: &Path, content: &[u8]) -> std::io::Result<Option<snapshot::Stamp>> {
    use std::io::Write;

    // Atomic write: write to a temp file unique to this writer, fsync, then
    // rename. A shared temp path would let two writers interleave into it.
    static WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
    let write = || -> std::io::Result<Option<snapshot::Stamp>> {
        let file = std::fs::File::create(&tmp_path)?;
        let mut writer = std::io::BufWriter::new(file);
        writer.write_all(content)?;
        let file = writer
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?;
        file.sync_all()?;
        let stamp = snapshot::Stamp::of(&file);
        drop(file);
        crate::fs_retry::rename(&tmp_path, path)?;
        Ok(stamp)
    };
    // The temp name is unique per write, so a failed write must clean up after
    // itself or every failure leaves another file in .pu/.
    write().inspect_err(|_| {
        let _ = crate::fs_retry::remove_file(&tmp_path);
    })
}

fn agents_mut(manifest: &mut Manifest) -> impl Iterator<Item = &mut AgentEntry> {
    manifest.agents.values_mut().chain(
        manifest
            .worktrees
            .values_mut()
            .flat_map(|worktree| worktree.agents.values_mut()),
    )
}

pub fn update_manifest(
    project_root: &Path,
    updater: impl FnOnce(Manifest) -> Manifest,
) -> Result<Manifest, PuError> {
    let _lock = lock_manifest(project_root)?;
    // Always from disk: a stale snapshot written back would erase another
    // process's change. One read is cheap next to the write's fsync.
    let manifest = read_manifest_from_disk(project_root, std::time::Instant::now())?;
    let mut updated = updater(manifest);
    updated.updated_at = chrono::Utc::now();
    write_manifest(project_root, &updated)?;
    Ok(updated)
}

fn lock_manifest(project_root: &Path) -> Result<std::fs::File, PuError> {
    // Lock the manifest during update. The lock file is never deleted: unlinking
    // it while another writer waits on it would let a third writer lock a fresh
    // file, and two writers would then both "hold" the lock.
    use fs4::FileExt;
    let lock_path = paths::manifest_lock_path(project_root);
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)?;
    // Fully qualified: std's inherent `File::lock` would otherwise shadow the trait.
    FileExt::lock(&lock_file).map_err(|_| PuError::ManifestLocked)?;

    Ok(lock_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn given_fresh_v2_init_should_reserve_the_legacy_path_before_publishing() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let initial = Manifest::new(root.to_string_lossy().into_owned());
        assert!(initialize_manifest(root, &initial).unwrap());
        assert!(!initialize_manifest(root, &initial).unwrap());
        let legacy = paths::legacy_manifest_path(root);
        assert!(std::fs::read_link(&legacy).is_ok());
        assert!(!legacy.exists());
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&legacy)
                .is_err()
        );
        assert!(read_manifest(root).unwrap().worktrees.is_empty());
    }

    #[test]
    fn given_unsupported_and_pending_triggers_should_keep_the_manifest_readable_on_downgrade() {
        use serde_json::json;

        #[derive(Debug, PartialEq, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum LegacyTriggerState {
            Active,
            Gating,
            Completed,
            Failed,
        }

        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(paths::pu_dir(root)).unwrap();
        let mut manifest = Manifest::new(root.to_string_lossy().into());
        let agent = |id| {
            serde_json::from_value::<crate::types::AgentEntry>(json!({
                "id": id, "name": "test", "agentType": "test", "status": "running",
                "startedAt": "2026-12-02T00:00:00Z",
            }))
            .unwrap()
        };
        let mut unsupported = agent("ag-root");
        unsupported.trigger_state = Some(TriggerState::Failed);
        unsupported.trigger_checkpoint = Some(TriggerCheckpoint::Unsupported);
        manifest.agents.insert(unsupported.id.clone(), unsupported);
        let mut pending = agent("ag-worktree");
        pending.trigger_state = Some(TriggerState::Active);
        pending.trigger_checkpoint = Some(TriggerCheckpoint::Injection {
            request_id: "trigger:test".into(),
            advance: true,
        });
        let mut worktree: crate::types::WorktreeEntry = serde_json::from_value(json!({
            "id": "wt-test", "name": "test", "path": root, "branch": "pu/test",
            "status": "active", "agents": {}, "createdAt": "2026-12-02T00:00:00Z",
        }))
        .unwrap();
        worktree.agents.insert(pending.id.clone(), pending);
        manifest.worktrees.insert(worktree.id.clone(), worktree);

        write_manifest(root, &manifest).unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(paths::manifest_path(root)).unwrap()).unwrap();
        let legacy_state = |agent: &serde_json::Value| {
            serde_json::from_value::<LegacyTriggerState>(agent["triggerState"].clone()).unwrap()
        };
        assert_eq!(
            legacy_state(&stored["agents"]["ag-root"]),
            LegacyTriggerState::Failed
        );
        assert_eq!(
            legacy_state(&stored["worktreesById"]["wt-test"]["agents"]["ag-worktree"]),
            LegacyTriggerState::Gating
        );
        let restored = read_manifest(root).unwrap();
        assert_eq!(
            restored.agents["ag-root"].trigger_state,
            Some(TriggerState::Failed)
        );
        assert_eq!(
            restored.agents["ag-root"].trigger_checkpoint,
            Some(TriggerCheckpoint::Unsupported)
        );
        let restored_pending = &restored.worktrees["wt-test"].agents["ag-worktree"];
        assert_eq!(restored_pending.trigger_state, Some(TriggerState::Active));
        assert_eq!(
            restored_pending.trigger_checkpoint,
            manifest.worktrees["wt-test"].agents["ag-worktree"].trigger_checkpoint
        );
    }

    #[test]
    fn given_manifest_should_write_and_read_back_identical() {
        // given
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let manifest = Manifest::new(root.to_string_lossy().into());

        // when
        write_manifest(root, &manifest).unwrap();
        let loaded = read_manifest(root).unwrap();

        // then
        assert_eq!(loaded.version, manifest.version);
        assert_eq!(loaded.project_root, manifest.project_root);
        assert!(loaded.worktrees.is_empty());
        assert!(loaded.agents.is_empty());
    }

    #[test]
    fn given_no_manifest_file_should_return_not_initialized_error() {
        let tmp = TempDir::new().unwrap();
        let result = read_manifest(tmp.path());
        assert!(result.is_err());
    }

    #[test]
    fn given_manifest_should_write_atomic_via_temp_rename() {
        // Verify the file exists after write (atomic rename completed)
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let manifest = Manifest::new(root.to_string_lossy().into());

        write_manifest(root, &manifest).unwrap();

        let path = crate::paths::manifest_path(root);
        assert!(path.exists());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("projectRoot")); // camelCase key
    }

    #[test]
    fn given_manifest_should_use_camel_case_keys_on_disk() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let manifest = Manifest::new(root.to_string_lossy().into());

        write_manifest(root, &manifest).unwrap();

        let content = std::fs::read_to_string(crate::paths::manifest_path(root)).unwrap();
        // Must be camelCase for macOS app compatibility
        assert!(content.contains("\"projectRoot\""));
        assert!(content.contains("\"createdAt\""));
        assert!(content.contains("\"updatedAt\""));
        // Must NOT have snake_case
        assert!(!content.contains("\"project_root\""));
        assert!(!content.contains("\"created_at\""));
    }

    #[test]
    fn given_update_manifest_should_apply_updater_and_persist() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let manifest = Manifest::new(root.to_string_lossy().into());
        write_manifest(root, &manifest).unwrap();

        // when
        let updated = update_manifest(root, |mut m| {
            m.project_root = "/updated".into();
            m
        })
        .unwrap();

        // then
        assert_eq!(updated.project_root, "/updated");
        let reloaded = read_manifest(root).unwrap();
        assert_eq!(reloaded.project_root, "/updated");
    }

    #[test]
    fn given_ppg_cli_format_manifest_should_parse_with_optional_fields() {
        // Simulate a ppg-cli manifest (has tmuxTarget, sessionName — our parser should ignore unknown fields)
        let json = r#"{
            "version": 2,
            "projectRoot": "/test",
            "sessionName": "ppg-test",
            "worktreesById": {},
            "agents": {},
            "createdAt": "2026-03-01T00:00:00Z",
            "updatedAt": "2026-03-01T00:00:00Z"
        }"#;
        // Our Manifest type doesn't have sessionName, but should still parse
        // (serde default behavior is to ignore unknown fields unless deny_unknown_fields)
        let manifest: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.version, 2);
        assert_eq!(manifest.project_root, "/test");
    }

    #[test]
    fn given_concurrent_updates_should_lose_none() {
        let tmp = TempDir::new().unwrap();
        let path = paths::manifest_path(tmp.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_manifest(
            tmp.path(),
            &Manifest::new(tmp.path().to_string_lossy().into_owned()),
        )
        .unwrap();

        let threads: Vec<_> = (0..8)
            .map(|t| {
                let root = tmp.path().to_path_buf();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        let id = format!("ag-{t}-{i}");
                        update_manifest(&root, |mut m| {
                            let entry: crate::types::AgentEntry =
                                serde_json::from_value(serde_json::json!({
                                    "id": id,
                                    "name": id,
                                    "agentType": "claude",
                                    "status": "running",
                                    "startedAt": "2026-01-01T00:00:00Z",
                                }))
                                .unwrap();
                            m.agents.insert(id.clone(), entry);
                            m
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }

        assert_eq!(read_manifest(tmp.path()).unwrap().agents.len(), 200);
    }
    fn manifest_with_live_signals() -> Manifest {
        let value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/signals-status-v1.json")).unwrap();
        let worktree: crate::types::WorktreeEntry =
            serde_json::from_value(value["worktrees"][0].clone()).unwrap();
        let mut root = worktree.agents["ag-worker"].clone();
        root.id = "ag-root".into();
        root.signal = Some(serde_json::from_value(value["agents"][0]["signal"].clone()).unwrap());
        let mut manifest = Manifest::new("/fixture/project".into());
        manifest.agents.insert(root.id.clone(), root);
        manifest.worktrees.insert(worktree.id.clone(), worktree);
        manifest
    }
    #[test]
    fn given_persisted_root_and_worktree_signals_should_clear_them_on_load_before_original_expiry()
    {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(tmp.path())).unwrap();
        let manifest = manifest_with_live_signals();
        let now = 1792195200001;
        assert!(
            manifest
                .all_agents()
                .iter()
                .all(|a| a.signal.as_ref().unwrap().is_current(now))
        );
        // Simulate older writers which persisted a still-current snapshot.
        std::fs::write(
            paths::manifest_path(tmp.path()),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let loaded = read_manifest(tmp.path()).unwrap();
        assert_eq!(loaded.all_agents().len(), 2);
        assert!(loaded.all_agents().iter().all(|a| a.signal.is_none()));
        // The same serde types are also live status wire and must retain signals.
        let wire: Manifest =
            serde_json::from_str(&serde_json::to_string(&manifest).unwrap()).unwrap();
        assert!(
            wire.all_agents()
                .iter()
                .all(|a| a.signal.as_ref().unwrap().is_current(now))
        );
    }
    #[test]
    fn given_live_manifest_signals_should_omit_them_on_disk_without_mutating_the_caller() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(tmp.path())).unwrap();
        let manifest = manifest_with_live_signals();
        write_manifest(tmp.path(), &manifest).unwrap();
        let disk: Manifest = serde_json::from_str(
            &std::fs::read_to_string(paths::manifest_path(tmp.path())).unwrap(),
        )
        .unwrap();
        assert!(disk.all_agents().iter().all(|a| a.signal.is_none()));
        assert!(manifest.all_agents().iter().all(|a| a.signal.is_some()));
    }
    #[test]
    fn given_legacy_manifest_without_signal_should_preserve_all_persistent_fields() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(tmp.path())).unwrap();
        let mut legacy = serde_json::to_value(manifest_with_live_signals()).unwrap();
        legacy["agents"]["ag-root"]
            .as_object_mut()
            .unwrap()
            .remove("signal");
        legacy["worktreesById"]["wt-1"]["agents"]["ag-worker"]
            .as_object_mut()
            .unwrap()
            .remove("signal");
        std::fs::write(
            paths::manifest_path(tmp.path()),
            serde_json::to_string(&legacy).unwrap(),
        )
        .unwrap();
        let loaded = read_manifest(tmp.path()).unwrap();
        assert_eq!(serde_json::to_value(&loaded).unwrap(), legacy);
        write_manifest(tmp.path(), &loaded).unwrap();
        let stored: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(paths::manifest_path(tmp.path())).unwrap(),
        )
        .unwrap();
        assert_eq!(stored, legacy);
    }
}
