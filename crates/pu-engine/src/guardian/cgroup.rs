//! Delegated cgroup v2 leaves (Hub mesh C14, mechanism `cgroup`), Linux only.
//!
//! When the daemon's own cgroup is delegated to its user (it may create child
//! cgroups and move processes between them), each run gets a leaf
//! `<daemon cgroup>/pu-<incarnation>/<run_id>`. The run's first process joins
//! it between fork and exec, so everything the run ever starts is inside it,
//! whatever it does to its session, process group or environment. Killing a
//! run is then: freeze the leaf, write `cgroup.kill`, wait until it is empty,
//! remove it (before Linux 5.14, which has no `cgroup.kill`, a SIGKILL loop
//! over `cgroup.procs`). Without delegation the daemon falls back to the
//! guardian's tree-sweep.

use std::path::{Path, PathBuf};
use std::time::Instant;

/// The `lifetime_mechanism` of an incarnation whose runs have leaves.
pub const MECHANISM: &str = "cgroup";

/// Where the unified hierarchy is mounted.
const ROOT: &str = "/sys/fs/cgroup";

/// The directory of a cgroup named by its path in `/proc/<pid>/cgroup`.
pub fn dir_of(path: &str) -> PathBuf {
    Path::new(ROOT).join(path.trim_start_matches('/'))
}

/// True when `path` (from `/proc/<pid>/cgroup`) is `run_id`'s leaf.
pub fn is_run_leaf(path: &str, run_id: &str) -> bool {
    let path = Path::new(path);
    path.file_name().is_some_and(|name| name == run_id)
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("pu-i-"))
}

/// The leaf directory recorded in a run's identity, if the run had one.
pub fn leaf_of(identity_cgroup: Option<&str>, run_id: &str) -> Option<PathBuf> {
    identity_cgroup
        .filter(|path| is_run_leaf(path, run_id))
        .map(dir_of)
}

/// The leaf of `run_id` (of `incarnation_id`) that still exists: the one in
/// its recorded identity, else the one under this process's own cgroup (the
/// guardian and a restarted daemon usually share the dead daemon's cgroup).
pub fn existing_leaf(
    identity_cgroup: Option<&str>,
    incarnation_id: &str,
    run_id: &str,
) -> Option<PathBuf> {
    leaf_of(identity_cgroup, run_id)
        .or_else(|| Some(own_dir()?.join(format!("pu-{incarnation_id}")).join(run_id)))
        .filter(|dir| dir.is_dir())
}

/// The daemon's delegated base for one incarnation.
#[derive(Debug)]
pub struct Delegation {
    base: PathBuf,
}

