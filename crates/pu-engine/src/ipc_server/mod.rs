use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, Semaphore};

use pu_transport::budget::Opening;
use pu_transport::{Endpoint, Listener, PeerIdentity, Stream};

const MAX_MESSAGE_SIZE: u64 = 1024 * 1024; // 1MB
/// The part of a line that needs no memory set aside: it is in what every
/// channel is charged ([`pu_transport::mux::CHANNEL_COST`]).
const SHORT_LINE: usize = 8 * 1024;
/// The app holds a status and a workspace stream per open project plus one attach
/// stream per terminal pane, all for as long as they are open, so this must sit
/// well above what a busy session uses.
const MAX_CONNECTIONS: usize = 1024;
const ATTACH_OUTPUT_CHUNK_SIZE: usize = 64 * 1024;
/// How long a new connection may take to send its first complete request.
/// Streams and request loops have no idle limit once a request has arrived.
const FIRST_LINE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// How long a client gets to take the reply to a browser `open` before the tab
/// it opened is closed again rather than left behind.
const OPEN_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

use crate::engine::Engine;
use crate::parts::{Part, Parts};
use crate::principal::Principal;
use pu_core::protocol::{Request, Response};

use caller::{Caller, Said};

type IpcReader = BufReader<conn::ConnReader>;
type IpcWriter = conn::ConnWriter;

mod caller;
pub(crate) mod conn;
pub(crate) mod device;
mod machines;
mod relay;
mod signals;
mod streams;
mod viewed;

#[cfg(test)]
mod caller_tests;
#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod principal_tests;
#[cfg(test)]
mod relay_tests;
#[cfg(test)]
mod tests;

// Unread bytes mean the client moved on; otherwise ask the transport, since
// tokio may not yet have registered a readiness event for an already-visible
// EOF. Checked before polling delivery, which can enqueue an OS write.
fn operation_disconnected(reader: &IpcReader) -> bool {
    !reader.buffer().is_empty() || reader.get_ref().peer_sent_or_closed()
}

enum StreamMode {
    None,
    Attach(String, Option<pu_core::protocol::Replay>, Option<String>),
    Workspace(String),
    Status(String),
    Conversation(String, Option<usize>),
    Projects,
    Fs {
        root: String,
        recursive: bool,
    },
    Browser(String),
    Sim {
        project_root: String,
        sim_id: String,
    },
    /// An upload with more chunks to come, by upload ID.
    Upload(String),
}

impl StreamMode {
    fn from_request(request: &Request) -> Self {
        match request {
            Request::Attach {
                agent_id,
                replay,
                client_id,
            } => Self::Attach(agent_id.clone(), *replay, client_id.clone()),
            Request::SubscribeWorkspace { project_root } => Self::Workspace(project_root.clone()),
            Request::SubscribeStatus { project_root } => Self::Status(project_root.clone()),
            Request::ConversationSubscribe { agent_id, limit } => {
                Self::Conversation(agent_id.clone(), *limit)
            }
            Request::SubscribeProjects => Self::Projects,
            Request::SubscribeFs { root, recursive } => Self::Fs {
                root: root.clone(),
                recursive: *recursive,
            },
            Request::BrowserAttach { project_root, .. } => Self::Browser(project_root.clone()),
            Request::SimAttach {
                project_root,
                sim_id,
            } => Self::Sim {
                project_root: project_root.clone(),
                sim_id: sim_id.clone(),
            },
            Request::AttachFile {
                upload_id,
                done: false,
                ..
            } => Self::Upload(upload_id.clone()),
            _ => Self::None,
        }
    }
}

/// What one bounded read of a newline-delimited request produced.
#[derive(Debug, PartialEq, Eq)]
enum Frame {
    Line(String),
    Eof,
    /// `MAX_MESSAGE_SIZE` bytes without a newline. The rest of the frame is
    /// still unread, so the connection can never be resynchronized.
    TooLarge,
}

