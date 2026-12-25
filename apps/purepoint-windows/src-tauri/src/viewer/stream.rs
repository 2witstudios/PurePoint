//! The attach loop every live pane shares: browser tabs (`browser::session`) and simulators
//! (`sim::session`). One stream to the project's daemon (this PC's, or a machine's over the
//! virtual machine socket), forwarding what it streams to the pane and writing the pane's ops
//! on the same connection.
//!
//! What a [`Viewer`] decides: how to get ready (a browser opens a tab first), the attach
//! request, what its first answer and later lines mean, and which op is the size the pane
//! asks for. What this loop decides, the same for every pane:
//! - every failure that is not final retries for as long as the session is open: 300 ms
//!   apart for the first three, then every 2 s ([`retry_delay`]); the view says "failed"
//!   after the third;
//! - the failure count restarts once a stream stayed live for [`STABLE_AFTER`], so a pane that
//!   loses its connection now and then retries fast again each time, while one that attaches
//!   and drops at once keeps backing off;
//! - ops sent while no stream is up are dropped, except the last size, which is replayed on
//!   every attach; an op made for an earlier stream is dropped too (a late ack or keystroke
//!   must never reach its replacement), except a size;
//! - a write the relay has not taken in [`WRITE_TIMEOUT`] means the connection stalled: it is
//!   dropped and a new one made.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{Request, Response};
use tokio::sync::mpsc;

use crate::daemon::client::{BoxWrite, DaemonClient, DaemonError, write_request};

/// A stream live this long was a working connection: its loss restarts the retry schedule.
pub const STABLE_AFTER: Duration = Duration::from_secs(10);

/// A write the relay has not taken in this long means the connection is stalled.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// Swift's schedule: three quick retries, then every two seconds.
pub const FAST_RETRIES: u32 = 3;

/// Refusals that pass by themselves, such as a machine that can't be reached for now: an
/// attach refused with one is tried again, not ended (Apple's `MeshErrors.passingCodes`).
pub const PASSING_CODES: [&str; 6] = [
    "BUSY",
    "PEER_BUSY",
    "PEER_UNREACHABLE",
    "SHUTDOWN",
    "CERT_EXPIRED",
    "OPENING_ENDED",
];

/// Whether a daemon refusal passes by itself (see [`PASSING_CODES`]).
pub fn passes(code: &str) -> bool {
    PASSING_CODES.contains(&code)
}

/// The wait before retry `attempt` (1-based).
pub fn retry_delay(attempt: u32, fast: Duration, slow: Duration) -> Duration {
    if attempt <= FAST_RETRIES { fast } else { slow }
}

/// How long a session waits, and for what (tests shorten them).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Waits between attempts.
    pub fast_delay: Duration,
    pub slow_delay: Duration,
    /// How long the daemon may take to answer an attach.
    pub attach_timeout: Duration,
    /// How long one write may take before the connection counts as stalled.
    pub write_timeout: Duration,
    /// How long a stream must stay live before a later drop restarts the retry schedule.
    pub stable_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            fast_delay: Duration::from_millis(300),
            slow_delay: Duration::from_secs(2),
            attach_timeout: crate::daemon::client::REQUEST_TIMEOUT,
            write_timeout: WRITE_TIMEOUT,
            stable_after: STABLE_AFTER,
        }
    }
}

/// How one attach attempt, or a line on its stream, turned out.
pub enum Step<E> {
    /// Carry on (after telling the pane these).
    Go(Vec<E>),
    /// Try again after the usual wait.
    Retry(String),
    /// The session is over; this is the pane's last event.
    End(E),
}

/// What a kind of pane streams and how.
pub trait Viewer: Send + 'static {
    /// An op the pane writes on the stream.
    type Op: Clone + Send + 'static;
    /// What the pane is told.
    type Event: Send + 'static;

    /// Before connecting (a browser without a tab opens one). Never fails by default.
    fn prepare(&mut self, client: &DaemonClient) -> impl Future<Output = Step<Self::Event>> + Send {
        let _ = client;
        std::future::ready(Step::Go(Vec::new()))
    }

    /// The request that opens the stream.
    fn attach(&self) -> Request;

    /// The attach's first answer. `Go` means the stream is live.
    fn attached(&mut self, first: Response) -> Step<Self::Event>;

    /// A later line on a live stream.
    fn line(&mut self, response: Response) -> Step<Self::Event>;

    /// An op as the request written on the stream.
    fn request(&self, op: Self::Op) -> Request;

    /// The size the pane asks for, when `op` is one: kept, and replayed on each attach.
    fn is_resize(op: &Self::Op) -> bool;

    /// Whether the kept size is replayed on the next attach (a viewer refused it may not send it).
    fn replays_size(&self) -> bool {
        true
    }

    fn live() -> Self::Event;

    fn retrying(attempt: u32, delay_ms: u64, message: String) -> Self::Event;
}

