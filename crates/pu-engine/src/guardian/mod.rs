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
pub mod sweep;
pub mod table;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sweep::RunTree;

use crate::engine_state::ProcessIdentity;

/// How often the guardian rescans while the daemon lives.
pub const SCAN_INTERVAL: Duration = Duration::from_millis(500);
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
    let mut runs: HashMap<String, RunTree> = HashMap::new();
    let mut watch = DaemonWatch::new(args.daemon_pid);
    loop {
        refresh(&mut runs, &args.database, &args.incarnation_id, uid, &own);
        if watch.exited_within(SCAN_INTERVAL) {
            break;
        }
    }
    // Runs that started since the last scan are read once more; the
    // environment sweep finds processes no scan saw.
    refresh(&mut runs, &args.database, &args.incarnation_id, uid, &own);
    let trees: Vec<RunTree> = runs.into_values().collect();
    let left = kill_runs(&trees, uid, &own);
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

/// Read the incarnation's live runs, then extend each run's known members
/// with what the process table shows now.
fn refresh(
    runs: &mut HashMap<String, RunTree>,
    database: &Path,
    incarnation_id: &str,
    uid: u32,
    own: &[u32],
) {
    let Ok(live) = live_runs(database, incarnation_id) else {
        // Keep what is known: the database being briefly unreadable must not
        // make the guardian forget runs.
        return;
    };
    runs.retain(|run_id, _| live.iter().any(|(id, _)| id == run_id));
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
    let table = table::snapshot();
    for tree in runs.values_mut() {
        let found = sweep::members(tree, &table, uid, own, None);
        tree.known.extend(found);
    }
}

type LiveRuns = Vec<(String, Option<ProcessIdentity>)>;

fn live_runs(database: &Path, incarnation_id: &str) -> rusqlite::Result<LiveRuns> {
    let conn = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(200))?;
    let mut statement = conn.prepare(
        "SELECT run_id, process_identity FROM runs
         WHERE incarnation_id = ?1 AND stage IN ('starting', 'running')",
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
            return Self { fd: None, pid };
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
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn new(pid: u32) -> Self {
        Self { pid }
    }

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
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            let wait = libc::timespec {
                tv_sec: timeout.as_secs() as libc::time_t,
                tv_nsec: timeout.subsec_nanos() as libc::c_long,
            };
            // SAFETY: no changes, room for one event, a valid timeout.
            let ready =
                unsafe { libc::kevent(fd.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, &wait) };
            return ready > 0;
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
