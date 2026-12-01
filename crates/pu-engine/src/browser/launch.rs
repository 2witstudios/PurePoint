//! Finding and starting the machine's Chromium.
//!
//! The browser is started headless with `--remote-debugging-pipe`: it reads
//! DevTools commands on fd 3 and writes on fd 4, so it opens no debugging
//! port and only the daemon (which holds the other pipe ends) can drive it.

use std::path::{Path, PathBuf};

/// `PU_BROWSER` names the browser executable, overriding the search.
pub const BROWSER_ENV: &str = "PU_BROWSER";

const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 800;
/// The density screencast frames are captured at (Retina and most HiDPI screens).
const CAPTURE_SCALE: u32 = 2;

/// Candidate executables, most preferred first.
pub fn candidates(path_var: Option<&str>) -> Vec<PathBuf> {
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

/// The browser to run: `PU_BROWSER` if set, else the first candidate that exists.
pub fn find_browser(env_override: Option<&str>, path_var: Option<&str>) -> Option<PathBuf> {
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

/// The command-line flags for a headless, pipe-driven browser on `profile`. As
/// `OsString`s, so a profile path that is not UTF-8 reaches Chromium unchanged.
pub fn args(profile: &Path, as_root: bool) -> Vec<std::ffi::OsString> {
    let mut user_data_dir = std::ffi::OsString::from("--user-data-dir=");
    user_data_dir.push(profile.as_os_str());
    let mut args: Vec<std::ffi::OsString> = vec![
        "--headless=new".into(),
        "--remote-debugging-pipe".into(),
        user_data_dir,
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-networking".into(),
        "--disable-features=Translate,MediaRouter,OptimizationHints".into(),
        "--mute-audio".into(),
        format!("--window-size={DEFAULT_WIDTH},{DEFAULT_HEIGHT}").into(),
        // Screencast frames are captured at the browser's own scale, not the emulated one, so
        // without this a Retina pane gets 1x frames. Each viewer's frames are still capped at
        // its own width x scale, so a 1x pane gets 1x frames.
        format!("--force-device-scale-factor={CAPTURE_SCALE}").into(),
    ];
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
pub mod unix {
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::Path;

    use tokio::net::unix::pipe;

    /// A running browser and the daemon's ends of its DevTools pipe.
    pub struct Launched {
        pub child: tokio::process::Child,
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

    pub fn spawn(
        executable: &Path,
        args: &[std::ffi::OsString],
        log: Option<&Path>,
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

        let mut command = tokio::process::Command::new(executable);
        command
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            // Its own group, so stopping it also stops its renderer processes.
            .process_group(0);
        match log.and_then(|p| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .ok()
        }) {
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
            child,
            reader,
            writer,
        })
    }

    /// Stops the browser's whole process group.
    pub fn stop_group(pid: u32) {
        if let Ok(pid) = i32::try_from(pid) {
            // SAFETY: plain signal delivery to a group this daemon created.
            unsafe {
                libc::killpg(pid, libc::SIGTERM);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_override_should_use_it_without_searching() {
        assert_eq!(
            find_browser(Some("/custom/chrome"), None),
            Some(PathBuf::from("/custom/chrome"))
        );
    }

    #[test]
    fn given_a_path_should_search_it_for_chromium_names() {
        let list = candidates(Some("/a/bin"));
        assert!(list.contains(&PathBuf::from("/a/bin/google-chrome")));
        assert!(list.contains(&PathBuf::from("/a/bin/chromium")));
    }

    #[test]
    fn given_root_should_disable_the_sandbox_and_always_use_the_pipe() {
        let profile = Path::new("/p");
        let has = |args: &[std::ffi::OsString], flag: &str| args.iter().any(|a| a == flag);
        let as_user = args(profile, false);
        assert!(has(&as_user, "--remote-debugging-pipe"));
        assert!(has(&as_user, "--user-data-dir=/p"));
        assert!(has(&as_user, "--force-device-scale-factor=2"));
        assert!(
            !as_user
                .iter()
                .any(|a| a.to_string_lossy().starts_with("--remote-debugging-port"))
        );
        assert!(!has(&as_user, "--no-sandbox"));
        assert!(has(&args(profile, true), "--no-sandbox"));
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
