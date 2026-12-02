//! Commands for background helpers. A GUI or detached parent on Windows
//! otherwise gives a console program its own visible window.
use std::ffi::OsStr;
use std::process::Command;

#[cfg(windows)]
pub const HELPER_CREATION_FLAGS: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW
    | windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

#[allow(
    clippy::disallowed_methods,
    reason = "the shared helper applies the creation flags"
)]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    hide_console(&mut command);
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
