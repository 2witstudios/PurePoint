//! One process and the ones above it, read a process at a time: this runs
//! for every connection, so it never lists them all.

/// A process, with what ties it to an agent's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Process {
    pub pid: u32,
    pub parent: u32,
    /// When it started, in the platform's own unit, or 0 where another
    /// user's process doesn't say. A process ID alone can be reused.
    pub started: u64,
    /// Its process group and session (Unix; 0 elsewhere). They outlive the
    /// parent of a process sent to the background.
    pub group: u32,
    pub session: u32,
}

/// Why a process can't be looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unread {
    Gone,
    /// It is there, and this user may not look. macOS tells anyone.
    #[cfg_attr(target_os = "macos", expect(dead_code))]
    Hidden,
}

impl Process {
    pub fn of(pid: u32) -> Option<Self> {
        imp::read(pid).ok()
    }

    /// [`Self::of`], also for one that has ended and wasn't collected yet.
    pub fn even_ended(pid: u32) -> Option<Self> {
        Self::of(pid).or_else(|| imp::read_ended(pid))
    }

    /// The process `pid` that the daemon just started, which leads its own
    /// session or group. If it has been collected already, only its ID is left.
    /// That stays taken as long as anything it started is in its session or
    /// group, which is how that is still found.
    pub fn just_started(pid: u32) -> Self {
        Self::even_ended(pid).unwrap_or(Self {
            pid,
            parent: 0,
            started: 0,
            group: pid,
            session: pid,
        })
    }

    /// Whether it is `root`, or in the session or group `root` leads.
    pub fn belongs_to(&self, root: &Process) -> bool {
        if self.pid == root.pid {
            return self.started == root.started;
        }
        // Everything the daemon registers leads a session or a group, whose
        // ID is its own process ID. Nothing else takes that ID while one
        // member lives.
        cfg!(unix) && (self.group == root.pid || self.session == root.pid)
    }
}

/// Whether the daemon started `process`, whoever for: it is a child of the
/// daemon, or in the session or group that the daemon leads.
pub(super) fn is_the_daemons(process: &Process) -> bool {
    let daemon = std::process::id();
    if process.pid == daemon {
        return false;
    }
    if process.parent == daemon {
        // On Windows it can be the child of an earlier process with that ID.
        return !cfg!(windows)
            || Process::of(daemon).is_none_or(|daemon| process.started >= daemon.started);
    }
    cfg!(unix) && (process.group == daemon || process.session == daemon)
}

/// `pid` and the processes above it, nearest first.
pub(super) fn line_of(pid: u32, deepest: usize) -> Result<Vec<Process>, Unread> {
    let mut line = vec![imp::read(pid)?];
    // One whose parent is gone may still have the leader of its session or
    // group, as `(command &)` has.
    let mut others = vec![line[0].session, line[0].group];
    let mut next = Some(line[0].parent);
    while line.len() < deepest {
        let Some(pid) = next.take().or_else(|| others.pop()) else {
            break;
        };
        if pid <= 1 || line.iter().any(|seen| seen.pid == pid) {
            continue;
        }
        // Also one that has ended: a command of the daemon's can be over before
        // it is registered, and what it left has to wait for that.
        let Some(process) = Process::even_ended(pid) else {
            continue;
        };
        // Windows leaves a dead parent's ID in its children, and gives it to
        // a process started later. Elsewhere a parent is always the parent,
        // and a changed clock could make it look younger.
        if cfg!(windows) && process.started > line[line.len() - 1].started {
            continue;
        }
        next = Some(process.parent);
        others.extend([process.session, process.group]);
        line.push(process);
    }
    Ok(line)
}

