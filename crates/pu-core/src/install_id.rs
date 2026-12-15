//! The daemon install ID: a random ID created once per `~/.pu/` and never
//! changed. It keys local-only projects (D-H16) so a folder on one computer
//! never merges with a folder of the same path on another, and later
//! identifies the daemon to the hub (MESH-ID).

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// The file holding the install ID, beside the daemon's other state in `dir`
/// (`~/.pu/` for the default daemon).
pub fn install_id_path(dir: &Path) -> PathBuf {
    dir.join("install-id")
}

/// A fresh random ID, for a daemon with nowhere to keep one.
pub fn generate() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The ID stored at `path`, creating it on first use. Concurrent first calls
/// agree: the ID is written to a private temporary file, synced, and then
/// linked into place, which fails if another process got there first, so the
/// file is never seen half-written. An empty file (left by an older
/// version's crash between create and write) is replaced by one process,
/// whose ID the others then read.
///
/// On Windows a file being deleted while another start still has it open is
/// "delete pending": until the last handle closes, opening, linking or
/// removing that path fails with access denied. That window is brief, so
/// those errors are retried for up to [`STALE_LOCK`] before being returned.
pub fn load_or_create(path: &Path) -> io::Result<String> {
    retry_transient(
        || load_or_create_once(path),
        is_transient,
        STALE_LOCK,
        RETRY_STEP,
    )
}

fn load_or_create_once(path: &Path) -> io::Result<String> {
    if let Some(id) = read(path)? {
        return Ok(id);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match publish(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match read(path)? {
            Some(id) => Ok(id),
            None => repair(path),
        },
        other => other,
    }
}

/// Replaces an empty `path`. One process repairs it, under a lock file;
/// the others wait for its ID, so every first start agrees. A lock older
/// than [`STALE_LOCK`] is from a crashed repair and is taken over.
fn repair(path: &Path) -> io::Result<String> {
    let lock = path.with_extension("lock");
    for _ in 0..2 {
        match crate::private_fs::create_new_private_file(&lock) {
            Ok(_) => {
                let repaired = (|| {
                    if let Some(id) = read(path)? {
                        return Ok(id);
                    }
                    match std::fs::remove_file(path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                    }
                    // A start that found no file may link its ID first:
                    // that one is the ID.
                    match publish(path) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => read(path)?
                            .ok_or_else(|| {
                                io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "install id file is empty",
                                )
                            }),
                        other => other,
                    }
                })();
                let _ = std::fs::remove_file(&lock);
                return repaired;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let deadline = std::time::Instant::now() + STALE_LOCK;
                while std::time::Instant::now() < deadline {
                    if let Some(id) = read(path)? {
                        return Ok(id);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let _ = std::fs::remove_file(&lock);
            }
            Err(e) => return Err(e),
        }
    }
    read(path)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "install id file is empty"))
}

/// How long a repair may hold its lock before another start takes over.
const STALE_LOCK: std::time::Duration = std::time::Duration::from_secs(2);

/// The pause between attempts while a transient error clears.
const RETRY_STEP: std::time::Duration = std::time::Duration::from_millis(10);

/// Whether `error` is the brief Windows delete-pending state on the install
/// ID path, which clears once the other starts close their handles. Never
/// on other platforms, where access denied is a real permissions problem.
fn is_transient(error: &io::Error) -> bool {
    cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied
}

/// Runs `op` until it succeeds, fails with an error `transient` rejects, or
/// `budget` has passed, sleeping `step` between attempts. The last error is
/// returned when the budget runs out.
fn retry_transient<T>(
    mut op: impl FnMut() -> io::Result<T>,
    transient: impl Fn(&io::Error) -> bool,
    budget: std::time::Duration,
    step: std::time::Duration,
) -> io::Result<T> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        match op() {
            Err(e) if transient(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(step);
            }
            other => return other,
        }
    }
}

