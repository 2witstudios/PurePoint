//! The login keychain. It lets a program read what that program kept, without
//! asking, and knows it by its signature: so a build without one from Apple
//! keeps nothing there (`docs/contributing/building.md`).

use std::os::unix::fs::MetadataExt as _;
use std::sync::OnceLock;

use security_framework::base::Error;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use security_framework_sys::base::{SecKeychainRef, errSecAuthFailed, errSecItemNotFound};

use super::{Shut, Vault, What, about_development};
use crate::app_proof::signature::Build;

const UNLOCKED: u32 = 1;
const HAS_SCREEN: u32 = 0x10;
const THIS_SESSION: u32 = u32::MAX;
/// An entry that this process has seen, and that isn't that one any more.
#[allow(non_upper_case_globals)]
const errSecInvalidRecord: i32 = -67701;
#[allow(non_upper_case_globals)]
const errSecInvalidOwnerEdit: i32 = -25244;
#[allow(non_upper_case_globals)]
const errSecNoAccessForItem: i32 = -25243;
#[allow(non_upper_case_globals)]
const errSecInteractionNotAllowed: i32 = -25308;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecKeychainCopyDefault(keychain: *mut SecKeychainRef) -> i32;
    fn SecKeychainGetStatus(keychain: SecKeychainRef, status: *mut u32) -> i32;
    fn SessionGetInfo(session: u32, id: *mut u32, attributes: *mut u32) -> i32;
}

pub(super) struct Keychain {
    /// The name that this build's entries are under.
    service: &'static str,
}

/// The name that a build's entries are under, if it keeps any.
fn service_of(build: Build) -> Option<&'static str> {
    match build {
        Build::Released => Some("PurePoint"),
        Build::Development => Some("PurePoint development"),
        Build::Unsigned => None,
    }
}

/// The one for how this daemon is signed.
#[cfg(not(test))]
pub(super) fn of_this_build() -> std::sync::Arc<dyn Vault> {
    use super::Nothing;
    use crate::app_proof::signature::build;

    match service_of(build()) {
        Some(service) => std::sync::Arc::new(Keychain { service }),
        None => std::sync::Arc::new(Nothing(Shut::Unsigned)),
    }
}

/// The one of a released build, whatever this one is.
#[cfg(all(feature = "test-support", not(test)))]
pub(super) fn released() -> std::sync::Arc<dyn Vault> {
    std::sync::Arc::new(Keychain {
        service: "PurePoint",
    })
}

/// From here on macOS refuses what it would ask the person for.
fn ask_nothing() -> Result<(), Shut> {
    static DONE: OnceLock<Result<(), Shut>> = OnceLock::new();
    let refuse = || {
        // What this gives lets it ask again once it is dropped.
        std::mem::forget(SecKeychain::disable_user_interaction().map_err(other)?);
        Ok(())
    };
    DONE.get_or_init(refuse).clone()
}

/// Whether it can be used now, before any entry is touched: what macOS says
/// of an entry in a locked keychain is what it says of one that somebody else
/// wrote over.
fn usable() -> Result<(), Shut> {
    ask_nothing()?;
    let mut attributes = 0;
    // SAFETY: both may be null, and `attributes` outlives the call.
    let said = unsafe { SessionGetInfo(THIS_SESSION, std::ptr::null_mut(), &mut attributes) };
    if said != 0 || attributes & HAS_SCREEN == 0 {
        // Whoever is logged in at the screen owns this.
        let console = std::fs::metadata("/dev/console").map(|it| it.uid());
        // SAFETY: it always works.
        let me = unsafe { libc::getuid() };
        return Err(match console.is_ok_and(|it| it == me) {
            true => Shut::Elsewhere,
            false => Shut::NobodyLoggedIn,
        });
    }
    let (mut keychain, mut status) = (std::ptr::null_mut(), 0);
    // SAFETY: what comes back is this one's to release, which `wrap` does.
    let said = unsafe {
        match SecKeychainCopyDefault(&mut keychain) {
            0 if !keychain.is_null() => {
                use core_foundation::base::TCFType as _;
                let keychain = SecKeychain::wrap_under_create_rule(keychain);
                SecKeychainGetStatus(keychain.as_concrete_TypeRef(), &mut status)
            }
            0 => errSecItemNotFound,
            error => error,
        }
    };
    match said {
        0 if status & UNLOCKED != 0 => Ok(()),
        0 => Err(Shut::Locked),
        error => Err(other(Error::from_code(error))),
    }
}

