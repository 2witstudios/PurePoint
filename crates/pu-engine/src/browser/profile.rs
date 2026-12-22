//! The machine browser's profile, and the one-time move to it from a profile per project.
//!
//! Everything lives in `~/.pu/browser`: the profile in `profile/`, and beside it
//! `profile.lock`, which the owning daemon holds. The lock is outside the profile so that
//! adopting an old one is a single rename.
//!
//! Older versions kept a profile for each project in `profiles/`. [`adopt`] makes the most
//! recently used one the shared profile and deletes the others. The rename is the only
//! step that decides anything: before it nothing has changed, and after it `profile/`
//! exists, so a later run only finishes the deleting. It can therefore stop anywhere.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The shared profile's directory, for the daemon on the default socket.
pub const SHARED: &str = "profile";
/// Where a profile per project used to be.
const OLD: &str = "profiles";
/// Held, inside an old profile, by the daemon using it.
const OLD_LOCK: &str = ".pu-daemon.lock";

/// The profile a daemon on `socket` uses. Only the one on the default socket gets the
/// shared profile: a development daemon has its own, and never blocks the real one.
pub fn name_for_socket(socket: &Path, default_socket: Option<&Path>) -> String {
    // `--socket` may be relative, or go through `..` or a link: two folders' `dev.sock` are
    // two daemons, and one folder's is one however it is written.
    let absolute = |path: &Path| {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let folder = path.parent().map(pu_core::canon::canonicalize);
        match (folder, path.file_name()) {
            (Some(Ok(folder)), Some(name)) => folder.join(name),
            _ => path,
        }
    };
    let socket = absolute(socket);
    if default_socket.is_some_and(|default| pu_core::canon::same_path(&socket, absolute(default))) {
        return SHARED.into();
    }
    // FNV-1a: `DefaultHasher` may change between releases.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in pu_core::canon::normalize(&socket)
        .as_os_str()
        .as_encoded_bytes()
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{SHARED}-{hash:016x}")
}

#[derive(Debug, thiserror::Error)]
pub enum AdoptError {
    /// The profile to adopt is in use, so nothing was adopted or deleted.
    #[error("{} is in use by another PurePoint daemon or browser; stop it and try again", .0.display())]
    Held(PathBuf),
    #[error("{}: {error}", .path.display())]
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> AdoptError {
    let path = path.to_path_buf();
    move |error| AdoptError::Io { path, error }
}

/// Whether there are old profiles to adopt or finish deleting.
pub fn has_old(base: &Path) -> bool {
    base.join(OLD).symlink_metadata().is_ok()
}

/// Makes the newest old profile the shared one and deletes the rest. The caller holds the
/// shared profile's lock. An old profile still in use is not deleted; a later run is.
pub fn adopt(base: &Path) -> Result<(), AdoptError> {
    adopt_in_steps(base, &mut |_| Ok(()))
}

/// [`adopt`], calling `step` before each change (tests stop it there).
fn adopt_in_steps(
    base: &Path,
    step: &mut dyn FnMut(&str) -> std::io::Result<()>,
) -> Result<(), AdoptError> {
    let old = base.join(OLD);
    let Ok(metadata) = old.symlink_metadata() else {
        return Ok(());
    };
    if !metadata.is_dir() {
        // A link (or a stray file) is removed, and what it points at is left alone.
        tracing::warn!(path = %old.display(), "not a folder of browser profiles; removing the link only");
        return remove_entry(&old).map_err(io_error(&old));
    }
    let shared = base.join(SHARED);
    if shared.symlink_metadata().is_err()
        && let Some(newest) = newest_profile(&old).map_err(io_error(&old))?
    {
        let hold = Hold::take(&newest)?;
        step("adopt").map_err(io_error(&newest))?;
        // Windows does not rename a folder with a file open in it.
        #[cfg(windows)]
        drop(hold);
        std::fs::rename(&newest, &shared).map_err(|error| match error.kind() {
            std::io::ErrorKind::PermissionDenied if cfg!(windows) => {
                AdoptError::Held(newest.clone())
            }
            _ => io_error(&newest)(error),
        })?;
        #[cfg(unix)]
        drop(hold);
        let _ = std::fs::remove_file(shared.join(OLD_LOCK));
        tracing::info!(profile = %newest.display(), "this project's browser logins are now shared by every project");
    }
    // The rename is on disk before anything is deleted, so a power cut cannot lose both. An
    // earlier run may have stopped between the two, so this one does not take it for granted.
    pu_core::private_fs::sync_dir(base).map_err(io_error(base))?;
    for entry in std::fs::read_dir(&old).map_err(io_error(&old))? {
        let path = entry.map_err(io_error(&old))?.path();
        step("delete").map_err(io_error(&path))?;
        if let Err(error) = delete_old(&path) {
            tracing::warn!(%error, "kept an old browser profile; it is deleted at a later start");
        }
    }
    step("finish").map_err(io_error(&old))?;
    // Fails while a profile was kept: the next start finishes it.
    let _ = std::fs::remove_dir(&old);
    Ok(())
}

fn delete_old(path: &Path) -> Result<(), AdoptError> {
    let metadata = path.symlink_metadata().map_err(io_error(path))?;
    if !metadata.is_dir() {
        return remove_entry(path).map_err(io_error(path));
    }
    let hold = Hold::take(path)?;
    #[cfg(windows)]
    drop(hold);
    // `remove_dir_all` removes links inside, never what they point at.
    std::fs::remove_dir_all(path).map_err(io_error(path))?;
    #[cfg(unix)]
    drop(hold);
    tracing::info!(profile = %path.display(), "deleted an old browser profile");
    Ok(())
}

/// Removes a file or a link itself. Windows removes a link to a folder as a folder.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|error| std::fs::remove_dir(path).map_err(|_| error))
}

