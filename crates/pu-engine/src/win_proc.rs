//! Shared Windows process creation and introspection (WINAPP-051): Toolhelp32 for the process
//! tree, `GetProcessTimes` for start times and `NtQueryInformationProcess`
//! for command lines — never `ps` or `lsof`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, SystemTime};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE, UNICODE_STRING,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    DeleteProcThreadAttributeList, GetExitCodeProcess, GetProcessTimes,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess,
    PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, PROCESS_BASIC_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, UpdateProcThreadAttribute,
};

pub(crate) mod contained;

/// `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE`: without it a
/// packaged (MSIX, Store) app such as the Store pwsh creates its children
/// outside its job (WIN-1.1 section 5, MESH-ISSUE.60).
const DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE: u32 = 2;

/// A proc-thread attribute list, deleted on drop.
pub(crate) struct AttributeList {
    buf: Vec<usize>,
    /// The attributes set, for tests to check.
    #[cfg(test)]
    attributes: Vec<u32>,
}

impl AttributeList {
    pub(crate) fn new(count: u32) -> io::Result<Self> {
        let mut size = 0usize;
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut buf = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        if unsafe { InitializeProcThreadAttributeList(buf.as_mut_ptr() as _, count, 0, &mut size) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            buf,
            #[cfg(test)]
            attributes: Vec::new(),
        })
    }

    pub(crate) fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buf.as_mut_ptr() as _
    }

    /// `value` must stay valid until the list is used by `CreateProcessW`.
    pub(crate) fn update(
        &mut self,
        attribute: u32,
        value: *const c_void,
        size: usize,
    ) -> io::Result<()> {
        if unsafe {
            UpdateProcThreadAttribute(
                self.as_ptr(),
                0,
                attribute as usize,
                value,
                size,
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        #[cfg(test)]
        self.attributes.push(attribute);
        Ok(())
    }

    /// Keep a packaged app started anywhere in the new process's tree, and
    /// everything it starts, in the tree's job. Every process the engine
    /// contains in a job is started with this.
    pub(crate) fn keep_desktop_apps_in_job(&mut self) -> io::Result<()> {
        static POLICY: u32 = DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE;
        self.update(
            PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY,
            &POLICY as *const u32 as *const c_void,
            std::mem::size_of::<u32>(),
        )
    }

    #[cfg(test)]
    pub(crate) fn attributes(&self) -> &[u32] {
        &self.attributes
    }
}

/// `CREATE_UNICODE_ENVIRONMENT` block: `k=v\0` entries, then a final `\0`.
pub(crate) fn env_block(env: &[(String, String)]) -> io::Result<Vec<u16>> {
    let mut block = Vec::new();
    for (k, v) in env {
        // A leading `=` is legal (`=C:` drive cwds); one after it is not.
        // `char_indices` keeps a multi-byte first character from splitting.
        if k.is_empty()
            || k.char_indices().skip(1).any(|(_, c)| c == '=')
            || k.contains('\0')
            || v.contains('\0')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid environment variable {k:?}"),
            ));
        }
        block.extend(k.encode_utf16());
        block.push(u16::from(b'='));
        block.extend(v.encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

pub(crate) fn create_kill_on_close_job() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW returned a fresh handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// An owned process or snapshot handle.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and owned; it is closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

fn open_process(pid: u32) -> Option<Handle> {
    // SAFETY: OpenProcess has no pointer arguments; a null result is an error.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    (!handle.is_null()).then_some(Handle(handle))
}

/// `pid`'s creation time as a raw FILETIME, only while it is still running.
/// A process that has exited stays queryable while any handle to it is open.
pub(crate) fn running_creation_filetime(pid: u32) -> Option<u64> {
    let process = open_process(pid)?;
    let mut code = 0u32;
    // SAFETY: the handle is open with query rights; `code` is a valid out-pointer.
    let queried = unsafe { GetExitCodeProcess(process.0, &mut code) } != 0;
    if !queried || code != STILL_ACTIVE as u32 {
        return None;
    }
    creation_filetime(pid)
}

/// `pid`'s creation time as a raw FILETIME (100 ns ticks since 1601).
pub(crate) fn creation_filetime(pid: u32) -> Option<u64> {
    let process = open_process(pid)?;
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle is open with query rights; all four out-pointers are valid.
    let ok = unsafe { GetProcessTimes(process.0, created, exited, kernel, user) };
    (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// FILETIME ticks between 1601-01-01 and the Unix epoch.
const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;

pub(crate) fn filetime_to_system_time(filetime: u64) -> Option<SystemTime> {
    let since_epoch = filetime.checked_sub(UNIX_EPOCH_FILETIME)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(since_epoch.checked_mul(100)?))
}

/// When `pid` started, or None if it is gone or not ours to query.
pub(crate) fn process_start_time(pid: u32) -> Option<SystemTime> {
    filetime_to_system_time(creation_filetime(pid)?)
}

/// Every `(pid, parent pid)` pair from one Toolhelp32 snapshot.
fn snapshot_parents() -> Option<Vec<(u32, u32)>> {
    // SAFETY: no pointer arguments; INVALID_HANDLE_VALUE is the error result.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let snapshot = Handle(snapshot);
    // SAFETY: PROCESSENTRY32W is plain data; dwSize is set before use.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut pairs = Vec::new();
    // SAFETY: `entry` is a valid, sized PROCESSENTRY32W for both calls.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    Some(pairs)
}

/// Whether there is a process `pid`, whoever may open it.
pub(crate) fn is_listed(pid: u32) -> bool {
    snapshot_parents().is_none_or(|pairs| pairs.iter().any(|(listed, _)| *listed == pid))
}

/// Parent→children map from `(pid, ppid)` pairs. Windows keeps a dead
/// parent's PID in its children, and that PID can be reused by a process
/// started later, so an edge is kept only when the parent is not younger
/// than the child (when both creation times are known). This also rules out
/// cycles, which would make descendant walks loop.
pub(crate) fn build_tree(
    pairs: &[(u32, u32)],
    created: impl Fn(u32) -> Option<u64>,
) -> HashMap<i32, Vec<i32>> {
    let times: HashMap<u32, Option<u64>> =
        pairs.iter().map(|&(pid, _)| (pid, created(pid))).collect();
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for &(pid, ppid) in pairs {
        if pid == 0 || pid == ppid {
            continue;
        }
        let (Ok(child), Ok(parent)) = (i32::try_from(pid), i32::try_from(ppid)) else {
            continue;
        };
        let child_time = times.get(&pid).copied().flatten();
        let parent_time = times.get(&ppid).copied().flatten();
        if let (Some(c), Some(p)) = (child_time, parent_time)
            && p > c
        {
            continue;
        }
        children.entry(parent).or_default().push(child);
    }
    children
}

/// Parent→children map of every process.
pub(crate) fn process_tree() -> Option<HashMap<i32, Vec<i32>>> {
    Some(build_tree(&snapshot_parents()?, creation_filetime))
}

/// The process that started `pid`, which may be long gone and its ID another
/// process's by now: compare their start times.
pub(crate) fn parent_of(pid: u32) -> Option<u32> {
    let process = open_process(pid)?;
    // SAFETY: PROCESS_BASIC_INFORMATION is plain data.
    let mut info: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32;
    // SAFETY: the handle is open with query rights and `info` is `size` bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessBasicInformation,
            (&raw mut info).cast(),
            size,
            null_mut(),
        )
    };
    (status >= 0)
        .then(|| u32::try_from(info.InheritedFromUniqueProcessId).ok())
        .flatten()
}