/// Reads the next line. `pending` holds a partial line across calls, which
/// makes this cancel-safe inside `select!`: a read interrupted by another
/// branch resumes where it stopped instead of losing bytes. The size limit
/// is applied to raw bytes before UTF-8 decoding, and invalid UTF-8 in a
/// complete line is an `InvalidData` error.
///
/// A peer's line longer than [`SHORT_LINE`] waits for its memory in the
/// member's budget before the rest is read. What it turns out not to take is
/// given back at once, the rest when the next line is asked for.
async fn read_frame(reader: &mut IpcReader, pending: &mut Vec<u8>) -> std::io::Result<Frame> {
    if pending.is_empty() {
        reader.get_mut().release_line();
    }
    if pending.len() < SHORT_LINE {
        let short = (SHORT_LINE - pending.len()) as u64;
        reader.take(short).read_until(b'\n', pending).await?;
    }
    if pending.len() >= SHORT_LINE && !pending.ends_with(b"\n") {
        reader.get_mut().line_room(MAX_MESSAGE_SIZE as usize).await;
        let budget = MAX_MESSAGE_SIZE.saturating_sub(pending.len() as u64);
        reader.take(budget).read_until(b'\n', pending).await?;
        reader.get_mut().line_read(pending.len());
    }
    // Without a newline, read_until stopped at the size limit or at EOF.
    if !pending.ends_with(b"\n") && pending.len() as u64 >= MAX_MESSAGE_SIZE {
        return Ok(Frame::TooLarge);
    }
    if pending.is_empty() {
        return Ok(Frame::Eof);
    }
    // A complete line, or a final unterminated one at EOF.
    let line = String::from_utf8(std::mem::take(pending))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(Frame::Line(line))
}

fn parse_stream_request(line: &str) -> Option<Request> {
    serde_json::from_str(line.trim()).ok()
}

/// Best-effort error for an oversized frame; the caller closes the connection.
async fn reject_frame_too_large(writer: &mut IpcWriter) {
    let resp = Response::Error {
        code: "FRAME_TOO_LARGE".into(),
        message: format!("request exceeds {MAX_MESSAGE_SIZE} bytes without a newline"),
        detail: None,
    };
    let _ = write_response(writer, &resp).await;
}

/// Commands for an app that subscribed to a workspace.
type WorkspaceRequests = tokio::sync::mpsc::Receiver<crate::engine::WorkspaceRequest>;

/// How far a request got before its stream, if it has one.
enum Answered {
    /// It is over; whether the connection goes on to its next request.
    Done(bool),
    Stream(StreamMode, Box<Response>, Option<WorkspaceRequests>),
}

/// What one peer request channel carried, for the audit (C26): the request,
/// if it parsed, and the start of the first response line.
#[derive(Debug, Default)]
pub(crate) struct PeerExchange {
    pub request: Option<Request>,
    /// The request's `agent_id` field, if it has one.
    pub agent_id: Option<String>,
    /// The request's project ID as authorization resolves it, taken before
    /// the request runs (a killed agent no longer names its project).
    pub project: Option<String>,
    /// The device a relaying computer made the request for (MESH-AGG).
    pub device: Option<String>,
    pub response: Option<Vec<u8>>,
    /// What an agent there may do with the apps here, for a call of a tool
    /// that uses them.
    pub trust: Option<pu_core::roles::Trust>,
    /// Which rules that call went by there.
    pub used: String,
}

#[derive(serde::Deserialize)]
struct AgentField {
    agent_id: Option<String>,
}

/// Only processes running as the daemon's own user may use the endpoint. The
/// 0600 socket mode or the pipe's owner-only DACL already says so; this holds
/// even if those are changed.
type PeerCheck = fn(&PeerIdentity) -> bool;

/// Whether `peer` may use this connection. The client writes first, so an
/// identity accept could not read (an elevated or other-session Windows
/// client) is settled from its first bytes, within `timeout`.
async fn confirm_peer(
    stream: &Stream,
    peer: PeerIdentity,
    peer_allowed: PeerCheck,
    timeout: std::time::Duration,
) -> bool {
    let pid = peer.pid;
    match tokio::time::timeout(timeout, stream.confirm_peer(peer)).await {
        Ok(peer) if peer_allowed(&peer) => true,
        Ok(_) => {
            tracing::warn!(peer_pid = ?pid, "rejecting connection from another user");
            false
        }
        Err(_) => {
            tracing::warn!(peer_pid = ?pid, "rejecting connection: its user was not confirmed in time");
            false
        }
    }
}

pub struct IpcServer {
    listener: Listener,
    engine: Arc<Engine>,
    shutdown: Arc<Notify>,
    conn_limit: Arc<Semaphore>,
    first_line_timeout: std::time::Duration,
    peer_allowed: PeerCheck,
}

impl IpcServer {
    pub fn bind(socket_path: &Path, engine: Engine) -> Result<Self, std::io::Error> {
        // Replaces a stale Unix socket and makes it owner-only whatever the
        // umask; on Windows creates the private first pipe instance.
        // Connections accepted before the mode is set are still held to the
        // peer check in `run`.
        let listener = Listener::bind(&Endpoint::for_socket(socket_path)?)?;
        let engine = Arc::new(engine);
        // Every served registry is pruned, so the projects stream always opens.
        engine.start_registry_prune();
        Ok(Self {
            listener,
            engine,
            shutdown: Arc::new(Notify::new()),
            conn_limit: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            first_line_timeout: FIRST_LINE_TIMEOUT,
            peer_allowed: PeerIdentity::is_same_user,
        })
    }

