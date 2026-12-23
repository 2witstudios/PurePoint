//! One session's state and its channels, the same on both sides: the frame
//! reader applies the other side's frames to it, the frame writer takes the
//! next frame to send from it, and each channel's [`MuxReader`] and
//! [`MuxWriter`] move bytes in and out of it.
//!
//! What a channel holds, and what charges it to the member's budget:
//!
//! - **Receiving.** Its window: credit granted, bytes received and not yet
//!   read, and bytes read and not yet granted back. It starts at `floor`,
//!   doubles when the sender ran out of credit (`blocked`) and the reader
//!   has kept up, and shrinks back when the channel is idle or memory is
//!   short (`reclaim`, `returned`).
//! - **Sending.** At most one frame, staged only against credit, so it can
//!   always go out. Without room in the budget a channel stages
//!   [`FREE_STAGE`] bytes at a time instead: slower, never stuck.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, OwnedSemaphorePermit, oneshot, watch};
use tokio::time::Instant;

use super::frame::{self, Frame, MAX_PAYLOAD};
use super::{CloseReason, OpenError, WindowConfig};
use crate::budget::{Charge, History, Member, Opening, Progress};

/// What a channel may stage without room in the budget (part of
/// [`super::CHANNEL_COST`]).
const FREE_STAGE: usize = 1024;
/// A frame up to this long shares its memory with the one before it.
const SMALL: usize = 1024;
/// Control bytes queued before this side stops reading from the other, so
/// one that floods and never reads can't make it queue more.
pub(super) const CONTROL_LIMIT: usize = 64 * 1024;
/// A window grows up to here whenever the budget has room; past it, only
/// while the member uses less than half of its budget. Large windows never
/// keep small ones small.
const MODEST_WINDOW: usize = 256 * 1024;
/// The window of a channel still reading a long first request.
const LINE_WINDOW: usize = 64 * 1024;
/// A channel this long without data gives its window and stage back.
const IDLE: Duration = Duration::from_secs(10);
/// How often idle channels are looked for.
pub(super) const SWEEP: Duration = Duration::from_secs(2);
/// A channel that sent no more than a frame in this long is quiet: its next
/// frame goes ahead of the busy channels'.
const QUIET: Duration = Duration::from_millis(100);
/// A reader keeps up when it has read everything within this long of the
/// sender running out of credit. So a window grows to about what its reader
/// takes in this time, and a slow reader's stays small.
const KEEPS_UP: Duration = Duration::from_millis(100);

/// Which side of the session this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Opens channels.
    Client,
    /// Serves them.
    Server,
}

pub(super) struct Core {
    pub role: Role,
    pub member: Member,
    pub windows: WindowConfig,
    state: Mutex<State>,
    /// Told when there may be a frame to write.
    pub work: Notify,
    /// Told when queued control frames were written.
    room: Notify,
    /// Told when a channel ended.
    ended: Notify,
    closed: watch::Sender<Option<CloseReason>>,
}

pub(super) struct State {
    channels: HashMap<u32, Chan>,
    /// The highest channel ID opened so far.
    pub last_id: u32,
    /// Frames that carry no channel bytes, written first.
    control: VecDeque<Frame>,
    control_bytes: usize,
    /// Channels with something to write, each in one of the two, once.
    quiet: VecDeque<u32>,
    turns: VecDeque<u32>,
    closed: Option<CloseReason>,
}

struct Chan {
    // Receiving.
    chunks: VecDeque<Vec<u8>>,
    /// Consumed from the first chunk.
    offset: usize,
    /// Credit granted + bytes held + bytes owed; what `charge` covers.
    window: usize,
    /// Credit the other side holds.
    allowance: usize,
    /// Read, and not yet granted back.
    owed: usize,
    /// When the other side last ran out of credit: the window doubles if the
    /// reader catches up soon after.
    starved: Option<Instant>,
    /// Bytes read since the window last grew: it grows for a reader that keeps
    /// up, not for a sender that says it does.
    read: usize,
    /// Credit asked back and not yet answered.
    reclaiming: Option<usize>,
    remote_eof: bool,
    reader_alive: bool,
    read_waker: Option<Waker>,
    // Sending.
    credit: usize,
    staged: Vec<u8>,
    stage: Option<Charge>,
    /// `blocked` was said (or is to be) since credit last came.
    blocked: bool,
    say_blocked: bool,
    /// It writes an [`Opening`]: whether the other side has read it matters.
    opens: bool,
    receipt: Receipt,
    /// When credit last came.
    credited_at: Instant,
    /// When it last had the turn to catch up.
    caught_up_at: Option<Instant>,
    eof: bool,
    eof_sent: bool,
    writer_alive: bool,
    write_waker: Option<Waker>,
    /// In `quiet` or `turns`.
    queued: bool,
    /// Bytes sent since the channel was last quiet, and when last.
    burst: usize,
    sent_at: Instant,
    // The channel.
    used_at: Instant,
    /// The other side closed it, or the session ended.
    gone: bool,
    /// Not yet announced to the other side: nothing may be written for it.
    held: bool,
    opening: Option<oneshot::Sender<Result<(), OpenError>>>,
    proven: bool,
    /// A long line is being read, its memory charged elsewhere.
    long_line: bool,
    charge: Charge,
    place: Option<OwnedSemaphorePermit>,
}

