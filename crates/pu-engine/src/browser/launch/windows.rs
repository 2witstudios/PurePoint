//! Windows DevTools launch. The daemon uses overlapped I/O and Chromium gets
//! synchronous pipe handles, matching ChromeDriver's Windows wire contract.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::Duration;

use pu_core::win_security::private_descriptor;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, OpenProcess,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, STARTUPINFOEXW, TerminateProcess, WaitForSingleObject,
};

use crate::win_proc::{AttributeList, create_kill_on_close_job};

pub struct Launched {
    pub child: Child,
    pub reader: NamedPipeServer,
    pub writer: NamedPipeServer,
}

pub struct Child {
    pid: u32,
    job: OwnedHandle,
    members: Mutex<JobMembers>,
}

struct JobMembers {
    handles: HashMap<u32, OwnedHandle>,
    stopping: bool,
    confirmation_possible: bool,
}

impl Child {
    pub fn id(&self) -> Option<u32> {
        Some(self.pid)
    }

    /// Chromium can start exiting on its own when CDP closes its last tab.
    pub fn remember_processes(&self) -> io::Result<()> {
        let mut members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        if !members.stopping {
            collect_process_handles(&self.job, &mut members.handles)?;
        }
        Ok(())
    }

    pub fn stop_tree(&self) {
        let mut members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        if !members.stopping {
            members.stopping = true;
            // Forbid new members while we retain handles to the current job tree.
            // Once termination starts Windows can clear its accounting before the
            // process handles signal, so the count alone cannot confirm exit.
            if let Err(error) = stop_new_processes(&self.job)
                .and_then(|()| collect_process_handles(&self.job, &mut members.handles))
            {
                members.confirmation_possible = false;
                tracing::warn!(%error, pid = self.pid, "could not retain browser job members");
            }
        }
        if unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) } == 0 {
            tracing::debug!(error = %io::Error::last_os_error(), pid = self.pid, "browser job termination failed");
        }
    }

    pub fn stop(&mut self) {
        self.stop_tree();
    }

    pub async fn wait(&mut self) -> io::Result<()> {
        let members = self.members.get_mut().unwrap_or_else(|e| e.into_inner());
        if !members.confirmation_possible {
            return Err(io::Error::other(
                "could not confirm the browser job's members",
            ));
        }
        loop {
            if active_processes(&self.job)? == 0 && processes_exited(&members.handles)? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

fn stop_new_processes(job: &OwnedHandle) -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 0;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn active_processes(job: &OwnedHandle) -> io::Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    if unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ActiveProcesses)
}

fn collect_process_handles(
    job: &OwnedHandle,
    handles: &mut HashMap<u32, OwnedHandle>,
) -> io::Result<()> {
    handles.retain(|_, handle| {
        (unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }) != WAIT_OBJECT_0
    });
    // The Win32 struct has two DWORD counts followed by a variable-length array.
    // Use aligned storage for both the header and the pointer-sized PID entries.
    const HEADER: usize =
        std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
    let mut entries = vec![0usize; HEADER + 32];
    let count = loop {
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                entries.as_mut_ptr().cast(),
                std::mem::size_of_val(entries.as_slice()) as u32,
                null_mut(),
            )
        };
        if ok != 0 {
            // SAFETY: the header fits in the aligned buffer, including the
            // first entry declared by windows-sys.
            let list = unsafe { &*entries.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
            break list.NumberOfProcessIdsInList as usize;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
            return Err(error);
        }
        entries.resize(entries.len() * 2, 0);
    };
    for &pid in &entries[HEADER..HEADER + count] {
        let pid = pid as u32;
        let std::collections::hash_map::Entry::Vacant(entry) = handles.entry(pid) else {
            continue;
        };
        let raw = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                continue; // The PID was destroyed after the snapshot.
            }
            return Err(error);
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut contained = 0;
        if unsafe { IsProcessInJob(handle.as_raw_handle(), job.as_raw_handle(), &mut contained) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        if contained != 0 {
            entry.insert(handle);
        }
    }
    Ok(())
}

fn processes_exited(handles: &HashMap<u32, OwnedHandle>) -> io::Result<bool> {
    for handle in handles.values() {
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Ok(false),
            _ => return Err(io::Error::last_os_error()),
        }
    }
    Ok(true)
}

