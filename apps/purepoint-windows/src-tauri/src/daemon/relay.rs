//! A machine's daemon over the system `ssh.exe` (WINAPP-013, WINAPP-013a). Every daemon
//! connection to the machine is a channel of the machine's one multiplexed relay,
//! `ssh.exe -T … <ssh_host> <pu daemon proxy --mux>` ([`super::mux`], MACH-013). When the
//! machine's `pu` predates `--mux`, each connection is its own
//! `ssh.exe -T … <ssh_host> <pu daemon proxy>` process instead, whose stdio carries the same
//! NDJSON as the local pipe; see "Remote relay (Windows client)" in
//! `docs/product/windows-app.md`.
//!
//! This is the transport [`super::client::DaemonClient`] uses for every remote request and
//! stream. A connection opens only while the machine's gate ([`super::gate`]) is open: while the
//! supervisor reports the machine down, nothing but its own probe logs in (MACH-014). Every ssh
//! command passes `ConnectTimeout=10` and `TCPKeepAlive=yes` (MACH-017), so an unreachable host
//! fails within 10 s and a dead path is noticed even when ssh's own keepalive is blocked. The machine's health probe, Start daemon and the relay's exit-code reporting are
//! `daemon/machine.rs` (WIN-8.14); the argv builders here mirror `pu --machine`
//! (`crates/pu-cli/src/machine_target.rs`).

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, ReadBuf};
use tokio::process::{Child, ChildStdout, Command};

use super::client::{BoxRead, BoxWrite, Connector, DaemonError, OpenFuture};
use super::gate::{self, MachineGate};
use super::mux::{self, HandshakeFailure, MuxSlot, RelayMode, Session};
use pu_transport::mux::OpenError;

/// The shell the relay runs in, detected once by probing `uname -s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteShell {
    Unix,
    Windows,
}

/// The Unix start command (`machines.md`): `pu health` starts the daemon beside `pu`.
pub const UNIX_START_COMMAND: &str =
    r#"/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu health'"#;
/// The start command on a Windows machine.
pub const WINDOWS_START_COMMAND: &str = "pu health";
const OS_PROBE_COMMAND: &str = "uname -s";

impl RemoteShell {
    /// The remote command line `ssh.exe` passes to the machine.
    pub fn relay_command(self) -> &'static str {
        match self {
            Self::Unix => {
                r#"/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu daemon proxy'"#
            }
            Self::Windows => "pu daemon proxy",
        }
    }

    /// The remote command line of the multiplexed relay (MACH-013).
    pub fn mux_relay_command(self) -> &'static str {
        match self {
            Self::Unix => {
                r#"/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu daemon proxy --mux'"#
            }
            Self::Windows => "pu daemon proxy --mux",
        }
    }

    /// The command Start daemon runs on the machine (MACH-003: the only one that starts it).
    pub fn start_command(self) -> &'static str {
        match self {
            Self::Unix => UNIX_START_COMMAND,
            Self::Windows => WINDOWS_START_COMMAND,
        }
    }

    /// A machine is Windows when `uname -s` fails or prints nothing (cmd.exe and PowerShell
    /// have no `uname`), or names a Windows POSIX layer (an MSYS or Cygwin `uname` on the
    /// remote `PATH` still runs under cmd.exe). The CLI's `remote_os_from_probe`.
    pub fn from_probe(success: bool, stdout: &str) -> Self {
        let name = stdout.trim().to_ascii_uppercase();
        let windows_layer = ["MINGW", "MSYS", "CYGWIN"]
            .iter()
            .any(|prefix| name.starts_with(prefix));
        if !success || name.is_empty() || windows_layer {
            Self::Windows
        } else {
            Self::Unix
        }
    }
}

/// Exit status ssh itself uses when it cannot reach the host.
pub const SSH_CONNECT_FAILED: i32 = 255;
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// `ssh.exe`: `PU_SSH` when set, else Windows OpenSSH under `System32\OpenSSH`, else `PATH`.
pub fn find_ssh() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("PU_SSH").filter(|v| !v.is_empty()) {
        return which::which(explicit).ok();
    }
    let system = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("OpenSSH"));
    system
        .and_then(|dir| which::which_in("ssh", Some(dir), ".").ok())
        .or_else(|| which::which("ssh").ok())
}