/// Why nobody can say which program a caller runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotHeld {
    /// The pipe doesn't say who connected.
    Unnamed,
    /// It is gone.
    Gone,
    /// It began only just now, by the clock: it is another one that was given
    /// the number, or the clock was set back since it began.
    JustNow,
    /// Windows doesn't say. The error's code.
    Unsaid(i32),
}

impl NotHeld {
    fn last() -> Self {
        Self::Unsaid(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
    }
}

/// A process and what it runs, by a handle that is kept: its number can't
/// become another's meanwhile.
pub(crate) struct Held {
    process: OwnedHandle,
    program: std::path::PathBuf,
}

impl Held {
    /// The process `pid`, which has just connected, or why it isn't known. One
    /// that got the number before this was asked can't be told. One that began
    /// long after now is from before the PC's clock was set back.
    pub(crate) fn caller(pid: u32) -> Result<Self, NotHeld> {
        Self::caller_at(pid, SystemTime::now())
    }

    fn caller_at(pid: u32, now: SystemTime) -> Result<Self, NotHeld> {
        use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
        // SAFETY: OpenProcess has no pointer arguments.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // What it says of a number that nobody has.
            return Err(match NotHeld::last() {
                NotHeld::Unsaid(code) if code == ERROR_INVALID_PARAMETER as i32 => NotHeld::Gone,
                why => why,
            });
        }
        // SAFETY: the handle was just opened, and nobody else has it.
        let process = unsafe { OwnedHandle::from_raw_handle(handle) };
        // While the handle is open, the number stays this process's.
        let began = creation_filetime(pid).and_then(filetime_to_system_time);
        let began = began.ok_or_else(NotHeld::last)?;
        let program = program_of(&process).ok_or_else(NotHeld::last);
        // Of one that ended, Windows may not say what it ran.
        if !runs(&process) {
            return Err(NotHeld::Gone);
        }
        let held = Self {
            program: program?,
            process,
        };
        match began > now && began <= now + Duration::from_secs(5) {
            true => {
                tracing::warn!(pid, ?began, ?now, "a caller began after it connected");
                Err(NotHeld::JustNow)
            }
            false => Ok(held),
        }
    }

    /// The file that it ran as it connected, while it still runs.
    pub(crate) fn program(&self) -> Option<&std::path::Path> {
        runs(&self.process).then_some(&*self.program)
    }
}

