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
/// the daemon binary) they start directly and keep the daemon's
/// responsibility.
static TRAMPOLINE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn set_trampoline(exe: std::path::PathBuf) {
    let _ = TRAMPOLINE.set(exe);
}

pub fn trampoline() -> Option<&'static std::path::Path> {
    TRAMPOLINE.get().map(std::path::PathBuf::as_path)
}

/// `pu-engine responsible-exec -- program args...`: become `program`, in
/// place and responsible for itself. Falls back to a plain exec if the
/// disclaiming spawn is refused. Never returns on success.
pub fn responsible_exec(args: &[String]) -> std::io::Error {
    use std::os::unix::process::CommandExt as _;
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
        eprintln!("pu-engine responsible-exec: disclaiming spawn failed ({error}); exec instead");
    }
    std::process::Command::new(program).args(rest).exec()
}

/// The daemon's own record of each disclaiming run's members (C14 Rev
/// 2.2.6). macOS reports a process responsible for itself once its
/// responsible process exits, so when a run's root exits normally its
/// detached descendants no longer name it: they are learned here while the
/// root lives (one scan every 100 ms for all runs), and swept before the run
/// is recorded exited and its capacity released.
pub mod tracker {
    use std::collections::HashMap;
    use std::sync::{Mutex, Once};
    use std::time::Duration;

    use crate::guardian::sweep::{self, Member, RunTree};
    use crate::guardian::table;

    const SCAN: Duration = Duration::from_millis(100);

    static RUNS: Mutex<Option<HashMap<String, RunTree>>> = Mutex::new(None);
    static SCANNER: Once = Once::new();

    fn runs() -> std::sync::MutexGuard<'static, Option<HashMap<String, RunTree>>> {
        RUNS.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Start learning `run_id`'s members; `root` leads its own session.
    pub fn track(run_id: &str, root: Member) {
        let tree = RunTree {
            root: Some(root),
            pgid: Some(root.0),
            sid: Some(root.0),
            ..RunTree::new(run_id)
        };
        runs()
            .get_or_insert_with(HashMap::new)
            .insert(run_id.to_string(), tree);
        SCANNER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("pu-run-members".into())
                .spawn(|| {
                    loop {
                        std::thread::sleep(SCAN);
                        scan();
                    }
                });
        });
        scan();
    }

    /// Stop tracking `run_id` and return everything learned about it.
    pub fn finish(run_id: &str) -> Option<RunTree> {
        scan();
        runs().as_mut()?.remove(run_id)
    }

    fn scan() {
        if runs().as_ref().is_none_or(HashMap::is_empty) {
            return;
        }
        let table = table::snapshot();
        let (uid, own) = (sweep::current_uid(), sweep::own_ids());
        if let Some(runs) = runs().as_mut() {
            for tree in runs.values_mut() {
                let found = sweep::members(tree, &table, uid, &own, None);
                tree.known.extend(found);
            }
        }
    }
}
