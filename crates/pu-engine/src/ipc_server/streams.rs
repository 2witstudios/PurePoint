use std::sync::Arc;

use crate::engine::{AttachmentCursor, Engine, NeedsRoom, OutputRoom, PtySize};
use crate::output_buffer::OutputBuffer;
use pu_core::protocol::{Request, Response};
use pu_transport::budget::{Charge, Opening};
use tokio::io::AsyncWriteExt;

use super::{
    ATTACH_OUTPUT_CHUNK_SIZE, Frame, IpcReader, IpcWriter, SHORT_LINE, end_opening,
    parse_stream_request, read_frame, reject_frame_too_large, unless_ended, write_batches,
    write_covered, write_end, write_response,
};
use crate::parts::{Parts, Room, newest};

/// Streaming attach sub-loop: sends all buffered output, then streams new output
/// while accepting Input/Resize commands from the client. Like every stream
/// handler, returns whether the connection may go back to request mode, and
/// reads through the connection's `partial` line buffer so a line that is
/// still arriving when the stream ends is finished in request mode.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_attach_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    agent_id: &str,
    replay: Option<pu_core::protocol::Replay>,
    client_id: Option<String>,
) -> bool {
    let (buffer, pty, mut exit_rx) = match engine.get_attach_handles(agent_id).await {
        Some(handles) => handles,
        None => {
            let _ = write_response(
                writer,
                &Response::Error {
                    code: "AGENT_NOT_FOUND".into(),
                    message: format!("agent {agent_id} was removed during attach"),
                    detail: None,
                },
            )
            .await;
            return true;
        }
    };

    let snapshot = replay == Some(pu_core::protocol::Replay::Snapshot);
    let identified = client_id.is_some();
    let (attachment, mut size_rx) = engine.register_attachment(agent_id, client_id).await;
    // Always unregister, including failures writing initial replay.
    let keep_open = run_attachment(
        reader,
        partial,
        writer,
        engine,
        principal,
        agent_id,
        snapshot,
        identified,
        attachment,
        &mut size_rx,
        buffer,
        pty,
        &mut exit_rx,
    )
    .await;
    engine.unregister_attachment(agent_id, attachment).await;
    keep_open
}

#[allow(clippy::too_many_arguments)]
async fn run_attachment(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    agent_id: &str,
    snapshot: bool,
    identified: bool,
    attachment: u64,
    size_rx: &mut tokio::sync::broadcast::Receiver<crate::engine::PtySize>,
    buffer: std::sync::Arc<crate::output_buffer::OutputBuffer>,
    pty: crate::pty_manager::Pty,
    exit_rx: &mut tokio::sync::watch::Receiver<Option<i32>>,
) -> bool {
    let revoked = engine.revocation_fence(principal);
    let opened = Request::Attach {
        agent_id: agent_id.to_string(),
        replay: None,
        client_id: None,
    };
    let mut gate = FrameGate::new(engine, principal, &opened).await;
    let mut watcher = buffer.subscribe();
    // The screen is drawn once there is room for it; output held is read a
    // chunk at a time below.
    let mut room = Output::free(0);
    let (data, offset, initial_size) = loop {
        match engine
            .attachment_replay(agent_id, &buffer, snapshot, size_rx, room.room)
            .await
        {
            Ok(replay) => break replay,
            Err(NeedsRoom(more)) => room = Output::screen(writer, room, more).await,
        }
    };
    let end = buffer.current_offset();
    let buffered_bytes = if snapshot { data.len() } else { end - offset };
    let ready = Response::AttachReady { buffered_bytes };
    let mut cursor = AttachmentCursor {
        offset,
        size: initial_size.clone(),
        snapshot,
        identified,
        sizes: Vec::new(),
        lagged: false,
    };
    let first = async {
        write_response(writer, &ready).await?;
        if identified {
            write_size(writer, initial_size).await?;
        }
        write_output_chunks(writer, agent_id, data, room.chunk()).await
    };
    let mut written = unless_ended(room.opening(), first).await;
    drop(room);
    if written.is_ok() && !snapshot {
        written = send_updates(
            writer,
            engine,
            agent_id,
            &buffer,
            &mut cursor,
            size_rx,
            None,
        )
        .await;
    }
    if let Err(error) = written {
        end_opening(writer, &error).await;
        return false;
    }
    if exit_rx.borrow().is_some() {
        return true;
    }

    loop {
        tokio::select! {
            biased;
            result = size_rx.recv(), if identified => {
                if matches!(result, Err(tokio::sync::broadcast::error::RecvError::Closed)) { break }
                if let Err(error) = send_updates(writer, engine, agent_id, &buffer, &mut cursor, size_rx, Some(result)).await {
                    end_opening(writer, &error).await;
                    return false;
                }
            }
            Ok(()) = watcher.changed() => {
                if let Err(error) = send_updates(writer, engine, agent_id, &buffer, &mut cursor, size_rx, None).await {
                    end_opening(writer, &error).await;
                    return false;
                }
            }
            Ok(()) = exit_rx.changed() => {
                if let Err(error) = send_updates(writer, engine, agent_id, &buffer, &mut cursor, size_rx, None).await {
                    end_opening(writer, &error).await;
                    return false;
                }
                break;
            }
            frame = read_frame(reader, partial) => {
                let line = match frame {
                    Ok(Frame::Line(line)) => line,
                    Ok(Frame::Eof) => break,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        return false;
                    }
                    // Unreadable input leaves no trustworthy line boundary.
                    Err(_) => return false,
                };
                if revoked() {
                    let _ = write_response(writer, &revoked_frame()).await;
                    return false;
                }
                let mut request = parse_stream_request(&line);
                // A frame is checked against the agent this stream attached,
                // whatever agent it names.
                if let Some(Request::Input { agent_id: named, .. } | Request::Resize { agent_id: named, .. }) = &mut request {
                    *named = agent_id.to_string();
                }
                if let Some(request) = &request
                    && !gate.allows(writer, request).await
                {
                    continue;
                }
                match request {
                    Some(Request::Input { data, .. }) => {
                        engine.write_user_input(agent_id, &pty, &data).await.ok();
                    }
                    Some(Request::Resize { cols, rows, .. }) => {
                        engine.attachment_resize(agent_id, attachment, cols, rows, false).await;
                    }
                    Some(Request::ClaimSize { cols, rows }) => {
                        engine.attachment_resize(agent_id, attachment, cols, rows, true).await;
                    }
                    _ => break,
                }
            }
        }
    }
    tracing::debug!(agent_id, "attach stream ended");
    true
}