/// ssh destinations have no `host:port` form, so `user@host:port` becomes the
/// `ssh://user@host:port` URI. Aliases and bare hosts pass through unchanged
/// (`ssh_destination` in `crates/pu-cli/src/machine_target.rs`).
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

/// MACH-017: a dial to an unreachable host fails within 10 s, and TCP keepalive notices a dead
/// path even when ssh's own (`ServerAlive*`) is blocked.
const CONNECT_OPTIONS: [&str; 4] = ["-o", "ConnectTimeout=10", "-o", "TCPKeepAlive=yes"];

/// Keeps a user's ControlMaster config from routing a call through (or parking it on) a
/// shared master: Win32-OpenSSH ignores it, but `PU_SSH` or `PATH` may name an ssh (Git for
/// Windows, MSYS2) that honours it.
const NO_CONTROL_MASTER: [&str; 4] = ["-o", "ControlMaster=no", "-o", "ControlPath=none"];

fn strings(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// `-T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ServerAliveInterval=15
/// -o ServerAliveCountMax=3 -o ControlMaster=no -o ControlPath=none <destination>`: the relay's
/// options.
pub fn ssh_args(host: &str) -> Vec<OsString> {
    let mut args = strings(&["-T", "-o", "BatchMode=yes"]);
    args.extend(strings(&CONNECT_OPTIONS));
    args.extend(strings(&[
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
    ]));
    args.extend(strings(&NO_CONTROL_MASTER));
    args.push(ssh_destination(host).into());
    args
}

/// `-T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no
/// -o ControlPath=none <destination> 'uname -s'`.
pub fn os_probe_args(host: &str) -> Vec<OsString> {
    let mut args = strings(&["-T", "-o", "BatchMode=yes"]);
    args.extend(strings(&CONNECT_OPTIONS));
    args.extend(strings(&NO_CONTROL_MASTER));
    args.push(ssh_destination(host).into());
    args.push(OS_PROBE_COMMAND.into());
    args
}

/// `-o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no
/// -o ControlPath=none <destination> <start command>`.
pub fn start_args(host: &str, shell: RemoteShell) -> Vec<OsString> {
    let mut args = strings(&["-o", "BatchMode=yes"]);
    args.extend(strings(&CONNECT_OPTIONS));
    args.extend(strings(&NO_CONTROL_MASTER));
    args.push(ssh_destination(host).into());
    args.push(shell.start_command().into());
    args
}

pub(crate) fn command(ssh: &PathBuf) -> Command {
    Command::from(pu_core::process::command(ssh))
}

/// Where a machine's daemon is: resolved on every connection, so registry edits apply.
#[derive(Debug, Clone)]
pub struct MachineTarget {
    pub name: String,
    pub ssh_host: String,
}

/// Resolves a machine (by id or name) to its SSH destination from `machines.json`. Only a machine
/// with trusted SSH on has one (MESH-SSH, D-H5): the relay runs every request with the remote
/// daemon's full authority. Any other machine is reached as its mesh computer, or not at all.
pub fn machine_target(machine: &str) -> Result<MachineTarget, DaemonError> {
    let path = pu_core::paths::machines_registry_path()
        .map_err(|e| DaemonError::NotRunning(format!("No machine registry: {e}")))?;
    let registry = pu_core::machines::load(&path)
        .map_err(|e| DaemonError::NotRunning(format!("Could not read {}: {e}", path.display())))?;
    registry
        .machines
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(machine) || m.name.eq_ignore_ascii_case(machine))
        .ok_or_else(|| DaemonError::NotRunning(format!("Unknown machine {machine}")))
        .and_then(|m| {
            if !m.trusted {
                return Err(DaemonError::NotRunning(format!(
                    "{} is not trusted for SSH: enrol it into the mesh, or turn on trusted SSH",
                    m.name
                )));
            }
            Ok(MachineTarget {
                name: m.name.clone(),
                ssh_host: m.ssh_host.clone(),
            })
        })
}

/// The last non-empty line ssh wrote to stderr: its reason for failing.
pub fn last_line(stderr: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
}