/// A run's leaf, created before its process; the child writes to `procs`.
#[derive(Debug)]
pub struct Leaf {
    pub dir: PathBuf,
    pub procs: std::fs::File,
}

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{Delegation, Leaf};

    /// This process's cgroup directory (cgroup v2 only).
    pub fn own_dir() -> Option<PathBuf> {
        let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
        Some(super::dir_of(path.trim()))
    }

    fn writable(path: &Path) -> bool {
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: a valid C string and a mode constant.
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    }

    /// Whether the daemon may create leaves and move its children into them:
    /// its cgroup and the cgroup's `cgroup.procs` are writable, and a child
    /// cgroup can be made whose `cgroup.procs` is writable.
    pub fn delegated() -> Option<PathBuf> {
        let own = own_dir()?;
        if !writable(&own) || !writable(&own.join("cgroup.procs")) {
            return None;
        }
        let probe = own.join(format!("pu-probe-{}", std::process::id()));
        std::fs::create_dir(&probe).ok()?;
        let usable = writable(&probe.join("cgroup.procs"));
        let _ = std::fs::remove_dir(&probe);
        usable.then_some(own)
    }

    impl Delegation {
        /// The base for `incarnation_id` under the delegated cgroup `own`.
        pub fn create(own: &Path, incarnation_id: &str) -> std::io::Result<Self> {
            let base = own.join(format!("pu-{incarnation_id}"));
            match std::fs::create_dir(&base) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            Ok(Self { base })
        }

        /// Make `run_id`'s leaf and open its `cgroup.procs` for the child.
        pub fn leaf(&self, run_id: &str) -> std::io::Result<Leaf> {
            let dir = self.base.join(run_id);
            match std::fs::create_dir(&dir) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            let procs = std::fs::OpenOptions::new()
                .write(true)
                .open(dir.join("cgroup.procs"));
            match procs {
                Ok(procs) => Ok(Leaf { dir, procs }),
                Err(error) => {
                    let _ = std::fs::remove_dir(&dir);
                    Err(error)
                }
            }
        }
    }

    /// True while the leaf still has a process in it.
    fn populated(dir: &Path) -> Option<bool> {
        let events = std::fs::read_to_string(dir.join("cgroup.events")).ok()?;
        events
            .lines()
            .find_map(|line| line.strip_prefix("populated "))
            .map(|value| value.trim() != "0")
    }

    /// Freeze, kill and remove the leaf. True once it is gone, or was never
    /// there; false if processes were still in it at `deadline`.
    pub fn kill(dir: &Path, deadline: Instant) -> bool {
        if !dir.exists() {
            return true;
        }
        // Freezing first stops the run from forking while it is killed;
        // `cgroup.kill` itself already covers new children.
        let _ = std::fs::write(dir.join("cgroup.freeze"), "1");
        // Before Linux 5.14 there is no `cgroup.kill`: SIGKILL every member
        // listed in `cgroup.procs` until it is empty. A frozen process still
        // dies of SIGKILL.
        let killed = std::fs::write(dir.join("cgroup.kill"), "1").is_ok();
        loop {
            if !killed {
                for pid in std::fs::read_to_string(dir.join("cgroup.procs"))
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|line| line.trim().parse::<libc::pid_t>().ok())
                    .filter(|pid| *pid > 1)
                {
                    // SAFETY: a signal to a pid listed in the run's own leaf.
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            }
            match populated(dir) {
                None => return !dir.exists(),
                Some(false) => {
                    // A leaf made by another incarnation's base may still hold
                    // an empty child; removal is best effort.
                    let _ = std::fs::remove_dir(dir);
                    return true;
                }
                Some(true) if Instant::now() >= deadline => return false,
                Some(true) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// Remove a run's leaf if it is empty; never fails. Its base stays, empty
    /// or not: the daemon makes the next run's leaf there. Only
    /// [`super::kill_base`] removes a base.
    pub fn remove_leaf(dir: &Path) {
        let _ = std::fs::remove_dir(dir);
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use super::{Delegation, Leaf};

    pub fn own_dir() -> Option<PathBuf> {
        None
    }

    pub fn delegated() -> Option<PathBuf> {
        None
    }

    impl Delegation {
        pub fn create(_own: &Path, _incarnation_id: &str) -> std::io::Result<Self> {
            Err(std::io::ErrorKind::Unsupported.into())
        }

        pub fn leaf(&self, _run_id: &str) -> std::io::Result<Leaf> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
    }

    pub fn kill(dir: &Path, _deadline: Instant) -> bool {
        !dir.exists()
    }

    pub fn remove_leaf(_dir: &Path) {}
}

pub use imp::{delegated, own_dir, remove_leaf};

/// Freeze, kill and remove a run's leaf; see the Linux implementation.
pub fn kill(dir: &Path, deadline: Instant) -> bool {
    imp::kill(dir, deadline)
}

impl Delegation {
    pub fn base(&self) -> &Path {
        &self.base
    }
}

/// The base an incarnation's leaves live in, under the daemon's cgroup.
pub fn base_of(own: &Path, incarnation_id: &str) -> PathBuf {
    own.join(format!("pu-{incarnation_id}"))
}

/// Kill every leaf left in an incarnation's `base`, then remove it (P0 gate
/// A2 and C6): a dead incarnation's leftovers, or this one's at a clean
/// shutdown. True once the base is gone or was never there.
pub fn kill_base(base: &Path, deadline: Instant) -> bool {
    let Ok(entries) = std::fs::read_dir(base) else {
        return !base.exists();
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            kill(&entry.path(), deadline);
        }
    }
    let _ = std::fs::remove_dir(base);
    !base.exists()
}

/// The incarnation IDs whose bases are under `own` (`pu-i-…`).
pub fn bases_under(own: &Path) -> Vec<String> {
    std::fs::read_dir(own)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    name.strip_prefix("pu-")
                        .filter(|id| id.starts_with("i-"))
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_cgroup_paths_should_recognise_only_this_runs_leaf() {
        let run = "r-abcdefghijklmnop";
        assert!(is_run_leaf(
            &format!("/user.slice/x/pu-i-0123456789abcdef/{run}"),
            run
        ));
        assert!(!is_run_leaf(&format!("/user.slice/x/{run}"), run));
        assert!(!is_run_leaf(
            "/user.slice/x/pu-i-0123456789abcdef/r-other",
            run
        ));
        assert!(!is_run_leaf("/", run));
        assert_eq!(
            leaf_of(Some(&format!("/a/pu-i-x/{run}")), run),
            Some(PathBuf::from(format!("/sys/fs/cgroup/a/pu-i-x/{run}")))
        );
        assert_eq!(leaf_of(Some("/a/b"), run), None);
        assert_eq!(leaf_of(None, run), None);
    }
}
