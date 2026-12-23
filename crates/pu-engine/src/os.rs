//! Host facts the daemon needs that differ between macOS and Linux servers.
//!
//! On Linux these read `/proc` and the passwd database directly: minimal server
//! and container images often lack `lsof`, ship a `ps` without BSD flags, and
//! run the daemon under systemd with `SHELL` unset.

use std::collections::HashMap;
use std::path::PathBuf;

/// Niceness of agents and the commands they run: `nice`'s own default step,
/// so a build they start gives way to the person's apps and to the daemon.
#[cfg(unix)]
const AGENT_NICE: libc::c_int = 10;

/// Make this process, and all it starts, give way to the rest of the
/// machine. For a child between fork and exec. Best effort: a process that
/// already gives way more keeps its own priority.
///
/// # Safety
/// Calls only async-signal-safe functions, so it is sound after fork.
#[cfg(unix)]
pub(crate) unsafe fn lower_priority() {
    // SAFETY: plain system calls on constant arguments.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS as _, 0, AGENT_NICE);
        // Linux may give each session its own scheduling group, within which
        // niceness means nothing to other sessions: the group has its own.
        #[cfg(target_os = "linux")]
        {
            let fd = libc::open(c"/proc/self/autogroup".as_ptr(), libc::O_WRONLY);
            if fd >= 0 {
                libc::write(fd, b"10".as_ptr().cast(), 2);
                libc::close(fd);
            }
        }
    }
}

/// The user's login shell: `$SHELL`, then the passwd entry, then `/bin/sh`.
/// Never a shell that might not be installed (e.g. zsh on a Linux server).
#[cfg(unix)]
pub fn login_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(passwd_shell)
        .unwrap_or_else(|| "/bin/sh".into())
}

#[cfg(unix)]
fn passwd_shell() -> Option<String> {
    let user = nix::unistd::User::from_uid(nix::unistd::getuid()).ok()??;
    let shell = user.shell.to_string_lossy().into_owned();
    (!shell.is_empty() && user.shell.exists()).then_some(shell)
}

/// The user's shell on Windows: `pwsh.exe`, then `powershell.exe`, then
/// `%COMSPEC%`. `SHELL` is ignored: Git Bash exports a POSIX path there.
#[cfg(windows)]
pub fn login_shell() -> String {
    windows_shell(|name| which::which(name).ok(), std::env::var_os("COMSPEC"))
}

#[cfg(windows)]
fn windows_shell(
    find: impl Fn(&str) -> Option<PathBuf>,
    comspec: Option<std::ffi::OsString>,
) -> String {
    ["pwsh.exe", "powershell.exe"]
        .into_iter()
        .find_map(&find)
        .map(PathBuf::into_os_string)
        .or_else(|| comspec.filter(|c| !c.is_empty()))
        .map(|shell| shell.to_string_lossy().into_owned())
        .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into())
}

/// Arguments that make `shell` run `script` and exit: `-c` for a POSIX shell.
#[cfg(unix)]
pub fn shell_command_args(_shell: &str, script: &str) -> Vec<String> {
    vec!["-c".into(), script.into()]
}

/// Arguments for an interactive session of `shell`: a login shell (`-l`).
#[cfg(unix)]
pub fn interactive_shell_args(_shell: &str) -> Vec<String> {
    vec!["-l".into()]
}

/// The command-line dialect of a Windows shell, from its file name.
#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
enum ShellKind {
    PowerShell,
    Cmd,
    /// Anything else (Git Bash's `bash.exe`, `sh.exe`, ...): POSIX flags.
    Posix,
}

#[cfg(windows)]
fn shell_kind(shell: &str) -> ShellKind {
    let stem = std::path::Path::new(shell)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match stem.as_str() {
        "pwsh" | "powershell" => ShellKind::PowerShell,
        "cmd" => ShellKind::Cmd,
        _ => ShellKind::Posix,
    }
}

/// Arguments that make `shell` run `script` and exit: `-NoLogo -Command` for
/// pwsh and Windows PowerShell, `/d /s /c` for cmd.exe (which takes no `-c`),
/// `-c` for a POSIX shell.
#[cfg(windows)]
pub fn shell_command_args(shell: &str, script: &str) -> Vec<String> {
    let flags: &[&str] = match shell_kind(shell) {
        ShellKind::PowerShell => &["-NoLogo", "-Command"],
        ShellKind::Cmd => &["/d", "/s", "/c"],
        ShellKind::Posix => &["-c"],
    };
    flags
        .iter()
        .map(|f| f.to_string())
        .chain([script.to_owned()])
        .collect()
}

