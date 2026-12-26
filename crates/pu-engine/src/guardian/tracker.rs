//! The daemon's own record of each run's members (C14 Rev 2.2.6, P0 gate
//! A2). While a run's root lives, one scan for all runs learns its members
//! (its session, process group and descendants, kept after they are
//! reparented; on macOS also whatever names a self-responsible root). When
//! the root exits normally, what was learned is swept, with the run's cgroup
//! leaf, before the run is recorded exited and its capacity released: a
//! backgrounded or detached child does not outlive its run.

use std::collections::HashMap;
use std::sync::{Mutex, Once};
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

/// The runs with a member that has one of `ids`, which are a process's own,
/// its session's and its group's, and that started no later than it did, at
/// `started`. A session keeps its leader's ID in use after the leader is gone.
pub fn runs_of(ids: [u32; 3], started: u64) -> Vec<String> {
    let [own, ..] = ids;
    let is_member = |&(pid, at): &Member| {
        ids.contains(&pid)
            && if pid == own {
                at == started
            } else {
                at <= started
            }
    };
    let runs = runs();
    let trees = runs.iter().flat_map(HashMap::values);
    trees
        .filter(|tree| tree.known.iter().any(is_member))
        .map(|tree| tree.run_id.clone())
        .collect()
}

/// The members of `run_id` seen so far.
pub fn seen(run_id: &str) -> std::collections::HashSet<Member> {
    let runs = runs();
    let tree = runs.as_ref().and_then(|runs| runs.get(run_id));
    tree.map(|tree| tree.known.clone()).unwrap_or_default()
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
