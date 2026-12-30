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

#[cfg(windows)]
use crate::win_proc::NotHeld;

/// The app's program.
#[cfg(windows)]
const EXE: &str = "purepoint-windows.exe";

/// Whether `program` goes for PurePoint's app by its name.
#[cfg(windows)]
pub(crate) fn is_the_app(program: &Path) -> bool {
    System.check(program).is_ok()
}

/// The app that is installed on this PC. What only the person may do is taken
/// from it alone (HAND-5.19), since any other program nobody is seen behind
/// may be one that an agent had Windows start, as by a scheduled task.
///
/// It is told by its place, because it has no signature. That holds what
/// merely runs elsewhere, and not a program of this user that means to
/// deceive: one can put itself in the app's place, or work the app's window.
#[cfg(windows)]
pub(crate) struct TheApp {
    /// Where it may be installed. It may come later than this daemon.
    places: Vec<std::path::PathBuf>,
}

#[cfg(windows)]
impl TheApp {
    /// For a daemon that was installed: in the app's usual folder, with the
    /// app beside it, or where `pu` starts it from. There, only the app's usual
    /// folder counts. The folders are the account's: neither the environment, nor
    /// the registry, nor what an app says of itself, since an agent can write
    /// each. One that somebody built goes on as it did.
    pub(crate) fn here() -> Option<Self> {
        let me = std::env::current_exe().ok();
        let me = me.map(|me| pu_core::canon::canonicalize(&me).unwrap_or(me));
        Self::of(me.as_deref(), crate::win_env::profile().as_deref())
    }

    /// `me` is the daemon's program, `profile` the account's own folder. If
    /// Windows doesn't say one of them, nobody is the app.
    fn of(me: Option<&Path>, profile: Option<&Path>) -> Option<Self> {
        let (Some(me), Some(profile)) = (me, profile) else {
            tracing::error!(
                "Windows doesn't say where PurePoint is installed, so nobody is taken for the app"
            );
            return Some(Self::at(Vec::new()));
        };
        let usual = profile.join("AppData").join("Local").join("PurePoint");
        let by_pu = same(me.parent(), &profile.join(".pu").join("bin"));
        let beside = me.with_file_name(EXE);
        // Whatever lies beside the one of `pu`, no installer put it there.
        let beside = Some(beside).filter(|it| !by_pu && it.is_file());
        // Also with the app gone from there: then nobody is the app.
        let installed = by_pu || same(me.parent(), &usual) || beside.is_some();
        installed.then(|| Self::at(beside.into_iter().chain([usual.join(EXE)]).collect()))
    }

    pub(crate) fn at(places: Vec<std::path::PathBuf>) -> Self {
        Self { places }
    }

    fn lies_there(&self, program: &Path) -> bool {
        let mut places = self.places.iter();
        places.any(|place| same(Some(program), place))
    }

    /// Whether `program` may ask for `request`, or why not. Each no is in the
    /// daemon's log with what was looked at, so that a person can be helped.
    pub(crate) fn asks(
        &self,
        program: Result<&Path, NotHeld>,
        request: &pu_core::protocol::Request,
    ) -> Result<(), Box<pu_core::protocol::Response>> {
        let in_place = program.is_ok_and(|it| self.lies_there(it));
        let trusted = program.map(pu_core::win_security::check_trusted_binary);
        let answer = judged(program, in_place, trusted, request);
        if answer.is_err() {
            tracing::warn!(
                ?program,
                in_place,
                ?trusted,
                places = ?self.places,
                "not taken for the PurePoint app"
            );
        }
        answer
    }
}

#[cfg(windows)]
fn is_named_so(program: &Path) -> bool {
    let name = program.file_name();
    name.is_some_and(|name| name.eq_ignore_ascii_case(EXE))
}

