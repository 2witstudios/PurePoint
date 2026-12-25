//! A mesh computer's daemon through this computer's daemon (C41, plan §9 P5).
//!
//! For every roster computer but this one, the local daemon serves a virtual machine socket,
//! `%USERPROFILE%\.pu\mesh\machines\<member-id>\daemon.sock` (on Windows the pipe
//! `Endpoint::for_socket` derives from that path). It speaks today's IPC, so a mesh computer is
//! a machine whose connector opens that endpoint. Its id is the member ID (`m-…`).
//!
//! - The connector is gated ([`super::gate`], MACH-014), so streams on a
//!   mesh computer wait while it is down, and the projects stream treats it as remote.
//! - Its probe is one `health` on the virtual socket ([`probe`]): an answer is running or
//!   incompatible; anything else is a [`HealthProbe::Mesh`] outcome (`refused` with its code,
//!   `local` when the socket can't be opened, with whether this computer's own daemon answers, or
//!   `no_answer`), which the app turns into a verdict from the shared mesh-errors table
//!   (`docs/reference/fixtures/mesh-errors`, its `probe` block). A virtual socket never starts a
//!   daemon, so a probe never does (MACH-003).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::protocol::{ErrorDetail, PROTOCOL_VERSION, Request, Response};
use serde::Serialize;

use super::client::{
    BoxRead, BoxWrite, Connector, DaemonError, LineReader, LocalConnector, OpenFuture,
    write_request,
};
use super::gate::{self, MachineGate};
use super::machine::{HealthProbe, PROBE_TIMEOUT, reached_daemon};

/// Whether `machine_id` names a mesh computer (a member ID: `m-` and 1 to 64 lowercase letters
/// or digits, the TS `isMemberId` grammar).
pub fn is_member_id(machine_id: &str) -> bool {
    machine_id.strip_prefix("m-").is_some_and(|rest| {
        (1..=64).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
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
        let inner = if is_member_id(member) {
            socket_path(member)
                .and_then(|socket| LocalConnector::new(&socket))
                .map_err(|e| format!("No mesh endpoint for {member}: {e}"))
        } else {
            Err(format!("{member} is not a machine in the mesh"))
        };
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
        format!("mesh machine {}", self.member)
    }

    fn gate(&self) -> Option<MachineGate> {
        Some(self.gate.clone())
    }
}

/// Whether this computer's own daemon answered when a virtual socket could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalDaemon {
    Running,
    Stopped,
}

/// What one probe on a virtual socket got, as the shared table's `probe.cases[].expect.outcome`
/// names it. The app decides the verdict from the table; nothing here does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeshOutcome {
    /// The member's own `health`, relayed.
    Answered {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
    },
    /// An error reply with `code` (a health naming another machine is `PEER_IDENTITY`; the
    /// local daemon at its connection limit is `BUSY`).
    Refused {
        code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<Box<ErrorDetail>>,
    },
    /// The virtual socket could not be opened.
    Local {
        #[serde(rename = "localDaemon")]
        local_daemon: LocalDaemon,
    },
    /// Anything else: a deadline, a closed connection, a reply that is no health or error.
    NoAnswer,
}

/// The outcome of a reply (or a failure after the socket opened) on `member`'s virtual socket.
pub fn outcome_of(member: &str, response: &Result<Response, DaemonError>) -> MeshOutcome {
    match response {
        Ok(Response::HealthReport {
            machine_id: Some(id),
            ..
        }) if !id.eq_ignore_ascii_case(member) => MeshOutcome::Refused {
            code: "PEER_IDENTITY".into(),
            detail: None,
        },
        Ok(Response::HealthReport {
            protocol_version, ..
        }) => MeshOutcome::Answered {
            protocol_version: *protocol_version,
        },
        // The daemon's word that the connection to the member ended first.
        Ok(Response::Error { code, .. }) if code == "ANSWER_LOST" => MeshOutcome::NoAnswer,
        Ok(Response::Error { code, detail, .. }) => MeshOutcome::Refused {
            code: code.clone(),
            detail: detail.clone(),
        },
        Err(DaemonError::Busy(_)) => MeshOutcome::Refused {
            code: "BUSY".into(),
            detail: None,
        },
        _ => MeshOutcome::NoAnswer,
    }
}

/// The probe result for a reply: an answer is running or incompatible as for any machine; any
/// other outcome is left to the app's table.
pub fn classify_mesh(member: &str, response: Result<Response, DaemonError>) -> HealthProbe {
    match outcome_of(member, &response) {
        // Swift `DaemonProtocol.supportsRemote`: 17 through this protocol.
        MeshOutcome::Answered {
            protocol_version: 17..=PROTOCOL_VERSION,
        } => HealthProbe::Running,
        MeshOutcome::Answered { protocol_version } => HealthProbe::Incompatible {
            version: protocol_version,
        },
        outcome => HealthProbe::Mesh { outcome },
    }
}

