//! The last manifest this process read or wrote, per project, so a read of a
//! file that has not changed since costs one `stat` instead of a parse.
//!
//! Only read-only paths use it: `update_manifest` always reads the file, so a
//! stale snapshot can never be written back over another process's change.
//!
//! Every lookup is validated against the file as it is now: device and inode
//! (on Windows the volume serial and NTFS file index), length and
//! modification time. Never creation time: NTFS carries a replaced file's
//! creation time over to its replacement (file tunnelling). Every writer this repository ships (the
//! daemon, the CLI, older binaries) replaces the file by rename, which gives
//! it a new inode, so an edit from another process is always seen. A file
//! read within [`RACY_WINDOW`] of its last modification is not remembered:
//! a same-length rewrite in place could land in the same timestamp tick, the
//! way git's index treats "racily clean" files. When in doubt, re-read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::types::Manifest;

/// How recently modified a file read from disk may be and still be remembered.
const RACY_WINDOW: Duration = Duration::from_secs(1);

/// What identifies one version of the manifest file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    len: u64,
    modified: SystemTime,
    /// Device (Unix) or volume serial number (Windows).
    dev: u64,
    /// Inode (Unix) or NTFS file index (Windows): which file this is, kept
    /// through a rename, new for every file renamed into place.
    ino: u64,
}

impl Stamp {
    /// The stamp of an open file.
    #[cfg(unix)]
    pub(super) fn of(file: &std::fs::File) -> Option<Self> {
        Self::from_metadata(&file.metadata().ok()?)
    }

    /// The stamp of the file at `path` now.
    #[cfg(unix)]
    fn at(path: &Path) -> Option<Self> {
        Self::from_metadata(&std::fs::metadata(path).ok()?)
    }

    #[cfg(unix)]
    fn from_metadata(meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    /// The stamp of an open file. `std` exposes no file index on Windows.
    #[cfg(windows)]
    pub(super) fn of(file: &std::fs::File) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        // SAFETY: plain-old-data out parameter, filled by the call below.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is open for the life of `file`.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
            return None;
        }
        let join = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
        // FILETIME counts 100ns ticks since 1601-01-01.
        const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
        let ticks = join(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        );
        let since_epoch =
            Duration::from_nanos(ticks.checked_sub(UNIX_EPOCH_TICKS)?.checked_mul(100)?);
        Some(Self {
            len: join(info.nFileSizeHigh, info.nFileSizeLow),
            modified: SystemTime::UNIX_EPOCH + since_epoch,
            dev: u64::from(info.dwVolumeSerialNumber),
            ino: join(info.nFileIndexHigh, info.nFileIndexLow),
        })
    }

    /// The stamp of the file at `path` now.
    #[cfg(windows)]
    fn at(path: &Path) -> Option<Self> {
        Self::of(&std::fs::File::open(path).ok()?)
    }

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
    let stamp = Stamp::at(path)?;
    let entries = entries().lock().unwrap_or_else(|e| e.into_inner());
    let entry = entries.get(path)?;
    (entry.stamp == stamp).then(|| entry.manifest.clone())
}

/// Remembers a manifest this process just parsed from the file at `stamp`,
/// unless that file is too fresh to trust or has been replaced since. Such a
/// read leaves the entry alone: it may belong to a newer write that landed
/// while this read ran.
pub(super) fn remember_read(path: &Path, stamp: Stamp, manifest: &Manifest) {
    // Only while the file is still the version read: a read that finishes
    // after a write (this process's or another's) must not replace the newer
    // snapshot with one no lookup can match. Its age alone cannot tell: a
    // slow read outlives RACY_WINDOW.
    if !stamp.is_racy() && Stamp::at(path) == Some(stamp) {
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
        file.sync_all().unwrap();
        drop(file);
        // Set after the writing handle closed, which may itself touch it.
        set_modified(path, meta.modified().unwrap());
    }

    fn set_modified(path: &std::path::Path, at: SystemTime) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }

    fn parses() -> usize {
        crate::manifest::PARSES.with(|n| n.get())
    }

    /// Asserted on every CI platform: on Windows the stamp must survive the
    /// rename (NTFS file tunnelling moves only creation times), or the
    /// daemon's reads after its own writes would parse the file every time.
    #[test]
    fn given_a_read_straight_after_this_process_wrote_should_not_parse_the_file() {
        let tmp = project();
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "alpha")).unwrap();
        update_manifest(tmp.path(), |m| m).unwrap();
        let before = parses();

        let read = read_manifest(tmp.path()).unwrap();

        assert_eq!(parses(), before, "the read was a snapshot hit");
        assert_eq!(read.agents["ag-1"].name, "alpha");
    }

    #[test]
    fn given_a_manifest_this_process_wrote_should_serve_the_next_read_from_memory() {
        let tmp = project();
        let m = manifest_named(tmp.path(), "alpha");
        write_manifest(tmp.path(), &m).unwrap();

        blank_in_place_keeping_stamp(&paths::manifest_path(tmp.path()));

        let read = read_manifest(tmp.path()).expect("served from memory");
        assert_eq!(read.agents["ag-1"].name, "alpha");
    }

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
        let racy = super::Stamp::at(&path).unwrap();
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
    fn given_a_slow_read_finishing_after_a_write_should_keep_the_written_snapshot() {
        // As the racy case, but the read took longer than RACY_WINDOW (a
        // loaded machine, a slow disk), so its file is no longer racy: the
        // finished read must still not replace the newer write's snapshot.
        let tmp = project();
        let path = paths::manifest_path(tmp.path());
        std::fs::write(
            &path,
            serde_json::to_string(&manifest_named(tmp.path(), "alpha")).unwrap(),
        )
        .unwrap();
        set_modified(&path, SystemTime::now() - Duration::from_secs(10));
        let slow = super::Stamp::at(&path).unwrap();
        let stale = read_manifest(tmp.path()).unwrap();
        write_manifest(tmp.path(), &manifest_named(tmp.path(), "beta")).unwrap();
        super::remember_read(&path, slow, &stale);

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
