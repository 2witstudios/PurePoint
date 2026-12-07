//! The last manifest this process read or wrote, per project, so a read of a
//! file that has not changed since costs one `stat` instead of a parse.
//!
//! Only read-only paths use it: `update_manifest` always reads the file, so a
//! stale snapshot can never be written back over another process's change.
//!
//! Every lookup is validated against the file as it is now: device, inode,
//! length and modification time. Every writer this repository ships (the
//! daemon, the CLI, older binaries) replaces the file by rename, which gives
//! it a new inode, so an edit from another process is always seen. A file
//! read within [`RACY_WINDOW`] of its last modification is not remembered:
//! a same-length rewrite in place could land in the same timestamp tick, the
//! way git's index treats "racily clean" files. When in doubt, re-read.
//!
//! Unix only. Windows has no inode in `std::fs::Metadata`, and NTFS carries a
//! replaced file's creation time over to its replacement (file tunnelling),
//! so nothing a stat sees tells a rename-replace from the old file; there
//! every read parses the file, as before.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::types::Manifest;

/// How recently modified a file read from disk may be and still be remembered.
const RACY_WINDOW: Duration = Duration::from_secs(1);

/// What identifies one version of the manifest file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) struct Stamp {
    len: u64,
    modified: SystemTime,
    dev: u64,
    ino: u64,
}

impl Stamp {
    #[cfg(unix)]
    pub(super) fn of(meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    #[cfg(not(unix))]
    pub(super) fn of(_meta: &std::fs::Metadata) -> Option<Self> {
        None
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    fn is_racy(&self) -> bool {
        SystemTime::now()
            .duration_since(self.modified)
            .map_or(true, |age| age < RACY_WINDOW)
    }
}

struct Entry {
    stamp: Stamp,
    manifest: Manifest,
}

fn entries() -> &'static Mutex<HashMap<PathBuf, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<PathBuf, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(Default::default)
}

/// The remembered manifest, if the file at `path` is still the version it
/// came from.
pub(super) fn lookup(path: &Path) -> Option<Manifest> {
    let stamp = Stamp::of(&std::fs::metadata(path).ok()?)?;
    let entries = entries().lock().unwrap_or_else(|e| e.into_inner());
    let entry = entries.get(path)?;
    (entry.stamp == stamp).then(|| entry.manifest.clone())
}

/// Remembers a manifest this process just parsed from the file at `stamp`,
/// unless that file is too fresh to trust. A racy read leaves the entry
/// alone: it may belong to a newer write that landed while this read ran.
pub(super) fn remember_read(path: &Path, stamp: Stamp, manifest: &Manifest) {
    if !stamp.is_racy() {
        remember(path, stamp, manifest.clone());
    }
}

/// Remembers a manifest this process just wrote: `stamp` is the file it
/// renamed into place, `manifest` what reading that file back yields.
pub(super) fn remember(path: &Path, stamp: Stamp, manifest: Manifest) {
    entries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), Entry { stamp, manifest });
}