    /// Override the concurrent connection cap (defaults to `MAX_CONNECTIONS`).
    #[cfg(test)]
    pub(crate) fn with_connection_limit(mut self, limit: usize) -> Self {
        self.conn_limit = Arc::new(Semaphore::new(limit));
        self
    }

    /// Override how long a connection may wait before its first request.
    #[cfg(test)]
    pub(crate) fn with_first_line_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.first_line_timeout = timeout;
        self
    }

    /// Override the peer check (defaults to [`PeerIdentity::is_same_user`]).
    #[cfg(test)]
    pub(crate) fn with_peer_check(mut self, check: PeerCheck) -> Self {
        self.peer_allowed = check;
        self
    }

    /// Get a reference to the engine for starting background tasks.
    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    pub async fn run(mut self) -> Result<(), std::io::Error> {
        let mut signals = signals::ShutdownSignals::new()?;
        // The virtual machine sockets (C41) follow the mesh state for as
        // long as this server runs, and are removed when it stops.
        let _virtual_sockets = machines::VirtualSockets::start(
            self.engine.clone(),
            self.conn_limit.clone(),
            self.peer_allowed,
        );

        loop {
            tokio::select! {
                accept = self.listener.accept() => {
                    // A failed accept (e.g. EMFILE) is transient: never let it end
                    // the server and strand every running agent.
                    let (stream, peer) = match accept {
                        Ok(accepted) => accepted,
                        Err(e) => {
                            tracing::warn!("accept failed: {e}");
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            continue;
                        }
                    };
                    // Never wait for a permit: waiting here would stall accepting,
                    // shutdown and signals, and parking the stream in a task would
                    // let stalled clients pile up descriptors past the cap.
                    let Ok(permit) = self.conn_limit.clone().try_acquire_owned() else {
                        tracing::warn!("connection limit reached; rejecting connection");
                        reject_busy(stream);
                        continue;
                    };
                    let engine = self.engine.clone();
                    let shutdown = self.shutdown.clone();
                    let first_line_timeout = self.first_line_timeout;
                    let peer_allowed = self.peer_allowed;
                    tokio::spawn(async move {
                        let _permit = permit;
                        // First: its process may be gone while it is waited for.
                        let caller = Caller::of(&engine, peer.pid);
                        if !confirm_peer(&stream, peer, peer_allowed, first_line_timeout).await {
                            return; // dropping the stream closes it
                        }
                        Self::handle_connection(
                            stream, engine, caller, shutdown, first_line_timeout,
                        )
                        .await;
                    });
                }
                _ = self.shutdown.notified() => {
                    tracing::info!("shutdown requested via IPC");
                    return Ok(());
                }
                () = self.engine.restart_wanted() => {
                    tracing::info!("restart requested (MESH-ADMIN)");
                    return Ok(());
                }
                name = signals.recv() => {
                    tracing::info!("received {name}, shutting down");
                    return Ok(());
                }
            }
        }
    }

    async fn handle_connection(
        stream: Stream,
        engine: Arc<Engine>,
        mut caller: Caller,
        shutdown: Arc<Notify>,
        first_line_timeout: std::time::Duration,
    ) {
        let (reader, writer) = stream.into_split();
        let mut reader = BufReader::new(conn::ConnReader::local(reader));
        let mut writer = conn::ConnWriter::local(writer);
        let mut pending = Vec::new();
        // A connection that never sends a request would hold a permit forever.
        let mut asked = false;
        loop {
            let next = read_frame(&mut reader, &mut pending);
            let frame = if asked {
                next.await
            } else {
                match tokio::time::timeout(first_line_timeout, next).await {
                    Ok(frame) => frame,
                    Err(_) => {
                        tracing::debug!("closing connection that sent no request");
                        return;
                    }
                }
            };
            let line = match frame {
                Ok(Frame::Line(line)) => line,
                Ok(Frame::TooLarge) => {
                    writer.answers(engine.asked(caller.principal(), None, None).await);
                    return reject_frame_too_large(&mut writer).await;
                }
                Ok(Frame::Eof) | Err(_) => return,
            };
            let more = match caller.said(&engine, &line, None).await {
                Said::Identified => continue,
                Said::Refused(refusal) => {
                    let _ = write_response(&mut writer, &refusal).await;
                    return;
                }
                Said::Unreadable(refusal, entry) => {
                    writer.answers(entry);
                    write_response(&mut writer, &refusal).await.is_ok()
                }
                Said::Request(request, entry) => {
                    writer.answers(entry);
                    reader.get_mut().ends_with(caller.over(&engine));
                    let answer = Self::dispatch(
                        *request,
                        &mut reader,
                        &mut pending,
                        &mut writer,
                        &engine,
                        &shutdown,
                        caller.principal(),
                    );
                    crate::callers::with_proof(caller.is_proven(), answer).await
                }
            };
            // One that ended without a word is recorded as that.
            writer.answers(None);
            // Outside a stream, a run that is over is told so when it asks for
            // something again.
            if !more || reader.get_mut().is_over() {
                return;
            }
            asked = true;
        }
    }

    /// Serve one mesh peer request channel (C24): one request line, its
    /// response and any stream, all through the same dispatch as a local
    /// connection but on behalf of `principal` (C26). Closing the channel
    /// cancels the request as a local hang-up does. Returns what the audit
    /// records.
    pub(crate) async fn serve_peer_channel(
        stream: pu_transport::mux::MuxStream,
        engine: Arc<Engine>,
        principal: Principal,
    ) -> PeerExchange {
        let mut reader = BufReader::new(conn::ConnReader::peer(stream.reader));
        let mut writer = conn::ConnWriter::peer(stream.writer);
        let mut pending = Vec::new();
        // A peer can never shut the daemon down (an admin request), so
        // nothing listens here.
        let shutdown = Notify::new();
        let first = tokio::time::timeout(FIRST_LINE_TIMEOUT, read_frame(&mut reader, &mut pending));
        let line = match first.await {
            Ok(Ok(Frame::Line(line))) => line,
            Ok(Ok(Frame::TooLarge)) => {
                reject_frame_too_large(&mut writer).await;
                let _ = writer.shutdown().await;
                return PeerExchange {
                    response: writer.first_line().map(<[u8]>::to_vec),
                    ..PeerExchange::default()
                };
            }
            _ => return PeerExchange::default(),
        };
        let mut request = serde_json::from_str::<Request>(line.trim()).ok();
        let mut line = line;
        // For an agent there with a role, or in a role approved there
        // (ROLE-6). Its own computer has checked what its role allows; what
        // depends on whom it is about is checked here.
        let mut principal = principal;
        if let Principal::Peer(peer) = &mut principal
            && peer.cert.kind == pu_core::mesh::root::MemberKind::Computer
        {
            request = match request {
                Some(Request::Within {
                    mut access,
                    agent,
                    approved,
                    person,
                    asks,
                    plans,
                    signs,
                    job,
                    request: inner,
                }) => {
                    let Ok(inner_line) = serde_json::to_string(&inner) else {
                        return PeerExchange::default();
                    };
                    access.read_by(engine.own_member_id().as_deref(), &peer.cert.member_id);
                    let first = match approved.is_empty() {
                        true => None,
                        false => engine.confirm_first(&Principal::Peer(peer.clone())),
                    };
                    peer.within = crate::principal::Within {
                        access: Arc::new(access),
                        approved: crate::principal::ApprovedThere {
                            digests: approved.into(),
                            confirm_first: first.map(Into::into),
                        },
                        agent,
                        person,
                        asks,
                        plans,
                        signs,
                        job,
                    };
                    line = inner_line;
                    Some(*inner)
                }
                request => request,
            };
        }
        // A computer relaying for a device (MESH-AGG): the request runs as
        // the device, once the relaying computer may make it too.
        let mut relayed = None;
        if let (
            Some(Request::AsDevice {
                device: id,
                request: inner,
            }),
            Principal::Peer(relay),
        ) = (&request, &principal)
        {
            match device::relayed_device(&engine, relay, id) {
                Ok(device) => {
                    let Ok(inner_line) = serde_json::to_string(inner) else {
                        return PeerExchange::default();
                    };
                    relayed = Some(device);
                    line = inner_line;
                    request = Some((**inner).clone());
                }
                Err(refusal) => {
                    let device = Some(id.clone());
                    let inner = Some((**inner).clone());
                    let _ = write_response(&mut writer, &refusal).await;
                    let _ = writer.shutdown().await;
                    return PeerExchange {
                        request: inner,
                        device,
                        response: writer.first_line().map(<[u8]>::to_vec),
                        ..PeerExchange::default()
                    };
                }
            }
        }
        let agent_id = serde_json::from_str::<AgentField>(line.trim())
            .ok()
            .and_then(|field| field.agent_id);
        // The project, resolved once here for the authorization (every
        // check of this request reads it from the principal) and the audit
        // (MESH-ISSUE.29).
        let resolved = match &request {
            Some(request) => engine.project_of(request).await,
            None => crate::principal::ResolvedProject::None,
        };
        let project = match &resolved {
            crate::principal::ResolvedProject::Id(id) => Some(id.clone()),
            _ => None,
        };
        let principal = match principal {
            Principal::Peer(mut peer) => {
                peer.project = Some(resolved.clone());
                Principal::Peer(peer)
            }
            other => other,
        };
        let device_id = relayed
            .as_ref()
            .map(|device| device.member_id().to_string());
        let principal = match relayed {
            None => principal,
            Some(mut device) => {
                device.project = Some(resolved);
                if let Principal::Peer(relay) = &principal {
                    device.within = relay.within.clone();
                }
                let device = Principal::Peer(device);
                // A grant check is the device's own (ruling 25); anything else
                // runs as the device, checked for the relaying computer too.
                let parts = Parts::wire(writer.account()).0;
                let answer = match &request {
                    Some(Request::CheckGrant {
                        op,
                        project_id,
                        any_project,
                    }) => {
                        Some(engine.check_grant(&device, op, project_id.as_deref(), *any_project))
                    }
                    // Its grants here, once (C2.1): a subscription is served
                    // only on the device's own session.
                    Some(Request::DeviceGrants { subscribe: false }) => {
                        let report = || async { engine.device_grants_report(&device) };
                        Some(parts.again(0, report).await.unwrap_or_else(Response::from))
                    }
                    _ => None,
                };
                if let Some(answer) = answer {
                    let _ = write_end(&mut writer, &parts, &answer).await;
                    let _ = writer.shutdown().await;
                    return PeerExchange {
                        request,
                        agent_id,
                        project,
                        device: device_id,
                        response: writer.first_line().map(<[u8]>::to_vec),
                        trust: None,
                        used: String::new(),
                    };
                }
                device
            }
        };
        let access = principal.access();
        let trust = request.as_ref();
        let trust = trust.and_then(|request| engine.trust_of(&access, request));
        // A call names no agent of its own.
        let agent_id = match (&principal, &request) {
            (Principal::Peer(peer), Some(Request::OwnToolCall { .. })) => {
                let agent = peer.within.agent.as_ref();
                agent.map(|agent| agent.agent_id.clone())
            }
            _ => agent_id,
        };
        Self::dispatch_request_as(
            &line,
            &mut reader,
            &mut pending,
            &mut writer,
            &engine,
            &shutdown,
            &principal,
        )
        .await;
        let _ = writer.shutdown().await;
        PeerExchange {
            request,
            agent_id,
            project,
            device: device_id,
            response: writer.first_line().map(<[u8]>::to_vec),
            trust,
            used: writer.used(),
        }
    }

    /// Answer one request line on behalf of `principal`. Returns `true` to
    /// continue the connection loop, `false` to break.
    async fn dispatch_request_as(
        line: &str,
        reader: &mut IpcReader,
        pending: &mut Vec<u8>,
        writer: &mut IpcWriter,
        engine: &Arc<Engine>,
        shutdown: &Notify,
        principal: &Principal,
    ) -> bool {
        match serde_json::from_str(line.trim()) {
            Ok(request) => {
                Self::dispatch(
                    request, reader, pending, writer, engine, shutdown, principal,
                )
                .await
            }
            Err(error) => {
                let refusal = Response::error("PARSE_ERROR", error.to_string());
                write_response(writer, &refusal).await.is_ok()
            }
        }
    }

    /// [`Self::dispatch_request_as`], once it is read.
    async fn dispatch(
        request: Request,
        reader: &mut IpcReader,
        pending: &mut Vec<u8>,
        writer: &mut IpcWriter,
        engine: &Arc<Engine>,
        shutdown: &Notify,
        principal: &Principal,
    ) -> bool {
        // Each in memory of its own, held only as long as it runs: most
        // channels wait for a request, or stream.
        let answered = Box::pin(Self::answer(
            request, reader, pending, writer, engine, shutdown, principal,
        ))
        .await;
        match answered {
            Answered::Done(more) => more,
            Answered::Stream(mode, response, workspace) => {
                Self::stream(
                    mode, *response, workspace, reader, pending, writer, engine, principal,
                )
                .await
            }
        }
    }

    /// Answer a request, up to the start of the stream it asks for.
    async fn answer(
        mut request: Request,
        reader: &mut IpcReader,
        pending: &mut Vec<u8>,
        writer: &mut IpcWriter,
        engine: &Arc<Engine>,
        shutdown: &Notify,
        principal: &Principal,
    ) -> Answered {
        // Before anything else looks at the request: a revoked peer gets REVOKED for
        // everything (C20), including the streamed requests below (clone, attach,
        // subscriptions), and an admin request a principal may not call must neither
        // shut the daemon down nor open a stream.
        if let Err(refusal) = engine.authorize_request(principal, &request).await {
            return Answered::Done(write_response(writer, &refusal).await.is_ok());
        }
        reader.get_ref().prove();
        if let Err(response) = engine.prepare_request(&mut request).await {
            return Answered::Done(write_response(writer, &response).await.is_ok());
        }
        // A device's attach client ID is its own (C2.1), before the stream
        // reads it.
        principal.scope_client_id(&mut request);
        if let Request::MeshPeerCall {
            member,
            request: call,
        } = &request
        {
            return Answered::Done(
                Box::pin(relay::handle_peer_call(
                    reader, pending, writer, engine, principal, member, call,
                ))
                .await,
            );
        }
        if matches!(request, Request::SubscribeMesh) {
            return Answered::Done(
                Box::pin(streams::handle_mesh_stream(reader, pending, writer, engine)).await,
            );
        }
        // It is answered as a stream, so it never comes to `answer_in_parts`.
        if matches!(request, Request::RegisterApp { .. })
            && let Err(refusal) = engine.may_leave_for_others(principal, &request).await
        {
            return Answered::Done(write_response(writer, &refusal).await.is_ok());
        }
        if let Request::RegisterApp {
            path,
            version,
            can_update,
        } = request
        {
            return Answered::Done(
                Box::pin(streams::handle_app_stream(
                    reader, pending, writer, engine, path, version, can_update,
                ))
                .await,
            );
        }
        if matches!(request, Request::SubscribeMachineStats) {
            return Answered::Done(
                Box::pin(streams::handle_machine_stats_stream(
                    reader, pending, writer, engine,
                ))
                .await,
            );
        }
        // The hub's project mirror (MESH-MIRROR): a bundle out, or one in.
        if matches!(request, Request::MirrorFetch { .. }) {
            let by = principal.launched_by();
            return Answered::Done(
                Box::pin(engine.serve_mirror_fetch(writer, &request, &by))
                    .await
                    .is_ok(),
            );
        }
        if matches!(request, Request::MirrorPush { .. }) {
            if !pending.is_empty() {
                return Answered::Done(false);
            }
            return Answered::Done(
                Box::pin(engine.serve_mirror_push(reader, writer, &request))
                    .await
                    .is_ok(),
            );
        }
        if let Request::CloneProject {
            request_id,
            remote_url,
            dest_dir,
        } = &request
        {
            return Answered::Done(
                Box::pin(streams::handle_clone_stream(
                    reader, pending, writer, engine, principal, request_id, remote_url, dest_dir,
                ))
                .await,
            );
        }
        if let Request::OwnToolCall { call } = request {
            return Answered::Done(
                Box::pin(streams::handle_tool_call(
                    reader, pending, writer, engine, principal, call,
                ))
                .await,
            );
        }
        let is_shutdown = matches!(request, Request::Shutdown);
        let stream_mode = StreamMode::from_request(&request);
        // A browser `open` whose reply cannot be delivered made a tab nobody knows the
        // id of: it is closed again below.
        let opened_browser_in = match &request {
            Request::Browser {
                project_root,
                op: pu_core::protocol::BrowserOp::Open { .. },
            } => Some(project_root.clone()),
            _ => None,
        };

        let cancel_on_disconnect = matches!(
            &request,
            Request::Input {
                cancel_on_disconnect: true,
                ..
            }
        );
        if cancel_on_disconnect && operation_disconnected(reader) {
            return Answered::Done(false);
        }
        // What a long reply holds until its end is written.
        let (parts, mut batches) = Parts::wire(writer.account());
        // Boxed, or a request that waits for room holds this twice over.
        let reply = Box::pin(crate::callers::acting_for(
            engine.callers(),
            principal,
            engine.answer_in_parts(principal, request, &parts),
        ));
        let response = if cancel_on_disconnect {
            tokio::select! {
                biased;
                _ = reader.read_u8() => return Answered::Done(false),
                response = write_batches(writer, &parts, &mut batches, reply) => response,
            }
        } else {
            write_batches(writer, &parts, &mut batches, reply).await
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                drop(parts);
                end_opening(writer, &error).await;
                return Answered::Done(false);
            }
        };
        // Listen before acknowledging, so a command sent right after the ack reaches this app.
        let workspace_rx = match (&stream_mode, &response) {
            (StreamMode::Workspace(root), Response::WorkspaceSubscribed) => {
                Some(engine.subscribe_workspace(root).await)
            }
            _ => None,
        };
        // A tab this request opened belongs to whoever reads the reply. A client that
        // stops reading must not hold it open: its write is bounded, and on failure
        // or timeout the tab is closed again. This is best effort: a reply written in
        // full but never read is not detected, and that tab stays open (listed, and
        // closed by the idle stop like any other) until someone closes it.
        let written = if matches!(
            stream_mode,
            StreamMode::Attach(..) | StreamMode::Conversation(..)
        ) {
            Ok(())
        } else if opened_browser_in.is_some() {
            let write = write_end(writer, &parts, &response);
            match tokio::time::timeout(OPEN_REPLY_TIMEOUT, write).await {
                Ok(written) => written,
                Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
            }
        } else {
            write_end(writer, &parts, &response).await
        };
        drop(parts);
        if let Err(error) = written {
            // A reused tab was open before this request; it stays.
            if let (Some(root), Response::BrowserTab { tab, reused: false }) =
                (&opened_browser_in, &response)
            {
                let close = pu_core::protocol::BrowserOp::Close {
                    tab_id: Some(tab.tab_id.clone()),
                };
                engine
                    .browsers()
                    .handle(root, close, crate::browser::Caller::Agent)
                    .await;
            }
            if is_shutdown {
                shutdown.notify_one();
            }
            drop(response);
            end_opening(writer, &error).await;
            return Answered::Done(false);
        }

        if is_shutdown {
            shutdown.notify_one();
            return Answered::Done(false);
        }

        Answered::Stream(stream_mode, Box::new(response), workspace_rx)
    }

    /// Serve the stream an answered request asked for, if any. Returns
    /// whether the connection goes on to its next request.
    #[allow(clippy::too_many_arguments)]
    async fn stream(
        stream_mode: StreamMode,
        response: Response,
        workspace_rx: Option<WorkspaceRequests>,
        reader: &mut IpcReader,
        pending: &mut Vec<u8>,
        writer: &mut IpcWriter,
        engine: &Arc<Engine>,
        principal: &Principal,
    ) -> bool {
        match stream_mode {
            StreamMode::Attach(agent_id, replay, client_id) => {
                if !matches!(response, Response::AttachReady { .. }) {
                    let _ = write_response(writer, &response).await;
                    return false;
                }
                return Box::pin(streams::handle_attach_stream(
                    reader, pending, writer, engine, principal, &agent_id, replay, client_id,
                ))
                .await;
            }
            StreamMode::Workspace(project_root) => {
                if let Some(rx) = workspace_rx {
                    return Box::pin(streams::handle_workspace_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        principal,
                        &project_root,
                        rx,
                    ))
                    .await;
                }
            }
            StreamMode::Status(project_root) => {
                if matches!(response, Response::StatusSubscribed) {
                    return Box::pin(streams::handle_status_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        &project_root,
                    ))
                    .await;
                }
            }
            StreamMode::Conversation(agent_id, limit) => {
                // The stream writes its own first frame, taken under the same
                // lock as its subscription, so no change falls between them.
                if !matches!(response, Response::Ok) {
                    return write_response(writer, &response).await.is_ok();
                }
                return Box::pin(streams::handle_conversation_stream(
                    reader, pending, writer, engine, &agent_id, limit, principal,
                ))
                .await;
            }
            StreamMode::Projects => {
                if matches!(response, Response::ProjectsSubscribed) {
                    return Box::pin(streams::handle_projects_stream(
                        reader, pending, writer, engine,
                    ))
                    .await;
                }
            }
            StreamMode::Fs { root, recursive } => {
                if matches!(response, Response::FsSubscribed) {
                    // A watch stream never returns to request mode: if the
                    // watcher fails after `FsSubscribed`, closing the
                    // connection is the client's unambiguous resubscribe signal.
                    Box::pin(streams::handle_fs_stream(
                        reader, pending, writer, engine, principal, &root, recursive,
                    ))
                    .await;
                    return false;
                }
            }
            StreamMode::Browser(project_root) => {
                if let Response::BrowserAttached { tab } = &response {
                    return Box::pin(viewed::handle_browser_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        principal,
                        &project_root,
                        &tab.tab_id,
                    ))
                    .await;
                }
            }
            StreamMode::Sim {
                project_root,
                sim_id,
            } => {
                if matches!(response, Response::SimAttached { .. }) {
                    return Box::pin(viewed::handle_sim_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        principal,
                        &project_root,
                        &sim_id,
                    ))
                    .await;
                }
            }
            StreamMode::Upload(upload_id) => {
                if matches!(response, Response::AttachFileResult { .. }) {
                    return Box::pin(streams::handle_upload_stream(
                        reader, pending, writer, engine, principal, &upload_id,
                    ))
                    .await;
                }
            }
            StreamMode::None => {}
        }

        true
    }
}

