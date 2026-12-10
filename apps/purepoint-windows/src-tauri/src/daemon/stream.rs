//! Requests whose reply is a stream of frames: a C5 `clone_project` answers with
//! `clone_progress` frames and then one terminal reply (`clone_project_result` or an error).
//!
//! `daemon_request` and `machine_request` return only the first reply, so these commands hold
//! the connection open and pass every reply line to the page over a Tauri channel until the
//! terminal one. The request is parsed as a `pu_core` `Request`, like every other command's, and
//! only a request that streams (`clone_project`) is accepted.

use std::time::Duration;

use pu_core::protocol::Request;
use serde_json::Value;
use tauri::State;
use tauri::ipc::Channel;
use tokio::io::AsyncWriteExt;

use super::DaemonState;
use super::client::{DaemonClient, DaemonError};
use super::machine::MachineClients;

/// How long the stream may go without a frame before the app gives up on it. A clone reports
/// progress as it goes, so a stream this quiet has stalled.
pub const FRAME_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// The page's request as a `Request`, refusing one the protocol does not know.
pub(crate) fn parse_request(json: Value) -> Result<Request, DaemonError> {
    serde_json::from_value(json).map_err(|e| DaemonError::InvalidRequest(e.to_string()))
}

/// The request's `request_id`, when it is a request that streams; otherwise why not.
pub(crate) fn stream_request_id(request: &Request) -> Result<&str, DaemonError> {
    match request {
        Request::CloneProject { request_id, .. } if !request_id.is_empty() => {
            Ok(request_id.as_str())
        }
        Request::CloneProject { .. } => Err(DaemonError::InvalidRequest(
            "`clone_project` needs a request_id".into(),
        )),
        _ => Err(DaemonError::InvalidRequest(
            "this request does not stream; send it with daemon_request".into(),
        )),
    }
}

/// Whether `frame` ends the stream for `request_id`: anything but that request's progress.
pub(crate) fn is_terminal(frame: &Value, request_id: &str) -> bool {
    let progress = frame.get("type").and_then(Value::as_str) == Some("clone_progress");
    let ours = frame.get("request_id").and_then(Value::as_str) == Some(request_id);
    !(progress && ours)
}

/// Send `request` on its own connection and pass every reply to `emit`, through the terminal
/// one. Stops early, without an error, when `emit` returns false (nothing reads the channel).
pub(crate) async fn stream_frames(
    client: &DaemonClient,
    request: &Request,
    idle_timeout: Duration,
    mut emit: impl FnMut(Value) -> bool,
) -> Result<(), DaemonError> {
    let request_id = stream_request_id(request)?.to_owned();
    let mut line =
        serde_json::to_vec(request).map_err(|e| DaemonError::InvalidRequest(e.to_string()))?;
    line.push(b'\n');
    let (mut reader, mut write) = client.connect().await?;
    write
        .write_all(&line)
        .await
        .map_err(|e| DaemonError::Io(format!("Sending to the daemon failed: {e}")))?;
    write
        .flush()
        .await
        .map_err(|e| DaemonError::Io(format!("Sending to the daemon failed: {e}")))?;
    loop {
        let next = tokio::time::timeout(idle_timeout, reader.next_line())
            .await
            .map_err(|_| DaemonError::Timeout(idle_timeout))?
            .map_err(|e| DaemonError::Io(format!("Reading from the daemon failed: {e}")))?;
        let Some(bytes) = next else {
            return Err(DaemonError::Eof);
        };
        let frame: Value = serde_json::from_slice(bytes).map_err(|e| DaemonError::Malformed {
            error: e.to_string(),
            preview: String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).into_owned(),
        })?;
        let terminal = is_terminal(&frame, &request_id);
        if !emit(frame) || terminal {
            return Ok(());
        }
    }
}

/// A streamed request to the local daemon (see the module docs). Never retried: a clone that
/// reached the daemon may already be running.
#[tauri::command]
pub async fn daemon_stream_request(
    state: State<'_, DaemonState>,
    json: Value,
    on_frame: Channel<Value>,
) -> Result<(), DaemonError> {
    let request = parse_request(json)?;
    stream_request_id(&request)?;
    let lifecycle = state.ready_lifecycle().await?;
    stream_frames(lifecycle.client(), &request, FRAME_IDLE_TIMEOUT, |frame| {
        on_frame.send(frame).is_ok()
    })
    .await
}

