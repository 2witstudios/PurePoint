//! `MeshPeerCall`: one request relayed to a mesh member over this
//! computer's session to it (P2, beyond C26: the local side of a remote
//! call). The request goes out on its own request channel (C24); every
//! line and stream byte the member answers with comes back on this
//! connection, and bytes the local client sends after the call (an attach
//! stream's input) go on to the member. A virtual machine socket (C41)
//! relays each request line it reads the same way.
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
//!
//! C43 (Rev 2.8 rulings 7 and 8): a refusal names what was refused. This
//! side fills `Error.detail` on its own refusals, and on a member's first
//! line where the member left a field out: the operation, the member, and
//! on an admin computer only (the one that can sign it) the exact
//! `pu mesh grant` that would allow it.

use std::sync::Arc;

use pu_core::protocol::{ErrorDetail, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::{IpcReader, IpcWriter, MAX_MESSAGE_SIZE, write_response};
use crate::engine::Engine;

/// How long a relay whose channel ended unexpectedly (or with its session)
/// waits for the session to end and record its closing code.
const SESSION_END_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The codes whose errors carry C43's detail.
pub(super) const DETAILED: &[&str] = &[
    crate::principal::NOT_GRANTED,
    crate::engine_state::codes::REVOKED,
    crate::engine_state::codes::PEER_UNREACHABLE,
    crate::engine_state::codes::PEER_IDENTITY,
    crate::engine_state::codes::PEER_VERSION,
    crate::engine_state::codes::PEER_BUSY,
    crate::engine_state::codes::CERT_EXPIRED,
    crate::engine_state::codes::NOT_IN_MESH,
];

/// How a relayed request is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Carry {
    /// `MeshPeerCall`: the call, then everything the client sends after it
    /// goes to the member, and the connection ends with the relay.
    Call,
    /// A virtual machine socket (C41): one request line at a time. A
    /// request that opens no stream ends with its answer and the
    /// connection reads the next; a streaming one holds the connection, as
    /// on `daemon.sock`. `Health` must answer the endpoint's member.
    Socket,
}