/// Whether the other side has everything sent on a channel that is out of
/// credit. It is asked for no credit back, which it answers at once, after all
/// that was sent before: if no credit came by then, it has the bytes and hasn't
/// read them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Receipt {
    /// Not out of credit.
    Moving,
    /// To be asked once an earlier `reclaim` is answered.
    Wanted,
    Asked,
    /// It had everything then.
    Has(Instant),
}

impl Chan {
    /// Ask whether the other side has all that was sent. Only one `reclaim`
    /// may be open at a time.
    fn ask_receipt(&mut self, id: u32) -> Option<Frame> {
        if self.reclaiming.is_some() {
            self.receipt = Receipt::Wanted;
            return None;
        }
        self.reclaiming = Some(0);
        self.receipt = Receipt::Asked;
        Some(Frame::Reclaim { id, credit: 0 })
    }

    fn new(charge: Charge, window: usize, place: Option<OwnedSemaphorePermit>) -> Self {
        let now = Instant::now();
        Self {
            chunks: VecDeque::new(),
            offset: 0,
            window,
            allowance: window,
            owed: 0,
            starved: None,
            read: 0,
            reclaiming: None,
            remote_eof: false,
            reader_alive: true,
            read_waker: None,
            credit: 0,
            staged: Vec::new(),
            stage: None,
            blocked: false,
            say_blocked: false,
            opens: false,
            receipt: Receipt::Moving,
            credited_at: now,
            caught_up_at: None,
            eof: false,
            eof_sent: false,
            writer_alive: true,
            write_waker: None,
            queued: false,
            burst: 0,
            sent_at: now,
            used_at: now,
            gone: false,
            held: false,
            opening: None,
            proven: true,
            long_line: false,
            charge,
            place,
        }
    }

    fn released(&self) -> bool {
        !self.reader_alive && !self.writer_alive
    }

    /// Whether the writer has something of this channel's to send.
    fn wants_turn(&self) -> bool {
        !self.held
            && !self.gone
            && self.opening.is_none()
            && (!self.staged.is_empty()
                || self.say_blocked
                || (self.eof && !self.eof_sent)
                || self.released())
    }

    fn wake(&mut self) {
        for waker in [self.read_waker.take(), self.write_waker.take()]
            .into_iter()
            .flatten()
        {
            waker.wake();
        }
    }

    /// The largest window it may have now.
    fn ceiling(&self, member: &Member, windows: &WindowConfig) -> usize {
        if !self.proven {
            return if self.long_line {
                LINE_WINDOW
            } else {
                windows.floor
            };
        }
        if member.pressed() {
            return windows.floor;
        }
        if member.used() < member.limit() / 2 {
            windows.max
        } else {
            windows.max.min(MODEST_WINDOW)
        }
    }

    /// `n` bytes were read (or discarded): grow the window if the sender was
    /// starved and nothing is left to read, and grant credit back in halves
    /// of the window. Returns the credit to grant.
    fn consumed(&mut self, n: usize, member: &Member, windows: &WindowConfig) -> Option<u32> {
        self.owed += n;
        self.read = self.read.saturating_add(n);
        if self.gone || self.remote_eof {
            return None;
        }
        if self.chunks.is_empty()
            && self.read >= self.window / 2
            && let Some(starved) = self.starved.take()
            && starved.elapsed() <= KEEPS_UP
        {
            let more = self
                .window
                .min(self.ceiling(member, windows).saturating_sub(self.window));
            if more > 0 && self.charge.grow(more) {
                self.window += more;
                self.owed += more;
                self.read = 0;
            }
        }
        if self.owed < (self.window / 2).max(1) {
            return None;
        }
        let credit = std::mem::take(&mut self.owed);
        self.allowance += credit;
        Some(credit as u32)
    }

