//! The relay side of the multiplexed relay: frames on stdin/stdout, one
//! daemon connection per channel.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;
use tokio::time::{Instant, Sleep};

use super::frame::{self, Frame, FrameError};
use super::{DEFAULT_WINDOW, HELLO, MAX_CHANNELS, Outbox, VERSION};

/// Relay settings. [`Default`] is the production contract.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Exit when nothing at all is received for this long (60 s), so a relay
    /// left by a vanished client does not keep holding daemon connections.
    pub idle_timeout: Duration,
    /// Per-channel credit in each direction (256 KiB). Must equal the
    /// client's [`super::ClientConfig::initial_window`].
    pub initial_window: u32,
    /// Most channels open at once (1024); further `open`s get `open_fail`
    /// reason 2.
    pub max_channels: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(60),
            initial_window: DEFAULT_WINDOW,
            max_channels: MAX_CHANNELS,
        }
    }
}

/// A channel `connect` refused on purpose, with the `open_fail` reason to
/// send (for example [`frame::REASON_TOO_MANY_CHANNELS`] for a caller over
/// its in-flight limit). Return it as `io::Error::other(OpenRefusal { .. })`;
/// any other connect error is `open_fail` reason 1 (no daemon).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRefusal {
    pub reason: u8,
    pub message: String,
}

impl fmt::Display for OpenRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpenRefusal {}

/// Why [`serve`] ended other than by input EOF.
#[derive(Debug)]
pub enum ServeError {
    /// The client's hello was not `PUMUX 1`.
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

/// Serve one mux session: write the hello, check the client's, then relay
/// frames until `input` ends (`Ok`), the client breaks the protocol, or
/// nothing arrives for `idle_timeout`.
///
/// `connect` opens one daemon connection per channel (production passes the
/// daemon socket connect; tests inject fakes). Nothing but the hello line
/// and frames is ever written to `output`. Every daemon connection is
/// dropped before this returns.
pub async fn serve<R, W, C, Fut, S>(
    input: R,
    output: W,
    mut connect: C,
    config: ServerConfig,
) -> Result<(), ServeError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    C: FnMut() -> Fut,
    Fut: Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Send + 'static,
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
                "client offered version {n}, this relay speaks {VERSION}"
            )));
        }
        None => {
            return Err(ServeError::Version(format!(
                "expected `PUMUX {VERSION}`, got {line:?}"
            )));
        }
    }

    let (out, rx) = Outbox::new();
    let session = Arc::new(Session {
        channels: Mutex::new(HashMap::new()),
        out,
        window: u64::from(config.initial_window),
    });
    let mut max_id = 0u32;
    let reading = async {
        loop {
            let frame = match frame::read_frame(&mut input).await {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(()),
                Err(FrameError::Protocol(m)) => return Err(ServeError::Protocol(m)),
                Err(FrameError::Io(e)) => return Err(read_error(e)),
            };
            session.handle(frame, &mut max_id, &mut connect, &config)?;
        }
    };
    let result = tokio::select! {
        r = reading => r,
        r = super::write_loop(rx, output) => r.map_err(ServeError::Io),
    };
    let channels = std::mem::take(&mut *session.channels.lock().unwrap());
    for channel in channels.into_values() {
        channel.task.abort();
    }
    result
}

fn read_error(e: io::Error) -> ServeError {
    if e.get_ref().is_some_and(|inner| inner.is::<IdleElapsed>()) {
        ServeError::IdleTimeout
    } else {
        ServeError::Io(e)
    }
}

struct Session {
    channels: Mutex<HashMap<u32, Channel>>,
    out: Outbox,
    window: u64,
}

/// A channel as the frame reader sees it. Its task owns the daemon
/// connection; removing the entry is what ends a channel, and whoever
/// removes it decides which frames (if any) to send.
struct Channel {
    to_daemon: mpsc::UnboundedSender<Inbound>,
    /// Bytes the client may still send before it needs more credit.
    recv_window: u64,
    client_eof: bool,
    /// Credit for sending daemon output to the client.
    credit: Arc<Credit>,
    task: AbortHandle,
}

