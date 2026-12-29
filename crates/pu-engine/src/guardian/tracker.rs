//! The daemon's own record of each run's members (C14 Rev 2.2.6, P0 gate
//! A2). While a run's root lives, one scan for all runs learns its members
//! (its session, process group and descendants, kept after they are
//! reparented; on macOS also whatever names a self-responsible root). When
//! the root exits normally, what was learned is swept, with the run's cgroup
//! leaf, before the run is recorded exited and its capacity released: a
//! backgrounded or detached child does not outlive its run.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::guardian::sweep::{self, Member, RunTree};
use crate::guardian::table;

/// One scan for every tracked run: macOS follows forks this often (C14 Rev
/// 2.2.4); elsewhere the guardian's interval.
const SCAN: Duration = if cfg!(target_os = "macos") {
    Duration::from_millis(100)
} else {
    Duration::from_millis(500)
};

/// How often what outlives its root is looked for, when nothing else runs.
const LEFT_SCAN: Duration = Duration::from_secs(2);

struct Tracked {
    tree: RunTree,
    /// The members whose ID still names them, or a session or group that one
    /// of them led. The ID of any other can be somebody else's by now.
    leaders: HashSet<Member>,
    /// Its root is gone: called once everything else is.
    gone: Option<Gone>,
}

type Gone = Box<dyn FnOnce() + Send>;

static RUNS: Mutex<Option<HashMap<String, Tracked>>> = Mutex::new(None);
/// The thread that scans, to wake it from [`LEFT_SCAN`]'s long pause.
static SCANNER: OnceLock<Option<std::thread::Thread>> = OnceLock::new();

fn runs() -> std::sync::MutexGuard<'static, Option<HashMap<String, Tracked>>> {
    RUNS.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Start learning `run_id`'s members; `root` leads its own session. If it has
/// ended already, no scan sees it, and what it left is known by its ID.
pub fn track(run_id: &str, root: Member) {
    let tree = RunTree {
        root: Some(root),
        pgid: Some(root.0),
        sid: Some(root.0),
        ..RunTree::new(run_id)
    };
    runs().get_or_insert_with(HashMap::new).insert(
        run_id.to_string(),
        Tracked {
            tree,
            leaders: HashSet::from([root]),
            gone: None,
        },
    );
    let scanner = SCANNER.get_or_init(|| {
        let looks = || loop {
            std::thread::park_timeout(if only_left_overs() { LEFT_SCAN } else { SCAN });
            scan();
        };
        let thread = std::thread::Builder::new().name("pu-run-members".into());
        Some(thread.spawn(looks).ok()?.thread().clone())
    });
    if let Some(scanner) = scanner {
        scanner.unpark();
    }
    scan();
}

/// The root `pid` of `run_id` ended before anything could be told of it. What
/// it left in its session or group is the run's all the same. An ID that a
/// group or session still has is given to nobody else, so if a process has
/// `pid` now, the root left nothing there and the ID is that one's. From here
/// on each is named by its own ID and start time, never by `pid`: what one of
/// them starts just before it ends itself is missed.
pub fn track_left_by(run_id: &str, pid: u32) {
    // The table leaves out other users' processes on macOS, and this doesn't.
    // SAFETY: signal 0 only asks.
    let taken = unsafe { libc::kill(pid.cast_signed(), 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if taken && !crate::os::is_zombie(pid.cast_signed()) {
        return;
    }
    let table = table::snapshot();
    let led = RunTree {
        root: Some((pid, 0)),
        pgid: Some(pid),
        sid: Some(pid),
        ..RunTree::new(run_id)
    };
    let left = sweep::members(&led, &table, sweep::current_uid(), &sweep::own_ids(), None);
    if left.is_empty() {
        return;
    }
    runs().get_or_insert_with(HashMap::new).insert(
        run_id.to_string(),
        Tracked {
            tree: RunTree {
                known: left.clone(),
                ..RunTree::new(run_id)
            },
            leaders: left,
            gone: None,
        },
    );
}

/// The runs that the process `own` belongs to: it is a member itself, or one
/// led its session or group, whose IDs are `led`. `alive` says when the
/// process that has an ID now started. A session or group keeps its leader's
/// ID in use after the leader is gone, but not after its last member is.
pub fn runs_of(own: Member, led: [u32; 2], alive: impl Fn(u32) -> Option<u64>) -> Vec<String> {
    let leads = |&(pid, at): &Member| {
        led.contains(&pid) && at <= own.1 && alive(pid).is_none_or(|now| now == at)
    };
    let runs = runs();
    let runs = runs.iter().flat_map(HashMap::values);
    runs.filter(|run| run.tree.known.contains(&own) || run.leaders.iter().any(leads))
        .map(|run| run.tree.run_id.clone())
        .collect()
}

/// The root of `run_id` is gone. Call `gone` once everything it started is.
pub fn until_gone(run_id: &str, gone: impl FnOnce() + Send + 'static) {
    if let Some(run) = runs().as_mut().and_then(|runs| runs.get_mut(run_id)) {
        run.gone = Some(Box::new(gone));
    } else {
        return gone();
    }
    scan();
}

fn only_left_overs() -> bool {
    let runs = runs();
    let mut runs = runs.iter().flat_map(HashMap::values);
    runs.all(|run| run.gone.is_some())
}

/// The members of `run_id` seen so far.
pub fn seen(run_id: &str) -> std::collections::HashSet<Member> {
    let runs = runs();
    let run = runs.as_ref().and_then(|runs| runs.get(run_id));
    run.map(|run| run.tree.known.clone()).unwrap_or_default()
}

/// Stop tracking `run_id` and return everything learned about it.
pub fn finish(run_id: &str) -> Option<RunTree> {
    scan();
    Some(runs().as_mut()?.remove(run_id)?.tree)
}

fn scan() {
    if runs().as_ref().is_none_or(HashMap::is_empty) {
        return;
    }
    let table = table::snapshot();
    let (uid, own) = (sweep::current_uid(), sweep::own_ids());
    let mut gone = Vec::new();
    if let Some(runs) = runs().as_mut() {
        let alive: HashMap<u32, u64> = table.iter().map(|e| (e.pid, e.start_time)).collect();
        let led: HashSet<u32> = table.iter().flat_map(|e| [e.pgid, e.sid]).collect();
        runs.retain(|_, run| {
            let found = sweep::members(&run.tree, &table, uid, &own, None);
            let over = found.is_empty() && run.gone.is_some();
            if over {
                gone.extend(run.gone.take());
            }
            run.leaders.extend(&found);
            run.leaders.retain(|(pid, at)| match alive.get(pid) {
                Some(now) => now == at,
                None => led.contains(pid),
            });
            run.tree.known.extend(found);
            !over
        });
    }
    for gone in gone {
        gone();
    }
}

#[cfg(test)]
#[path = "tracker_tests.rs"]
mod tests;
