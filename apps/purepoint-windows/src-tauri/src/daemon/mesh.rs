//! A mesh computer's daemon through this computer's daemon (C41, plan §9 P5).
//!
//! For every roster computer but this one, the local daemon serves a virtual machine socket,
//! `%USERPROFILE%\.pu\mesh\machines\<member-id>\daemon.sock` (on Windows the pipe
//! `Endpoint::for_socket` derives from that path). It speaks today's IPC, so a mesh computer is
//! a machine whose connector opens that endpoint instead of `ssh.exe`. Its id is the member ID
//! (`m-…`), never a machines.json UUID, so the two can never collide (decision R13).
//!
//! - The connector is gated like an SSH machine's ([`super::gate`], MACH-014), so streams on a
//!   mesh computer wait while it is down, and the projects stream treats it as remote.
//! - Its probe is one `health` on the virtual socket ([`probe`]): an answer is running or
//!   incompatible, a mesh refusal (C43) is [`HealthProbe::MeshOffline`] with its code, and a
//!   missing socket is offline too. A virtual socket never starts a daemon, so a mesh probe is
//!   never [`HealthProbe::Stopped`] (MACH-003).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::protocol::{Request, Response};

use super::client::{
    BoxRead, BoxWrite, Connector, DaemonError, LineReader, LocalConnector, OpenFuture,
    write_request,
};
use super::gate::{self, MachineGate};
use super::machine::{HealthProbe, PROBE_TIMEOUT, classify, reached_daemon};

/// Error codes a mesh refusal carries (C25, C26, C43; `docs/reference/fixtures/mesh-errors`).
pub const MESH_CODES: &[&str] = &[
    "not_granted",
    "REVOKED",
    "PEER_UNREACHABLE",
    "PEER_IDENTITY",
    "PEER_VERSION",
    "PEER_BUSY",
    "CERT_EXPIRED",
    "NOT_IN_MESH",
    "HUB_UNREACHABLE",
    "NOT_THE_HUB",
];

/// Whether `machine_id` names a mesh computer (a member ID) rather than an SSH machine (a UUID).
pub fn is_member_id(machine_id: &str) -> bool {
    machine_id.starts_with("m-")
}

/// The virtual machine socket for `member_id` under the `.pu` directory `pu_dir` (the daemon's
/// `ipc_server::machines::socket_path`).
pub fn socket_path_in(pu_dir: &Path, member_id: &str) -> PathBuf {
    pu_dir
        .join("mesh")
        .join("machines")
        .join(member_id)
        .join("daemon.sock")
}

/// This user's virtual machine socket for `member_id`.
pub fn socket_path(member_id: &str) -> io::Result<PathBuf> {
    Ok(socket_path_in(&pu_core::paths::global_pu_dir()?, member_id))
}

/// Opens connections to a mesh computer's virtual machine socket, behind its gate.
pub struct MeshConnector {
    member: String,
    inner: Result<LocalConnector, String>,
    gate: MachineGate,
}

impl MeshConnector {
    /// A connector for `member` behind its gate in the process-wide registry.
    pub fn new(member: &str) -> Self {
        let inner = socket_path(member)
            .and_then(|socket| LocalConnector::new(&socket))
            .map_err(|e| format!("No mesh endpoint for {member}: {e}"));
        Self {
            member: member.to_ascii_lowercase(),
            inner,
            gate: gate::registry().gate(member),
        }
    }

    /// A connector for `member` on `socket` behind `gate` (tests).
    pub fn with_socket(member: &str, socket: &Path, gate: MachineGate) -> io::Result<Self> {
        Ok(Self {
            member: member.to_ascii_lowercase(),
            inner: Ok(LocalConnector::new(socket)?),
            gate,
        })
    }

    pub fn member(&self) -> &str {
        &self.member
    }

    /// The computer's connection gate.
    pub fn machine_gate(&self) -> &MachineGate {
        &self.gate
    }

