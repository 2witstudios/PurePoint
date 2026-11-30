//! The client side of the multiplexed relay: one session per machine, any
//! number of channels, each an `AsyncRead` + `AsyncWrite` pair that stands in
//! for one daemon connection.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::sync::{oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::frame::{self, Frame, FrameError};
use super::{DEFAULT_WINDOW, HELLO, Outbox, VERSION};

/// Client settings. [`Default`] is the production contract.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// How often to ping the relay (5 s).
    pub ping_interval: Duration,
    /// How long each ping may go unanswered before it counts as missed (10 s).
    pub ping_timeout: Duration,
    /// Consecutive missed pings that end the session (2). 0 is treated as 1.
    pub missed_pings_allowed: u32,
    /// Per-channel credit in each direction (256 KiB). A protocol constant:
    /// it must equal the relay's [`super::ServerConfig::initial_window`].
    pub initial_window: u32,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(10),
            missed_pings_allowed: 2,
            initial_window: DEFAULT_WINDOW,
        }
    }
}

/// Why [`MuxClient::handshake`] failed.
#[derive(Debug)]
pub enum HandshakeError {
    /// The far side does not speak this mux version: it ended before the
    /// hello (a `pu` without `--mux` exits 2 on the unknown flag), or its
    /// first line is not `PUMUX 1`. Fall back to the per-connection relay.
    Unsupported(String),
    /// Reading the hello or writing ours failed.
    Io(io::Error),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandshakeError::Unsupported(m) => write!(f, "multiplexed relay unsupported: {m}"),
            HandshakeError::Io(e) => write!(f, "mux handshake failed: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Why a session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// The relay's output ended (ssh exited, or the relay did).
    Eof,
    /// The relay stopped answering pings.
    PingTimeout,
    /// The relay broke the frame protocol.
    Protocol(String),
    /// Reading from or writing to the relay failed.
    Io(String),
    /// [`MuxClient::close`] was called, or every handle was dropped.
    Closed,
}

impl fmt::Display for CloseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloseReason::Eof => f.write_str("the relay closed the connection"),
            CloseReason::PingTimeout => f.write_str("the relay stopped answering pings"),
            CloseReason::Protocol(m) => write!(f, "mux protocol error: {m}"),
            CloseReason::Io(m) => write!(f, "relay i/o failed: {m}"),
            CloseReason::Closed => f.write_str("the mux session was closed"),
        }
    }
}

/// Why [`MuxClient::open`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// No daemon answered on the machine (`open_fail` reason 1; the plain
    /// relay's exit 69): report "daemon stopped".
    NoDaemon(String),
    /// The session holds its maximum of channels (`open_fail` reason 2).
    TooManyChannels(String),
    /// The relay refused for another reason (`open_fail` reason 3 or unknown).
    Refused(String),
    /// The session ended before or while opening.
    SessionClosed(CloseReason),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NoDaemon(m) => write!(f, "no daemon: {m}"),
            OpenError::TooManyChannels(m) => write!(f, "too many channels: {m}"),
            OpenError::Refused(m) => write!(f, "channel refused: {m}"),
            OpenError::SessionClosed(r) => write!(f, "{r}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// One multiplexed session, typically over one `ssh.exe` running
/// `pu daemon proxy --mux`.
///
/// A cheap, cloneable handle (`Send + Sync`). Each [`open`](Self::open) gives
/// a fresh channel that behaves like one daemon connection. When the session
/// ends (link EOF or error, missed pings, protocol error, [`close`](Self::close),
/// or the last handle being dropped), every open channel's reads and writes
/// fail with an io error and [`closed`](Self::closed) resolves. Dropping the
/// last `MuxClient` handle closes the session even while channels are open.
///
/// Must be created inside a Tokio runtime: the session runs on one spawned task.
#[derive(Clone)]
pub struct MuxClient {
    handle: Arc<Handle>,
}

struct Handle {
    inner: Arc<Inner>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.inner.end(CloseReason::Closed);
    }
}

struct Inner {
    out: Outbox,
    window: u64,
    grant_threshold: u64,
    state: Mutex<State>,
    /// Pings sent since the last pong, oldest first: (sequence, sent at).
    pings: Mutex<VecDeque<(u64, Instant)>>,
    /// Frames the reader has taken from the relay: how [`ping_loop`] tells a
    /// reader that is still delivering from one that has nothing.
    frames_read: AtomicU64,
    closed_tx: watch::Sender<Option<CloseReason>>,
    driver: Mutex<Option<AbortHandle>>,
}

