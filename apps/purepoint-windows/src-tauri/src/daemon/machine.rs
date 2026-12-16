//! Port of `Services/MachineConnection.swift` and the registry half of `Models/Machine.swift`
//! (WIN-8.14): machines reachable over SSH, through the `ssh.exe` exec relay ([`super::relay`]).
//!
//! The Mac keeps one `ssh -L` forward per machine and probes the daemon through it. Windows has
//! no forward (WINAPP-013). A probe is one `health` on a channel of the machine's multiplexed
//! session ([`super::mux`], MACH-013), which it establishes when there is none; for a machine
//! whose `pu` lacks `--mux` it is one relay process. Either way the relay's exit status tells the
//! states apart (REQ-WINAPP-054), or, on a session, the channel's refusal: a reply is a running (or
//! incompatible) daemon, exit 69 is no daemon (stopped), 127 or 9009 is no `pu` on the machine,
//! and 255 is ssh itself failing (offline). The front end's `MachineConnection`
//! (`ui/src/services/machines.ts`) runs the supervision loop and the probe tracker on top.
//!
//! - Registry: `%USERPROFILE%\.pu\machines.json`, read and written with pu-core's schema under
//!   its `machines.json.lock` (REQ-WINAPP-056), shared with `pu machine`.
//! - One [`DaemonClient`] per machine ([`MachineClients`]): its connector caches the `uname -s`
//!   probe, and every remote request, subscription and fs stream uses it.
//! - Start daemon runs the machine's start command with a 60 s limit; nothing else ever starts
//!   a remote daemon (MACH-003).
//! - An offline verdict carries its [`SshFailureCause`] and that cause's summary (MACH-018),
//!   classified from ssh's exit status and stderr, for the machine row and its connection log.
//! - The supervisor reports its verdict with `machine_set_reachable`, which opens or closes the
//!   machine's gate ([`super::gate`], MACH-014); a probe that reaches the daemon confirms it.
//!
//! Tauri surface (front end: `ui/src/services/machines.ts`): `machines_load`, `machines_add`,
//! `machines_remove`, `machines_ssh_config`, `machine_request`, `machine_probe`,
//! `machine_set_reachable`, `machine_start_daemon` and `machine_test_connection`, and the
//! `machine-suspect` event (a remote stream failed: probe now).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::machines::{self, Machine};
use pu_core::protocol::{PROTOCOL_VERSION, Request, Response};
use pu_core::ssh_failure::SshFailureCause;
use serde::Serialize;
use tauri::State;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::client::Connector;
use super::client::{DaemonClient, DaemonError, RequestFailure, parse};
use super::gate;
use super::mesh::{self, MeshConnector};
use super::mux::{HandshakeFailure, Session};
use super::relay::{self, RemoteShell, SSH_CONNECT_FAILED, SshRelayConnector};
use pu_transport::mux::OpenError;

/// `pu daemon proxy`'s exit status when nothing listens on the machine's socket.
pub const EXIT_NO_DAEMON: i32 = 69;
/// How long a relayed `health` may take: it includes the ssh handshake.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a relay that closed gets to report its exit status.
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Start daemon's limit (`docs/product/windows-app.md`, Remote relay).
pub const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Raised with the machine's id when a remote stream failed while its gate was open: the
/// supervisor probes now instead of at its next interval (`gate::MachineGate::suspect`).
pub const MACHINE_SUSPECT_EVENT: &str = "machine-suspect";

/// One `health` probe through the relay (Swift `HealthProbe`, plus what the relay's exit
/// status says on Windows).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HealthProbe {
    /// The daemon answered. `legacy_relay`: the machine's `pu` predates `pu daemon proxy --mux`,
    /// so every connection is its own SSH login; upgrading PurePoint there makes the machine
    /// more reliable (MACH-013).
    Running {
        #[serde(
            rename = "legacyRelay",
            default,
            skip_serializing_if = "std::ops::Not::not"
        )]
        legacy_relay: bool,
    },
    Incompatible {
        version: u32,
    },
    /// The daemon answered BUSY (at its connection limit): up, but not yet known compatible.
    Busy,
    /// ssh reached the machine and `pu daemon proxy` found no daemon (exit 69).
    Stopped,
    /// ssh could not reach the machine (exit 255, or no ssh at all), or `pu` is not installed
    /// there (exit 127 or 9009). `reason` is ssh's own message, `cause` its classification and
    /// `summary` what that cause means for the user (MACH-018).
    Offline {
        reason: String,
        cause: SshFailureCause,
        summary: String,
    },
    /// A mesh computer's probe (C41) got no answer from the member: what it got instead, for
    /// the app's verdict from the shared mesh-errors table (C43). Never `Stopped`: a virtual
    /// socket never starts a daemon (MACH-003).
    Mesh {
        outcome: mesh::MeshOutcome,
    },
    /// No answer, an error, or the deadline passed: one failure, not yet a verdict.
    Failed {
        reason: String,
    },
}