/// Run the `uname -s` probe against `host`.
pub async fn probe_shell(ssh: &PathBuf, host: &str) -> Result<RemoteShell, DaemonError> {
    let mut probe = command(ssh);
    probe
        .args(os_probe_args(host))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(PROBE_TIMEOUT, probe.output())
        .await
        .map_err(|_| DaemonError::NotRunning(format!("Timed out reaching {host}")))?
        .map_err(|e| DaemonError::Io(format!("Could not run ssh: {e}")))?;
    if output.status.code() == Some(SSH_CONNECT_FAILED) {
        let reason =
            last_line(&output.stderr).unwrap_or_else(|| format!("Could not reach {host} over SSH"));
        return Err(DaemonError::NotRunning(reason));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(RemoteShell::from_probe(output.status.success(), &stdout))
}

/// Opens daemon connections to one machine through `ssh.exe`.
pub struct SshRelayConnector {
    machine: String,
    /// The probed shell and the host it was probed on, shared with session attempts that
    /// outlive the call that began them.
    shell: Arc<ShellCache>,
    gate: MachineGate,
    /// The machine's multiplexed session, shared by every connector for the machine.
    mux: Arc<MuxSlot>,
}

impl SshRelayConnector {
    /// A connector behind the machine's gate in the process-wide registry.
    pub fn new(machine: impl Into<String>) -> Self {
        let machine = machine.into();
        let gate = gate::registry().gate(&machine);
        let mux = mux::registry().slot(&machine);
        Self {
            machine,
            shell: Arc::default(),
            gate,
            mux,
        }
    }

    /// A connector behind `gate`, with a session of its own (tests).
    pub fn with_gate(machine: impl Into<String>, gate: MachineGate) -> Self {
        Self {
            machine: machine.into(),
            shell: Arc::default(),
            gate,
            mux: Arc::default(),
        }
    }

    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// The machine's shell, probed once ssh reached the host and cached for that host.
    pub async fn shell(&self, ssh: &PathBuf, host: &str) -> Result<RemoteShell, DaemonError> {
        cached_shell(&self.shell, ssh, host).await
    }

    /// Forget the probed shell and end the multiplexed session (the machine was removed; a
    /// changed host is noticed on the next use).
    pub fn reset(&self) {
        *self.shell.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.mux.reset();
    }

    /// How this machine's connections travel now.
    pub fn relay_mode(&self) -> RelayMode {
        self.mux.mode()
    }

    /// The machine's multiplexed session, established if there is none. Not gated: the
    /// supervisor's probe uses it (`fresh`, so it always makes a real attempt) to find out
    /// whether the machine is back; connections go through [`Connector::open`], which is.
    ///
    /// The machine's host is resolved first, so a session to a host the registry no longer
    /// names is ended rather than used (MACH-013).
    pub async fn mux_session(&self, fresh: bool) -> Result<Session, DaemonError> {
        let target = machine_target(&self.machine)?;
        let host = target.ssh_host.clone();
        let shell = Arc::clone(&self.shell);
        self.mux
            .session(&host, fresh, move || async move {
                let (child, _) = spawn_relay_to(
                    target,
                    &shell,
                    RemoteShell::mux_relay_command,
                    Stdio::piped(),
                )
                .await?;
                Ok(child)
            })
            .await
    }

    /// The machine's connection gate.
    pub fn machine_gate(&self) -> &MachineGate {
        &self.gate
    }

    /// Start one relay process: ssh with piped stdio and stderr captured as `stderr`. Not
    /// gated: the supervisor's probe uses it to find out whether the machine is back.
    pub async fn spawn(&self, stderr: Stdio) -> Result<(Child, MachineTarget), DaemonError> {
        spawn_relay(
            &self.machine,
            &self.shell,
            RemoteShell::relay_command,
            stderr,
        )
        .await
    }
}

/// A machine's probed shell, with the host it was probed on.
type ShellCache = Mutex<Option<(String, RemoteShell)>>;

/// `host`'s shell from `cache`, probed (one `uname -s` login) the first time, and again when
/// the machine's host changed.
async fn cached_shell(
    cache: &ShellCache,
    ssh: &PathBuf,
    host: &str,
) -> Result<RemoteShell, DaemonError> {
    if let Some((probed, shell)) = &*cache.lock().unwrap_or_else(|p| p.into_inner())
        && probed == host
    {
        return Ok(*shell);
    }
    let shell = probe_shell(ssh, host).await?;
    *cache.lock().unwrap_or_else(|p| p.into_inner()) = Some((host.to_owned(), shell));
    Ok(shell)
}

/// Start `ssh.exe` to `machine` running the remote command `remote_command` picks for its
/// shell, with stdin and stdout piped and stderr as given.
async fn spawn_relay(
    machine: &str,
    shell_cache: &ShellCache,
    remote_command: fn(RemoteShell) -> &'static str,
    stderr: Stdio,
) -> Result<(Child, MachineTarget), DaemonError> {
    spawn_relay_to(
        machine_target(machine)?,
        shell_cache,
        remote_command,
        stderr,
    )
    .await
}

/// [`spawn_relay`] to an already resolved `target`.
async fn spawn_relay_to(
    target: MachineTarget,
    shell_cache: &ShellCache,
    remote_command: fn(RemoteShell) -> &'static str,
    stderr: Stdio,
) -> Result<(Child, MachineTarget), DaemonError> {
    let ssh = find_ssh().ok_or_else(|| {
        DaemonError::NotRunning("Could not find ssh.exe; install the OpenSSH client".into())
    })?;
    let shell = cached_shell(shell_cache, &ssh, &target.ssh_host).await?;
    let mut relay = command(&ssh);
    relay
        .args(ssh_args(&target.ssh_host))
        .arg(remote_command(shell))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .kill_on_drop(true);
    let child = relay
        .spawn()
        .map_err(|e| DaemonError::Io(format!("Could not run ssh: {e}")))?;
    Ok((child, target))
}

impl Connector for SshRelayConnector {
    fn open(&self) -> OpenFuture<'_> {
        Box::pin(async move {
            // MACH-014: while the supervisor reports the machine down, only its probe logs in.
            if !self.gate.is_open() {
                return Err(self.gate.closed_error());
            }
            // MACH-013: a channel of the machine's one session. A session that died between
            // being handed out and opening the channel is replaced once.
            for attempt in 0..2 {
                match self.mux_session(false).await? {
                    Session::Ready(client) => match client.open().await {
                        Ok((read, write)) => {
                            return Ok((Box::new(read) as BoxRead, Box::new(write) as BoxWrite));
                        }
                        Err(OpenError::SessionClosed(_)) if attempt == 0 => continue,
                        Err(error) => return Err(open_error(error)),
                    },
                    Session::Failed(failure) => return Err(handshake_error(&failure)),
                    Session::Unsupported => break,
                }
            }
            // The machine's `pu` predates `--mux`: one relay process per connection.
            let (mut child, _) = self.spawn(Stdio::null()).await?;
            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                return Err(DaemonError::Io("ssh has no stdio".into()));
            };
            let read = RelayRead {
                stdout,
                child: Some(child),
                exit: None,
            };
            Ok((Box::new(read) as BoxRead, Box::new(stdin) as BoxWrite))
        })
    }

    fn describe(&self) -> String {
        format!("machine {}", self.machine)
    }

    fn gate(&self) -> Option<MachineGate> {
        Some(self.gate.clone())
    }
}

