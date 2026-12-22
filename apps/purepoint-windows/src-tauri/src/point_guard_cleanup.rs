//! Point Guard was removed. What it left on this PC and only the app used is deleted once, when
//! the app starts (a later start finds nothing to delete):
//!
//! - `<app data>\PurePoint.PointGuard\`: the chat's drafts and unsent messages.
//! - Credential Manager items `<endpoint>.PurePoint.PointGuard.Pairing`: the local chat secrets.
//!
//! The chat's `localStorage` keys are the page's (`ui/src/state/pointGuardStorageRemoval.ts`).
//! `%LOCALAPPDATA%\PurePoint\point-guard` and the Run value `PurePoint Point Guard` are not
//! touched here: `pu phone` still keeps its pairings in the first and starts from the second.
//! When `pu phone` goes, they join the list in `leftovers`.
//! `~\.pi\agent` belongs to the person's own Pi and is never touched.

use std::io;
use std::path::{Path, PathBuf};

/// The folder under the app data dir.
const RECOVERY_DIR: &str = "PurePoint.PointGuard";
/// How every credential the chat saved is named: the chat's endpoint, then this.
const CREDENTIAL_SUFFIX: &str = ".PurePoint.PointGuard.Pairing";

/// The Windows Credential Manager, or a list in tests.
trait Credentials {
    /// The names of the user's generic credentials.
    fn names(&self) -> io::Result<Vec<String>>;
    fn delete(&self, name: &str) -> io::Result<()>;
}

/// One thing Point Guard left: what the log calls it, and how to delete it.
type Leftover = (&'static str, Box<dyn FnOnce() -> io::Result<()> + Send>);

/// Everything the app deletes.
fn leftovers(app_data: Option<PathBuf>) -> Vec<Leftover> {
    let mut list: Vec<Leftover> = Vec::new();
    if let Some(dir) = app_data {
        let folder = dir.join(RECOVERY_DIR);
        list.push(("chat folder", Box::new(move || remove_folder(&folder))));
    }
    #[cfg(windows)]
    list.push((
        "chat credentials",
        Box::new(|| remove_credentials(&credential_manager::CredentialManager)),
    ));
    list
}

/// Deletes everything off the main thread; a failure is logged, doesn't keep the rest, and is
/// tried again next start.
pub fn start(app: &tauri::AppHandle) {
    use tauri::Manager;
    let app_data = app.path().app_data_dir().ok();
    tauri::async_runtime::spawn_blocking(move || {
        for (what, delete) in leftovers(app_data) {
            if let Err(error) = delete() {
                eprintln!("PurePoint: could not delete the Point Guard {what}: {error}");
            }
        }
    });
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn remove_credentials(credentials: &dyn Credentials) -> io::Result<()> {
    let mut result = Ok(());
    for name in credentials.names()? {
        // One that can't be deleted doesn't keep the others.
        if name.ends_with(CREDENTIAL_SUFFIX)
            && let Err(error) = credentials.delete(&name)
        {
            result = Err(error);
        }
    }
    result
}

#[cfg(windows)]
mod credential_manager {
    use std::io;

    use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree,
    };

    use super::Credentials;

    pub struct CredentialManager;

    fn not_found(error: &io::Error) -> bool {
        error.raw_os_error() == Some(ERROR_NOT_FOUND as i32)
    }

    /// The NUL-terminated string at `text`.
    ///
    /// # Safety
    /// `text` points to a NUL-terminated UTF-16 string.
    unsafe fn string(text: *const u16) -> String {
        let mut len = 0;
        // SAFETY: the caller's string ends in a NUL, and nothing past it is read.
        unsafe {
            while *text.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
        }
    }

    impl Credentials for CredentialManager {
        fn names(&self) -> io::Result<Vec<String>> {
            let mut count = 0u32;
            let mut list: *mut *mut CREDENTIALW = std::ptr::null_mut();
            // SAFETY: no filter; count and list receive an array freed below.
            // (A filter matches by prefix only, and ours is a suffix.)
            if unsafe { CredEnumerateW(std::ptr::null(), 0, &mut count, &mut list) } == 0 {
                let error = io::Error::last_os_error();
                return if not_found(&error) {
                    Ok(Vec::new())
                } else {
                    Err(error)
                };
            }
            let mut names = Vec::new();
            for index in 0..count as usize {
                // SAFETY: the array holds `count` valid credentials until CredFree.
                let credential = unsafe { &**list.add(index) };
                if credential.Type == CRED_TYPE_GENERIC && !credential.TargetName.is_null() {
                    // SAFETY: TargetName is a NUL-terminated string in the same allocation.
                    names.push(unsafe { string(credential.TargetName) });
                }
            }
            // SAFETY: the array CredEnumerateW allocated, freed once.
            unsafe { CredFree(list.cast()) };
            Ok(names)
        }

        fn delete(&self, name: &str) -> io::Result<()> {
            let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: name is NUL-terminated and outlives the call.
            if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
                let error = io::Error::last_os_error();
                if !not_found(&error) {
                    return Err(error);
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct Memory {
        names: RefCell<Vec<String>>,
        locked: Option<&'static str>,
    }

    impl Credentials for Memory {
        fn names(&self) -> io::Result<Vec<String>> {
            Ok(self.names.borrow().clone())
        }
        fn delete(&self, name: &str) -> io::Result<()> {
            if self.locked == Some(name) {
                return Err(io::Error::other("locked"));
            }
            self.names.borrow_mut().retain(|n| n != name);
            Ok(())
        }
    }

    const FIRST: &str = "ws://127.0.0.1:8787/v1.PurePoint.PointGuard.Pairing";
    const SECOND: &str = "ws://127.0.0.1:9999/v1.PurePoint.PointGuard.Pairing";

    fn memory(names: &[&str], locked: Option<&'static str>) -> Memory {
        Memory {
            names: RefCell::new(names.iter().map(ToString::to_string).collect()),
            locked,
        }
    }

    #[test]
    fn given_the_chat_folder_should_delete_it_and_nothing_beside_it() {
        let app_data = tempfile::tempdir().unwrap();
        let ours = app_data.path().join(RECOVERY_DIR);
        std::fs::create_dir_all(&ours).unwrap();
        std::fs::write(ours.join("submissions.json"), "[]").unwrap();
        let window = app_data.path().join("window-state.json");
        std::fs::write(&window, "{}").unwrap();

        remove_folder(&ours).unwrap();
        assert!(!ours.exists());
        assert!(window.exists());
        // The next start finds nothing to do.
        remove_folder(&ours).unwrap();
    }

    #[test]
    fn given_saved_credentials_should_delete_only_the_chats() {
        let store = memory(&[FIRST, "git:https://github.com", SECOND], None);
        remove_credentials(&store).unwrap();
        assert_eq!(*store.names.borrow(), ["git:https://github.com"]);
        remove_credentials(&store).unwrap();
    }

    #[test]
    fn given_one_credential_that_stays_should_still_delete_the_rest() {
        let store = memory(&[FIRST, SECOND], Some(FIRST));
        assert!(remove_credentials(&store).is_err());
        assert_eq!(*store.names.borrow(), [FIRST]);
    }
}