/// Swift `MachineConnection.classify`, for a reply line.
pub fn classify(response: Result<Response, DaemonError>) -> HealthProbe {
    match response {
        // Swift `DaemonProtocol.supportsRemote`: 17 through this protocol.
        Ok(Response::HealthReport {
            protocol_version: 17..=PROTOCOL_VERSION,
            ..
        }) => HealthProbe::Running {
            legacy_relay: false,
        },
        Ok(Response::HealthReport {
            protocol_version, ..
        }) => HealthProbe::Incompatible {
            version: protocol_version,
        },
        Err(DaemonError::Busy(_)) => HealthProbe::Busy,
        Ok(Response::Error { code, .. }) if code == "BUSY" => HealthProbe::Busy,
        Ok(Response::Error { message, .. }) => HealthProbe::Failed { reason: message },
        Ok(_) => HealthProbe::Failed {
            reason: "Unexpected reply to health".into(),
        },
        Err(error) => HealthProbe::Failed {
            reason: error.to_string(),
        },
    }
}

/// An offline verdict with `cause` and its summary.
pub fn offline(reason: String, cause: SshFailureCause) -> HealthProbe {
    HealthProbe::Offline {
        reason,
        cause,
        summary: cause.summary().to_owned(),
    }
}

/// An offline verdict from an error message alone (a failed shell probe, no ssh): classified
/// by the message's text, else [`SshFailureCause::Other`].
pub fn offline_from_message(reason: String) -> HealthProbe {
    let cause = SshFailureCause::from_stderr(&reason).unwrap_or(SshFailureCause::Other);
    offline(reason, cause)
}

/// What a relay that closed without a reply means, from its exit status and everything it
/// wrote to stderr (the CLI's `relay_exit_error`); the cause is [`SshFailureCause::classify`]'s.
pub fn classify_exit(machine: &str, code: Option<i32>, stderr: &str) -> HealthProbe {
    let last = relay::last_line(stderr.as_bytes());
    match code {
        Some(EXIT_NO_DAEMON) => HealthProbe::Stopped,
        Some(127 | 9009) => offline(
            format!(
                "PurePoint is not installed on {machine} (`pu` was not found there). Install it there and connect again."
            ),
            SshFailureCause::PuMissing,
        ),
        Some(SSH_CONNECT_FAILED) => offline(
            last.unwrap_or_else(|| "ssh exited with status 255".into()),
            SshFailureCause::classify(code, stderr),
        ),
        _ => {
            let stderr = last;
            let status = code.map_or("no exit status".to_string(), |c| format!("exit {c}"));
            HealthProbe::Failed {
                reason: match stderr {
                    Some(stderr) => {
                        format!("The relay closed without a reply ({status}: {stderr})")
                    }
                    None => format!("The relay closed without a reply ({status})"),
                },
            }
        }
    }
}

/// Probe the machine's daemon with one `health`. Never starts anything.
///
/// It goes through the machine's multiplexed session (MACH-013), establishing it if there is
/// none, so a probe of a connected machine costs no SSH login, and the probe is what brings a
/// dropped session back. A machine whose `pu` lacks `--mux` is probed with one relay process,
/// as before, and the verdict says so (`legacy_relay`).
pub async fn probe(connector: &SshRelayConnector) -> HealthProbe {
    let result = match connector.mux_session(true).await {
        Ok(Session::Ready(client)) => probe_channel(&client).await,
        Ok(Session::Unsupported) => match probe_per_connection(connector).await {
            HealthProbe::Running { .. } => HealthProbe::Running { legacy_relay: true },
            other => other,
        },
        Ok(Session::Failed(failure)) => {
            let name = relay::machine_target(connector.machine())
                .map(|target| target.name)
                .unwrap_or_else(|_| connector.machine().to_owned());
            handshake_probe(&name, &failure)
        }
        // No ssh, an unknown machine, or the `uname -s` probe could not reach the host.
        Err(DaemonError::NotRunning(reason)) => offline_from_message(reason),
        Err(error) => HealthProbe::Failed {
            reason: error.to_string(),
        },
    };
    if reached_daemon(&result) {
        connector.machine_gate().confirm();
    }
    result
}

