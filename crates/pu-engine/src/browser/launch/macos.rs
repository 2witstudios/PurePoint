//! Starting a browser on macOS that owns its own privacy permissions.
//!
//! macOS charges a child process's Bluetooth, camera and similar permissions
//! to the process responsible for it, which is the daemon when the daemon
//! starts the browser. The daemon has no Bluetooth permission, so Chrome
//! cannot offer phone passkeys (its QR code needs Bluetooth) and falls back to
//! security keys only. `posix_spawn` with the responsibility-disclaim
//! attribute makes the browser responsible for itself, as it is when the
//! person opens it from the Dock, while it keeps the DevTools pipe on fds 3
//! and 4.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

/// How often a waiter checks whether the browser has exited.
const EXIT_POLL: Duration = Duration::from_millis(50);

type SetDisclaim = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;

/// The private libSystem call that sets the disclaim attribute, if this macOS
/// has it (10.14 and later do). Looked up at run time so a missing symbol
/// cannot stop the daemon from loading.
fn set_disclaim() -> Option<SetDisclaim> {
    lookup(c"responsibility_spawnattrs_setdisclaim")
        // SAFETY: the symbol has this signature on every macOS that exports it.
        .map(|f| unsafe { std::mem::transmute::<*mut libc::c_void, SetDisclaim>(f) })
}

fn lookup(name: &CStr) -> Option<*mut libc::c_void> {
    // SAFETY: dlsym with RTLD_DEFAULT and a NUL-terminated name only reads.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

fn check(code: libc::c_int) -> std::io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(code))
    }
}

fn cstring(value: &OsStr) -> std::io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "argument contains a NUL byte",
        )
    })
}

/// A close-on-exec copy of `fd` numbered 10 or higher, so the spawn's dup2
/// onto 0 to 4 cannot clobber another source descriptor.
fn high_copy(fd: RawFd) -> std::io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC returns a new descriptor this function then owns.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) };
    if copy < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `copy` is a fresh descriptor owned by no one else.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

/// Owns a posix_spawn attribute set and file-action list until spawn returns.
struct SpawnSetup {
    attr: libc::posix_spawnattr_t,
    actions: libc::posix_spawn_file_actions_t,
}

impl SpawnSetup {
    fn new() -> std::io::Result<Box<Self>> {
        let mut setup = Box::new(SpawnSetup {
            attr: std::ptr::null_mut(),
            actions: std::ptr::null_mut(),
        });
        // SAFETY: both init calls write into fields of a live allocation.
        unsafe {
            check(libc::posix_spawnattr_init(&mut setup.attr))?;
            if let Err(error) = check(libc::posix_spawn_file_actions_init(&mut setup.actions)) {
                libc::posix_spawnattr_destroy(&mut setup.attr);
                return Err(error);
            }
        }
        Ok(setup)
    }
}

impl Drop for SpawnSetup {
    fn drop(&mut self) {
        // SAFETY: both were initialised in `new` and are destroyed once.
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut self.actions);
            libc::posix_spawnattr_destroy(&mut self.attr);
        }
    }
}