/// Whether this computer's own daemon answers a `health` within `timeout`.
async fn local_daemon(timeout: Duration) -> LocalDaemon {
    let ask = async {
        let socket =
            pu_core::paths::daemon_socket_path().map_err(|e| DaemonError::Io(e.to_string()))?;
        let (read, mut write) = LocalConnector::new(&socket)
            .map_err(|e| DaemonError::Io(e.to_string()))?
            .open()
            .await?;
        write_request(&mut write, &Request::Health).await?;
        LineReader::new(read).next_response().await
    };
    match tokio::time::timeout(timeout, ask).await {
        // Any reply, BUSY included, is a daemon that runs.
        Ok(Ok(_)) | Ok(Err(DaemonError::Busy(_))) => LocalDaemon::Running,
        _ => LocalDaemon::Stopped,
    }
}

/// How long the local daemon gets to answer when a virtual socket can't be opened.
const LOCAL_HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// Probe `connector`'s computer with one `health`. Never starts anything.
pub async fn probe(connector: &MeshConnector) -> HealthProbe {
    probe_within(connector, PROBE_TIMEOUT).await
}

async fn probe_within(connector: &MeshConnector, timeout: Duration) -> HealthProbe {
    let opened = match tokio::time::timeout(timeout, connector.open_ungated()).await {
        Ok(Ok(opened)) => opened,
        // The socket can't be opened (no pipe, refused, not found): this computer's side, never
        // the member offline by itself (MESH-ISSUE.53). The app counts it as a strike.
        Ok(Err(_)) => {
            return HealthProbe::Mesh {
                outcome: MeshOutcome::Local {
                    local_daemon: local_daemon(LOCAL_HEALTH_TIMEOUT).await,
                },
            };
        }
        Err(_) => {
            return HealthProbe::Mesh {
                outcome: MeshOutcome::NoAnswer,
            };
        }
    };
    let exchange = async {
        let (read, mut write) = opened;
        write_request(&mut write, &Request::Health).await?;
        LineReader::new(read).next_response().await
    };
    let result = match tokio::time::timeout(timeout, exchange).await {
        Ok(response) => classify_mesh(connector.member(), response),
        Err(_) => HealthProbe::Mesh {
            outcome: MeshOutcome::NoAnswer,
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

    #[test]
    fn given_ids_should_accept_only_member_ids() {
        assert!(is_member_id(MEMBER));
        assert!(is_member_id("m-studio"));
        assert!(is_member_id(&format!("m-{}", "a".repeat(64))));
        assert!(!is_member_id("6f1c2b3a-1111-4222-8333-944455556666"));
        assert!(!is_member_id("d-abcdefghijklmnop"));
        // The TS grammar `^m-[a-z0-9]{1,64}$`: no empty, long, upper-case or punctuated ids.
        assert!(!is_member_id("m-"));
        assert!(!is_member_id(&format!("m-{}", "a".repeat(65))));
        assert!(!is_member_id("m-Studio"));
        assert!(!is_member_id("m-stu-dio"));
        assert!(!is_member_id("m-stu_dio"));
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

    const ERRORS: &str =
        include_str!("../../../../../docs/reference/fixtures/mesh-errors/errors.json");

    /// The outcome the probe gets for one fixture case: a reply line goes through the client's
    /// own parser (so a local `BUSY` is the `Busy` error it really is), a transport result is
    /// what [`probe_within`] makes of it.
    fn fixture_outcome(case: &serde_json::Value) -> MeshOutcome {
        let member = case["memberId"].as_str().unwrap();
        let outcome = &case["outcome"];
        if let Some(reply) = outcome.get("reply") {
            let line = serde_json::to_vec(reply).unwrap();
            return outcome_of(member, &super::super::client::parse(&line));
        }
        match outcome["transport"].as_str().unwrap() {
            "connect_failed" => MeshOutcome::Local {
                local_daemon: match outcome["localDaemon"].as_str().unwrap() {
                    "running" => LocalDaemon::Running,
                    "stopped" => LocalDaemon::Stopped,
                    other => panic!("localDaemon {other}"),
                },
            },
            "no_answer" => outcome_of(member, &Err(DaemonError::Eof)),
            other => panic!("transport {other}"),
        }
    }

    const GRANTS: &str =
        include_str!("../../../../../docs/reference/fixtures/mesh-grants/grants.json");

    /// The presets both apps grant from Devices are pu_core's, so a preset changed in the daemon
    /// fails here until the shared fixture (and so both apps) follows it (C42).
    #[test]
    fn given_the_grants_fixture_should_hold_pu_cores_presets_and_group_ops() {
        use pu_core::mesh::policy::{GROUP_OPS, presets};
        let fixture: serde_json::Value = serde_json::from_str(GRANTS).unwrap();
        for name in ["view", "control", "manage"] {
            let expected = serde_json::to_value(presets::ops(name).unwrap()).unwrap();
            assert_eq!(fixture["presets"][name], expected, "preset {name}");
        }
        let presets_listed = fixture["presets"].as_object().unwrap().len();
        assert_eq!(
            presets_listed, 3,
            "the fixture lists exactly pu_core's presets"
        );
        assert_eq!(
            fixture["groupOps"],
            serde_json::to_value(GROUP_OPS).unwrap()
        );
    }

    /// The fixture's v0.17 grants are what an admin's start signs again (pu_core
    /// `upgrade_preset_grants`): the policy's grants from d-oldphone, which both apps label as
    /// their presets.
    #[test]
    fn given_the_fixtures_v017_grants_should_sign_them_as_its_policy_grants() {
        use pu_core::mesh::policy::{Grant, upgrade_preset_grants};
        let fixture: serde_json::Value = serde_json::from_str(GRANTS).unwrap();
        let old: Vec<Grant> = serde_json::from_value(fixture["v017Grants"].clone()).unwrap();
        let policy: Vec<Grant> =
            serde_json::from_value(fixture["policy"]["grants"].clone()).unwrap();
        let signed: Vec<Grant> = policy
            .into_iter()
            .filter(|grant| grant.from == "d-oldphone")
            .collect();
        assert!(!old.is_empty());
        assert_eq!(upgrade_preset_grants(&old), Some(signed));
    }

    #[test]
    fn given_every_fixture_probe_case_should_name_its_outcome() {
        let fixture: serde_json::Value = serde_json::from_str(ERRORS).unwrap();
        let cases = fixture["probe"]["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let mut got = serde_json::to_value(fixture_outcome(case)).unwrap();
            got.as_object_mut().unwrap().remove("detail");
            assert_eq!(got, case["expect"]["outcome"], "{}", case["name"]);
        }
    }

    #[test]
    fn given_a_refusal_should_carry_its_detail_to_the_app() {
        let detail = ErrorDetail {
            member_id: Some(MEMBER.into()),
            ..ErrorDetail::default()
        };
        let reply = Response::Error {
            code: "REVOKED".into(),
            message: "words".into(),
            detail: Some(Box::new(detail.clone())),
        };
        assert_eq!(
            classify_mesh(MEMBER, Ok(reply)),
            HealthProbe::Mesh {
                outcome: MeshOutcome::Refused {
                    code: "REVOKED".into(),
                    detail: Some(Box::new(detail)),
                }
            }
        );
    }

    #[test]
    fn given_health_replies_should_classify_running_or_incompatible() {
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(Some(MEMBER), PROTOCOL_VERSION))),
            HealthProbe::Running
        );
        // An older target names no machine: its answer still counts.
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(None, PROTOCOL_VERSION))),
            HealthProbe::Running
        );
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(Some(MEMBER), 2))),
            HealthProbe::Incompatible { version: 2 }
        );
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(Some(MEMBER), 17))),
            HealthProbe::Running
        );
        assert_eq!(
            classify_mesh(MEMBER, Ok(health(Some(MEMBER), PROTOCOL_VERSION + 1))),
            HealthProbe::Incompatible {
                version: PROTOCOL_VERSION + 1
            }
        );
    }

    #[test]
    fn given_mesh_outcomes_should_serialize_as_the_fixture_names_them() {
        assert_eq!(
            serde_json::to_value(HealthProbe::Mesh {
                outcome: MeshOutcome::Refused {
                    code: "REVOKED".into(),
                    detail: None
                }
            })
            .unwrap(),
            serde_json::json!({ "kind": "mesh", "outcome": { "kind": "refused", "code": "REVOKED" } })
        );
        assert_eq!(
            serde_json::to_value(HealthProbe::Mesh {
                outcome: MeshOutcome::Local {
                    local_daemon: LocalDaemon::Stopped
                }
            })
            .unwrap(),
            serde_json::json!({ "kind": "mesh", "outcome": { "kind": "local", "localDaemon": "stopped" } })
        );
        assert_eq!(
            serde_json::to_value(MeshOutcome::NoAnswer).unwrap(),
            serde_json::json!({ "kind": "no_answer" })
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
        assert_eq!(probe(&connector).await, HealthProbe::Running);
        assert!(gate.state().confirmed > before);
        server.abort();
    }

    #[tokio::test]
    async fn given_nothing_on_the_socket_should_be_local_never_offline() {
        let tmp = tempfile::TempDir::new().unwrap();
        let connector = MeshConnector::with_socket(
            MEMBER,
            &tmp.path().join("none.sock"),
            MachineGate::new(MEMBER),
        )
        .unwrap();
        // A missing socket is this computer's side (`local`), never the member offline.
        assert!(matches!(
            probe(&connector).await,
            HealthProbe::Mesh {
                outcome: MeshOutcome::Local { .. }
            }
        ));
    }
}