struct State {
    next_id: u32,
    channels: HashMap<u32, Entry>,
    closed: Option<CloseReason>,
}

struct Entry {
    chan: Arc<Chan>,
    /// Set until `open_ok` or `open_fail` arrives.
    pending: Option<oneshot::Sender<Result<(), OpenError>>>,
}

struct Chan {
    id: u32,
    state: Mutex<ChanState>,
}

struct ChanState {
    /// Received bytes not yet read; the first chunk is consumed from `offset`.
    chunks: VecDeque<Vec<u8>>,
    offset: usize,
    /// Bytes the relay may still send before it needs more credit.
    recv_window: u64,
    /// Bytes read but not yet granted back.
    pending_grant: u64,
    /// Credit for sending to the relay.
    send_credit: u64,
    remote_eof: bool,
    remote_closed: bool,
    local_eof: bool,
    /// The session ended while this channel was open.
    failed: Option<CloseReason>,
    reader_alive: bool,
    writer_alive: bool,
    /// The channel has left the session (a `close` was sent or received).
    closed: bool,
    read_waker: Option<Waker>,
    write_waker: Option<Waker>,
}

impl ChanState {
    fn wake_all(&mut self) {
        if let Some(w) = self.read_waker.take() {
            w.wake();
        }
        if let Some(w) = self.write_waker.take() {
            w.wake();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MuxClient {
    /// Run the client side of the handshake over a fresh relay stream (the
    /// relay's stdout as `read`, its stdin as `write`) and start the session.
    ///
    /// Reads the relay's hello, then writes `PUMUX 1\n`. There is no timeout
    /// here; wrap the call in one (ssh's own connect timeout normally bounds
    /// it). On [`HandshakeError::Unsupported`], fall back to the
    /// per-connection relay.
    pub async fn handshake<R, W>(
        read: R,
        write: W,
        config: ClientConfig,
    ) -> Result<MuxClient, HandshakeError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let mut read = BufReader::new(read);
        let line = super::read_hello_line(&mut read)
            .await
            .map_err(HandshakeError::Io)?;
        let Some(line) = line else {
            return Err(HandshakeError::Unsupported(
                "the relay ended before its hello (its `pu` may predate --mux)".into(),
            ));
        };
        match super::parse_hello(&line) {
            Some(VERSION) => {}
            Some(n) => {
                return Err(HandshakeError::Unsupported(format!(
                    "the relay speaks mux version {n}, this client speaks {VERSION}"
                )));
            }
            None => {
                return Err(HandshakeError::Unsupported(format!(
                    "the relay's first line is {line:?}, not a mux hello"
                )));
            }
        }
        let mut write = write;
        write.write_all(HELLO).await.map_err(HandshakeError::Io)?;
        write.flush().await.map_err(HandshakeError::Io)?;

        let (out, rx) = Outbox::new();
        let window = u64::from(config.initial_window);
        let inner = Arc::new(Inner {
            out,
            window,
            grant_threshold: (window / 4).max(1),
            state: Mutex::new(State {
                next_id: 1,
                channels: HashMap::new(),
                closed: None,
            }),
            pings: Mutex::new(VecDeque::new()),
            frames_read: AtomicU64::new(0),
            closed_tx: watch::Sender::new(None),
            driver: Mutex::new(None),
        });
        let driver = tokio::spawn(drive(Arc::clone(&inner), read, write, rx, config));
        *lock(&inner.driver) = Some(driver.abort_handle());
        // The driver may already have ended (the relay hung up at once).
        if inner.is_closed() {
            driver.abort();
        }
        Ok(MuxClient {
            handle: Arc::new(Handle { inner }),
        })
    }

    /// Open a channel: one daemon connection on the machine. Waits for the
    /// relay's answer (it connects to the daemon first). Cancelling the
    /// returned future closes the channel.
    pub async fn open(&self) -> Result<(MuxReader, MuxWriter), OpenError> {
        let inner = &self.handle.inner;
        let (tx, rx) = oneshot::channel();
        let chan = {
            let mut state = lock(&inner.state);
            if let Some(reason) = &state.closed {
                return Err(OpenError::SessionClosed(reason.clone()));
            }
            let id = state.next_id;
            if id == u32::MAX {
                return Err(OpenError::Refused(
                    "this session has used every channel id".into(),
                ));
            }
            state.next_id += 1;
            let chan = Arc::new(Chan {
                id,
                state: Mutex::new(ChanState {
                    chunks: VecDeque::new(),
                    offset: 0,
                    recv_window: inner.window,
                    pending_grant: 0,
                    send_credit: inner.window,
                    remote_eof: false,
                    remote_closed: false,
                    local_eof: false,
                    failed: None,
                    reader_alive: true,
                    writer_alive: true,
                    closed: false,
                    read_waker: None,
                    write_waker: None,
                }),
            });
            state.channels.insert(
                id,
                Entry {
                    chan: Arc::clone(&chan),
                    pending: Some(tx),
                },
            );
            inner.out.send(Frame::Open { id });
            chan
        };
        let mut guard = OpenGuard {
            inner,
            chan: &chan,
            armed: true,
        };
        let answer = rx.await;
        guard.armed = false;
        drop(guard);
        match answer {
            Ok(Ok(())) => Ok((
                MuxReader {
                    inner: Arc::clone(inner),
                    chan: Arc::clone(&chan),
                },
                MuxWriter {
                    inner: Arc::clone(inner),
                    chan,
                },
            )),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(OpenError::SessionClosed(
                lock(&inner.state)
                    .closed
                    .clone()
                    .unwrap_or(CloseReason::Closed),
            )),
        }
    }

    /// True once the session has ended.
    pub fn is_closed(&self) -> bool {
        self.handle.inner.is_closed()
    }

    /// Resolve once the session has ended, with why.
    pub async fn closed(&self) -> CloseReason {
        let mut rx = self.handle.inner.closed_tx.subscribe();
        match rx.wait_for(Option::is_some).await {
            Ok(reason) => reason.clone().unwrap_or(CloseReason::Closed),
            Err(_) => CloseReason::Closed,
        }
    }

    /// End the session now: fail every channel and drop the relay stream
    /// (which closes the relay's stdin, so it exits).
    pub fn close(&self) {
        self.handle.inner.end(CloseReason::Closed);
    }
}

impl fmt::Debug for MuxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MuxClient")
            .field("closed", &lock(&self.handle.inner.state).closed)
            .finish()
    }
}