/// The old profile whose cookies changed last: the one the person signed in to most
/// recently. None if no profile has any, so there is nothing to keep.
fn newest_profile(old: &Path) -> std::io::Result<Option<PathBuf>> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(old)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if let Some(used) = last_signed_in(&path)
            && newest.as_ref().is_none_or(|(best, _)| used > *best)
        {
            newest = Some((used, path));
        }
    }
    Ok(newest.map(|(_, path)| path))
}

fn last_signed_in(profile: &Path) -> Option<SystemTime> {
    [
        &["Default", "Network", "Cookies"][..],
        &["Default", "Cookies"][..],
    ]
    .iter()
    .filter_map(|parts| {
        let (file, folders) = parts.split_last()?;
        let mut path = profile.to_path_buf();
        for folder in folders {
            path.push(folder);
            if !path.symlink_metadata().ok()?.is_dir() {
                return None; // never through a link
            }
        }
        let metadata = path.join(file).symlink_metadata().ok()?;
        metadata.is_file().then(|| metadata.modified().ok())?
    })
    .max()
}

/// An old profile nobody else is using, kept that way until dropped.
struct Hold {
    _lock: Option<std::fs::File>,
}

impl Hold {
    fn take(profile: &Path) -> Result<Self, AdoptError> {
        let path = profile.join(OLD_LOCK);
        // Missing when a delete was cut short, or no daemon ever ran on the profile.
        let lock = match path.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => {
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .map_err(io_error(&path))?;
                match fs4::FileExt::try_lock(&file) {
                    Ok(()) => Some(file),
                    Err(fs4::TryLockError::WouldBlock) => {
                        return Err(AdoptError::Held(profile.to_path_buf()));
                    }
                    Err(fs4::TryLockError::Error(error)) => return Err(io_error(&path)(error)),
                }
            }
            _ => None,
        };
        if browser_is_running(profile) {
            return Err(AdoptError::Held(profile.to_path_buf()));
        }
        Ok(Self { _lock: lock })
    }
}

/// Whether a Chromium still has the profile open: its daemon may have been killed a
/// moment ago. It listens on the socket `SingletonSocket` points at for as long as it
/// lives, which, unlike the process id in `SingletonLock`, cannot be another program's.
#[cfg(unix)]
fn browser_is_running(profile: &Path) -> bool {
    std::fs::read_link(profile.join("SingletonSocket"))
        .is_ok_and(|socket| std::os::unix::net::UnixStream::connect(socket).is_ok())
}

