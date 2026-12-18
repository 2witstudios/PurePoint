use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, Semaphore};

use pu_transport::{Endpoint, Listener, PeerIdentity, Stream};

const MAX_MESSAGE_SIZE: u64 = 1024 * 1024; // 1MB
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
use crate::principal::Principal;
use pu_core::protocol::{Request, Response};

type IpcReader = BufReader<conn::ConnReader>;
type IpcWriter = conn::ConnWriter;

pub(crate) mod conn;
mod device;
mod machines;
mod relay;
mod signals;
mod streams;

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
    Fs { root: String, recursive: bool },
    Browser(String),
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
async fn read_frame(reader: &mut IpcReader, pending: &mut Vec<u8>) -> std::io::Result<Frame> {
    let budget = MAX_MESSAGE_SIZE.saturating_sub(pending.len() as u64);
    reader.take(budget).read_until(b'\n', pending).await?;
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
        // The daemon's own bridge binds device connections here.
        engine.mesh_bridge().set_daemon_socket(socket_path);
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
                        if !confirm_peer(&stream, peer, peer_allowed, first_line_timeout).await {
                            return; // dropping the stream closes it
                        }
                        Self::handle_connection(stream, engine, shutdown, first_line_timeout).await;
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
        shutdown: Arc<Notify>,
        first_line_timeout: std::time::Duration,
    ) {
        let (reader, writer) = stream.into_split();
        let mut reader = BufReader::new(conn::ConnReader::Local(reader));
        let mut writer = conn::ConnWriter::Local(writer);
        let mut pending = Vec::new();

        // A connection that never sends a request would hold a permit forever.
        let first = tokio::time::timeout(first_line_timeout, read_frame(&mut reader, &mut pending));
        let mut frame = match first.await {
            Ok(frame) => frame,
            Err(_) => {
                tracing::debug!("closing connection that sent no request");
                return;
            }
        };
        // The bridge binds a connection to a device session with its first
        // request (C45): every later one is the device's.
        if let Ok(Frame::Line(line)) = &frame
            && let Ok(Request::BindDeviceSession { session }) =
                serde_json::from_str::<Request>(line.trim())
        {
            match device::bind(&engine, &session) {
                Ok(bound) => {
                    let mut writer = writer.into_device();
                    device::serve(bound, &mut reader, &mut pending, &mut writer, &engine).await;
                }
                Err(refusal) => {
                    let _ = write_response(&mut writer, &refusal).await;
                }
            }
            return;
        }
        loop {
            let line = match frame {
                Ok(Frame::Line(line)) => line,
                Ok(Frame::TooLarge) => return reject_frame_too_large(&mut writer).await,
                Ok(Frame::Eof) | Err(_) => return,
            };
            if !Self::dispatch_request(
                &line,
                &mut reader,
                &mut pending,
                &mut writer,
                &engine,
                &shutdown,
            )
            .await
            {
                return;
            }
            frame = read_frame(&mut reader, &mut pending).await;
        }
    }

    /// Serve one mesh peer request channel (C24): one request line, its
    /// response and any stream, all through the same dispatch as a local
    /// connection but on behalf of `principal` (C26). Closing the channel
    /// cancels the request as a local hang-up does. Returns what the audit
    /// records.
    pub(crate) async fn serve_peer_channel(
        stream: tokio::io::DuplexStream,
        engine: Arc<Engine>,
        principal: Principal,
    ) -> PeerExchange {
        let (read, write) = tokio::io::split(stream);
        let mut reader = BufReader::new(conn::ConnReader::peer(read));
        let mut writer = conn::ConnWriter::peer(write);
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
                    relayed = Some((relay.clone(), device));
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
            .map(|(_, device)| device.member_id().to_string());
        let principal = match relayed {
            None => principal,
            Some((mut relay, mut device)) => {
                relay.project = Some(resolved.clone());
                device.project = Some(resolved);
                let device = Principal::Peer(device);
                // The relaying computer may make the request too, or it is
                // refused: a device's session gives it no more than it has.
                // A grant check only reads the device's grants.
                let refusal = match &request {
                    Some(Request::CheckGrant { .. }) | None => None,
                    Some(inner) => engine
                        .authorize_request(&Principal::Peer(relay), inner)
                        .await
                        .err(),
                };
                // A grant check is the device's own (ruling 25).
                let answer = match (&refusal, &request) {
                    (Some(refusal), _) => Some((**refusal).clone()),
                    (
                        None,
                        Some(Request::CheckGrant {
                            op,
                            project_id,
                            any_project,
                        }),
                    ) => Some(engine.check_grant(&device, op, project_id.as_deref(), *any_project)),
                    _ => None,
                };
                if let Some(answer) = answer {
                    let _ = write_response(&mut writer, &answer).await;
                    let _ = writer.shutdown().await;
                    return PeerExchange {
                        request,
                        agent_id,
                        project,
                        device: device_id,
                        response: writer.first_line().map(<[u8]>::to_vec),
                    };
                }
                device
            }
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
        }
    }

    /// Handles a single parsed request line. Returns `true` to continue the
    /// connection loop, `false` to break.
    ///
    /// The socket admits only the daemon's own user, so every caller here is
    /// [`Principal::Local`].
    async fn dispatch_request(
        line: &str,
        reader: &mut IpcReader,
        pending: &mut Vec<u8>,
        writer: &mut IpcWriter,
        engine: &Arc<Engine>,
        shutdown: &Notify,
    ) -> bool {
        Self::dispatch_request_as(
            line,
            reader,
            pending,
            writer,
            engine,
            shutdown,
            &Principal::Local,
        )
        .await
    }

    /// [`Self::dispatch_request`] on behalf of `principal`.
    async fn dispatch_request_as(
        line: &str,
        reader: &mut IpcReader,
        pending: &mut Vec<u8>,
        writer: &mut IpcWriter,
        engine: &Arc<Engine>,
        shutdown: &Notify,
        principal: &Principal,
    ) -> bool {
        let mut request: Request = match serde_json::from_str(line.trim()) {
            Ok(r) => r,
            Err(e) => {
                let resp = Response::Error {
                    code: "PARSE_ERROR".into(),
                    message: e.to_string(),
                    detail: None,
                };
                return write_response(writer, &resp).await.is_ok();
            }
        };

        // Before anything else looks at the request: a revoked peer gets REVOKED for
        // everything (C20), including the streamed requests below (clone, attach,
        // subscriptions), and an admin request a principal may not call must neither
        // shut the daemon down nor open a stream.
        if let Err(refusal) = engine.authorize_request(principal, &request).await {
            return write_response(writer, &refusal).await.is_ok();
        }
        if let Err(response) = engine.prepare_request(&mut request).await {
            return write_response(writer, &response).await.is_ok();
        }
        if let Request::MeshPeerCall {
            member,
            request: call,
        } = &request
        {
            return relay::handle_peer_call(reader, pending, writer, engine, member, call).await;
        }
        if matches!(request, Request::SubscribeMesh) {
            return streams::handle_mesh_stream(reader, pending, writer, engine).await;
        }
        // The hub's project mirror (MESH-MIRROR): a bundle out, or one in.
        if matches!(request, Request::MirrorFetch { .. }) {
            return engine
                .serve_mirror_fetch(writer, &request, &principal.launched_by())
                .await
                .is_ok();
        }
        if matches!(request, Request::MirrorPush { .. }) {
            if !pending.is_empty() {
                return false;
            }
            return engine
                .serve_mirror_push(reader, writer, &request)
                .await
                .is_ok();
        }
        if matches!(request, Request::MeshRelay) {
            streams::handle_mesh_relay(reader, pending, writer, engine).await;
            return false;
        }
        if let Request::CloneProject {
            request_id,
            remote_url,
            dest_dir,
        } = &request
        {
            return streams::handle_clone_stream(
                reader, pending, writer, engine, principal, request_id, remote_url, dest_dir,
            )
            .await;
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
            return false;
        }
        let response = if cancel_on_disconnect {
            tokio::select! {
                biased;
                _ = reader.read_u8() => return false,
                response = engine.handle_prepared_request_as(principal, request) => response,
            }
        } else {
            engine.handle_prepared_request_as(principal, request).await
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
            match tokio::time::timeout(OPEN_REPLY_TIMEOUT, write_response(writer, &response)).await
            {
                Ok(written) => written.map_err(|_| ()),
                Err(_) => Err(()),
            }
        } else {
            write_response(writer, &response).await.map_err(|_| ())
        };
        if written.is_err() {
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
            return false;
        }

        if is_shutdown {
            shutdown.notify_one();
            return false;
        }

        match stream_mode {
            StreamMode::Attach(agent_id, replay, client_id) => {
                if !matches!(response, Response::AttachReady { .. }) {
                    let _ = write_response(writer, &response).await;
                    return false;
                }
                return streams::handle_attach_stream(
                    reader, pending, writer, engine, principal, &agent_id, replay, client_id,
                )
                .await;
            }
            StreamMode::Workspace(project_root) => {
                if let Some(rx) = workspace_rx {
                    return streams::handle_workspace_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        principal,
                        &project_root,
                        rx,
                    )
                    .await;
                }
            }
            StreamMode::Status(project_root) => {
                if matches!(response, Response::StatusSubscribed) {
                    return streams::handle_status_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        &project_root,
                    )
                    .await;
                }
            }
            StreamMode::Conversation(agent_id, limit) => {
                // The stream writes its own first frame, taken under the same
                // lock as its subscription, so no change falls between them.
                if !matches!(response, Response::Conversation { .. }) {
                    return write_response(writer, &response).await.is_ok();
                }
                return streams::handle_conversation_stream(
                    reader, pending, writer, engine, &agent_id, limit,
                )
                .await;
            }
            StreamMode::Projects => {
                if matches!(response, Response::ProjectsSubscribed) {
                    return streams::handle_projects_stream(reader, pending, writer, engine).await;
                }
            }
            StreamMode::Fs { root, recursive } => {
                if matches!(response, Response::FsSubscribed) {
                    // A watch stream never returns to request mode: if the
                    // watcher fails after `FsSubscribed`, closing the
                    // connection is the client's unambiguous resubscribe signal.
                    streams::handle_fs_stream(reader, pending, writer, engine, &root, recursive)
                        .await;
                    return false;
                }
            }
            StreamMode::Browser(project_root) => {
                if let Response::BrowserAttached { tab } = &response {
                    return streams::handle_browser_stream(
                        reader,
                        pending,
                        writer,
                        engine,
                        principal,
                        &project_root,
                        &tab.tab_id,
                    )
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

async fn write_response(writer: &mut IpcWriter, response: &Response) -> std::io::Result<()> {
    let mut json = serde_json::to_vec(response)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    json.push(b'\n');
    writer.write_all(&json).await
}