pub fn as_root() -> bool {
    false
}

pub use pu_core::private_fs::create_private_dir;

/// The browser that last ran on a profile, written at launch: `pid created exe`.
const PREVIOUS_BROWSER: &str = "pu-browser-process";

/// Records the browser just started on `profile`, so a later daemon (this one
/// killed) can wait for what is left of its process tree before reusing it.
pub fn record_browser(profile: &Path, child: &Child, executable: &Path) -> io::Result<()> {
    let members = child.members.lock().unwrap_or_else(|e| e.into_inner());
    let handle = members
        .handles
        .get(&child.pid)
        .ok_or_else(|| io::Error::other("the browser has no handle"))?;
    let created = crate::pty_manager::creation_time(handle.as_raw_handle())
        .ok_or_else(io::Error::last_os_error)?;
    let name = executable
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| io::Error::other("the browser has no file name"))?;
    std::fs::write(
        profile.join(PREVIOUS_BROWSER),
        format!("{} {created} {name}", child.pid),
    )
}

/// The previous browser's processes still running: its descendants by parent
/// chain that run the same program. Kill-on-close ends them when their daemon
/// dies, but not all at once: the browser itself (and with it the lockfile)
/// can be gone while a renderer is still exiting.
fn previous_browser_processes(profile: &Path) -> Vec<crate::pty_manager::DescendantProbe> {
    let Ok(record) = std::fs::read_to_string(profile.join(PREVIOUS_BROWSER)) else {
        return Vec::new();
    };
    let mut fields = record.split_whitespace();
    let (Some(pid), Some(created), Some(name)) = (
        fields.next().and_then(|f| f.parse::<u32>().ok()),
        fields.next().and_then(|f| f.parse::<u64>().ok()),
        fields.next(),
    ) else {
        return Vec::new();
    };
    crate::pty_manager::descendants_of(pid, Some(created))
        .into_iter()
        .filter(|process| process.name.eq_ignore_ascii_case(name))
        .collect()
}

pub async fn prepare_profile(profile: &Path) -> io::Result<()> {
    let lockfile = profile.join("lockfile");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    // The whole previous tree must be gone before a new browser starts on the
    // profile, not only the process holding the lockfile.
    let mut previous = previous_browser_processes(profile);
    loop {
        previous.retain(|process| process.is_alive());
        if previous.is_empty() {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let pids: Vec<String> = previous.iter().map(|p| p.pid.to_string()).collect();
            return Err(io::Error::other(format!(
                "the profile's previous browser processes are still running ({})",
                pids.join(", ")
            )));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    loop {
        // Chromium opens this file with delete-on-close. After a daemon crash the
        // old job is killed asynchronously, so allow Windows to release the file.
        // Opening without creating or truncating leaves Chromium's ownership intact.
        match std::fs::OpenOptions::new().write(true).open(&lockfile) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error)
                if tokio::time::Instant::now() < deadline
                    && matches!(
                        error.raw_os_error().map(|code| code as u32),
                        Some(ERROR_SHARING_VIOLATION | ERROR_DELETE_PENDING | ERROR_ACCESS_DENIED)
                    ) =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// The server is overlapped for Tokio. The already connected client is synchronous for Chromium.
async fn pipe_pair(client_access: u32) -> io::Result<(NamedPipeServer, OwnedHandle)> {
    let name = format!(r"\\.\pipe\pu-devtools-{}", pu_core::id::session_id());
    let server = {
        let descriptor = private_descriptor(false)?;
        let mut security = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.as_ptr(),
            bInheritHandle: 0,
        };
        // SAFETY: the security descriptor and attributes are valid for the call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(true)
                .max_instances(1)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    &name,
                    (&mut security as *mut SECURITY_ATTRIBUTES).cast(),
                )?
        }
    };
    let name = wide(OsStr::new(&name))?;
    let client = unsafe {
        CreateFileW(
            name.as_ptr(),
            client_access,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            null_mut(),
        )
    };
    if client == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateFileW returned a fresh, non-inheritable client handle.
    let client = unsafe { OwnedHandle::from_raw_handle(client) };
    server.connect().await?;
    Ok((server, client))
}

