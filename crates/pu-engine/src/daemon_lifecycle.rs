use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use nix::sys::signal;
#[cfg(unix)]
use nix::unistd::Pid;

/// The exclusive lock that makes a pu-engine the one daemon for its socket.
///
/// Held for the life of the process. The kernel drops it however the process
/// dies, so a crashed daemon never leaves a stale lock behind.
pub struct DaemonLock {
    /// Locked with `flock` (Unix) or `LockFileEx` (Windows) through fs4;
    /// see `Drop` for how it is released.
    file: File,
}

impl Drop for DaemonLock {
    /// Unlocks rather than only closing: a child between fork and exec holds
    /// the same open file, and would keep the lock from a restarted daemon.
    fn drop(&mut self) {
        if let Err(error) = fs4::FileExt::unlock(&self.file) {
            tracing::warn!("can't release the daemon lock: {error}");
        }
    }
}

/// Lock file guarding `socket_path` (`daemon.sock` -> `daemon.sock.lock`).
pub fn lock_path_for(socket_path: &Path) -> PathBuf {
    sibling_path(socket_path, "lock")
}

/// PID file for the daemon on `socket_path` (`daemon.sock` -> `daemon.sock.pid`).
pub fn pid_path_for(socket_path: &Path) -> PathBuf {
    sibling_path(socket_path, "pid")
}

/// `<socket>.<ext>`: appending to the full path keeps the mapping one-to-one,
/// so distinct sockets (`pu.sock`, `pu.test`, `daemon`) never share a lock or
/// PID file.
fn sibling_path(socket_path: &Path, ext: &str) -> PathBuf {
    let mut name = socket_path.as_os_str().to_owned();
    name.push(".");
    name.push(ext);
    PathBuf::from(name)
}

/// Create the directory that holds `socket_path`, missing parents at mode 0700.
///
/// When that directory is the global `~/.pu`, it also holds the registry,
/// config and logs, so it is forced to 0700 (repairing a group- or
/// other-accessible one), and a `~/.pu` owned by another user is refused.
/// Other existing directories are left as they are; the socket itself is
/// owner-only either way.
///
/// Windows: "mode 0700" is the owner-only protected DACL of
/// `pu_core::private_fs`, and "owned by another user" is an owner SID that
/// is neither this user nor SYSTEM/Administrators.
#[cfg(windows)]
pub fn prepare_socket_dir(socket_path: &Path, global_dir: Option<&Path>) -> std::io::Result<()> {
    use pu_core::private_fs;
    let Some(dir) = socket_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
    else {
        return Ok(());
    };
    if global_dir != Some(dir) {
        if !dir.exists() {
            private_fs::create_private_dir(dir)?;
        }
        return Ok(());
    }
    // Rewriting the DACL needs WRITE_DAC, which only the owner holds by
    // default; the check then refuses a directory owned by someone else.
    private_fs::create_private_dir(dir)?;
    private_fs::check_private(dir)
}

/// Create the directory that holds `socket_path`, missing parents at mode 0700.
///
/// When that directory is the global `~/.pu`, it also holds the registry,
/// config and logs, so it is forced to 0700 (repairing a group- or
/// other-accessible one), and a `~/.pu` owned by another user is refused.
/// Other existing directories are left as they are; the socket itself is
/// owner-only either way.
#[cfg(unix)]
pub fn prepare_socket_dir(socket_path: &Path, global_dir: Option<&Path>) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let Some(dir) = socket_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
    else {
        return Ok(());
    };
    if global_dir != Some(dir) {
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        return Ok(());
    }
    match std::fs::metadata(dir) {
        // SAFETY: geteuid has no preconditions and cannot fail.
        Ok(meta) if meta.uid() != unsafe { libc::geteuid() } => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{} is owned by another user", dir.display()),
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    pu_core::private_fs::create_private_dir(dir)
}

/// How long the lock is waited for while no live daemon is known to hold it.
#[cfg(unix)]
const DEAD_HOLDER_WAIT: Duration = Duration::from_secs(10);

/// Take the daemon lock for `socket_path`.
///
/// Returns `Ok(None)` when another live daemon already holds it. Every daemon
/// must hold this before touching the socket: binding unlinks the existing
/// socket file, so a second daemon would otherwise steal the path and orphan
/// every agent the first one is running.
///
/// A daemon that crashed or was killed while starting a program leaves the
/// lock with that program until it runs. That is waited for: taken for a live
/// daemon, this one would exit as if all were well, and launchd or systemd
/// would leave the machine without one.
#[cfg(unix)]
pub fn acquire_daemon_lock(socket_path: &Path) -> Result<Option<DaemonLock>, std::io::Error> {
    acquire_daemon_lock_within(socket_path, DEAD_HOLDER_WAIT, is_live_daemon)
}