/// A task that ends with its owner.
/// Best-effort BUSY reply to a connection over the limit, then close it.
///
/// Unix writes without waiting; a partial or failed write is ignored since
/// the stream is closed right after. A freshly connected Windows pipe has no
/// write readiness yet, so `try_write` would drop the line for some clients
/// (WIN-1.2 finding 1): there the line is written by a short-lived task with
/// a 1 s timeout, at most `MAX_BUSY_WRITERS` at a time. Over-cap clients
/// beyond those are closed without a line.
fn reject_busy(stream: Stream) {
    let resp = Response::Error {
        code: "BUSY".into(),
        message: "daemon connection limit reached".into(),
        detail: None,
    };
    let Ok(mut json) = serde_json::to_vec(&resp) else {
        return;
    };
    json.push(b'\n');
    #[cfg(unix)]
    {
        let _ = stream.try_write(&json);
    }
    #[cfg(windows)]
    {
        const MAX_BUSY_WRITERS: usize = 128;
        static BUSY_WRITERS: Semaphore = Semaphore::const_new(MAX_BUSY_WRITERS);
        let Ok(permit) = BUSY_WRITERS.try_acquire() else {
            return;
        };
        tokio::spawn(async move {
            let _permit = permit;
            let mut stream = stream;
            let write = stream.write_all(&json);
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), write).await;
        });
    }
}

