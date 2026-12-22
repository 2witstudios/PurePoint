//! The client side of a multiplexed session: one session per machine, any
//! number of channels, each an `AsyncRead` + `AsyncWrite` pair that stands in
//! for one daemon connection.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::core::{Core, Role};
use super::frame::{self, Frame, FrameError};
use super::{CHANNEL_COST, HELLO, MuxReader, MuxWriter, VERSION, WindowConfig};
use crate::budget::Member;

/// Client settings.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// How often to ping the server (5 s).
    pub ping_interval: Duration,
    /// How long each ping may go unanswered before it counts as missed (10 s).
    pub ping_timeout: Duration,
    /// Consecutive missed pings that end the session (2). 0 is treated as 1.
    pub missed_pings_allowed: u32,
    pub windows: WindowConfig,
    /// Who the session is with: what it holds is charged there.
    pub member: Member,
}

impl ClientConfig {
    pub fn new(member: Member) -> Self {
        Self {
            ping_interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(10),
            missed_pings_allowed: 2,
            windows: WindowConfig::default(),
            member,
        }
    }
}

/// What a session on its own may hold (64 MiB).
const STANDALONE: usize = 64 * 1024 * 1024;

impl Default for ClientConfig {
    /// A session with an account of its own.
    fn default() -> Self {
        Self::new(Member::standalone(STANDALONE))
    }
}

/// Why [`MuxClient::handshake`] failed.
#[derive(Debug)]
pub enum HandshakeError {
    /// The far side does not speak this mux version: it ended before the
    /// hello, or its first line is not `PUMUX 2`.
    Unsupported(String),
    /// Reading the hello or writing ours failed.
    Io(io::Error),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandshakeError::Unsupported(m) => write!(f, "unsupported session: {m}"),
            HandshakeError::Io(e) => write!(f, "mux handshake failed: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Why a session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// The other side ended the stream.
    Eof,
    /// The other side stopped answering pings.
    PingTimeout,
    /// The other side broke the frame protocol.
    Protocol(String),
    /// Reading or writing the stream failed.
    Io(String),
    /// [`MuxClient::close`] was called, or every handle was dropped.
    Closed,
}

impl fmt::Display for CloseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloseReason::Eof => f.write_str("the other side closed the connection"),
            CloseReason::PingTimeout => f.write_str("the other side stopped answering pings"),
            CloseReason::Protocol(m) => write!(f, "mux protocol error: {m}"),
            CloseReason::Io(m) => write!(f, "session i/o failed: {m}"),
            CloseReason::Closed => f.write_str("the mux session was closed"),
        }
    }
}

/// Why [`MuxClient::open`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// No daemon answered on the machine (`open_fail` reason 1): report "daemon stopped".
    NoDaemon(String),
    /// The session holds its maximum of channels (`open_fail` reason 2).
    TooManyChannels(String),
    /// The other side refused for another reason (`open_fail` reason 3 or unknown).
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