/// The grant check on a frame sent inside an open stream. Each frame is its
/// own operation (`input`, `resize`, `claim_size`, `answer_workspace`), so a
/// peer whose grants opened the stream (View's `attach`) cannot also type
/// into it. Every frame is checked in the project the stream opened on,
/// resolved once here when the channel has not already resolved it, so a
/// frame that names no agent or project (`claim_size`) is judged there too
/// (MESH-ISSUE.56). The first refused frame is answered with the refusal
/// and its detail; later refused frames are dropped unanswered, and the
/// stream stays open. A local principal is never refused.
struct FrameGate<'a> {
    engine: &'a Engine,
    principal: crate::principal::Principal,
    answered: bool,
}

impl<'a> FrameGate<'a> {
    async fn new(
        engine: &'a Engine,
        principal: &crate::principal::Principal,
        opened: &Request,
    ) -> Self {
        let mut principal = principal.clone();
        if let crate::principal::Principal::Peer(peer) = &mut principal
            && peer.project.is_none()
        {
            peer.project = Some(engine.project_of(opened).await);
        }
        Self {
            engine,
            principal,
            answered: false,
        }
    }

    async fn allows(&mut self, writer: &mut IpcWriter, request: &Request) -> bool {
        if !matches!(self.principal, crate::principal::Principal::Peer(_)) {
            return true;
        }
        let Err(refusal) = self
            .engine
            .authorize_request(&self.principal, request)
            .await
        else {
            return true;
        };
        if !self.answered {
            self.answered = true;
            crate::mesh::ingress::audit_request(
                self.engine,
                &self.principal,
                Some(request),
                &crate::mesh::ingress::outcome_of(&refusal),
                0,
            );
            let _ = write_response(writer, &refusal).await;
        }
        false
    }
}

/// Room in a peer's budget for some output of a terminal: itself, and one
/// chunk's line.
struct Output {
    room: OutputRoom,
    held: Held,
}

enum Held {
    /// A little needs no room, and neither does a local client.
    Nothing,
    Charge(Charge),
    Opening(Opening),
}

/// How much goes at a time while there is no room for more. What that costs is
/// little enough for the part of the budget that is kept for small replies.
const SMALL_OUTPUT: usize = 8 * 1024;

impl Output {
    fn free(bytes: usize) -> Self {
        Self {
            room: bytes.into(),
            held: Held::Nothing,
        }
    }

    /// Room for up to `bytes` of what a terminal wrote: for less where there is
    /// none for so much, and waiting only for that.
    async fn some(writer: &IpcWriter, bytes: usize) -> Self {
        let cost = output_cost(bytes, ATTACH_OUTPUT_CHUNK_SIZE);
        let Some(account) = writer.account().filter(|_| cost > SHORT_LINE) else {
            return Self::free(bytes);
        };
        let (bytes, charge) = match account.member().try_reply(cost) {
            Some(charge) => (bytes, charge),
            None => {
                let bytes = bytes.min(SMALL_OUTPUT);
                let cost = output_cost(bytes, SMALL_OUTPUT);
                (bytes, account.reserve(cost).await)
            }
        };
        Self {
            room: bytes.into(),
            held: Held::Charge(charge),
        }
    }

    /// Room for a screen of `bytes`, which `before` didn't hold. While other
    /// replies take all there is, it is a place kept for openings, which holds
    /// a full screen with its history; the oldest of a longer one is left out.
    async fn screen(writer: &IpcWriter, before: Self, bytes: usize) -> Self {
        let no_place = matches!(before.held, Held::Opening(_));
        drop(before);
        let cost = output_cost(bytes, ATTACH_OUTPUT_CHUNK_SIZE);
        let Some(account) = writer.account().filter(|_| cost > SHORT_LINE) else {
            return Self::free(bytes);
        };
        let charge = match account.member().try_reply(cost.min(account.largest())) {
            None if no_place => account.reserve(cost).await,
            None => {
                let opening = account.open().await;
                let line = output_cost(SMALL_OUTPUT, SMALL_OUTPUT) - SMALL_OUTPUT;
                let room = OutputRoom {
                    bytes: opening.bytes().saturating_sub(line),
                    all: true,
                };
                let held = Held::Opening(opening);
                return Self { room, held };
            }
            Some(charge) => charge,
        };
        Self {
            room: bytes.into(),
            held: Held::Charge(charge),
        }
    }

    fn opening(&self) -> Option<&Opening> {
        match &self.held {
            Held::Opening(opening) => Some(opening),
            _ => None,
        }
    }

    /// How much of it goes in one line.
    fn chunk(&self) -> usize {
        match self.held {
            Held::Opening(_) => SMALL_OUTPUT,
            _ => ATTACH_OUTPUT_CHUNK_SIZE,
        }
    }

    /// It holds `bytes`, no more.
    fn shrink(&mut self, bytes: usize) {
        if let Held::Charge(charge) = &mut self.held {
            let needs = output_cost(bytes, ATTACH_OUTPUT_CHUNK_SIZE);
            charge.shrink(charge.bytes().saturating_sub(needs));
        }
    }
}

/// What sending `bytes` of output in lines of `chunk` holds: a line is twice
/// its chunk in hex.
fn output_cost(bytes: usize, chunk: usize) -> usize {
    bytes.saturating_add(3 * bytes.min(chunk))
}

/// Send what the terminal wrote up to now, and any new size. Each chunk is
/// read from the output buffer once there is room for it and the client took
/// the one before, so a client that reads nothing holds one at most.
async fn send_updates(
    writer: &mut IpcWriter,
    engine: &Engine,
    agent_id: &str,
    buffer: &OutputBuffer,
    cursor: &mut AttachmentCursor,
    size_rx: &mut tokio::sync::broadcast::Receiver<PtySize>,
    mut first: Option<Result<PtySize, tokio::sync::broadcast::error::RecvError>>,
) -> std::io::Result<()> {
    let end = buffer.current_offset();
    loop {
        let unread = buffer.current_offset().saturating_sub(cursor.offset);
        let mut room = Output::some(writer, unread.min(ATTACH_OUTPUT_CHUNK_SIZE)).await;
        let update = loop {
            match engine
                .attachment_update(agent_id, buffer, cursor, size_rx, first.take(), room.room)
                .await
            {
                Ok(update) => break update,
                Err(NeedsRoom(more)) => room = Output::screen(writer, room, more).await,
            }
        };
        room.shrink(update.data.len());
        let write = write_attachment_update(writer, agent_id, update, room.chunk());
        unless_ended(room.opening(), write).await?;
        if cursor.offset >= end {
            return Ok(());
        }
    }
}

/// Write an update whose memory is set aside already.
pub(super) async fn write_attachment_update(
    writer: &mut IpcWriter,
    agent_id: &str,
    update: crate::engine::AttachmentUpdate,
    chunk: usize,
) -> std::io::Result<()> {
    if update.resync {
        write_response(writer, &Response::Resync).await?;
    }
    for size in update.sizes {
        write_size(writer, size).await?;
    }
    write_output_chunks(writer, agent_id, update.data, chunk).await
}