/// Windows: no program inherits the lock's handle, so whoever holds it is a
/// live daemon.
#[cfg(windows)]
pub fn acquire_daemon_lock(socket_path: &Path) -> Result<Option<DaemonLock>, std::io::Error> {
    try_acquire_daemon_lock(socket_path)
}

#[cfg(unix)]
fn acquire_daemon_lock_within(
    socket_path: &Path,
    wait: Duration,
    is_live: impl Fn(u32) -> bool,
) -> Result<Option<DaemonLock>, std::io::Error> {
    let pid_path = pid_path_for(socket_path);
    let started = Instant::now();
    loop {
        if let Some(lock) = try_acquire_daemon_lock(socket_path)? {
            return Ok(Some(lock));
        }
        // Read each time: another replacement may take the lock first, and
        // names itself here a moment later.
        let named = read_pid_file(&pid_path)?;
        if named.is_some_and(&is_live) {
            return Ok(None);
        }
        if started.elapsed() >= wait {
            let last = named.map_or("no daemon is named".into(), |pid| {
                format!("the last daemon ({pid}) is gone")
            });
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("{last}, but another process still holds the lock"),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether `pid` is a running daemon, not a program given its PID since.
#[cfg(unix)]
fn is_live_daemon(pid: u32) -> bool {
    is_process_alive(pid)
        && match crate::os::process_command(pid) {
            Some(command) => is_daemon_command(&command),
            // Gone since, or it can't be told: then it counts.
            None => is_process_alive(pid),
        }
}

/// Whether `command` runs `pu-engine` as a daemon. The path may have spaces.
#[cfg(unix)]
fn is_daemon_command(command: &str) -> bool {
    command.match_indices("pu-engine").any(|(at, _)| {
        let dir = &command[..at];
        let is_program = dir.is_empty()
            || dir.ends_with('/')
                && !dir.contains(" /")
                && (dir.starts_with('/') || !dir.contains(' '));
        let mut words = command[at..].split(' ');
        is_program
            && words.next() == Some("pu-engine")
            && !matches!(words.next(), Some("guardian" | "responsible-exec"))
    })
}

/// Take the lock if it is free now.
fn try_acquire_daemon_lock(socket_path: &Path) -> Result<Option<DaemonLock>, std::io::Error> {
    let file = open_lock_file(&lock_path_for(socket_path))?;
    match fs4::FileExt::try_lock(&file) {
        Ok(()) => Ok(Some(DaemonLock { file })),
        Err(fs4::TryLockError::WouldBlock) => Ok(None),
        Err(fs4::TryLockError::Error(e)) => Err(e),
    }
}

/// Opens (creating, owner-only) the daemon lock file. On Unix it must be a
/// regular file this user owns, reached without following a symlink; anything
/// else there is refused and left as it is (MESH-LOCAL).
#[cfg(unix)]
fn open_lock_file(path: &Path) -> Result<File, std::io::Error> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| refuse_symlink(e, path))?;
    let meta = file.metadata()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a regular file owned by this user",
                path.display()
            ),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_lock_file(path: &Path) -> Result<File, std::io::Error> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

/// `O_NOFOLLOW` reports a symlink as ELOOP; say what was refused.
#[cfg(unix)]
fn refuse_symlink(error: std::io::Error, path: &Path) -> std::io::Error {
    if error.raw_os_error() == Some(libc::ELOOP) {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing to follow the symlink at {}", path.display()),
        )
    } else {
        error
    }
}

/// Record this process as the daemon. Only call while holding the
/// [`DaemonLock`]: any existing PID file is then stale and is replaced. The
/// new file is written owner-only under a name of its own (never through an
/// existing entry) and renamed into place, which replaces a symlink at `path`
/// without touching what it points to.
pub fn claim_pid_file(path: &Path) -> Result<(), std::io::Error> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    {
        let mut file = pu_core::private_fs::create_new_private_file(&tmp)?;
        writeln!(file, "{}", std::process::id())?;
        file.sync_all()?;
    }
    pu_core::fs_retry::rename(&tmp, path)
}

