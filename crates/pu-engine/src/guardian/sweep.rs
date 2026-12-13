//! The tree-sweep (C14, mechanism `tree-sweep`).
//!
//! A run's processes are: its root (pid plus start time), every process in the
//! root's session or process group, every descendant of those (by parent, a
//! child never older than its parent), every process an earlier scan already
//! found (a double-forked orphan keeps its pid and start time after it is
//! reparented), and, once the daemon is gone, every process of this user whose
//! environment carries the run's `PU_RUN_ID`.
//!
//! Killing stops every member, kills it, and scans again, until a scan finds
//! no live member. Members are matched by pid plus start time, never by pid
//! alone. A process in the sweeper's own group or session, or (for the
//! guardian) the daemon's, is never a member and never signalled, whatever
//! a run recorded: every run leads a session of its own. Documented gap: a descendant that clears its environment and leaves
//! the session and process group between two scans can survive.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::table::{self, Entry};

/// A process, named by pid and start time.
pub type Member = (u32, u64);

/// One run being watched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTree {
    pub run_id: String,
    /// The root process, once the run recorded one.
    pub root: Option<Member>,
    pub pgid: Option<u32>,
    pub sid: Option<u32>,
    /// Members found by earlier scans.
    pub known: HashSet<Member>,
    /// The run's cgroup leaf (mechanism `cgroup`, Linux), killed first.
    pub cgroup: Option<std::path::PathBuf>,
}

impl RunTree {
    pub fn new(run_id: impl Into<String>) -> Self {
        Self {
            run_id: run_id.into(),
            root: None,
            pgid: None,
            sid: None,
            known: HashSet::new(),
            cgroup: None,
        }
    }
}

/// Group and session IDs that name a run's own group or session: never 0 or
/// 1, never one the sweeper itself belongs to.
fn usable(id: Option<u32>, own: &[u32]) -> Option<u32> {
    id.filter(|id| *id > 1 && !own.contains(id))
}

/// Whether `entry` is in a group or session in `own`: the sweeper's own and,
/// for the guardian, the daemon's. Every run leads a session of its own, so
/// such a process is never a run's, whatever a run recorded. The sweep never
/// counts it as a member and never signals it (a hard invariant, not an
/// ordering).
pub fn protected(entry: &Entry, own: &[u32]) -> bool {
    own.contains(&entry.pgid) || own.contains(&entry.sid)
}

/// The run's live members in `table`. `env` reads a process's `PU_RUN_ID`;
/// pass `None` to skip the environment (the periodic scan does).
pub fn members(
    run: &RunTree,
    table: &[Entry],
    uid: u32,
    own: &[u32],
    env: Option<&dyn Fn(u32) -> Option<String>>,
) -> HashSet<Member> {
    let live = |entry: &&Entry| {
        !entry.zombie && entry.uid == uid && !own.contains(&entry.pid) && !protected(entry, own)
    };
    // A run's root is the leader of its own session and process group (the
    // PTY child calls setsid). An ID that is not the root's pid was recorded
    // before that call and names the daemon's group or session: never use it.
    let root_pid = run.root.map(|(pid, _)| pid);
    let pgid = usable(run.pgid.filter(|id| Some(*id) == root_pid), own);
    let sid = usable(run.sid.filter(|id| Some(*id) == root_pid), own);
    // macOS, a root started responsible for itself (C14 Rev 2.2.6): whatever
    // it started names it as responsible, however it forked, detached or
    // cleared its environment. Only while the root itself (pid plus start
    // time) is alive: once it exits its pid can be reused, and macOS reports
    // its descendants responsible for themselves anyway.
    let responsible = run.root.filter(|root| {
        table
            .iter()
            .any(|entry| !entry.zombie && (entry.pid, entry.start_time) == *root)
    });
    let mut found: HashSet<Member> = table
        .iter()
        .filter(live)
        .filter(|entry| {
            let member = (entry.pid, entry.start_time);
            Some(member) == run.root
                || responsible.is_some_and(|(pid, started)| {
                    entry.responsible == pid && entry.start_time >= started
                })
                || run.known.contains(&member)
                || Some(entry.pgid) == pgid
                || Some(entry.sid) == sid
                || env.is_some_and(|env| env(entry.pid).as_deref() == Some(run.run_id.as_str()))
        })
        .map(|entry| (entry.pid, entry.start_time))
        .collect();
    // Descendants of any member, transitively.
    let mut children: HashMap<u32, Vec<&Entry>> = HashMap::new();
    for entry in table.iter().filter(live) {
        children.entry(entry.ppid).or_default().push(entry);
    }
    let mut frontier: Vec<Member> = found.iter().copied().collect();
    while let Some((pid, started)) = frontier.pop() {
        for child in children.get(&pid).into_iter().flatten() {
            let member = (child.pid, child.start_time);
            if child.start_time >= started && found.insert(member) {
                frontier.push(member);
            }
        }
    }
    found
}