/// Start `executable` with `args`, the pipe ends `input` and `output` as its
/// fds 3 and 4, stdin and stdout on /dev/null, stderr on `log` (or
/// /dev/null), in its own process group, and responsible for its own
/// permissions where macOS supports that. No other descriptor is inherited.
/// Returns the browser's pid.
pub fn spawn(
    executable: &Path,
    args: &[OsString],
    input: RawFd,
    output: RawFd,
    log: Option<&std::fs::File>,
) -> std::io::Result<libc::pid_t> {
    let program = cstring(executable.as_os_str())?;
    let mut argv = vec![program.clone()];
    for arg in args {
        argv.push(cstring(arg)?);
    }
    let envp = std::env::vars_os()
        .map(|(key, value)| {
            let mut pair = key;
            pair.push("=");
            pair.push(value);
            cstring(&pair)
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    let argv_ptrs = pointers(&argv);
    let envp_ptrs = pointers(&envp);

    let input = high_copy(input)?;
    let output = high_copy(output)?;
    let log = log.map(|file| high_copy(file.as_raw_fd())).transpose()?;

    let mut setup = SpawnSetup::new()?;
    let attr = &mut setup.attr as *mut libc::posix_spawnattr_t;
    let actions = &mut setup.actions as *mut libc::posix_spawn_file_actions_t;
    // SAFETY: `attr` and `actions` are initialised and outlive the spawn; every
    // path and argument pointer refers to a NUL-terminated string kept alive
    // until posix_spawn returns.
    unsafe {
        // Its own group, so stopping it also stops its renderer processes. Only
        // the descriptors named below are inherited. Signals start at their
        // defaults and unblocked, as `std::process::Command` leaves them.
        let flags = libc::POSIX_SPAWN_SETPGROUP
            | libc::POSIX_SPAWN_CLOEXEC_DEFAULT
            | libc::POSIX_SPAWN_SETSIGDEF
            | libc::POSIX_SPAWN_SETSIGMASK;
        check(libc::posix_spawnattr_setflags(attr, flags as libc::c_short))?;
        check(libc::posix_spawnattr_setpgroup(attr, 0))?;
        let mut empty: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut empty);
        check(libc::posix_spawnattr_setsigmask(attr, &empty))?;
        let mut defaults: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut defaults);
        libc::sigaddset(&mut defaults, libc::SIGPIPE);
        check(libc::posix_spawnattr_setsigdefault(attr, &defaults))?;
        match set_disclaim() {
            Some(disclaim) => check(disclaim(attr, 1))?,
            None => tracing::warn!(
                "this macOS cannot start the browser with its own permissions; phone passkeys may be unavailable"
            ),
        }

        let null = c"/dev/null";
        check(libc::posix_spawn_file_actions_addopen(
            actions,
            0,
            null.as_ptr(),
            libc::O_RDONLY,
            0,
        ))?;
        check(libc::posix_spawn_file_actions_addopen(
            actions,
            1,
            null.as_ptr(),
            libc::O_WRONLY,
            0,
        ))?;
        match &log {
            Some(log) => check(libc::posix_spawn_file_actions_adddup2(
                actions,
                log.as_raw_fd(),
                2,
            ))?,
            None => check(libc::posix_spawn_file_actions_addopen(
                actions,
                2,
                null.as_ptr(),
                libc::O_WRONLY,
                0,
            ))?,
        }
        check(libc::posix_spawn_file_actions_adddup2(
            actions,
            input.as_raw_fd(),
            3,
        ))?;
        check(libc::posix_spawn_file_actions_adddup2(
            actions,
            output.as_raw_fd(),
            4,
        ))?;

        let mut pid: libc::pid_t = 0;
        check(libc::posix_spawn(
            &mut pid,
            program.as_ptr(),
            actions,
            attr,
            argv_ptrs.as_ptr(),
            envp_ptrs.as_ptr(),
        ))?;
        Ok(pid)
    }
}

fn pointers(strings: &[CString]) -> Vec<*mut libc::c_char> {
    strings
        .iter()
        .map(|s| s.as_ptr().cast_mut())
        .chain(std::iter::once(std::ptr::null_mut()))
        .collect()
}

/// A browser started by [`spawn`], which tokio cannot adopt: its exit is
/// collected with `waitpid`.
pub struct Spawned {
    pid: libc::pid_t,
    reaped: bool,
}

impl Spawned {
    pub fn new(pid: libc::pid_t) -> Self {
        Spawned { pid, reaped: false }
    }