/// One multiplexed session.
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
    core: Arc<Core>,
    /// Pings sent since the last pong, oldest first: (sequence, sent at).
    pings: Mutex<VecDeque<(u64, Instant)>>,
    /// Frames the reader has taken: how [`ping_loop`] tells a reader that is
    /// still delivering from one that has nothing.
    frames_read: AtomicU64,
    driver: Mutex<Option<AbortHandle>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MuxClient {
    /// Run the client side of the handshake over a fresh stream and start
    /// the session. There is no timeout here; wrap the call in one.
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
                "the other side ended before its hello".into(),
            ));
        };
        match super::parse_hello(&line) {
            Some(VERSION) => {}
            Some(n) => {
                return Err(HandshakeError::Unsupported(format!(
                    "the other side speaks mux version {n}, this one speaks {VERSION}"
                )));
            }
            None => {
                return Err(HandshakeError::Unsupported(format!(
                    "the other side's first line is {line:?}, not a mux hello"
                )));
            }
        }
        let mut write = write;
        write.write_all(HELLO).await.map_err(HandshakeError::Io)?;
        write.flush().await.map_err(HandshakeError::Io)?;

        let inner = Arc::new(Inner {
            core: Core::new(Role::Client, config.member.clone(), config.windows),
            pings: Mutex::new(VecDeque::new()),
            frames_read: AtomicU64::new(0),
            driver: Mutex::new(None),
        });
        let driver = tokio::spawn(drive(Arc::clone(&inner), read, write, config));
        *lock(&inner.driver) = Some(driver.abort_handle());
        // The driver may already have ended (the other side hung up at once).
        if inner.core.is_closed() {
            driver.abort();
        }
        Ok(MuxClient {
            handle: Arc::new(Handle { inner }),
        })
    }

    /// Open a channel: one daemon connection on the machine. Waits for its
    /// memory to be charged and for the server's answer. Cancelling the
    /// returned future closes the channel.
    pub async fn open(&self) -> Result<(MuxReader, MuxWriter), OpenError> {
        let core = &self.handle.inner.core;
        let mut closed = core.subscribe();
        let ended = || OpenError::SessionClosed(core.reason().unwrap_or(CloseReason::Closed));
        let Some(place) = core.member.channel() else {
            return Err(OpenError::TooManyChannels(
                "too many channels are open to it from here".into(),
            ));
        };
        let charge = tokio::select! {
            charge = core.member.charge(CHANNEL_COST + core.windows.floor, false) => charge,
            _ = closed.wait_for(Option::is_some) => return Err(ended()),
        };
        // Dropped, the stream closes its channel, open yet or not.
        let (stream, answer) = core.open(charge, Some(place))?;
        match answer.await {
            Ok(Ok(())) => Ok((stream.reader, stream.writer)),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(ended()),
        }
    }

    /// True once the session has ended.
    pub fn is_closed(&self) -> bool {
        self.handle.inner.core.is_closed()
    }

    /// Resolve once the session has ended, with why.
    pub async fn closed(&self) -> CloseReason {
        let mut rx = self.handle.inner.core.subscribe();
        match rx.wait_for(Option::is_some).await {
            Ok(reason) => reason.clone().unwrap_or(CloseReason::Closed),
            Err(_) => CloseReason::Closed,
        }
    }

    /// End the session now: fail every channel and drop the stream.
    pub fn close(&self) {
        self.handle.inner.end(CloseReason::Closed);
    }
}

impl fmt::Debug for MuxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MuxClient")
            .field("closed", &self.handle.inner.core.reason())
            .finish()
    }
}

impl Inner {
    /// End the session once: fail every channel and pending open, publish
    /// the reason and stop the driver (dropping the stream).
    fn end(&self, reason: CloseReason) {
        if self.core.end(reason)
            && let Some(driver) = lock(&self.driver).take()
        {
            driver.abort();
        }
    }

    fn dispatch(&self, frame: Frame) -> Result<(), String> {
        match frame {
            Frame::Pong { data } => {
                let seq = u64::from_be_bytes(data);
                let mut pings = lock(&self.pings);
                if let Some(at) = pings.iter().position(|(s, _)| *s == seq) {
                    pings.drain(..=at);
                }
                Ok(())
            }
            frame => self.core.apply(frame),
        }
    }
}

/// The session task: read frames, write frames, ping. Whichever stops first
/// ends the session.
async fn drive<R, W>(inner: Arc<Inner>, mut read: BufReader<R>, write: W, config: ClientConfig)
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let reading = async {
        loop {
            inner.core.control_room().await;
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
        match super::write_loop(&inner.core, write, std::future::pending()).await {
            Ok(()) => CloseReason::Closed,
            Err(e) => CloseReason::Io(e.to_string()),
        }
    };
    let reason = tokio::select! {
        r = reading => r,
        r = writing => r,
        r = ping_loop(&inner, &config) => r,
        () = super::sweep_loop(&inner.core) => CloseReason::Closed,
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
            // together, and `select!` may poll this branch first; the stream can also be mid-read with the pong already in it. So the deadline only ends the session once the reader has had its turn:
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
            inner.core.send(Frame::Ping {
                data: seq.to_be_bytes(),
            });
            seq += 1;
            // After a stall (a suspended process) the schedule restarts from now, rather than
            // catching up with one ping per missed interval.
            next_ping = (next_ping + config.ping_interval).max(now + config.ping_interval);
        }
    }
}