    /// Keep `bytes` for the reader. Small frames join the one before: what
    /// each would take beside its bytes is charged nowhere.
    fn keep(&mut self, bytes: Vec<u8>) {
        match self.chunks.back_mut() {
            Some(last) if bytes.len() <= SMALL && last.len() + bytes.len() <= MAX_PAYLOAD => {
                join(last, &bytes);
            }
            _ => self.chunks.push_back(bytes),
        }
    }

    /// Give up `n` bytes of the window that nobody holds.
    fn narrow(&mut self, n: usize) {
        self.window -= n;
        self.charge.shrink(n);
    }
}

/// Add `bytes` to a chunk that has less than `MAX_PAYLOAD`. Its capacity isn't
/// left to `Vec`, which doubles it: what a chunk has to spare is charged
/// nowhere, so it is a sixteenth and 64 bytes at most.
fn join(chunk: &mut Vec<u8>, bytes: &[u8]) {
    let len = chunk.len() + bytes.len();
    if chunk.capacity() < len {
        let room = (len + len / 16 + 64).min(MAX_PAYLOAD);
        chunk.reserve_exact(room - chunk.len());
    }
    chunk.extend_from_slice(bytes);
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn send(&mut self, frame: Frame) {
        self.control_bytes += CONTROL_SIZE;
        self.control.push_back(frame);
    }

    /// Give `id` a turn if it has something to write and isn't waiting for
    /// one already.
    fn enqueue(&mut self, id: u32) {
        let Some(chan) = self.channels.get_mut(&id) else {
            return;
        };
        if chan.queued || !chan.wants_turn() {
            return;
        }
        chan.queued = true;
        if chan.sent_at.elapsed() > QUIET {
            chan.burst = 0;
        }
        if chan.burst + chan.staged.len() <= MAX_PAYLOAD {
            self.quiet.push_back(id);
        } else {
            self.turns.push_back(id);
        }
    }

    /// Whether `id` was opened, so that a frame for it now is a late one.
    fn known(&self, id: u32) -> Result<(), String> {
        if id <= self.last_id {
            Ok(())
        } else {
            Err(format!("frame for channel {id}, which was never opened"))
        }
    }

    /// The next frame to write: control frames, then a frame from each quiet
    /// channel, then one from each other in turn.
    fn next(&mut self) -> (Option<Frame>, bool) {
        if let Some(frame) = self.control.pop_front() {
            self.control_bytes -= CONTROL_SIZE;
            return (Some(frame), false);
        }
        while let Some(id) = self.quiet.pop_front().or_else(|| self.turns.pop_front()) {
            let Some(chan) = self.channels.get_mut(&id) else {
                continue;
            };
            chan.queued = false;
            if !chan.wants_turn() {
                continue;
            }
            let frame = if !chan.staged.is_empty() {
                let now = Instant::now();
                let bytes = std::mem::take(&mut chan.staged);
                chan.burst += bytes.len();
                chan.sent_at = now;
                chan.used_at = now;
                if let Some(waker) = chan.write_waker.take() {
                    waker.wake();
                }
                Frame::Data { id, bytes }
            } else if chan.say_blocked {
                chan.say_blocked = false;
                if chan.credit > 0 {
                    self.enqueue(id);
                    continue;
                }
                // All it staged is on its way, so this goes after it.
                let ask = if chan.opens {
                    chan.ask_receipt(id)
                } else {
                    None
                };
                if let Some(ask) = ask {
                    self.send(ask);
                }
                Frame::Blocked { id }
            } else if chan.eof && !chan.eof_sent {
                chan.eof_sent = true;
                Frame::Eof { id }
            } else {
                self.channels.remove(&id);
                return (Some(Frame::Close { id }), true);
            };
            self.enqueue(id);
            return (Some(frame), false);
        }
        (None, false)
    }
}

/// What one queued control frame counts for: its size in memory, which is
/// more than on the wire.
const CONTROL_SIZE: usize = std::mem::size_of::<Frame>();

