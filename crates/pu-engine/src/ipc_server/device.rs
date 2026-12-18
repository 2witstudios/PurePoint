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
        return Err(refuse("only a computer relays for a device".into()));
    }
    let policy = engine
        .mesh_policy()
        .ok_or_else(|| refuse("this computer's mesh policy can't be read".into()))?;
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
    let mut watch = bound.closed.clone();
    // A device never shuts the daemon down (an admin request).
    let shutdown = Notify::new();
    loop {
        let frame = tokio::select! {
            frame = read_frame(reader, pending) => Step::Done(frame),
            code = closed(&mut watch) => Step::Closed(code),
        };
        let line = match frame {
            Step::Closed(code) => return close(writer, &code).await,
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
            Step::Closed(code) => return close(writer, &code).await,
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

/// The final `REVOKED` line. A session that ended mid-line (a stream
/// frame cut off) finishes that line first, so the bridge reads the close
/// as its own line rather than as a corrupt one.
pub(super) async fn close(writer: &mut IpcWriter, code: &str) {
    use tokio::io::AsyncWriteExt as _;
    if !writer.at_line_start() && writer.write_all(b"\n").await.is_err() {
        return;
    }
    let _ = write_response(
        writer,
        &ended(&format!("the device session ended ({code})")),
    )
    .await;
}
