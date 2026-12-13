//! Process identity (C11): a pid alone never identifies a process, because pids
//! are reused. A process is the same one only when its pid and its start time
//! both match.
//!
//! Start times are compared for equality only, so each platform keeps its
//! native unit: Linux clock ticks since boot (`/proc/<pid>/stat` field 22),
//! macOS microseconds since the Unix epoch, Windows FILETIME ticks.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProcessIdentity {
    Unix {
        pid: u32,
        start_time: u64,
        pgid: u32,
        sid: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cgroup: Option<String>,
    },
    Windows {
        pid: u32,
        creation_time: u64,
    },
}

impl ProcessIdentity {
    pub fn pid(&self) -> u32 {
        match self {
            Self::Unix { pid, .. } | Self::Windows { pid, .. } => *pid,
        }
    }

    /// The identity of a process that makes itself a session (or group)
    /// leader at start, once it has: until then it shows its parent's group
    /// and session, which must never be recorded as its own.
    pub async fn capture_leader(pid: u32) -> Option<Self> {
        for _ in 0..100 {
            match Self::capture(pid) {
                Some(Self::Unix { pgid, .. }) if pgid != pid => {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
                identity => return identity,
            }
        }
        Self::capture(pid)
    }

    /// The identity of the live process `pid`, or `None` if there is none (or
    /// it cannot be read).
    pub fn capture(pid: u32) -> Option<Self> {
        imp::capture(pid)
    }

    /// Whether the process this identity names is still running: same pid and
    /// same start time.
    pub fn is_alive(&self) -> bool {
        Self::capture(self.pid()).is_some_and(|now| now.same_process(self))
    }

    fn same_process(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Unix {
                    pid: a,
                    start_time: sa,
                    ..
                },
                Self::Unix {
                    pid: b,
                    start_time: sb,
                    ..
                },
            ) => a == b && sa == sb,
            (
                Self::Windows {
                    pid: a,
                    creation_time: ca,
                },
                Self::Windows {
                    pid: b,
                    creation_time: cb,
                },
            ) => a == b && ca == cb,
            _ => false,
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::ProcessIdentity;

    pub(super) fn capture(pid: u32) -> Option<ProcessIdentity> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The command name (field 2) may contain spaces and parentheses; the
        // fields after it start past the last ')'.
        let rest = &stat[stat.rfind(')')? + 1..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // `fields[0]` is field 3 (state), so field n is `fields[n - 3]`.
        let pgid = fields.get(2)?.parse().ok()?;
        let sid = fields.get(3)?.parse().ok()?;
        let start_time = fields.get(19)?.parse().ok()?;
        let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("0::").map(str::to_string))
            });
        Some(ProcessIdentity::Unix {
            pid,
            start_time,
            pgid,
            sid,
            cgroup,
        })
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::ProcessIdentity;

    pub(super) fn capture(pid: u32) -> Option<ProcessIdentity> {
        let raw_pid = i32::try_from(pid).ok()?;
        // SAFETY: proc_bsdinfo is plain data, and proc_pidinfo writes at most
        // `size` bytes into it.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
        let written = unsafe {
            libc::proc_pidinfo(
                raw_pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        if written != size {
            return None;
        }
        // SAFETY: getsid has no pointer arguments.
        let sid = unsafe { libc::getsid(raw_pid) };
        Some(ProcessIdentity::Unix {
            pid,
            start_time: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            pgid: info.pbi_pgid,
            sid: u32::try_from(sid).ok()?,
            cgroup: None,
        })
    }
}

#[cfg(windows)]
mod imp {
    use super::ProcessIdentity;

    pub(super) fn capture(pid: u32) -> Option<ProcessIdentity> {
        Some(ProcessIdentity::Windows {
            pid,
            creation_time: crate::win_proc::running_creation_filetime(pid)?,
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use super::ProcessIdentity;

    pub(super) fn capture(_pid: u32) -> Option<ProcessIdentity> {
        None
    }
}
