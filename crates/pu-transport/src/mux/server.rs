//! The server side of a multiplexed session: each channel the client opens
//! is handed to `accept`, which serves it as one daemon connection.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::sync::Notify;
use tokio::time::{Instant, Sleep};

use super::core::{Core, Role};
use super::frame::{self, Frame, FrameError};
use super::{CHANNEL_COST, CloseReason, HELLO, MuxStream, VERSION, WindowConfig};
use crate::budget::{MAX_CHANNELS, Member};

/// How a session is served.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// End when nothing at all is received for this long (60 s), so a
    /// session left by a vanished client doesn't keep its channels.
    pub idle_timeout: Duration,
    /// Channels open or waiting to open at once; past it an `open` gets
    /// `open_fail` reason 2.
    pub max_channels: usize,
    pub windows: WindowConfig,
    /// Who the session is with: what it holds is charged there. An `open`
    /// without room in the budget waits for some.
    pub member: Member,
}

impl ServerConfig {
    pub fn new(member: Member) -> Self {
        Self {
            idle_timeout: Duration::from_secs(60),
            max_channels: MAX_CHANNELS,
            windows: WindowConfig::default(),
            member,
        }
    }
}

/// Why `accept` refused a channel, for the `open_fail` to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRefusal {
    pub reason: u8,
    pub message: String,
}

/// Why [`serve`] ended other than by input EOF.
#[derive(Debug)]
pub enum ServeError {
    /// The client's hello was not `PUMUX 2`.
    Version(String),
    /// The client broke the frame protocol; the session was ended.
    Protocol(String),
    /// Nothing was received for [`ServerConfig::idle_timeout`].
    IdleTimeout,
    /// Reading input or writing output failed.
    Io(io::Error),
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServeError::Version(m) => write!(f, "unsupported mux handshake: {m}"),
            ServeError::Protocol(m) => write!(f, "mux protocol error: {m}"),
            ServeError::IdleTimeout => write!(f, "nothing received from the client; exiting"),
            ServeError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ServeError {}

/// Serve one mux session: write the hello, check the client's, then carry
/// frames until `input` ends (`Ok`), the client breaks the protocol, or
/// nothing arrives for `idle_timeout`.
///
/// `accept` takes each channel as the client opens it, and must not block:
/// it hands the channel to a task of its own, or refuses it. When this ends
/// (dropped included), every channel's reads and writes fail.
pub async fn serve<R, W, A>(
    input: R,
    output: W,
    accept: A,
    config: ServerConfig,
) -> Result<(), ServeError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    A: FnMut(MuxStream) -> Result<(), OpenRefusal>,
{
    serve_until(
        input,
        output,
        accept,
        config,
        std::future::pending(),
        Duration::ZERO,
    )
    .await
}

/// [`serve`], ended from this side when `shutdown` resolves: from then on
/// every `open` is refused, the open channels have up to `grace` to end on
/// their own (while the client's credit still arrives), any left fail, and
/// what is queued is written and flushed to `output` (within `grace` more)
/// before this returns `Ok`.
pub async fn serve_until<R, W, A, D>(
    input: R,
    output: W,
    accept: A,
    config: ServerConfig,
    shutdown: D,
    grace: Duration,
) -> Result<(), ServeError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    A: FnMut(MuxStream) -> Result<(), OpenRefusal>,
    D: Future<Output = ()>,
{
    let mut output = output;
    output.write_all(HELLO).await.map_err(ServeError::Io)?;
    output.flush().await.map_err(ServeError::Io)?;

    let mut input = BufReader::new(IdleReader::new(input, config.idle_timeout));
    let line = match super::read_hello_line(&mut input).await {
        Ok(Some(line)) => line,
        Ok(None) => return Ok(()),
        Err(e) => return Err(read_error(e)),
    };
    match super::parse_hello(&line) {
        Some(VERSION) => {}
        Some(n) => {
            return Err(ServeError::Version(format!(
                "client offered version {n}, this side speaks {VERSION}"
            )));
        }
        None => {
            return Err(ServeError::Version(format!(
                "expected `PUMUX {VERSION}`, got {line:?}"
            )));
        }
    }

    let core = Core::new(Role::Server, config.member.clone(), config.windows);
    let _end = EndOnDrop(Arc::clone(&core));
    let opens = Opens::default();
    let reading = read_frames(&core, &mut input, &opens, &config);
    let opening = open_channels(&core, &opens, accept);
    let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
    let writing = super::write_loop(&core, output, async {
        let _ = finish_rx.await;
    });
    let sweeping = super::sweep_loop(&core);
    tokio::pin!(reading, opening, writing, sweeping, shutdown);
    tokio::select! {
        r = &mut reading => return r,
        r = &mut writing => return r.map_err(ServeError::Io),
        () = &mut opening => {}
        () = &mut sweeping => {}
        () = &mut shutdown => {}
    }
    // Closing from this side: no new channel; the open ones end on their own
    // while the client's frames (its credit) are still read.
    opens.close(&core);
    tokio::select! {
        _ = &mut reading => {}
        r = &mut writing => return r.map_err(ServeError::Io),
        () = core.drained() => {}
        () = tokio::time::sleep(grace) => {}
    }
    core.end(CloseReason::Closed);
    // Whatever is queued now (each channel's last bytes and close) goes out
    // and is flushed before this returns.
    let _ = finish_tx.send(());
    match tokio::time::timeout(grace, &mut writing).await {
        Ok(r) => r.map_err(ServeError::Io),
        Err(_) => Ok(()),
    }
}

/// Fails every channel when dropped, however the session ended.
struct EndOnDrop(Arc<Core>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.end(CloseReason::Closed);
    }
}