/// Closes a channel whose `open` was cancelled before it finished.
struct OpenGuard<'a> {
    inner: &'a Arc<Inner>,
    chan: &'a Arc<Chan>,
    armed: bool,
}

impl Drop for OpenGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        lock(&self.chan.state).closed = true;
        let removed = lock(&self.inner.state)
            .channels
            .remove(&self.chan.id)
            .is_some();
        if removed {
            // Any open_ok still in flight then arrives for a closed id and is ignored.
            self.inner.out.send(Frame::Close { id: self.chan.id });
        }
    }
}

impl Inner {
    fn is_closed(&self) -> bool {
        lock(&self.state).closed.is_some()
    }

    /// End the session once: fail every channel and pending open, publish
    /// the reason and stop the driver (dropping the relay stream).
    fn end(&self, reason: CloseReason) {
        let entries = {
            let mut state = lock(&self.state);
            if state.closed.is_some() {
                return;
            }
            state.closed = Some(reason.clone());
            std::mem::take(&mut state.channels)
        };
        for entry in entries.into_values() {
            if let Some(pending) = entry.pending {
                let _ = pending.send(Err(OpenError::SessionClosed(reason.clone())));
            }
            let mut chan = lock(&entry.chan.state);
            chan.failed = Some(reason.clone());
            chan.closed = true;
            chan.wake_all();
        }
        self.closed_tx.send_replace(Some(reason));
        if let Some(driver) = lock(&self.driver).take() {
            driver.abort();
        }
    }