/// The runs that `process` was seen to come from before it was detached.
pub(super) fn runs_that_left(process: &Process) -> Vec<String> {
    #[cfg(unix)]
    {
        let mut runs = crate::guardian::tracker::runs_of(
            (process.pid, process.started),
            [process.session, process.group],
            |pid| Process::of(pid).map(|now| now.started),
        );
        runs.extend(imp::cgroup_names(process.pid));
        if crate::guardian::table::ENVIRONMENT_READABLE {
            runs.extend(crate::guardian::table::run_id_of(process.pid));
        }
        runs
    }
    #[cfg(not(unix))]
    {
        let _ = process;
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Process, Unread};

    pub(super) fn read(pid: u32) -> Result<Process, Unread> {
        let stat =
            std::fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|_| Unread::Gone)?;
        parse(pid, &stat).ok_or(Unread::Hidden)
    }

    /// `/proc` names it like any other until it is collected.
    pub(super) fn read_ended(_pid: u32) -> Option<Process> {
        None
    }

    fn parse(pid: u32, stat: &str) -> Option<Process> {
        // The name, field 2, may hold spaces and parentheses.
        let rest = &stat[stat.rfind(')')? + 1..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // `fields[0]` is field 3, so field n is `fields[n - 3]`.
        let id = |n: usize| fields.get(n - 3)?.parse::<i64>().ok();
        Some(Process {
            pid,
            parent: u32::try_from(id(4)?).ok()?,
            group: u32::try_from(id(5)?).unwrap_or(0),
            session: u32::try_from(id(6)?).unwrap_or(0),
            started: fields.get(22 - 3)?.parse().ok()?,
        })
    }

    /// The names in its cgroup's path. A run's own cgroup is named after it,
    /// and nothing it starts can leave that by detaching.
    pub(super) fn cgroup_names(pid: u32) -> Vec<String> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        let path = text.lines().find_map(|line| line.strip_prefix("0::"));
        let names = path.into_iter().flat_map(|path| path.split('/'));
        names.rev().map(str::to_owned).collect()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::mem::size_of;

    use super::{Process, Unread};

    fn info<T>(pid: u32, flavor: libc::c_int) -> Option<T> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let size = libc::c_int::try_from(size_of::<T>()).ok()?;
        let mut info = std::mem::MaybeUninit::<T>::zeroed();
        // SAFETY: the buffer is `size` bytes, and both kinds asked for below
        // are plain data for which zeroes are valid.
        unsafe {
            let read = libc::proc_pidinfo(pid, flavor, 0, info.as_mut_ptr().cast(), size);
            (read == size).then(|| info.assume_init())
        }
    }

    pub(super) fn read(pid: u32) -> Result<Process, Unread> {
        // The short kind is told of any user's process, so `sudo` between an
        // agent and its command hides nothing. The full one, with the start
        // time, only of this user's, as every run is.
        let short: libc::proc_bsdshortinfo =
            info(pid, libc::PROC_PIDT_SHORTBSDINFO).ok_or(Unread::Gone)?;
        let full: Option<libc::proc_bsdinfo> = info(pid, libc::PROC_PIDTBSDINFO);
        // SAFETY: no pointer arguments.
        let session = unsafe { libc::getsid(pid as libc::pid_t) };
        Ok(Process {
            pid,
            parent: short.pbsi_ppid,
            group: short.pbsi_pgid,
            session: u32::try_from(session).unwrap_or(0),
            started: full.map_or(0, |full| {
                full.pbi_start_tvsec * 1_000_000 + full.pbi_start_tvusec
            }),
        })
    }

    /// `proc_pidinfo` and `getsid` tell nothing of a process that has ended;
    /// `KERN_PROC_PID` does until it is collected, all but its session.
    pub(super) fn read_ended(pid: u32) -> Option<Process> {
        // `struct kinfo_proc` of <sys/sysctl.h>, which `libc` doesn't have. Its
        // layout is part of the system's binary interface.
        const SIZE: usize = 648;
        const STARTED_SEC: usize = 0;
        const STARTED_USEC: usize = 8;
        const PID: usize = 40;
        const PARENT: usize = 560;
        const GROUP: usize = 564;
        let id = libc::c_int::try_from(pid).ok()?;
        let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, id];
        let mut info = [0u8; SIZE];
        let mut size = SIZE;
        // SAFETY: `info` holds `size` bytes, and `mib` four entries.
        let answered = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                4,
                info.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if answered != 0 || size != SIZE {
            return None;
        }
        let number = |at: usize| u32::from_ne_bytes(info[at..at + 4].try_into().unwrap());
        let seconds = u64::from_ne_bytes(info[STARTED_SEC..][..8].try_into().unwrap());
        (number(PID) == pid).then(|| Process {
            pid,
            parent: number(PARENT),
            started: seconds * 1_000_000 + u64::from(number(STARTED_USEC)),
            group: number(GROUP),
            session: 0,
        })
    }

    pub(super) fn cgroup_names(_pid: u32) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(windows)]
mod imp {
    use super::{Process, Unread};

    pub(super) fn read_ended(_pid: u32) -> Option<Process> {
        None
    }

    pub(super) fn read(pid: u32) -> Result<Process, Unread> {
        // An elevated client's process can't be opened, and that is all the
        // system says of it.
        let hidden = || match crate::win_proc::is_listed(pid) {
            true => Unread::Hidden,
            false => Unread::Gone,
        };
        Ok(Process {
            pid,
            parent: crate::win_proc::parent_of(pid).ok_or_else(hidden)?,
            started: crate::win_proc::creation_filetime(pid).ok_or_else(hidden)?,
            group: 0,
            session: 0,
        })
    }
}
