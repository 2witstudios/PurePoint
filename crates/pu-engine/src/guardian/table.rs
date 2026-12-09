//! The process table, as the guardian's tree-sweep reads it (C14): every
//! process this user may inspect, with what a sweep matches on — parent,
//! process group, session, start time — and its environment's `PU_RUN_ID`.

use crate::engine_state::RUN_ID_ENV;

/// One process. `start_time` uses the same units as
/// [`crate::engine_state::ProcessIdentity`], so a pid plus start time from
/// either names the same process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Entry {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub sid: u32,
    pub start_time: u64,
    pub uid: u32,
    pub zombie: bool,
    /// macOS: the process responsible for it (C14 Rev 2.2.6); 0 where
    /// unknown or on other platforms.
    pub responsible: u32,
}

/// Whether this platform shows other processes' environments to this user.
/// macOS does not (`KERN_PROCARGS2` omits the environment block), so the
/// `PU_RUN_ID` sweep there finds nothing.
pub const ENVIRONMENT_READABLE: bool = cfg!(target_os = "linux");

/// Every process now. Unreadable processes (exited mid-scan, other users'
/// on macOS) are skipped.
pub fn snapshot() -> Vec<Entry> {
    imp::snapshot()
}

/// The `PU_RUN_ID` in `pid`'s environment, if it can be read and has one.
/// Only this user's processes are read.
pub fn run_id_of(pid: u32) -> Option<String> {
    let prefix = format!("{RUN_ID_ENV}=");
    imp::environment(pid)?
        .split(|b| *b == 0)
        .find_map(|entry| entry.strip_prefix(prefix.as_bytes()))
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

#[cfg(target_os = "linux")]
mod imp {
    use std::os::unix::fs::MetadataExt as _;

    use super::Entry;

    pub(super) fn snapshot() -> Vec<Entry> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|entry| {
                let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
                let uid = entry.metadata().ok()?.uid();
                let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
                let rest = &stat[stat.rfind(')')? + 1..];
                let fields: Vec<&str> = rest.split_whitespace().collect();
                // fields[0] is field 3 (state): field n is fields[n - 3].
                Some(Entry {
                    pid,
                    ppid: fields.get(1)?.parse().ok()?,
                    pgid: fields.get(2)?.parse().ok()?,
                    sid: fields.get(3)?.parse().ok()?,
                    start_time: fields.get(19)?.parse().ok()?,
                    uid,
                    zombie: *fields.first()? == "Z",
                    responsible: 0,
                })
            })
            .collect()
    }

    pub(super) fn environment(pid: u32) -> Option<Vec<u8>> {
        std::fs::read(format!("/proc/{pid}/environ")).ok()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::mem::size_of;

    use super::Entry;

    fn pids() -> Vec<libc::pid_t> {
        // SAFETY: a NULL buffer asks for the count.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }
        let mut capacity = count as usize + 64;
        loop {
            let mut pids: Vec<libc::pid_t> = vec![0; capacity];
            let Ok(bytes) = libc::c_int::try_from(pids.len() * size_of::<libc::pid_t>()) else {
                return Vec::new();
            };
            // SAFETY: the buffer holds `bytes` bytes.
            let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
            if listed <= 0 {
                return Vec::new();
            }
            if (listed as usize) < capacity {
                pids.truncate(listed as usize);
                return pids;
            }
            capacity *= 2;
        }
    }

    pub(super) fn snapshot() -> Vec<Entry> {
        let info_size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        pids()
            .into_iter()
            .filter(|&pid| pid > 0)
            .filter_map(|pid| {
                // SAFETY: proc_bsdinfo is plain data, written up to its size.
                let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
                let read = unsafe {
                    libc::proc_pidinfo(
                        pid,
                        libc::PROC_PIDTBSDINFO,
                        0,
                        (&mut info as *mut libc::proc_bsdinfo).cast(),
                        info_size,
                    )
                };
                if read != info_size {
                    return None;
                }
                // SAFETY: no pointer arguments.
                let sid = unsafe { libc::getsid(pid) };
                Some(Entry {
                    pid: pid as u32,
                    ppid: info.pbi_ppid,
                    pgid: info.pbi_pgid,
                    sid: u32::try_from(sid).unwrap_or(0),
                    start_time: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
                    uid: info.pbi_uid,
                    zombie: info.pbi_status == libc::SZOMB,
                    responsible: crate::guardian::responsibility::responsible_for(pid as u32)
                        .unwrap_or(0),
                })
            })
            .collect()
    }

    /// The environment block from `KERN_PROCARGS2`: argc, the executable
    /// path, padding, argc arguments, then the environment, NUL-separated.
    pub(super) fn environment(pid: u32) -> Option<Vec<u8>> {
        // The largest argument block the kernel allows sizes the buffer.
        let mut argmax: libc::c_int = 0;
        let mut argmax_size = size_of::<libc::c_int>();
        let mut argmax_mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        // SAFETY: `argmax` holds `argmax_size` bytes.
        let sized = unsafe {
            libc::sysctl(
                argmax_mib.as_mut_ptr(),
                2,
                (&mut argmax as *mut libc::c_int).cast(),
                &mut argmax_size,
                std::ptr::null_mut(),
                0,
            )
        };
        if sized != 0 || argmax <= 0 {
            return None;
        }
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
        let mut size = argmax as libc::size_t;
        let mut buffer = vec![0u8; size];
        // SAFETY: the buffer holds `size` bytes.
        let read = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 || size < size_of::<libc::c_int>() {
            return None;
        }
        buffer.truncate(size);
        let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
        let mut rest = &buffer[4..];
        // The executable path, then NUL padding.
        let path_end = rest.iter().position(|b| *b == 0)?;
        rest = &rest[path_end..];
        let first = rest.iter().position(|b| *b != 0)?;
        rest = &rest[first..];
        for _ in 0..argc {
            let end = rest.iter().position(|b| *b == 0)?;
            rest = rest.get(end + 1..)?;
        }
        Some(rest.to_vec())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod imp {
    use super::Entry;

    pub(super) fn snapshot() -> Vec<Entry> {
        Vec::new()
    }

    pub(super) fn environment(_pid: u32) -> Option<Vec<u8>> {
        None
    }
}