async fn write_size(
    writer: &mut IpcWriter,
    size: (u16, u16, Option<String>),
) -> std::io::Result<()> {
    write_response(
        writer,
        &Response::PtySize {
            cols: size.0,
            rows: size.1,
            owner_client_id: size.2,
        },
    )
    .await
}

/// Streaming workspace subscription: writes the workspace commands queued for this app and reads its
/// `AnswerWorkspace` frames back (answers get no reply on the stream).
pub(super) async fn handle_workspace_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    project_root: &str,
    mut rx: tokio::sync::mpsc::Receiver<crate::engine::WorkspaceRequest>,
) -> bool {
    let pr = project_root.to_string();
    let revoked = engine.revocation_fence(principal);
    let opened = Request::SubscribeWorkspace {
        project_root: pr.clone(),
    };
    let mut gate = FrameGate::new(engine, principal, &opened).await;

    tracing::debug!(project_root, "workspace stream started");

    let mut keep = true;
    loop {
        tokio::select! {
            request = rx.recv() => {
                let Some(request) = request else { break };
                let resp = Response::WorkspaceEvent {
                    project_root: pr.clone(),
                    request_id: request.request_id,
                    caller: request.caller,
                    workspace: request.workspace,
                    command: request.command,
                };
                if write_response(writer, &resp).await.is_err() {
                    break;
                }
            }
            frame = read_frame(reader, partial) => {
                let line = match frame {
                    Ok(Frame::Line(line)) => line,
                    Ok(Frame::Eof) => break,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        keep = false;
                        break;
                    }
                    // Unreadable input leaves no trustworthy line boundary.
                    Err(_) => {
                        keep = false;
                        break;
                    }
                };
                if revoked() {
                    let _ = write_response(writer, &revoked_frame()).await;
                    keep = false;
                    break;
                }
                let mut request = parse_stream_request(&line);
                // Checked against the project this stream subscribed to.
                if let Some(Request::AnswerWorkspace { project_root: named, .. }) = &mut request {
                    *named = pr.clone();
                }
                if let Some(request) = &request
                    && !gate.allows(writer, request).await
                {
                    continue;
                }
                match request {
                    Some(Request::AnswerWorkspace { request_id, answer, .. }) => {
                        engine.answer_workspace(&request_id, answer);
                    }
                    _ => break,
                }
            }
        }
    }
    // Commands queued for this app go to the next one (or fail fast as NO_APP).
    rx.close();
    while let Ok(request) = rx.try_recv() {
        engine.redeliver_workspace(project_root, request).await;
    }
    tracing::debug!(project_root, "workspace stream ended");
    keep
}

/// Streaming status subscription: pushes a full StatusEvent on every state
/// change. The project's status feed builds each event once and every
/// subscriber writes the same bytes (see `engine::status_feed`). Only a request
/// returns the connection to request mode: a stream that ends any other way
/// closes it, so a client never waits on one that has ended.
pub(super) async fn handle_status_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    project_root: &str,
) -> bool {
    let mut rx = engine.subscribe_status(project_root).await;

    tracing::debug!(project_root, "status stream started");

    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    return false;
                }
                let frame = newest(writer.account(), || {
                    let frame = rx.borrow_and_update().clone()?;
                    let bytes = frame.line.len();
                    Some((frame, bytes))
                });
                match frame.await {
                    Ok(Some((frame, _room))) => {
                        if writer.write_all(&frame.line).await.is_err() {
                            return false;
                        }
                    }
                    Ok(None) => {}
                    Err(too_large) => {
                        let told = too_large.tell(
                            "the project's status",
                            "remove agents and worktrees that are done",
                        );
                        let _ = write_response(writer, &told).await;
                        return false;
                    }
                }
            }
            frame = read_frame(reader, partial) => {
                match frame {
                    // Any request ends the status stream.
                    Ok(Frame::Line(_)) | Ok(Frame::Eof) => break,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        return false;
                    }
                    Err(_) => return false,
                }
            }
        }
    }
    tracing::debug!(project_root, "status stream ended");
    true
}

/// Streaming conversation subscription: a full snapshot, then each change.
/// A subscriber that falls behind is sent a fresh snapshot instead of a gap.
pub(super) async fn handle_conversation_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    agent_id: &str,
    limit: Option<usize>,
) -> bool {
    use pu_core::conversation::Event;
    // Every change after `sent`, the last revision the client got, is in `rx`.
    let wire = Parts::wire(writer.account());
    let first = Box::pin(send_snapshot(writer, engine, agent_id, limit, wire)).await;
    let (mut sent, mut rx) = match first {
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(refusal)) => return write_response(writer, &refusal).await.is_ok(),
        Err(error) => {
            end_opening(writer, &error).await;
            return false;
        }
    };
    // The client is behind, and what it missed is sent some at a time, the
    // first of it taking this many bytes.
    let mut behind = None;
    loop {
        // The reader goes first, so a client far behind can still end this.
        let snapshot = tokio::select! {
            biased;
            frame = read_frame(reader, partial) => {
                match frame {
                    // Any request ends the stream.
                    Ok(Frame::Line(_)) | Ok(Frame::Eof) => break,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        return false;
                    }
                    Err(_) => return false,
                }
            }
            bytes = async { behind.unwrap_or(0) }, if behind.is_some() => {
                // Until none is missing: what is left out would wait for the
                // conversation to change once more.
                match Box::pin(send_missed(writer, engine, agent_id, sent, bytes)).await {
                    Ok(Some(revision)) => {
                        behind = (revision > sent).then_some(0);
                        sent = revision;
                        false
                    }
                    Ok(None) => true,
                    Err(error) => {
                        end_opening(writer, &error).await;
                        return false;
                    }
                }
            }
            update = rx.recv(), if behind.is_none() => match update {
                Ok(update) if matches!(update.event, Event::SnapshotChanged) => true,
                Ok(update) if update.revision <= sent => false,
                // Some between them are gone from `rx`.
                Ok(update) if update.revision > sent + 1 => {
                    behind = Some(0);
                    false
                }
                Ok(update) => {
                    let revision = update.revision;
                    let response = conversation_update(agent_id, update);
                    match room_now(writer, &response) {
                        Some(_room) => {
                            if write_covered(writer, &response).await.is_err() {
                                return false;
                            }
                            sent = revision;
                        }
                        // Not held while there is no room for it.
                        None => behind = Some(pu_core::protocol::json_len(&response)),
                    }
                    false
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    behind = Some(0);
                    false
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    // The agent was killed. Say so, or the client waits forever.
                    let gone = Response::Error {
                        code: "CONVERSATION_CLOSED".into(),
                        message: format!("agent {agent_id} no longer exists"),
                        detail: None,
                    };
                    let _ = write_response(writer, &gone).await;
                    break;
                }
            },
        };
        if snapshot {
            let wire = Parts::catching_up(writer.account());
            match Box::pin(send_snapshot(writer, engine, agent_id, limit, wire)).await {
                Ok(Ok(snapshot)) => (sent, rx) = snapshot,
                Ok(Err(refusal)) => {
                    let _ = write_response(writer, &refusal).await;
                    break;
                }
                Err(error) => {
                    end_opening(writer, &error).await;
                    return false;
                }
            }
            behind = None;
        }
    }
    true
}