enum Inbound {
    Data(Vec<u8>),
    Eof,
}

fn protocol(message: String) -> Result<(), ServeError> {
    Err(ServeError::Protocol(message))
}

impl Session {
    /// Apply one client frame. Never waits: daemon writes happen in the
    /// channel's task, bounded by the channel's window.
    fn handle<C, Fut, S>(
        self: &Arc<Self>,
        frame: Frame,
        max_id: &mut u32,
        connect: &mut C,
        config: &ServerConfig,
    ) -> Result<(), ServeError>
    where
        C: FnMut() -> Fut,
        Fut: Future<Output = io::Result<S>> + Send + 'static,
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        // A frame for a closed channel was in flight when it closed: ignore
        // it. One for an id never opened is a protocol error.
        let seen = *max_id;
        let unknown = move |id: u32| -> Result<(), ServeError> {
            if id <= seen {
                Ok(())
            } else {
                protocol(format!("frame for channel {id}, which was never opened"))
            }
        };
        let mut channels = self.channels.lock().unwrap();
        match frame {
            Frame::Open { id } => {
                if id <= *max_id {
                    return protocol(format!(
                        "open for channel {id}, not above every earlier id ({max_id})"
                    ));
                }
                *max_id = id;
                if channels.len() >= config.max_channels {
                    self.out.send(Frame::OpenFail {
                        id,
                        reason: frame::REASON_TOO_MANY_CHANNELS,
                        message: format!(
                            "the session already holds {} channels",
                            config.max_channels
                        ),
                    });
                    return Ok(());
                }
                let (tx, rx) = mpsc::unbounded_channel();
                let credit = Arc::new(Credit::new(self.window));
                // The lock is held across the spawn so the task cannot look
                // for its entry before it exists.
                let task = tokio::spawn(channel_task(
                    Arc::clone(self),
                    id,
                    connect(),
                    rx,
                    Arc::clone(&credit),
                ));
                channels.insert(
                    id,
                    Channel {
                        to_daemon: tx,
                        recv_window: self.window,
                        client_eof: false,
                        credit,
                        task: task.abort_handle(),
                    },
                );
                Ok(())
            }
            Frame::Data { id, bytes } => {
                let Some(channel) = channels.get_mut(&id) else {
                    return unknown(id);
                };
                if channel.client_eof {
                    return protocol(format!("data on channel {id} after its eof"));
                }
                let len = bytes.len() as u64;
                if len > channel.recv_window {
                    return protocol(format!(
                        "channel {id} sent {len} bytes with only {} of window left",
                        channel.recv_window
                    ));
                }
                channel.recv_window -= len;
                let _ = channel.to_daemon.send(Inbound::Data(bytes));
                Ok(())
            }
            Frame::Eof { id } => {
                let Some(channel) = channels.get_mut(&id) else {
                    return unknown(id);
                };
                if channel.client_eof {
                    return protocol(format!("second eof on channel {id}"));
                }
                channel.client_eof = true;
                let _ = channel.to_daemon.send(Inbound::Eof);
                Ok(())
            }
            Frame::Close { id } => {
                let Some(channel) = channels.remove(&id) else {
                    // Our own close crossed the client's, or this replies to it.
                    return unknown(id);
                };
                channel.task.abort();
                self.out.send(Frame::Close { id });
                Ok(())
            }
            Frame::Window { id, credit } => {
                let Some(channel) = channels.get_mut(&id) else {
                    return unknown(id);
                };
                channel.credit.add(u64::from(credit));
                Ok(())
            }
            Frame::Ping { data } => {
                self.out.send(Frame::Pong { data });
                Ok(())
            }
            Frame::Pong { .. } => Ok(()),
            Frame::OpenOk { .. } | Frame::OpenFail { .. } => protocol(format!(
                "client sent {}, which only the relay sends",
                if matches!(frame, Frame::OpenOk { .. }) {
                    "open_ok"
                } else {
                    "open_fail"
                }
            )),
        }
    }

    /// Remove a channel; true when this call removed it.
    fn finish(&self, id: u32) -> bool {
        self.channels.lock().unwrap().remove(&id).is_some()
    }

    /// `n` bytes reached the daemon: give the client that much credit back.
    fn grant(&self, id: u32, n: usize) {
        let mut channels = self.channels.lock().unwrap();
        if let Some(channel) = channels.get_mut(&id) {
            channel.recv_window += n as u64;
            self.out.send(Frame::Window {
                id,
                credit: n as u32,
            });
        }
    }
}

