//! Browser panes: live views of the project's headless browser (protocol 15).
//!
//! - `session`: the stream half of `State/BrowserSession.swift`, one daemon connection per pane.
//!
//! The browser runs on the project's daemon's machine. A local project's pane talks to this
//! user's daemon; a remote project's pane to its machine's daemon through the same virtual socket
//! client its terminals use ([`MachineClients`]), so a remote browser works exactly like a
//! remote terminal.
//!
//! Tauri surface (front end: `ui/src/services/browser.ts`): `browser_open` returns a session id
//! and streams every [`session::BrowserEvent`] over the caller's `Channel` as JSON, in stream
//! order. Frames stay the daemon's base64 JPEG strings (`frame.data`): the page decodes them
//! straight into an image, so the backend never decodes and re-encodes them. `browser_send`
//! writes one `BrowserOp` (a protocol `BrowserOp` JSON object; a missing `tab_id` means the
//! session's tab) on the session's stream, and `browser_close` ends the session. One-shot
//! ops outside a stream (closing a tab whose last pane closed) go through `daemon_request` /
//! `machine_request` like any other request.

pub mod session;

use std::sync::Arc;

use pu_core::protocol::BrowserOp;
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::daemon::DaemonState;
use crate::daemon::client::{DaemonClient, DaemonError};
use crate::daemon::machine::MachineClients;
use crate::viewer::Sessions;
use session::{BrowserEvent, BrowserOptions, BrowserSession, BrowserSink};

/// A session's events as a [`BrowserSink`].
struct ToSink(crate::viewer::stream::Sink<BrowserEvent>);

impl BrowserSink for ToSink {
    fn event(&self, event: BrowserEvent) {
        (self.0)(event);
    }
}

/// Tauri state: the open browser sessions by id.
pub struct BrowserState(Sessions<BrowserSession>);

impl Default for BrowserState {
    fn default() -> Self {
        Self(Sessions::new("browser session"))
    }
}

impl BrowserState {
    /// Starts a session streaming to `channel` and returns its id.
    pub fn open(
        &self,
        client: DaemonClient,
        options: BrowserOptions,
        channel: Channel<InvokeResponseBody>,
    ) -> u32 {
        self.0.open(channel, |sink| {
            BrowserSession::start(client, options, Arc::new(ToSink(sink)))
        })
    }

    fn get(&self, id: u32) -> Result<Arc<BrowserSession>, DaemonError> {
        self.0.get(id)
    }

    fn remove(&self, id: u32) -> Option<Arc<BrowserSession>> {
        self.0.remove(id)
    }

    /// Closes every session (the page that opened them is gone). Returns how many.
    pub fn clear(&self) -> usize {
        self.0.clear()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Open a session on `project_root`'s browser (on `machine_id`'s daemon when given), showing
/// `tab_id`, or a new tab on `url` when there is none. Returns the session id.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn browser_open(
    daemon: State<'_, DaemonState>,
    machines: State<'_, MachineClients>,
    browser: State<'_, BrowserState>,
    project_root: String,
    tab_id: Option<String>,
    url: Option<String>,
    on_event: Channel<InvokeResponseBody>,
    machine_id: Option<String>,
) -> Result<u32, DaemonError> {
    let client = match machine_id {
        Some(machine) => machines.client(&machine),
        None => daemon.ready_lifecycle().await?.client().clone(),
    };
    let options = BrowserOptions::new(project_root, tab_id, url);
    Ok(browser.open(client, options, on_event))
}

/// Write one op on the session's stream (dropped while it reconnects, except `resize`).
/// With `stream`, the live stream it was made for: it is dropped if another is live by then.
#[tauri::command]
pub fn browser_send(
    browser: State<'_, BrowserState>,
    session_id: u32,
    op: serde_json::Value,
    stream: Option<u64>,
) -> Result<(), DaemonError> {
    let op: BrowserOp =
        serde_json::from_value(op).map_err(|e| DaemonError::InvalidRequest(e.to_string()))?;
    let session = browser.get(session_id)?;
    match stream {
        Some(stream) => session.send_on(op, stream),
        None => session.send(op),
    }
    Ok(())
}

/// End the session and its stream. Closing an unknown id is a no-op. The tab stays open.
#[tauri::command]
pub fn browser_close(browser: State<'_, BrowserState>, session_id: u32) {
    browser.remove(session_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn given_events_should_serialize_tagged_with_camel_case_fields() {
        let frame = serde_json::to_value(BrowserEvent::Frame {
            seq: 4,
            data: "/9j/".into(),
            width: 1280.0,
            height: 800.0,
        })
        .unwrap();
        assert_eq!(
            frame,
            serde_json::json!({"type": "frame", "seq": 4, "data": "/9j/", "width": 1280.0, "height": 800.0})
        );
        let retrying = serde_json::to_value(BrowserEvent::Retrying {
            attempt: 2,
            delay_ms: 300,
            message: "x".into(),
        })
        .unwrap();
        assert_eq!(
            retrying,
            serde_json::json!({"type": "retrying", "attempt": 2, "delayMs": 300, "message": "x"})
        );
        assert_eq!(
            serde_json::to_value(BrowserEvent::Closed).unwrap(),
            serde_json::json!({"type": "closed"})
        );
    }

    #[test]
    fn given_page_ops_should_decode_as_protocol_ops() {
        let op: BrowserOp =
            serde_json::from_value(serde_json::json!({"action": "frame_ack", "seq": 3})).unwrap();
        assert_eq!(
            op,
            BrowserOp::FrameAck {
                tab_id: None,
                seq: 3
            }
        );
    }

    #[tokio::test]
    async fn given_a_failed_channel_send_should_tear_the_session_down() {
        let dir = tempfile::tempdir().unwrap();
        let client = DaemonClient::local(&dir.path().join("pu.sock")).unwrap();
        let browser = BrowserState::default();
        let mut options = BrowserOptions::new("/p", Some("t1".into()), None);
        options.fast_delay = Duration::from_millis(10);
        let id = browser.open(
            client,
            options,
            Channel::new(|_| Err(tauri::Error::WebviewNotFound)),
        );
        for _ in 0..250 {
            if browser.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(browser.is_empty(), "session {id} is still open");
        assert!(browser.get(id).is_err());
        assert_eq!(browser.clear(), 0);
    }
}
