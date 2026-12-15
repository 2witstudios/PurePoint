//! How PurePoint runs `ssh`: the binary, the destination form, the options
//! every command carries, and the remote command lines. Shared by the CLI
//! (`--machine`, `pu machine`, `pu mesh join --ssh`) and the engine (the
//! mesh's SSH route, MESH-SSH).
//!
//! `PU_SSH` overrides the ssh binary (default `/usr/bin/ssh`; on Windows the
//! `ssh` found on `PATH`, normally `System32\OpenSSH\ssh.exe`), e.g. for tests.

use std::ffi::OsString;

pub const SSH_ENV: &str = "PU_SSH";
#[cfg(unix)]
const DEFAULT_SSH: &str = "/usr/bin/ssh";

pub fn ssh_program() -> OsString {
    std::env::var_os(SSH_ENV)
        .filter(|p| !p.is_empty())
        .unwrap_or_else(default_ssh)
}

#[cfg(unix)]
fn default_ssh() -> OsString {
    DEFAULT_SSH.into()
}

/// The `ssh` on `PATH` (Win32-OpenSSH ships in `System32\OpenSSH`, which is
/// on the default `PATH`), else that install location itself.
#[cfg(windows)]
fn default_ssh() -> OsString {
    which::which("ssh").map(Into::into).unwrap_or_else(|_| {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        std::path::PathBuf::from(root)
            .join("System32")
            .join("OpenSSH")
            .join("ssh.exe")
            .into()
    })
}

/// ssh destinations have no `host:port` form; `user@host:port` needs the
/// `ssh://` URI form. Aliases and bare hosts pass through unchanged.
pub fn ssh_destination(host: &str) -> String {
    if host.starts_with("ssh://") {
        return host.to_string();
    }
    match host.rsplit_once(':') {
        Some((head, port))
            if !head.is_empty()
                && !head.contains(':')
                && !port.is_empty()
                && port.chars().all(|c| c.is_ascii_digit()) =>
        {
            format!("ssh://{host}")
        }
        _ => host.to_string(),
    }
}

/// Keeps a user's ControlMaster config from routing a command through (or
/// parking it on) a shared master connection.
pub const NO_CONTROL_MASTER: [&str; 4] = ["-o", "ControlMaster=no", "-o", "ControlPath=none"];

/// On every ssh command (MACH-017): a dial to an unreachable host fails within
/// 10 s, and the kernel notices a dead path even when ssh's own keepalive is
/// blocked.
pub const CONNECT_OPTIONS: [&str; 4] = ["-o", "ConnectTimeout=10", "-o", "TCPKeepAlive=yes"];

/// On every long-lived ssh command: ssh gives up after 45 s of silence.
pub const SERVER_ALIVE: [&str; 4] = [
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
];

/// What a machine's sshd runs commands under, from the `uname -s` probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOs {
    Unix,
    Windows,
}

/// The `uname -s` probe, run once per connection to pick the remote command.
pub const OS_PROBE_COMMAND: &str = "uname -s";

/// A machine is Windows when `uname -s` fails or prints nothing (cmd.exe and
/// PowerShell have no `uname`), or names a Windows POSIX layer (an MSYS or
/// Cygwin `uname` on the remote `PATH` still runs under cmd.exe).
pub fn remote_os_from_probe(success: bool, stdout: &str) -> RemoteOs {
    let name = stdout.trim().to_ascii_uppercase();
    let windows_layer = ["MINGW", "MSYS", "CYGWIN"]
        .iter()
        .any(|prefix| name.starts_with(prefix));
    if !success || name.is_empty() || windows_layer {
        RemoteOs::Windows
    } else {
        RemoteOs::Unix
    }
}

/// `pu <args>` as the remote command line for `os`. On Unix the install
/// locations go on `PATH` first (non-interactive SSH has a minimal one), run
/// through `/bin/sh` so it also works when the login shell is fish or csh;
/// sshd on Windows builds the session from the user's registry `PATH`, which
/// includes `%USERPROFILE%\.pu\bin`. `args` are fixed words, never user text.
pub fn remote_pu(os: RemoteOs, args: &str) -> String {
    match os {
        RemoteOs::Unix => format!(
            r#"/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu {args}'"#
        ),
        RemoteOs::Windows => format!("pu {args}"),
    }
}

/// `ssh -T -o BatchMode=yes` plus the connect and no-ControlMaster options,
/// running `command` on `host`: a command that must never prompt.
pub fn batch_args(host: &str, command: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-T".into(), "-o".into(), "BatchMode=yes".into()];
    args.extend(CONNECT_OPTIONS.map(OsString::from));
    args.extend(NO_CONTROL_MASTER.map(OsString::from));
    args.extend([ssh_destination(host).into(), command.into()]);
    args
}

/// [`batch_args`] for a long-lived stream (a relay): ssh's keepalive too.
pub fn stream_args(host: &str, command: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-T".into(), "-o".into(), "BatchMode=yes".into()];
    args.extend(CONNECT_OPTIONS.map(OsString::from));
    args.extend(SERVER_ALIVE.map(OsString::from));
    args.extend(NO_CONTROL_MASTER.map(OsString::from));
    args.extend([ssh_destination(host).into(), command.into()]);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_port_should_use_the_uri_form() {
        assert_eq!(
            ssh_destination("jane@studio:2222"),
            "ssh://jane@studio:2222"
        );
        assert_eq!(ssh_destination("studio"), "studio");
        assert_eq!(ssh_destination("fe80::1:22"), "fe80::1:22");
        assert_eq!(ssh_destination("studio:ssh"), "studio:ssh");
    }

    #[test]
    fn given_a_probe_should_tell_windows_from_unix() {
        assert_eq!(remote_os_from_probe(true, "Darwin\n"), RemoteOs::Unix);
        assert_eq!(remote_os_from_probe(false, ""), RemoteOs::Windows);
        assert_eq!(remote_os_from_probe(true, "MINGW64_NT"), RemoteOs::Windows);
    }

    #[test]
    fn given_an_os_should_wrap_the_remote_pu_for_its_shell() {
        assert_eq!(remote_pu(RemoteOs::Windows, "mesh relay"), "pu mesh relay");
        let unix = remote_pu(RemoteOs::Unix, "mesh relay");
        assert!(unix.starts_with("/bin/sh -c '"), "{unix}");
        assert!(unix.ends_with("exec pu mesh relay'"), "{unix}");
    }
}
