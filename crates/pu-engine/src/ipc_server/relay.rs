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
//! side fills `Error.detail` on its own refusals and on every error line a
//! member sends, first or later, whatever its key order: the operation,
//! the routed member (always this side's, never the member's word), a
//! project only when it is a well-formed project ID, and on an admin
//! computer only (the one that can sign it) the exact `pu mesh grant` that
//! would allow it. A member's own hint never reaches the client.

use std::sync::Arc;

use pu_core::protocol::{ErrorDetail, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::{IpcReader, IpcWriter, write_response};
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
    crate::engine_state::codes::NOT_IN_ROSTER,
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

/// Relay `request` to `member`, for the device `device` when the
/// connection is bound to one's session (MESH-AGG: sent as `AsDevice`, so
/// the member authorizes it for the device and for this computer). Returns
/// whether the connection may carry another request.
#[allow(clippy::too_many_arguments)]
pub(super) async fn relay(
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
    carry: Carry,
    device: Option<&str>,
) -> bool {
    // Built only for a refusal: a relayed answer reads no mesh state.
    let detail = || Detail::of(engine, member, request);
    if let Some(refusal) = refuse_locally(request, device.is_some()) {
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
    // Which side's certificate a closed session's `CERT_EXPIRED` names.
    let whose = |response: Response| match route.session.expired_whose() {
        Some(whose) => response.with_detail(ErrorDetail {
            whose: Some(whose.to_string()),
            ..ErrorDetail::default()
        }),
        None => response,
    };
    let (remote_read, mut remote_write, _in_use) = match route.open().await {
        Ok(channel) => channel,
        Err(error) => {
            return write_response(writer, &detail().fill(whose(error.into_response())))
                .await
                .is_ok();
        }
    };
    // A stream ends only when something ends it (its agent, its session);
    // any other request ends after its answer line.
    let streamed = !matches!(
        super::StreamMode::from_request(request),
        super::StreamMode::None
    ) || matches!(
        request,
        Request::CloneProject { .. } | Request::SubscribeMachineStats
    );
    // On a socket a plain request sends its line alone: what the client
    // sends next is its next request.
    let upload_after = carry == Carry::Call || streamed;
    let sent = match device {
        Some(device) => Request::AsDevice {
            device: device.to_string(),
            request: Box::new(request.clone()),
        },
        None => request.clone(),
    };
    let Ok(mut line) = serde_json::to_vec(&sent) else {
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
        let Some(Relayed {
            last,
            answered: lines,
            failed,
        }) = relay_lines(&mut remote, writer, &detail, health_of).await
        else {
            return;
        };
        answered = lines;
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
            let _ = write_response(writer, &detail().fill(whose(ended))).await;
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

/// What [`relay_lines`] passed on.
pub(super) struct Relayed {
    /// The last byte written (`\n` when nothing was).
    pub(super) last: u8,
    /// Whether a whole line was written.
    pub(super) answered: bool,
    /// Whether the member's bytes ended in a read error or an overlong line.
    pub(super) failed: bool,
}

/// Pass the member's lines on to the client, line by line, so every line
/// passes [`Detail::complete_line`] (C43): a refusal is completed, and no
/// line carries a hint, a member ID or a project this side did not check,
/// the first or any later one in a stream. `health_of` checks the first
/// line only. Lines are batched into one write while the member's bytes are
/// already here. `None` when the client could not be written to.
pub(super) async fn relay_lines<R, W>(
    remote: &mut BufReader<R>,
    writer: &mut W,
    detail: &impl Fn() -> Detail,
    health_of: Option<&str>,
) -> Option<Relayed>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut relayed = Relayed {
        last: b'\n',
        answered: false,
        failed: false,
    };
    let mut out = Vec::new();
    let mut first = true;
    let mut built: Option<Detail> = None;
    loop {
        let mut line = Vec::new();
        let read = (&mut *remote)
            .take(MAX_RELAYED_LINE + 1)
            .read_until(b'\n', &mut line)
            .await;
        match read {
            Ok(0) => {}
            Err(_) => relayed.failed = true,
            Ok(_) if line.len() as u64 > MAX_RELAYED_LINE => {
                // Not seen whole, so not checked: never passed on.
                tracing::warn!("a relayed line exceeds {MAX_RELAYED_LINE} bytes");
                relayed.failed = true;
                line.clear();
            }
            Ok(_) => {}
        }
        let ended = line.is_empty() || relayed.failed;
        if !line.is_empty() {
            let health = if first { health_of } else { None };
            first = false;
            // Built once, and only for a line that may change.
            let line = if health.is_some() || may_be_error(&line) {
                built.get_or_insert_with(detail).complete_line(line, health)
            } else {
                line
            };
            if let Some(&end) = line.last() {
                relayed.last = end;
                relayed.answered |= line.contains(&b'\n');
                out.extend_from_slice(&line);
            }
        }
        if ended || remote.buffer().is_empty() || out.len() >= 64 * 1024 {
            if writer.write_all(&out).await.is_err() {
                return None;
            }
            out.clear();
        }
        if ended {
            return Some(relayed);
        }
    }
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
        None,
    )
    .await
}

/// The longest line a member may send through the relay: it is held whole
/// to be checked, and the largest answer (an attachment read, 64 MiB as
/// base64) fits.
pub(super) const MAX_RELAYED_LINE: u64 = 128 * 1024 * 1024;

/// Whether `line` may decode to an `Error`: its tag spells `error`,
/// literally or with a `\u` escape (the only escape that spells a letter).
/// Any other line passes unparsed, so an answer costs the relay nothing.
pub(super) fn may_be_error(line: &[u8]) -> bool {
    contains(line, b"error") || contains(line, b"\\u")
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// A JSON object's top-level members, or `None` when a key repeats: a
/// client may read either copy, so such a line is never passed on.
struct Members(Option<serde_json::Map<String, serde_json::Value>>);

impl<'de> serde::Deserialize<'de> for Members {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Members;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Members, A::Error> {
                let mut members = serde_json::Map::new();
                let mut repeated = false;
                while let Some((key, value)) = access.next_entry::<String, serde_json::Value>()? {
                    repeated |= members.insert(key, value).is_some();
                }
                Ok(Members((!repeated).then_some(members)))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// An `Error` rebuilt from its members: only the fields the protocol
/// names, so nothing else a member put in the line reaches the client.
fn error_of(mut members: serde_json::Map<String, serde_json::Value>) -> Response {
    let mut text = |key: &str| match members.remove(key) {
        Some(serde_json::Value::String(text)) => text,
        _ => String::new(),
    };
    let (code, message) = (text("code"), text("message"));
    let detail = members
        .remove("detail")
        .and_then(|detail| serde_json::from_value::<ErrorDetail>(detail).ok())
        .map(Box::new);
    Response::Error {
        code,
        message,
        detail,
    }
}

/// An operation name as a grant spells one.
fn is_operation_name(op: &str) -> bool {
    !op.is_empty() && op.len() <= 64 && op.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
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

    /// `response` with its detail completed, if it is a mesh refusal, and
    /// any detail it carries checked: the member ID is the routed member's,
    /// an operation, project or `whose` that is not well formed is dropped,
    /// and the grant hint is this side's alone (an admin's), never the
    /// member's.
    pub(super) fn fill(&self, response: Response) -> Response {
        let Response::Error {
            code,
            message,
            detail,
        } = response
        else {
            return response;
        };
        let detailed = DETAILED.contains(&code.as_str());
        let Some(mut detail) = detail
            .map(|detail| *detail)
            .or_else(|| detailed.then(ErrorDetail::default))
        else {
            return Response::Error {
                code,
                message,
                detail: None,
            };
        };
        detail.op = Some(
            detail
                .op
                .filter(|op| is_operation_name(op))
                .unwrap_or_else(|| self.op.clone()),
        );
        detail.member_id = Some(self.member_id.clone());
        detail.project_id = detail
            .project_id
            .filter(|id| pu_core::git_identity::is_project_id(id));
        detail.whose = detail
            .whose
            .filter(|whose| whose == "self" || whose == "peer");
        // This side's own `CERT_EXPIRED` (the dial or the session) is the
        // member's certificate; a member's own refusal says `self` already.
        if code == crate::engine_state::codes::CERT_EXPIRED {
            detail.whose.get_or_insert_with(|| "peer".to_string());
        }
        // Never a hint from the member: only an admin here may offer one,
        // and only when a grant can allow what was refused.
        detail.grant_hint = None;
        if code == crate::principal::NOT_GRANTED && detail.grantable != Some(false) {
            detail.grant_hint = self
                .admin_me
                .as_deref()
                .and_then(|me| grant_hint(me, &self.member_id, &detail));
        }
        Response::Error {
            code,
            message,
            detail: Some(Box::new(detail)),
        }
    }

    /// A line from the member as the client may read it: an `Error`
    /// rebuilt and completed (C43), and for a socket's `Health` (the first
    /// line, `health_of`) an answer from another machine replaced with
    /// `PEER_IDENTITY` (C41). A line whose top-level keys repeat and that
    /// may be an `Error` is dropped (empty). Any other line is unchanged.
    pub(super) fn complete_line(&self, line: Vec<u8>, health_of: Option<&str>) -> Vec<u8> {
        if health_of.is_none() && !may_be_error(&line) {
            return line;
        }
        let Ok(Members(members)) = serde_json::from_slice::<Members>(&line) else {
            return line;
        };
        let Some(members) = members else {
            tracing::warn!(member = %self.member_id, "dropped a relayed line with a repeated key");
            return Vec::new();
        };
        let tag = members.get("type").and_then(serde_json::Value::as_str);
        let machine_id = members
            .get("machine_id")
            .and_then(serde_json::Value::as_str);
        let replaced = match (tag, health_of) {
            (Some("error"), _) => self.fill(error_of(members)),
            (Some("health_report"), Some(member)) if machine_id != Some(member) => {
                self.fill(Response::error(
                    crate::engine_state::codes::PEER_IDENTITY,
                    format!(
                        "{} answered as {}",
                        self.member_id,
                        machine_id.unwrap_or("no machine")
                    ),
                ))
            }
            _ => return line,
        };
        let Ok(mut json) = serde_json::to_vec(&replaced) else {
            return Vec::new();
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
    // A group operation is never limited to projects (C42).
    if let Some(project) = detail
        .project_id
        .as_deref()
        .filter(|id| id.starts_with("p-") && pu_core::git_identity::is_project_id(id))
        .filter(|_| !pu_core::mesh::policy::GROUP_OPS.contains(&op))
    {
        hint.push_str(" --projects ");
        hint.push_str(project);
    }
    Some(hint)
}

/// Why `request` is not relayed at all: it is not an operation, or it is a
/// call onward to another member.
fn refuse_locally(request: &Request, for_device: bool) -> Option<Response> {
    use crate::principal::{NOT_GRANTED, RequestClass, classify};
    let message = if matches!(request, Request::MeshPeerCall { .. }) {
        "a call is relayed one hop only: a nested MeshPeerCall is refused"
    } else if for_device
        && matches!(
            request,
            Request::CheckGrant { .. } | Request::DeviceGrants { subscribe: false }
        )
    {
        // The device's grants there, which the member answers (MESH-AGG).
        return None;
    } else if classify(request) != RequestClass::Operation {
        "only operations are relayed to a member"
    } else {
        return None;
    };
    Some(Response::error(NOT_GRANTED, message))
}