/// Room for `response` and its line, if there is any now.
fn room_now(writer: &IpcWriter, response: &Response) -> Option<Room> {
    let account = writer.account();
    let bytes = account
        .as_ref()
        .map_or(0, |_| 2 * pu_core::protocol::json_len(response));
    Room::now(account.as_ref(), bytes)
}

fn conversation_update(agent_id: &str, update: crate::chat::Update) -> Response {
    Response::ConversationUpdate {
        agent_id: agent_id.to_owned(),
        revision: update.revision,
        event: Box::new(update.event),
    }
}

/// Once there is room for them, send the changes after `sent`, of which the
/// first takes `first` bytes, from the few the conversation keeps, and return the
/// last one's revision, `sent` when it missed none. `None`: only a snapshot brings the client up to date.
async fn send_missed(
    writer: &mut IpcWriter,
    engine: &Engine,
    agent_id: &str,
    sent: u64,
    first: usize,
) -> std::io::Result<Option<u64>> {
    let bytes = first.max(pu_core::protocol::BATCH_BYTES);
    let parts = Parts::catching_up(writer.account()).0;
    if parts.fits(2 * bytes).is_err() {
        return Ok(None);
    }
    // Fewer at a time while there is no room for so many. A longer one goes
    // through a place, and one that doesn't fit there with a snapshot.
    let few = pu_core::protocol::BATCH_BYTES / 4;
    let (mut room, most) = match Room::now(writer.account().as_ref(), 2 * bytes) {
        Some(room) => (room, bytes),
        None if first <= few => (parts.room(few).await, few),
        None => parts.open(bytes).await,
    };
    let mut updates = engine.conversation_changes(agent_id, sent, most).await;
    if updates.is_none() && most == few {
        // The next one's length isn't known: it may be longer than that.
        drop(room);
        let most;
        (room, most) = parts.open(bytes).await;
        updates = engine.conversation_changes(agent_id, sent, most).await;
    }
    let Some(updates) = updates else {
        return Ok(None);
    };
    let opening = parts.opening();
    let mut last = sent;
    for update in updates {
        last = update.revision;
        let response = conversation_update(agent_id, update);
        super::unless_ended(opening.as_deref(), write_covered(writer, &response)).await?;
    }
    drop(room);
    Ok(Some(last))
}

type Updates = tokio::sync::broadcast::Receiver<crate::chat::Update>;

