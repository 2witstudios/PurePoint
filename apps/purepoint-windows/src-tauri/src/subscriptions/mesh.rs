//! The local daemon's mesh stream (C44, `SubscribeMesh`): a snapshot of every roster computer
//! but this one, then one event per change, each replacing its member's whole entry (Rev 2.8.1
//! ruling 8). Settings › Machines & devices builds its rows from it (`ui/src/model/meshDeviceCatalog.ts`).
//!
//! Frames are raw `MeshFrame` JSON lines, not `Response`s. There is no acknowledgement: the
//! first snapshot is the subscription. A daemon that refuses (an `error` line, as an
//! older one sends) is retried with the backoff, like the local projects
//! stream; the daemon is local, so there is no gate. It never gives up while running.

use std::time::Instant;

use pu_core::protocol::{MeshFrame, Request, Response};

use super::projects::STABLE_AFTER;
use super::{
    Emit, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind, SubscriptionState, emit_state,
};
use crate::daemon::client::{DaemonClient, DaemonError, parse, write_request};

/// Runs until the task is aborted.
pub async fn run(client: DaemonClient, policy: RetryPolicy, emit: Emit) {
    let mut retries = Retries::new(policy);
    loop {
        let mut subscribed_at = None;
        let error = stream(&client, &emit, &mut subscribed_at).await;
        if subscribed_at.is_some_and(|at: Instant| at.elapsed() >= STABLE_AFTER) {
            retries = Retries::new(policy);
        }
        // `max_retries` is `None` for this stream, so `fail` never ends it.
        if !retries.fail() {
            return emit_state(
                &emit,
                SubscriptionKind::Mesh,
                None,
                SubscriptionState::Failed {
                    message: error.to_string(),
                },
            );
        }
        emit_state(
            &emit,
            SubscriptionKind::Mesh,
            None,
            retries.retrying(&error),
        );
        retries.sleep().await;
    }
}

/// What one line of the stream is.
#[derive(Debug, PartialEq)]
pub enum Line {
    Frame(Box<MeshFrame>),
    /// The daemon refused or ended the stream.
    Refused(String),
    /// Anything else; skipped.
    Other,
}

/// Read one line: a frame, or a refusal (an `error` reply).
pub fn read_line(line: &[u8]) -> Line {
    if let Ok(frame) = serde_json::from_slice::<MeshFrame>(line) {
        return Line::Frame(Box::new(frame));
    }
    match parse(line) {
        Ok(Response::Error { message, .. }) => Line::Refused(message),
        Err(error @ DaemonError::Busy(_)) => Line::Refused(error.to_string()),
        _ => Line::Other,
    }
}

async fn stream(
    client: &DaemonClient,
    emit: &Emit,
    subscribed_at: &mut Option<Instant>,
) -> DaemonError {
    let (mut reader, mut writer) = match client.connect().await {
        Ok(connection) => connection,
        Err(error) => return error,
    };
    if let Err(error) = write_request(&mut writer, &Request::SubscribeMesh).await {
        return error;
    }
    loop {
        let line = match reader.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => return DaemonError::Eof,
            Err(e) => return DaemonError::Io(format!("Reading from the daemon failed: {e}")),
        };
        match read_line(line) {
            Line::Frame(frame) => {
                if subscribed_at.is_none() {
                    *subscribed_at = Some(Instant::now());
                    emit_state(
                        emit,
                        SubscriptionKind::Mesh,
                        None,
                        SubscriptionState::Subscribed,
                    );
                }
                emit(SubscriptionEvent::Mesh(*frame));
            }
            Line::Refused(message) => {
                return DaemonError::Io(format!("Mesh subscribe failed: {message}"));
            }
            Line::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_raw_frames_should_read_snapshots_and_flat_events() {
        let snapshot: &[u8] = br#"{"type":"snapshot","members":[{"member_id":"m-a","state":"ok","since":1}],"pending":[],"device_sessions":[{"session":"7","member_id":"d-a","since":1,"address":"10.0.0.2:1","via_hub":true}],"admins":[],"founding":false,"root_key":false,"added_admins":false,"project_settings":{"version":0,"order":[],"projects":{}}}"#;
        let read = |line| match read_line(line) {
            Line::Frame(frame) => *frame,
            other => panic!("{other:?}"),
        };
        let MeshFrame::Snapshot {
            members,
            device_sessions,
            ..
        } = read(snapshot)
        else {
            panic!("snapshot");
        };
        assert_eq!(members[0].member_id, "m-a");
        assert!(device_sessions[0].via_hub);
        let event: &[u8] = br#"{"type":"event","member_id":"m-b","state":null,"since":2}"#;
        let MeshFrame::Event(entry) = read(event) else {
            panic!("event");
        };
        assert_eq!(entry.member_id, "m-b");
        assert_eq!(entry.state, None);
    }

    /// The daemon always sends a snapshot's pending joins, device sessions, admins and project
    /// settings (rulings 31 and 33, MESH-ISSUE.23, MESH-PROJ.6): a snapshot without one is not a frame, and never reaches
    /// the UI.
    #[test]
    fn given_a_snapshot_missing_a_field_should_not_read_it_as_a_frame() {
        for line in [
            br#"{"type":"snapshot","members":[],"device_sessions":[],"admins":[],"founding":false,"root_key":false,"added_admins":false,"project_settings":{"version":0,"order":[],"projects":{}}}"#.as_slice(),
            br#"{"type":"snapshot","members":[],"pending":[],"admins":[],"founding":false,"root_key":false,"added_admins":false,"project_settings":{"version":0,"order":[],"projects":{}}}"#,
            br#"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"admins":[],"founding":false,"root_key":false,"added_admins":false}"#,
            br#"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"project_settings":{"version":0,"order":[],"projects":{}}}"#,
            br#"{"type":"device_sessions","sessions":[{"session":"7","member_id":"d-a","since":1,"address":"","via_hub":"hub"}]}"#,
        ] {
            assert_eq!(read_line(line), Line::Other, "{}", String::from_utf8_lossy(line));
        }
    }

    #[test]
    fn given_an_error_reply_should_read_as_refused() {
        assert_eq!(
            read_line(br#"{"type":"error","code":"NOT_IN_MESH","message":"no mesh"}"#),
            Line::Refused("no mesh".into())
        );
        assert_eq!(read_line(b"{}"), Line::Other);
    }

    #[test]
    fn given_a_frame_should_emit_it_as_mesh_changed_unchanged() {
        let frame: MeshFrame =
            serde_json::from_str(r#"{"type":"event","member_id":"m-b","state":"ok","since":2}"#)
                .unwrap();
        let event = SubscriptionEvent::Mesh(frame);
        assert_eq!(event.name(), super::super::MESH_EVENT);
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({ "type": "event", "member_id": "m-b", "state": "ok", "since": 2 })
        );
    }
}
