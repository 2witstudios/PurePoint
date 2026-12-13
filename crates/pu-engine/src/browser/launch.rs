//! Finding and starting the machine's Chromium.
//!
//! The browser starts headless with `--remote-debugging-pipe`. DevTools
//! commands and replies travel over two inherited pipe endpoints.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub(super) use unix as platform;
#[cfg(windows)]
pub(super) use windows as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
pub(super) mod windows;

/// `PU_BROWSER` names the browser executable, overriding the search.
pub const BROWSER_ENV: &str = "PU_BROWSER";

const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 800;
/// The density screencast frames are captured at (Retina and most HiDPI screens).
const CAPTURE_SCALE: u32 = 2;

/// Candidate executables, most preferred first.
#[cfg(unix)]
pub fn candidates(path_var: Option<&OsStr>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        for app in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ] {
            out.push(PathBuf::from(app));
        }
        if let Ok(home) = pu_core::paths::home_dir() {
            out.push(home.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        }
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave-browser",
        "chrome-headless-shell",
    ];
    let mut dirs: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    for extra in [
        "/usr/bin",
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/snap/bin",
    ] {
        let extra = PathBuf::from(extra);
        if !dirs.contains(&extra) {
            dirs.push(extra);
        }
    }
    for name in names {
        for dir in &dirs {
            out.push(dir.join(name));
        }
    }
    if let Ok(home) = pu_core::paths::home_dir() {
        // `pu browser install` (or a manual unpack) puts one here.
        out.push(home.join(".pu/browser/chrome/chrome"));
    }
    out
}