/// Arguments for an interactive session of `shell`. Windows has no login
/// shell (WINAPP-007): pwsh and PowerShell get `-NoLogo`, cmd.exe nothing, and
/// a POSIX shell `-l`.
#[cfg(windows)]
pub fn interactive_shell_args(shell: &str) -> Vec<String> {
    match shell_kind(shell) {
        ShellKind::PowerShell => vec!["-NoLogo".into()],
        ShellKind::Cmd => vec![],
        ShellKind::Posix => vec!["-l".into()],
    }
}

/// Account name for `uid` from the passwd database.
#[cfg(unix)]
pub fn user_name(uid: u32) -> Option<String> {
    let user = nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(uid)).ok()??;
    (!user.name.is_empty()).then_some(user.name)
}

/// The current account name on Windows (there are no numeric uids):
/// `USERNAME`, else `GetUserNameW`.
#[cfg(windows)]
pub fn user_name(_uid: u32) -> Option<String> {
    std::env::var("USERNAME")
        .ok()
        .filter(|n| !n.is_empty())
        .or_else(get_user_name)
}

#[cfg(windows)]
fn get_user_name() -> Option<String> {
    use std::os::windows::ffi::OsStringExt;
    // UNLEN + 1.
    let mut buf = [0u16; 257];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` u16s; on success `len` counts the written NUL.
    let ok = unsafe {
        windows_sys::Win32::System::WindowsProgramming::GetUserNameW(buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 || len == 0 {
        return None;
    }
    let name = std::ffi::OsString::from_wide(&buf[..len as usize - 1]);
    name.into_string().ok().filter(|n| !n.is_empty())
}

/// Parse `/proc/<pid>/stat` into `(pid, ppid)`. The command name (field 2) is
/// parenthesised and may itself contain spaces or `)`, so fields are read after
/// the last `)`: state, then ppid.
pub fn parse_proc_stat(stat: &str) -> Option<(i32, i32)> {
    let pid = stat.split_whitespace().next()?.parse().ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse().ok()?;
    Some((pid, ppid))
}

/// Parent→children map of every process, from `/proc/*/stat`.
#[cfg(target_os = "linux")]
pub fn proc_process_tree() -> Option<HashMap<i32, Vec<i32>>> {
    // An empty, unmounted /proc would look like a system with no processes.
    if !std::path::Path::new("/proc/self/stat").is_file() {
        return None;
    }
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // Processes exit between readdir and read; skip them.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some((pid, ppid)) = parse_proc_stat(&stat)
            && pid > 0
        {
            children.entry(ppid).or_default().push(pid);
        }
    }
    Some(children)
}

/// Parent→children map of every process, from one Toolhelp32 snapshot.
#[cfg(windows)]
pub fn proc_process_tree() -> Option<HashMap<i32, Vec<i32>>> {
    crate::win_proc::process_tree()
}

/// Parent→children map of every process this user may inspect, from libproc
/// (`proc_listallpids` and `PROC_PIDTBSDINFO`), without forking `ps`.
#[cfg(target_os = "macos")]
pub fn proc_process_tree() -> Option<HashMap<i32, Vec<i32>>> {
    use std::mem::size_of;
    // A NULL buffer asks for the current count. Leave room for processes
    // started since, and grow until the list fits: a full buffer may have
    // been cut short, which would hide descendants.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return None;
    }
    let mut capacity = count as usize + 64;
    let pids = loop {
        let mut pids: Vec<libc::pid_t> = vec![0; capacity];
        let bytes = libc::c_int::try_from(pids.len() * size_of::<libc::pid_t>()).ok()?;
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if listed <= 0 {
            return None;
        }
        if (listed as usize) < capacity {
            pids.truncate(listed as usize);
            break pids;
        }
        capacity *= 2;
    };
    let info_size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for pid in pids.into_iter().filter(|&pid| pid > 0) {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                info_size,
            )
        };
        // Processes exit between listing and reading, and other users'
        // processes may be unreadable: skip both, as `ps` would not help.
        if read == info_size {
            children.entry(info.pbi_ppid as i32).or_default().push(pid);
        }
    }
    Some(children)
}

/// Whether `pid` is a zombie: it has exited and only waits for its parent
/// to collect its status. A zombie still answers `kill(pid, 0)` and still
/// appears in [`proc_process_tree`] on Linux, but runs nothing.
#[cfg(target_os = "linux")]
pub fn is_zombie(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            let rest = &stat[stat.rfind(')')? + 1..];
            rest.split_whitespace()
                .next()
                .map(|state| matches!(state, "Z" | "X"))
        })
        .unwrap_or(false)
}

/// macOS answers `proc_pidinfo` for a zombie with ESRCH (so
/// [`proc_process_tree`] already leaves zombies out) while `kill(pid, 0)`
/// still finds it.
#[cfg(target_os = "macos")]
pub fn is_zombie(pid: i32) -> bool {
    use std::mem::size_of;
    let info_size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            info_size,
        )
    };
    if read == info_size {
        return false;
    }
    let unreadable = std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    unreadable && unsafe { libc::kill(pid, 0) } == 0
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn is_zombie(_pid: i32) -> bool {
    false
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn proc_process_tree() -> Option<HashMap<i32, Vec<i32>>> {
    None
}

/// `/proc/<pid>/cmdline` with NUL separators as spaces, like `ps -o command=`.
pub fn cmdline_to_command(cmdline: &[u8]) -> String {
    String::from_utf8_lossy(cmdline)
        .trim_end_matches('\0')
        .replace('\0', " ")
}

/// Full command line of `pid`, or None if it is gone or unreadable.
#[cfg(windows)]
pub fn process_command(pid: u32) -> Option<String> {
    crate::win_proc::process_command(pid)
}

/// Full command line of `pid`, or None if it is gone or unreadable.
#[cfg(unix)]
pub fn process_command(pid: u32) -> Option<String> {
    // Containers may not mount /proc; `ps` (if any) still works there.
    if cfg!(target_os = "linux")
        && let Ok(bytes) = std::fs::read(format!("/proc/{pid}/cmdline"))
    {
        return Some(cmdline_to_command(&bytes));
    }
    let out = std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Paths of files the given processes hold open, from `/proc/<pid>/fd`.
/// Unreadable processes (gone, or another user's) contribute nothing.
#[cfg(target_os = "linux")]
pub fn proc_open_files(pids: &[i32], limit: usize) -> Option<Vec<PathBuf>> {
    // Without /proc (some containers) let the caller fall back to `lsof`,
    // rather than report that nothing is open.
    if !std::path::Path::new("/proc/self/fd").is_dir() {
        return None;
    }
    let mut paths = Vec::new();
    for pid in pids {
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path())
                && target.is_absolute()
            {
                paths.push(target);
                if paths.len() >= limit {
                    return Some(paths);
                }
            }
        }
    }
    Some(paths)
}

/// None outside Linux. On Windows there is no cheap open-file query, so Codex
/// discovery uses rollout creation times instead (`read_source`).
#[cfg(not(target_os = "linux"))]
pub fn proc_open_files(_pids: &[i32], _limit: usize) -> Option<Vec<PathBuf>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn given_an_exited_child_not_yet_collected_should_report_a_zombie() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        assert!(!is_zombie(pid), "a running child is not a zombie");
        child.kill().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !is_zombie(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the killed child never became a zombie"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.wait().unwrap();
        assert!(!is_zombie(pid), "a collected child is gone");
    }

    /// PERF-AG-6: the process tree comes from the kernel, without forking `ps`.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn given_this_process_should_list_it_under_its_parent() {
        let tree = proc_process_tree().expect("a process table");
        let pid = std::process::id() as i32;
        #[cfg(unix)]
        let parent = unsafe { libc::getppid() };
        #[cfg(windows)]
        let parent = *tree
            .iter()
            .find(|(_, kids)| kids.contains(&pid))
            .expect("this process has a parent")
            .0;
        assert!(tree.get(&parent).is_some_and(|kids| kids.contains(&pid)));
    }

    #[test]
    fn given_comm_with_spaces_and_parens_should_parse_ppid() {
        assert_eq!(
            parse_proc_stat("4242 (my (odd) cmd) S 17 4242 4242 0 -1"),
            Some((4242, 17))
        );
        assert_eq!(parse_proc_stat("1 (systemd) S 0 1 1"), Some((1, 0)));
        assert_eq!(parse_proc_stat("garbage"), None);
        assert_eq!(parse_proc_stat(""), None);
    }

    #[test]
    fn given_nul_separated_cmdline_should_join_with_spaces() {
        assert_eq!(
            cmdline_to_command(b"codex\0resume\0abc-123\0"),
            "codex resume abc-123"
        );
        assert_eq!(cmdline_to_command(b""), "");
    }

    #[cfg(unix)]
    #[test]
    fn given_login_shell_should_be_nonempty_absolute_path() {
        let shell = login_shell();
        assert!(shell.starts_with('/'), "{shell}");
    }

    #[cfg(windows)]
    #[test]
    fn given_windows_shells_should_prefer_pwsh_then_powershell_then_comspec() {
        let found = |names: &'static [&'static str]| {
            move |name: &str| {
                names
                    .contains(&name)
                    .then(|| PathBuf::from(format!(r"C:\bin\{name}")))
            }
        };
        let comspec = || Some(std::ffi::OsString::from(r"C:\WINDOWS\system32\cmd.exe"));
        assert_eq!(
            windows_shell(found(&["powershell.exe", "pwsh.exe"]), comspec()),
            r"C:\bin\pwsh.exe"
        );
        assert_eq!(
            windows_shell(found(&["powershell.exe"]), comspec()),
            r"C:\bin\powershell.exe"
        );
        assert_eq!(
            windows_shell(found(&[]), comspec()),
            r"C:\WINDOWS\system32\cmd.exe"
        );
        assert_eq!(
            windows_shell(found(&[]), None),
            r"C:\Windows\System32\cmd.exe"
        );
        assert!(std::path::Path::new(&login_shell()).is_absolute());
    }

    #[cfg(unix)]
    #[test]
    fn given_posix_shell_should_run_scripts_with_c_and_sessions_as_login() {
        assert_eq!(shell_command_args("/bin/zsh", "a | b"), ["-c", "a | b"]);
        assert_eq!(interactive_shell_args("/bin/zsh"), ["-l"]);
    }

    #[cfg(windows)]
    #[test]
    fn given_windows_shells_should_get_their_own_script_and_session_flags() {
        for shell in [
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.EXE",
        ] {
            assert_eq!(
                shell_command_args(shell, "a | b"),
                ["-NoLogo", "-Command", "a | b"]
            );
            assert_eq!(interactive_shell_args(shell), ["-NoLogo"]);
        }
        let cmd = r"C:\WINDOWS\system32\cmd.exe";
        assert_eq!(
            shell_command_args(cmd, "a | b"),
            ["/d", "/s", "/c", "a | b"]
        );
        assert!(interactive_shell_args(cmd).is_empty());
        let bash = r"C:\Program Files\Git\bin\bash.exe";
        assert_eq!(shell_command_args(bash, "a | b"), ["-c", "a | b"]);
        assert_eq!(interactive_shell_args(bash), ["-l"]);
    }

    #[cfg(windows)]
    #[test]
    fn given_current_user_should_resolve_windows_account_name() {
        let name = get_user_name().expect("GetUserNameW");
        assert!(!name.is_empty());
        assert!(user_name(0).is_some_and(|n| !n.is_empty()));
    }

    #[cfg(unix)]
    #[test]
    fn given_current_uid_should_resolve_user_name() {
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        assert!(user_name(uid).is_some_and(|n| !n.is_empty()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn given_spawned_child_should_appear_in_proc_tree() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let tree = proc_process_tree().unwrap();
        let ours = std::process::id() as i32;
        let found = tree
            .get(&ours)
            .is_some_and(|kids| kids.contains(&(child.id() as i32)));
        child.kill().ok();
        child.wait().ok();
        assert!(found, "child missing from /proc tree");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn given_open_file_should_appear_in_proc_fds() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("rollout-1.jsonl");
        let _file = std::fs::File::create(&path).unwrap();
        let canonical = pu_core::canon::canonicalize(&path).unwrap();
        let open = proc_open_files(&[std::process::id() as i32], 100_000).unwrap();
        assert!(open.contains(&canonical), "{open:?}");
    }
}