/// Aborts a task when dropped.
pub struct TaskGuard(pub tokio::task::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Where a session delivers its events.
pub type Sink<E> = Arc<dyn Fn(E) + Send + Sync>;

/// A running stream. Dropping it closes the connection.
pub struct Stream<V: Viewer> {
    ops: mpsc::UnboundedSender<(V::Op, Option<u64>)>,
    _task: TaskGuard,
}

impl<V: Viewer> Stream<V> {
    /// Start streaming on the current Tokio runtime.
    pub fn start(client: DaemonClient, viewer: V, timing: Timing, sink: Sink<V::Event>) -> Self {
        let (ops, rx) = mpsc::unbounded_channel();
        let worker = Worker {
            client,
            viewer,
            timing,
            live_since: None,
            streams: 0,
            size: None,
            sink,
            ops: rx,
        };
        Self {
            ops,
            _task: TaskGuard(tokio::spawn(worker.run())),
        }
    }

    /// An op on the stream. Dropped while it is down, except a size.
    pub fn send(&self, op: V::Op) {
        let _ = self.ops.send((op, None));
    }

    /// An op made for live stream `stream` (counted from 1, one per live event): dropped if
    /// another stream is live by the time it is written, except a size.
    pub fn send_on(&self, op: V::Op, stream: u64) {
        let _ = self.ops.send((op, Some(stream)));
    }
}

/// Writes one request within `limit`. A stalled relay (it stopped taking bytes) ends the
/// attempt: the connection is dropped and a new one made, since the daemon may already hold
/// part of the request.
async fn write_within(
    limit: Duration,
    writer: &mut BoxWrite,
    request: &Request,
) -> Result<(), String> {
    match tokio::time::timeout(limit, write_request(writer, request)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("The connection stopped taking data".into()),
    }
}

/// Why one attach attempt ended.
enum End<E> {
    /// The session was dropped.
    Stopped,
    /// The viewer ended it with this last event.
    Over(E),
    /// Anything else: try again. `live` when the stream had attached.
    Retry { message: String, live: bool },
}

struct Worker<V: Viewer> {
    client: DaemonClient,
    viewer: V,
    timing: Timing,
    /// When the current attempt's stream went live, if it did.
    live_since: Option<tokio::time::Instant>,
    /// How many streams have gone live (the current one's number while live).
    streams: u64,
    /// The last size the pane asked for.
    size: Option<V::Op>,
    sink: Sink<V::Event>,
    ops: mpsc::UnboundedReceiver<(V::Op, Option<u64>)>,
}

impl<V: Viewer> Worker<V> {
    async fn run(mut self) {
        let mut failures = 0;
        loop {
            match self.attach_once().await {
                End::Stopped => return,
                End::Over(event) => return (self.sink)(event),
                End::Retry { message, live } => {
                    let stable = live
                        && self
                            .live_since
                            .is_some_and(|since| since.elapsed() >= self.timing.stable_after);
                    failures = if stable { 1 } else { failures + 1 };
                    let delay =
                        retry_delay(failures, self.timing.fast_delay, self.timing.slow_delay);
                    (self.sink)(V::retrying(failures, delay.as_millis() as u64, message));
                    if !self.wait(delay).await {
                        return;
                    }
                }
            }
        }
    }

    fn emit(&self, events: Vec<V::Event>) {
        for event in events {
            (self.sink)(event);
        }
    }

    /// Sleep between attempts, still taking ops (only a size is kept). False once stopped.
    async fn wait(&mut self, delay: Duration) -> bool {
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => return true,
                op = self.ops.recv() => match op {
                    None => return false,
                    Some((op, _)) => { self.remember(op); }
                },
            }
        }
    }

    /// Keeps `op` when it is a size; hands any other op back.
    fn remember(&mut self, op: V::Op) -> Option<V::Op> {
        if V::is_resize(&op) {
            self.size = Some(op);
            None
        } else {
            Some(op)
        }
    }

    /// Ops sent while no stream was live: keep the latest size, drop the rest. False once
    /// the session is stopped.
    fn drop_stale_ops(&mut self) -> bool {
        loop {
            match self.ops.try_recv() {
                Ok((op, _)) => {
                    self.remember(op);
                }
                Err(mpsc::error::TryRecvError::Empty) => return true,
                Err(mpsc::error::TryRecvError::Disconnected) => return false,
            }
        }
    }

    async fn attach_once(&mut self) -> End<V::Event> {
        self.live_since = None;
        let retry = |message: String| End::Retry {
            message,
            live: false,
        };
        match self.viewer.prepare(&self.client).await {
            Step::Go(events) => self.emit(events),
            Step::Retry(message) => return retry(message),
            Step::End(event) => return End::Over(event),
        }

        // Dropping the session aborts this task, so a connect needs no close check.
        let (mut reader, mut writer) = match self.client.connect().await {
            Ok(halves) => halves,
            Err(error) => return retry(error.to_string()),
        };
        let attach = self.viewer.attach();
        if let Err(error) = write_within(self.timing.write_timeout, &mut writer, &attach).await {
            return retry(error);
        }

        // A dedicated reader, so a line half read is never lost to `select!`.
        let (lines_tx, mut lines) = mpsc::channel::<Result<Response, DaemonError>>(8);
        let _reader = TaskGuard(tokio::spawn(async move {
            loop {
                let response = reader.next_response().await;
                let last = response.is_err();
                if lines_tx.send(response).await.is_err() || last {
                    return;
                }
            }
        }));

        // The first line: the attach's answer. Bounded, so a daemon that accepts but never
        // answers leads to a retry; the live stream after it may rightly stay quiet.
        let first = match tokio::time::timeout(self.timing.attach_timeout, lines.recv()).await {
            Ok(first) => first,
            Err(_) => return retry("The daemon did not answer the attach in time".into()),
        };
        let attached = match first {
            Some(Ok(response)) => self.viewer.attached(response),
            Some(Err(error)) => return retry(error.to_string()),
            None => return retry(DaemonError::Eof.to_string()),
        };
        match attached {
            Step::Go(events) => self.emit(events),
            Step::Retry(message) => return retry(message),
            Step::End(event) => return End::Over(event),
        }
        // Live from here: what the pane sent before belongs to no stream.
        if !self.drop_stale_ops() {
            return End::Stopped;
        }
        self.live_since = Some(tokio::time::Instant::now());
        self.streams += 1;
        (self.sink)(V::live());
        if let Some(size) = self.size.clone().filter(|_| self.viewer.replays_size()) {
            let request = self.viewer.request(size);
            if let Err(message) =
                write_within(self.timing.write_timeout, &mut writer, &request).await
            {
                return End::Retry {
                    message,
                    live: true,
                };
            }
        }

        // Unbiased: a backlog of pane input must not hold back a buffered reply; each side
        // still keeps its own order.
        loop {
            tokio::select! {
                op = self.ops.recv() => {
                    let Some((op, made_for)) = op else { return End::Stopped };
                    let stale = made_for.is_some_and(|stream| stream != self.streams);
                    let request = match self.remember(op) {
                        // A size: always written, and kept for the next attach.
                        None => match self.size.clone() {
                            Some(size) => self.viewer.request(size),
                            None => continue,
                        },
                        Some(_) if stale => continue,
                        Some(op) => self.viewer.request(op),
                    };
                    if let Err(message) = write_within(self.timing.write_timeout, &mut writer, &request).await {
                        return End::Retry { message, live: true };
                    }
                }
                line = lines.recv() => {
                    let response = match line {
                        Some(Ok(response)) => response,
                        Some(Err(error)) => return End::Retry { message: error.to_string(), live: true },
                        None => return End::Retry { message: DaemonError::Eof.to_string(), live: true },
                    };
                    match self.viewer.line(response) {
                        Step::Go(events) => self.emit(events),
                        Step::Retry(message) => return End::Retry { message, live: true },
                        Step::End(event) => return End::Over(event),
                    }
                }
            }
        }
    }
}