/// Send the conversation as it is now, in batches where it is long, and
/// return its revision and every change after it; the inner error is the
/// engine's refusal, not yet written.
async fn send_snapshot(
    writer: &mut IpcWriter,
    engine: &Engine,
    agent_id: &str,
    limit: Option<usize>,
    (parts, mut batches): (Parts, tokio::sync::mpsc::Receiver<crate::parts::Part>),
) -> std::io::Result<Result<(u64, Updates), Response>> {
    let snapshot = engine.subscribe_conversation(agent_id, limit, &parts);
    match write_batches(writer, &parts, &mut batches, snapshot).await? {
        Ok((closing, updates)) => {
            write_end(writer, &parts, &closing).await?;
            let revision = match &closing {
                Response::ConversationSubscribed { snapshot, .. } => snapshot.revision,
                _ => 0,
            };
            Ok(Ok((revision, updates)))
        }
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// The rest of an upload: the client sends its chunks without waiting, and
/// each is checked, stored and answered in turn, until the last one or an
/// error. Over a mesh the whole file goes on one request channel.
pub(super) async fn handle_upload_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    upload_id: &str,
) -> bool {
    loop {
        let line = match read_frame(reader, partial).await {
            Ok(Frame::Line(line)) => line,
            Ok(Frame::TooLarge) => {
                reject_frame_too_large(writer).await;
                return false;
            }
            Ok(Frame::Eof) | Err(_) => return false,
        };
        let request = match serde_json::from_str(line.trim()) {
            Ok(Request::AttachFile { upload_id: id, .. }) if id != upload_id => None,
            Ok(request @ Request::AttachFile { .. }) => Some(request),
            _ => None,
        };
        let Some(request) = request else {
            let refusal = Response::error(
                "INVALID_ARGUMENT",
                format!("upload {upload_id} isn't finished: send its next chunk"),
            );
            let _ = write_response(writer, &refusal).await;
            return false;
        };
        let last = matches!(request, Request::AttachFile { done: true, .. });
        let response = engine.handle_prepared_request_as(principal, request).await;
        if write_response(writer, &response).await.is_err() {
            return false;
        }
        if !matches!(response, Response::AttachFileResult { .. }) {
            // What the client already sent of the rest means nothing now.
            return false;
        }
        if last {
            return true;
        }
    }
}

async fn send_projects(writer: &mut IpcWriter, engine: &Engine) -> bool {
    let parts = Parts::wire(writer.account()).0;
    let list = parts.again(0, || engine.project_list()).await;
    let list = list.unwrap_or_else(Response::from);
    write_end(writer, &parts, &list).await.is_ok()
}

/// Streaming project registry: pushes the full list of registered roots now
/// and after every add or remove, so every client shows the same projects.
pub(super) async fn handle_projects_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
) -> bool {
    // Subscribe before the first send so no change between them is missed.
    let mut rx = engine.subscribe_projects();
    engine.wait_for_registry_scan().await;
    if !send_projects(writer, engine).await {
        return true;
    }
    loop {
        tokio::select! {
            result = rx.recv() => {
                match result {
                    Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        while rx.try_recv().is_ok() {}
                        if !send_projects(writer, engine).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            frame = read_frame(reader, partial) => {
                match frame {
                    // Any request ends the projects stream.
                    Ok(Frame::Line(_)) | Ok(Frame::Eof) => break,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        return false;
                    }
                    Err(_) => return false,
                }
            }
        }
    }
    true
}

async fn write_output_chunks(
    writer: &mut IpcWriter,
    agent_id: &str,
    data: Vec<u8>,
    chunk: usize,
) -> std::io::Result<()> {
    let output = |data| Response::Output {
        agent_id: agent_id.to_string(),
        data,
    };
    if data.len() <= chunk {
        if !data.is_empty() {
            write_covered(writer, &output(data)).await?;
        }
        return Ok(());
    }
    for chunk in data.chunks(chunk) {
        write_covered(writer, &output(chunk.to_vec())).await?;
    }
    Ok(())
}

/// How long file events are gathered before one `FsEvent` goes out.
const FS_EVENT_COALESCE: std::time::Duration = std::time::Duration::from_millis(200);
const FS_EVENT_QUEUE: usize = 4096;
/// A client that hasn't drained an `FsEvent` within this long (e.g. a laptop
/// asleep at the far end of a mesh session) is treated as gone.
const FS_EVENT_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Writes one `FsEvent` whose memory is set aside already; false when the
/// write failed or timed out, which ends the stream.
async fn write_fs_event(
    writer: &mut IpcWriter,
    resp: &Response,
    timeout: std::time::Duration,
) -> bool {
    matches!(
        tokio::time::timeout(timeout, write_covered(writer, resp)).await,
        Ok(Ok(()))
    )
}
/// Scan interval of the polling fallback. It only runs on trees too large for
/// native watches, where every scan walks and stats the whole tree.
const FS_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

type BoxedWatcher = Box<dyn notify::Watcher + Send>;

/// Watch `root` with the native backend; if a recursive watch cannot be set up
/// (e.g. Linux inotify watch limit on a huge tree), fall back to polling.
/// Returns the watcher and whether it polls.
fn watch_dir<H, F>(
    root: &std::path::Path,
    recursive: bool,
    poll_interval: std::time::Duration,
    handler: F,
    native: impl FnOnce(H) -> notify::Result<BoxedWatcher>,
) -> notify::Result<(BoxedWatcher, bool)>
where
    H: notify::EventHandler,
    F: Fn() -> H,
{
    use notify::{RecursiveMode, Watcher};
    let mode = if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    let native_error = match native(handler()).and_then(|mut w| w.watch(root, mode).map(|()| w)) {
        Ok(watcher) => return Ok((watcher, false)),
        Err(e) => e,
    };
    if !recursive {
        return Err(native_error);
    }
    tracing::warn!(
        root = %root.display(),
        error = %native_error,
        "native recursive watch failed; polling instead"
    );
    let config = notify::Config::default()
        .with_poll_interval(poll_interval)
        .with_follow_symlinks(false);
    let mut poller = notify::PollWatcher::new(handler(), config)?;
    poller.watch(root, mode)?;
    Ok((Box::new(poller), true))
}

fn queue_fs_event(
    event: notify::Result<notify::Event>,
    tx: &tokio::sync::mpsc::Sender<Vec<std::path::PathBuf>>,
    overflowed: &std::sync::atomic::AtomicBool,
) {
    use notify::EventKind;
    use std::sync::atomic::Ordering;

    let paths = match event {
        Ok(event) if !event.need_rescan() => {
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            event.paths
        }
        _ => {
            overflowed.store(true, Ordering::Relaxed);
            Vec::new()
        }
    };
    if tx.try_send(paths).is_err() {
        overflowed.store(true, Ordering::Relaxed);
    }
}

/// Streaming file-watch subscription: pushes coalesced `FsEvent`s for changes
/// under `root` until the client disconnects (or sends anything).
pub(super) async fn handle_fs_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    root: &str,
    recursive: bool,
) {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let root = match engine.resolve_fs_dir(principal, root).await {
        Ok(dir) => dir,
        Err(resp) => {
            let _ = write_response(writer, &resp).await;
            return;
        }
    };
    let root_str = root.to_string_lossy().into_owned();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<std::path::PathBuf>>(FS_EVENT_QUEUE);
    // A rescan event, watcher error, or full queue invalidates the root.
    let overflowed = Arc::new(AtomicBool::new(false));
    let overflow_flag = overflowed.clone();
    let watch_root = root.clone();
    let watcher = tokio::task::spawn_blocking(move || {
        let handler = move || {
            let tx = tx.clone();
            let overflow_flag = overflow_flag.clone();
            move |event| queue_fs_event(event, &tx, &overflow_flag)
        };
        watch_dir(&watch_root, recursive, FS_POLL_INTERVAL, handler, |h| {
            // Never follow a symlink out of the root (inotify and kqueue would).
            let config = notify::Config::default().with_follow_symlinks(false);
            <notify::RecommendedWatcher as notify::Watcher>::new(h, config)
                .map(|w| Box::new(w) as BoxedWatcher)
        })
    })
    .await;
    let _watcher = match watcher {
        Ok(Ok((watcher, _polling))) => watcher,
        Ok(Err(e)) => {
            let resp = Response::Error {
                code: "watch_failed".into(),
                message: format!("cannot watch {root_str}: {e}"),
                detail: None,
            };
            let _ = write_response(writer, &resp).await;
            return;
        }
        Err(e) => {
            let resp = Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("task join error: {e}"),
                detail: None,
            };
            let _ = write_response(writer, &resp).await;
            return;
        }
    };

    tracing::debug!(root = root_str, "fs stream started");

    let mut pending: BTreeSet<String> = BTreeSet::new();
    let mut flush_at: Option<tokio::time::Instant> = None;
    loop {
        let flush = async {
            match flush_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(paths) = rx.recv() => {
                pending.extend(
                    paths
                        .into_iter()
                        .filter(|p| p.starts_with(&root))
                        .map(|p| p.to_string_lossy().into_owned()),
                );
                if overflowed.load(Ordering::Relaxed) {
                    pending.insert(root_str.clone());
                }
                if !pending.is_empty() && flush_at.is_none() {
                    flush_at = Some(tokio::time::Instant::now() + FS_EVENT_COALESCE);
                }
            }
            _ = flush => {
                flush_at = None;
                if overflowed.swap(false, Ordering::Relaxed) {
                    pending.insert(root_str.clone());
                }
                let event = |paths| Response::FsEvent {
                    root: root_str.clone(),
                    paths,
                };
                let resp = event(std::mem::take(&mut pending).into_iter().collect());
                // Without room for the paths, all of the root changed.
                let (resp, _room) = match room_now(writer, &resp) {
                    Some(room) => (resp, Some(room)),
                    None => (event(vec![root_str.clone()]), None),
                };
                if !write_fs_event(writer, &resp, FS_EVENT_WRITE_TIMEOUT).await {
                    break;
                }
            }
            frame = read_frame(reader, partial) => {
                // The connection closes after a watch stream either way.
                if matches!(frame, Ok(Frame::TooLarge)) {
                    reject_frame_too_large(writer).await;
                }
                break;
            }
        }
    }
    tracing::debug!(root = root_str, "fs stream ended");
}