    /// The open channel `id`, `None` for one that already closed (a frame
    /// that was in flight), or a protocol error for an id never opened or
    /// still waiting for `open_ok`.
    fn open_channel(&self, id: u32) -> Result<Option<Arc<Chan>>, String> {
        let state = lock(&self.state);
        match state.channels.get(&id) {
            Some(entry) if entry.pending.is_some() => {
                Err(format!("frame for channel {id} before its open_ok"))
            }
            Some(entry) => Ok(Some(Arc::clone(&entry.chan))),
            None => Self::unknown(&state, id).map(|()| None),
        }
    }

    fn unknown(state: &State, id: u32) -> Result<(), String> {
        if id != 0 && id < state.next_id {
            Ok(())
        } else {
            Err(format!("frame for channel {id}, which was never opened"))
        }
    }

    /// Apply one relay frame.
    fn dispatch(&self, frame: Frame) -> Result<(), String> {
        match frame {
            Frame::Ping { data } => self.out.send(Frame::Pong { data }),
            Frame::Pong { data } => {
                let seq = u64::from_be_bytes(data);
                let mut pings = lock(&self.pings);
                if let Some(at) = pings.iter().position(|(s, _)| *s == seq) {
                    pings.drain(..=at);
                }
            }
            Frame::Open { .. } => return Err("the relay sent open".into()),
            Frame::OpenOk { id } => {
                let mut state = lock(&self.state);
                match state.channels.get_mut(&id) {
                    Some(entry) => match entry.pending.take() {
                        Some(pending) => {
                            let _ = pending.send(Ok(()));
                        }
                        None => return Err(format!("second open_ok for channel {id}")),
                    },
                    None => Self::unknown(&state, id)?,
                }
            }
            Frame::OpenFail {
                id,
                reason,
                message,
            } => {
                let mut state = lock(&self.state);
                let Some(entry) = state.channels.get_mut(&id) else {
                    return Self::unknown(&state, id);
                };
                let Some(pending) = entry.pending.take() else {
                    return Err(format!("open_fail for open channel {id}"));
                };
                state.channels.remove(&id);
                let error = match reason {
                    frame::REASON_NO_DAEMON => OpenError::NoDaemon(message),
                    frame::REASON_TOO_MANY_CHANNELS => OpenError::TooManyChannels(message),
                    _ => OpenError::Refused(message),
                };
                let _ = pending.send(Err(error));
            }
            Frame::Data { id, bytes } => {
                let Some(chan) = self.open_channel(id)? else {
                    return Ok(());
                };
                let mut cs = lock(&chan.state);
                if cs.remote_eof {
                    return Err(format!("data on channel {id} after its eof"));
                }
                let len = bytes.len() as u64;
                if len > cs.recv_window {
                    return Err(format!(
                        "channel {id} sent {len} bytes with only {} of window left",
                        cs.recv_window
                    ));
                }
                if cs.closed {
                    return Ok(());
                }
                if cs.reader_alive {
                    cs.recv_window -= len;
                    cs.chunks.push_back(bytes);
                    if let Some(w) = cs.read_waker.take() {
                        w.wake();
                    }
                } else {
                    // Nobody will read it: discard, and keep the sender moving.
                    self.out.send(Frame::Window {
                        id,
                        credit: len as u32,
                    });
                }
            }
            Frame::Eof { id } => {
                let Some(chan) = self.open_channel(id)? else {
                    return Ok(());
                };
                let mut cs = lock(&chan.state);
                if cs.remote_eof {
                    return Err(format!("second eof on channel {id}"));
                }
                cs.remote_eof = true;
                if let Some(w) = cs.read_waker.take() {
                    w.wake();
                }
            }
            Frame::Close { id } => {
                let Some(chan) = self.open_channel(id)? else {
                    return Ok(());
                };
                lock(&self.state).channels.remove(&id);
                let mut cs = lock(&chan.state);
                cs.remote_closed = true;
                cs.wake_all();
                if !cs.closed {
                    cs.closed = true;
                    self.out.send(Frame::Close { id });
                }
            }
            Frame::Window { id, credit } => {
                let Some(chan) = self.open_channel(id)? else {
                    return Ok(());
                };
                let mut cs = lock(&chan.state);
                cs.send_credit = cs.send_credit.saturating_add(u64::from(credit));
                if let Some(w) = cs.write_waker.take() {
                    w.wake();
                }
            }
        }
        Ok(())
    }