    /// Collect the exit status without blocking; true once it has exited.
    fn try_reap(&mut self) -> std::io::Result<bool> {
        if self.reaped {
            return Ok(true);
        }
        let mut status = 0;
        // SAFETY: waitpid on our own child with WNOHANG never blocks.
        match unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) } {
            0 => Ok(false),
            pid if pid == self.pid => {
                self.reaped = true;
                Ok(true)
            }
            _ => {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ECHILD) {
                    // Already collected elsewhere: it is gone either way.
                    self.reaped = true;
                    return Ok(true);
                }
                Err(error)
            }
        }
    }

    /// Wait for the browser to exit. Cancel-safe: dropping the future loses
    /// nothing.
    pub async fn wait(&mut self) -> std::io::Result<()> {
        while !self.try_reap()? {
            tokio::time::sleep(EXIT_POLL).await;
        }
        Ok(())
    }

    /// Kill the browser's main process outright.
    pub fn kill(&mut self) {
        if !self.reaped {
            // SAFETY: plain signal delivery to our own, not yet collected, child.
            unsafe { libc::kill(self.pid, libc::SIGKILL) };
        }
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        if matches!(self.try_reap(), Ok(true)) {
            return;
        }
        // As tokio's kill_on_drop does: kill it, then collect it off-thread so
        // no zombie is left behind.
        self.kill();
        let pid = self.pid;
        std::thread::spawn(move || {
            let mut status = 0;
            // SAFETY: blocking waitpid on our own killed child.
            unsafe { libc::waitpid(pid, &mut status, 0) };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type ResponsibleFor = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;

    /// The pid macOS charges `pid`'s privacy permissions to.
    fn responsible_for(pid: libc::pid_t) -> Option<libc::pid_t> {
        let f = lookup(c"responsibility_get_pid_responsible_for_pid")?;
        // SAFETY: the symbol has this signature on every macOS that exports it.
        let f = unsafe { std::mem::transmute::<*mut libc::c_void, ResponsibleFor>(f) };
        // SAFETY: a read-only query about a live pid.
        Some(unsafe { f(pid) })
    }

    fn pipe() -> (OwnedFd, OwnedFd) {
        let (read, write) = nix::unistd::pipe().unwrap();
        (read, write)
    }

    fn sleeper() -> Spawned {
        let (input, _keep) = pipe();
        let (_read, output) = pipe();
        let pid = spawn(
            Path::new("/bin/sleep"),
            &["30".into()],
            input.as_raw_fd(),
            output.as_raw_fd(),
            None,
        )
        .unwrap();
        Spawned::new(pid)
    }

    #[test]
    fn given_the_disclaim_attribute_should_find_it_on_this_macos() {
        assert!(set_disclaim().is_some());
    }

    #[tokio::test]
    async fn given_a_spawned_browser_should_make_it_responsible_for_its_own_permissions() {
        let mut child = sleeper();
        let me = std::process::id() as libc::pid_t;
        let Some(responsible) = responsible_for(child.pid) else {
            panic!("responsibility_get_pid_responsible_for_pid is missing");
        };
        assert_eq!(responsible, child.pid, "the browser answers for itself");
        assert_ne!(responsible_for(me), Some(child.pid));
        child.kill();
        child.wait().await.unwrap();
    }

    #[tokio::test]
    async fn given_an_ordinary_spawn_should_leave_the_daemon_responsible() {
        // The contrast that makes the test above mean something.
        let mut child = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap() as libc::pid_t;
        assert_ne!(responsible_for(pid), Some(pid));
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn given_a_spawned_browser_should_put_it_in_its_own_process_group() {
        let mut child = sleeper();
        // SAFETY: a read-only query about our own child.
        let group = unsafe { libc::getpgid(child.pid) };
        assert_eq!(group, child.pid);
        child.kill();
        child.wait().await.unwrap();
    }

    #[tokio::test]
    async fn given_the_pipe_ends_should_hand_them_over_as_fds_3_and_4_and_nothing_else() {
        // The child echoes one line from fd 3 to fd 4, then reports whether
        // the unrelated descriptor `stray` reached it.
        let (input, to_child) = pipe();
        let (from_child, output) = pipe();
        let stray = std::fs::File::open("/dev/null").unwrap();
        let script = format!(
            "read -r line <&3; printf '%s|' \"$line\" >&4; \
             if [ -e /dev/fd/{0} ]; then printf 'leaked' >&4; else printf 'closed' >&4; fi",
            stray.as_raw_fd()
        );
        let pid = spawn(
            Path::new("/bin/sh"),
            &["-c".into(), script.into()],
            input.as_raw_fd(),
            output.as_raw_fd(),
            None,
        )
        .unwrap();
        let mut child = Spawned::new(pid);
        drop(input);
        drop(output);
        let mut to_child = std::fs::File::from(to_child);
        std::io::Write::write_all(&mut to_child, b"ping\n").unwrap();
        drop(to_child);
        let mut reply = String::new();
        std::io::Read::read_to_string(&mut std::fs::File::from(from_child), &mut reply).unwrap();
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, "ping|closed");
    }

    #[tokio::test]
    async fn given_a_log_file_should_send_the_browser_stderr_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chromium.log");
        let log = std::fs::File::create(&path).unwrap();
        let (input, _keep) = pipe();
        let (_read, output) = pipe();
        let pid = spawn(
            Path::new("/bin/sh"),
            &["-c".into(), "echo started >&2".into()],
            input.as_raw_fd(),
            output.as_raw_fd(),
            Some(&log),
        )
        .unwrap();
        let mut child = Spawned::new(pid);
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "started\n");
    }

    #[test]
    fn given_a_missing_executable_should_fail_to_start() {
        let (input, _keep) = pipe();
        let (_read, output) = pipe();
        let error = spawn(
            Path::new("/nonexistent/browser"),
            &[],
            input.as_raw_fd(),
            output.as_raw_fd(),
            None,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn given_a_dropped_browser_should_kill_and_collect_it() {
        let child = sleeper();
        let pid = child.pid;
        drop(child);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // SAFETY: signal 0 only checks whether the pid still exists.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "still running or a zombie"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
