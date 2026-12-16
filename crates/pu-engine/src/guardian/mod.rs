//! The run guardian (Hub mesh C14, D-H27), Unix only.
//!
//! `pu-engine guardian` is the daemon's own binary, started in its own session
//! before the daemon admits any launch. It watches the daemon (a pidfd on
//! Linux, kqueue `NOTE_EXIT` on macOS). Every 500 ms it reads the runs of the
//! daemon's incarnation from `engine.db` and scans the process table for each
//! run's tree, session and process group, remembering what it finds. When the
//! daemon dies, for any reason including `SIGKILL`, it kills every process of
//! those runs (tree-sweep, with the `PU_RUN_ID` environment sweep) and exits.
//! Windows needs none of this: each run is in a kill-on-close job.

pub mod cgroup;
#[cfg(target_os = "macos")]
pub mod responsibility;
pub mod sweep;
pub mod table;
pub mod tracker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sweep::RunTree;

use crate::engine_state::ProcessIdentity;

/// How often the guardian rereads the runs and rescans while the daemon
/// lives. On macOS it also rescans on every fork of a known member, with
/// [`MACOS_BACKSTOP`] between (C14, Rev 2.2.4).
pub const SCAN_INTERVAL: Duration = Duration::from_millis(500);
/// The macOS periodic rescan behind the fork-triggered ones.
pub const MACOS_BACKSTOP: Duration = Duration::from_millis(100);
/// How long the final sweep may take (C14's tree-sweep budget is 3 s).
pub const SWEEP_DEADLINE: Duration = Duration::from_millis(2500);

/// What the daemon passes on the guardian's command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub daemon_pid: u32,
    pub database: PathBuf,
    pub incarnation_id: String,
}

impl Args {
    pub fn to_command_line(&self) -> Vec<String> {
        vec![
            "guardian".into(),
            "--daemon-pid".into(),
            self.daemon_pid.to_string(),
            "--database".into(),
            self.database.display().to_string(),
            "--incarnation".into(),
            self.incarnation_id.clone(),
        ]
    }

    /// Parse `guardian --daemon-pid N --database PATH --incarnation I`.
    pub fn parse(args: &[String]) -> Option<Self> {
        let value = |flag: &str| {
            args.windows(2)
                .find(|pair| pair[0] == flag)
                .map(|pair| pair[1].clone())
        };
        Some(Self {
            daemon_pid: value("--daemon-pid")?.parse().ok()?,
            database: PathBuf::from(value("--database")?),
            incarnation_id: value("--incarnation")?,
        })
    }
}

/// The guardian's whole life. Returns when the daemon is gone and its runs
/// have been swept.
pub fn run(args: &Args) {
    // The daemon's group and session, read while it lives: whatever started
    // the daemon (a terminal, a test runner) is there, and no run is.
    let daemon_ids = sweep::group_and_session_of(args.daemon_pid);
    // Its own session: a signal to the daemon's group or session, or the
    // daemon's terminal closing, never reaches the guardian.
    // SAFETY: no arguments; fails harmlessly if already a session leader.
    unsafe { libc::setsid() };
    let mut own = sweep::own_ids();
    own.extend(daemon_ids);
    let uid = sweep::current_uid();
    // Starts empty, also after a restart: MESH-ISSUE.19 (deferred, P0 gate
    // A8) persists known members so a restarted guardian remembers them.
    let mut runs: HashMap<String, RunTree> = HashMap::new();
    let mut watch = DaemonWatch::new(args.daemon_pid);
    let mut last_read: Option<std::time::Instant> = None;
    loop {
        if last_read.is_none_or(|at| at.elapsed() >= SCAN_INTERVAL) {
            // A daemon restart (C51) execs in place, so the pid never exits:
            // the daemon stopped its runs first, and the new incarnation
            // starts its own guardian and settles anything left (DAEMON-010).
            // Leave without a sweep, which could reach the new daemon's runs.
            if superseded(&args.database, &args.incarnation_id, args.daemon_pid) {
                return;
            }
            read_runs(&mut runs, &args.database, &args.incarnation_id);
            last_read = Some(std::time::Instant::now());
        }
        scan(&mut runs, uid, &own, args.daemon_pid);
        watch.follow(runs.values().flat_map(|tree| tree.known.iter().copied()));
        if watch.exited_within(next_wait()) {
            break;
        }
    }
    // Runs that started since the last scan are read once more; the
    // environment sweep finds processes no scan saw.
    read_runs(&mut runs, &args.database, &args.incarnation_id);
    scan(&mut runs, uid, &own, args.daemon_pid);
    let trees: Vec<RunTree> = runs.into_values().collect();
    let left = kill_runs(&trees, uid, &own);
    // Leaves of runs that already exited, and the base itself (P0 gate A2).
    if let Some(own_cgroup) = cgroup::own_dir() {
        let base = cgroup::base_of(&own_cgroup, &args.incarnation_id);
        if !cgroup::kill_base(&base, std::time::Instant::now() + SWEEP_DEADLINE) {
            eprintln!("pu-engine guardian: {} was not emptied", base.display());
        }
    }
    if !left.is_empty() {
        eprintln!(
            "pu-engine guardian: {} processes survived the sweep",
            left.len()
        );
    }
}