/// A viewer that stops reading must not hold its stream (and its tab's
/// screencast) forever: a write stuck this long ends the connection.
const BROWSER_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// `write_response` with [`BROWSER_WRITE_TIMEOUT`]. A timed-out write may have
/// sent part of a line, so the caller must close the connection on any error.
async fn write_bounded(writer: &mut IpcWriter, response: &Response) -> std::io::Result<()> {
    bounded(write_response(writer, response)).await
}

/// `write`, given up after [`BROWSER_WRITE_TIMEOUT`].
async fn bounded(write: impl Future<Output = std::io::Result<()>>) -> std::io::Result<()> {
    match tokio::time::timeout(BROWSER_WRITE_TIMEOUT, write).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "viewer stopped reading",
        )),
    }
}

/// Viewers may have this many frames sent but not yet drawn; newer frames
/// replace undrawn ones, so a slow link drops frames instead of queueing them.
const BROWSER_FRAMES_IN_FLIGHT: usize = 2;

/// Ops (navigate, snapshot, click, …) one viewer stream may have running or
/// waiting to be written at once. Beyond it they are refused with `BROWSER_BUSY`.
const BROWSER_OPS_OUTSTANDING: usize = 8;

fn stream_refusal(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    }
}

/// What a stream answers a frame from a peer revoked after it opened, before
/// it closes.
fn revoked_frame() -> Response {
    Response::Error {
        code: crate::engine_state::codes::REVOKED.into(),
        message: "this member's mesh certificate is revoked".into(),
        detail: None,
    }
}

/// Browser pane stream: frames and tab state out, viewer ops in. Ops on the
/// stream act as the person at the pane (`Caller::Viewer`, or `RemoteViewer` for a peer) and default to the
/// attached tab. Input, resize and frame acks are answered only on error;
/// other ops run beside the stream, so a slow navigation never stalls frames.
/// Any line that is not a `browser` request ends the stream.
/// Whether a frame on a browser stream drives the tab: everything but an
/// acknowledged frame (a resize too).
pub(super) fn drives_tab(op: &pu_core::protocol::BrowserOp) -> bool {
    !matches!(op, pu_core::protocol::BrowserOp::FrameAck { .. })
}

pub(super) async fn handle_browser_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    project_root: &str,
    tab_id: &str,
) -> bool {
    let browsers = engine.browsers().clone();
    let revoked = engine.revocation_fence(principal);
    let tab = match browsers.attach(project_root, Some(tab_id)).await {
        Ok(attached) => attached,
        Err(_) => {
            let closed = Response::BrowserTabClosed {
                tab_id: tab_id.to_string(),
            };
            return write_bounded(writer, &closed).await.is_ok();
        }
    };
    tab.add_viewer();
    tracing::debug!(project_root, tab_id, "browser stream started");
    // Every frame that drives the tab is checked as its own `browser`
    // operation, so `browser_attach` alone only watches (as `attach` without
    // `input` does, MESH-ISSUE.56).
    let opened = Request::BrowserAttach {
        project_root: project_root.to_string(),
        tab_id: Some(tab_id.to_string()),
    };
    let mut gate = FrameGate::new(engine, principal, &opened).await;
    let result = browser_stream_loop(
        reader,
        partial,
        writer,
        &revoked,
        project_root,
        &tab,
        &mut gate,
    )
    .await;
    tab.remove_viewer();
    tracing::debug!(project_root, tab_id, "browser stream ended");
    result
}