    /// Open a connection without the gate: the supervisor's probe uses it to find out whether
    /// the computer is back.
    async fn open_ungated(&self) -> Result<(BoxRead, BoxWrite), DaemonError> {
        match &self.inner {
            Ok(local) => local.open().await,
            Err(message) => Err(DaemonError::NotRunning(message.clone())),
        }
    }
}

impl Connector for MeshConnector {
    fn open(&self) -> OpenFuture<'_> {
        Box::pin(async move {
            // MACH-014: while the supervisor reports the computer down, only its probe connects.
            if !self.gate.is_open() {
                return Err(self.gate.closed_error());
            }
            self.open_ungated().await
        })
    }

    fn describe(&self) -> String {
        format!("mesh computer {}", self.member)
    }

    fn gate(&self) -> Option<MachineGate> {
        Some(self.gate.clone())
    }
}

/// A mesh offline verdict.
pub fn offline(code: Option<&str>, reason: String) -> HealthProbe {
    HealthProbe::MeshOffline {
        code: code.map(str::to_owned),
        reason,
    }
}

/// What one `health` on `member`'s virtual socket says (C41, C43).
pub fn classify_mesh(member: &str, response: Result<Response, DaemonError>) -> HealthProbe {
    match response {
        // The target's own health, relayed; it must be the computer the socket names.
        Ok(Response::HealthReport {
            machine_id: Some(id),
            ..
        }) if !id.eq_ignore_ascii_case(member) => {
            offline(Some("PEER_IDENTITY"), format!("{member} answered as {id}"))
        }
        Ok(Response::Error { code, .. }) if code == "PEER_BUSY" => HealthProbe::Busy,
        Ok(Response::Error {
            code,
            message,
            detail,
        }) if detail.is_some() || MESH_CODES.contains(&code.as_str()) => {
            offline(Some(&code), message)
        }
        // Nothing serves the socket: this computer's daemon is down, or no longer lists the
        // computer. Never `stopped`: there is nothing here to start (MACH-003).
        Err(DaemonError::NotRunning(reason)) => offline(None, reason),
        other => classify(other),
    }
}

/// Probe `connector`'s computer with one `health`. Never starts anything.
pub async fn probe(connector: &MeshConnector) -> HealthProbe {
    probe_within(connector, PROBE_TIMEOUT).await
}