/// Chromium keeps `lockfile` open, and deletes it as it closes.
#[cfg(windows)]
fn browser_is_running(profile: &Path) -> bool {
    match std::fs::OpenOptions::new()
        .write(true)
        .open(profile.join("lockfile"))
    {
        Ok(_) => false,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    /// A made-up old profile whose cookies were written `age` seconds ago.
    fn old_profile(base: &Path, name: &str, age: Option<u64>) -> PathBuf {
        let profile = base.join(OLD).join(name);
        let network = profile.join("Default/Network");
        std::fs::create_dir_all(&network).unwrap();
        std::fs::write(profile.join("name"), name).unwrap();
        std::fs::write(profile.join(OLD_LOCK), "").unwrap();
        if let Some(age) = age {
            std::fs::write(profile.join(super::super::session_cookies::FILE), name).unwrap();
            let cookies = network.join("Cookies");
            std::fs::write(&cookies, name).unwrap();
            for file in [cookies, profile.join(super::super::session_cookies::FILE)] {
                std::fs::File::options()
                    .write(true)
                    .open(file)
                    .unwrap()
                    .set_modified(SystemTime::now() - Duration::from_secs(age))
                    .unwrap();
            }
        }
        profile
    }

    fn three_profiles() -> TempDir {
        let base = TempDir::new().unwrap();
        old_profile(base.path(), "old", Some(5000));
        old_profile(base.path(), "newest", Some(10));
        old_profile(base.path(), "never", None);
        base
    }

    fn adopted(base: &Path) -> Option<String> {
        std::fs::read_to_string(base.join(SHARED).join("name")).ok()
    }

    // BSI-5
    #[test]
    fn given_old_profiles_should_adopt_the_newest_with_its_session_cookies_and_delete_the_rest() {
        let base = three_profiles();
        adopt(base.path()).unwrap();
        assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
        let session = base
            .path()
            .join(SHARED)
            .join(super::super::session_cookies::FILE);
        assert_eq!(std::fs::read_to_string(session).unwrap(), "newest");
        assert!(!has_old(base.path()));
        // Once: a later start has nothing to do.
        adopt(base.path()).unwrap();
        assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
    }

    // BSI-5
    #[test]
    fn given_an_interruption_at_any_step_should_finish_at_the_next_start() {
        // adopt, one delete for each other profile, finish.
        for stop_at in 0..4 {
            let base = three_profiles();
            let mut steps = 0;
            let stopped = adopt_in_steps(base.path(), &mut |_| {
                steps += 1;
                if steps > stop_at {
                    return Err(std::io::Error::other("stopped"));
                }
                Ok(())
            });
            assert!(stopped.is_err(), "step {stop_at}");
            // The newest profile is always whole, in one place or the other.
            let waiting = base.path().join(OLD).join("newest");
            assert_ne!(
                adopted(base.path()).is_some(),
                waiting.exists(),
                "step {stop_at}"
            );
            if stop_at == 0 {
                assert_eq!(std::fs::read_dir(base.path().join(OLD)).unwrap().count(), 3);
            }
            adopt(base.path()).unwrap();
            assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
            assert!(!has_old(base.path()), "step {stop_at}");
        }
    }

    // BSI-5
    #[test]
    fn given_a_delete_cut_short_should_never_adopt_what_is_left_of_it() {
        let base = three_profiles();
        std::fs::rename(
            base.path().join(OLD).join("newest"),
            base.path().join(SHARED),
        )
        .unwrap();
        let half = base.path().join(OLD).join("old");
        std::fs::remove_file(half.join(OLD_LOCK)).unwrap();
        std::fs::remove_file(half.join("name")).unwrap();
        adopt(base.path()).unwrap();
        assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
        assert!(!has_old(base.path()));
    }

    // BSI-5
    #[test]
    fn given_no_profile_ever_signed_in_to_should_delete_them_and_adopt_none() {
        let base = TempDir::new().unwrap();
        old_profile(base.path(), "never", None);
        old_profile(base.path(), "empty", None);
        adopt(base.path()).unwrap();
        assert!(!has_old(base.path()));
        assert!(!base.path().join(SHARED).exists());
    }

    // BSI-5
    #[test]
    fn given_the_newest_profile_in_use_should_change_nothing_until_it_is_free() {
        let base = three_profiles();
        let newest = base.path().join(OLD).join("newest");
        let daemon = std::fs::File::options()
            .write(true)
            .open(newest.join(OLD_LOCK))
            .unwrap();
        fs4::FileExt::try_lock(&daemon).unwrap();
        assert!(matches!(adopt(base.path()), Err(AdoptError::Held(path)) if path == newest));
        assert_eq!(std::fs::read_dir(base.path().join(OLD)).unwrap().count(), 3);
        assert!(!base.path().join(SHARED).exists());
        drop(daemon);
        // A process a sibling test forks can hold a copy of the lock until it execs.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while adopt(base.path()).is_err() {
            assert!(std::time::Instant::now() < deadline, "still held");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
    }

    // BSI-5
    #[test]
    fn given_another_old_profile_in_use_should_keep_only_that_one_for_later() {
        let base = three_profiles();
        let held = base.path().join(OLD).join("old");
        let daemon = std::fs::File::options()
            .write(true)
            .open(held.join(OLD_LOCK))
            .unwrap();
        fs4::FileExt::try_lock(&daemon).unwrap();
        adopt(base.path()).unwrap();
        assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
        assert!(held.join("name").exists());
        assert!(!base.path().join(OLD).join("never").exists());
    }

    // BSI-5: a daemon was killed, and its Chromium is still on its way out.
    #[cfg(unix)]
    #[test]
    fn given_a_browser_still_running_on_the_newest_profile_should_wait_for_it() {
        let base = three_profiles();
        let newest = base.path().join(OLD).join("newest");
        let sockets = tempfile::Builder::new().prefix("pu").tempdir().unwrap();
        let socket = sockets.path().join("s");
        let browser = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        std::os::unix::fs::symlink(&socket, newest.join("SingletonSocket")).unwrap();
        assert!(matches!(adopt(base.path()), Err(AdoptError::Held(_))));
        drop(browser);
        adopt(base.path()).unwrap();
        assert_eq!(adopted(base.path()).as_deref(), Some("newest"));
    }

    // BSI-5
    #[cfg(unix)]
    #[test]
    fn given_links_should_never_follow_them() {
        let elsewhere = TempDir::new().unwrap();
        let precious = elsewhere.path().join("precious");
        std::fs::create_dir_all(precious.join("Default/Network")).unwrap();
        std::fs::write(precious.join("Default/Network/Cookies"), "now").unwrap();
        let base = TempDir::new().unwrap();
        let old = old_profile(base.path(), "old", Some(5000));
        std::os::unix::fs::symlink(&precious, base.path().join(OLD).join("linked")).unwrap();
        std::os::unix::fs::symlink(&precious, old.join("inside")).unwrap();
        let other = old_profile(base.path(), "other", Some(9000));
        std::os::unix::fs::symlink(&precious, other.join("inside")).unwrap();
        adopt(base.path()).unwrap();
        assert_eq!(adopted(base.path()).as_deref(), Some("old"));
        assert!(!has_old(base.path()));
        assert!(precious.join("Default/Network/Cookies").exists());

        // The whole folder being a link: only the link goes.
        let base = TempDir::new().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), base.path().join(OLD)).unwrap();
        adopt(base.path()).unwrap();
        assert!(!has_old(base.path()) && !base.path().join(SHARED).exists());
        assert!(precious.join("Default/Network/Cookies").exists());
    }

    // BSI-1
    #[test]
    fn given_a_custom_socket_should_use_a_profile_of_its_own() {
        let default = Path::new("/home/u/.pu/daemon.sock");
        assert_eq!(name_for_socket(default, Some(default)), "profile");
        let dev = name_for_socket(Path::new("/tmp/dev.sock"), Some(default));
        assert!(dev.starts_with("profile-") && dev.len() == "profile-".len() + 16);
        assert_eq!(
            dev,
            name_for_socket(Path::new("/tmp/dev.sock"), Some(default))
        );
        assert_ne!(
            dev,
            name_for_socket(Path::new("/tmp/two.sock"), Some(default))
        );
        // However the path is spelled, it is the same daemon.
        let here = std::env::current_dir().unwrap().join("dev.sock");
        let relative = Path::new("dev.sock");
        assert_eq!(name_for_socket(relative, Some(&here)), "profile");
        assert_eq!(
            name_for_socket(relative, Some(default)),
            name_for_socket(&here, Some(default))
        );
        assert_eq!(
            name_for_socket(Path::new("src/../dev.sock"), Some(&here)),
            "profile"
        );
    }
}