pub fn read_pid_file(path: &Path) -> Result<Option<u32>, std::io::Error> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(content.trim().parse().ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Remove the PID file and socket on shutdown, but only if the PID file still
/// names this process: a successor daemon may already own both paths.
///
/// Only this daemon's own kinds of entry are removed: on Unix the PID file must
/// be a regular file and the socket a socket, both owned by this user. Anything
/// else at those paths is left alone (MESH-LOCAL). The daemon lock is still
/// held here, so no successor can have bound a socket yet.
pub fn cleanup_files(pid_path: &Path, socket_path: &Path) {
    if !matches!(read_pid_file(pid_path), Ok(Some(pid)) if pid == std::process::id()) {
        return;
    }
    if owned_entry(pid_path, EntryKind::File) {
        let _ = pu_core::fs_retry::remove_file(pid_path);
    }
    if owned_entry(socket_path, EntryKind::Socket) {
        let _ = pu_core::fs_retry::remove_file(socket_path);
    }
}

#[derive(Clone, Copy)]
enum EntryKind {
    File,
    Socket,
}

/// Whether `path` itself (not a symlink's target) is that kind of entry and
/// owned by this user.
#[cfg(unix)]
fn owned_entry(path: &Path, kind: EntryKind) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let kind_matches = match kind {
        EntryKind::File => meta.file_type().is_file(),
        EntryKind::Socket => meta.file_type().is_socket(),
    };
    // SAFETY: geteuid has no preconditions and cannot fail.
    kind_matches && meta.uid() == unsafe { libc::geteuid() }
}

/// Windows: the "socket" path names a pipe and the files live in the private
/// `~/.pu`; behaviour is unchanged.
#[cfg(windows)]
fn owned_entry(_path: &Path, _kind: EntryKind) -> bool {
    true
}

/// Raise the open-file soft limit as far as the hard limit allows (capped, since
/// macOS reports RLIM_INFINITY but rejects soft limits above OPEN_MAX).
///
/// Windows has no descriptor limit for handles (the CRT's `_setmaxstdio`
/// only bounds C `FILE*` streams, which the daemon does not use): a no-op.
#[cfg(windows)]
pub fn raise_fd_limit() {}

/// Raise the open-file soft limit as far as the hard limit allows (capped, since
/// macOS reports RLIM_INFINITY but rejects soft limits above OPEN_MAX).
#[cfg(unix)]
pub fn raise_fd_limit() {
    use nix::sys::resource::{Resource, getrlimit, setrlimit};
    const TARGET: u64 = 10_240;
    let Ok((soft, hard)) = getrlimit(Resource::RLIMIT_NOFILE) else {
        return;
    };
    let want = hard.min(TARGET);
    if soft < want
        && let Err(e) = setrlimit(Resource::RLIMIT_NOFILE, want, hard)
    {
        tracing::warn!("failed to raise fd limit from {soft} to {want}: {e}");
    }
}

/// A process we may query that has not exited. Like `kill(pid, 0)` failing
/// with EPERM on Unix, a process this user cannot open counts as not alive.
#[cfg(windows)]
pub fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: OpenProcess has no preconditions; a null handle means failure.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code = 0u32;
    // SAFETY: handle is a live process handle we own and close once.
    let queried = unsafe { GetExitCodeProcess(handle, &mut code) } != 0;
    unsafe { CloseHandle(handle) };
    queried && code == STILL_ACTIVE as u32
}

/// Point stderr at `~/.pu/daemon.log` when the launcher passed no stderr
/// handle (a Run-value autostart). The daemon is GUI-subsystem, so it has no
/// console to fall back on; std and tracing look the handle up on every
/// write, so both follow the replacement.
#[cfg(windows)]
pub fn ensure_stderr_log() {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle};
    // SAFETY: GetStdHandle has no preconditions.
    let current = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if !current.is_null() && current != INVALID_HANDLE_VALUE {
        return;
    }
    let Ok(log_path) = pu_core::paths::daemon_log_path() else {
        return;
    };
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) else {
        return;
    };
    // Leaked on purpose: stderr stays open for the life of the process.
    let handle = file.into_raw_handle();
    // SAFETY: handle is a valid file handle that is never closed.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) };
}