/// A channel the relay would not open, as a daemon error: no daemon there reads like the
/// local pipe with nothing listening.
pub fn open_error(error: OpenError) -> DaemonError {
    match error {
        OpenError::NoDaemon(message) => DaemonError::NotRunning(message),
        OpenError::TooManyChannels(message) => DaemonError::Busy(message),
        OpenError::Refused(message) => DaemonError::Io(message),
        OpenError::SessionClosed(reason) => {
            DaemonError::NotRunning(format!("The SSH session to the machine ended ({reason})"))
        }
    }
}

/// A session that could not be established, as a daemon error naming ssh's reason.
pub fn handshake_error(failure: &HandshakeFailure) -> DaemonError {
    if failure.timed_out {
        return DaemonError::NotRunning(format!(
            "No reply from the machine within {} s",
            mux::HANDSHAKE_TIMEOUT.as_secs()
        ));
    }
    let reason = last_line(failure.stderr.as_bytes()).unwrap_or_else(|| match failure.code {
        Some(code) => format!("ssh exited with status {code}"),
        None => "ssh exited".into(),
    });
    DaemonError::NotRunning(reason)
}

/// How long a relay whose stdout closed gets to report its exit status.
const RELAY_EXIT_WAIT: Duration = Duration::from_secs(2);

