//! A daemon connection bound to a device session (C45, R20).
//!
//! The bridge opens a connection per device request and binds it first
//! (`BindDeviceSession`). From then on every request on it is the device's:
//! a [`Principal::Peer`] for the device's certificate, checked against its
//! grants as a computer's are, plus `CheckGrant`, which only a bound
//! connection answers for a device (Rev 2.8.5 ruling 25). When the session
//! ends (the device left, was revoked, its certificate expired) the
//! connection gets a final `REVOKED` error and closes, mid-stream or not.

use std::sync::Arc;

use tokio::sync::{Notify, watch};

use super::{IpcReader, IpcServer, IpcWriter, read_frame, write_response};
use crate::engine::Engine;
use crate::engine_state::codes::REVOKED;
use crate::mesh::device::Bound;
use crate::principal::{PeerContext, Principal, ResolvedProject};
use pu_core::protocol::{Request, Response};

/// The session `session` names, or `REVOKED` for one this daemon doesn't
/// hold open.
pub(super) fn bind(engine: &Engine, session: &str) -> Result<Bound, Box<Response>> {
    engine
        .mesh_device_sessions()
        .get(session)
        .ok_or_else(|| Box::new(ended("this device session is not open")))
}

/// The device a peer computer's `AsDevice` names (MESH-AGG), as this
/// computer's signed roster has it: a device of this mesh, with its
/// certificate's serial and expiry, so the policy decides for it exactly as
/// for its own session here, with the relaying computer beside it, whose
/// grants every request and frame must meet too. `not_granted` for a computer that isn't
/// relaying as a computer, or a device the roster doesn't list.
pub(super) fn relayed_device(
    engine: &Engine,
    relay: &PeerContext,
    device: &str,
) -> Result<PeerContext, Box<Response>> {
    use pu_core::mesh::root::{MemberCert, MemberKind};
    let refuse =
        |message: String| Box::new(Response::error(crate::principal::NOT_GRANTED, message));
    if relay.cert.kind != MemberKind::Computer {
        return Err(refuse("only a machine relays for a device".into()));
    }
    let policy = engine
        .mesh_policy()
        .ok_or_else(|| refuse("this machine's mesh policy can't be read".into()))?;
    let entry = policy
        .members
        .iter()
        .find(|entry| entry.id == device && entry.kind == MemberKind::Device)
        .ok_or_else(|| refuse(format!("{device} is not a device of this mesh")))?;
    let expires_at = entry.cert_not_after.ok_or_else(|| {
        refuse(format!(
            "{device}'s certificate has no expiry in the policy"
        ))
    })?;
    let mut peer = PeerContext::new(MemberCert {
        member_id: entry.id.clone(),
        kind: MemberKind::Device,
        mesh_id: policy.mesh_id.clone(),
        serial: entry.cert_serial.clone(),
        spki: Vec::new(),
        se_spki: None,
        expires_at,
    });
    peer.session = relay.session;
    peer.relay = Some(Box::new(relay.cert.clone()));
    Ok(peer)
}

fn ended(message: &str) -> Response {
    Response::Error {
        code: REVOKED.into(),
        message: message.into(),
        detail: None,
    }
}

/// Resolves when the session is told to close or is gone.
async fn closed(watch: &mut watch::Receiver<Option<String>>) -> String {
    loop {
        if let Some(code) = watch.borrow_and_update().clone() {
            return code;
        }
        if watch.changed().await.is_err() {
            return "ended".into();
        }
    }
}

enum Step<T> {
    Done(T),
    Closed(String),
}

/// Serve one channel of a device's `pu-device/2` session (C1): the
/// daemon's own protocol, every request the device's, exactly as on a
/// connection bound to its session, with no bind and no acknowledgement.
pub(crate) async fn serve_channel(
    bound: Bound,
    stream: tokio::io::DuplexStream,
    engine: Arc<Engine>,
) {
    use tokio::io::AsyncWriteExt as _;
    let (read, write) = tokio::io::split(stream);
    let mut reader = tokio::io::BufReader::new(super::conn::ConnReader::peer(read));
    let mut writer = super::conn::ConnWriter::device_channel(write);
    let mut pending = Vec::new();
    serve_requests(bound, &mut reader, &mut pending, &mut writer, &engine).await;
    let _ = writer.shutdown().await;
}

/// Serve the bound connection until it ends or the session does.
pub(super) async fn serve(
    bound: Bound,
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
) {
    if write_response(writer, &Response::Ok).await.is_err() {
        return;
    }
    serve_requests(bound, reader, pending, writer, engine).await;
}