/// Empty the daemon's log at `path` once, at the first start of a version that
/// does this, and say whether there was anything in it: what an older one wrote
/// can have a key in it that stood in the address of one of the person's tools
/// (HAND-ISSUE.3). A file beside it says that it is done, also where there was
/// nothing to empty. And only its owner may read the log. For the one daemon
/// that has the lock of this home.
///
/// It is emptied in place: who has it open to add to it, as this daemon's
/// stderr is, goes on doing so. Only a plain file with this one name is
/// touched, since anything else can be more than this log. Until it is one,
/// each start fails here.
pub fn renew_log(path: &Path) -> std::io::Result<bool> {
    let done = sibling_path(path, "renewed");
    // Nothing is emptied where that can't be known.
    let is_done = done.try_exists()?;
    let log = match open_plain(path) {
        // It isn't about the log of an older version any more.
        Err(_) if is_done => return Ok(false),
        log => log?,
    };
    // Whatever becomes of the rest. A failure is told at the end: it is no
    // reason not to empty the log.
    #[cfg(unix)]
    let kept_to_owner = log.as_ref().map_or(Ok(()), |log| {
        log.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
    });
    let mut emptied = false;
    if !is_done {
        // Made before anything is emptied: where it can't be, each start would
        // empty the log again. In its place only once that has worked.
        let new = sibling_path(path, "renewed.new");
        // Left by a start that ended in between.
        match std::fs::remove_file(&new) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut note = pu_core::private_fs::create_new_private_file(&new)?;
        note.write_all(b"PurePoint emptied daemon.log once, if an older version had written it. Without this file it does so again.\n")?;
        note.sync_all()?;
        drop(note);
        if let Some(log) = &log {
            emptied = log.metadata()?.len() > 0;
            log.set_len(0)?;
        }
        pu_core::fs_retry::rename(&new, &done)?;
    }
    #[cfg(unix)]
    kept_to_owner?;
    Ok(emptied)
}

/// The file at `path`, if there is one and it is a plain file with one name.
fn open_plain(path: &Path) -> std::io::Result<Option<File>> {
    let other = || std::io::Error::other("it is a link or no plain file, so it was left alone");
    match path.symlink_metadata() {
        Ok(it) if it.is_symlink() => return Err(other()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut options = OpenOptions::new();
    options.write(true);
    // It can have become a link by now, and a pipe would be waited for.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let log = options.open(path)?;
    let opened = log.metadata()?;
    #[cfg(unix)]
    let one_name = std::os::unix::fs::MetadataExt::nlink(&opened) == 1;
    #[cfg(windows)]
    let one_name = names(&log)? == 1;
    match opened.is_file() && one_name {
        true => Ok(Some(log)),
        false => Err(other()),
    }
}

/// How many names the open file has.
#[cfg(windows)]
fn names(file: &File) -> std::io::Result<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: the struct is plain integers, for which all zeroes is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is an open handle and `info` outlives the call.
    match unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } {
        0 => Err(std::io::Error::last_os_error()),
        _ => Ok(info.nNumberOfLinks),
    }
}

/// Block until process `pid` exits (returns at once if it already has or
/// cannot be opened): `--parent-pid` waits on the parent's handle.
#[cfg(windows)]
pub fn wait_for_process_exit(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_FAILED};
    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: OpenProcess has no preconditions; a null handle means failure.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return;
    }
    // SAFETY: handle is a live process handle we own and close once.
    let waited = unsafe { WaitForSingleObject(handle, INFINITE) };
    unsafe { CloseHandle(handle) };
    if waited == WAIT_FAILED {
        tracing::warn!(pid, "waiting on the parent process failed");
    }
}