impl Core {
    pub fn new(role: Role, member: Member, windows: WindowConfig) -> Arc<Self> {
        Arc::new(Self {
            role,
            member,
            windows,
            state: Mutex::new(State {
                channels: HashMap::new(),
                last_id: 0,
                control: VecDeque::new(),
                control_bytes: 0,
                quiet: VecDeque::new(),
                turns: VecDeque::new(),
                closed: None,
            }),
            work: Notify::new(),
            room: Notify::new(),
            ended: Notify::new(),
            closed: watch::Sender::new(None),
        })
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Queue a frame that carries no channel bytes.
    pub fn send(&self, frame: Frame) {
        self.state().send(frame);
        self.work.notify_one();
    }

    /// Append frames to `out` until it holds `limit` bytes or none is left.
    pub fn fill(&self, out: &mut Vec<u8>, limit: usize) {
        let (mut wrote_control, mut ended) = (false, false);
        {
            let mut state = self.state();
            while out.len() < limit {
                let before = state.control_bytes;
                let (frame, closed) = state.next();
                let Some(frame) = frame else { break };
                wrote_control |= state.control_bytes < before;
                ended |= closed;
                frame.encode(out);
            }
        }
        if wrote_control {
            self.room.notify_one();
        }
        if ended {
            self.ended.notify_waiters();
        }
    }

    /// Wait until few enough control frames are queued to read more.
    pub async fn control_room(&self) {
        loop {
            if self.state().control_bytes <= CONTROL_LIMIT {
                return;
            }
            self.room.notified().await;
        }
    }

    /// Wait until every channel has ended.
    pub async fn drained(&self) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if self.state().channels.is_empty() {
                return;
            }
            ended.await;
        }
    }

    /// Channels open now, as the other side sees it.
    pub fn channels(&self) -> usize {
        let state = self.state();
        state.channels.values().filter(|chan| !chan.gone).count()
    }

    pub fn is_closed(&self) -> bool {
        self.state().closed.is_some()
    }

    pub fn reason(&self) -> Option<CloseReason> {
        self.state().closed.clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<CloseReason>> {
        self.closed.subscribe()
    }

    /// End the session once: every channel's reads and writes fail, and so
    /// do the opens still waiting. Frames already queued stay queued.
    /// Returns false when it had ended.
    pub fn end(&self, reason: CloseReason) -> bool {
        {
            let mut state = self.state();
            if state.closed.is_some() {
                return false;
            }
            state.closed = Some(reason.clone());
            for chan in state.channels.values_mut() {
                chan.gone = true;
                if let Some(opening) = chan.opening.take() {
                    let _ = opening.send(Err(OpenError::SessionClosed(reason.clone())));
                }
                chan.wake();
            }
            state.channels.retain(|_, chan| !chan.released());
        }
        self.ended.notify_waiters();
        self.closed.send_replace(Some(reason));
        true
    }

    // ---- Opening ----

    /// The client opens a channel: its ID, its halves, and the answer.
    #[allow(clippy::type_complexity)]
    pub fn open(
        self: &Arc<Self>,
        charge: Charge,
        place: Option<OwnedSemaphorePermit>,
    ) -> Result<(MuxStream, oneshot::Receiver<Result<(), OpenError>>), OpenError> {
        let mut state = self.state();
        if let Some(reason) = &state.closed {
            return Err(OpenError::SessionClosed(reason.clone()));
        }
        if state.last_id == u32::MAX {
            return Err(OpenError::Refused(
                "this session has used every channel id".into(),
            ));
        }
        state.last_id += 1;
        let id = state.last_id;
        let (tx, rx) = oneshot::channel();
        let mut chan = Chan::new(charge, self.windows.floor, place);
        chan.opening = Some(tx);
        state.channels.insert(id, chan);
        state.send(Frame::Open {
            id,
            credit: self.windows.floor as u32,
        });
        drop(state);
        self.work.notify_one();
        Ok((MuxStream::new(self, id), rx))
    }

    /// The server takes up the channel `id` the client opened with `credit`
    /// for its answers. Nothing is written for it until [`Self::opened`].
    pub fn accept(
        self: &Arc<Self>,
        id: u32,
        credit: u32,
        charge: Charge,
        place: OwnedSemaphorePermit,
    ) -> MuxStream {
        let mut chan = Chan::new(charge, self.windows.floor, Some(place));
        chan.credit = credit as usize;
        chan.proven = false;
        chan.held = true;
        let mut state = self.state();
        chan.gone = state.closed.is_some();
        state.channels.insert(id, chan);
        drop(state);
        MuxStream::new(self, id)
    }

    /// Tell the client the channel is open.
    pub fn opened(&self, id: u32) {
        let mut state = self.state();
        state.send(Frame::OpenOk {
            id,
            credit: self.windows.floor as u32,
        });
        if let Some(chan) = state.channels.get_mut(&id) {
            chan.held = false;
        }
        state.enqueue(id);
        drop(state);
        self.work.notify_one();
    }

    /// Tell the client the channel was refused, and forget it.
    pub fn refused(&self, id: u32, reason: u8, message: String) {
        let mut state = self.state();
        state.channels.remove(&id);
        state.send(Frame::OpenFail {
            id,
            reason,
            message,
        });
        drop(state);
        self.work.notify_one();
        self.ended.notify_waiters();
    }

    // ---- The other side's frames ----

    /// Apply a frame about an open channel, or `ping`. Never waits.
    pub fn apply(&self, frame: Frame) -> Result<(), String> {
        let mut state = self.state();
        let id = frame.channel();
        if let Frame::Ping { data } = frame {
            state.send(Frame::Pong { data });
            drop(state);
            self.work.notify_one();
            return Ok(());
        }
        let Some(chan) = state.channels.get_mut(&id).filter(|chan| !chan.gone) else {
            // Closed while the frame was on its way.
            return state.known(id);
        };
        if chan.opening.is_some() && !matches!(frame, Frame::OpenOk { .. } | Frame::OpenFail { .. })
        {
            return Err(format!("frame for channel {id} before its open_ok"));
        }
        let mut answer = None;
        let mut ended = false;
        match frame {
            Frame::OpenOk { credit, .. } => {
                let Some(opening) = chan.opening.take() else {
                    return Err(format!("second open_ok for channel {id}"));
                };
                chan.credit = credit as usize;
                let _ = opening.send(Ok(()));
                state.enqueue(id);
            }
            Frame::OpenFail {
                reason, message, ..
            } => {
                let Some(opening) = chan.opening.take() else {
                    return Err(format!("open_fail for open channel {id}"));
                };
                chan.gone = true;
                let _ = opening.send(Err(match reason {
                    frame::REASON_NO_DAEMON => OpenError::NoDaemon(message),
                    frame::REASON_TOO_MANY_CHANNELS => OpenError::TooManyChannels(message),
                    _ => OpenError::Refused(message),
                }));
            }
            Frame::Data { bytes, .. } => {
                if chan.remote_eof {
                    return Err(format!("data on channel {id} after its eof"));
                }
                let len = bytes.len();
                if len > chan.allowance {
                    return Err(format!(
                        "channel {id} sent {len} bytes with only {} of window left",
                        chan.allowance
                    ));
                }
                chan.allowance -= len;
                chan.used_at = Instant::now();
                if chan.reader_alive {
                    chan.keep(bytes);
                    if let Some(waker) = chan.read_waker.take() {
                        waker.wake();
                    }
                } else {
                    // Nobody will read it: discard, and keep the sender moving.
                    answer = chan
                        .consumed(len, &self.member, &self.windows)
                        .map(|credit| Frame::Window { id, credit });
                }
            }
            Frame::Eof { .. } => {
                if chan.remote_eof {
                    return Err(format!("second eof on channel {id}"));
                }
                chan.remote_eof = true;
                if let Some(waker) = chan.read_waker.take() {
                    waker.wake();
                }
            }
            Frame::Close { .. } => {
                chan.gone = true;
                chan.place = None;
                chan.staged = Vec::new();
                chan.stage = None;
                chan.wake();
                if chan.released() {
                    state.channels.remove(&id);
                }
                ended = true;
                answer = Some(Frame::Close { id });
            }
            Frame::Window { credit, .. } => {
                chan.credit = chan.credit.saturating_add(credit as usize);
                chan.blocked = false;
                chan.say_blocked = false;
                chan.receipt = Receipt::Moving;
                chan.credited_at = Instant::now();
                if let Some(waker) = chan.write_waker.take() {
                    waker.wake();
                }
            }
            Frame::Blocked { .. } => {
                // Credit it hasn't used may still be on its way to it.
                chan.starved = Some(Instant::now());
                if chan.chunks.is_empty() {
                    answer = chan
                        .consumed(0, &self.member, &self.windows)
                        .map(|credit| Frame::Window { id, credit });
                }
            }
            Frame::Reclaim { credit, .. } => {
                let back = chan.credit.min(credit as usize);
                chan.credit -= back;
                answer = Some(Frame::Returned {
                    id,
                    credit: back as u32,
                });
            }
            Frame::Returned { credit, .. } => {
                let back = credit as usize;
                let Some(asked) = chan.reclaiming.take() else {
                    return Err(format!("credit returned on channel {id} unasked"));
                };
                if back > asked || back > chan.allowance {
                    return Err(format!("too much credit returned on channel {id}"));
                }
                chan.allowance -= back;
                chan.narrow(back);
                match chan.receipt {
                    Receipt::Wanted => answer = chan.ask_receipt(id),
                    Receipt::Asked => chan.receipt = Receipt::Has(Instant::now()),
                    Receipt::Moving | Receipt::Has(_) => {}
                }
            }
            Frame::Open { .. } | Frame::Ping { .. } | Frame::Pong { .. } => {
                return Err(format!("unexpected frame type {}", frame.kind()));
            }
        }
        if let Some(answer) = answer {
            state.send(answer);
        }
        drop(state);
        self.work.notify_one();
        if ended {
            self.ended.notify_waiters();
        }
        Ok(())
    }

    /// Shrink the windows of idle channels to the floor, and of every
    /// channel when memory is short.
    pub fn sweep(&self) {
        let pressed = self.member.pressed();
        let mut state = self.state();
        if state.closed.is_some() {
            return;
        }
        let floor = self.windows.floor;
        let mut asks = Vec::new();
        for (&id, chan) in &mut state.channels {
            if chan.gone || chan.held || chan.opening.is_some() {
                continue;
            }
            let idle = chan.used_at.elapsed() >= IDLE;
            if idle && chan.staged.is_empty() {
                chan.stage = None;
            }
            let target = match (idle, pressed) {
                (true, _) => floor,
                (false, true) => (chan.window / 2).max(floor),
                (false, false) => continue,
            };
            let spare = chan.owed.min(chan.window.saturating_sub(target));
            chan.owed -= spare;
            chan.narrow(spare);
            let ask = chan.window.saturating_sub(target).min(chan.allowance);
            if ask > 0 && chan.reclaiming.is_none() {
                chan.reclaiming = Some(ask);
                asks.push(Frame::Reclaim {
                    id,
                    credit: ask as u32,
                });
            }
        }
        let any = !asks.is_empty();
        for ask in asks {
            state.send(ask);
        }
        drop(state);
        if any {
            self.work.notify_one();
        }
    }

    // ---- The halves ----

    /// A half was dropped: once both are, the channel is closed after what
    /// it staged is written.
    fn release(&self, id: u32, half: impl FnOnce(&mut Chan)) {
        let mut state = self.state();
        let Some(chan) = state.channels.get_mut(&id) else {
            return;
        };
        half(chan);
        let mut ended = false;
        if chan.released() {
            // The daemon's end closing is a clean end of the stream; a
            // client's is a hang-up.
            chan.eof |= self.role == Role::Server;
            if chan.gone {
                state.channels.remove(&id);
                ended = true;
            } else if chan.opening.take().is_some() {
                // Given up before the answer, which is ignored when it comes.
                state.channels.remove(&id);
                state.send(Frame::Close { id });
                ended = true;
            } else if !chan.held && chan.staged.is_empty() && (!chan.eof || chan.eof_sent) {
                // Nothing goes ahead of it: said at once, so that an `open`
                // that follows finds its place free.
                state.channels.remove(&id);
                state.send(Frame::Close { id });
                ended = true;
            } else {
                state.enqueue(id);
            }
        }
        drop(state);
        self.work.notify_one();
        if ended {
            self.ended.notify_waiters();
        }
    }
}