/// One channel: connect, then copy both ways within the windows. Ends with
/// `eof` + `close` when the daemon closes, `close` on a daemon error, or by
/// abort when the client closes the channel or the session ends.
async fn channel_task<Fut, S>(
    session: Arc<Session>,
    id: u32,
    connect: Fut,
    mut from_client: mpsc::UnboundedReceiver<Inbound>,
    credit: Arc<Credit>,
) where
    Fut: Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let stream = match connect.await {
        Ok(stream) => stream,
        Err(e) => {
            if session.finish(id) {
                let refusal = e.get_ref().and_then(|e| e.downcast_ref::<OpenRefusal>());
                session.out.send(match refusal {
                    Some(refusal) => Frame::OpenFail {
                        id,
                        reason: refusal.reason,
                        message: refusal.message.clone(),
                    },
                    None => Frame::OpenFail {
                        id,
                        reason: frame::REASON_NO_DAEMON,
                        message: format!("cannot connect to the daemon ({e})"),
                    },
                });
            }
            return;
        }
    };
    session.out.send(Frame::OpenOk { id });
    let (mut from_daemon, mut to_daemon) = tokio::io::split(stream);

    let upload = async {
        while let Some(item) = from_client.recv().await {
            match item {
                Inbound::Data(bytes) => {
                    if to_daemon.write_all(&bytes).await.is_err() {
                        return;
                    }
                    session.grant(id, bytes.len());
                }
                // A named pipe has no half-close; the daemon then just sees
                // no more bytes, as with the plain relay.
                Inbound::Eof => {
                    let _ = to_daemon.shutdown().await;
                }
            }
        }
        // The entry is gone, so this task is being aborted.
        std::future::pending::<()>().await;
    };
    let download = async {
        let mut buf = vec![0u8; frame::MAX_PAYLOAD];
        loop {
            let available = credit.available().await;
            let want = available.min(frame::MAX_PAYLOAD as u64) as usize;
            match from_daemon.read(&mut buf[..want]).await {
                Ok(0) => return true,
                Ok(n) => {
                    credit.consume(n as u64);
                    session.out.send(Frame::Data {
                        id,
                        bytes: buf[..n].to_vec(),
                    });
                }
                Err(_) => return false,
            }
        }
    };
    tokio::pin!(download);
    let daemon_eof = tokio::select! {
        eof = &mut download => eof,
        // The daemon stopped reading (it refused the request, say), but what
        // it already wrote, and anything it still writes, goes out before
        // the channel closes. A client closing the channel ends this task.
        () = upload => download.await,
    };
    if session.finish(id) {
        if daemon_eof {
            session.out.send(Frame::Eof { id });
        }
        session.out.send(Frame::Close { id });
    }
}

/// Send credit for one channel, consumed by a single task.
struct Credit {
    available: Mutex<u64>,
    notify: Notify,
}

impl Credit {
    fn new(initial: u64) -> Self {
        Self {
            available: Mutex::new(initial),
            notify: Notify::new(),
        }
    }

    fn add(&self, n: u64) {
        let mut available = self.available.lock().unwrap();
        *available = available.saturating_add(n);
        // A stored permit covers the case where the consumer is not yet waiting.
        self.notify.notify_one();
    }

    /// Wait until some credit is available and return how much.
    async fn available(&self) -> u64 {
        loop {
            let n = *self.available.lock().unwrap();
            if n > 0 {
                return n;
            }
            self.notify.notified().await;
        }
    }

    fn consume(&self, n: u64) {
        let mut available = self.available.lock().unwrap();
        *available -= n;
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
