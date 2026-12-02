//! A minimal Chrome DevTools Protocol client over a byte stream.
//!
//! Chromium started with `--remote-debugging-pipe` reads commands on one pipe
//! and writes replies and events on the other, each message a JSON object followed by
//! a NUL byte. Commands are matched to replies by `id`; everything else is an
//! event, fanned out to subscribers. Sessions use flat mode: a command for a
//! tab carries that tab's `sessionId`, and so do its events.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};

/// No single command should take this long; a hung browser must not hang a client.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Chromium can emit large bursts (screencast frames, console floods). A
/// subscriber that falls this far behind loses events rather than stalling the reader.
const EVENT_CAPACITY: usize = 4096;
/// A message longer than this ends the connection: Chromium is never expected to
/// send one (a full-page screenshot of a huge page can still be tens of MB), and it
/// is refused before it is buffered whole.
#[cfg(not(test))]
const MAX_MESSAGE: usize = 256 * 1024 * 1024;
#[cfg(test)]
const MAX_MESSAGE: usize = 64 * 1024;
/// Commands waiting for the browser to read them. Past this the browser is not
/// reading: fire-and-forget input is dropped and calls fail at once.
const MAX_QUEUED: usize = 1024;
/// Fire-and-forget input older than this when the browser gets to it is stale.
const SEND_TTL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CdpError {
    #[error("browser closed")]
    Closed,
    #[error("browser did not answer {0} in time")]
    Timeout(String),
    #[error("{method}: {message}")]
    Protocol { method: String, message: String },
}

/// One event from the browser.
#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    pub session_id: Option<String>,
}

type Pending = Arc<Mutex<HashMap<u64, (String, oneshot::Sender<Result<Value, CdpError>>)>>>;

/// A command waiting to be written. One whose caller has given up (its deadline
/// passed) is never sent: the caller already reported a timeout.
struct Outgoing {
    bytes: Vec<u8>,
    deadline: tokio::time::Instant,
}

/// What both pipe tasks share: either one failing ends the connection.
struct Shared {
    pending: Pending,
    alive: AtomicBool,
    closed: tokio::sync::Notify,
    queued: std::sync::atomic::AtomicUsize,
    /// Tells the writer to stop (level-triggered, so it is seen however late).
    stop: tokio::sync::watch::Sender<bool>,
    /// Set once the writer has stopped and dropped the browser's input pipe.
    writer_done: tokio::sync::watch::Sender<bool>,
}

impl Shared {
    /// Marks the browser gone, fails every waiting call and wakes `closed()`
    /// waiters. Idempotent: the reader and the writer may both get here.
    ///
    /// The writer is stopped first and waited for (it drops the browser's input
    /// pipe as it ends), so once a caller holds `Closed` nothing more can be written
    /// for it. The writer itself calls this only after it has stopped.
    async fn shut_down(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.stop.send_replace(true);
        let mut done = self.writer_done.subscribe();
        let _ = done.wait_for(|done| *done).await;
        self.closed.notify_waiters();
        for (_, (_, tx)) in self.pending.lock().await.drain() {
            let _ = tx.send(Err(CdpError::Closed));
        }
    }
}

pub struct Cdp {
    outbox: mpsc::UnboundedSender<Outgoing>,
    shared: Arc<Shared>,
    next_id: AtomicU64,
    events: broadcast::Sender<Arc<CdpEvent>>,
}

/// How reading one message ended.
enum Read {
    Message,
    Eof,
    TooLarge,
}

/// Reads one NUL-terminated message into `buf` (without the NUL), refusing one
/// longer than `MAX_MESSAGE` before buffering past it.
async fn read_message<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<Read> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(Read::Eof);
        }
        let (chunk, end) = match available.iter().position(|b| *b == 0) {
            Some(nul) => (nul, true),
            None => (available.len(), false),
        };
        if buf.len() + chunk > MAX_MESSAGE {
            return Ok(Read::TooLarge);
        }
        buf.extend_from_slice(&available[..chunk]);
        reader.consume(if end { chunk + 1 } else { chunk });
        if end {
            return Ok(Read::Message);
        }
    }
}

