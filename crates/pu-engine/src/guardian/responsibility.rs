//! macOS process responsibility (MESH-ISSUE.12, C14).
//!
//! The kernel gives every process a *responsible* process, inherited across
//! `fork`, `exec` and `setsid`, and changed only by a spawn that disclaims it.
//! Each run's root is started disclaiming, so it is responsible for itself
//! and so is everything it starts, however it forks, detaches or clears its
//! environment: a double-forked `setsid` descendant whose parent exits at
//! once still names the root. The sweep finds it by that.
//!
//! Both calls are Apple SPI in libSystem (used by Activity Monitor and
//! `launchd`), stable since macOS 10.14. A process can still leave by itself
//! spawning with disclaim; that is a deliberate escape, not an accident.

use std::ffi::{CStr, c_char, c_int};

unsafe extern "C" {
    fn responsibility_spawnattrs_setdisclaim(
        attrs: *mut libc::posix_spawnattr_t,
        disclaim: c_int,
    ) -> c_int;
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
}

/// The process responsible for `pid`, if it can be read.
pub fn responsible_for(pid: u32) -> Option<u32> {
    // SAFETY: takes a pid; returns -1 (or 0) when there is none.
    let responsible = unsafe { responsibility_get_pid_responsible_for_pid(pid as libc::pid_t) };
    (responsible > 0).then_some(responsible as u32)
}

/// Spawn attributes that replace the calling process in place
/// (`POSIX_SPAWN_SETEXEC`, keeping its pid) and make the new program
/// responsible for itself. Built before a `fork`, used in the child.
pub struct DisclaimingExec {
    attr: libc::posix_spawnattr_t,
}

// SAFETY: the attributes are plain data owned by this value; nothing else
// refers to them.
unsafe impl Send for DisclaimingExec {}
unsafe impl Sync for DisclaimingExec {}

impl DisclaimingExec {
    pub fn new() -> Option<Self> {
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        // SAFETY: `attr` is initialised by posix_spawnattr_init and destroyed
        // on every path that does not return it.
        unsafe {
            if libc::posix_spawnattr_init(&mut attr) != 0 {
                return None;
            }
            if libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_SETEXEC as _) != 0
                || responsibility_spawnattrs_setdisclaim(&mut attr, 1) != 0
            {
                libc::posix_spawnattr_destroy(&mut attr);
                return None;
            }
        }
        Some(Self { attr })
    }

    /// Replace this process with `program` (searched on `PATH`), `argv`
    /// null-terminated, under the current environment. Returns only on
    /// failure, with the error number. Async-signal-safe enough for a forked
    /// child: it allocates nothing and is a thin wrapper over the spawn call.
    ///
    /// # Safety
    /// `argv` must be a null-terminated array of valid C strings.
    pub unsafe fn exec(&self, program: &CStr, argv: *const *mut c_char) -> c_int {
        // SAFETY: per the caller; the environment is the process's own.
        unsafe {
            libc::posix_spawnp(
                std::ptr::null_mut(),
                program.as_ptr(),
                std::ptr::null(),
                &self.attr,
                argv,
                *libc::_NSGetEnviron(),
            )
        }
    }
}

/// A null-terminated argv over C strings that outlive it, built before a
/// `fork` so the child allocates nothing.
pub struct Argv(Vec<*mut c_char>);

// SAFETY: the pointers refer to C strings the caller keeps alive; nothing is
// shared mutably.
unsafe impl Send for Argv {}
unsafe impl Sync for Argv {}

impl Argv {
    pub fn new(args: &[std::ffi::CString]) -> Self {
        let mut argv: Vec<*mut c_char> = args.iter().map(|arg| arg.as_ptr() as *mut _).collect();
        argv.push(std::ptr::null_mut());
        Self(argv)
    }

    pub fn as_ptr(&self) -> *const *mut c_char {
        self.0.as_ptr()
    }
}

impl Drop for DisclaimingExec {
    fn drop(&mut self) {
        // SAFETY: initialised in `new`, destroyed once.
        unsafe { libc::posix_spawnattr_destroy(&mut self.attr) };
    }
}

/// The program chats and sidecars are started through, set once by the
/// daemon: `<it> responsible-exec -- program args...`. Unset (tests without
/// the daemon binary), those that must be responsible for themselves don't
/// start at all; the others start directly and never need it.
static TRAMPOLINE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn set_trampoline(exe: std::path::PathBuf) {
    let _ = TRAMPOLINE.set(exe);
}

pub fn trampoline() -> Option<&'static std::path::Path> {
    TRAMPOLINE.get().map(std::path::PathBuf::as_path)
}

/// `pu-engine responsible-exec [--or-nothing] -- program args...`: become
/// `program`, in place and responsible for itself. If the disclaiming spawn is
/// refused, it falls back to a plain exec, or with `--or-nothing` to none.
/// Never returns on success.
pub fn responsible_exec(args: &[String]) -> std::io::Error {
    use std::os::unix::process::CommandExt as _;
    let (or_nothing, args) = match args.first().map(String::as_str) {
        Some("--or-nothing") => (true, &args[1..]),
        _ => (false, args),
    };
    let args = match args.first().map(String::as_str) {
        Some("--") => &args[1..],
        _ => args,
    };
    let Some((program, rest)) = args.split_first() else {
        return std::io::Error::new(std::io::ErrorKind::InvalidInput, "no program to run");
    };
    let c_args: Option<Vec<std::ffi::CString>> = args
        .iter()
        .map(|arg| std::ffi::CString::new(arg.as_str()).ok())
        .collect();
    if let (Some(c_args), Some(exec)) = (c_args, DisclaimingExec::new()) {
        let argv = Argv::new(&c_args);
        // SAFETY: `argv` is null-terminated and its strings outlive the call.
        let error = unsafe { exec.exec(&c_args[0], argv.as_ptr()) };
        if or_nothing {
            return std::io::Error::from_raw_os_error(error);
        }
        eprintln!("pu-engine responsible-exec: disclaiming spawn failed ({error}); exec instead");
    }
    if or_nothing {
        return std::io::Error::other("this macOS can't start a program responsible for itself");
    }
    std::process::Command::new(program).args(rest).exec()
}
