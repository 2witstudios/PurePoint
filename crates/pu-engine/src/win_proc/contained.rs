//! A process started straight into a kill-on-close job, for agents run
//! outside a pseudoconsole (a chat agent, the OpenCode sidecar, a sign-in
//! probe).
//!
//! `std::process::Command` cannot set a proc-thread attribute on stable Rust,
//! and without [`AttributeList::keep_desktop_apps_in_job`] a packaged app the
//! agent starts (the Store pwsh running a tool, say) starts its own children
//! outside the job, where closing the job does not reach them
//! (MESH-ISSUE.60). So the process is created here, with `CreateProcessW`, as
//! the pseudoconsole host creates its own.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{ExitStatus, Output};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

use tokio::io::AsyncReadExt as _;
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    WaitForSingleObject,
};

use super::{AttributeList, create_kill_on_close_job, env_block};

/// What one of the child's standard streams is connected to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    /// A pipe whose other end the [`ContainedChild`] holds.
    Piped,
    /// The `NUL` device.
    Null,
}

/// What to start: the program, the rest of its command line exactly as the
/// program receives it, its whole environment, and where it runs.
pub(crate) struct Launch<'a> {
    pub(crate) program: &'a Path,
    pub(crate) rest: &'a str,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) cwd: Option<&'a Path>,
    pub(crate) stdio: [Stream; 3],
}

/// Only one contained spawn at a time marks its child's ends inheritable, so
/// two of them never hand each other their pipes.
static INHERITING: Mutex<()> = Mutex::new(());

/// A child the engine started into its job; the subset of
/// `tokio::process::Child` the agent hosts use. It is ended when dropped.
pub(crate) struct ContainedChild {
    pub(crate) stdin: Option<tokio::fs::File>,
    pub(crate) stdout: Option<tokio::fs::File>,
    pub(crate) stderr: Option<tokio::fs::File>,
    pid: u32,
    process: Arc<OwnedHandle>,
    exit: watch::Receiver<Option<u32>>,
}

impl ContainedChild {
    /// The pid, until the child has been seen to exit.
    pub(crate) fn id(&self) -> Option<u32> {
        self.exit.borrow().is_none().then_some(self.pid)
    }

    pub(crate) fn start_kill(&mut self) -> io::Result<()> {
        if self.exit.borrow().is_some() {
            return Ok(());
        }
        // SAFETY: the handle is open with terminate access.
        if unsafe { TerminateProcess(self.process.as_raw_handle() as HANDLE, 1) } == 0 {
            let error = io::Error::last_os_error();
            // It exited between the check and the call.
            // SAFETY: as above; a zero timeout only polls.
            if unsafe { WaitForSingleObject(self.process.as_raw_handle() as HANDLE, 0) }
                == WAIT_OBJECT_0
            {
                return Ok(());
            }
            return Err(error);
        }
        Ok(())
    }

    pub(crate) async fn kill(&mut self) -> io::Result<()> {
        self.start_kill()?;
        self.wait().await.map(|_| ())
    }

    /// Wait for the child to exit; stdin is closed first, as tokio's is.
    /// Cancel-safe, and may be called again after it returns.
    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.stdin.take();
        let mut exit = self.exit.clone();
        let code = exit
            .wait_for(Option::is_some)
            .await
            .map_err(|_| io::Error::other("the exit watcher stopped"))?;
        Ok(ExitStatus::from_raw(code.unwrap_or_default()))
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Ok(self.exit.borrow().map(ExitStatus::from_raw))
    }

    pub(crate) async fn wait_with_output(mut self) -> io::Result<Output> {
        self.stdin.take();
        async fn read_all(stream: Option<tokio::fs::File>) -> io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            if let Some(mut stream) = stream {
                stream.read_to_end(&mut bytes).await?;
            }
            Ok(bytes)
        }
        let (stdout, stderr) =
            tokio::try_join!(read_all(self.stdout.take()), read_all(self.stderr.take()))?;
        let status = self.wait().await?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }
}

impl Drop for ContainedChild {
    fn drop(&mut self) {
        let _ = self.start_kill();
    }
}

/// A pipe as `(ours, the child's)`; neither end inheritable yet.
fn pipe(child_reads: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: both out-pointers are valid; on success both handles are ours.
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreatePipe returned two fresh handles.
    let (read, write) = unsafe {
        (
            OwnedHandle::from_raw_handle(read as RawHandle),
            OwnedHandle::from_raw_handle(write as RawHandle),
        )
    };
    Ok(if child_reads {
        (write, read)
    } else {
        (read, write)
    })
}