/// What a session that never sent its hello says about the machine: the relay's exit status
/// and stderr classify it as for a per-connection relay; a timeout is one failed probe.
pub fn handshake_probe(machine: &str, failure: &HandshakeFailure) -> HealthProbe {
    if failure.timed_out {
        return HealthProbe::Failed {
            reason: format!(
                "No reply within {} s",
                super::mux::HANDSHAKE_TIMEOUT.as_secs()
            ),
        };
    }
    classify_exit(machine, failure.code, &failure.stderr)
}

/// One `health` on a channel of the machine's session.
async fn probe_channel(client: &pu_transport::mux::MuxClient) -> HealthProbe {
    let mut line = serde_json::to_string(&Request::Health).unwrap_or_default();
    line.push('\n');
    let reply = async {
        let (read, mut write) = client.open().await.map_err(ChannelProbe::Open)?;
        write
            .write_all(line.as_bytes())
            .await
            .map_err(|_| ChannelProbe::Closed)?;
        write.flush().await.map_err(|_| ChannelProbe::Closed)?;
        let mut reader = BufReader::new(read);
        let mut text = String::new();
        match reader.read_line(&mut text).await {
            Ok(0) | Err(_) => Err(ChannelProbe::Closed),
            Ok(_) => Ok(text),
        }
    };
    match tokio::time::timeout(PROBE_TIMEOUT, reply).await {
        Ok(Ok(text)) => classify(parse(text.trim_end().as_bytes())),
        Ok(Err(ChannelProbe::Open(OpenError::NoDaemon(_)))) => HealthProbe::Stopped,
        Ok(Err(ChannelProbe::Open(error))) => HealthProbe::Failed {
            reason: relay::open_error(error).to_string(),
        },
        Ok(Err(ChannelProbe::Closed)) => HealthProbe::Failed {
            reason: "The daemon closed the connection without a reply".into(),
        },
        Err(_) => HealthProbe::Failed {
            reason: format!("No reply within {} s", PROBE_TIMEOUT.as_secs()),
        },
    }
}

/// Why a probe on a channel got no reply line.
enum ChannelProbe {
    Open(OpenError),
    Closed,
}

/// One `health` through its own relay process (a machine without `--mux`).
async fn probe_per_connection(connector: &SshRelayConnector) -> HealthProbe {
    let (mut child, target) = match connector.spawn(Stdio::piped()).await {
        Ok(spawned) => spawned,
        // No ssh, an unknown machine, or the `uname -s` probe could not reach the host.
        Err(DaemonError::NotRunning(reason)) => return offline_from_message(reason),
        Err(error) => {
            return HealthProbe::Failed {
                reason: error.to_string(),
            };
        }
    };
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return HealthProbe::Failed {
            reason: "ssh has no stdio".into(),
        };
    };
    // Collected on its own task, bounded: ssh's diagnostics are why a connect failed.
    let stderr_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        let _ = stderr.take(16_384).read_to_end(&mut bytes).await;
        bytes
    });
    let mut line = serde_json::to_string(&Request::Health).unwrap_or_default();
    line.push('\n');
    let reply = async {
        stdin.write_all(line.as_bytes()).await.ok()?;
        stdin.flush().await.ok()?;
        let mut reader = BufReader::new(stdout);
        let mut text = String::new();
        match reader.read_line(&mut text).await {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(text),
        }
    };
    let outcome = tokio::time::timeout(PROBE_TIMEOUT, reply).await;
    let result = match outcome {
        Ok(Some(text)) => classify(parse(text.trim_end().as_bytes())),
        Ok(None) => {
            let code = match tokio::time::timeout(EXIT_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) => status.code(),
                _ => None,
            };
            // A relay that ended has written all it will; one still running holds stderr open.
            let stderr = tokio::time::timeout(Duration::from_millis(500), stderr_task)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            classify_exit(&target.name, code, &String::from_utf8_lossy(&stderr))
        }
        Err(_) => HealthProbe::Failed {
            reason: format!("No reply within {} s", PROBE_TIMEOUT.as_secs()),
        },
    };
    let _ = child.start_kill();
    result
}

/// Whether a probe got an answer from the daemon (so streams waiting on the gate may retry).
pub fn reached_daemon(probe: &HealthProbe) -> bool {
    matches!(
        probe,
        HealthProbe::Running { .. } | HealthProbe::Incompatible { .. } | HealthProbe::Busy
    )
}