fn read_error(e: io::Error) -> ServeError {
    if e.get_ref().is_some_and(|inner| inner.is::<IdleElapsed>()) {
        ServeError::IdleTimeout
    } else {
        ServeError::Io(e)
    }
}

/// The channels asked for and not yet open, in order: a few bytes each.
#[derive(Default)]
struct Opens {
    waiting: Mutex<VecDeque<(u32, u32)>>,
    closing: std::sync::atomic::AtomicBool,
    more: Notify,
}

impl Opens {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<(u32, u32)>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Refuse the ones waiting, and any that comes.
    fn close(&self, core: &Core) {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for (id, _) in std::mem::take(&mut *self.lock()) {
            refuse_closing(core, id);
        }
    }
}

fn refuse_closing(core: &Core, id: u32) {
    core.refused(id, frame::REASON_OTHER, "the session is closing".into());
}

/// Apply the client's frames until its stream ends or breaks the protocol.
async fn read_frames<R: AsyncRead + Unpin>(
    core: &Arc<Core>,
    input: &mut R,
    opens: &Opens,
    config: &ServerConfig,
) -> Result<(), ServeError> {
    loop {
        // A client that makes this side answer and never reads is read no
        // more, and let go like a silent one.
        tokio::time::timeout(config.idle_timeout, core.control_room())
            .await
            .map_err(|_| ServeError::IdleTimeout)?;
        let frame = match frame::read_frame(input).await {
            Ok(Some(frame)) => frame,
            Ok(None) => return Ok(()),
            Err(FrameError::Protocol(m)) => return Err(ServeError::Protocol(m)),
            Err(FrameError::Io(e)) => return Err(read_error(e)),
        };
        match frame {
            Frame::Open { id, credit } => {
                {
                    let mut state = core.state();
                    if id <= state.last_id {
                        return Err(ServeError::Protocol(format!(
                            "open for channel {id}, not above every earlier id ({})",
                            state.last_id
                        )));
                    }
                    state.last_id = id;
                }
                if opens.closing.load(std::sync::atomic::Ordering::SeqCst) {
                    refuse_closing(core, id);
                    continue;
                }
                let mut waiting = opens.lock();
                if waiting.len() + core.channels() >= config.max_channels {
                    drop(waiting);
                    refuse_too_many(core, id, config.max_channels);
                    continue;
                }
                waiting.push_back((id, credit));
                drop(waiting);
                opens.more.notify_one();
            }
            Frame::Pong { .. } => {}
            Frame::OpenOk { .. } | Frame::OpenFail { .. } => {
                return Err(ServeError::Protocol(format!(
                    "client sent frame type {}, which only the server sends",
                    frame.kind()
                )));
            }
            frame => {
                let id = frame.channel();
                let mut waiting = opens.lock();
                if let Some(at) = waiting.iter().position(|(waiting, _)| *waiting == id) {
                    if !matches!(frame, Frame::Close { .. }) {
                        return Err(ServeError::Protocol(format!(
                            "frame for channel {id} before its open_ok"
                        )));
                    }
                    waiting.remove(at);
                    drop(waiting);
                    core.send(frame);
                    continue;
                }
                drop(waiting);
                core.apply(frame).map_err(ServeError::Protocol)?;
            }
        }
    }
}

fn refuse_too_many(core: &Core, id: u32, limit: usize) {
    core.refused(
        id,
        frame::REASON_TOO_MANY_CHANNELS,
        format!("{limit} channels are open already"),
    );
}

/// Open the waiting channels in order, each once its memory is charged.
async fn open_channels<A>(core: &Arc<Core>, opens: &Opens, mut accept: A)
where
    A: FnMut(MuxStream) -> Result<(), OpenRefusal>,
{
    loop {
        if opens.lock().is_empty() {
            opens.more.notified().await;
            continue;
        }
        let charge = core
            .member
            .charge(CHANNEL_COST + core.windows.floor, true)
            .await;
        // The client may have given it up meanwhile.
        let Some((id, credit)) = opens.lock().pop_front() else {
            continue;
        };
        let Some(place) = core.member.channel() else {
            refuse_too_many(core, id, MAX_CHANNELS);
            continue;
        };
        match accept(core.accept(id, credit, charge, place)) {
            Ok(()) => core.opened(id),
            Err(refusal) => core.refused(id, refusal.reason, refusal.message),
        }
    }
}

/// Marks the io error an [`IdleReader`] returns when its timer fires.
#[derive(Debug)]
struct IdleElapsed;

impl fmt::Display for IdleElapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("nothing received before the idle timeout")
    }
}

impl std::error::Error for IdleElapsed {}

/// Fails a pending read once nothing has been received for `timeout`.
struct IdleReader<R> {
    inner: R,
    timeout: Duration,
    sleep: Pin<Box<Sleep>>,
}

impl<R> IdleReader<R> {
    fn new(inner: R, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            sleep: Box::pin(tokio::time::sleep(timeout)),
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for IdleReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    let deadline = Instant::now() + this.timeout;
                    this.sleep.as_mut().reset(deadline);
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => match this.sleep.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    Poll::Ready(Err(io::Error::new(io::ErrorKind::TimedOut, IdleElapsed)))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }
}