async fn browser_stream_loop(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    revoked: &(dyn Fn() -> bool + Send + Sync),
    project_root: &str,
    tab: &crate::browser::tab::Tab,
    gate: &mut FrameGate<'_>,
) -> bool {
    let browsers = gate.engine.browsers().clone();
    let browsers = &browsers;
    use crate::browser::Caller;
    use pu_core::protocol::BrowserOp;
    use std::collections::VecDeque;

    let caller = match gate.principal {
        crate::principal::Principal::Peer(_) => Caller::RemoteViewer,
        _ => Caller::Viewer,
    };
    let mut frames = tab.subscribe_frames();
    let mut info = tab.subscribe_info();
    let mut closed = tab.subscribe_closed();
    // A frame drawn before this viewer arrived is still worth showing now.
    frames.mark_changed();
    // So is the tab's state: a change between `BrowserAttached` and here (another
    // pane taking control, say) must not wait for the next one to show.
    info.mark_changed();
    let mut in_flight: VecDeque<u64> = VecDeque::new();
    // Replies carry the permit of the op that made them, so an op counts against
    // BROWSER_OPS_OUTSTANDING until its reply is written, not just until it ran,
    // and what was set aside for the reply.
    let (replies_tx, mut replies_rx) = tokio::sync::mpsc::unbounded_channel::<(
        Response,
        Option<(Parts, tokio::sync::OwnedSemaphorePermit)>,
    )>();
    let ops = std::sync::Arc::new(tokio::sync::Semaphore::new(BROWSER_OPS_OUTSTANDING));
    // Resizes wait on Chromium; they run beside the stream so frames, input and
    // acks keep flowing, and report only failures. The slot holds only the newest
    // size: older ones are stale, and a viewer cannot queue them without bound.
    let (resize_tx, mut resize_rx) = tokio::sync::watch::channel::<Option<BrowserOp>>(None);
    // Set when this stream ends, however it returns: the worker then starts no more
    // resizes for a viewer that has left (one already waiting on Chromium finishes).
    let ended = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    struct EndOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for EndOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let _end_resizes = EndOnDrop(ended.clone());
    {
        let browsers = browsers.clone();
        let root = project_root.to_string();
        let replies = replies_tx.clone();
        let ended = ended.clone();
        tokio::spawn(async move {
            while resize_rx.changed().await.is_ok() {
                let Some(op) = resize_rx.borrow_and_update().clone() else {
                    continue;
                };
                if ended.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                // Rechecked once the tab's resize turn comes (another pane's may run first).
                let resp = browsers.resize_for_viewer(&root, op, &ended).await;
                if matches!(resp, Response::Error { .. }) && replies.send((resp, None)).is_err() {
                    break;
                }
            }
        });
    }
    let tab_id = tab.id.clone();
    let closed_response = || Response::BrowserTabClosed {
        tab_id: tab_id.clone(),
    };

    if *closed.borrow() {
        return write_bounded(writer, &closed_response()).await.is_ok();
    }

    loop {
        tokio::select! {
            changed = frames.changed(), if in_flight.len() < BROWSER_FRAMES_IN_FLIGHT => {
                if changed.is_err() {
                    break;
                }
                let mut sent = None;
                let written = bounded(async {
                    let frame = newest(writer.account(), || {
                        let frame = frames.borrow_and_update().clone()?;
                        // The frame, its reply and the line.
                        let bytes = 3 * frame.data.len();
                        Some((frame, bytes))
                    });
                    let (frame, _room) = match frame.await {
                        Ok(Some(frame)) => frame,
                        Ok(None) => return Ok(()),
                        Err(too_large) => return write_response(writer, &too_large.into()).await,
                    };
                    let resp = Response::BrowserFrame {
                        tab_id: tab_id.clone(),
                        seq: frame.seq,
                        data: frame.data.clone(),
                        width: frame.width,
                        height: frame.height,
                    };
                    sent = Some(frame.seq);
                    write_covered(writer, &resp).await
                });
                if written.await.is_err() {
                    return false;
                }
                in_flight.extend(sent);
            }
            changed = info.changed() => {
                if changed.is_err() {
                    break;
                }
                let state = info.borrow_and_update().clone();
                if write_bounded(writer, &Response::BrowserTabState { tab: state }).await.is_err() {
                    return false;
                }
            }
            changed = closed.changed() => {
                if changed.is_err() || *closed.borrow() {
                    return write_bounded(writer, &closed_response()).await.is_ok();
                }
            }
            Some((reply, held)) = replies_rx.recv() => {
                let written = match &held {
                    Some((parts, _)) => bounded(write_end(writer, parts, &reply)).await,
                    None => write_bounded(writer, &reply).await,
                };
                drop(held);
                if written.is_err() {
                    return false;
                }
            }
            frame = read_frame(reader, partial) => {
                let line = match frame {
                    Ok(Frame::Line(line)) => line,
                    Ok(Frame::Eof) => return false,
                    Ok(Frame::TooLarge) => {
                        // Bounded like every write here, so a viewer that sends an
                        // oversized line and stops reading cannot hold the stream.
                        let _ = tokio::time::timeout(
                            BROWSER_WRITE_TIMEOUT,
                            reject_frame_too_large(writer),
                        )
                        .await;
                        return false;
                    }
                    Err(_) => return false,
                };
                if revoked() {
                    let _ = write_bounded(writer, &revoked_frame()).await;
                    return false;
                }
                let Some(Request::Browser { mut op, .. }) = parse_stream_request(&line) else {
                    break;
                };
                // A pane's stream is scoped to the tab it attached to: it cannot open
                // tabs, and an op naming another tab is refused, so a pane can never
                // drive, type into or take control of a tab it is not showing.
                if matches!(op, BrowserOp::Open { .. }) {
                    let refused = stream_refusal("BROWSER_NOT_ON_STREAM", "open a tab with a plain browser request, then attach to it");
                    if write_bounded(writer, &refused).await.is_err() {
                        return false;
                    }
                    continue;
                }
                if op.tab_id().is_some_and(|named| named != tab_id) {
                    let refused = stream_refusal("BROWSER_OTHER_TAB", format!("this stream is attached to tab {tab_id}"));
                    if write_bounded(writer, &refused).await.is_err() {
                        return false;
                    }
                    continue;
                }
                op.default_tab(&tab_id);
                if drives_tab(&op)
                    && !gate
                        .allows(
                            writer,
                            &Request::Browser {
                                project_root: project_root.to_string(),
                                op: op.clone(),
                            },
                        )
                        .await
                {
                    continue;
                }
                if let BrowserOp::FrameAck { seq, .. } = op {
                    while in_flight.front().is_some_and(|sent| *sent <= seq) {
                        in_flight.pop_front();
                    }
                    continue;
                }
                if matches!(op, BrowserOp::Resize { .. }) {
                    resize_tx.send_replace(Some(op));
                    continue;
                }
                // Control only flips the driver; run it here, in stream order, so it
                // can never land after this viewer's teardown handed the tab back.
                if matches!(op, BrowserOp::Control { .. }) {
                    let resp = browsers.handle(project_root, op, caller).await;
                    if write_bounded(writer, &resp).await.is_err() {
                        return false;
                    }
                    continue;
                }
                if op.is_quiet_on_stream() {
                    let resp = browsers.handle(project_root, op, caller).await;
                    if matches!(resp, Response::Error { .. })
                        && write_bounded(writer, &resp).await.is_err()
                    {
                        return false;
                    }
                    continue;
                }
                // Acks, input and teardown never wait on this cap; only ops that
                // answer with a reply do, and past it the viewer is told to wait.
                let Ok(permit) = ops.clone().try_acquire_owned() else {
                    let refused = stream_refusal("BROWSER_BUSY", "too many browser requests are waiting on this stream; retry when one finishes");
                    if write_bounded(writer, &refused).await.is_err() {
                        return false;
                    }
                    continue;
                };
                let browsers = browsers.clone();
                let root = project_root.to_string();
                let replies = replies_tx.clone();
                let parts = Parts::wire(writer.account()).0;
                tokio::spawn(async move {
                    let resp = browsers.reply(&root, op, caller, &parts).await;
                    let _ = replies.send((resp, Some((parts, permit))));
                });
            }
        }
    }
    true
}

/// `CloneProject`: every `CloneProgress` as it happens, then the final reply.
/// A client that hangs up cancels the clone, as `CancelClone` would. The
/// connection is the clone's alone: a request sent on it before the final
/// reply is not served, and the connection closes after that reply.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_clone_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &crate::principal::Principal,
    request_id: &str,
    remote_url: &str,
    dest_dir: &str,
) -> bool {
    let (progress, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let clone = engine.clone_project(principal, request_id, remote_url, dest_dir, Some(progress));
    tokio::pin!(clone);
    let mut connected = true;
    let mut cancelled = false;
    // The connection is the clone's alone: a request sent on it is dropped,
    // and the connection closes after the final reply. Reading goes on, so
    // a hang-up still cancels the clone (gate review #8).
    let mut sent_request = false;
    let result = loop {
        tokio::select! {
            biased;
            Some(update) = updates.recv() => {
                if connected && write_response(writer, &update).await.is_err() {
                    connected = false;
                }
            }
            result = &mut clone => break result,
            // Only a hang-up is acted on while the clone runs.
            frame = read_frame(reader, partial), if connected && !cancelled => {
                match frame {
                    Ok(Frame::Line(_)) => sent_request = true,
                    Ok(Frame::Eof) | Err(_) => connected = false,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        connected = false;
                    }
                }
            }
        }
        if !connected && !cancelled {
            cancelled = true;
            engine.cancel_clone_by_id(principal, request_id);
        }
    };
    // Progress sent before the clone ended goes out first.
    while let Ok(update) = updates.try_recv() {
        if connected && write_response(writer, &update).await.is_err() {
            connected = false;
        }
    }
    connected && write_response(writer, &result).await.is_ok() && !sent_request
}