fn runs(process: &OwnedHandle) -> bool {
    let mut code = 0u32;
    // SAFETY: the handle is open with query rights; `code` is a valid out-pointer.
    let queried = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } != 0;
    queried && code == STILL_ACTIVE as u32
}

/// The file that `process` runs.
fn program_of(process: &OwnedHandle) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    // The longest path that Windows has.
    let mut path = vec![0u16; 1 << 15];
    let mut len = path.len() as u32;
    // SAFETY: the handle is open with query rights and `path` holds `len`.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            path.as_mut_ptr(),
            &mut len,
        )
    };
    (ok != 0).then(|| std::ffi::OsString::from_wide(&path[..len as usize]).into())
}

/// `pid`'s full command line (`ProcessCommandLineInformation`), or None if it
/// is gone or not ours to query.
pub(crate) fn process_command(pid: u32) -> Option<String> {
    let process = open_process(pid)?;
    let mut len = 0u32;
    // SAFETY: a zero-length query only reports the needed size in `len`.
    unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessCommandLineInformation,
            std::ptr::null_mut(),
            0,
            &mut len,
        )
    };
    let header = std::mem::size_of::<UNICODE_STRING>();
    if (len as usize) < header || len > 1 << 20 {
        return None;
    }
    // u64 storage keeps the UNICODE_STRING header aligned.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` holds at least `len` bytes and is suitably aligned.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessCommandLineInformation,
            buf.as_mut_ptr().cast(),
            len,
            &mut len,
        )
    };
    if status < 0 {
        return None;
    }
    // SAFETY: on success the buffer starts with a UNICODE_STRING whose Buffer
    // points into `buf` and spans Length bytes.
    let text = unsafe {
        let s = &*buf.as_ptr().cast::<UNICODE_STRING>();
        if s.Buffer.is_null() {
            return Some(String::new());
        }
        std::slice::from_raw_parts(s.Buffer, usize::from(s.Length) / 2)
    };
    Some(
        std::ffi::OsString::from_wide(text)
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_reused_parent_pid_should_drop_the_stale_edge_and_any_cycle() {
        // 10 started before its "parent" 20 (a reused PID), and vice versa.
        let pairs = [(10, 20), (20, 10), (30, 10), (0, 0), (4, 0)];
        let times = |pid| match pid {
            10 => Some(100),
            20 => Some(200),
            30 => Some(300),
            _ => None,
        };
        let tree = build_tree(&pairs, times);
        assert_eq!(tree.get(&10), Some(&vec![20, 30]));
        assert_eq!(tree.get(&20), None);
        assert_eq!(tree.get(&0), Some(&vec![4]));
        assert!(!tree.values().flatten().any(|&p| p == 0));
    }

    #[test]
    fn given_a_process_should_say_which_program_it_runs() {
        let same = |a: &std::path::Path, b: &std::path::Path| {
            pu_core::canon::canonicalize(a).unwrap() == pu_core::canon::canonicalize(b).unwrap()
        };
        let mine = Held::caller(std::process::id()).unwrap();
        let me = std::env::current_exe().unwrap();
        assert!(same(mine.program().unwrap(), &me));
        assert_eq!(Held::caller(u32::MAX - 3).err(), Some(NotHeld::Gone));

        // The clock was set back since it began, or the number is another's.
        let began = process_start_time(std::process::id()).unwrap();
        let at = |now| Held::caller_at(std::process::id(), now).err();
        assert_eq!(
            at(began - Duration::from_millis(100)),
            Some(NotHeld::JustNow)
        );
        assert_eq!(at(began), None);
        assert_eq!(at(began - Duration::from_secs(60)), None);

        // Once it ended, nothing it ran counts, though the handle is kept.
        let mut other = std::process::Command::new("cmd")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let held = Held::caller(other.id()).unwrap();
        assert!(held.program().unwrap().ends_with("cmd.exe"));
        other.kill().unwrap();
        other.wait().unwrap();
        assert_eq!(held.program(), None);
        assert_eq!(Held::caller(other.id()).err(), Some(NotHeld::Gone));
    }

    #[test]
    fn given_spawned_child_should_appear_in_tree_with_command_and_start_time() {
        let before = SystemTime::now() - Duration::from_secs(2);
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "ping -n 5 127.0.0.1 >nul & rem pu-marker-3-7"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let tree = process_tree().unwrap();
        let ours = std::process::id() as i32;
        let found = tree
            .get(&ours)
            .is_some_and(|kids| kids.contains(&(child.id() as i32)));
        let command = process_command(child.id());
        let started = process_start_time(child.id());
        child.kill().ok();
        child.wait().ok();
        assert!(found, "child missing from Toolhelp32 tree");
        assert!(
            command
                .as_deref()
                .is_some_and(|c| c.contains("pu-marker-3-7")),
            "{command:?}"
        );
        assert!(started.is_some_and(|t| t >= before && t <= SystemTime::now()));
        assert!(process_command(u32::MAX - 3).is_none());
    }
}