/// Writes a new ID beside `path` and links it to `path` (never replacing).
fn publish(path: &Path) -> io::Result<String> {
    let id = generate();
    let temporary = path.with_extension(format!("tmp-{}", generate()));
    let write = |at: &Path| -> io::Result<()> {
        let mut file = crate::private_fs::create_new_private_file(at)?;
        file.write_all(format!("{id}\n").as_bytes())?;
        file.sync_all()
    };
    let linked = write(&temporary).and_then(|()| std::fs::hard_link(&temporary, path));
    let _ = std::fs::remove_file(&temporary);
    match linked {
        Ok(()) => Ok(id),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        // A delete-pending path (Windows) is retried by the caller: writing in
        // place once it clears would let others read it half-written.
        Err(e) if is_transient(&e) => Err(e),
        // No hard links here (FAT, some network mounts): create in place.
        Err(_) => write(path).map(|()| id),
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let mut text = String::new();
    match std::fs::File::open(path) {
        Ok(mut file) => {
            file.read_to_string(&mut text)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let id = text.trim();
    if id.is_empty() {
        return Ok(None);
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "install id file holds an invalid id",
        ));
    }
    Ok(Some(id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_empty_install_id_file_should_replace_it_once_and_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        std::fs::write(&path, b"").unwrap();
        let id = load_or_create(&path).unwrap();
        assert!(!id.is_empty());
        assert_eq!(load_or_create(&path).unwrap(), id);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temporary file is left behind");
    }

    #[test]
    fn given_concurrent_starts_on_an_empty_file_should_agree() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        std::fs::write(&path, b"").unwrap();
        let ids: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| load_or_create(&path).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(ids.iter().all(|id| id == &ids[0]), "{ids:?}");
        assert_eq!(load_or_create(&path).unwrap(), ids[0]);
    }

    #[test]
    fn given_no_file_should_create_an_id_once_and_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        let first = load_or_create(&path).unwrap();
        assert_eq!(first.len(), 36);
        assert_eq!(load_or_create(&path).unwrap(), first);
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), first);
    }

    #[test]
    fn given_concurrent_first_calls_should_agree() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(&dir.path().join("nested"));
        let ids: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| load_or_create(&path).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(ids.iter().all(|id| id == &ids[0]));
    }

    /// Holds `path` delete-pending, as a start that removed the empty file
    /// leaves it while another start still has it open: classic (non-POSIX)
    /// delete disposition keeps the name until the last handle closes, and
    /// every open, link or delete of the name fails with access denied.
    #[cfg(windows)]
    fn hold_delete_pending(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FileDispositionInfo, SetFileInformationByHandle,
        };
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(path)
            .unwrap();
        let info = FILE_DISPOSITION_INFO {
            DeleteFile: u8::from(true),
        };
        // SAFETY: the handle is open for the call, and `info` is a valid
        // FILE_DISPOSITION_INFO of the size passed.
        let marked = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const info).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        assert_ne!(marked, 0, "{}", io::Error::last_os_error());
        file
    }

    /// MESH-ISSUE.21: concurrent first starts on Windows failed with "Access is
    /// denied" when one start removed the empty file another still had open.
    #[cfg(windows)]
    #[test]
    fn given_a_delete_pending_install_id_should_wait_for_it_to_clear() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        std::fs::write(&path, b"").unwrap();
        let pending = hold_delete_pending(&path);
        assert_eq!(
            std::fs::File::open(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied,
            "the path is delete-pending"
        );
        let id = std::thread::scope(|scope| {
            let start = scope.spawn(|| load_or_create(&path));
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(pending);
            start.join().unwrap()
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), id);
        assert_eq!(load_or_create(&path).unwrap(), id);
    }

    fn denied() -> io::Error {
        io::Error::from(io::ErrorKind::PermissionDenied)
    }

    const STEP: std::time::Duration = std::time::Duration::from_millis(1);

    #[test]
    fn given_a_transient_error_that_clears_should_retry_until_it_succeeds() {
        let mut attempts = 0;
        let result = retry_transient(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(denied())
                } else {
                    Ok(attempts)
                }
            },
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            std::time::Duration::from_secs(2),
            STEP,
        );
        assert_eq!(result.unwrap(), 3);
    }

    #[test]
    fn given_a_transient_error_that_persists_should_return_it_after_the_budget() {
        let mut attempts = 0;
        let result: io::Result<()> = retry_transient(
            || {
                attempts += 1;
                Err(denied())
            },
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            std::time::Duration::from_millis(20),
            STEP,
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(attempts > 1);
    }

    #[test]
    fn given_an_error_that_is_not_transient_should_return_it_at_once() {
        let mut attempts = 0;
        let result: io::Result<()> = retry_transient(
            || {
                attempts += 1;
                Err(io::Error::from(io::ErrorKind::InvalidData))
            },
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            std::time::Duration::from_secs(2),
            STEP,
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn given_access_denied_off_windows_should_not_be_transient() {
        assert_eq!(is_transient(&denied()), cfg!(windows));
        assert!(!is_transient(&io::Error::from(io::ErrorKind::NotFound)));
    }

    #[test]
    fn given_a_corrupt_file_should_refuse_rather_than_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        std::fs::write(&path, "not/an id\n").unwrap();
        assert!(load_or_create(&path).is_err());
    }
}