async fn probe_within(connector: &MeshConnector, timeout: Duration) -> HealthProbe {
    let exchange = async {
        let (read, mut write) = connector.open_ungated().await?;
        write_request(&mut write, &Request::Health).await?;
        LineReader::new(read).next_response().await
    };
    let result = match tokio::time::timeout(timeout, exchange).await {
        Ok(response) => classify_mesh(connector.member(), response),
        Err(_) => HealthProbe::Failed {
            reason: format!("No reply within {} s", timeout.as_secs()),
        },
    };
    if reached_daemon(&result) {
        connector.machine_gate().confirm();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::client::tests::{Reply, fake_daemon};
    use pu_core::protocol::PROTOCOL_VERSION;

    const MEMBER: &str = "m-abcdefghijklmnop";

    fn health(machine_id: Option<&str>, protocol_version: u32) -> Response {
        Response::HealthReport {
            pid: 1,
            uptime_seconds: 1,
            protocol_version,
            projects: vec![],
            agent_count: 0,
            machine_id: machine_id.map(str::to_owned),
            machine_identity_error: None,
            home_scope: None,
            daemon_version: None,
        }
    }

    fn error(code: &str) -> Response {
        Response::Error {
            code: code.into(),
            message: format!("{code} message"),
            detail: None,
        }
    }

    #[test]
    fn given_member_ids_and_uuids_should_tell_them_apart() {
        assert!(is_member_id(MEMBER));
        assert!(!is_member_id("6f1c2b3a-1111-4222-8333-944455556666"));
        assert!(!is_member_id("d-abcdefghijklmnop"));
    }

    #[test]
    fn given_a_pu_dir_should_name_the_daemons_virtual_socket() {
        assert_eq!(
            socket_path_in(Path::new("/home/me/.pu"), MEMBER),
            Path::new("/home/me/.pu/mesh/machines")
                .join(MEMBER)
                .join("daemon.sock")
        );
    }

    #[test]
    fn given_health_replies_should_classify_running_or_incompatible() {
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(Some(MEMBER), PROTOCOL_VERSION))),
            HealthProbe::Running {
                legacy_relay: false
            }
        );
        // An older target names no machine: its answer still counts.
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(None, PROTOCOL_VERSION))),
            HealthProbe::Running {
                legacy_relay: false
            }
        );
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(Some(MEMBER), 2))),
            HealthProbe::Incompatible { version: 2 }
        );
    }

    #[test]
    fn given_another_identity_should_be_offline_with_peer_identity() {
        assert_eq!(
            classify_mesh(
                MEMBER,
                Ok(health(Some("m-someoneelse0000"), PROTOCOL_VERSION))
            ),
            offline(
                Some("PEER_IDENTITY"),
                format!("{MEMBER} answered as m-someoneelse0000")
            )
        );
    }

    #[test]
    fn given_mesh_refusals_should_be_offline_with_their_code_and_busy_online() {
        for code in MESH_CODES.iter().filter(|code| **code != "PEER_BUSY") {
            assert_eq!(
                classify_mesh(MEMBER, Ok(error(code))),
                offline(Some(code), format!("{code} message")),
                "{code}"
            );
        }
        assert_eq!(
            classify_mesh(MEMBER, Ok(error("PEER_BUSY"))),
            HealthProbe::Busy
        );
        assert_eq!(
            classify_mesh(MEMBER, Err(DaemonError::Busy(String::new()))),
            HealthProbe::Busy
        );
        // Any other error is one failed probe, as on an SSH machine.
        assert!(matches!(
            classify_mesh(MEMBER, Ok(error("IO"))),
            HealthProbe::Failed { .. }
        ));
    }

    #[test]
    fn given_no_socket_should_be_offline_never_stopped() {
        assert_eq!(
            classify_mesh(MEMBER, Err(DaemonError::NotRunning("gone".into()))),
            offline(None, "gone".into())
        );
    }

    #[test]
    fn given_mesh_offline_should_serialize_tagged_camel_case() {
        assert_eq!(
            serde_json::to_value(offline(Some("REVOKED"), "x".into())).unwrap(),
            serde_json::json!({ "kind": "meshOffline", "code": "REVOKED", "reason": "x" })
        );
        assert_eq!(
            serde_json::to_value(offline(None, "x".into())).unwrap(),
            serde_json::json!({ "kind": "meshOffline", "reason": "x" })
        );
    }

    #[tokio::test]
    async fn given_a_closed_gate_should_refuse_connections_but_still_probe() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("m.sock");
        let server = fake_daemon(
            &socket,
            Reply::Line(serde_json::to_string(&health(Some(MEMBER), PROTOCOL_VERSION)).unwrap()),
        );
        let gate = MachineGate::new(MEMBER);
        let connector = MeshConnector::with_socket(MEMBER, &socket, gate.clone()).unwrap();
        assert!(matches!(
            connector.open().await.err(),
            Some(DaemonError::NotRunning(_))
        ));
        let before = gate.state().confirmed;
        assert_eq!(
            probe(&connector).await,
            HealthProbe::Running {
                legacy_relay: false
            }
        );
        assert!(gate.state().confirmed > before);
        server.abort();
    }

    #[tokio::test]
    async fn given_nothing_on_the_socket_should_probe_offline() {
        let tmp = tempfile::TempDir::new().unwrap();
        let connector = MeshConnector::with_socket(
            MEMBER,
            &tmp.path().join("none.sock"),
            MachineGate::new(MEMBER),
        )
        .unwrap();
        assert!(matches!(
            probe(&connector).await,
            HealthProbe::MeshOffline { code: None, .. }
        ));
    }
}