#[cfg(windows)]
pub fn candidates(path_var: Option<&OsStr>) -> Vec<PathBuf> {
    let installs = [
        r"Google\Chrome\Application\chrome.exe",
        r"Chromium\Application\chrome.exe",
        r"Microsoft\Edge\Application\msedge.exe",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
    ];
    // Include the native program directory when the daemon runs under WOW64.
    let mut roots = Vec::new();
    for name in [
        "ProgramW6432",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
    ] {
        if let Some(root) = std::env::var_os(name).filter(|value| !value.is_empty()) {
            let root = PathBuf::from(root);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    let mut out = Vec::new();
    for install in installs {
        out.extend(roots.iter().map(|root| root.join(install)));
    }
    let dirs: Vec<_> = path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .collect();
    for name in [
        "chrome.exe",
        "chromium.exe",
        "msedge.exe",
        "brave.exe",
        "chrome-headless-shell.exe",
    ] {
        out.extend(dirs.iter().map(|dir| dir.join(name)));
    }
    if let Ok(home) = pu_core::paths::home_dir() {
        out.push(home.join(".pu/browser/chrome/chrome.exe"));
    }
    out
}

/// The browser to run: `PU_BROWSER` if set, else the first candidate that exists.
pub fn find_browser(env_override: Option<&OsStr>, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(explicit) = env_override.filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    candidates(path_var).into_iter().find(|p| is_executable(p))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// How the browser runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Headless, shown in panes: the usual browser.
    Headless,
    /// A visible window on this machine, for signing in to sites that refuse a
    /// headless or automated browser (Google), or that need the browser's own UI
    /// (passkeys, password managers).
    SignIn,
}

/// Whether `executable` can open a window: `chrome-headless-shell` cannot.
pub fn can_sign_in(executable: &Path) -> bool {
    !executable
        .file_name()
        .is_some_and(|name| name.to_string_lossy().contains("headless-shell"))
}

/// Whether a window can be shown here. Linux needs an X or Wayland display; macOS
/// and Windows daemons run in the person's session.
pub fn has_display() -> bool {
    if cfg!(target_os = "linux") {
        ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
    } else {
        true
    }
}

/// The command-line flags for a pipe-driven browser on `profile`. As
/// `OsString`s, so a profile path that is not UTF-8 reaches Chromium unchanged.
pub fn args(profile: &Path, as_root: bool, mode: Mode) -> Vec<std::ffi::OsString> {
    let mut user_data_dir = std::ffi::OsString::from("--user-data-dir=");
    user_data_dir.push(profile.as_os_str());
    let mut args: Vec<std::ffi::OsString> = vec![
        "--remote-debugging-pipe".into(),
        user_data_dir,
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-networking".into(),
        "--disable-features=Translate,MediaRouter,OptimizationHints".into(),
        "--mute-audio".into(),
        format!("--window-size={DEFAULT_WIDTH},{DEFAULT_HEIGHT}").into(),
    ];
    // Both modes encrypt cookies with the same key, so a sign-in made in the window
    // is readable by the headless browser after it (macOS: headless and windowed
    // Chrome otherwise pick different keys). This never touches the login keychain.
    if cfg!(target_os = "macos") {
        args.push("--use-mock-keychain".into());
    }
    match mode {
        Mode::Headless => {
            args.insert(0, "--headless=new".into());
            // Screencast frames are captured at the browser's own scale, not the emulated
            // one, so without this a Retina pane gets 1x frames. Each viewer's frames are
            // still capped at its own width x scale, so a 1x pane gets 1x frames.
            args.push(format!("--force-device-scale-factor={CAPTURE_SCALE}").into());
        }
        Mode::SignIn => {
            // The DevTools pipe sets navigator.webdriver even in a window, and Google
            // refuses to sign in a browser that reports it. A windowed browser already
            // sends its real user agent (no "HeadlessChrome").
            args.push("--disable-blink-features=AutomationControlled".into());
        }
    }
    if as_root {
        // Chromium refuses to run its sandbox as root (containers, some servers).
        args.push("--no-sandbox".into());
    }
    args.push("about:blank".into());
    args
}

/// A stable directory name for a project's browser profile, so logins
/// survive daemon restarts. FNV-1a: `DefaultHasher` may change between releases.
pub fn profile_key(project_root: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in project_root.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let name = Path::new(project_root)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let safe: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    format!("{safe}-{hash:016x}")
}

pub fn default_size() -> (u32, u32) {
    (DEFAULT_WIDTH, DEFAULT_HEIGHT)
}

#[cfg(unix)]
pub(super) mod unix {
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::Path;

    use tokio::net::unix::pipe;

    /// A running browser and the daemon's ends of its DevTools pipe.
    pub struct Launched {
        pub child: Child,
        /// Browser output (its fd 4).
        pub reader: pipe::Receiver,
        /// Browser input (its fd 3).
        pub writer: pipe::Sender,
    }

    /// A pipe whose ends close on exec, so no process the engine forks (agents,
    /// shells) inherits a DevTools end; one that did could keep the browser alive
    /// after the daemon dies. Linux sets the flag atomically. macOS has no `pipe2`,
    /// so a fork in the instant between `pipe` and `fcntl` could still inherit an
    /// end there; that window is a few instructions wide.
    fn cloexec_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).map_err(std::io::Error::from)
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            use nix::fcntl::{FcntlArg, FdFlag, fcntl};
            let (read, write) = nix::unistd::pipe().map_err(std::io::Error::from)?;
            for fd in [&read, &write] {
                fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(std::io::Error::from)?;
            }
            Ok((read, write))
        }
    }

    fn set_nonblocking(fd: &OwnedFd) -> std::io::Result<()> {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        let flags = fcntl(fd, FcntlArg::F_GETFL).map_err(std::io::Error::from)?;
        let flags = OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK;
        fcntl(fd, FcntlArg::F_SETFL(flags)).map_err(std::io::Error::from)?;
        Ok(())
    }

    pub async fn spawn(
        executable: &Path,
        args: &[std::ffi::OsString],
        log: Option<&Path>,
        own_permissions: bool,
    ) -> std::io::Result<Launched> {
        // Browser reads `to_browser_read` (fd 3), writes `from_browser_write` (fd 4).
        let (to_browser_read, to_browser_write) = cloexec_pipe()?;
        let (from_browser_read, from_browser_write) = cloexec_pipe()?;
        let child_in = to_browser_read.as_raw_fd();
        let child_out = from_browser_write.as_raw_fd();
        // Everything that can fail is done before the browser starts: once it runs,
        // the caller must get its child back to stop it and wait for its exit.
        set_nonblocking(&from_browser_read)?;
        set_nonblocking(&to_browser_write)?;
        let reader = pipe::Receiver::from_owned_fd(from_browser_read)?;
        let writer = pipe::Sender::from_owned_fd(to_browser_write)?;

        let log = log.and_then(|p| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .ok()
        });
        #[cfg(target_os = "macos")]
        if own_permissions {
            let pid = super::macos::spawn(executable, args, child_in, child_out, log.as_ref())?;
            drop(to_browser_read);
            drop(from_browser_write);
            return Ok(Launched {
                child: Child {
                    pid: u32::try_from(pid).ok(),
                    process: Process::Spawned(super::macos::Spawned::new(pid)),
                },
                reader,
                writer,
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = own_permissions;

        let mut command = tokio::process::Command::new(executable);
        command
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            // Its own group, so stopping it also stops its renderer processes.
            .process_group(0);
        match log {
            Some(file) => command.stderr(file),
            None => command.stderr(std::process::Stdio::null()),
        };
        // SAFETY: only async-signal-safe calls (fcntl, dup2) between fork and exec.
        unsafe {
            command.pre_exec(move || {
                // Move both ends above 3/4 first so the dup2s cannot clobber each other.
                let high_in = libc::fcntl(child_in, libc::F_DUPFD_CLOEXEC, 10);
                let high_out = libc::fcntl(child_out, libc::F_DUPFD_CLOEXEC, 10);
                if high_in < 0 || high_out < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // dup2 clears close-on-exec on the new descriptor.
                if libc::dup2(high_in, 3) < 0 || libc::dup2(high_out, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        // The browser holds its ends now; closing ours lets EOF reach each side.
        drop(to_browser_read);
        drop(from_browser_write);
        Ok(Launched {
            child: Child {
                pid: child.id(),
                process: Process::Tokio(child),
            },
            reader,
            writer,
        })
    }

    pub struct Child {
        pid: Option<u32>,
        process: Process,
    }

    enum Process {
        Tokio(tokio::process::Child),
        /// Started with posix_spawn so it owns its own permissions (macOS sign-in).
        #[cfg(target_os = "macos")]
        Spawned(super::macos::Spawned),
    }

    impl Child {
        pub fn id(&self) -> Option<u32> {
            self.pid
        }

        pub fn stop_tree(&self) {
            if let Some(pid) = self.pid.and_then(|pid| i32::try_from(pid).ok()) {
                // SAFETY: plain signal delivery to a group this daemon created.
                unsafe { libc::killpg(pid, libc::SIGTERM) };
            }
        }

        pub fn stop(&mut self) {
            self.stop_tree();
            match &mut self.process {
                Process::Tokio(child) => {
                    let _ = child.start_kill();
                }
                #[cfg(target_os = "macos")]
                Process::Spawned(child) => child.kill(),
            }
        }

        pub async fn wait(&mut self) -> std::io::Result<()> {
            match &mut self.process {
                Process::Tokio(child) => {
                    child.wait().await?;
                }
                #[cfg(target_os = "macos")]
                Process::Spawned(child) => child.wait().await?,
            }
            self.pid = None;
            Ok(())
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            self.stop_tree();
        }
    }

    pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }

    pub async fn prepare_profile(profile: &Path) -> std::io::Result<()> {
        for lock in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile.join(lock));
        }
        Ok(())
    }

    pub fn as_root() -> bool {
        nix::unistd::geteuid().is_root()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_override_should_use_it_without_searching() {
        assert_eq!(
            find_browser(Some(OsStr::new("/custom/chrome")), None),
            Some(PathBuf::from("/custom/chrome"))
        );
    }

    #[test]
    fn given_a_path_should_search_it_for_chromium_names() {
        let dir = Path::new("a").join("Browser bin");
        let list = candidates(Some(dir.as_os_str()));
        #[cfg(unix)]
        let names = ["google-chrome", "chromium"];
        #[cfg(windows)]
        let names = ["chrome.exe", "chromium.exe", "msedge.exe", "brave.exe"];
        for name in names {
            assert!(list.contains(&dir.join(name)));
        }
    }

    #[test]
    fn given_root_should_disable_the_sandbox_and_always_use_the_pipe() {
        let profile = Path::new("/p");
        let has = |args: &[std::ffi::OsString], flag: &str| args.iter().any(|a| a == flag);
        let as_user = args(profile, false, Mode::Headless);
        assert!(has(&as_user, "--remote-debugging-pipe"));
        assert!(has(&as_user, "--user-data-dir=/p"));
        assert!(has(&as_user, "--force-device-scale-factor=2"));
        assert!(
            !as_user
                .iter()
                .any(|a| a.to_string_lossy().starts_with("--remote-debugging-port"))
        );
        assert!(!has(&as_user, "--no-sandbox"));
        assert!(has(&args(profile, true, Mode::Headless), "--no-sandbox"));
        assert!(has(&as_user, "--headless=new"));
        assert!(!has(
            &as_user,
            "--disable-blink-features=AutomationControlled"
        ));
    }

    #[test]
    fn given_sign_in_should_open_a_window_that_does_not_report_automation() {
        let has = |args: &[std::ffi::OsString], flag: &str| args.iter().any(|a| a == flag);
        let window = args(Path::new("/p"), false, Mode::SignIn);
        assert!(!has(&window, "--headless=new"));
        assert!(has(&window, "--remote-debugging-pipe"));
        assert!(has(
            &window,
            "--disable-blink-features=AutomationControlled"
        ));
        assert!(!window.iter().any(|a| {
            a.to_string_lossy()
                .starts_with("--force-device-scale-factor")
        }));
        // Same cookie key in both modes, or the window's sign-ins are unreadable headless.
        assert_eq!(
            has(&window, "--use-mock-keychain"),
            has(
                &args(Path::new("/p"), false, Mode::Headless),
                "--use-mock-keychain"
            )
        );
        assert!(can_sign_in(Path::new(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
        )));
        assert!(!can_sign_in(Path::new("/opt/chrome-headless-shell")));
    }

    #[test]
    fn given_a_project_root_should_name_a_stable_distinct_profile() {
        let a = profile_key("/home/me/app");
        assert_eq!(a, profile_key("/home/me/app"));
        assert!(a.starts_with("app-"));
        assert_ne!(a, profile_key("/home/other/app"));
        assert!(profile_key("/").starts_with('-'));
    }
}
