//! Windows DevTools launch. The daemon uses overlapped I/O and Chromium gets
//! synchronous pipe handles, matching ChromeDriver's Windows wire contract.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use pu_core::win_security::private_descriptor;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING,
    ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::JobObjects::{
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
    QueryInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION, STARTUPINFOEXW, TerminateProcess,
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
}

impl Child {
    pub fn id(&self) -> Option<u32> {
        Some(self.pid)
    }

    pub fn stop_tree(&self) {
        // The job also kills the tree on drop, including on daemon crash.
        if unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) } == 0 {
            tracing::debug!(error = %io::Error::last_os_error(), pid = self.pid, "browser job termination failed");
        }
    }

    pub fn stop(&mut self) {
        self.stop_tree();
    }

    pub async fn wait(&mut self) -> io::Result<()> {
        loop {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // Wait for the whole tree, including renderers that still have profile files open.
            if unsafe {
                QueryInformationJobObject(
                    self.job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of_val(&info) as u32,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if info.ActiveProcesses == 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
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
