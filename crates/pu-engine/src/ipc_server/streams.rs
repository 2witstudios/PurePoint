use std::sync::Arc;

use crate::chat::person::{Gone, WhyGone};
use crate::engine::{AttachmentCursor, Engine, NeedsRoom, OutputRoom, PtySize};
use crate::output_buffer::OutputBuffer;
use crate::own_tools::{MOST_WINDOWS, signed};
use crate::principal::Principal;
use pu_core::protocol::{PersonAnswer, PersonAnswered, PhoneAnswered, Request, Response};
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
                    Some(input @ Request::Input { .. }) if !gate.is_noted(writer, &input).await => {}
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
/// stream stays open. The person is never refused; what an agent sends inside
/// a stream needs its role's permission, and is recorded, each kind of frame
/// once.
pub(super) struct FrameGate<'a> {
    pub(super) engine: &'a Engine,
    pub(super) principal: crate::principal::Principal,
    answered: bool,
    recorded: std::collections::HashSet<String>,
}

impl<'a> FrameGate<'a> {
    pub(super) async fn new(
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
            recorded: Default::default(),
        }
    }

    pub(super) async fn allows(&mut self, writer: &mut IpcWriter, request: &Request) -> bool {
        match &self.principal {
            crate::principal::Principal::Local | crate::principal::Principal::Terminal(_) => {
                return true;
            }
            crate::principal::Principal::Agent(_) => {
                if self.engine.callers().still(&self.principal).is_err() {
                    return false;
                }
                let checked = self.check(request).await;
                let answer = checked
                    .as_ref()
                    .err()
                    .map_or(&Response::Ok, |refusal| refusal);
                let kind = crate::audit::kind_of(request);
                if self.recorded.insert(kind)
                    && let Some(entry) = self
                        .engine
                        .asked(&self.principal, Some(request), None)
                        .await
                {
                    entry.answered_with(answer);
                }
                if checked.is_err() && !std::mem::replace(&mut self.answered, true) {
                    let _ = write_response(writer, answer).await;
                }
                return checked.is_ok();
            }
            crate::principal::Principal::Peer(_) => {}
        }
        let Err(refusal) = self.check(request).await else {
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

    /// Whether they may send `request`, and to this agent.
    async fn check(&self, request: &Request) -> Result<(), crate::callers::Refusal> {
        let (engine, by) = (self.engine, &self.principal);
        engine.authorize_request(by, request).await?;
        engine.may_act_through(by, request).await
    }

    /// Whether it is noted that whoever types had a say in the agent, where
    /// that has to be: a refusal is answered once, as above.
    async fn is_noted(&mut self, writer: &mut IpcWriter, request: &Request) -> bool {
        let noted = self.engine.note_a_say(&self.principal, request).await;
        if let Err(refusal) = &noted
            && !std::mem::replace(&mut self.answered, true)
        {
            let _ = write_response(writer, refusal).await;
        }
        noted.is_ok()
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
    principal: &Principal,
) -> bool {
    use pu_core::conversation::Event;
    let device = engine.device_of(principal);
    let shown = Shown {
        agent_id,
        elsewhere: principal.is_a_computer(),
        device: &device,
    };
    // Every change after `sent`, the last revision the client got, is in `rx`.
    let wire = Parts::wire(writer.account());
    let first = Box::pin(send_snapshot(writer, engine, shown, limit, wire)).await;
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
                match Box::pin(send_missed(writer, engine, shown, sent, bytes)).await {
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
                    let response = shown.update(update);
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
            match Box::pin(send_snapshot(writer, engine, shown, limit, wire)).await {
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

/// The chat that a client follows.
#[derive(Clone, Copy)]
struct Shown<'a> {
    agent_id: &'a str,
    /// Another computer does.
    elsewhere: bool,
    /// What the computer or phone that does is called.
    device: &'a str,
}

impl Shown<'_> {
    fn request(self, request: &mut pu_core::conversation::RuntimeRequest) {
        if self.elsewhere {
            crate::chat::person::shown_elsewhere(request);
        }
        crate::chat::person::shown_on(request, self.device);
    }

    fn update(self, update: crate::chat::Update) -> Response {
        let mut event = update.event;
        if let pu_core::conversation::Event::Request { request } = &mut event {
            self.request(request);
        }
        Response::ConversationUpdate {
            agent_id: self.agent_id.to_owned(),
            revision: update.revision,
            event: Box::new(event),
        }
    }
}

/// Once there is room for them, send the changes after `sent`, of which the
/// first takes `first` bytes, from the few the conversation keeps, and return the
/// last one's revision, `sent` when it missed none. `None`: only a snapshot brings the client up to date.
async fn send_missed(
    writer: &mut IpcWriter,
    engine: &Engine,
    shown: Shown<'_>,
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
    let mut updates = engine
        .conversation_changes(shown.agent_id, sent, most)
        .await;
    if updates.is_none() && most == few {
        // The next one's length isn't known: it may be longer than that.
        drop(room);
        let most;
        (room, most) = parts.open(bytes).await;
        updates = engine
            .conversation_changes(shown.agent_id, sent, most)
            .await;
    }
    let Some(updates) = updates else {
        return Ok(None);
    };
    let opening = parts.opening();
    let mut last = sent;
    for update in updates {
        last = update.revision;
        let response = shown.update(update);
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
    shown: Shown<'_>,
    limit: Option<usize>,
    (parts, mut batches): (Parts, tokio::sync::mpsc::Receiver<crate::parts::Part>),
) -> std::io::Result<Result<(u64, Updates), Response>> {
    let snapshot = engine.subscribe_conversation(shown.agent_id, limit, &parts);
    match write_batches(writer, &parts, &mut batches, snapshot).await? {
        Ok((mut closing, updates)) => {
            if let Response::ConversationSubscribed { snapshot, .. } = &mut closing {
                let requests = &mut snapshot.requests;
                requests.iter_mut().for_each(|it| shown.request(it));
            }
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

/// What a stream answers a frame from a peer revoked after it opened, before
/// it closes.
pub(super) fn revoked_frame() -> Response {
    Response::Error {
        code: crate::engine_state::codes::REVOKED.into(),
        message: "this member's mesh certificate is revoked".into(),
        detail: None,
    }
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

/// Whether the person is asked on the computer that `principal` is, and their
/// answer there counts. If not, `calling` hears why.
fn counts(engine: &Engine, principal: &Principal, calling: &crate::own_tools::Calling) -> bool {
    let Err(refused) = engine.may_answer_for_the_person(principal) else {
        return true;
    };
    if let Response::Error { message, .. } = *refused {
        let _ = calling.confirm_first.set(message);
    }
    false
}

/// `OwnToolCall`: every `OwnToolProgress` as it happens, then the final reply.
/// A client that hangs up cancels the call. The connection is the call's
/// alone. A question that only the person can answer is asked in the chat of
/// the agent that called, here or by the daemon there (`OwnToolAsks`), and
/// never passes through the agent.
pub(super) async fn handle_tool_call(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Engine,
    principal: &Principal,
    call: pu_core::protocol::OwnToolCall,
) -> bool {
    let (send, mut updates) = tokio::sync::mpsc::channel(16);
    let (shows, mut windows) = tokio::sync::mpsc::channel(MOST_WINDOWS);
    // A call can take several requests, each with windows of its own.
    let mut told = 0;
    let mut report = move |update: crate::own_tools::Update| {
        if let Some(window) = update.window.filter(|_| told < MOST_WINDOWS) {
            told += 1;
            let _ = shows.try_send(window);
        }
        // What comes faster than it is read is left out.
        let _ = send.try_send(Response::OwnToolProgress {
            progress: update.progress,
            total: update.total,
            message: update.message,
        });
    };
    let (asks, mut asked) = tokio::sync::mpsc::channel(1);
    let entry = call.entry.clone();
    let (phones, mut for_phones) = tokio::sync::mpsc::channel(1);
    let mut calling = engine.calling(principal).await;
    let machine = engine.machine_name(None);
    let has_a_chat = match principal {
        Principal::Peer(peer) => peer.within.asks && peer.within.signs,
        _ => engine.has_a_chat(principal),
    };
    calling.phones = has_a_chat.then_some(phones);
    // For the chat of the agent that called, here or there.
    let app = engine.own_tools().app_of(&principal.access(), &call);
    let _in_use = match (principal, app) {
        (Principal::Agent(agent), Some(app)) => {
            engine.own_tools().uses(&agent.agent_id, &app, None)
        }
        (Principal::Peer(peer), Some(app)) if peer.within.asks => {
            let uses = Response::OwnToolUses { app };
            if write_response(writer, &uses).await.is_err() {
                return false;
            }
            None
        }
        _ => None,
    };
    let result = {
        let tools = engine.own_tools();
        let call = tools.call(principal, call, &mut report, &asks, &calling);
        tokio::pin!(call);
        // Its question to the person, in the chat here or where the agent is.
        let mut why = WhyGone::default();
        let mut here = std::pin::pin!(None);
        let mut at_the_phones = std::pin::pin!(None);
        let mut phones_there: Option<signed::Ask> = None;
        let mut there: Option<(String, tokio::sync::oneshot::Sender<PersonAnswer>)> = None;
        let result = loop {
            tokio::select! {
                biased;
                Some(update) = updates.recv() => {
                    if write_response(writer, &update).await.is_err() {
                        break None;
                    }
                }
                Some(window) = windows.recv() => match principal {
                    Principal::Agent(agent) => {
                        engine.say_window(&agent.agent_id, &entry, &machine, &window).await;
                    }
                    Principal::Peer(peer) if peer.within.asks => {
                        let crate::own_tools::Window { why, seconds } = window;
                        let window = Response::OwnToolWindow { why, seconds };
                        if write_response(writer, &window).await.is_err() {
                            break None;
                        }
                    }
                    _ => {}
                },
                result = &mut call => break Some(result),
                Some(ask) = asked.recv() => match principal {
                    Principal::Agent(agent) => {
                        // Of this question alone.
                        why = WhyGone::default();
                        here.set(Some(engine.ask_the_person(&agent.agent_id, ask, Arc::clone(&why))));
                    }
                    Principal::Peer(peer)
                        if peer.within.asks && !counts(engine, principal, &calling) =>
                    {
                        drop(ask);
                    }
                    Principal::Peer(peer)
                        if peer.within.asks
                            && !peer.within.plans
                            && !ask.question.plan.is_empty() =>
                    {
                        // It would show the question without it.
                        let _ = ask.answer.send(PersonAnswer::NoPlan);
                    }
                    Principal::Peer(peer) if peer.within.asks => {
                        let crate::own_tools::person::Ask { question, answer, .. } = ask;
                        there = Some((question.id.clone(), answer));
                        let asks = Response::OwnToolAsks { question };
                        if write_response(writer, &asks).await.is_err() {
                            break None;
                        }
                    }
                    // There is no chat to ask in, which it hears from this.
                    _ => drop(ask),
                },
                Some(ask) = for_phones.recv() => match principal {
                    Principal::Agent(agent) => {
                        let asks = engine.ask_the_phones(&agent.agent_id, ask, &machine);
                        at_the_phones.set(Some(asks));
                    }
                    // Whether what is said there counts doesn't matter: the
                    // signature does.
                    _ => {
                        let signed::Question { text, keys, .. } = &ask.question;
                        let (question, keys) = (text.clone(), keys.clone());
                        phones_there = Some(ask);
                        let asks = Response::OwnToolSigns { question, keys };
                        if write_response(writer, &asks).await.is_err() {
                            break None;
                        }
                    }
                },
                () = async { phones_there.as_mut().expect("checked").answer.closed().await }, if phones_there.is_some() => {
                    let ask = phones_there.take().expect("checked");
                    let how = ask.how.get().copied().unwrap_or(signed::How::Gone);
                    let over = Response::OwnToolSigned {
                        phone_question: ask.question.id().to_owned(),
                        how: how.word().to_owned(),
                    };
                    if write_response(writer, &over).await.is_err() {
                        break None;
                    }
                }
                () = async { at_the_phones.as_mut().as_pin_mut().expect("checked").await }, if at_the_phones.is_some() => {
                    at_the_phones.set(None);
                }
                // The person said yes to everything meanwhile.
                () = async { there.as_mut().expect("checked").1.closed().await }, if there.is_some() => {
                    let (person_question, _) = there.take().expect("checked");
                    let asked = Response::OwnToolAsked { person_question };
                    if write_response(writer, &asked).await.is_err() {
                        break None;
                    }
                }
                () = async { here.as_mut().as_pin_mut().expect("checked").await }, if here.is_some() => {
                    here.set(None);
                }
                // A request sent meanwhile is not served.
                frame = read_frame(reader, partial) => match frame {
                    // Set only where the daemon there answers for its person.
                    Ok(Frame::Line(line)) => {
                        let said = serde_json::from_str::<PersonAnswered>(line.trim());
                        if let Ok(said) = said
                            && let Some((_, answer)) =
                                there.take_if(|(id, _)| *id == said.person_question)
                            // It may have been put out of the mesh meanwhile.
                            && counts(engine, principal, &calling)
                        {
                            let _ = answer.send(said.answer);
                        }
                        if let Ok(said) = serde_json::from_str::<PhoneAnswered>(line.trim())
                            && let Some(ask) =
                                phones_there.take_if(|ask| ask.question.id() == said.phone_question)
                        {
                            let said = ask.question.answered(said.said);
                            let _ = ask.answer.send(said);
                        }
                    }
                    Ok(Frame::Eof) | Err(_) => break None,
                    Ok(Frame::TooLarge) => {
                        reject_frame_too_large(writer).await;
                        break None;
                    }
                }
            }
        };
        if result.is_none() {
            // For the question that goes with this.
            let _ = why.set(Gone::HungUp);
        }
        result
    };
    if let (Principal::Agent(agent), Some(why)) = (principal, calling.stopped.get()) {
        engine.say_stopped(&agent.agent_id, why).await;
    }
    // Also of a call that nobody waits for any more.
    writer.went_by(calling.used.told());
    if let Some(result) = result {
        let _ = write_response(writer, &result).await;
    }
    false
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

/// `RegisterApp` (C51): the desktop app stays connected here, and each
/// update it is to install goes out as an `AppUpdateRequested`. Any line or
/// a hang-up ends it.
pub(super) async fn handle_app_stream(
    reader: &mut IpcReader,
    partial: &mut Vec<u8>,
    writer: &mut IpcWriter,
    engine: &Arc<Engine>,
    path: String,
    version: String,
    can_update: bool,
) -> bool {
    let mut app = match engine.register_app(path, version, can_update).await {
        Ok(app) => app,
        Err(refusal) => return write_response(writer, &refusal).await.is_ok(),
    };
    if write_response(writer, &Response::Ok).await.is_err() {
        return false;
    }
    loop {
        tokio::select! {
            id = app.next() => {
                // Another connection of the app took this one's place.
                let Some(id) = id else { return false };
                let frame = Response::AppUpdateRequested { id };
                let written =
                    tokio::time::timeout(MESH_WRITE_TIMEOUT, write_response(writer, &frame)).await;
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