/// Write one reply. A peer's long one has its memory set aside in the
/// member's budget, for itself and for its line, before the line is built.
async fn write_response(writer: &mut IpcWriter, response: &Response) -> std::io::Result<()> {
    let _room = match writer.account() {
        Some(account) => match pu_core::protocol::json_len(response) {
            ..SHORT_LINE => None,
            bytes if 2 * bytes > account.largest() => {
                let too_large = crate::parts::TooLarge {
                    bytes: 2 * bytes,
                    most: account.largest(),
                };
                return write_covered(writer, &too_large.into()).await;
            }
            bytes => Some(account.reserve(2 * bytes).await),
        },
        None => None,
    };
    write_covered(writer, response).await
}

/// Write one line whose memory `parts` already set aside: a batch, or the end
/// of a reply that came in batches.
async fn write_covered(writer: &mut IpcWriter, response: &Response) -> std::io::Result<()> {
    writer.write_all(&line_of(response)?).await
}

/// Write a reply's end.
async fn write_end(
    writer: &mut IpcWriter,
    parts: &Parts,
    response: &Response,
) -> std::io::Result<()> {
    if parts.holds_room() {
        let opening = parts.opening();
        unless_ended(opening.as_deref(), write_covered(writer, response)).await
    } else {
        write_response(writer, response).await
    }
}

