//! Whether Windows opens PurePoint when the person logs in (Settings › General). Windows keeps that,
//! and the person can change it in Windows' own settings too, so it is read there and kept nowhere
//! else. The Mac's counterpart is `Services/LaunchAtLogin.swift`.

use std::io;

use serde::Serialize;

/// The value under the Run key: the name that Tauri's uninstaller deletes. The installer hooks
/// delete what Windows keeps beside it.
#[cfg_attr(not(windows), allow(dead_code))]
const VALUE: &str = "PurePoint";
/// Where the person turns off, and on again, what Windows starts.
const STARTUP_APPS: &str = "ms-settings:startupapps";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LaunchAtLogin {
    /// Windows has it, for this very program.
    on: bool,
    /// The person turned it off in Windows. Only they can turn it on again, there.
    disabled: bool,
}

/// What Windows starts, or a stand-in for it in tests.
trait Startup {
    fn command(&self) -> io::Result<Option<String>>;
    fn write(&self, command: &str) -> io::Result<()>;
    fn delete(&self) -> io::Result<()>;
    fn is_disabled(&self) -> bool;
}

/// `own` is the command that opens this program. One that opens another copy isn't ours.
fn state(startup: &dyn Startup, own: &str) -> io::Result<LaunchAtLogin> {
    let command = startup.command()?;
    let on = command.is_some_and(|it| it.to_lowercase() == own.to_lowercase());
    Ok(LaunchAtLogin {
        on,
        disabled: on && startup.is_disabled(),
    })
}

fn choose(startup: &dyn Startup, own: &str, on: bool) -> io::Result<LaunchAtLogin> {
    match (state(startup, own)?.on, on) {
        (false, true) => startup.write(own)?,
        (true, false) => startup.delete()?,
        _ => {}
    }
    state(startup, own)
}

#[cfg(windows)]
struct Windows;

#[cfg(windows)]
impl Startup for Windows {
    fn command(&self) -> io::Result<Option<String>> {
        pu_core::run_key::read(VALUE)
    }
    fn write(&self, command: &str) -> io::Result<()> {
        pu_core::run_key::write(VALUE, command)
    }
    fn delete(&self) -> io::Result<()> {
        pu_core::run_key::delete(VALUE).map(drop)
    }
    fn is_disabled(&self) -> bool {
        pu_core::run_key::is_disabled(VALUE)
    }
}

#[cfg(windows)]
fn here(
    with: impl FnOnce(&dyn Startup, &str) -> io::Result<LaunchAtLogin>,
) -> Result<LaunchAtLogin, String> {
    let own = std::env::current_exe().map(|path| pu_core::run_key::command_for(&path));
    own.and_then(|own| with(&Windows, &own))
        .map_err(|error| error.to_string())
}

#[cfg(not(windows))]
fn here(
    _with: impl FnOnce(&dyn Startup, &str) -> io::Result<LaunchAtLogin>,
) -> Result<LaunchAtLogin, String> {
    Err("only Windows has this".into())
}

#[tauri::command]
pub fn launch_at_login() -> Result<LaunchAtLogin, String> {
    here(state)
}

/// Turns it on or off, and says what Windows has then.
#[tauri::command]
pub fn launch_at_login_set(on: bool) -> Result<LaunchAtLogin, String> {
    here(|startup, own| choose(startup, own, on))
}

/// Opens Settings › Apps › Startup.
#[tauri::command]
pub fn launch_at_login_open_settings() -> Result<(), String> {
    tauri_plugin_opener::open_url(STARTUP_APPS, None::<&str>).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    const OWN: &str = r#""C:\Users\me\AppData\Local\PurePoint\purepoint-windows.exe""#;

    #[derive(Default)]
    struct Memory {
        command: RefCell<Option<String>>,
        disabled: bool,
        refuses: bool,
        writes: Cell<u32>,
    }

    impl Startup for Memory {
        fn command(&self) -> io::Result<Option<String>> {
            Ok(self.command.borrow().clone())
        }
        fn write(&self, command: &str) -> io::Result<()> {
            if self.refuses {
                return Err(io::Error::other("refused"));
            }
            self.writes.set(self.writes.get() + 1);
            *self.command.borrow_mut() = Some(command.into());
            Ok(())
        }
        fn delete(&self) -> io::Result<()> {
            *self.command.borrow_mut() = None;
            Ok(())
        }
        fn is_disabled(&self) -> bool {
            self.disabled
        }
    }

    const fn is(on: bool, disabled: bool) -> LaunchAtLogin {
        LaunchAtLogin { on, disabled }
    }

    #[test]
    fn given_nothing_in_windows_should_be_off_until_it_is_chosen() {
        let startup = Memory::default();
        assert_eq!(state(&startup, OWN).unwrap(), is(false, false));
        for _ in 0..2 {
            assert_eq!(choose(&startup, OWN, true).unwrap(), is(true, false));
        }
        assert_eq!(startup.command().unwrap().as_deref(), Some(OWN));
        assert_eq!(startup.writes.get(), 1);
        for _ in 0..2 {
            assert_eq!(choose(&startup, OWN, false).unwrap(), is(false, false));
        }
        assert_eq!(startup.command().unwrap(), None);
    }

    #[test]
    fn given_the_person_turned_it_off_in_windows_should_say_so_and_leave_that_alone() {
        let startup = Memory {
            disabled: true,
            ..Memory::default()
        };
        // Windows may still know that of an entry that is gone.
        assert_eq!(state(&startup, OWN).unwrap(), is(false, false));
        assert_eq!(choose(&startup, OWN, true).unwrap(), is(true, true));
    }

    #[test]
    fn given_the_entry_of_another_copy_should_be_off_and_only_replace_it_when_chosen() {
        let other = r#""D:\PurePoint\purepoint-windows.exe""#;
        let startup = Memory {
            command: RefCell::new(Some(other.into())),
            ..Memory::default()
        };
        assert_eq!(choose(&startup, OWN, false).unwrap(), is(false, false));
        assert_eq!(startup.command().unwrap().as_deref(), Some(other));
        assert_eq!(choose(&startup, OWN, true).unwrap(), is(true, false));
        // Windows doesn't care about capitals in a path.
        *startup.command.borrow_mut() = Some(OWN.to_uppercase());
        assert_eq!(state(&startup, OWN).unwrap(), is(true, false));
    }

    #[test]
    fn given_windows_refuses_should_fail() {
        let startup = Memory {
            refuses: true,
            ..Memory::default()
        };
        assert!(choose(&startup, OWN, true).is_err());
        assert_eq!(state(&startup, OWN).unwrap(), is(false, false));
    }
}