/// Kill each run's cgroup leaf where it has one (mechanism `cgroup`), then
/// tree-sweep every run, which also catches anything a leaf could not hold.
/// Returns the processes still alive.
pub fn kill_runs(
    trees: &[RunTree],
    uid: u32,
    own: &[u32],
) -> std::collections::HashSet<sweep::Member> {
    let deadline = std::time::Instant::now() + SWEEP_DEADLINE;
    for dir in trees.iter().filter_map(|tree| tree.cgroup.as_deref()) {
        if !cgroup::kill(dir, deadline) {
            eprintln!("pu-engine guardian: {} was not emptied", dir.display());
        }
    }
    let left = sweep::kill(
        trees,
        uid,
        own,
        deadline.saturating_duration_since(std::time::Instant::now()),
    );
    for dir in trees.iter().filter_map(|tree| tree.cgroup.as_deref()) {
        cgroup::remove_if_empty(dir);
    }
    left
}

/// How long to wait for the daemon before the next scan.
fn next_wait() -> Duration {
    if cfg!(target_os = "macos") {
        MACOS_BACKSTOP
    } else {
        SCAN_INTERVAL
    }
}

/// Extend each run's known members with what the process table shows now.
fn scan(runs: &mut HashMap<String, RunTree>, uid: u32, own: &[u32], daemon_pid: u32) {
    let table = table::snapshot();
    #[cfg(target_os = "macos")]
    discover_responsible_roots(runs, &table, daemon_pid);
    #[cfg(not(target_os = "macos"))]
    let _ = daemon_pid;
    runs.retain(|run_id, tree| {
        let found = sweep::members(tree, &table, uid, own, None);
        // A discovered root and everything it started are gone: forget it.
        if run_id.starts_with(RESPONSIBLE_ROOT) && found.is_empty() {
            return false;
        }
        tree.known.extend(found);
        true
    });
}

/// Key prefix of a run root found in the process table rather than the
/// database (macOS, C14 Rev 2.2.6).
const RESPONSIBLE_ROOT: &str = "responsible:";

/// macOS: a direct child of the daemon that is responsible for itself is a
/// run root that disclaimed responsibility (a PTY agent, a chat host or a
/// sidecar). Track it from the first scan that sees it, without waiting for
/// the database, while its descendants still name it: once the daemon dies
/// its PTY hangs up, the root exits and that link is gone.
#[cfg(target_os = "macos")]
fn discover_responsible_roots(
    runs: &mut HashMap<String, RunTree>,
    table: &[table::Entry],
    daemon_pid: u32,
) {
    for entry in table
        .iter()
        .filter(|entry| !entry.zombie && entry.ppid == daemon_pid && entry.responsible == entry.pid)
    {
        let key = format!("{RESPONSIBLE_ROOT}{}:{}", entry.pid, entry.start_time);
        runs.entry(key.clone()).or_insert_with(|| RunTree {
            root: Some((entry.pid, entry.start_time)),
            // It leads its own session and process group.
            pgid: Some(entry.pid),
            sid: Some(entry.pid),
            ..RunTree::new(key)
        });
    }
}