/// Run `write`, unless its `opening` loses its place meanwhile: then it is
/// dropped with all it holds, and the error is one [`end_opening`] knows.
async fn unless_ended<T>(
    opening: Option<&Opening>,
    write: impl Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    let ended = async {
        match opening {
            Some(opening) => opening.ended().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        written = write => written,
        () = ended => Err(std::io::ErrorKind::ResourceBusy.into()),
    }
}

/// A write failed. If that is because an opening lost its place, say so on a
/// line of its own, for when the client reads again. Call it once nothing of
/// the opening is held any more; the connection ends after it.
async fn end_opening(writer: &mut IpcWriter, error: &std::io::Error) {
    if error.kind() != std::io::ErrorKind::ResourceBusy
        || !writer.at_line_start() && writer.write_all(b"\n").await.is_err()
    {
        return;
    }
    let _ = write_response(writer, &crate::parts::opening_ended()).await;
}

fn line_of(response: &Response) -> std::io::Result<Vec<u8>> {
    let mut json = serde_json::to_vec(response)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    json.push(b'\n');
    // It doubled as it grew, and waits for a client that may be slow.
    json.shrink_to_fit();
    Ok(json)
}

/// Run `reply` to its end, writing each batch it sends. A client that went
/// away ends the reply too; the error is the write's.
async fn write_batches<T>(
    writer: &mut IpcWriter,
    parts: &Parts,
    batches: &mut tokio::sync::mpsc::Receiver<Part>,
    reply: impl Future<Output = T>,
) -> std::io::Result<T> {
    let mut reply = std::pin::pin!(reply);
    loop {
        let part = tokio::select! {
            biased;
            Some(part) = batches.recv() => part,
            done = &mut reply => return Ok(done),
        };
        let opening = parts.opening();
        let write = write_covered(writer, &part.response);
        if let Err(error) = unless_ended(opening.as_deref(), write).await {
            // The reply sees this and winds up what it was doing.
            batches.close();
            drop((part, opening));
            reply.await;
            return Err(error);
        }
        let _ = part.written.send(());
    }
}