#[cfg(unix)]
pub fn is_process_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    signal::kill(Pid::from_raw(raw), None).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// A folder with a daemon's log in it, and the file that says it was renewed.
    fn with_log(log: Option<&str>) -> (TempDir, PathBuf, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("daemon.log");
        if let Some(log) = log {
            std::fs::write(&path, log).unwrap();
        }
        let done = tmp.path().join("daemon.log.renewed");
        (tmp, path, done)
    }

    #[test]
    fn given_a_log_of_an_older_version_should_empty_it_once_and_leave_it_usable() {
        let (_tmp, path, done) = with_log(Some("error for url (https://x.com/?key=made-up)\n"));
        let read = || std::fs::read_to_string(&path).unwrap();
        // As the launcher opened it for this daemon.
        let mut held = OpenOptions::new().append(true).open(&path).unwrap();
        assert!(renew_log(&path).unwrap());
        assert!(done.exists());
        writeln!(held, "it goes on").unwrap();
        assert_eq!(read(), "it goes on\n");
        assert!(!renew_log(&path).unwrap());
        writeln!(held, "and on").unwrap();
        assert_eq!(read(), "it goes on\nand on\n");
        // As a log rotation cuts it, or makes a new one.
        for cut in ["and on\n", "a new one\n"] {
            std::fs::write(&path, cut).unwrap();
            assert!(!renew_log(&path).unwrap());
            assert_eq!(read(), cut);
        }
    }

    #[test]
    fn given_nothing_to_empty_should_never_empty_what_comes_later() {
        for log in [None, Some("")] {
            let (_tmp, path, done) = with_log(log);
            assert!(!renew_log(&path).unwrap());
            assert!(done.exists());
            assert_eq!(path.exists(), log.is_some());
            std::fs::write(&path, "later\n").unwrap();
            assert!(!renew_log(&path).unwrap());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "later\n");
        }
    }

    #[test]
    fn given_no_way_to_say_that_it_is_done_should_not_empty_the_log() {
        let (tmp, path, done) = with_log(Some("older\n"));
        std::fs::create_dir(tmp.path().join("daemon.log.renewed.new")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o644))
            .unwrap();
        assert!(renew_log(&path).is_err());
        assert!(!done.exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "older\n");
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600, "its owner's all the same");
    }

    #[test]
    fn given_a_start_that_ended_in_between_should_empty_the_log_all_the_same() {
        let (tmp, path, done) = with_log(Some("older\n"));
        std::fs::write(tmp.path().join("daemon.log.renewed.new"), "half").unwrap();
        assert!(renew_log(&path).unwrap());
        assert!(std::fs::read_to_string(&done).unwrap().contains("once"));
    }

    #[test]
    fn given_a_folder_in_the_logs_place_should_leave_it_alone() {
        let (_tmp, path, done) = with_log(None);
        std::fs::create_dir(&path).unwrap();
        assert!(renew_log(&path).is_err());
        assert!(!done.exists());
    }

    #[cfg(unix)]
    #[test]
    fn given_a_log_that_others_can_read_should_keep_it_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, path, _) = with_log(Some("older\n"));
        for _ in 0..2 {
            let shared = std::fs::Permissions::from_mode(0o644);
            std::fs::set_permissions(&path, shared).unwrap();
            renew_log(&path).unwrap();
            assert_eq!(mode(&path), 0o600);
        }
    }

    #[test]
    fn given_a_log_that_can_be_more_than_this_one_should_leave_it_alone() {
        let (tmp, path, done) = with_log(None);
        let other = tmp.path().join("other");
        std::fs::write(&other, "of several programs\n").unwrap();
        #[cfg(unix)]
        let rights = mode(&other);
        let links: &[fn(&Path, &Path) -> std::io::Result<()>] = &[
            #[cfg(unix)]
            |other, path| std::os::unix::fs::symlink(other, path),
            |other, path| std::fs::hard_link(other, path),
        ];
        for link in links {
            link(&other, &path).unwrap();
            let told = renew_log(&path).unwrap_err().to_string();
            assert!(told.contains("left alone"), "{told}");
            assert!(!done.exists(), "it is looked at again");
            let left = std::fs::read_to_string(&other).unwrap();
            assert_eq!(left, "of several programs\n");
            #[cfg(unix)]
            assert_eq!(mode(&other), rights);
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_a_log_that_is_a_pipe_should_not_wait_for_it() {
        let (_tmp, path, done) = with_log(None);
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(renew_log(&path)));
        let told = told.recv_timeout(Duration::from_secs(5));
        assert!(told.expect("it waits").is_err());
        assert!(!done.exists());
    }

    #[cfg(unix)]
    #[test]
    fn given_missing_global_dir_should_create_it_owner_only() {
        let tmp = TempDir::new().unwrap();
        let global = tmp.path().join(".pu");
        prepare_socket_dir(&global.join("daemon.sock"), Some(&global)).unwrap();
        assert_eq!(mode(&global), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn given_shared_global_dir_should_repair_it_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let global = tmp.path().join(".pu");
        for shared in [0o755, 0o775, 0o777] {
            std::fs::create_dir_all(&global).unwrap();
            std::fs::set_permissions(&global, std::fs::Permissions::from_mode(shared)).unwrap();
            prepare_socket_dir(&global.join("daemon.sock"), Some(&global)).unwrap();
            assert_eq!(mode(&global), 0o700, "from {shared:o}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_global_dir_owned_by_another_user_should_refuse() {
        // Any directory we do not own will do: `/` is root's (skip as root).
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = Path::new("/");
        let err = prepare_socket_dir(&root.join("daemon.sock"), Some(root)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn given_custom_socket_dir_should_create_missing_but_keep_existing_modes() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let global = tmp.path().join(".pu");
        let fresh = tmp.path().join("fresh");
        prepare_socket_dir(&fresh.join("pu.sock"), Some(&global)).unwrap();
        assert_eq!(mode(&fresh), 0o700);

        let existing = tmp.path().join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();
        prepare_socket_dir(&existing.join("pu.sock"), Some(&global)).unwrap();
        assert_eq!(mode(&existing), 0o755);
        assert!(!global.exists());
    }

    #[cfg(windows)]
    #[test]
    fn given_missing_or_shared_global_dir_should_make_it_private() {
        let tmp = TempDir::new().unwrap();
        let global = tmp.path().join(".pu");
        prepare_socket_dir(&global.join("daemon.sock"), Some(&global)).unwrap();
        pu_core::private_fs::check_private(&global).unwrap();
        pu_core::win_security::grant_for_test(&global, "WD").unwrap(); // Everyone
        assert!(pu_core::private_fs::check_private(&global).is_err());
        prepare_socket_dir(&global.join("daemon.sock"), Some(&global)).unwrap();
        pu_core::private_fs::check_private(&global).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn given_custom_socket_dir_should_create_missing_private_but_keep_existing() {
        let tmp = TempDir::new().unwrap();
        let global = tmp.path().join(".pu");
        let fresh = tmp.path().join("fresh");
        prepare_socket_dir(&fresh.join("pu.sock"), Some(&global)).unwrap();
        pu_core::private_fs::check_private(&fresh).unwrap();

        let existing = tmp.path().join("existing");
        std::fs::create_dir(&existing).unwrap();
        pu_core::win_security::grant_for_test(&existing, "WD").unwrap();
        prepare_socket_dir(&existing.join("pu.sock"), Some(&global)).unwrap();
        assert!(pu_core::private_fs::check_private(&existing).is_err());
        assert!(!global.exists());
    }

    #[test]
    fn given_claim_pid_file_should_contain_current_pid() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("daemon.pid");
        claim_pid_file(&path).unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        let pid: u32 = content.trim().parse().unwrap();
        assert_eq!(pid, std::process::id());
    }

    #[test]
    fn given_read_pid_file_should_return_pid() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("daemon.pid");
        std::fs::write(&path, "12345\n").unwrap();

        let pid = read_pid_file(&path).unwrap();
        assert_eq!(pid, Some(12345));
    }

    #[test]
    fn given_missing_pid_file_should_return_none() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("daemon.pid");
        let pid = read_pid_file(&path).unwrap();
        assert_eq!(pid, None);
    }

    #[test]
    fn given_cleanup_should_remove_own_pid_and_socket() {
        let tmp = TempDir::new().unwrap();
        let pid_path = tmp.path().join("daemon.pid");
        let sock_path = tmp.path().join("daemon.sock");
        claim_pid_file(&pid_path).unwrap();
        // A real socket on Unix: cleanup removes only a socket there.
        #[cfg(unix)]
        drop(std::os::unix::net::UnixListener::bind(&sock_path).unwrap());
        #[cfg(windows)]
        std::fs::write(&sock_path, "").unwrap();

        cleanup_files(&pid_path, &sock_path);

        assert!(!pid_path.exists());
        assert!(!sock_path.exists());
    }

    // --- MESH-LOCAL: only our own runtime artifacts ---------------------------

    #[cfg(unix)]
    #[test]
    fn given_cleanup_with_a_non_socket_at_the_socket_path_should_leave_it() {
        let tmp = TempDir::new().unwrap();
        let pid_path = tmp.path().join("daemon.sock.pid");
        let sock_path = tmp.path().join("daemon.sock");
        claim_pid_file(&pid_path).unwrap();
        std::fs::write(&sock_path, "someone else's file").unwrap();

        cleanup_files(&pid_path, &sock_path);

        assert!(!pid_path.exists(), "our pid file still goes");
        assert_eq!(
            std::fs::read_to_string(&sock_path).unwrap(),
            "someone else's file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn given_cleanup_with_a_symlinked_socket_path_should_touch_neither_end() {
        let tmp = TempDir::new().unwrap();
        let pid_path = tmp.path().join("daemon.sock.pid");
        let sock_path = tmp.path().join("daemon.sock");
        let target = tmp.path().join("target");
        claim_pid_file(&pid_path).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&target).unwrap());
        std::os::unix::fs::symlink(&target, &sock_path).unwrap();

        cleanup_files(&pid_path, &sock_path);

        assert!(std::fs::symlink_metadata(&sock_path).is_ok());
        assert!(std::fs::symlink_metadata(&target).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn given_a_symlink_at_the_lock_path_should_refuse_without_creating_its_target() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let target = tmp.path().join("victim");
        std::os::unix::fs::symlink(&target, lock_path_for(&sock)).unwrap();

        let error = try_acquire_daemon_lock(&sock).err().expect("must refuse");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!target.exists(), "the symlink target is not created");
    }

    #[cfg(unix)]
    #[test]
    fn given_a_new_lock_and_pid_file_should_be_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let _lock = try_acquire_daemon_lock(&sock).unwrap().unwrap();
        claim_pid_file(&pid_path_for(&sock)).unwrap();
        let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(lock_path_for(&sock)), 0o600);
        assert_eq!(mode(pid_path_for(&sock)), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn given_a_symlink_at_the_pid_path_should_replace_the_link_and_keep_its_target() {
        let tmp = TempDir::new().unwrap();
        let pid_path = tmp.path().join("daemon.sock.pid");
        let target = tmp.path().join("victim");
        std::fs::write(&target, "untouched").unwrap();
        std::os::unix::fs::symlink(&target, &pid_path).unwrap();

        claim_pid_file(&pid_path).unwrap();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        assert!(std::fs::symlink_metadata(&pid_path).unwrap().is_file());
        assert_eq!(read_pid_file(&pid_path).unwrap(), Some(std::process::id()));
    }

    #[test]
    fn given_cleanup_when_successor_owns_pid_file_should_leave_files() {
        let tmp = TempDir::new().unwrap();
        let pid_path = tmp.path().join("daemon.pid");
        let sock_path = tmp.path().join("daemon.sock");
        std::fs::write(&pid_path, "999999\n").unwrap();
        std::fs::write(&sock_path, "").unwrap();

        cleanup_files(&pid_path, &sock_path);

        assert!(pid_path.exists());
        assert!(sock_path.exists());
    }

    #[test]
    fn given_cleanup_with_missing_files_should_not_error() {
        let tmp = TempDir::new().unwrap();
        let pid_path = tmp.path().join("nonexistent.pid");
        let sock_path = tmp.path().join("nonexistent.sock");

        // Should not panic
        cleanup_files(&pid_path, &sock_path);
    }

    #[test]
    fn given_pid_should_check_if_process_alive() {
        // Current process is always alive
        let alive = is_process_alive(std::process::id());
        assert!(alive);
    }

    #[test]
    fn given_bogus_pid_should_report_not_alive() {
        // PID 99999999 is almost certainly not running
        let alive = is_process_alive(99999999);
        assert!(!alive);
    }

    #[test]
    fn given_claim_pid_file_should_replace_stale_pid() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("daemon.pid");
        std::fs::write(&path, "12345\n").unwrap();

        claim_pid_file(&path).unwrap();

        assert_eq!(read_pid_file(&path).unwrap(), Some(std::process::id()));
    }

    #[test]
    fn given_lock_held_should_refuse_second_daemon() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");

        let first = try_acquire_daemon_lock(&sock).unwrap();
        assert!(first.is_some());
        assert!(try_acquire_daemon_lock(&sock).unwrap().is_none());
    }

    /// The lock as a program a daemon was starting has it: the open file,
    /// and no `Drop` that unlocks.
    #[cfg(unix)]
    fn left_with_a_child(sock: &Path) -> File {
        let held = open_lock_file(&lock_path_for(sock)).unwrap();
        fs4::FileExt::try_lock(&held).unwrap();
        held
    }

    #[cfg(unix)]
    const GONE: u32 = 99999999;

    #[test]
    #[cfg(unix)]
    fn given_a_lock_no_live_daemon_holds_should_wait_for_it() {
        // Killed; its PID now another program's (this test); none recorded.
        for named in [Some(GONE), Some(std::process::id()), None] {
            let tmp = TempDir::new().unwrap();
            let sock = tmp.path().join("daemon.sock");
            let held = left_with_a_child(&sock);
            if let Some(pid) = named {
                std::fs::write(pid_path_for(&sock), pid.to_string()).unwrap();
            }
            let child = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            assert!(acquire_daemon_lock(&sock).unwrap().is_some(), "{named:?}");
            child.join().unwrap();
        }
    }

    #[test]
    #[cfg(unix)]
    fn given_another_replacement_took_the_lock_should_see_it_once_it_is_named() {
        for named in [Some(GONE), None] {
            let tmp = TempDir::new().unwrap();
            let sock = tmp.path().join("daemon.sock");
            let _other = try_acquire_daemon_lock(&sock).unwrap().unwrap();
            let pid_path = pid_path_for(&sock);
            if let Some(pid) = named {
                std::fs::write(&pid_path, pid.to_string()).unwrap();
            }
            let writer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                claim_pid_file(&pid_path).unwrap();
            });
            let me = std::process::id();
            let asked = Instant::now();
            let lock = acquire_daemon_lock_within(&sock, Duration::from_secs(30), |pid| pid == me);
            assert!(lock.unwrap().is_none(), "{named:?}");
            assert!(asked.elapsed() < Duration::from_secs(15));
            writer.join().unwrap();
        }
    }

    #[test]
    #[cfg(unix)]
    fn given_the_lock_never_comes_free_should_fail_and_say_who_held_it() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let _held = left_with_a_child(&sock);
        std::fs::write(pid_path_for(&sock), GONE.to_string()).unwrap();
        let ended = acquire_daemon_lock_within(&sock, Duration::from_millis(100), is_live_daemon);
        let error = ended.err().expect("a failure, not a running daemon");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("99999999"), "{error}");
    }

    #[test]
    #[cfg(unix)]
    fn given_a_command_should_tell_a_daemon_from_other_programs() {
        for daemon in [
            "pu-engine",
            "/usr/local/bin/pu-engine --socket /tmp/a b/daemon.sock",
            "/Applications/Pure Point.app/Contents/MacOS/pu-engine --managed",
            "target/debug/pu-engine --socket x",
            "/src/pu-engine/target/debug/pu-engine",
        ] {
            assert!(is_daemon_command(daemon), "{daemon}");
        }
        for other in [
            "",
            "/bin/bash -li -c env -0",
            "/usr/bin/vim /src/pu-engine",
            "tail -f pu-engine.log",
            "/src/pu-engine/run",
            "/usr/local/bin/pu-engine guardian --daemon-pid 7",
            "/usr/local/bin/pu-engine responsible-exec -- node",
        ] {
            assert!(!is_daemon_command(other), "{other}");
        }
    }

    #[test]
    fn given_lock_released_should_allow_next_daemon() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");

        drop(try_acquire_daemon_lock(&sock).unwrap());

        assert!(try_acquire_daemon_lock(&sock).unwrap().is_some());
    }

    #[test]
    fn given_a_forked_child_still_holding_the_lock_file_should_allow_next_daemon() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("daemon.sock");
        let lock = try_acquire_daemon_lock(&sock).unwrap().unwrap();
        // What a child has between fork and exec: the same open file.
        let _inherited = lock.file.try_clone().unwrap();

        drop(lock);

        assert!(try_acquire_daemon_lock(&sock).unwrap().is_some());
    }

    #[test]
    fn given_socket_path_should_derive_sibling_lock_and_pid_paths() {
        let sock = Path::new("/x/.pu/daemon.sock");
        assert_eq!(lock_path_for(sock), Path::new("/x/.pu/daemon.sock.lock"));
        assert_eq!(pid_path_for(sock), Path::new("/x/.pu/daemon.sock.pid"));
    }

    #[test]
    fn given_distinct_custom_sockets_should_not_share_lock_or_pid_paths() {
        let a = Path::new("/tmp/pu.sock");
        let b = Path::new("/tmp/pu.test");
        let c = Path::new("/tmp/pu");
        let canonical = Path::new("/tmp/daemon.sock");
        let bare = Path::new("/tmp/daemon");
        assert_ne!(lock_path_for(canonical), lock_path_for(bare));
        assert_ne!(pid_path_for(canonical), pid_path_for(bare));
        assert_eq!(lock_path_for(a), Path::new("/tmp/pu.sock.lock"));
        assert_eq!(pid_path_for(b), Path::new("/tmp/pu.test.pid"));
        assert_ne!(lock_path_for(a), lock_path_for(b));
        assert_ne!(lock_path_for(a), lock_path_for(c));
        assert_ne!(pid_path_for(b), pid_path_for(c));
    }
}