fn other(error: Error) -> Shut {
    Shut::Other(format!("{error} ({})", error.code()))
}

/// Why an entry can't be had though the keychain was open just before.
#[allow(non_upper_case_globals)]
fn of_entry(error: Error) -> Shut {
    match (usable(), error.code()) {
        // It was locked meanwhile, say.
        (Err(shut), _) => shut,
        // It is gone, or another program's by now.
        (
            Ok(()),
            errSecItemNotFound
            | errSecAuthFailed
            | errSecInteractionNotAllowed
            | errSecNoAccessForItem
            | errSecInvalidRecord,
        ) => Shut::TypeAgain,
        _ => other(error),
    }
}

impl Vault for Keychain {
    fn name(&self) -> &'static str {
        match self.takes_over() {
            true => "keychain",
            false => "keychain-development",
        }
    }

    fn takes_over(&self) -> bool {
        self.service == "PurePoint"
    }

    fn about(&self, of: &What) -> Option<&'static str> {
        (!self.takes_over()).then_some(about_development(of))
    }

    fn read(&self, id: &str) -> Result<Vec<u8>, Shut> {
        usable()?;
        get_generic_password(self.service, id).map_err(of_entry)
    }

    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut> {
        usable()?;
        set_generic_password(self.service, id, what).map_err(other)
    }

    fn remove(&self, id: &str) -> Result<(), Shut> {
        usable()?;
        // One that another program put in the place of ours is that program's,
        // and ours is gone. To a process that has seen ours it is only an
        // `errSecInvalidRecord`, so the next one finds that out.
        match delete_generic_password(self.service, id) {
            Err(error) if ![errSecItemNotFound, errSecInvalidOwnerEdit].contains(&error.code()) => {
                Err(other(error))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn security(args: &[&str]) -> bool {
        let mut command = pu_core::process::command("security");
        let output = command.args(args).output().unwrap();
        output.status.success()
    }

    const SERVICE: &str = "PurePoint test";
    /// Has the test [`ACTS`] do that with an ID: `remove <id>`, say.
    const DOES: &str = "PU_TEST_KEYCHAIN";
    const ACTS: &str = "own_tools::keys::mac::tests::given_another_process_should_do_as_it_is_told";

    #[test]
    fn given_another_process_should_do_as_it_is_told() {
        let Ok(does) = std::env::var(DOES) else {
            return;
        };
        let vault = Keychain { service: SERVICE };
        let (act, id) = does.split_once(' ').unwrap();
        match act {
            "write" => vault.write(id, b"released").unwrap(),
            "read" => assert_eq!(vault.read(id).unwrap(), b"released"),
            "miss" => assert_eq!(vault.read(id), Err(Shut::TypeAgain)),
            _ => {
                vault.remove(id).unwrap();
                vault.remove(id).unwrap();
            }
        }
    }

    fn has(program: &std::path::Path, does: String) {
        let mut command = pu_core::process::command(program);
        command.args(["--exact", ACTS, "--nocapture"]);
        let output = command.env(DOES, does).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn given_two_kinds_of_build_should_keep_their_entries_under_two_names() {
        let [released, development] = [Build::Released, Build::Development].map(|it| Keychain {
            service: service_of(it).unwrap(),
        });
        assert!(released.takes_over() && !development.takes_over());
        assert_ne!(released.service, development.service);
        assert_eq!(service_of(Build::Unsigned), None);
    }

    /// Only on a computer that is thrown away afterwards, as below.
    #[test]
    fn given_what_a_program_signed_otherwise_did_to_an_entry_should_not_use_it() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let released = dir.path().join("released");
        std::fs::copy(std::env::current_exe().unwrap(), &released).unwrap();
        let signed = pu_core::process::command("codesign")
            .args(["--force", "--sign", "-", "--identifier", "released"])
            .arg(&released)
            .output()
            .unwrap();
        assert!(signed.status.success(), "{signed:?}");
        let id = crate::engine_state::new_id("ky");
        has(&released, format!("write {id}"));
        // Its next process writes over it.
        has(&released, format!("write {id}"));

        // A development build has a name of its own, so the same ID there is
        // another entry.
        let development = Keychain {
            service: "PurePoint test development",
        };
        assert_eq!(development.read(&id), Err(Shut::TypeAgain));
        development.remove(&id).unwrap();
        development.write(&id, b"development").unwrap();
        has(&released, format!("read {id}"));
        development.remove(&id).unwrap();
        has(&released, format!("read {id}"));

        // Under the other name it can't read it. It can write over it, which
        // for macOS is making another: PurePoint doesn't get that one either.
        let same = Keychain { service: SERVICE };
        assert_eq!(same.read(&id), Err(Shut::TypeAgain));
        same.write(&id, b"released").unwrap();
        has(&released, format!("miss {id}"));
        let of = ["-s", SERVICE, "-a", &id];
        assert!(security(&[&["delete-generic-password"], &of[..]].concat()));

        // Its own it can remove without a question.
        has(&released, format!("write {id}"));
        has(&released, format!("remove {id}"));
        has(&released, format!("miss {id}"));

        // One that another program made under that name isn't used, however
        // open it is: to every program, or to this one by its path.
        let path = released.to_str().unwrap();
        for open in [&[][..], &["-A"], &["-T", path], &["-A", "-T", path]] {
            has(&released, format!("write {id}"));
            assert!(security(&[&["delete-generic-password"], &of[..]].concat()));
            has(&released, format!("miss {id}"));
            let its = [
                &["add-generic-password"],
                &of[..],
                &["-w", "released"],
                open,
            ]
            .concat();
            assert!(security(&its));
            has(&released, format!("miss {id}"));
            assert!(security(&[&["delete-generic-password"], &of[..]].concat()));
        }
    }

    /// The real one, so only on a computer that is thrown away afterwards:
    /// nobody's own keychain is for tests.
    #[test]
    fn given_the_login_keychain_should_only_read_what_this_program_wrote() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let service = SERVICE;
        let (vault, id) = (Keychain { service }, crate::engine_state::new_id("ky"));
        assert_eq!(vault.read(&id), Err(Shut::TypeAgain));
        vault.write(&id, b"made-up").unwrap();
        assert_eq!(vault.read(&id).unwrap(), b"made-up");
        vault.write(&id, b"made up again").unwrap();
        assert_eq!(vault.read(&id).unwrap(), b"made up again");

        // Another program puts its own there.
        let of = ["-s", service, "-a", &id];
        assert!(security(&[&["delete-generic-password"], &of[..]].concat()));
        let its = [&["add-generic-password"], &of[..], &["-w", "swapped"]].concat();
        assert!(security(&its));
        assert_eq!(vault.read(&id), Err(Shut::TypeAgain));

        // It isn't ours to delete, and the next process says so at the latest.
        let _ = vault.remove(&id);
        has(&std::env::current_exe().unwrap(), format!("remove {id}"));
        assert!(security(&[&["delete-generic-password"], &of[..]].concat()));

        // Its own it can delete itself.
        let id = crate::engine_state::new_id("ky");
        vault.write(&id, b"made-up").unwrap();
        vault.remove(&id).unwrap();
        vault.remove(&id).unwrap();
        assert_eq!(vault.read(&id), Err(Shut::TypeAgain));
    }
}