/// Kill every member of `runs` and rescan until none is left or `deadline`
/// passes. Returns the members still alive at the end (empty on success).
pub fn kill(runs: &[RunTree], uid: u32, own: &[u32], deadline: Duration) -> HashSet<Member> {
    let env = |pid| table::run_id_of(pid);
    let until = Instant::now() + deadline;
    log_refusals(runs, &table::snapshot(), own);
    loop {
        let table = table::snapshot();
        let alive: HashSet<Member> = runs
            .iter()
            .flat_map(|run| members(run, &table, uid, own, Some(&env)))
            .collect();
        if alive.is_empty() || Instant::now() >= until {
            return alive;
        }
        signal(&alive, &table, own, libc::SIGSTOP);
        signal(&alive, &table, own, libc::SIGKILL);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Log each run whose recorded group, session or root names a group or
/// session in `own`: the sweep refuses those.
fn log_refusals(runs: &[RunTree], table: &[Entry], own: &[u32]) {
    for run in runs {
        for (what, id) in [("process group", run.pgid), ("session", run.sid)] {
            if let Some(id) = id.filter(|id| own.contains(id)) {
                tracing::warn!(
                    run_id = %run.run_id,
                    id,
                    "sweep refused the run's recorded {what}: it is the sweeper's or the daemon's own"
                );
            }
        }
        let root = table
            .iter()
            .find(|entry| Some((entry.pid, entry.start_time)) == run.root);
        if let Some(root) = root.filter(|root| protected(root, own)) {
            tracing::warn!(
                run_id = %run.run_id,
                pid = root.pid,
                pgid = root.pgid,
                sid = root.sid,
                "sweep refused the run's root: it is in the sweeper's or the daemon's own group or session"
            );
        }
    }
}

/// Send `signal` to each member still running as that same process, never
/// to one in a group or session in `own`.
fn signal(members: &HashSet<Member>, table: &[Entry], own: &[u32], signal: libc::c_int) {
    for entry in table {
        if members.contains(&(entry.pid, entry.start_time)) {
            if protected(entry, own) {
                tracing::warn!(
                    pid = entry.pid,
                    pgid = entry.pgid,
                    sid = entry.sid,
                    "sweep refused to signal a process in its own or the daemon's group or session"
                );
                continue;
            }
            // SAFETY: no pointer arguments; the pid was matched with its start
            // time in this scan.
            unsafe { libc::kill(entry.pid as libc::pid_t, signal) };
        }
    }
}

/// The process group and session of `pid` (for the guardian: the daemon's,
/// which are never a run's), read while it is alive.
pub fn group_and_session_of(pid: u32) -> Vec<u32> {
    // SAFETY: no pointer arguments; failures return -1, filtered out.
    let ids = unsafe {
        [
            libc::getpgid(pid as libc::pid_t),
            libc::getsid(pid as libc::pid_t),
        ]
    };
    ids.into_iter()
        .filter(|id| *id > 0)
        .map(|id| id as u32)
        .collect()
}

/// This process's own pid, group and session: never swept.
pub fn own_ids() -> Vec<u32> {
    // SAFETY: no pointer arguments.
    unsafe {
        vec![
            libc::getpid() as u32,
            libc::getpgrp() as u32,
            libc::getsid(0) as u32,
        ]
    }
}

pub fn current_uid() -> u32 {
    // SAFETY: no arguments.
    unsafe { libc::getuid() }
}