pub async fn spawn(
    executable: &Path,
    args: &[OsString],
    log: Option<&Path>,
    // Windows has no per-process privacy responsibility to hand over.
    _own_permissions: bool,
) -> io::Result<Launched> {
    let (writer, browser_input) = pipe_pair(GENERIC_READ).await?;
    let (reader, browser_output) = pipe_pair(GENERIC_WRITE).await?;

    let job = create_kill_on_close_job()?;
    let host = stage_parent(&job)?;
    let host_handle = host.handle.as_raw_handle();
    let handles = [
        duplicate_for_parent(&browser_input, host_handle)?,
        duplicate_for_parent(&browser_output, host_handle)?,
    ];
    drop((browser_input, browser_output));

    let mut args = args.to_vec();
    args.insert(
        0,
        format!(
            "--remote-debugging-io-pipes={},{}",
            handles[0] as usize as u32, handles[1] as usize as u32
        )
        .into(),
    );
    if let Some(log) = log {
        let mut path = OsString::from("--log-file=");
        path.push(log);
        args.insert(0, path);
        args.insert(0, "--enable-logging".into());
    }
    let executable = if executable.is_relative() && executable.components().count() == 1 {
        which::which(executable).unwrap_or_else(|_| executable.to_path_buf())
    } else {
        executable.to_path_buf()
    };
    let browser = create_with_pipes(&executable, &args, host_handle, &handles, 0)?;
    // Discard the staging handles. The browser holds the only copies of its two ends.
    if unsafe { TerminateProcess(host_handle, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Launched {
        child: Child {
            pid: browser.pid,
            job,
            members: Mutex::new(JobMembers {
                handles: HashMap::from([(browser.pid, browser.handle)]),
                stopping: false,
                confirmation_possible: true,
            }),
        },
        reader,
        writer,
    })
}

fn stage_parent(job: &OwnedHandle) -> io::Result<Process> {
    // A handle list filters what the browser inherits. A separate handle table keeps
    // even concurrent unfiltered CreateProcess calls in the daemon from inheriting
    // those handles. This suspended copy never executes and lives in the same job,
    // so a daemon crash during startup cannot strand it or the browser.
    let helper = std::env::current_exe()?;
    let job_handle = job.as_raw_handle();
    let mut attrs = AttributeList::new(1)?;
    set_attribute(&mut attrs, PROC_THREAD_ATTRIBUTE_JOB_LIST, &job_handle)?;
    create_process(&helper, &[], &mut attrs, false, CREATE_SUSPENDED)
}

fn create_with_pipes(
    executable: &Path,
    args: &[OsString],
    parent: HANDLE,
    handles: &[HANDLE; 2],
    flags: u32,
) -> io::Result<Process> {
    let mut attrs = AttributeList::new(2)?;
    set_attribute(&mut attrs, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, &parent)?;
    set_attribute(&mut attrs, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles)?;
    // With the suspended helper as parent, the browser inherits its job membership.
    create_process(executable, args, &mut attrs, true, flags)
}

fn duplicate_for_parent(handle: &OwnedHandle, parent: HANDLE) -> io::Result<HANDLE> {
    let mut duplicate = null_mut();
    // SAFETY: both processes and the source handle are live. The target handle is
    // owned by the helper process and is released when the helper terminates.
    if unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle.as_raw_handle(),
            parent,
            &mut duplicate,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(duplicate)
}

fn set_attribute<T>(attrs: &mut AttributeList, attribute: u32, value: &T) -> io::Result<()> {
    attrs.update(
        attribute,
        (value as *const T).cast(),
        std::mem::size_of_val(value),
    )
}

struct Process {
    handle: OwnedHandle,
    pid: u32,
}

#[allow(
    clippy::disallowed_methods,
    reason = "Chromium receives explicit pipe handles and a kill-on-close job at creation"
)]
fn create_process(
    executable: &Path,
    args: &[OsString],
    attrs: &mut AttributeList,
    inherit: bool,
    flags: u32,
) -> io::Result<Process> {
    let executable = std::path::absolute(executable)?;
    let executable = pu_core::canon::normalize(&executable);
    let application = wide(executable.as_os_str())?;
    let mut command = command_line(executable.as_os_str(), args)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attrs.as_ptr();
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: UTF-16 strings are terminated, command is writable and all the
    // attribute values still live in the caller.
    if unsafe {
        CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            i32::from(inherit),
            flags | crate::git::HELPER_CREATION_FLAGS | EXTENDED_STARTUPINFO_PRESENT,
            null(),
            null(),
            &startup.StartupInfo,
            &mut info,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateProcessW returned two fresh handles.
    let handle = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    drop(unsafe { OwnedHandle::from_raw_handle(info.hThread) });
    Ok(Process {
        handle,
        pid: info.dwProcessId,
    })
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut value: Vec<_> = value.encode_wide().collect();
    if value.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    value.push(0);
    Ok(value)
}

fn command_line(executable: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut line = vec![QUOTE];
    line.extend(executable.encode_wide());
    line.push(QUOTE);
    // Windows parses argv[0] separately. Quote each following argument using
    // the CRT rules, doubling backslashes only before a quote.
    for arg in args {
        line.extend([b' ' as u16, QUOTE]);
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            if unit == 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
            }
            if unit == SLASH {
                slashes += 1;
                continue;
            }
            let escape = if unit == QUOTE { slashes + 1 } else { 0 };
            line.extend(std::iter::repeat_n(SLASH, slashes + escape));
            line.push(unit);
            slashes = 0;
        }
        line.extend(std::iter::repeat_n(SLASH, slashes * 2));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::CompareObjectHandles;

    /// Check kernel object identity because an unrelated process can use the same
    /// numeric handle value for a completely different object.
    fn holds(process: &Process, value: HANDLE, original: HANDLE) -> bool {
        let mut local = null_mut();
        if unsafe {
            DuplicateHandle(
                process.handle.as_raw_handle(),
                value,
                GetCurrentProcess(),
                &mut local,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return false;
        }
        let local = unsafe { OwnedHandle::from_raw_handle(local) };
        unsafe { CompareObjectHandles(local.as_raw_handle(), original) != 0 }
    }

    #[tokio::test]
    async fn given_staged_devtools_pipes_should_inherit_only_into_the_job_browser() {
        let (writer, input) = pipe_pair(GENERIC_READ).await.unwrap();
        let (reader, output) = pipe_pair(GENERIC_WRITE).await.unwrap();
        let (_, decoy) = pipe_pair(GENERIC_WRITE).await.unwrap();
        let job = create_kill_on_close_job().unwrap();
        let host = stage_parent(&job).unwrap();
        let host_handle = host.handle.as_raw_handle();
        let handles = [
            duplicate_for_parent(&input, host_handle).unwrap(),
            duplicate_for_parent(&output, host_handle).unwrap(),
        ];
        let decoy_in_host = duplicate_for_parent(&decoy, host_handle).unwrap();
        let exe = std::env::current_exe().unwrap();
        let browser =
            create_with_pipes(&exe, &[], host_handle, &handles, CREATE_SUSPENDED).unwrap();

        // An unrelated launcher using inheritance with no handle allowlist, as
        // std::process::Command can do, while the browser's handles are staged.
        let shell_job = create_kill_on_close_job().unwrap();
        let shell_job_handle = shell_job.as_raw_handle();
        let mut attrs = AttributeList::new(1).unwrap();
        set_attribute(
            &mut attrs,
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            &shell_job_handle,
        )
        .unwrap();
        let shell = create_process(&exe, &[], &mut attrs, true, CREATE_SUSPENDED).unwrap();
        for (original, staged) in [
            (input.as_raw_handle(), handles[0]),
            (output.as_raw_handle(), handles[1]),
        ] {
            assert!(holds(&browser, staged, original));
            assert!(!holds(&shell, staged, original));
            assert!(!holds(&shell, original, original));
        }
        for end in [reader.as_raw_handle(), writer.as_raw_handle()] {
            assert!(!holds(&shell, end, end));
            assert!(!holds(&browser, end, end));
        }
        assert!(!holds(&browser, decoy_in_host, decoy.as_raw_handle()));
        let mut contained = 0;
        assert_ne!(
            unsafe {
                IsProcessInJob(
                    browser.handle.as_raw_handle(),
                    job.as_raw_handle(),
                    &mut contained,
                )
            },
            0
        );
        assert_ne!(contained, 0);
    }
}