/// Read the incarnation's live runs.
fn read_runs(runs: &mut HashMap<String, RunTree>, database: &Path, incarnation_id: &str) {
    let Ok(live) = live_runs(database, incarnation_id) else {
        // Keep what is known: the database being briefly unreadable must not
        // make the guardian forget runs.
        return;
    };
    runs.retain(|run_id, _| {
        run_id.starts_with(RESPONSIBLE_ROOT) || live.iter().any(|(id, _)| id == run_id)
    });
    for (run_id, identity) in live {
        let tree = runs
            .entry(run_id.clone())
            .or_insert_with(|| RunTree::new(run_id.clone()));
        let mut recorded_cgroup = None;
        if let Some(ProcessIdentity::Unix {
            pid,
            start_time,
            pgid,
            sid,
            cgroup,
        }) = identity
        {
            tree.root = Some((pid, start_time));
            tree.pgid = Some(pgid);
            tree.sid = Some(sid);
            recorded_cgroup = cgroup;
        }
        if tree.cgroup.is_none() {
            tree.cgroup =
                cgroup::existing_leaf(recorded_cgroup.as_deref(), incarnation_id, &run_id);
        }
    }
}

/// True once the daemon's pid has started a later incarnation (a restart
/// that exec'd in place). Unreadable reads as not superseded.
fn superseded(database: &Path, incarnation_id: &str, daemon_pid: u32) -> bool {
    let read = || -> rusqlite::Result<bool> {
        let conn = rusqlite::Connection::open_with_flags(
            database,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_millis(200))?;
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM incarnations AS later, incarnations AS mine
             WHERE mine.incarnation_id = ?1 AND later.pid = ?2
               AND later.rowid > mine.rowid)",
            rusqlite::params![incarnation_id, daemon_pid],
            |row| row.get(0),
        )
    };
    read().unwrap_or(false)
}

type LiveRuns = Vec<(String, Option<ProcessIdentity>)>;

fn live_runs(database: &Path, incarnation_id: &str) -> rusqlite::Result<LiveRuns> {
    let conn = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(200))?;
    // Daemon-owned processes that are not runs (the OpenCode sidecar, Rev
    // 2.2.5) share the runs' lifetime and are swept the same way.
    let mut statement = conn.prepare(
        "SELECT run_id, process_identity FROM runs
         WHERE incarnation_id = ?1 AND stage IN ('starting', 'running')
         UNION ALL
         SELECT process_key, process_identity FROM owned_processes
         WHERE incarnation_id = ?1",
    )?;
    let rows = statement.query_map([incarnation_id], |row| {
        let identity: Option<String> = row.get(1)?;
        Ok((
            row.get::<_, String>(0)?,
            identity.and_then(|json| serde_json::from_str(&json).ok()),
        ))
    })?;
    rows.collect()
}

/// Notice the daemon's exit without polling its pid: a pidfd on Linux,
/// kqueue `NOTE_EXIT` on macOS. A daemon that is already gone counts as
/// exited.
struct DaemonWatch {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fd: Option<std::os::fd::OwnedFd>,
    pid: u32,
    /// macOS: members registered for fork and exit events.
    #[cfg(target_os = "macos")]
    followed: std::collections::HashSet<u32>,
}

