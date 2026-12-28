//! The desktop app that installed this daemon, as a program to open: is
//! what it registered a PurePoint app, and starting it to install an update
//! (MESH-ADMIN, C51). The path comes only from a local connection
//! (`RegisterApp`), and is checked again each time before it is opened.

use std::path::Path;

/// What the daemon needs of the system to have the app update it. Tests
/// stand in for it: they never open an app.
pub(crate) trait AppHost: Send + Sync {
    /// `Ok` when `path` is a PurePoint app that exists, else why not.
    fn check(&self, path: &Path) -> Result<(), String>;
    /// Open the app at `path` to install update `id`, without taking focus.
    /// Answers its process, when that is this daemon's own child.
    fn open(&self, path: &Path, id: &str) -> Result<Option<u32>, String>;
    /// Whether someone is signed in to this machine's screen as the user
    /// this daemon runs as, so an app can open there.
    fn signed_in(&self) -> bool;
}

/// This machine.
pub(crate) struct System;

#[cfg(target_os = "macos")]
impl AppHost for System {
    fn check(&self, path: &Path) -> Result<(), String> {
        const BUNDLE_ID: &str = "com.2witstudios.PurePoint";
        if !path.is_absolute() || path.extension().is_none_or(|ext| ext != "app") {
            return Err(format!("{} is not a Mac app", path.display()));
        }
        let out = pu_core::process::command("/usr/bin/plutil")
            .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
            .arg(path.join("Contents/Info.plist"))
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != BUNDLE_ID {
            return Err(format!("{} is not the PurePoint app", path.display()));
        }
        Ok(())
    }

    fn open(&self, path: &Path, id: &str) -> Result<Option<u32>, String> {
        // `-g`: behind what the person there is doing.
        let out = pu_core::process::command("/usr/bin/open")
            .args(["-g", "-a"])
            .arg(path)
            .args(["--args", "--install-update", id])
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(None)
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    fn signed_in(&self) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        // The console belongs to whoever is signed in at the screen.
        std::fs::metadata("/dev/console")
            .is_ok_and(|console| console.uid() == nix::unistd::getuid().as_raw())
    }
}

/// Whether `program` goes for PurePoint's app, as long as that has no
/// signature to go by.
#[cfg(windows)]
pub(crate) fn is_the_app(program: &Path) -> bool {
    System.check(program).is_ok()
}

#[cfg(windows)]
impl AppHost for System {
    fn check(&self, path: &Path) -> Result<(), String> {
        use std::path::{Component, Prefix};
        const EXE: &str = "purepoint-windows.exe";
        // On a drive of this machine: a share would run what another serves.
        let on_a_drive = matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        );
        let named = path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(EXE));
        if !path.is_absolute() || !on_a_drive || !named {
            return Err(format!("{} is not the PurePoint app", path.display()));
        }
        pu_core::win_security::check_trusted_binary(path)
            .map_err(|why| format!("{}: {why}", path.display()))
    }

    fn open(&self, path: &Path, id: &str) -> Result<Option<u32>, String> {
        use std::process::Stdio;
        pu_core::process::command(path)
            .args(["--install-update", id])
            // The daemon the app starts is its own, not the supervisor's.
            .env_remove("PU_SUPERVISED")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|app| Some(app.id()))
            .map_err(|e| e.to_string())
    }

    fn signed_in(&self) -> bool {
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        let mut session = 0;
        // SAFETY: `session` is a valid out-pointer. Session 0 is the
        // services', which has no screen.
        unsafe { ProcessIdToSessionId(std::process::id(), &mut session) != 0 && session != 0 }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl AppHost for System {
    fn check(&self, _path: &Path) -> Result<(), String> {
        Err("there is no PurePoint desktop app for this system".into())
    }

    fn open(&self, path: &Path, _id: &str) -> Result<Option<u32>, String> {
        self.check(path).map(|()| None)
    }

    fn signed_in(&self) -> bool {
        false
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// A bundle at `dir/name` whose identifier is `id`.
    fn bundle(dir: &Path, name: &str, id: &str) -> std::path::PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"
        );
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        app
    }

    #[test]
    fn given_a_path_should_accept_only_an_existing_purepoint_app() {
        let dir = tempfile::tempdir().unwrap();
        let real = bundle(dir.path(), "PurePoint.app", "com.2witstudios.PurePoint");
        let other = bundle(dir.path(), "Other.app", "com.example.Other");
        assert_eq!(System.check(&real), Ok(()));
        assert!(System.check(&other).is_err(), "another app");
        assert!(System.check(&dir.path().join("Gone.app")).is_err(), "gone");
        assert!(System.check(Path::new("/bin/sh")).is_err(), "a program");
        assert!(
            System.check(Path::new("PurePoint.app")).is_err(),
            "relative"
        );
    }
}