/// The answer to `request`, from what was looked at.
#[cfg(windows)]
fn judged(
    program: Result<&Path, NotHeld>,
    in_place: bool,
    trusted: Result<Result<(), &'static str>, NotHeld>,
    request: &pu_core::protocol::Request,
) -> Result<(), Box<pu_core::protocol::Response>> {
    let not_known = match program {
        // Each of its requests connects anew, so a later one can be told.
        Err(NotHeld::JustNow) => Some((
            "this PC's clock seems to have been set back just now".to_owned(),
            "try again in a few seconds",
        )),
        Err(NotHeld::Unsaid(code)) => Some((
            format!("Windows didn't answer (error {code})"),
            "try again, and if it says this again, quit PurePoint and open it again",
        )),
        Err(NotHeld::Unnamed) => Some((
            "Windows didn't say who connected".to_owned(),
            "try again, and if it says this again, quit PurePoint and open it again",
        )),
        Err(NotHeld::Gone) | Ok(_) => None,
    };
    if let Some((why, then)) = not_known {
        return Err(Box::new(pu_core::protocol::Response::error(
            crate::roles::APP_ONLY,
            format!(
                "{why}, so the daemon can't tell which program asks. In the PurePoint app, {then}"
            ),
        )));
    }
    let app = program.ok().zip(trusted.ok());
    let app = app.filter(|(it, _)| is_named_so(it) || in_place);
    let refusal = match app {
        Some((_, Ok(()))) if in_place => return Ok(()),
        // Wherever it lies, as in a folder on a second drive, where every
        // account writes: the app starts no daemon from there, so the one
        // that says this is that of `pu`, and knows only the usual folder.
        Some((program, Err(why))) => pu_core::protocol::Response::error(
            crate::roles::APP_ONLY,
            format!(
                "the daemon doesn't take this PurePoint for yours, because another account on this PC may be able to change it: {} ({why}). Install it again in the folder that its installer suggests, %LOCALAPPDATA%\\PurePoint",
                program.display()
            ),
        ),
        // Another copy of it, as of the person's own making.
        Some((program, Ok(()))) => pu_core::protocol::Response::error(
            crate::roles::APP_ONLY,
            format!(
                "this PurePoint isn't the one that is installed on this PC, so the daemon doesn't take it for the person's: it runs from {}. Quit it, and open PurePoint from the Start menu. If this is the one you installed, run `pu daemon stop` and open it again, so that it starts its own daemon",
                program.display()
            ),
        ),
        None => crate::roles::only_in_the_app(request),
    };
    Err(Box::new(refusal))
}

/// Whether both are the same file or folder, which is there.
#[cfg(windows)]
fn same(one: Option<&Path>, other: &Path) -> bool {
    let real = |path: &Path| pu_core::canon::canonicalize(path).ok();
    match (one.and_then(real), real(other)) {
        (Some(one), Some(other)) => one.as_os_str().eq_ignore_ascii_case(other.as_os_str()),
        _ => false,
    }
}