/// Run the machine's start command over ssh; the error ssh gave, or none.
pub async fn start_daemon(connector: &SshRelayConnector) -> Result<(), String> {
    let target = relay::machine_target(connector.machine()).map_err(|e| e.to_string())?;
    let ssh = relay::find_ssh()
        .ok_or_else(|| "Could not find ssh.exe; install the OpenSSH client".to_string())?;
    let shell = connector
        .shell(&ssh, &target.ssh_host)
        .await
        .map_err(|e| e.to_string())?;
    let mut start = relay::command(&ssh);
    start
        .args(relay::start_args(&target.ssh_host, shell))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = start
        .spawn()
        .map_err(|e| format!("Could not run ssh: {e}"))?;
    match tokio::time::timeout(START_TIMEOUT, child.wait_with_output()).await {
        Err(_) => Err(format!("ssh timed out after {} s", START_TIMEOUT.as_secs())),
        Ok(Err(e)) => Err(format!("Could not run ssh: {e}")),
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(Ok(output)) => {
            Err(
                relay::last_line(&output.stderr).unwrap_or_else(|| match output.status.code() {
                    Some(code) => format!("ssh exited with status {code}"),
                    None => "ssh exited".into(),
                }),
            )
        }
    }
}

// MARK: - Registry

/// A registry error for the user: an invalid argument is shown without its prefix.
fn message(error: pu_core::error::PuError) -> String {
    match error {
        pu_core::error::PuError::InvalidArgument(message) => message,
        other => other.to_string(),
    }
}

fn registry_path() -> Result<std::path::PathBuf, String> {
    pu_core::paths::machines_registry_path().map_err(|e| format!("No machine registry: {e}"))
}