impl DaemonWatch {
    #[cfg(target_os = "linux")]
    fn new(pid: u32) -> Self {
        use std::os::fd::FromRawFd as _;
        // SAFETY: pidfd_open takes a pid and flags; a negative result is an error.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        let fd = (raw >= 0).then(|| unsafe { std::os::fd::OwnedFd::from_raw_fd(raw as i32) });
        Self { fd, pid }
    }

    #[cfg(target_os = "macos")]
    fn new(pid: u32) -> Self {
        use std::os::fd::FromRawFd as _;
        // SAFETY: kqueue has no arguments; a negative result is an error.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Self {
                fd: None,
                pid,
                followed: Default::default(),
            };
        }
        let kq = unsafe { std::os::fd::OwnedFd::from_raw_fd(kq) };
        let change = libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        use std::os::fd::AsRawFd as _;
        // SAFETY: one change, no events out; registration fails if the
        // process is already gone, which `exited_within` then reports.
        let registered = unsafe {
            libc::kevent(
                kq.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        Self {
            fd: (registered == 0).then_some(kq),
            pid,
            followed: Default::default(),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn new(pid: u32) -> Self {
        Self { pid }
    }

    /// macOS: wake on every fork or exit of these members as well, so a new
    /// child is scanned (and remembered) before its parent can exit.
    #[cfg(target_os = "macos")]
    fn follow(&mut self, members: impl Iterator<Item = sweep::Member>) {
        use std::os::fd::AsRawFd as _;
        let Some(kq) = &self.fd else { return };
        for (pid, _) in members {
            if !self.followed.insert(pid) {
                continue;
            }
            let change = libc::kevent {
                ident: pid as libc::uintptr_t,
                filter: libc::EVFILT_PROC,
                flags: libc::EV_ADD,
                fflags: libc::NOTE_FORK | libc::NOTE_EXIT,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            // SAFETY: one change, no events out. A member that is already
            // gone fails to register, which is harmless.
            unsafe {
                libc::kevent(
                    kq.as_raw_fd(),
                    &change,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                )
            };
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn follow(&mut self, _members: impl Iterator<Item = sweep::Member>) {}

    fn alive(&self) -> bool {
        // SAFETY: signal 0 only checks that the pid exists.
        let probe = unsafe { libc::kill(self.pid as libc::pid_t, 0) };
        probe == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    /// Wait up to `timeout`; true once the daemon has exited.
    fn exited_within(&mut self, timeout: Duration) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(fd) = &self.fd {
            use std::os::fd::AsRawFd as _;
            let mut poll = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd.
            let ready = unsafe { libc::poll(&mut poll, 1, timeout.as_millis() as i32) };
            return ready > 0;
        }
        #[cfg(target_os = "macos")]
        if let Some(fd) = &self.fd {
            use std::os::fd::AsRawFd as _;
            let wait = libc::timespec {
                tv_sec: timeout.as_secs() as libc::time_t,
                tv_nsec: timeout.subsec_nanos() as libc::c_long,
            };
            // SAFETY: no changes, room for 64 events, a valid timeout.
            let mut events: [libc::kevent; 64] = unsafe { std::mem::zeroed() };
            let ready = unsafe {
                libc::kevent(
                    fd.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as i32,
                    &wait,
                )
            };
            // A member's fork or exit only wakes the loop for a rescan; the
            // daemon is gone only when its own exit is among the events.
            let daemon = self.pid as libc::uintptr_t;
            let exited = events
                .iter()
                .take(ready.max(0) as usize)
                .any(|event| event.ident == daemon && event.fflags & libc::NOTE_EXIT != 0);
            for event in events.iter().take(ready.max(0) as usize) {
                if event.fflags & libc::NOTE_EXIT != 0 {
                    self.followed.remove(&(event.ident as u32));
                }
            }
            return exited;
        }
        // No pidfd or kqueue registration: the daemon was already gone, or
        // the kernel is too old; fall back to checking the pid.
        if !self.alive() {
            return true;
        }
        std::thread::sleep(timeout);
        !self.alive()
    }
}

#[cfg(test)]
mod tests;
