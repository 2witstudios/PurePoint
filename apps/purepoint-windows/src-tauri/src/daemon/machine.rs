//! Port of `Services/MachineConnection.swift`: the other machines of the mesh (C41), each reached
//! through this machine's daemon ([`super::mesh`]).
//!
//! A probe is one `health` on the machine's virtual socket. The front end's `MachineConnection`
//! (`ui/src/services/machines.ts`) runs the supervision loop on top and turns each outcome into a
//! verdict. It reports that verdict with `machine_set_reachable`, which opens or closes the
//! machine's gate ([`super::gate`], MACH-014); a probe that reaches the daemon confirms it.
//!
//! Every remote request, subscription and fs stream uses the machine's one [`DaemonClient`]
//! ([`MachineClients`]).
//!
//! Tauri surface (front end: `ui/src/services/machines.ts`): `machine_request`, `machine_probe`
//! and `machine_set_reachable`, and the `machine-suspect` event (a remote stream failed: probe
//! now).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::Request;
use serde::Serialize;
use tauri::State;

use super::client::{DaemonClient, DaemonError, RequestFailure};
use super::gate;
use super::mesh::{self, MeshConnector};

/// How long a relayed `health` may take: the daemon may have to dial the machine first.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Raised with the machine's id when a remote stream failed while its gate was open: the
/// supervisor probes now instead of at its next interval (`gate::MachineGate::suspect`).
pub const MACHINE_SUSPECT_EVENT: &str = "machine-suspect";

/// One `health` probe (Swift `HealthProbe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HealthProbe {
    /// The daemon answered.
    Running,
    /// The daemon answered with a protocol this app does not speak.
    Incompatible { version: u32 },
    /// No answer from the machine (C41): what the probe got instead, for the app's verdict from
    /// the shared mesh-errors table (C43). A virtual socket never starts a daemon (MACH-003).
    Mesh { outcome: mesh::MeshOutcome },
}

/// Whether a probe got an answer from the daemon (so streams waiting on the gate may retry).
pub fn reached_daemon(probe: &HealthProbe) -> bool {
    matches!(
        probe,
        HealthProbe::Running | HealthProbe::Incompatible { .. }
    )
}

/// One daemon client per machine.
#[derive(Default)]
pub struct MachineClients {
    clients: Mutex<HashMap<String, (Arc<MeshConnector>, DaemonClient)>>,
}

impl MachineClients {
    fn entry(&self, machine_id: &str) -> (Arc<MeshConnector>, DaemonClient) {
        let key = machine_id.to_ascii_lowercase();
        let mut clients = self.clients.lock().unwrap_or_else(|p| p.into_inner());
        clients
            .entry(key)
            .or_insert_with(|| {
                let connector = Arc::new(MeshConnector::new(machine_id));
                let client = DaemonClient::new(connector.clone());
                (connector, client)
            })
            .clone()
    }

    /// The machine's daemon client.
    pub fn client(&self, machine_id: &str) -> DaemonClient {
        self.entry(machine_id).1
    }
}

/// One request to a machine's daemon.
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
    let (connector, _) = clients.entry(&machine_id);
    Ok(mesh::probe(&connector).await)
}

/// The supervisor's verdict on a machine (MACH-014): `reachable` while it reports the machine
/// connected with its daemon running. Opens or closes the machine's gate.
#[tauri::command]
pub fn machine_set_reachable(machine_id: String, reachable: bool) {
    gate::registry().gate(&machine_id).set_open(reachable);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_probe_verdicts_should_confirm_only_answers_from_the_daemon() {
        assert!(reached_daemon(&HealthProbe::Running));
        assert!(reached_daemon(&HealthProbe::Incompatible { version: 2 }));
        assert!(!reached_daemon(&HealthProbe::Mesh {
            outcome: mesh::MeshOutcome::NoAnswer
        }));
    }

    #[test]
    fn given_probes_should_serialize_tagged_camel_case() {
        assert_eq!(
            serde_json::to_value(HealthProbe::Running).unwrap(),
            serde_json::json!({ "kind": "running" })
        );
        assert_eq!(
            serde_json::to_value(HealthProbe::Incompatible { version: 3 }).unwrap(),
            serde_json::json!({ "kind": "incompatible", "version": 3 })
        );
    }
}