/// One channel, as its two halves: one daemon connection.
pub struct MuxStream {
    pub reader: MuxReader,
    pub writer: MuxWriter,
}

impl MuxStream {
    fn new(core: &Arc<Core>, id: u32) -> Self {
        Self {
            reader: MuxReader {
                core: Arc::clone(core),
                id,
            },
            writer: MuxWriter {
                core: Arc::clone(core),
                id,
            },
        }
    }
}

/// The read half of a channel. EOF once the other side sends `eof`; an io
/// error once the channel is reset or the session ends.
pub struct MuxReader {
    core: Arc<Core>,
    id: u32,
}

/// The write half of a channel. `poll_shutdown` sends `eof` (half-close);
/// writes wait for window credit, so a stalled reader stalls only this
/// channel.
pub struct MuxWriter {
    core: Arc<Core>,
    id: u32,
}

impl MuxReader {
    /// The channel id (nonzero, unique within the session).
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Whether a read would return at once: bytes are here, or the channel
    /// ended.
    pub fn is_ready(&self) -> bool {
        let state = self.core.state();
        state
            .channels
            .get(&self.id)
            .is_none_or(|chan| !chan.chunks.is_empty() || chan.remote_eof || chan.gone)
    }

    /// The channel's request was authorized: its memory counts as the
    /// member's own from now on, and its window may grow.
    pub fn prove(&self) {
        self.account().prove();
    }