    /// A half was dropped: once both are, the channel leaves the session.
    fn release(&self, chan: &Chan, mut cs: std::sync::MutexGuard<'_, ChanState>) {
        if cs.reader_alive || cs.writer_alive || cs.closed {
            return;
        }
        cs.closed = true;
        drop(cs);
        lock(&self.state).channels.remove(&chan.id);
        self.out.send(Frame::Close { id: chan.id });
    }
}

/// The session task: read frames, write frames, ping. Whichever stops first
/// ends the session.
async fn drive<R, W>(
    inner: Arc<Inner>,
    mut read: BufReader<R>,
    write: W,
    rx: super::OutboxRx,
    config: ClientConfig,
) where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let reading = async {
        loop {
            match frame::read_frame(&mut read).await {
                Ok(Some(frame)) => {
                    inner.frames_read.fetch_add(1, Ordering::Relaxed);
                    if let Err(m) = inner.dispatch(frame) {
                        return CloseReason::Protocol(m);
                    }
                }
                Ok(None) => return CloseReason::Eof,
                Err(FrameError::Protocol(m)) => return CloseReason::Protocol(m),
                Err(FrameError::Io(e)) => return CloseReason::Io(e.to_string()),
            }
        }
    };
    let writing = async {
        match super::write_loop(rx, write).await {
            Ok(()) => CloseReason::Closed,
            Err(e) => CloseReason::Io(e.to_string()),
        }
    };
    let reason = tokio::select! {
        r = reading => r,
        r = writing => r,
        r = ping_loop(&inner, &config) => r,
    };
    inner.end(reason);
}

/// How long an expired ping deadline waits for a reader that has not had its
/// turn (see [`ping_loop`]).
pub(super) const PONG_GRACE: Duration = Duration::from_millis(250);
/// Grace periods an expired deadline gives a reader that keeps taking frames
/// without reaching the pong.
const PONG_GRACE_ROUNDS: u32 = 4;

/// Ping every `ping_interval`; end the session once `missed_pings_allowed`
/// pings in a row have each gone `ping_timeout` without a pong.
async fn ping_loop(inner: &Inner, config: &ClientConfig) -> CloseReason {
    let allowed = config.missed_pings_allowed.max(1) as usize;
    let mut seq = 0u64;
    let mut next_ping = Instant::now() + config.ping_interval;
    loop {
        // Every outstanding ping was sent after the last pong, so the
        // session is dead once the `allowed`-th oldest has expired.
        let deadline = |pings: &VecDeque<(u64, Instant)>| {
            pings
                .get(allowed - 1)
                .map(|(_, sent)| *sent + config.ping_timeout)
        };
        let dead_at = deadline(&lock(&inner.pings));
        let wake = dead_at.map_or(next_ping, |d| d.min(next_ping));
        tokio::time::sleep_until(wake).await;
        let expired = || deadline(&lock(&inner.pings)).is_some_and(|d| d <= Instant::now());
        if expired() {
            // After a stall the deadline and the pongs that beat it can wake the driver
            // together, and `select!` may poll this branch first; on Windows the relay's
            // stdout can also be mid-read on a blocking thread with the pong already in the
            // pipe. So the deadline only ends the session once the reader has had its turn:
            // yield (the reader is polled in this same round), then give it grace periods
            // while it keeps taking frames, and time out when one passes with none. Unlike
            // a `biased;` select this keeps the branches' polling fair.
            tokio::task::yield_now().await;
            let mut graces = 0;
            while expired() {
                if graces == PONG_GRACE_ROUNDS {
                    return CloseReason::PingTimeout;
                }
                graces += 1;
                let before = inner.frames_read.load(Ordering::Relaxed);
                tokio::time::sleep(PONG_GRACE).await;
                if expired() && inner.frames_read.load(Ordering::Relaxed) == before {
                    return CloseReason::PingTimeout;
                }
            }
        }
        let now = Instant::now();
        let mut pings = lock(&inner.pings);
        if next_ping <= now {
            pings.push_back((seq, now));
            inner.out.send(Frame::Ping {
                data: seq.to_be_bytes(),
            });
            seq += 1;
            // After a stall (a suspended process) the schedule restarts from now, rather than
            // catching up with one ping per missed interval.
            next_ping = (next_ping + config.ping_interval).max(now + config.ping_interval);
        }
    }
}