/// What the end of a relay's stdout means, from ssh's exit status. The daemon closing the
/// stream ends `pu daemon proxy` cleanly, so it reads as end of file (an attach's agent exited);
/// ssh itself failing (exit 255: the link dropped) is an error, so the stream is retried rather
/// than taken for the daemon's own close (MACH-015).
pub fn relay_eof_error(code: Option<i32>) -> Option<io::Error> {
    (code == Some(SSH_CONNECT_FAILED)).then(|| {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "the SSH connection to the machine dropped",
        )
    })
}

type ExitFuture = Pin<Box<dyn Future<Output = Option<i32>> + Send>>;

/// The relay's stdout. Owns the `ssh.exe` process, which ends when the connection drops; at
/// end of file it waits (briefly) for ssh's exit status ([`relay_eof_error`]).
struct RelayRead {
    stdout: ChildStdout,
    child: Option<Child>,
    exit: Option<ExitFuture>,
}

impl AsyncRead for RelayRead {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            if let Some(exit) = self.exit.as_mut() {
                let code = std::task::ready!(exit.as_mut().poll(cx));
                self.exit = None;
                return Poll::Ready(relay_eof_error(code).map_or(Ok(()), Err));
            }
            let before = buf.filled().len();
            std::task::ready!(Pin::new(&mut self.stdout).poll_read(cx, buf))?;
            if buf.filled().len() > before || buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            let Some(mut child) = self.child.take() else {
                return Poll::Ready(Ok(()));
            };
            self.exit = Some(Box::pin(async move {
                match tokio::time::timeout(RELAY_EXIT_WAIT, child.wait()).await {
                    Ok(Ok(status)) => status.code(),
                    _ => None,
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(args: Vec<OsString>) -> Vec<String> {
        args.into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    #[test]
    fn given_each_shell_should_run_pu_daemon_proxy() {
        assert_eq!(RemoteShell::Windows.relay_command(), "pu daemon proxy");
        assert!(
            RemoteShell::Unix
                .relay_command()
                .ends_with("exec pu daemon proxy'")
        );
        assert_eq!(
            text(ssh_args("me@box")),
            [
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "TCPKeepAlive=yes",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "me@box"
            ]
        );
    }

    #[test]
    fn given_host_with_port_should_use_the_ssh_uri_form() {
        // MachinesTests.givenHostWithPortShouldUseTheSSHURIForm
        assert_eq!(
            ssh_destination("jane@studio:2222"),
            "ssh://jane@studio:2222"
        );
        assert_eq!(ssh_destination("studio:22"), "ssh://studio:22");
        assert_eq!(ssh_destination("studio"), "studio");
        assert_eq!(ssh_destination("jane@studio"), "jane@studio");
        assert_eq!(
            ssh_destination("ssh://jane@studio:2222"),
            "ssh://jane@studio:2222"
        );
        assert_eq!(ssh_destination("studio:"), "studio:");
        assert_eq!(ssh_destination(":22"), ":22");
        assert_eq!(ssh_destination("studio:ssh"), "studio:ssh");
        assert_eq!(ssh_destination("fe80::1:22"), "fe80::1:22");
        // Every command uses the destination.
        let host = "jane@studio:2222";
        assert_eq!(
            text(ssh_args(host)).last().unwrap(),
            "ssh://jane@studio:2222"
        );
        let probe = text(os_probe_args(host));
        assert_eq!(probe[probe.len() - 2], "ssh://jane@studio:2222");
        let start = text(start_args(host, RemoteShell::Unix));
        assert_eq!(start[start.len() - 2], "ssh://jane@studio:2222");
    }

    #[test]
    fn given_start_daemon_should_put_installed_locations_on_path() {
        // MachinesTests.givenStartDaemonShouldPutInstalledLocationsOnPath
        assert_eq!(
            text(start_args("studio", RemoteShell::Unix)),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "TCPKeepAlive=yes",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "studio",
                r#"/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu health'"#,
            ]
        );
        assert_eq!(
            text(start_args("studio", RemoteShell::Windows))
                .last()
                .unwrap(),
            "pu health"
        );
        assert_eq!(
            text(os_probe_args("studio")),
            [
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "TCPKeepAlive=yes",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "studio",
                "uname -s"
            ]
        );
    }

    #[test]
    fn given_uname_output_should_tell_unix_from_windows() {
        assert_eq!(RemoteShell::from_probe(true, "Linux\n"), RemoteShell::Unix);
        assert_eq!(RemoteShell::from_probe(true, "Darwin"), RemoteShell::Unix);
        assert_eq!(RemoteShell::from_probe(false, ""), RemoteShell::Windows);
        assert_eq!(RemoteShell::from_probe(true, "  "), RemoteShell::Windows);
        assert_eq!(
            RemoteShell::from_probe(true, "MINGW64_NT-10.0"),
            RemoteShell::Windows
        );
        assert_eq!(
            RemoteShell::from_probe(true, "CYGWIN_NT"),
            RemoteShell::Windows
        );
    }

    #[test]
    fn given_every_ssh_command_should_bound_the_dial_and_keep_tcp_alive() {
        // MACH-017
        for args in [
            text(ssh_args("studio")),
            text(os_probe_args("studio")),
            text(start_args("studio", RemoteShell::Unix)),
            text(start_args("studio", RemoteShell::Windows)),
        ] {
            let joined = args.join(" ");
            assert!(joined.contains("-o ConnectTimeout=10"), "{joined}");
            assert!(joined.contains("-o TCPKeepAlive=yes"), "{joined}");
        }
    }

    #[test]
    fn given_relay_end_should_tell_a_dropped_link_from_a_closed_stream() {
        let dropped = relay_eof_error(Some(255)).unwrap();
        assert_eq!(dropped.kind(), io::ErrorKind::ConnectionAborted);
        assert!(relay_eof_error(Some(0)).is_none());
        assert!(relay_eof_error(Some(1)).is_none());
        assert!(relay_eof_error(None).is_none());
    }

    #[tokio::test]
    async fn given_closed_gate_should_refuse_to_open_without_running_ssh() {
        let gate = MachineGate::new("m1");
        let connector = SshRelayConnector::with_gate("m1", gate.clone());
        assert!(connector.gate().is_some());
        let Err(error) = connector.open().await else {
            panic!("a closed gate opens nothing");
        };
        assert_eq!(error, gate.closed_error());
    }

    #[test]
    fn given_each_shell_should_run_the_multiplexed_relay() {
        assert_eq!(
            RemoteShell::Unix.mux_relay_command(),
            r#"/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu daemon proxy --mux'"#
        );
        assert_eq!(
            RemoteShell::Windows.mux_relay_command(),
            "pu daemon proxy --mux"
        );
    }

    #[test]
    fn given_refused_channels_should_map_to_daemon_errors() {
        assert!(matches!(
            open_error(OpenError::NoDaemon("no daemon".into())),
            DaemonError::NotRunning(_)
        ));
        assert!(matches!(
            open_error(OpenError::TooManyChannels("full".into())),
            DaemonError::Busy(_)
        ));
        assert!(matches!(
            open_error(OpenError::Refused("odd".into())),
            DaemonError::Io(_)
        ));
        assert!(matches!(
            open_error(OpenError::SessionClosed(
                pu_transport::mux::CloseReason::PingTimeout
            )),
            DaemonError::NotRunning(_)
        ));
    }

    #[test]
    fn given_failed_handshake_should_name_ssh_reason() {
        // given
        let refused = HandshakeFailure {
            code: Some(255),
            stderr: "debug\nkex_exchange_identification: Connection closed by remote host\n".into(),
            timed_out: false,
        };
        let silent = HandshakeFailure {
            code: Some(255),
            stderr: String::new(),
            timed_out: false,
        };
        let slow = HandshakeFailure {
            code: None,
            stderr: String::new(),
            timed_out: true,
        };

        // when / then
        assert_eq!(
            handshake_error(&refused),
            DaemonError::NotRunning(
                "kex_exchange_identification: Connection closed by remote host".into()
            )
        );
        assert_eq!(
            handshake_error(&silent),
            DaemonError::NotRunning("ssh exited with status 255".into())
        );
        assert!(matches!(handshake_error(&slow), DaemonError::NotRunning(m) if m.contains("20 s")));
    }

    #[test]
    fn given_ssh_stderr_should_keep_its_last_line() {
        assert_eq!(
            last_line(b"warning: x\r\nssh: Could not resolve hostname box\r\n\r\n").as_deref(),
            Some("ssh: Could not resolve hostname box")
        );
        assert_eq!(last_line(b"  \n"), None);
    }
}