    /// The channel's budget, to act on from elsewhere.
    pub fn account(&self) -> ChannelAccount {
        ChannelAccount {
            core: Arc::clone(&self.core),
            id: self.id,
        }
    }

    /// [`ChannelAccount::reserve_line`].
    pub fn reserve_line(
        &self,
        bytes: usize,
    ) -> impl Future<Output = LinePlace> + Send + 'static + use<> {
        self.account().reserve_line(bytes)
    }
}

/// What one channel is charged to ([`MuxReader::account`]).
#[derive(Clone)]
pub struct ChannelAccount {
    core: Arc<Core>,
    id: u32,
}

impl ChannelAccount {
    /// [`MuxReader::prove`].
    pub fn prove(&self) {
        let mut state = self.core.state();
        if let Some(chan) = state.channels.get_mut(&self.id)
            && !chan.proven
        {
            chan.proven = true;
            chan.charge.prove();
            if let Some(stage) = &mut chan.stage {
                stage.prove();
            }
        }
    }

    /// Wait for room in the member's budget to hold `bytes` of one long
    /// line. The sender gets a wider window for as long as the place is held.
    pub async fn reserve_line(self, bytes: usize) -> LinePlace {
        let (bytes, unproven) = self.asks(bytes);
        let charge = self.core.member.charge_line(bytes, unproven).await;
        let Self { core, id } = self;
        if let Some(chan) = core.state().channels.get_mut(&id) {
            chan.long_line = true;
        }
        LinePlace {
            core,
            id,
            charge: Some(charge),
        }
    }
}