/// Relay `request` to `member`. Returns whether the connection may carry
/// another request.
pub(super) async fn relay(
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
    carry: Carry,
) -> bool {
    // Built only for a refusal: a relayed answer reads no mesh state.
    let detail = || Detail::of(engine, member, request);
    if let Some(refusal) = refuse_locally(request) {
        return write_response(writer, &detail().fill(refusal))
            .await
            .is_ok();
    }
    let route = match engine.mesh_route(member).await {
        Ok(route) => route,
        Err(error) => {
            return write_response(writer, &detail().fill(error.into_response()))
                .await
                .is_ok();
        }
    };
    let (remote_read, mut remote_write, _in_use) = match route.open().await {
        Ok(channel) => channel,
        Err(error) => {
            return write_response(writer, &detail().fill(error.into_response()))
                .await
                .is_ok();
        }
    };
    // A stream ends only when something ends it (its agent, its session);
    // any other request ends after its answer line.
    let streamed = !matches!(
        super::StreamMode::from_request(request),
        super::StreamMode::None
    ) || matches!(request, Request::CloneProject { .. });
    // On a socket a plain request sends its line alone: what the client
    // sends next is its next request.
    let upload_after = carry == Carry::Call || streamed;
    let Ok(mut line) = serde_json::to_vec(request) else {
        return false;
    };
    line.push(b'\n');
    if upload_after {
        // The call line, then whatever the client already sent after it.
        line.append(pending);
        line.extend_from_slice(reader.buffer());
        let buffered = reader.buffer().len();
        reader.consume(buffered);
    }
    if remote_write.write_all(&line).await.is_err() {
        return false;
    }
    // A socket's endpoint is named by member ID already.
    let health_of =
        (carry == Carry::Socket && matches!(request, Request::Health)).then_some(member);
    let mut answered = false;
    let download = async {
        let mut remote = BufReader::new(remote_read);
        let mut last = b'\n';
        let mut failed = false;
        // The first line is the answer or the refusal: read whole, so a
        // refusal can be completed (C43).
        let mut first = Vec::new();
        if (&mut remote)
            .take(MAX_MESSAGE_SIZE)
            .read_until(b'\n', &mut first)
            .await
            .is_err()
        {
            failed = true;
        }
        if !first.is_empty() {
            // Parsed only when it may change: a socket's `Health`, always
            // (C41), and otherwise a refusal (C43).
            let first = if completes(&first, health_of) {
                detail().complete_line(first, health_of)
            } else {
                first
            };
            if writer.write_all(&first).await.is_err() {
                return;
            }
            last = first[first.len() - 1];
            answered = first.contains(&b'\n');
        }
        let mut buffer = vec![0u8; 64 * 1024];
        while !failed {
            match remote.read(&mut buffer).await {
                Ok(0) => break,
                Err(_) => failed = true,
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
            let ended = Response::error(
                code.clone(),
                format!("the session to {member} closed: {code}"),
            );
            let _ = write_response(writer, &detail().fill(ended)).await;
            answered = false;
        }
        let _ = writer.flush().await;
    };
    if !upload_after {
        download.await;
        return answered;
    }
    let upload = async {
        let _ = tokio::io::copy(reader, &mut remote_write).await;
        let _ = remote_write.shutdown().await;
        // The client is done sending; the answer may still be coming.
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = download => {}
        () = upload => {}
    }
    false
}

/// Relay a `MeshPeerCall`. The connection ends with the relay.
pub(super) async fn handle_peer_call(
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
) -> bool {
    relay(
        reader,
        pending,
        writer,
        engine,
        member,
        request,
        Carry::Call,
    )
    .await
}

/// How every `Error` line starts: the daemon writes the tag first, compact.
pub(super) const ERROR_LINE: &[u8] = b"{\"type\":\"error\"";

/// Whether a member's first line is parsed and maybe completed: always
/// for a socket's `Health` (C41), whatever it looks like, and otherwise
/// only a refusal (C43), so an answer costs the relay no mesh state.
pub(super) fn completes(first: &[u8], health_of: Option<&str>) -> bool {
    health_of.is_some() || first.starts_with(ERROR_LINE)
}

/// What this side knows to put in a refusal's detail (C43).
pub(super) struct Detail {
    pub(super) op: String,
    pub(super) member_id: String,
    /// This computer's member ID, when it holds the root key (an admin):
    /// only then is a grant hint filled (ruling 7).
    pub(super) admin_me: Option<String>,
}

impl Detail {
    fn of(engine: &Engine, member: &str, request: &Request) -> Self {
        let member_id = engine
            .resolve_member(member)
            .unwrap_or_else(|_| member.to_string());
        Self {
            op: crate::principal::operation_name(request),
            member_id,
            admin_me: engine.mesh_admin_member_id(),
        }
    }

    /// `response` with its detail completed, if it is a mesh refusal.
    pub(super) fn fill(&self, response: Response) -> Response {
        let Response::Error {
            code,
            message,
            detail,
        } = response
        else {
            return response;
        };
        if !DETAILED.contains(&code.as_str()) {
            return Response::Error {
                code,
                message,
                detail,
            };
        }
        let mut detail = detail.map(|detail| *detail).unwrap_or_default();
        detail.op.get_or_insert_with(|| self.op.clone());
        let member_id = detail
            .member_id
            .get_or_insert_with(|| self.member_id.clone())
            .clone();
        // This side's own `CERT_EXPIRED` (the dial or the session) is the
        // member's certificate; a member's own refusal says `self` already.
        if code == crate::engine_state::codes::CERT_EXPIRED {
            detail.whose.get_or_insert_with(|| "peer".to_string());
        }
        // Never a hint from the member: only an admin here may offer one.
        detail.grant_hint = None;
        if code == crate::principal::NOT_GRANTED {
            detail.grant_hint = self
                .admin_me
                .as_deref()
                .and_then(|me| grant_hint(me, &member_id, &detail));
        }
        Response::Error {
            code,
            message,
            detail: Some(Box::new(detail)),
        }
    }

    /// A member's first answer line, completed (C43) and, for a socket's
    /// `Health`, checked against the endpoint's member (C41).
    pub(super) fn complete_line(&self, line: Vec<u8>, health_of: Option<&str>) -> Vec<u8> {
        let Ok(response) = serde_json::from_slice::<Response>(&line) else {
            return line;
        };
        let replaced = match response {
            Response::HealthReport { machine_id, .. }
                if health_of.is_some() && machine_id.as_deref() != health_of =>
            {
                self.fill(Response::error(
                    crate::engine_state::codes::PEER_IDENTITY,
                    format!(
                        "{} answered as {}",
                        self.member_id,
                        machine_id.as_deref().unwrap_or("no machine")
                    ),
                ))
            }
            error @ Response::Error { .. } => self.fill(error),
            _ => return line,
        };
        let Ok(mut json) = serde_json::to_vec(&replaced) else {
            return line;
        };
        if line.ends_with(b"\n") {
            json.push(b'\n');
        }
        json
    }
}

/// The `pu mesh grant` an admin would run to allow what was refused: IDs
/// and operation names only, never a path (ruling 7). `None` for an
/// operation no grant can allow.
fn grant_hint(me: &str, member_id: &str, detail: &ErrorDetail) -> Option<String> {
    let op = detail.op.as_deref()?;
    if !crate::principal::is_grantable(op) {
        return None;
    }
    let mut hint = format!("pu mesh grant --from {me} --to {member_id} --ops {op}");
    if let Some(project) = detail
        .project_id
        .as_deref()
        .filter(|id| id.starts_with("p-"))
        .filter(|_| op != pu_core::mesh::policy::OP_PROJECTS)
    {
        hint.push_str(" --projects ");
        hint.push_str(project);
    }
    Some(hint)
}

/// Why `request` is not relayed at all: it is not an operation, or it is a
/// call onward to another member.
fn refuse_locally(request: &Request) -> Option<Response> {
    use crate::principal::{NOT_GRANTED, RequestClass, classify};
    let message = if matches!(request, Request::MeshPeerCall { .. }) {
        "a call is relayed one hop only: a nested MeshPeerCall is refused"
    } else if classify(request) != RequestClass::Operation {
        "only operations are relayed to a member"
    } else {
        return None;
    };
    Some(Response::error(NOT_GRANTED, message))
}