pub(super) fn forget(path: &Path) {
    entries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(path);
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, SystemTime};

    use tempfile::TempDir;

    use crate::error::PuError;
    use crate::manifest::{read_manifest, update_manifest, write_manifest};
    use crate::paths;
    use crate::types::{AgentEntry, Manifest};

    fn project() -> TempDir {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(tmp.path())).unwrap();
        tmp
    }

    fn agent(id: &str, extra: serde_json::Value) -> AgentEntry {
        let mut value = serde_json::json!({
            "id": id,
            "name": id,
            "agentType": "claude",
            "status": "running",
            "prompt": "do the thing",
            "startedAt": "2026-01-01T00:00:00Z",
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn manifest_named(root: &std::path::Path, name: &str) -> Manifest {
        let mut m = Manifest::new(root.to_string_lossy().into_owned());
        m.agents.insert(
            "ag-1".into(),
            agent("ag-1", serde_json::json!({ "name": name })),
        );
        m
    }

    /// Replaces every byte of the file in place with a space (not JSON), then
    /// puts its modification time back: the file is different, but nothing a
    /// `stat` sees has changed. A read that still succeeds came from memory.
    fn blank_in_place_keeping_stamp(path: &std::path::Path) {
        let meta = std::fs::metadata(path).unwrap();
        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.write_all(&vec![b' '; meta.len() as usize]).unwrap();
        file.set_modified(meta.modified().unwrap()).unwrap();
        file.sync_all().unwrap();
    }

    fn set_modified(path: &std::path::Path, at: SystemTime) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }

    #[cfg(unix)] // Windows keeps no snapshot.
    #[test]
    fn given_a_manifest_this_process_wrote_should_serve_the_next_read_from_memory() {
        let tmp = project();
        let m = manifest_named(tmp.path(), "alpha");
        write_manifest(tmp.path(), &m).unwrap();

        blank_in_place_keeping_stamp(&paths::manifest_path(tmp.path()));

        let read = read_manifest(tmp.path()).expect("served from memory");
        assert_eq!(read.agents["ag-1"].name, "alpha");
    }

    #[cfg(unix)] // Windows keeps no snapshot.
    #[test]
    fn given_an_update_should_serve_the_result_from_memory() {
        let tmp = project();
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        update_manifest(tmp.path(), |mut m| {
            m.agents.get_mut("ag-1").unwrap().name = "beta".into();
            m
        })
        .unwrap();

        blank_in_place_keeping_stamp(&paths::manifest_path(tmp.path()));

        assert_eq!(
            read_manifest(tmp.path()).unwrap().agents["ag-1"].name,
            "beta"
        );
    }

    #[test]
    fn given_a_written_manifest_should_remember_exactly_what_reading_the_file_yields() {
        let tmp = project();
        let mut m = Manifest::new(tmp.path().to_string_lossy().into_owned());
        // Each of these is normalized on the way to or from disk.
        let mut tricky = agent(
            "ag-1",
            serde_json::json!({
                "triggerState": "active",
                "triggerCheckpoint": { "phase": "injection", "request_id": "r-1", "advance": true },
            }),
        );
        tricky.suspended_at = Some(chrono::Utc::now());
        tricky.suspended = false;
        m.agents.insert("ag-1".into(), tricky);
        write_manifest(tmp.path(), &m).unwrap();

        let remembered = read_manifest(tmp.path()).unwrap();
        super::forget(&paths::manifest_path(tmp.path()));
        let parsed = read_manifest(tmp.path()).unwrap();

        assert_eq!(
            serde_json::to_value(&remembered).unwrap(),
            serde_json::to_value(&parsed).unwrap()
        );
        assert!(parsed.agents["ag-1"].suspended, "the read infers suspended");
    }

    #[test]
    fn given_another_writer_replaced_the_file_should_read_the_new_one() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        let before = std::fs::metadata(&path).unwrap();

        // Same length and timestamp, but a new file renamed over the old one,
        // as the CLI and older daemons write it.
        let other = path.with_extension("other");
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("alpha", "gamma");
        std::fs::write(&other, text).unwrap();
        set_modified(&other, before.modified().unwrap());
        std::fs::rename(&other, &path).unwrap();

        assert_eq!(
            read_manifest(tmp.path()).unwrap().agents["ag-1"].name,
            "gamma"
        );
    }

    #[test]
    fn given_an_in_place_edit_with_a_new_timestamp_should_read_it() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        let before = std::fs::metadata(&path).unwrap();

        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("alpha", "delta");
        std::fs::write(&path, text).unwrap();
        set_modified(&path, before.modified().unwrap() + Duration::from_secs(1));

        assert_eq!(
            read_manifest(tmp.path()).unwrap().agents["ag-1"].name,
            "delta"
        );
    }

    #[test]
    fn given_an_in_place_edit_of_another_length_should_read_it() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        let before = std::fs::metadata(&path).unwrap();

        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("alpha", "epsilon");
        std::fs::write(&path, text).unwrap();
        set_modified(&path, before.modified().unwrap());

        assert_eq!(
            read_manifest(tmp.path()).unwrap().agents["ag-1"].name,
            "epsilon"
        );
    }

    #[test]
    fn given_a_file_modified_just_before_it_was_read_should_not_remember_it() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        let text = serde_json::to_string(&manifest_named(tmp.path(), "alpha")).unwrap();
        std::fs::write(&path, text).unwrap();
        read_manifest(tmp.path()).unwrap();

        blank_in_place_keeping_stamp(&path);

        assert!(
            read_manifest(tmp.path()).is_err(),
            "a racy read must re-read"
        );
    }

    #[cfg(unix)] // Windows keeps no snapshot.
    #[test]
    fn given_a_settled_file_read_from_disk_should_serve_the_next_read_from_memory() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        let text = serde_json::to_string(&manifest_named(tmp.path(), "alpha")).unwrap();
        std::fs::write(&path, text).unwrap();
        set_modified(&path, SystemTime::now() - Duration::from_secs(10));
        read_manifest(tmp.path()).unwrap();

        blank_in_place_keeping_stamp(&path);

        assert_eq!(
            read_manifest(tmp.path()).unwrap().agents["ag-1"].name,
            "alpha"
        );
    }

    #[cfg(unix)] // Windows keeps no snapshot.
    #[test]
    fn given_a_racy_read_finishing_after_a_write_should_keep_the_written_snapshot() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        // A read starts on the file as another process left it...
        std::fs::write(
            &path,
            serde_json::to_string(&manifest_named(tmp.path(), "alpha")).unwrap(),
        )
        .unwrap();
        let racy = super::Stamp::of(&std::fs::metadata(&path).unwrap()).unwrap();
        let stale = read_manifest(tmp.path()).unwrap();
        // ...this process writes meanwhile, and the read finishes last.
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "beta")).unwrap();
        super::remember_read(&path, racy, &stale);

        blank_in_place_keeping_stamp(&path);

        assert_eq!(
            read_manifest(tmp.path()).unwrap().agents["ag-1"].name,
            "beta"
        );
    }

    #[test]
    fn given_an_edit_the_snapshot_cannot_see_should_survive_the_next_update() {
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        // Another process edits in place: same length, same timestamp tick.
        // A read-only path may be served the old snapshot; an update must not.
        let meta = std::fs::metadata(&path).unwrap();
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("alpha", "gamma");
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.set_modified(meta.modified().unwrap()).unwrap();
        drop(file);

        update_manifest(tmp.path(), |mut m| {
            m.agents
                .insert("ag-2".into(), agent("ag-2", serde_json::json!({})));
            m
        })
        .unwrap();

        super::forget(&path);
        let stored = read_manifest(tmp.path()).unwrap();
        assert_eq!(
            stored.agents["ag-1"].name, "gamma",
            "the other process's edit"
        );
        assert!(stored.agents.contains_key("ag-2"), "and this one");
    }

    #[test]
    fn given_the_file_was_removed_should_report_it_missing() {
        let tmp = project();
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        std::fs::remove_file(paths::manifest_path(tmp.path())).unwrap();

        assert!(matches!(
            read_manifest(tmp.path()),
            Err(PuError::NotInitialized)
        ));
    }

    #[test]
    fn given_a_legacy_manifest_appeared_should_report_the_conflict() {
        let tmp = project();
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        std::fs::write(paths::legacy_manifest_path(tmp.path()), "{}").unwrap();

        assert!(matches!(
            read_manifest(tmp.path()),
            Err(PuError::ManifestLegacyConflict)
        ));
    }
}