impl ChannelAccount {
    /// Wait for room in the member's budget for `bytes` about to be built or
    /// written. No single reservation takes more than a quarter of what the
    /// member may use, so something larger never waits for good.
    pub async fn reserve(&self, bytes: usize) -> Charge {
        let (bytes, unproven) = self.asks(bytes);
        self.core.member.charge(bytes, unproven).await
    }

    /// A place for what a person opens on this channel ([`Member::open`]).
    pub async fn open(&self) -> Opening {
        let progress = self.progress();
        self.core.member.open(progress).await
    }

    /// A place for what follows on it ([`Member::catch_up`]).
    pub async fn catch_up(&self) -> Opening {
        let progress = self.progress();
        let (channel, began) = (self.clone(), Instant::now());
        let history = move || {
            let state = channel.core.state();
            let chan = state.channels.get(&channel.id);
            History {
                read: chan.map_or(began, |chan| chan.credited_at),
                turn: chan.and_then(|chan| chan.caught_up_at),
            }
        };
        let opening = self.core.member.catch_up(progress, history).await;
        if let Some(chan) = self.core.state().channels.get_mut(&self.id) {
            chan.caught_up_at = Some(Instant::now());
        }
        opening
    }

    /// Says from now on how far the other side is.
    fn progress(&self) -> impl Fn() -> Progress + Send + Sync + use<> {
        if let Some(chan) = self.core.state().channels.get_mut(&self.id) {
            chan.opens = true;
        }
        let (channel, began) = (self.clone(), Instant::now());
        move || {
            let state = channel.core.state();
            match state.channels.get(&channel.id) {
                Some(chan) => match chan.receipt {
                    Receipt::Has(at) => Progress::Unread(at),
                    _ => Progress::Moved(chan.sent_at.max(chan.credited_at)),
                },
                None => Progress::Moved(began),
            }
        }
    }

    /// What a reservation of `bytes` asks for, and whether it is unproven.
    fn asks(&self, bytes: usize) -> (usize, bool) {
        let unproven = self
            .core
            .state()
            .channels
            .get(&self.id)
            .is_some_and(|chan| !chan.proven);
        (bytes.min(self.largest()), unproven)
    }

    /// The most one reservation gets.
    pub fn largest(&self) -> usize {
        self.core.member.limit() / 4
    }

    /// Whose budget it is.
    pub fn member(&self) -> &Member {
        &self.core.member
    }
}

/// Room for one long line, given back when dropped.
pub struct LinePlace {
    core: Arc<Core>,
    id: u32,
    charge: Option<Charge>,
}

impl LinePlace {
    /// The line was read and is `bytes` long: what to hold until it is done
    /// with. The sender's window goes back to its own size.
    pub fn read(mut self, bytes: usize) -> Charge {
        let mut charge = self.charge.take().expect("held until here");
        charge.shrink(charge.bytes().saturating_sub(bytes));
        charge
    }
}

impl Drop for LinePlace {
    fn drop(&mut self) {
        if let Some(chan) = self.core.state().channels.get_mut(&self.id) {
            chan.long_line = false;
        }
    }
}

impl MuxWriter {
    /// The channel id (nonzero, unique within the session).
    pub fn id(&self) -> u32 {
        self.id
    }

    /// What this channel is charged to.
    pub fn account(&self) -> ChannelAccount {
        ChannelAccount {
            core: Arc::clone(&self.core),
            id: self.id,
        }
    }
}

fn session_error(reason: &CloseReason) -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        format!("mux session ended: {reason}"),
    )
}