#[cfg(windows)]
impl AppHost for System {
    fn check(&self, path: &Path) -> Result<(), String> {
        use std::path::{Component, Prefix};
        // On a drive of this machine: a share would run what another serves.
        let on_a_drive = matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        );
        if !path.is_absolute() || !on_a_drive || !is_named_so(path) {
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

#[cfg(all(test, windows))]
mod windows_tests {
    use pu_core::protocol::{Request, Response};
    use pu_core::roles::Trust;

    use super::*;

    #[test]
    fn given_a_program_should_take_only_the_one_in_the_apps_place_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let put = |folder: &str, name: &str| {
            let folder = dir.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(name), "MZ").unwrap();
            folder.join(name)
        };
        let installed = put("PurePoint", EXE);
        let copy = put("agents", EXE);
        let shell = put("PurePoint", "powershell.exe");
        let app = TheApp::at(vec!["C:\\nowhere\\x.exe".into(), installed.clone()]);

        let asked = Request::ComputerTrustSet { trust: Trust::Full };
        assert!(app.asks(Ok(&installed), &asked).is_ok());
        let shouted = installed.to_string_lossy().to_uppercase();
        assert!(app.asks(Ok(Path::new(&shouted)), &asked).is_ok());
        let told_by = |app: &TheApp, program: Result<&Path, NotHeld>| {
            let refusal = app.asks(program, &asked).unwrap_err();
            let Response::Error { code, message, .. } = *refusal else {
                panic!("{refusal:?}")
            };
            assert_eq!(code, crate::roles::APP_ONLY);
            message
        };
        let told = |program| told_by(&app, program);
        assert!(told(Ok(&copy)).contains("isn't the one that is installed"));
        for (why, says, then) in [
            (NotHeld::JustNow, "clock seems", "in a few seconds"),
            (NotHeld::Unsaid(5), "error 5", "open it again"),
            (NotHeld::Unnamed, "who connected", "open it again"),
        ] {
            let why = told(Err(why));
            assert!(why.contains(says) && why.contains(then), "{why}");
        }
        for other in [Ok(shell.as_path()), Err(NotHeld::Gone)] {
            assert!(told(other).contains("can't be done in a terminal"));
        }
        // Where every account may write, another one could put its own there.
        // Whoever chose that folder has to hear why, in the app itself, also
        // from the daemon that `pu` starts: the app starts none from there.
        let by_pu = dir.path().join(r".pu\bin\pu-engine.exe");
        std::fs::create_dir_all(by_pu.parent().unwrap()).unwrap();
        let by_pu = TheApp::of(Some(&by_pu), Some(dir.path())).unwrap();
        for (daemon, program) in [(&app, &installed), (&app, &copy), (&by_pu, &copy)] {
            pu_core::win_security::grant_for_test(program, "AU").unwrap();
            let why = told_by(daemon, Ok(program));
            assert!(
                why.contains("another account on this PC may be able to change it"),
                "{why}"
            );
            assert!(!why.contains("terminal"), "{why}");
        }
        // Once it is gone from there, nothing else goes for it.
        std::fs::remove_file(&installed).unwrap();
        assert!(app.asks(Ok(&installed), &asked).is_err());
    }

    /// Where the daemon runs from decides whether it wants the app, and not
    /// whether the app is there: else taking it away would let anybody be the
    /// person.
    #[test]
    fn given_an_installed_daemon_should_want_the_app_though_it_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        let usual = folder(r"AppData\Local\PurePoint");
        let by_pu = folder(r".pu\bin");
        let (own, built) = (folder("own"), folder("built"));
        std::fs::write(own.join(EXE), "MZ").unwrap();
        let places = |from: &Path| {
            let me = from.join("pu-engine.exe");
            TheApp::of(Some(&me), Some(dir.path())).map(|app| app.places)
        };
        assert_eq!(places(&usual), Some(vec![usual.join(EXE)]));
        assert_eq!(places(&own), Some(vec![own.join(EXE), usual.join(EXE)]));
        assert_eq!(places(&built), None);
        // Nothing but the usual folder counts for the one of `pu`.
        std::fs::write(by_pu.join(EXE), "MZ").unwrap();
        assert_eq!(places(&by_pu), Some(vec![usual.join(EXE)]));

        // What Windows doesn't say is no reason to take anybody for the person.
        let me = by_pu.join("pu-engine.exe");
        for (me, profile) in [(Some(&*me), None), (None, Some(dir.path())), (None, None)] {
            let app = TheApp::of(me, profile).expect("the app is wanted");
            assert!(app.places.is_empty());
            let asked = Request::ComputerTrustSet { trust: Trust::Full };
            assert!(app.asks(Ok(&usual.join(EXE)), &asked).is_err());
        }
    }

    /// This test isn't installed, so a daemon of its making goes on as before.
    #[test]
    fn given_a_daemon_that_was_built_should_not_want_the_app() {
        assert!(TheApp::here().is_none());
    }
}