/// Add a machine under the registry lock. `id` is kept when given (lowercased), so something
/// keyed by the machine can exist before it is saved.
pub fn add(
    path: &std::path::Path,
    name: &str,
    ssh_host: &str,
    id: Option<&str>,
) -> Result<Machine, String> {
    machines::update(path, |registry| {
        machines::validate_name(name)?;
        machines::validate_ssh_host(ssh_host)?;
        if let Some(existing) = registry.find(name) {
            return Err(pu_core::error::PuError::InvalidArgument(format!(
                "A machine named \"{}\" already exists.",
                existing.name
            )));
        }
        let id = match id {
            Some(id) => {
                machines::validate_id(id)?;
                id.to_ascii_lowercase()
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        let machine = Machine {
            id,
            name: name.to_owned(),
            ssh_host: ssh_host.to_owned(),
            member_id: None,
            trusted: false,
        };
        registry.machines.push(machine.clone());
        Ok(machine)
    })
    .map_err(message)
}

/// Change the machine with id `id` under the registry lock: its trusted SSH (`trusted`), or the
/// mesh member its daemon reported it is (`member_id`, R14).
pub fn set(
    path: &std::path::Path,
    id: &str,
    change: impl FnOnce(
        &mut machines::MachineRegistry,
        &str,
    ) -> Result<Machine, pu_core::error::PuError>,
) -> Result<Machine, String> {
    machines::update(path, |registry| {
        let name = registry
            .machines
            .iter()
            .find(|machine| machine.id.eq_ignore_ascii_case(id))
            .map(|machine| machine.name.clone())
            .ok_or_else(|| {
                pu_core::error::PuError::InvalidArgument(format!("Unknown machine {id}"))
            })?;
        change(registry, &name)
    })
    .map_err(message)
}

/// Remove a machine by id under the registry lock; false when it was not registered.
pub fn remove(path: &std::path::Path, id: &str) -> Result<bool, String> {
    machines::update(path, |registry| {
        let before = registry.machines.len();
        registry
            .machines
            .retain(|machine| !machine.id.eq_ignore_ascii_case(id));
        Ok(registry.machines.len() != before)
    })
    .map_err(message)
}

// MARK: - Tauri state and commands

/// How the app reaches a machine: `ssh.exe` for a machines.json entry, or this computer's
/// daemon for a mesh computer (C41), told apart by the id ([`mesh::is_member_id`]).
#[derive(Clone)]
pub enum MachineLink {
    Ssh(Arc<SshRelayConnector>),
    Mesh(Arc<MeshConnector>),
}

impl MachineLink {
    /// The link for `machine_id`.
    pub fn for_machine(machine_id: &str) -> Self {
        if mesh::is_member_id(machine_id) {
            Self::Mesh(Arc::new(MeshConnector::new(machine_id)))
        } else {
            Self::Ssh(Arc::new(SshRelayConnector::new(machine_id)))
        }
    }

    pub fn connector(&self) -> Arc<dyn Connector> {
        match self {
            Self::Ssh(connector) => connector.clone(),
            Self::Mesh(connector) => connector.clone(),
        }
    }

    /// Probe the machine's daemon with one `health` (never starts it).
    pub async fn probe(&self) -> HealthProbe {
        match self {
            Self::Ssh(connector) => probe(connector).await,
            Self::Mesh(connector) => mesh::probe(connector).await,
        }
    }
}

/// One daemon client per machine, so the relay's shell probe is made once.
#[derive(Default)]
pub struct MachineClients {
    clients: Mutex<HashMap<String, (MachineLink, DaemonClient)>>,
}

impl MachineClients {
    fn entry(&self, machine_id: &str) -> (MachineLink, DaemonClient) {
        let key = machine_id.to_ascii_lowercase();
        let mut clients = self.clients.lock().unwrap_or_else(|p| p.into_inner());
        clients
            .entry(key)
            .or_insert_with(|| {
                let link = MachineLink::for_machine(machine_id);
                let client = DaemonClient::new(link.connector());
                (link, client)
            })
            .clone()
    }

    /// The machine's daemon client.
    pub fn client(&self, machine_id: &str) -> DaemonClient {
        self.entry(machine_id).1
    }

    fn link(&self, machine_id: &str) -> MachineLink {
        self.entry(machine_id).0
    }

    /// Drop a machine's client (removed, or its host changed): the next one probes again.
    pub fn forget(&self, machine_id: &str) {
        let key = machine_id.to_ascii_lowercase();
        let removed = self
            .clients
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
        if let Some((MachineLink::Ssh(connector), _)) = removed {
            connector.reset();
        }
    }
}

/// The registered machines; a missing registry is none.
#[tauri::command]
pub async fn machines_load() -> Result<Vec<Machine>, String> {
    let path = registry_path()?;
    tauri::async_runtime::spawn_blocking(move || {
        machines::load(&path)
            .map(|registry| registry.machines)
            .map_err(message)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Register a machine (Add Machine).
#[tauri::command]
pub async fn machines_add(
    name: String,
    ssh_host: String,
    id: Option<String>,
) -> Result<Machine, String> {
    let path = registry_path()?;
    tauri::async_runtime::spawn_blocking(move || add(&path, &name, &ssh_host, id.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

/// Forget a machine (Remove Machine). Its daemon and agents keep running (MACH-004).
#[tauri::command]
pub async fn machines_remove(
    clients: State<'_, MachineClients>,
    id: String,
) -> Result<bool, String> {
    clients.forget(&id);
    // A mesh computer is never in machines.json (C41 ruling 6): the roster lists it.
    if mesh::is_member_id(&id) {
        return Ok(false);
    }
    let path = registry_path()?;
    tauri::async_runtime::spawn_blocking(move || remove(&path, &id))
        .await
        .map_err(|e| e.to_string())?
}

/// Turn trusted SSH on or off (Devices): the raw relay, with the daemon's full authority (D-H5).
#[tauri::command]
pub async fn machines_set_trusted(
    clients: State<'_, MachineClients>,
    id: String,
    trusted: bool,
) -> Result<Machine, String> {
    // The relay resolves the machine again on its next connection.
    clients.forget(&id);
    let path = registry_path()?;
    tauri::async_runtime::spawn_blocking(move || {
        set(&path, &id, |registry, name| {
            registry.set_trusted(name, trusted)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Record the mesh member a trusted machine's daemon reports it is (R14): the registry, not the
/// app, keeps it, so the CLI and every app merge the machine with its mesh computer.
#[tauri::command]
pub async fn machines_set_member(id: String, member_id: String) -> Result<Machine, String> {
    let path = registry_path()?;
    tauri::async_runtime::spawn_blocking(move || {
        set(&path, &id, |registry, name| {
            registry.set_member(name, Some(&member_id))
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `%USERPROFILE%\.ssh\config`, for the Add Machine host list; empty when there is none.
#[tauri::command]
pub async fn machines_ssh_config() -> String {
    let Ok(home) = pu_core::paths::home_dir() else {
        return String::new();
    };
    tokio::fs::read_to_string(home.join(".ssh").join("config"))
        .await
        .unwrap_or_default()
}

/// One request to a machine's daemon, through the relay.
#[tauri::command]
pub async fn machine_request(
    clients: State<'_, MachineClients>,
    machine_id: String,
    json: serde_json::Value,
) -> Result<serde_json::Value, RequestFailure> {
    let request: Request =
        serde_json::from_value(json).map_err(|e| DaemonError::InvalidRequest(e.to_string()))?;
    let response = clients
        .client(&machine_id)
        .request_tracked(&request)
        .await?;
    serde_json::to_value(response).map_err(|e| RequestFailure {
        source: DaemonError::Io(format!("Could not encode the reply: {e}")),
        may_have_reached_daemon: true,
    })
}

/// Probe a machine's daemon with `health` (never starts it).
#[tauri::command]
pub async fn machine_probe(
    clients: State<'_, MachineClients>,
    machine_id: String,
) -> Result<HealthProbe, ()> {
    Ok(clients.link(&machine_id).probe().await)
}

/// The supervisor's verdict on a machine (MACH-014): `reachable` while it reports the machine
/// connected with its daemon running. Opens or closes the machine's gate.
#[tauri::command]
pub fn machine_set_reachable(machine_id: String, reachable: bool) {
    gate::registry().gate(&machine_id).set_open(reachable);
}

/// Start the machine's daemon (an explicit user action); the error, or null.
#[tauri::command]
pub async fn machine_start_daemon(
    clients: State<'_, MachineClients>,
    machine_id: String,
) -> Result<Option<String>, ()> {
    match clients.link(&machine_id) {
        MachineLink::Ssh(connector) => Ok(start_daemon(&connector).await.err()),
        // MACH-003: a virtual socket never starts a daemon, and the app never offers to.
        MachineLink::Mesh(_) => Ok(Some(
            "A mesh computer's daemon is started on that computer, not from here.".into(),
        )),
    }
}

/// Add Machine's Test Connection: can ssh reach `ssh_host` without prompting?
#[tauri::command]
pub async fn machine_test_connection(ssh_host: String) -> Result<String, String> {
    machines::validate_ssh_host(&ssh_host).map_err(|e| e.to_string())?;
    let ssh = relay::find_ssh()
        .ok_or_else(|| "Could not find ssh.exe; install the OpenSSH client".to_string())?;
    match relay::probe_shell(&ssh, &ssh_host).await {
        Ok(RemoteShell::Unix) => Ok("Connected. The machine runs a Unix shell.".into()),
        Ok(RemoteShell::Windows) => Ok("Connected. The machine runs Windows.".into()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "6f1c2b3a-1111-4222-8333-944455556666";

    #[test]
    fn given_failed_handshake_should_classify_like_a_relay_exit() {
        // given
        let refused = HandshakeFailure {
            code: Some(255),
            stderr: "kex_exchange_identification: Connection closed by remote host".into(),
            timed_out: false,
        };
        let missing = HandshakeFailure {
            code: Some(127),
            stderr: "sh: 1: exec: pu: not found".into(),
            timed_out: false,
        };
        let slow = HandshakeFailure {
            code: None,
            stderr: String::new(),
            timed_out: true,
        };

        // when / then
        assert!(matches!(
            handshake_probe("studio", &refused),
            HealthProbe::Offline {
                cause: SshFailureCause::ServerRefused,
                ..
            }
        ));
        assert!(matches!(
            handshake_probe("studio", &missing),
            HealthProbe::Offline {
                cause: SshFailureCause::PuMissing,
                ..
            }
        ));
        assert!(matches!(
            handshake_probe("studio", &slow),
            HealthProbe::Failed { .. }
        ));
    }

    #[test]
    fn given_legacy_relay_should_serialize_the_flag_only_when_set() {
        assert_eq!(
            serde_json::to_string(&HealthProbe::Running {
                legacy_relay: false
            })
            .unwrap(),
            r#"{"kind":"running"}"#
        );
        assert_eq!(
            serde_json::to_string(&HealthProbe::Running { legacy_relay: true }).unwrap(),
            r#"{"kind":"running","legacyRelay":true}"#
        );
    }

    #[test]
    fn given_cli_registry_should_decode() {
        // MachinesTests.givenCLIRegistryShouldDecode
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("machines.json");
        std::fs::write(
            &path,
            format!(
                r#"{{ "version": 1, "machines": [ {{ "id": "{ID}", "name": "studio", "ssh_host": "studio-mac" }} ] }}"#
            ),
        )
        .unwrap();
        let registry = machines::load(&path).unwrap();
        assert_eq!(
            registry.machines,
            [Machine {
                id: ID.into(),
                name: "studio".into(),
                ssh_host: "studio-mac".into(),
                member_id: None,
                trusted: false,
            }]
        );
    }

    #[test]
    fn given_unknown_version_should_refuse_to_load() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("machines.json");
        std::fs::write(&path, r#"{ "version": 2, "machines": [] }"#).unwrap();
        let error = machines::load(&path).unwrap_err().to_string();
        assert!(
            error.contains("unsupported machine registry version 2"),
            "{error}"
        );
    }

    #[test]
    fn given_add_should_write_the_shared_format_and_reject_duplicate_names_in_any_case() {
        // MachinesTests.givenUpdateShouldWriteAPrivateFileAndRejectDuplicateNamesInAnyCase
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join(".pu").join("machines.json");
        assert!(machines::load(&path).unwrap().machines.is_empty());

        let added = add(&path, "Studio", "me@host:2222", Some(&ID.to_uppercase())).unwrap();
        assert_eq!(added.id, ID);
        let text = std::fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["machines"][0]["ssh_host"], "me@host:2222");
        assert!(json["machines"][0].get("sshHost").is_none());
        pu_core::private_fs::check_private(&path).unwrap();

        let duplicate = add(&path, "studio", "other", None).unwrap_err();
        assert_eq!(duplicate, "A machine named \"Studio\" already exists.");
        assert_eq!(machines::load(&path).unwrap().machines.len(), 1);

        let second = add(&path, "build", "build-box", None).unwrap();
        assert!(uuid::Uuid::parse_str(&second.id).is_ok());
        assert!(remove(&path, &ID.to_uppercase()).unwrap());
        assert!(!remove(&path, ID).unwrap());
        assert_eq!(machines::load(&path).unwrap().machines, [second]);
    }

    #[test]
    fn given_trust_and_a_reported_member_should_keep_them_in_the_registry() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join(".pu").join("machines.json");
        add(&path, "studio", "studio-mac", Some(ID)).unwrap();
        let trusted = set(&path, &ID.to_uppercase(), |r, name| {
            r.set_trusted(name, true)
        })
        .unwrap();
        assert!(trusted.trusted);
        let member = set(&path, ID, |r, name| r.set_member(name, Some("m-studio"))).unwrap();
        assert_eq!(member.member_id.as_deref(), Some("m-studio"));
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(json["machines"][0]["trusted"], true);
        assert_eq!(json["machines"][0]["member_id"], "m-studio");
        // Adding another machine keeps both fields.
        add(&path, "build", "build-box", None).unwrap();
        let kept = &machines::load(&path).unwrap().machines[0];
        assert!(kept.trusted && kept.member_id.as_deref() == Some("m-studio"));
        assert!(set(&path, "nope", |r, name| r.set_trusted(name, true)).is_err());
    }

    #[test]
    fn given_invalid_names_or_hosts_should_reject() {
        // MachinesTests.givenInvalidNamesOrHostsShouldReject
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("machines.json");
        for name in ["", "-x", ".hidden", "has space", "slash/name", "colon:x"] {
            assert!(add(&path, name, "host", None).is_err(), "{name}");
        }
        assert!(add(&path, &"a".repeat(65), "host", None).is_err());
        for host in ["", "-oProxyCommand=x", "a b", "a\nb"] {
            assert!(add(&path, "ok", host, None).is_err(), "{host:?}");
        }
        assert!(add(&path, "ok", "host", Some("not-a-uuid")).is_err());
        for (name, host) in [
            ("studio", "studio-mac"),
            ("Mac-2", "me@10.0.0.2"),
            ("build_box.local", "me@host:2222"),
            ("1", "box"),
        ] {
            add(&path, name, host, None).unwrap();
        }
    }

    #[test]
    fn given_health_replies_should_classify() {
        // MachinesTests.givenHealthRepliesShouldClassify
        let report = |protocol_version| Response::HealthReport {
            pid: 1,
            uptime_seconds: 1,
            protocol_version,
            projects: vec![],
            agent_count: 0,
            machine_id: None,
            machine_identity_error: None,
            home_scope: None,
            daemon_version: None,
        };
        assert_eq!(
            classify(Ok(report(PROTOCOL_VERSION))),
            HealthProbe::Running {
                legacy_relay: false
            }
        );
        for version in 17..PROTOCOL_VERSION {
            assert_eq!(
                classify(Ok(report(version))),
                HealthProbe::Running {
                    legacy_relay: false
                },
                "v{version}"
            );
        }
        assert_eq!(
            classify(Ok(report(PROTOCOL_VERSION + 1))),
            HealthProbe::Incompatible {
                version: PROTOCOL_VERSION + 1
            }
        );
        assert_eq!(
            classify(Ok(report(2))),
            HealthProbe::Incompatible { version: 2 }
        );
        assert_eq!(
            classify(Err(DaemonError::Busy("full".into()))),
            HealthProbe::Busy
        );
        assert_eq!(
            classify(Ok(Response::Error {
                code: "IO".into(),
                message: "x".into(),
                detail: None,
            })),
            HealthProbe::Failed { reason: "x".into() }
        );
        assert!(matches!(
            classify(Err(DaemonError::Eof)),
            HealthProbe::Failed { .. }
        ));
    }

    #[test]
    fn given_relay_exit_status_should_tell_stopped_from_offline() {
        assert_eq!(classify_exit("studio", Some(69), ""), HealthProbe::Stopped);
        for code in [127, 9009] {
            let HealthProbe::Offline { reason, cause, .. } =
                classify_exit("studio", Some(code), "")
            else {
                panic!("{code} is offline");
            };
            assert!(
                reason.contains("PurePoint is not installed on studio"),
                "{reason}"
            );
            assert_eq!(cause, SshFailureCause::PuMissing);
        }
        assert_eq!(
            classify_exit(
                "studio",
                Some(255),
                "ssh: connect to host studio port 22: Connection refused\n"
            ),
            offline(
                "ssh: connect to host studio port 22: Connection refused".into(),
                SshFailureCause::Network
            )
        );
        assert!(matches!(
            classify_exit("studio", Some(1), ""),
            HealthProbe::Failed { .. }
        ));
        assert!(matches!(
            classify_exit("studio", None, ""),
            HealthProbe::Failed { .. }
        ));
    }

    #[test]
    fn given_a_refused_login_should_classify_from_all_of_stderr() {
        // MACH-018: the kex line comes first; the last line alone is what the row shows.
        let stderr = "kex_exchange_identification: read: Connection reset by peer\r\nConnection reset by 10.0.0.5 port 22\r\n";
        let HealthProbe::Offline {
            reason,
            cause,
            summary,
        } = classify_exit("studio", Some(255), stderr)
        else {
            panic!("255 is offline");
        };
        assert_eq!(reason, "Connection reset by 10.0.0.5 port 22");
        assert_eq!(cause, SshFailureCause::ServerRefused);
        assert_eq!(summary, SshFailureCause::ServerRefused.summary());
    }

    #[test]
    fn given_an_offline_message_should_classify_its_text() {
        let HealthProbe::Offline { cause, .. } =
            offline_from_message("Timed out reaching studio".into())
        else {
            panic!("offline");
        };
        assert_eq!(cause, SshFailureCause::Network);
        let HealthProbe::Offline { cause, .. } =
            offline_from_message("Could not find ssh.exe; install the OpenSSH client".into())
        else {
            panic!("offline");
        };
        assert_eq!(cause, SshFailureCause::Other);
    }

    #[test]
    fn given_probe_verdicts_should_confirm_only_answers_from_the_daemon() {
        assert!(reached_daemon(&HealthProbe::Running {
            legacy_relay: false
        }));
        assert!(reached_daemon(&HealthProbe::Busy));
        assert!(reached_daemon(&HealthProbe::Incompatible { version: 2 }));
        assert!(!reached_daemon(&HealthProbe::Stopped));
        assert!(!reached_daemon(&offline_from_message("x".into())));
        assert!(!reached_daemon(&HealthProbe::Failed { reason: "x".into() }));
    }

    #[test]
    fn given_probes_should_serialize_tagged_camel_case() {
        assert_eq!(
            serde_json::to_value(HealthProbe::Incompatible { version: 3 }).unwrap(),
            serde_json::json!({ "kind": "incompatible", "version": 3 })
        );
        assert_eq!(
            serde_json::to_value(HealthProbe::Stopped).unwrap(),
            serde_json::json!({ "kind": "stopped" })
        );
        assert_eq!(
            serde_json::to_value(offline("x".into(), SshFailureCause::ServerRefused)).unwrap(),
            serde_json::json!({
                "kind": "offline",
                "reason": "x",
                "cause": "server_refused",
                "summary": SshFailureCause::ServerRefused.summary(),
            })
        );
    }
}