/// A streamed request to a machine's daemon, through the relay.
#[tauri::command]
pub async fn machine_stream_request(
    clients: State<'_, MachineClients>,
    machine_id: String,
    json: Value,
    on_frame: Channel<Value>,
) -> Result<(), DaemonError> {
    let request = parse_request(json)?;
    stream_request_id(&request)?;
    let client = clients.client(&machine_id);
    stream_frames(&client, &request, FRAME_IDLE_TIMEOUT, |frame| {
        on_frame.send(frame).is_ok()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::client::tests::{Reply, fake_daemon};
    use serde_json::json;

    fn clone_request() -> Request {
        parse_request(json!({
            "type": "clone_project",
            "request_id": "r-1",
            "remote_url": "git@github.com:me/notes.git",
            "dest_dir": "/Users/me/code/notes",
        }))
        .unwrap()
    }

    #[test]
    fn given_a_clone_request_should_stream_under_its_request_id() {
        assert_eq!(stream_request_id(&clone_request()).unwrap(), "r-1");
    }

    #[test]
    fn given_a_request_that_does_not_stream_should_refuse_it() {
        let health = parse_request(json!({ "type": "health" })).unwrap();
        assert!(matches!(
            stream_request_id(&health),
            Err(DaemonError::InvalidRequest(_))
        ));
        let empty_id = parse_request(json!({
            "type": "clone_project", "request_id": "", "remote_url": "x", "dest_dir": "y"
        }))
        .unwrap();
        assert!(matches!(
            stream_request_id(&empty_id),
            Err(DaemonError::InvalidRequest(_))
        ));
    }

    #[test]
    fn given_a_request_the_protocol_does_not_know_should_refuse_it_before_sending() {
        // Strict like daemon_request: a missing field or an unknown type never reaches a daemon.
        for json in [
            json!({ "type": "clone_project", "remote_url": "x", "dest_dir": "y" }),
            json!({ "type": "clone_everything" }),
        ] {
            assert!(matches!(
                parse_request(json),
                Err(DaemonError::InvalidRequest(_))
            ));
        }
    }

    #[test]
    fn given_each_frame_should_end_the_stream_only_on_a_reply_other_than_its_progress() {
        let progress =
            json!({"type":"clone_progress","request_id":"r-1","phase":"receiving","percent":42});
        let other = json!({"type":"clone_progress","request_id":"r-2","phase":"connecting"});
        let result = json!({"type":"clone_project_result","request_id":"r-1","project_root":"/x","identity":{}});
        let error = json!({"type":"error","code":"CANCELLED","message":"cancelled"});
        assert!(!is_terminal(&progress, "r-1"));
        assert!(is_terminal(&other, "r-1"));
        assert!(is_terminal(&result, "r-1"));
        assert!(is_terminal(&error, "r-1"));
    }

    #[tokio::test]
    async fn given_progress_then_a_result_should_emit_every_frame_through_the_result() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("stream.sock");
        let lines = [
            r#"{"type":"clone_progress","request_id":"r-1","phase":"connecting"}"#,
            r#"{"type":"clone_progress","request_id":"r-1","phase":"receiving","percent":42}"#,
            r#"{"type":"clone_project_result","request_id":"r-1","project_root":"/Users/me/code/notes","identity":{}}"#,
            r#"{"type":"clone_progress","request_id":"r-1","phase":"checkout"}"#,
        ];
        let server = fake_daemon(&socket, Reply::Line(lines.join("\n")));
        let client = DaemonClient::local(&socket).unwrap();
        let mut frames = Vec::new();
        stream_frames(&client, &clone_request(), FRAME_IDLE_TIMEOUT, |frame| {
            frames.push(frame);
            true
        })
        .await
        .unwrap();
        let kinds: Vec<_> = frames
            .iter()
            .map(|f| f["type"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            kinds,
            ["clone_progress", "clone_progress", "clone_project_result"]
        );
        server.abort();
    }

    #[tokio::test]
    async fn given_a_stream_that_closes_before_its_result_should_fail() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("closed.sock");
        let server = fake_daemon(&socket, Reply::Close);
        let client = DaemonClient::local(&socket).unwrap();
        let result = stream_frames(&client, &clone_request(), FRAME_IDLE_TIMEOUT, |_| true).await;
        assert_eq!(result, Err(DaemonError::Eof));
        server.abort();
    }

    #[tokio::test]
    async fn given_a_silent_daemon_should_time_out_between_frames() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("silent.sock");
        let server = fake_daemon(&socket, Reply::Silent);
        let client = DaemonClient::local(&socket).unwrap();
        let idle = Duration::from_millis(100);
        let result = stream_frames(&client, &clone_request(), idle, |_| true).await;
        assert_eq!(result, Err(DaemonError::Timeout(idle)));
        server.abort();
    }
}