/// `SubscribeMesh` (C44, Rev 2.8.1 ruling 8): a snapshot of every other
/// roster computer, then each change as an event carrying the whole entry.
/// A subscriber that falls behind gets a fresh snapshot. Any request (or a
/// hang-up) ends the stream.
/// How long one `SubscribeMesh` frame may take to write.
const MESH_WRITE_TIMEOUT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(10)
};

pub(super) async fn handle_mesh_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
) -> bool {
    use pu_core::protocol::MeshFrame;

    // A subscriber that stops reading is dropped after a bounded wait, so
    // it never holds a connection permit, nor keeps the prober from its idle
    // stop (MESH-ISSUE.54). A timed-out write may have sent part of a line,
    // so the stream ends there.
    async fn send(writer: &mut IpcWriter, frame: &MeshFrame) -> std::io::Result<()> {
        let mut json = serde_json::to_vec(frame)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        json.push(b'\n');
        tokio::time::timeout(MESH_WRITE_TIMEOUT, writer.write_all(&json))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "subscriber stalled"))?
    }

    let mut subscription = engine.subscribe_mesh();
    let members = std::mem::take(&mut subscription.snapshot);
    let pending = std::mem::take(&mut subscription.pending);
    let device_sessions = std::mem::take(&mut subscription.device_sessions);
    let project_settings = std::mem::take(&mut subscription.project_settings);
    let joining = std::mem::take(&mut subscription.joining);
    let admins = std::mem::take(&mut subscription.admins);
    let snapshot = MeshFrame::Snapshot {
        members,
        pending,
        device_sessions,
        project_settings,
        joining,
        admins,
    };
    if send(writer, &snapshot).await.is_err() {
        return false;
    }
    loop {
        tokio::select! {
            frame = subscription.next() => {
                let Some(frame) = frame else { return false };
                if send(writer, &frame).await.is_err() {
                    return false;
                }
            }
            frame = read_frame(reader, partial) => {
                return match frame {
                    // Any request ends the mesh stream.
                    Ok(Frame::Line(_)) => true,
                    Ok(Frame::Eof) | Err(_) => false,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        false
                    }
                };
            }
        }
    }
}

/// `SubscribeMachineStats` (MESH-LOAD.3): a `MachineStats` now and every
/// [`crate::machine_stats::STREAM_EVERY`] after, each from the shared 2 s
/// cache. The subscription is a guard held by this loop, so when the last
/// subscriber hangs up nothing is left to sample (MESH-ISSUE.58). A tick
/// whose sample fails or runs late sends nothing: the subscriber keeps its
/// last snapshot, whose `sampled_at` says how old it is. Any
/// request ends the stream, as for `SubscribeMesh`; a subscriber that stops
/// reading is dropped after [`MESH_WRITE_TIMEOUT`].
pub(super) async fn handle_machine_stats_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
) -> bool {
    let _subscription = engine.machine_stats_sampler().subscribe();
    let mut tick = tokio::time::interval(crate::machine_stats::STREAM_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let stats = match engine.machine_stats().await {
                    Ok(stats) => stats,
                    Err(why) => {
                        tracing::debug!("machine stats: no snapshot this tick: {why}");
                        continue;
                    }
                };
                let frame = Response::MachineStats(stats);
                let written = tokio::time::timeout(
                    MESH_WRITE_TIMEOUT,
                    write_response(writer, &frame),
                )
                .await;
                if !matches!(written, Ok(Ok(()))) {
                    return false;
                }
            }
            frame = read_frame(reader, partial) => {
                return match frame {
                    Ok(Frame::Line(_)) => true,
                    Ok(Frame::Eof) | Err(_) => false,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        false
                    }
                };
            }
        }
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use pu_core::canon::CanonicalPath;

    // A Windows pipe write completes into the transport's buffer, so the
    // first write never stalls there; only a later one does.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn given_client_not_reading_should_time_out_fs_event_write() {
        let (ours, _theirs) = crate::ipc_server::tests::pair().await;
        use crate::ipc_server::conn::IntoConn as _;
        let (_reader, mut writer) = ours.into_conn();
        // Far more than the socket buffers hold, and nobody reads `_theirs`.
        let resp = Response::FsEvent {
            root: "/r".into(),
            paths: vec!["/r/".to_string() + &"x".repeat(1000); 16_384],
        };
        let started = std::time::Instant::now();
        let written =
            write_fs_event(&mut writer, &resp, std::time::Duration::from_millis(200)).await;
        assert!(!written);
        // Bounded (it never blocks on the stalled reader); generous for loaded CI.
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
    }
    use std::sync::mpsc;

    #[test]
    fn given_pathless_rescan_should_wake_stream_and_invalidate_root() {
        use notify::event::Flag;
        use std::sync::atomic::{AtomicBool, Ordering};

        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let overflowed = AtomicBool::new(false);
        let event = notify::Event::new(notify::EventKind::Other).set_flag(Flag::Rescan);

        queue_fs_event(Ok(event), &tx, &overflowed);

        assert_eq!(rx.try_recv().unwrap(), Vec::<std::path::PathBuf>::new());
        assert!(overflowed.load(Ordering::Relaxed));
    }

    fn collector() -> (
        impl Fn() -> mpsc::Sender<notify::Result<notify::Event>>,
        mpsc::Receiver<notify::Result<notify::Event>>,
    ) {
        let (tx, rx) = mpsc::channel();
        (move || tx.clone(), rx)
    }

    fn failing_native(
        _: mpsc::Sender<notify::Result<notify::Event>>,
    ) -> notify::Result<BoxedWatcher> {
        Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch))
    }

    #[test]
    fn given_native_recursive_watch_fails_should_poll_and_still_report_changes() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().canonical().unwrap();
        let (handler, rx) = collector();
        let interval = std::time::Duration::from_millis(200);
        let (_watcher, polling) =
            watch_dir(&root, true, interval, handler, failing_native).unwrap();
        assert!(polling);
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/new.txt"), "x").unwrap();
        let deadline = std::time::Instant::now() + interval * 20;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let event = rx
                .recv_timeout(remaining)
                .expect("polling watcher reported no change")
                .unwrap();
            if event.paths.iter().any(|p| p.ends_with("sub/new.txt")) {
                break;
            }
        }
    }

    #[test]
    fn given_native_non_recursive_watch_fails_should_report_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (handler, _rx) = collector();
        assert!(watch_dir(tmp.path(), false, FS_POLL_INTERVAL, handler, failing_native).is_err());
    }

    #[test]
    fn given_native_watch_works_should_not_poll() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (handler, _rx) = collector();
        let (_watcher, polling) = watch_dir(tmp.path(), true, FS_POLL_INTERVAL, handler, |h| {
            notify::recommended_watcher(h).map(|w| Box::new(w) as BoxedWatcher)
        })
        .unwrap();
        assert!(!polling);
    }
}