/// The read half of a channel. EOF once the relay sends `eof` (the daemon
/// closed); an io error once the channel is reset or the session ends.
pub struct MuxReader {
    inner: Arc<Inner>,
    chan: Arc<Chan>,
}

/// The write half of a channel. `poll_shutdown` sends `eof` (half-close);
/// writes wait for window credit, so a stalled daemon stalls only this
/// channel.
pub struct MuxWriter {
    inner: Arc<Inner>,
    chan: Arc<Chan>,
}

impl MuxReader {
    /// The channel id (nonzero, unique within the session).
    pub fn id(&self) -> u32 {
        self.chan.id
    }
}

impl MuxWriter {
    /// The channel id (nonzero, unique within the session).
    pub fn id(&self) -> u32 {
        self.chan.id
    }
}

fn session_error(reason: &CloseReason) -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        format!("mux session ended: {reason}"),
    )
}

impl AsyncRead for MuxReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &*self;
        let mut cs = lock(&this.chan.state);
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if !cs.chunks.is_empty() {
            let mut copied = 0usize;
            while buf.remaining() > 0 {
                let offset = cs.offset;
                let Some(front) = cs.chunks.front() else {
                    break;
                };
                let n = (front.len() - offset).min(buf.remaining());
                buf.put_slice(&front[offset..offset + n]);
                copied += n;
                if offset + n == front.len() {
                    cs.chunks.pop_front();
                    cs.offset = 0;
                } else {
                    cs.offset += n;
                }
            }
            cs.pending_grant += copied as u64;
            if cs.pending_grant >= this.inner.grant_threshold && !cs.closed {
                let credit = cs.pending_grant;
                cs.pending_grant = 0;
                cs.recv_window += credit;
                this.inner.out.send(Frame::Window {
                    id: this.chan.id,
                    credit: credit as u32,
                });
            }
            return Poll::Ready(Ok(()));
        }
        if cs.remote_eof {
            return Poll::Ready(Ok(()));
        }
        if let Some(reason) = &cs.failed {
            return Poll::Ready(Err(session_error(reason)));
        }
        if cs.remote_closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "the relay closed the channel",
            )));
        }
        cs.read_waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl AsyncWrite for MuxWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &*self;
        let mut cs = lock(&this.chan.state);
        if let Some(reason) = &cs.failed {
            return Poll::Ready(Err(session_error(reason)));
        }
        if cs.remote_closed || cs.closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the channel is closed",
            )));
        }
        if cs.local_eof {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "write after shutdown",
            )));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if cs.send_credit == 0 {
            cs.write_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let n = buf
            .len()
            .min(frame::MAX_PAYLOAD)
            .min(usize::try_from(cs.send_credit).unwrap_or(usize::MAX));
        cs.send_credit -= n as u64;
        this.inner.out.send(Frame::Data {
            id: this.chan.id,
            bytes: buf[..n].to_vec(),
        });
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let cs = lock(&self.chan.state);
        match &cs.failed {
            Some(reason) => Poll::Ready(Err(session_error(reason))),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &*self;
        let mut cs = lock(&this.chan.state);
        if let Some(reason) = &cs.failed {
            return Poll::Ready(Err(session_error(reason)));
        }
        if !cs.local_eof && !cs.closed {
            cs.local_eof = true;
            this.inner.out.send(Frame::Eof { id: this.chan.id });
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for MuxReader {
    fn drop(&mut self) {
        let mut cs = lock(&self.chan.state);
        cs.reader_alive = false;
        // Unread bytes are discarded; credit them so a writer-only user does
        // not stall the daemon.
        let unread: u64 = cs.chunks.iter().map(|c| c.len() as u64).sum::<u64>() - cs.offset as u64;
        cs.chunks.clear();
        cs.offset = 0;
        let credit = unread + cs.pending_grant;
        cs.pending_grant = 0;
        if credit > 0 && !cs.closed && cs.writer_alive {
            cs.recv_window += credit;
            self.inner.out.send(Frame::Window {
                id: self.chan.id,
                credit: credit as u32,
            });
        }
        self.inner.release(&self.chan, cs);
    }
}

impl Drop for MuxWriter {
    fn drop(&mut self) {
        let mut cs = lock(&self.chan.state);
        cs.writer_alive = false;
        self.inner.release(&self.chan, cs);
    }
}
