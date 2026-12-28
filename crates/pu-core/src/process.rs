//! Commands for background helpers. A GUI or detached parent on Windows
//! otherwise gives a console program its own visible window. On macOS a child
//! also gets no descriptor by accident ([`command`]).
use std::ffi::OsStr;
use std::process::Command;

#[cfg(windows)]
pub const HELPER_CREATION_FLAGS: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW
    | windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

/// A child of it has only the descriptors that it is given.
///
/// macOS can't open a socket that is closed on exec from the start: Rust marks
/// it with a second call, and a child started between the two keeps a copy. An
/// agent could so speak on a connection of the daemon's. A descriptor that a
/// child is meant to have is made in a `pre_exec` added after this one.
#[allow(
    clippy::disallowed_methods,
    reason = "the shared helper applies the creation flags"
)]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    hide_console(&mut command);
    #[cfg(target_os = "macos")]
    // SAFETY: it makes only system calls, and no memory.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(close_the_rest_on_exec);
    }
    command
}

pub fn hide_console(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(HELPER_CREATION_FLAGS);
    }
    command
}

/// For a child between fork and exec. Closing them right away would take the
/// pipe over which `Command` hears that the program couldn't be started.
#[cfg(target_os = "macos")]
fn close_the_rest_on_exec() -> std::io::Result<()> {
    /// As many as the daemon may open (`raise_fd_limit`).
    const MOST: libc::c_int = 10_240;
    // SAFETY: plain system calls. Without a buffer the first writes nothing
    // and says how much room the list needs, which is up to the highest one.
    unsafe {
        let room = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            std::ptr::null_mut(),
            0,
        );
        let end = match room / size_of::<libc::proc_fdinfo>() as libc::c_int {
            ..=0 => MOST,
            end => end,
        };
        for descriptor in 3..end {
            // Most are marked already, and some numbers aren't in use.
            libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;
    use std::process::Stdio;

    use super::*;

    /// Which of `numbers` a child finds open.
    fn seen(command: &mut Command, numbers: &[i32]) -> Vec<i32> {
        let listed = command.arg("/dev/fd").stdin(Stdio::null()).output();
        let listed = String::from_utf8(listed.unwrap().stdout).unwrap();
        let listed: Vec<i32> = listed.lines().map(|line| line.parse().unwrap()).collect();
        assert!(listed.contains(&2), "{listed:?}");
        let open = numbers.iter().filter(|it| listed.contains(it));
        open.copied().collect()
    }

    #[test]
    fn given_descriptors_that_are_not_closed_on_exec_should_give_a_child_none() {
        // The highest are above all that this process has open otherwise.
        let left = [200, 249, 250];
        let (pipe, _) = std::io::pipe().unwrap();
        for number in left {
            // SAFETY: a copy on a number that nothing else here has.
            assert_eq!(unsafe { libc::dup2(pipe.as_raw_fd(), number) }, number);
        }
        assert_eq!(seen(&mut Command::new("/bin/ls"), &left), left);
        assert!(seen(&mut command("/bin/ls"), &left).is_empty());

        // One that it is meant to have.
        let mut given = command("/bin/ls");
        // SAFETY: dup2(2) is async-signal-safe.
        unsafe {
            given.pre_exec(|| match libc::dup2(200, 100) {
                100 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
        assert_eq!(seen(&mut given, &[100, 200, 249, 250]), [100]);
        for number in left {
            // SAFETY: the test's own copy.
            unsafe { libc::close(number) };
        }
    }

    #[test]
    fn given_a_program_that_is_not_there_should_still_say_so() {
        let error = command("/nowhere/program").spawn().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        let mut child = command("/bin/echo")
            .arg("here")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut said)
            .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(said, "here\n");
    }
}