/// Every request of a bound connection or session channel, as the device.
async fn serve_requests(
    bound: Bound,
    reader: &mut IpcReader,
    pending: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
) {
    let mut watch = bound.closed.clone();
    // A device never shuts the daemon down (an admin request).
    let shutdown = Notify::new();
    loop {
        let frame = tokio::select! {
            frame = read_frame(reader, pending) => Step::Done(frame),
            code = closed(&mut watch) => Step::Closed(code),
        };
        let line = match frame {
            Step::Closed(code) => return close(writer, &code, bound.exact_close).await,
            Step::Done(Ok(super::Frame::Line(line))) => line,
            Step::Done(Ok(super::Frame::TooLarge)) => {
                return super::reject_frame_too_large(writer).await;
            }
            Step::Done(_) => return,
        };
        let request = serde_json::from_str::<Request>(line.trim()).ok();
        let mut peer = PeerContext::new(bound.cert.clone());
        peer.session = bound.mesh_session;
        // The device's budget across its sessions (C45): a stream holds its
        // permit until it ends.
        let Ok(permit) = bound.in_flight.clone().try_acquire_owned() else {
            let busy = Response::Error {
                code: crate::engine_state::codes::PEER_BUSY.into(),
                message: format!(
                    "this device has {} requests running here already",
                    crate::mesh::device::IN_FLIGHT
                ),
                detail: None,
            };
            audit(engine, &Principal::Peer(peer), request.as_ref(), &busy, 0);
            if write_response(writer, &busy).await.is_err() {
                return;
            }
            continue;
        };
        let started = std::time::Instant::now();
        // What only a bound connection answers for a device, whatever its
        // grants: a grant check (ruling 25), and the signed policy in force,
        // which the device refreshes from and checks itself (C46 "After
        // joining", C19).
        let answered = match &request {
            Some(Request::CheckGrant {
                op,
                project_id,
                any_project,
            }) => Some(engine.check_grant(
                &Principal::Peer(peer.clone()),
                op,
                project_id.as_deref(),
                *any_project,
            )),
            // The mesh's reads a device needs after joining: the signed
            // policy, and who the hub reports online and where (its routes,
            // C47). Neither changes anything.
            Some(read @ (Request::MeshPolicyGet | Request::MeshPresence)) => {
                Some(engine.handle_request(read.clone()).await)
            }
            // Its session here (C2.1), and what it may do (without a
            // subscription: one answer).
            Some(Request::DeviceHello { protocol_version }) => {
                Some(hello(engine, &bound, *protocol_version))
            }
            Some(Request::DeviceGrants { subscribe: false }) => {
                Some(engine.device_grants_report(&Principal::Peer(peer.clone())))
            }
            _ => None,
        };
        if let Some(response) = answered {
            let principal = Principal::Peer(peer);
            audit(engine, &principal, request.as_ref(), &response, 0);
            drop(permit);
            if write_response(writer, &response).await.is_err() {
                return;
            }
            continue;
        }
        // What it may do, again on every change, until the session ends or
        // the device hangs up (C2.1).
        if let Some(Request::DeviceGrants { subscribe: true }) = &request {
            let principal = Principal::Peer(peer);
            let step = grants_stream(engine, &principal, reader, writer, &mut watch).await;
            drop(permit);
            audit(engine, &principal, request.as_ref(), &Response::Ok, 0);
            match step {
                Step::Done(()) => return,
                Step::Closed(code) => return close(writer, &code, bound.exact_close).await,
            }
        }
        // Another machine of the mesh, for the device (MESH-AGG, C2.1): the
        // request goes as `AsDevice`, so that machine authorizes it for the
        // device and for this machine. One hop, operations only (and the
        // device's own grant reads there).
        if let Some(Request::MeshPeerCall {
            member,
            request: call,
        }) = &request
        {
            writer.restart_head();
            let principal = Principal::Peer(peer);
            // A device revoked here dials nothing, even before its session
            // has closed.
            if let Err(refusal) = engine.refuse_revoked(&principal) {
                audit(engine, &principal, request.as_ref(), &refusal, 0);
                drop(permit);
                if write_response(writer, &refusal).await.is_err() {
                    return;
                }
                continue;
            }
            let step = tokio::select! {
                more = super::relay::relay(
                    reader,
                    pending,
                    writer,
                    engine,
                    member,
                    call,
                    super::relay::Carry::Socket,
                    Some(bound.cert.member_id.as_str()),
                ) => Step::Done(more),
                code = closed(&mut watch) => Step::Closed(code),
            };
            drop(permit);
            crate::mesh::ingress::audit_request(
                engine,
                &principal,
                request.as_ref(),
                &crate::mesh::ingress::outcome(writer.first_line()),
                started.elapsed().as_millis(),
            );
            match step {
                Step::Done(true) => continue,
                Step::Done(false) => return,
                Step::Closed(code) => return close(writer, &code, bound.exact_close).await,
            }
        }
        // The project, resolved once for the authorization (MESH-ISSUE.29).
        peer.project = Some(match &request {
            Some(request) => engine.project_of(request).await,
            None => ResolvedProject::None,
        });
        let principal = Principal::Peer(peer);
        // Refused here, so the audit records why; dispatch checks again.
        if let Some(request) = &request
            && let Err(refusal) = engine.authorize_request(&principal, request).await
        {
            audit(engine, &principal, Some(request), &refusal, 0);
            drop(permit);
            if write_response(writer, &refusal).await.is_err() {
                return;
            }
            continue;
        }
        writer.restart_head();
        let step = tokio::select! {
            more = IpcServer::dispatch_request_as(
                &line, reader, pending, writer, engine, &shutdown, &principal,
            ) => Step::Done(more),
            code = closed(&mut watch) => Step::Closed(code),
        };
        drop(permit);
        // The outcome is the response's, as a computer's is (C26).
        let outcome = match (&request, &step) {
            (None, _) => "error:PARSE_ERROR".to_string(),
            (Some(_), Step::Closed(code)) if writer.first_line().is_none() => {
                format!("error:{code}")
            }
            (Some(_), _) => crate::mesh::ingress::outcome(writer.first_line()),
        };
        crate::mesh::ingress::audit_request(
            engine,
            &principal,
            request.as_ref(),
            &outcome,
            started.elapsed().as_millis(),
        );
        match step {
            Step::Done(true) => {}
            Step::Done(false) => return,
            Step::Closed(code) => return close(writer, &code, bound.exact_close).await,
        }
    }
}

