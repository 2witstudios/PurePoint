//! Simulator panes: live views of the project's machine's iOS simulators and Android emulators
//! (protocol 27, SIM).
//!
//! - `session`: one pane's `sim_attach` stream, on the attach loop the browser pane shares.
//!
//! A simulator belongs to the machine the project runs on. A local project's pane talks to this
//! user's daemon (an Android emulator on this PC); a remote project's pane to its machine's
//! daemon through the same virtual socket client its terminals use ([`MachineClients`]), so a
//! Mac's iOS simulator works exactly like a remote browser tab.
//!
//! Tauri surface (front end: `ui/src/services/sim.ts`): `sim_open` returns a session id and
//! streams every [`session::SimEvent`] over the caller's `Channel` as JSON, in stream order.
//! Frames stay the daemon's base64 JPEG strings. `sim_send` writes one `SimOp` (a protocol
//! `SimOp` JSON object; a missing `sim_id` means the session's simulator) on the session's
//! stream, where it acts as the person, and `sim_close` ends the session. One-shot ops (list,
//! open, shut down) go through `daemon_request` / `machine_request` like any other request.

pub mod drops;
pub mod session;

use std::sync::Arc;

use pu_core::protocol::SimOp;
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::daemon::DaemonState;
use crate::daemon::client::{DaemonClient, DaemonError};
use crate::daemon::machine::MachineClients;
use crate::viewer::Sessions;
use session::{SimOptions, SimSession};

/// Tauri state: the open simulator sessions by id.
pub struct SimState(Sessions<SimSession>);

impl Default for SimState {
    fn default() -> Self {
        Self(Sessions::new("simulator session"))
    }
}

impl SimState {
    /// Starts a session streaming to `channel` and returns its id.
    pub fn open(
        &self,
        client: DaemonClient,
        options: SimOptions,
        channel: Channel<InvokeResponseBody>,
    ) -> u32 {
        self.0
            .open(channel, |sink| SimSession::start(client, options, sink))
    }

    fn get(&self, id: u32) -> Result<Arc<SimSession>, DaemonError> {
        self.0.get(id)
    }

    /// Closes every session (the page that opened them is gone). Returns how many.
    pub fn clear(&self) -> usize {
        self.0.clear()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Open a session on simulator `sim_id` of `project_root`'s machine (`machine_id`'s daemon when
/// given). Returns the session id.
#[tauri::command]
pub async fn sim_open(
    daemon: State<'_, DaemonState>,
    machines: State<'_, MachineClients>,
    sims: State<'_, SimState>,
    project_root: String,
    sim_id: String,
    on_event: Channel<InvokeResponseBody>,
    machine_id: Option<String>,
) -> Result<u32, DaemonError> {
    let client = match machine_id {
        Some(machine) => machines.client(&machine),
        None => daemon.ready_lifecycle().await?.client().clone(),
    };
    Ok(sims.open(client, SimOptions::new(project_root, sim_id), on_event))
}

/// Write one op on the session's stream (dropped while it reconnects, except `resize`).
/// With `stream`, the live stream it was made for: it is dropped if another is live by then.
#[tauri::command]
pub fn sim_send(
    sims: State<'_, SimState>,
    session_id: u32,
    op: serde_json::Value,
    stream: Option<u64>,
) -> Result<(), DaemonError> {
    let op: SimOp =
        serde_json::from_value(op).map_err(|e| DaemonError::InvalidRequest(e.to_string()))?;
    let session = sims.get(session_id)?;
    match stream {
        Some(stream) => session.send_on(op, stream),
        None => session.send(op),
    }
    Ok(())
}

/// End the session and its stream. Closing an unknown id is a no-op.
#[tauri::command]
pub fn sim_close(sims: State<'_, SimState>, session_id: u32) {
    sims.0.remove(session_id);
}

#[cfg(test)]
mod tests {
    use super::session::{Saved, SimEvent};
    use super::*;
    use std::time::Duration;

    #[test]
    fn given_events_should_serialize_tagged_with_camel_case_fields() {
        let frame = serde_json::to_value(SimEvent::Frame {
            seq: 4,
            data: "/9j/".into(),
            width: 1170,
            height: 2532,
            rotation: 90,
        })
        .unwrap();
        assert_eq!(
            frame,
            serde_json::json!({"type": "frame", "seq": 4, "data": "/9j/", "width": 1170, "height": 2532, "rotation": 90})
        );
        let saved = serde_json::to_value(SimEvent::Saved {
            what: Saved::Screenshot,
            path: "/s.png".into(),
        })
        .unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"type": "saved", "what": "screenshot", "path": "/s.png"})
        );
    }

    #[test]
    fn given_pane_ops_should_decode_as_protocol_ops() {
        let op: SimOp = serde_json::from_value(serde_json::json!({
            "action": "input",
            "event": {"kind": "touch", "phase": "begin", "x": 0.5, "y": 0.25}
        }))
        .unwrap();
        assert!(matches!(op, SimOp::Input { sim_id: None, .. }));
    }

    #[tokio::test]
    async fn given_a_failed_channel_send_should_tear_the_session_down() {
        let dir = tempfile::tempdir().unwrap();
        let client = DaemonClient::local(&dir.path().join("pu.sock")).unwrap();
        let sims = SimState::default();
        let mut options = SimOptions::new("/p", "S1");
        options.timing.fast_delay = Duration::from_millis(10);
        let id = sims.open(
            client,
            options,
            Channel::new(|_| Err(tauri::Error::WebviewNotFound)),
        );
        for _ in 0..250 {
            if sims.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sims.is_empty(), "session {id} is still open");
        assert!(sims.get(id).is_err());
        assert_eq!(sims.clear(), 0);
    }
}