fn null_device() -> io::Result<OwnedHandle> {
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")?
        .into())
}

fn set_inheritable(handle: &OwnedHandle, inherit: bool) -> io::Result<()> {
    let flag = if inherit { HANDLE_FLAG_INHERIT } else { 0 };
    // SAFETY: the handle is open.
    if unsafe { SetHandleInformation(handle.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, flag) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The attributes every contained child starts with: only `handles` (its
/// standard streams) are inherited, and packaged apps stay in the job.
/// `handles` must outlive the `CreateProcessW` call that uses the list.
pub(crate) fn contained_attributes(handles: &[HANDLE]) -> io::Result<AttributeList> {
    let mut attrs = AttributeList::new(2)?;
    attrs.update(
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        handles.as_ptr().cast(),
        std::mem::size_of_val(handles),
    )?;
    attrs.keep_desktop_apps_in_job()?;
    Ok(attrs)
}

/// Start `launch` suspended, put it in a new kill-on-close job, then run it:
/// nothing it starts can leave the job, and closing the returned handle ends
/// everything still in it.
#[allow(
    clippy::disallowed_methods,
    reason = "the desktop-app policy and a handle list must be set at creation, which Command cannot do"
)]
pub(crate) fn spawn_into_job(launch: Launch<'_>) -> io::Result<(ContainedChild, OwnedHandle)> {
    let mut ours: [Option<OwnedHandle>; 3] = [None, None, None];
    let mut theirs = Vec::with_capacity(3);
    for (index, stream) in launch.stdio.iter().enumerate() {
        let child_end = match stream {
            Stream::Piped => {
                let (our_end, child_end) = pipe(index == 0)?;
                ours[index] = Some(our_end);
                child_end
            }
            Stream::Null => null_device()?,
        };
        theirs.push(child_end);
    }
    let handles: Vec<HANDLE> = theirs.iter().map(|h| h.as_raw_handle() as HANDLE).collect();

    let mut sorted = launch.env;
    sorted.sort_by_key(|(k, _)| k.to_uppercase());
    let env = env_block(&sorted)?;
    let line = if launch.rest.is_empty() {
        format!("\"{}\"", launch.program.display())
    } else {
        format!("\"{}\" {}", launch.program.display(), launch.rest)
    };
    let mut line: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
    let cwd: Option<Vec<u16>> = launch.cwd.map(|cwd| {
        cwd.as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    });

    let mut attrs = contained_attributes(&handles)?;
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = handles[0];
    si.StartupInfo.hStdOutput = handles[1];
    si.StartupInfo.hStdError = handles[2];
    si.lpAttributeList = attrs.as_ptr();
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let created = {
        // The child's ends are inheritable only for the call; the handle list
        // keeps every other inheritable handle out of the child.
        let _inheriting = INHERITING.lock().unwrap_or_else(|e| e.into_inner());
        for handle in &theirs {
            set_inheritable(handle, true)?;
        }
        // SAFETY: every pointer is valid for the call; the attribute list,
        // its handle array, the environment and the command line outlive it.
        let ok = unsafe {
            CreateProcessW(
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                pu_core::process::HELPER_CREATION_FLAGS
                    | CREATE_SUSPENDED
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT
                    // An agent and all it starts give way to the person's apps.
                    | BELOW_NORMAL_PRIORITY_CLASS,
                env.as_ptr().cast(),
                cwd.as_ref().map_or(null(), |w| w.as_ptr()),
                &si.StartupInfo,
                &mut pi,
            )
        };
        let error = io::Error::last_os_error();
        for handle in &theirs {
            let _ = set_inheritable(handle, false);
        }
        (ok != 0).then_some(()).ok_or(error)
    };
    drop(attrs);
    drop(theirs);
    if let Err(e) = created {
        return Err(io::Error::new(
            e.kind(),
            format!("failed to start {}: {e}", launch.program.display()),
        ));
    }
    // SAFETY: CreateProcessW returned fresh process and thread handles.
    let process = Arc::new(unsafe { OwnedHandle::from_raw_handle(pi.hProcess as RawHandle) });
    let thread = unsafe { OwnedHandle::from_raw_handle(pi.hThread as RawHandle) };

    // Into the job, then run. On any failure the suspended child never runs.
    let contained = (|| {
        let job = create_kill_on_close_job()?;
        // SAFETY: both handles are open.
        if unsafe {
            AssignProcessToJobObject(
                job.as_raw_handle() as HANDLE,
                process.as_raw_handle() as HANDLE,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the thread handle is open with resume access.
        if unsafe { ResumeThread(thread.as_raw_handle() as HANDLE) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    })();
    let job = match contained {
        Ok(job) => job,
        Err(e) => {
            // SAFETY: the process handle is open with terminate access.
            unsafe { TerminateProcess(process.as_raw_handle() as HANDLE, 1) };
            return Err(e);
        }
    };
    drop(thread);

    let (exit_tx, exit) = watch::channel(None);
    let watched = Arc::clone(&process);
    std::thread::Builder::new()
        .name(format!("pu-contained-wait-{}", pi.dwProcessId))
        .spawn(move || {
            let handle = watched.as_raw_handle() as HANDLE;
            // SAFETY: the handle stays open while `watched` lives.
            if unsafe { WaitForSingleObject(handle, INFINITE) } == WAIT_OBJECT_0 {
                let mut code = 0u32;
                // SAFETY: as above; `code` outlives the call.
                unsafe { GetExitCodeProcess(handle, &mut code) };
                let _ = exit_tx.send(Some(code));
            }
        })?;

    let [stdin, stdout, stderr] =
        ours.map(|end| end.map(|end| tokio::fs::File::from_std(std::fs::File::from(end))));
    Ok((
        ContainedChild {
            stdin,
            stdout,
            stderr,
            pid: pi.dwProcessId,
            process,
            exit,
        },
        job,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY;

    #[test]
    fn given_a_contained_child_should_start_it_with_packaged_apps_kept_in_its_job() {
        // given: the child's three stream handles
        let handles = [
            null_device().unwrap(),
            null_device().unwrap(),
            null_device().unwrap(),
        ];
        let raw: Vec<HANDLE> = handles
            .iter()
            .map(|h| h.as_raw_handle() as HANDLE)
            .collect();

        // when
        let attrs = contained_attributes(&raw).unwrap();

        // then: only its streams are inherited, and packaged apps stay in the job
        assert_eq!(
            attrs.attributes(),
            [
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY
            ]
        );
    }

    fn launch_cmd<'a>(script: &'a str, dir: &'a Path, stdio: [Stream; 3]) -> Launch<'a> {
        let comspec =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let program: &'static Path = Box::leak(std::path::PathBuf::from(comspec).into_boxed_path());
        let mut env: Vec<(String, String)> = std::env::vars().collect();
        env.push(("PU_CONTAINED_MARKER".into(), "marked".into()));
        Launch {
            program,
            rest: script,
            env,
            cwd: Some(dir),
            stdio,
        }
    }

    #[tokio::test]
    async fn given_a_contained_child_should_pipe_its_streams_with_its_environment_and_directory() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let script = "/d /c echo %PU_CONTAINED_MARKER% & cd & echo oops 1>&2 & exit 7";

        // when
        let (child, _job) = spawn_into_job(launch_cmd(
            script,
            dir.path(),
            [Stream::Null, Stream::Piped, Stream::Piped],
        ))
        .unwrap();
        let output = child.wait_with_output().await.unwrap();

        // then
        let stdout = String::from_utf8_lossy(&output.stdout);
        let dir_name = dir.path().file_name().unwrap().to_string_lossy();
        assert!(stdout.contains("marked"), "stdout {stdout:?}");
        assert!(stdout.contains(dir_name.as_ref()), "stdout {stdout:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("oops"));
        assert_eq!(output.status.code(), Some(7));
    }

    #[tokio::test]
    async fn given_a_contained_child_that_starts_a_command_should_keep_it_in_the_job_and_end_it_with_the_job()
     {
        // given: a child that leaves a long command running
        let dir = tempfile::tempdir().unwrap();
        let (mut child, job) = spawn_into_job(launch_cmd(
            "/d /c start \"\" /b ping -n 60 127.0.0.1 >nul & ping -n 2 127.0.0.1 >nul",
            dir.path(),
            [Stream::Null; 3],
        ))
        .unwrap();
        let pid = child.id().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut started = Vec::new();
        while started.is_empty() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            started = crate::pty_manager::descendant_probes(pid)
                .into_iter()
                .filter(|p| p.name.eq_ignore_ascii_case("ping.exe"))
                .collect();
        }
        assert!(!started.is_empty(), "the child started its command");
        assert!(
            started
                .iter()
                .all(|p| p.is_in_job(Some(job.as_raw_handle())) == Some(true)),
            "its command runs in its job"
        );
        assert_eq!(child.wait().await.unwrap().code(), Some(0));
        assert_eq!(child.id(), None);

        // when
        drop(job);

        // then
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while started.iter().any(|p| p.is_alive()) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            started.iter().all(|p| !p.is_alive()),
            "a command outlived the job"
        );
    }
}