/// `DeviceHello` (C2.1): the session the device holds here, or
/// `PROTOCOL_MISMATCH` when it speaks another protocol version, an `Error`
/// every version decodes, so the device can ask for an update.
fn hello(engine: &Engine, bound: &Bound, protocol_version: u32) -> Response {
    use pu_core::protocol::{DeviceHelloReport, PROTOCOL_VERSION};
    if protocol_version != PROTOCOL_VERSION {
        return Response::error(
            PROTOCOL_MISMATCH,
            format!(
                "this machine speaks protocol {PROTOCOL_VERSION} and this device \
                 {protocol_version}: update PurePoint"
            ),
        );
    }
    let rank = engine.mesh_policy_rank();
    Response::DeviceHello(DeviceHelloReport {
        session: bound.id.clone(),
        member_id: bound.cert.member_id.clone(),
        mesh_id: bound.cert.mesh_id.clone(),
        machine: engine
            .mesh_identity()
            .map(|identity| identity.me.member_id)
            .unwrap_or_default(),
        cert_serial: bound.cert.serial.clone(),
        admin_epoch: rank.admin_epoch,
        policy_version: rank.version,
        protocol_version: PROTOCOL_VERSION,
        address: bound.from.address.clone(),
        via_hub: bound.from.via_hub.clone(),
    })
}

/// The code for a device on another protocol version.
pub(crate) const PROTOCOL_MISMATCH: &str = "PROTOCOL_MISMATCH";

/// How often a grants subscription reads the grants again with no mesh
/// change (a grant's expiry, a local deny edited by hand).
const GRANTS_RECHECK: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(200)
} else {
    std::time::Duration::from_secs(30)
};

/// Serve a `DeviceGrants` subscription: the report now, then a new one each
/// time it changes, until the device sends anything or hangs up
/// (`Done`), or the session ends (`Closed`). A refusal (revoked, expired)
/// is written and ends the stream.
async fn grants_stream(
    engine: &Arc<Engine>,
    principal: &Principal,
    reader: &mut IpcReader,
    writer: &mut IpcWriter,
    watch: &mut watch::Receiver<Option<String>>,
) -> Step<()> {
    use tokio::io::AsyncReadExt as _;
    let mut changes = engine.mesh_changes();
    let mut last = None;
    loop {
        let report = engine.device_grants_report(principal);
        let refused = matches!(report, Response::Error { .. });
        let seen = serde_json::to_string(&report).ok();
        if seen.is_none() || last != seen {
            if write_response(writer, &report).await.is_err() {
                return Step::Done(());
            }
            last = seen;
        }
        if refused {
            return Step::Done(());
        }
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return Step::Done(());
                }
            }
            () = tokio::time::sleep(GRANTS_RECHECK) => {}
            _ = reader.read_u8() => return Step::Done(()),
            code = closed(watch) => return Step::Closed(code),
        }
    }
}

fn audit(
    engine: &Engine,
    principal: &Principal,
    request: Option<&Request>,
    response: &Response,
    ms: u128,
) {
    crate::mesh::ingress::audit_request(
        engine,
        principal,
        request,
        &crate::mesh::ingress::outcome_of(response),
        ms,
    );
}

/// The final line: an `Error` whose code is why the session ended
/// (`exact`, C2.1: `REVOKED`, `CERT_EXPIRED`, `SHUTDOWN`, …), or always
/// `REVOKED` for the bridge's bound connections. A session that ended
/// mid-line (a stream frame cut off) finishes that line first, so the
/// close reads as its own line rather than as a corrupt one.
pub(super) async fn close(writer: &mut IpcWriter, code: &str, exact: bool) {
    use tokio::io::AsyncWriteExt as _;
    if !writer.at_line_start() && writer.write_all(b"\n").await.is_err() {
        return;
    }
    let message = format!("the device session ended ({code})");
    let line = if exact {
        Response::error(code, message)
    } else {
        ended(&message)
    };
    let _ = write_response(writer, &line).await;
}