impl Cdp {
    /// Starts the reader and writer tasks. `reader` is the browser's output
    /// (fd 4), `writer` its input (fd 3).
    pub fn start<R, W>(reader: R, writer: W) -> Arc<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outbox, mut outbox_rx) = mpsc::unbounded_channel::<Outgoing>();
        let shared = Arc::new(Shared {
            pending: Arc::default(),
            alive: AtomicBool::new(true),
            closed: tokio::sync::Notify::new(),
            queued: std::sync::atomic::AtomicUsize::new(0),
            stop: tokio::sync::watch::channel(false).0,
            writer_done: tokio::sync::watch::channel(false).0,
        });
        let (events, _) = broadcast::channel(EVENT_CAPACITY);

        let mut writer = writer;
        let writer_shared = shared.clone();
        tokio::spawn(async move {
            let mut stop = writer_shared.stop.subscribe();
            loop {
                // A stop (the reader ended the connection) is seen even while idle.
                let message = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stop| *stop) => break,
                    message = outbox_rx.recv() => match message {
                        Some(message) => message,
                        None => break,
                    },
                };
                writer_shared.queued.fetch_sub(1, Ordering::SeqCst);
                // Its caller may give up while the pipe is full: the deadline holds until
                // the first byte is written (a pending write writes nothing, so dropping
                // it leaves the stream intact). Once a command has started it is
                // finished, or the stream would be corrupt.
                // `biased`: the deadline is checked before every poll of the write, so a
                // command whose caller timed out is never started, however late the
                // writer gets to it.
                // A connection the reader already closed takes nothing more: its callers
                // were told `Closed`, so nothing may be sent for them afterwards.
                if !writer_shared.alive.load(Ordering::SeqCst) {
                    break;
                }
                let first = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stop| *stop) => break,
                    () = tokio::time::sleep_until(message.deadline) => continue,
                    written = writer.write(&message.bytes) => match written {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    },
                };
                // The rest of a started command is bounded by the same deadline: a
                // browser that stops reading mid-command is unusable (the pipe holds half
                // a message), and the command must not be completed after its caller was
                // told it timed out. Either way the connection ends, so the half-written
                // command never runs.
                // `biased`, deadline first, like the first write: once the deadline
                // has passed, no more of the command is written, even if the pipe
                // became writable in the meantime.
                let rest = async {
                    writer.write_all(&message.bytes[first..]).await?;
                    writer.flush().await
                };
                tokio::pin!(rest);
                // A connection the reader closed meanwhile is given up too: its
                // callers were told `Closed`, so the command must not complete.
                let finished = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stop| *stop) => false,
                    () = tokio::time::sleep_until(message.deadline) => false,
                    written = &mut rest => written.is_ok(),
                };
                if !finished {
                    break;
                }
            }
            // Stopped: the pipe goes first, so nothing more can reach the browser,
            // then the connection ends (if the reader has not ended it already).
            drop(writer);
            writer_shared.writer_done.send_replace(true);
            writer_shared.shut_down().await;
        });

        let reader_shared = shared.clone();
        let reader_events = events.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            let mut buf = Vec::new();
            loop {
                // Cleared first, so a large reply (a screenshot) does not keep its
                // allocation: a Vec cannot shrink below its length.
                buf.clear();
                buf.shrink_to(64 * 1024);
                match read_message(&mut reader, &mut buf).await {
                    Ok(Read::Message) => {}
                    Ok(Read::Eof) | Err(_) => break,
                    Ok(Read::TooLarge) => {
                        tracing::warn!(
                            limit = MAX_MESSAGE,
                            "devtools message too large; closing the browser connection"
                        );
                        break;
                    }
                }
                if !buf.is_empty() {
                    match serde_json::from_slice::<Value>(&buf) {
                        Ok(message) => {
                            dispatch(message, &reader_shared.pending, &reader_events).await
                        }
                        Err(_) => tracing::debug!("unparseable devtools message"),
                    }
                }
            }
            reader_shared.shut_down().await;
        });

        Arc::new(Self {
            outbox,
            shared,
            next_id: AtomicU64::new(1),
            events,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    /// Resolves once the browser's connection has ended.
    pub async fn closed(&self) {
        let notified = self.shared.closed.notified();
        if !self.is_alive() {
            return;
        }
        notified.await;
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.events.subscribe()
    }

    fn message(&self, session_id: Option<&str>, method: &str, params: Value) -> (u64, Vec<u8>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session_id) = session_id {
            message["sessionId"] = Value::String(session_id.to_string());
        }
        let mut bytes = serde_json::to_vec(&message).expect("a JSON value always serializes");
        bytes.push(0);
        (id, bytes)
    }

    /// Queues a message unless the browser has stopped reading; false if dropped.
    fn enqueue(&self, bytes: Vec<u8>, deadline: tokio::time::Instant) -> bool {
        if self.shared.queued.fetch_add(1, Ordering::SeqCst) >= MAX_QUEUED {
            self.shared.queued.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        if self.outbox.send(Outgoing { bytes, deadline }).is_err() {
            self.shared.queued.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Sends a command and waits for its result.
    pub async fn call(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        self.call_within(CALL_TIMEOUT, session_id, method, params)
            .await
    }

    /// `call` with its own deadline. A command still queued when the deadline
    /// passes is never sent, so a timed-out action cannot happen later.
    pub async fn call_within(
        &self,
        timeout: Duration,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        if !self.is_alive() {
            return Err(CdpError::Closed);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let (id, bytes) = self.message(session_id, method, params);
        let (tx, rx) = oneshot::channel();
        {
            // Checked under the lock shutdown drains with: a call that registers
            // after the browser closed would otherwise wait out the full timeout.
            let mut pending = self.shared.pending.lock().await;
            if !self.is_alive() {
                return Err(CdpError::Closed);
            }
            pending.insert(id, (method.to_string(), tx));
        }
        if !self.enqueue(bytes, deadline) {
            self.shared.pending.lock().await.remove(&id);
            return Err(if self.is_alive() {
                CdpError::Timeout(method.to_string())
            } else {
                CdpError::Closed
            });
        }
        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CdpError::Closed),
            Err(_) => {
                self.shared.pending.lock().await.remove(&id);
                Err(CdpError::Timeout(method.to_string()))
            }
        }
    }

    /// Sends a command without waiting for its result (acks, input bursts).
    /// Dropped if the browser has stopped reading, or if it is still queued
    /// `SEND_TTL` later: stale input must not land on whatever the page shows then.
    pub fn send(&self, session_id: Option<&str>, method: &str, params: Value) {
        let (_, bytes) = self.message(session_id, method, params);
        if !self.enqueue(bytes, tokio::time::Instant::now() + SEND_TTL) {
            tracing::debug!(method, "browser is not reading; dropped a command");
        }
    }
}

async fn dispatch(message: Value, pending: &Pending, events: &broadcast::Sender<Arc<CdpEvent>>) {
    if let Some(id) = message.get("id").and_then(Value::as_u64) {
        let Some((method, tx)) = pending.lock().await.remove(&id) else {
            return; // a `send` or a timed-out call
        };
        let result = match message.get("error") {
            Some(error) => Err(CdpError::Protocol {
                method,
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string(),
            }),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(result);
        return;
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    let event = CdpEvent {
        method: method.to_string(),
        params: message.get("params").cloned().unwrap_or(Value::Null),
        session_id: message
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    let _ = events.send(Arc::new(event));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, duplex};

    /// How long a fixture waits before failing the test instead of hanging it.
    const FIXTURE_WAIT: Duration = Duration::from_secs(5);

    /// Reads one NUL-terminated message the client wrote.
    async fn read_message(stream: &mut (impl AsyncRead + Unpin)) -> Value {
        tokio::time::timeout(FIXTURE_WAIT, async {
            let mut bytes = Vec::new();
            loop {
                let byte = stream.read_u8().await.unwrap();
                if byte == 0 {
                    break;
                }
                bytes.push(byte);
            }
            serde_json::from_slice(&bytes).unwrap()
        })
        .await
        .expect("the client wrote a whole message in time")
    }

    async fn write_message(stream: &mut (impl AsyncWrite + Unpin), value: Value) {
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(0);
        stream.write_all(&bytes).await.unwrap();
    }

    #[tokio::test]
    async fn given_a_call_should_send_a_nul_terminated_command_and_return_its_result() {
        let (client_out, mut browser_in) = duplex(4096);
        let (mut browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);

        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call(Some("S1"), "Page.navigate", json!({"url": "http://x"}))
                    .await
            }
        });
        let command = read_message(&mut browser_in).await;
        assert_eq!(command["method"], "Page.navigate");
        assert_eq!(command["sessionId"], "S1");
        assert_eq!(command["params"]["url"], "http://x");
        write_message(
            &mut browser_out,
            json!({"id": command["id"], "result": {"frameId": "F"}}),
        )
        .await;
        assert_eq!(call.await.unwrap().unwrap(), json!({"frameId": "F"}));
    }

    #[tokio::test]
    async fn given_an_error_reply_should_return_a_protocol_error_naming_the_method() {
        let (client_out, mut browser_in) = duplex(4096);
        let (mut browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);

        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call(None, "DOM.focus", json!({})).await }
        });
        let command = read_message(&mut browser_in).await;
        write_message(
            &mut browser_out,
            json!({"id": command["id"], "error": {"code": -32000, "message": "not focusable"}}),
        )
        .await;
        assert_eq!(
            call.await.unwrap(),
            Err(CdpError::Protocol {
                method: "DOM.focus".into(),
                message: "not focusable".into()
            })
        );
    }

    #[tokio::test]
    async fn given_an_event_should_deliver_it_with_its_session() {
        let (client_out, _browser_in) = duplex(4096);
        let (mut browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);
        let mut events = cdp.subscribe();

        write_message(
            &mut browser_out,
            json!({"method": "Page.loadEventFired", "params": {"timestamp": 1}, "sessionId": "S2"}),
        )
        .await;
        let event = tokio::time::timeout(FIXTURE_WAIT, events.recv())
            .await
            .expect("the event was delivered in time")
            .unwrap();
        assert_eq!(event.method, "Page.loadEventFired");
        assert_eq!(event.session_id.as_deref(), Some("S2"));
        assert_eq!(event.params["timestamp"], 1);
    }

    #[tokio::test]
    async fn given_the_browser_closes_should_fail_waiting_calls_and_report_closed() {
        let (client_out, mut browser_in) = duplex(4096);
        let (browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);

        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call(None, "Browser.getVersion", json!({})).await }
        });
        let _ = read_message(&mut browser_in).await;
        drop(browser_out);
        assert_eq!(call.await.unwrap(), Err(CdpError::Closed));
        cdp.closed().await;
        assert!(!cdp.is_alive());
        assert_eq!(
            cdp.call(None, "Browser.getVersion", json!({})).await,
            Err(CdpError::Closed)
        );
    }

    #[tokio::test]
    async fn given_the_browser_stops_taking_commands_should_close_and_fail_calls_at_once() {
        let (client_out, browser_in) = duplex(4096);
        let (_browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);
        // Its input pipe is gone while its output pipe stays open.
        drop(browser_in);
        let call = tokio::time::timeout(
            Duration::from_secs(5),
            cdp.call(None, "Browser.getVersion", json!({})),
        )
        .await
        .expect("fails fast, not after the call timeout");
        assert_eq!(call, Err(CdpError::Closed));
        tokio::time::timeout(Duration::from_secs(5), cdp.closed())
            .await
            .expect("closed() wakes");
        assert!(!cdp.is_alive());
    }

    #[tokio::test]
    async fn given_a_command_that_timed_out_in_the_queue_should_never_send_it() {
        // A tiny pipe nobody reads yet: the first command fills it and the writer
        // blocks, so the second waits in the queue past its deadline.
        let (client_out, mut browser_in) = duplex(64);
        let (_browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);
        let blocker = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(
                    Duration::from_secs(5),
                    None,
                    "Big.first",
                    json!({"pad": "x".repeat(500)}),
                )
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            cdp.call_within(Duration::from_millis(50), None, "Late.click", json!({}))
                .await,
            Err(CdpError::Timeout("Late.click".into()))
        );
        // The browser reads again: the first command arrives, the expired one never does.
        let first = read_message(&mut browser_in).await;
        assert_eq!(first["method"], "Big.first");
        cdp.send(None, "Later.ok", json!({}));
        let next = read_message(&mut browser_in).await;
        assert_eq!(next["method"], "Later.ok");
        blocker.abort();
    }

    #[tokio::test]
    async fn given_a_message_over_the_limit_should_close_without_buffering_it_whole() {
        let (client_out, _browser_in) = duplex(4096);
        let (mut browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, client_out);
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call(None, "Page.captureScreenshot", json!({})).await }
        });
        // More than MAX_MESSAGE bytes and no terminating NUL.
        let chunk = vec![b'x'; 4096];
        for _ in 0..(MAX_MESSAGE / chunk.len() + 2) {
            if browser_out.write_all(&chunk).await.is_err() {
                break;
            }
        }
        let result = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("fails fast, not after the call timeout")
            .unwrap();
        assert_eq!(result, Err(CdpError::Closed));
        assert!(!cdp.is_alive());
    }

    /// (open, a write waiting for it to open, what was written)
    type GateState = (bool, Option<std::task::Waker>, Vec<u8>);

    /// A browser input pipe that takes nothing until it is opened.
    #[derive(Clone, Default)]
    struct Gate(Arc<std::sync::Mutex<GateState>>);

    impl AsyncWrite for Gate {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            let mut state = self.0.lock().unwrap();
            if !state.0 {
                state.1 = Some(cx.waker().clone());
                return std::task::Poll::Pending;
            }
            state.2.extend_from_slice(buf);
            std::task::Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn given_a_command_that_times_out_while_its_write_waits_should_never_send_it() {
        let gate = Gate::default();
        let (_browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, gate.clone());
        // The writer takes this command at once and waits on the full pipe; the
        // deadline passes while that write is blocked, not while it is queued.
        let late = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(Duration::from_millis(300), None, "Late.click", json!({}))
                    .await
            }
        });
        tokio::time::timeout(FIXTURE_WAIT, async {
            while gate.0.lock().unwrap().1.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the writer is blocked on the command's first write");
        assert_eq!(
            late.await.unwrap(),
            Err(CdpError::Timeout("Late.click".into()))
        );
        cdp.send(None, "Later.ok", json!({}));
        // The browser reads again.
        let waker = {
            let mut state = gate.0.lock().unwrap();
            state.0 = true;
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        tokio::time::timeout(FIXTURE_WAIT, async {
            while !gate.0.lock().unwrap().2.contains(&0) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the live command was written");
        let written = String::from_utf8(gate.0.lock().unwrap().2.clone()).unwrap();
        assert!(written.contains("Later.ok"), "{written}");
        assert!(!written.contains("Late.click"), "{written}");
    }

    type TrickleState = (usize, Option<std::task::Waker>, Vec<u8>);

    /// A browser input pipe that takes `budget` bytes, then nothing until given more.
    #[derive(Clone, Default)]
    struct Trickle(Arc<std::sync::Mutex<TrickleState>>);

    impl AsyncWrite for Trickle {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            let mut state = self.0.lock().unwrap();
            if state.0 == 0 {
                state.1 = Some(cx.waker().clone());
                return std::task::Poll::Pending;
            }
            let n = state.0.min(buf.len());
            state.0 -= n;
            state.2.extend_from_slice(&buf[..n]);
            std::task::Poll::Ready(Ok(n))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn given_a_command_that_times_out_halfway_written_should_never_finish_it() {
        let pipe = Trickle::default();
        pipe.0.lock().unwrap().0 = 8;
        let (_browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, pipe.clone());
        // The browser takes the command's first bytes, then stops reading.
        let late = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(Duration::from_millis(300), None, "Late.type", json!({}))
                    .await
            }
        });
        tokio::time::timeout(FIXTURE_WAIT, async {
            loop {
                {
                    let state = pipe.0.lock().unwrap();
                    if state.2.len() == 8 && state.1.is_some() {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the writer is blocked partway through the command");
        // Timed out, or (if the writer gave up first) failed as closed: either way
        // the caller was told the command did not complete.
        let outcome = late.await.unwrap();
        assert!(
            matches!(&outcome, Err(CdpError::Timeout(_)) | Err(CdpError::Closed)),
            "{outcome:?}"
        );
        // The browser reads again: the timed-out command must not be completed.
        let waker = {
            let mut state = pipe.0.lock().unwrap();
            state.0 = usize::MAX;
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let written = pipe.0.lock().unwrap().2.clone();
        assert!(
            !written.contains(&0),
            "{:?}",
            String::from_utf8_lossy(&written)
        );
        // The half-written connection was given up.
        assert_eq!(
            cdp.call_within(Duration::from_secs(1), None, "After.ok", json!({}))
                .await,
            Err(CdpError::Closed)
        );
    }

    /// Lets every other task run until they are all idle, without letting paused time move.
    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn given_the_deadline_and_the_pipe_both_ready_when_the_writer_resumes_should_not_finish()
    {
        let pipe = Trickle::default();
        pipe.0.lock().unwrap().0 = 8;
        let (_browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, pipe.clone());
        let late = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(Duration::from_millis(300), None, "Late.type", json!({}))
                    .await
            }
        });
        // Time is paused and only yields happen here, so the deadline cannot pass yet.
        settle().await;
        {
            let state = pipe.0.lock().unwrap();
            assert_eq!(
                state.2.len(),
                8,
                "the writer took the command's first bytes"
            );
            assert!(state.1.is_some(), "and is blocked on the rest");
        }
        // The pipe can take everything again, and the deadline passes, both before the
        // writer runs again: the deadline must win, and the command stays unfinished.
        pipe.0.lock().unwrap().0 = usize::MAX;
        tokio::time::advance(Duration::from_millis(400)).await;
        settle().await;
        let outcome = late.await.unwrap();
        assert!(
            matches!(&outcome, Err(CdpError::Timeout(_)) | Err(CdpError::Closed)),
            "{outcome:?}"
        );
        let written = pipe.0.lock().unwrap().2.clone();
        assert!(
            !written.contains(&0),
            "{:?}",
            String::from_utf8_lossy(&written)
        );
    }

    /// A browser input pipe whose first write blocks the writer's thread inside
    /// `poll_write` until the test releases it, then reports the pipe closed.
    #[derive(Clone)]
    struct Held {
        entered: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
        release: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
    }

    impl AsyncWrite for Held {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if let Some(entered) = self.entered.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = self.release.lock().unwrap().recv();
            }
            std::task::Poll::Ready(Ok(0))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn given_the_writer_is_paused_mid_write_should_not_tell_callers_closed_until_it_stops() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let pipe = Held {
            entered: Arc::new(std::sync::Mutex::new(Some(entered_tx))),
            release: Arc::new(std::sync::Mutex::new(release_rx)),
        };
        let (browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, pipe.clone());
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(Duration::from_secs(30), None, "Paused.type", json!({}))
                    .await
            }
        });
        // The writer's thread is now stopped inside the write.
        tokio::task::spawn_blocking(move || entered_rx.recv().unwrap())
            .await
            .unwrap();
        // The browser's output closes while the writer is paused there. The caller
        // must not be told `Closed` yet: the writer still holds the pipe.
        drop(browser_out);
        // The reader's shutdown has begun (it marks the connection dead first), with
        // the writer still paused: this is the reader-initiated path, not the writer's.
        tokio::time::timeout(FIXTURE_WAIT, async {
            while cdp.is_alive() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the reader saw the browser's output close");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !call.is_finished(),
            "a caller was told Closed while the writer was paused mid-write"
        );
        // The writer resumes, sees the stop and drops the pipe: only then `Closed`.
        release_tx.send(()).unwrap();
        let outcome = tokio::time::timeout(FIXTURE_WAIT, call)
            .await
            .expect("the caller is answered once the writer stops")
            .unwrap();
        assert_eq!(outcome, Err(CdpError::Closed));
        assert_eq!(
            Arc::strong_count(&pipe.entered),
            1,
            "the writer dropped the pipe"
        );
    }

    #[tokio::test]
    async fn given_closed_reaches_a_caller_should_have_stopped_the_writer_first() {
        let pipe = Trickle::default();
        pipe.0.lock().unwrap().0 = 8;
        let (browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, pipe.clone());
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(Duration::from_secs(30), None, "Half.type", json!({}))
                    .await
            }
        });
        tokio::time::timeout(FIXTURE_WAIT, async {
            while pipe.0.lock().unwrap().1.is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the writer is blocked partway through the command");
        // The browser's output closes. Whatever order the tasks run in, a caller may
        // only be told `Closed` once the writer has let go of the input pipe: the
        // writer's copy of it must be gone by then (only this test's remains).
        drop(browser_out);
        assert_eq!(call.await.unwrap(), Err(CdpError::Closed));
        assert_eq!(
            Arc::strong_count(&pipe.0),
            1,
            "a caller was told Closed while the writer still held the pipe"
        );
    }

    #[tokio::test]
    async fn given_the_browser_closes_halfway_through_a_command_should_never_finish_it() {
        let pipe = Trickle::default();
        pipe.0.lock().unwrap().0 = 8;
        let (browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, pipe.clone());
        // A long deadline: only the browser closing can stop this command.
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call_within(Duration::from_secs(30), None, "Half.type", json!({}))
                    .await
            }
        });
        tokio::time::timeout(FIXTURE_WAIT, async {
            loop {
                {
                    let state = pipe.0.lock().unwrap();
                    if state.2.len() == 8 && state.1.is_some() {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the writer is blocked partway through the command");
        // The browser's output closes: callers are told `Closed`.
        drop(browser_out);
        assert_eq!(call.await.unwrap(), Err(CdpError::Closed));
        // The pipe then takes bytes again: the command must not be completed.
        let waker = {
            let mut state = pipe.0.lock().unwrap();
            state.0 = usize::MAX;
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let written = pipe.0.lock().unwrap().2.clone();
        assert!(
            !written.contains(&0),
            "{:?}",
            String::from_utf8_lossy(&written)
        );
    }

    #[tokio::test]
    async fn given_the_browser_closes_while_a_write_waits_should_never_send_it() {
        let gate = Gate::default();
        let (browser_out, client_in) = duplex(4096);
        let cdp = Cdp::start(client_in, gate.clone());
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call(None, "Orphan.click", json!({})).await }
        });
        tokio::time::timeout(FIXTURE_WAIT, async {
            while gate.0.lock().unwrap().1.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the writer is blocked on the command");
        // The browser's output closes: the caller is told `Closed` at once...
        drop(browser_out);
        assert_eq!(call.await.unwrap(), Err(CdpError::Closed));
        // ...and its command is not sent when the pipe takes bytes again.
        let waker = {
            let mut state = gate.0.lock().unwrap();
            state.0 = true;
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(gate.0.lock().unwrap().2.is_empty());
    }
}