fn reset(state: &State) -> io::Error {
    match &state.closed {
        Some(reason) => session_error(reason),
        None => io::Error::new(
            io::ErrorKind::ConnectionReset,
            "the other side closed the channel",
        ),
    }
}

impl AsyncRead for MuxReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let core = &self.core;
        let mut state = core.state();
        let Some(chan) = state.channels.get_mut(&self.id) else {
            return Poll::Ready(Err(reset(&state)));
        };
        if chan.chunks.is_empty() {
            if chan.remote_eof {
                return Poll::Ready(Ok(()));
            }
            if chan.gone {
                return Poll::Ready(Err(reset(&state)));
            }
            chan.read_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let mut copied = 0;
        while buf.remaining() > 0
            && let Some(front) = chan.chunks.front()
        {
            let n = (front.len() - chan.offset).min(buf.remaining());
            buf.put_slice(&front[chan.offset..chan.offset + n]);
            copied += n;
            chan.offset += n;
            if chan.offset == front.len() {
                chan.chunks.pop_front();
                chan.offset = 0;
                if chan.chunks.is_empty() {
                    // Not the room a full window's chunks took.
                    chan.chunks.shrink_to(4);
                }
            }
        }
        if let Some(credit) = chan.consumed(copied, &core.member, &core.windows) {
            state.send(Frame::Window {
                id: self.id,
                credit,
            });
            drop(state);
            core.work.notify_one();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for MuxWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let core = &self.core;
        let mut state = core.state();
        if let Some(reason) = &state.closed {
            return Poll::Ready(Err(session_error(reason)));
        }
        let Some(chan) = state.channels.get_mut(&self.id).filter(|chan| !chan.gone) else {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the channel is closed",
            )));
        };
        if chan.eof {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "write after shutdown",
            )));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if chan.credit == 0 {
            chan.write_waker = Some(cx.waker().clone());
            if !chan.blocked {
                chan.blocked = true;
                chan.say_blocked = true;
                state.enqueue(self.id);
                drop(state);
                core.work.notify_one();
            }
            return Poll::Pending;
        }
        let mut room = MAX_PAYLOAD - chan.staged.len();
        if chan.stage.is_none() && chan.staged.len() + buf.len().min(room) > FREE_STAGE {
            chan.stage = core.member.try_charge(MAX_PAYLOAD, !chan.proven);
            if chan.stage.is_none() {
                room = FREE_STAGE.saturating_sub(chan.staged.len());
            }
        }
        if room == 0 {
            chan.write_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let n = buf.len().min(room).min(chan.credit);
        chan.credit -= n;
        chan.staged.extend_from_slice(&buf[..n]);
        state.enqueue(self.id);
        drop(state);
        core.work.notify_one();
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &self.core.state().closed {
            Some(reason) => Poll::Ready(Err(session_error(reason))),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.core.state();
        if let Some(reason) = &state.closed {
            return Poll::Ready(Err(session_error(reason)));
        }
        if let Some(chan) = state.channels.get_mut(&self.id) {
            chan.eof = true;
            state.enqueue(self.id);
        }
        drop(state);
        self.core.work.notify_one();
        Poll::Ready(Ok(()))
    }
}

impl Drop for MuxReader {
    fn drop(&mut self) {
        let core = Arc::clone(&self.core);
        let mut grant = None;
        core.release(self.id, |chan| {
            chan.reader_alive = false;
            // Unread bytes are discarded, and credited so that the sender of
            // a channel only written to doesn't stall.
            let unread = chan.chunks.iter().map(Vec::len).sum::<usize>() - chan.offset;
            chan.chunks.clear();
            chan.offset = 0;
            if chan.writer_alive {
                grant = chan.consumed(unread, &core.member, &core.windows);
            }
        });
        if let Some(credit) = grant {
            core.send(Frame::Window {
                id: self.id,
                credit,
            });
        }
    }
}

impl Drop for MuxWriter {
    fn drop(&mut self) {
        self.core.release(self.id, |chan| chan.writer_alive = false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_small_frames_joined_should_have_little_capacity_to_spare() {
        for size in [1, 7, 100, SMALL] {
            let mut chunk = vec![0; size];
            while chunk.len() + size <= MAX_PAYLOAD {
                join(&mut chunk, &vec![1; size]);
                let spare = chunk.capacity() - chunk.len();
                assert!(spare <= chunk.len() / 16 + 64, "{spare} at {}", chunk.len());
                assert!(chunk.capacity() <= MAX_PAYLOAD);
            }
            assert!(chunk[size..].iter().all(|byte| *byte == 1));
        }
    }
}
