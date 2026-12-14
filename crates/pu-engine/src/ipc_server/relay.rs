//! `MeshPeerCall`: one request relayed to a mesh member over this
//! computer's session to it (P2, beyond C26: the local side of a remote
//! call). The request goes out on its own request channel (C24); every
//! line and stream byte the member answers with comes back on this
//! connection, and bytes the local client sends after the call (an attach
//! stream's input) go on to the member.
//!
//! C24 Rev 2.5.1:
//! - Only an operation (`RequestClass::Operation`) is relayed. Anything
//!   else, a nested `MeshPeerCall` included (no multi-hop), is refused here
//!   with `not_granted` before any dial.
//! - The member alone authorizes the request (C26): it goes out exactly as
//!   given, and this side adds nothing.
//! - A local hang-up closes the channel, which ends the request there as a
//!   local hang-up would.
//! - The relay's error codes are the router's (`mesh_route`, the outbound
//!   router P3's `machine:` addressing reuses) and the member's, unchanged.
//! - A session that closes under an open call ends it with one last error
//!   line naming the session's code (`REVOKED`, `CERT_EXPIRED`, …), on a
//!   line of its own (review #8).

use std::sync::Arc;

use pu_core::protocol::Request;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

use super::{IpcReader, IpcWriter, write_response};
use crate::engine::Engine;

/// How long a relay whose channel ended unexpectedly (or with its session)
/// waits for the session to end and record its closing code.
const SESSION_END_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Relay `request` to `member`. The connection ends with the relay.
pub(super) async fn handle_peer_call(
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
) -> bool {
    if let Some(refusal) = refuse_locally(request) {
        return write_response(writer, &refusal).await.is_ok();
    }
    let route = match engine.mesh_route(member).await {
        Ok(route) => route,
        Err(error) => return write_response(writer, &error.into_response()).await.is_ok(),
    };
    let (mut remote_read, mut remote_write, _in_use) = match route.open().await {
        Ok(channel) => channel,
        Err(error) => return write_response(writer, &error.into_response()).await.is_ok(),
    };
    let Ok(mut line) = serde_json::to_vec(request) else {
        return false;
    };
    line.push(b'\n');
    // The call line, then whatever the client already sent after it.
    line.append(pending);
    line.extend_from_slice(reader.buffer());
    let buffered = reader.buffer().len();
    reader.consume(buffered);
    if remote_write.write_all(&line).await.is_err() {
        return false;
    }
    let upload = async {
        let _ = tokio::io::copy(reader, &mut remote_write).await;
        let _ = remote_write.shutdown().await;
        // The client is done sending; the answer may still be coming.
        std::future::pending::<()>().await;
    };
    // A stream ends only when something ends it (its agent, its session);
    // any other request ends after its answer line.
    let streamed = !matches!(
        super::StreamMode::from_request(request),
        super::StreamMode::None
    ) || matches!(request, Request::CloneProject { .. });
    let download = async {
        let mut buffer = vec![0u8; 64 * 1024];
        let mut last = b'\n';
        let mut answered = false;
        let mut failed = false;
        loop {
            match remote_read.read(&mut buffer).await {
                Ok(0) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
                Ok(n) => {
                    if writer.write_all(&buffer[..n]).await.is_err() {
                        return;
                    }
                    last = buffer[n - 1];
                    answered |= buffer[..n].contains(&b'\n');
                }
            }
        }
        // An end the request did not explain may be its session closing,
        // whose code can be recorded a moment after the channel's EOF
        // (MESH-ISSUE.30): wait briefly for it. An answered request whose
        // session is open ends at once.
        let unexpected = failed || streamed || !answered;
        let wait = if unexpected || route.session.is_closed() {
            SESSION_END_WAIT
        } else {
            std::time::Duration::ZERO
        };
        if let Some(code) = route.session.ended_within(wait).await {
            if last != b'\n' {
                let _ = writer.write_all(b"\n").await;
            }
            let ended = pu_core::protocol::Response::Error {
                message: format!("the session to {member} closed: {code}"),
                code,
                detail: None,
            };
            let _ = write_response(writer, &ended).await;
        }
        let _ = writer.flush().await;
    };
    tokio::select! {
        () = download => {}
        () = upload => {}
    }
    false
}

/// Why `request` is not relayed at all: it is not an operation, or it is a
/// call onward to another member.
fn refuse_locally(request: &Request) -> Option<pu_core::protocol::Response> {
    use crate::principal::{NOT_GRANTED, RequestClass, classify};
    let message = if matches!(request, Request::MeshPeerCall { .. }) {
        "a call is relayed one hop only: a nested MeshPeerCall is refused"
    } else if classify(request) != RequestClass::Operation {
        "only operations are relayed to a member"
    } else {
        return None;
    };
    Some(pu_core::protocol::Response::Error {
        code: NOT_GRANTED.into(),
        message: message.into(),
        detail: None,
    })
}
