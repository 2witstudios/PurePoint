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
    ERROR_INVALID_PARAMETER, ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus};
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemServices::JOB_OBJECT_MSG_NEW_PROCESS;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION,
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
    port: OwnedHandle,
    processes: HashMap<u32, ProcessExit>,
    sealed: bool,
}

enum ProcessExit {
    Handle(OwnedHandle),
    Gone,
    Unknown,
}

fn open_member(pid: u32) -> ProcessExit {
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if !raw.is_null() {
        // An open handle pins the process identity. If the PID was already reused,
        // waiting on its new owner is conservative: the original process is gone.
        ProcessExit::Handle(unsafe { OwnedHandle::from_raw_handle(raw) })
    } else if io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
        // A PID cannot disappear or be reused while its process object is alive.
        ProcessExit::Gone
    } else {
        ProcessExit::Unknown
    }
}

impl JobMembers {
    fn new(job: &OwnedHandle) -> io::Result<Self> {
        let raw = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 0) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let port = unsafe { OwnedHandle::from_raw_handle(raw) };
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: null_mut(),
            CompletionPort: port.as_raw_handle(),
        };
        if unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&association as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            port,
            processes: HashMap::new(),
            sealed: false,
        })
    }

    fn remember(&mut self, process: Process) {
        self.processes
            .insert(process.pid, ProcessExit::Handle(process.handle));
    }

    fn record_notifications(&mut self) -> io::Result<()> {
        // Bound each batch so a busy job cannot keep shutdown in a synchronous loop.
        for _ in 0..64 {
            let mut message = 0;
            let mut key = 0;
            let mut value = null_mut();
            let ok = unsafe {
                GetQueuedCompletionStatus(
                    self.port.as_raw_handle(),
                    &mut message,
                    &mut key,
                    &mut value,
                    0,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                    Ok(())
                } else {
                    Err(error)
                };
            }
            // For job notifications this field carries a PID, not an OVERLAPPED pointer.
            let pid = value as usize as u32;
            if message == JOB_OBJECT_MSG_NEW_PROCESS && pid != 0 {
                self.processes
                    .entry(pid)
                    .or_insert_with(|| open_member(pid));
            }
        }
        Ok(())
    }

    fn exits_confirmed(&mut self, job: &OwnedHandle) -> io::Result<bool> {
        self.record_notifications()?;
        let accounting = job_accounting(job)?;
        // The PID list and active count can forget a process before its handle
        // signals. Job notifications can also be lost. The lifetime count proves
        // coverage only when every distinct recorded PID accounts for a member.
        // Duplicate notifications or a recycled PID can only reduce that coverage.
        if accounting.ActiveProcesses != 0
            || accounting.TotalProcesses as usize != self.processes.len()
        {
            return Ok(false);
        }
        let mut exited = true;
        for (&pid, process) in &mut self.processes {
            if matches!(process, ProcessExit::Unknown) {
                *process = open_member(pid);
            }
            match process {
                ProcessExit::Gone => {}
                ProcessExit::Unknown => exited = false,
                ProcessExit::Handle(handle) => {
                    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
                        WAIT_OBJECT_0 => {}
                        WAIT_TIMEOUT => exited = false,
                        _ => return Err(io::Error::last_os_error()),
                    }
                }
            }
        }
        Ok(exited)
    }
}

impl Child {
    pub fn id(&self) -> Option<u32> {
        Some(self.pid)
    }

    pub fn remember_processes(&self) {
        let mut members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = members.record_notifications() {
            tracing::debug!(%error, pid = self.pid, "could not read browser job notifications");
        }
    }

    pub fn stop_tree(&self) {
        let mut members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        if !members.sealed {
            // Forbid new members before relying on lifetime accounting.
            match stop_new_processes(&self.job) {
                Ok(()) => members.sealed = true,
                Err(error) => tracing::warn!(%error, pid = self.pid, "could not seal browser job"),
            }
        }
        if unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) } == 0 {
            tracing::debug!(error = %io::Error::last_os_error(), pid = self.pid, "browser job termination failed");
        }
    }

    pub fn log_unconfirmed_exit(&self, error: &str) {
        let members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        let accounting = job_accounting(&self.job).ok();
        let unconfirmed_pids: Vec<_> = members
            .processes
            .iter()
            .filter_map(|(&pid, process)| match process {
                ProcessExit::Gone => None,
                ProcessExit::Handle(handle)
                    if (unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) })
                        == WAIT_OBJECT_0 =>
                {
                    None
                }
                _ => Some(pid),
            })
            .collect();
        tracing::warn!(
            pid = self.pid,
            tracked_pids = ?members.processes.keys(),
            ?unconfirmed_pids,
            active_processes = accounting.map(|info| info.ActiveProcesses),
            total_processes = accounting.map(|info| info.TotalProcesses),
            error,
            "browser exit unconfirmed",
        );
    }

    pub fn stop(&mut self) {
        self.stop_tree();
    }

    pub async fn wait(&mut self) -> io::Result<()> {
        let members = self.members.get_mut().unwrap_or_else(|e| e.into_inner());
        if !members.sealed {
            return Err(io::Error::other("could not seal the browser job"));
        }
        loop {
            if members.exits_confirmed(&self.job)? {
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

fn job_accounting(job: &OwnedHandle) -> io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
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
    Ok(info)
}

pub fn as_root() -> bool {
    false
}

pub use pu_core::private_fs::create_private_dir;

pub async fn prepare_profile(profile: &Path) -> io::Result<()> {
    let lockfile = profile.join("lockfile");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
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
) -> io::Result<Launched> {
    let (writer, browser_input) = pipe_pair(GENERIC_READ).await?;
    let (reader, browser_output) = pipe_pair(GENERIC_WRITE).await?;

    let job = create_kill_on_close_job()?;
    // Associate the port before any process can join, including the staging parent.
    let mut members = JobMembers::new(&job)?;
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
    let pid = browser.pid;
    members.remember(host);
    members.remember(browser);
    Ok(Launched {
        child: Child {
            pid,
            job,
            members: Mutex::new(members),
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
            flags | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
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
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;

    fn finish_stage_process(process: &Process) {
        assert_ne!(
            unsafe { TerminateProcess(process.handle.as_raw_handle(), 0) },
            0
        );
        assert_eq!(
            unsafe { WaitForSingleObject(process.handle.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0,
        );
    }

    #[test]
    fn given_a_member_that_exited_before_shutdown_should_still_account_for_it() {
        let job = create_kill_on_close_job().unwrap();
        let mut members = JobMembers::new(&job).unwrap();
        let process = stage_parent(&job).unwrap();
        finish_stage_process(&process);

        assert_eq!(job_accounting(&job).unwrap().ActiveProcesses, 0);
        assert!(members.exits_confirmed(&job).unwrap());
        let Some(ProcessExit::Handle(handle)) = members.processes.get(&process.pid) else {
            panic!("the job must track the exited process even after it leaves the active count");
        };
        assert_ne!(
            unsafe { CompareObjectHandles(handle.as_raw_handle(), process.handle.as_raw_handle()) },
            0,
        );
    }

    #[test]
    fn given_incomplete_job_membership_should_leave_exit_unconfirmed() {
        let job = create_kill_on_close_job().unwrap();
        let process = stage_parent(&job).unwrap();
        finish_stage_process(&process);
        drop(process);
        // No notification was recorded for this former member.
        let mut members = JobMembers::new(&job).unwrap();

        assert_eq!(job_accounting(&job).unwrap().ActiveProcesses, 0);
        assert!(!members.exits_confirmed(&job).unwrap());
    }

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
