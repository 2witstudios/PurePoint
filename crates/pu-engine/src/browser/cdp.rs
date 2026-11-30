//! A minimal Chrome DevTools Protocol client over a byte stream.
//!
//! Chromium started with `--remote-debugging-pipe` reads commands on fd 3 and
//! writes replies and events on fd 4, each message a JSON object followed by
//! a NUL byte. Commands are matched to replies by `id`; everything else is an
//! event, fanned out to subscribers. Sessions use flat mode: a command for a
//! tab carries that tab's `sessionId`, and so do its events.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};

/// No single command should take this long; a hung browser must not hang a client.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Chromium can emit large bursts (screencast frames, console floods). A
/// subscriber that falls this far behind loses events rather than stalling the reader.
const EVENT_CAPACITY: usize = 4096;
/// Messages beyond this are dropped (a full-page screenshot of a huge page can
/// still be tens of MB, so the limit is generous).
const MAX_MESSAGE: usize = 256 * 1024 * 1024;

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

pub struct Cdp {
    outbox: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    next_id: AtomicU64,
    events: broadcast::Sender<Arc<CdpEvent>>,
    alive: Arc<AtomicBool>,
    closed: Arc<tokio::sync::Notify>,
}

impl Cdp {
    /// Starts the reader and writer tasks. `reader` is the browser's output
    /// (fd 4), `writer` its input (fd 3).
    pub fn start<R, W>(reader: R, writer: W) -> Arc<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outbox, mut outbox_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let pending: Pending = Arc::default();
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let alive = Arc::new(AtomicBool::new(true));
        let closed = Arc::new(tokio::sync::Notify::new());

        let mut writer = writer;
        tokio::spawn(async move {
            while let Some(message) = outbox_rx.recv().await {
                if writer.write_all(&message).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        });

        let reader_pending = pending.clone();
        let reader_events = events.clone();
        let reader_alive = alive.clone();
        let reader_closed = closed.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(0, &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if buf.last() == Some(&0) {
                    buf.pop();
                }
                if buf.is_empty() || buf.len() > MAX_MESSAGE {
                    continue;
                }
                let Ok(message) = serde_json::from_slice::<Value>(&buf) else {
                    tracing::debug!("unparseable devtools message");
                    continue;
                };
                dispatch(message, &reader_pending, &reader_events).await;
            }
            reader_alive.store(false, Ordering::SeqCst);
            // Fail every waiting call: nothing will answer them now.
            for (_, (_, tx)) in reader_pending.lock().await.drain() {
                let _ = tx.send(Err(CdpError::Closed));
            }
            reader_closed.notify_waiters();
        });

        Arc::new(Self {
            outbox,
            pending,
            next_id: AtomicU64::new(1),
            events,
            alive,
            closed,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Resolves once the browser's output has closed.
    pub async fn closed(&self) {
        let notified = self.closed.notified();
        if !self.is_alive() {
            return;
        }
        notified.await;
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.events.subscribe()
    }

    /// Sends a command and waits for its result.
    pub async fn call(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        if !self.is_alive() {
            return Err(CdpError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session_id) = session_id {
            message["sessionId"] = Value::String(session_id.to_string());
        }
        let mut bytes = serde_json::to_vec(&message).expect("a JSON value always serializes");
        bytes.push(0);

        let (tx, rx) = oneshot::channel();
        {
            // Checked under the lock the reader drains with: a call that registers
            // after the browser closed would otherwise wait out the full timeout.
            let mut pending = self.pending.lock().await;
            if !self.is_alive() {
                return Err(CdpError::Closed);
            }
            pending.insert(id, (method.to_string(), tx));
        }
        if self.outbox.send(bytes).is_err() {
            self.pending.lock().await.remove(&id);
            return Err(CdpError::Closed);
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CdpError::Closed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(CdpError::Timeout(method.to_string()))
            }
        }
    }

    /// Sends a command without waiting for its result (acks, input bursts).
    pub fn send(&self, session_id: Option<&str>, method: &str, params: Value) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session_id) = session_id {
            message["sessionId"] = Value::String(session_id.to_string());
        }
        let mut bytes = serde_json::to_vec(&message).expect("a JSON value always serializes");
        bytes.push(0);
        let _ = self.outbox.send(bytes);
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

    /// Reads one NUL-terminated message the client wrote.
    async fn read_message(stream: &mut (impl AsyncRead + Unpin)) -> Value {
        let mut bytes = Vec::new();
        loop {
            let byte = stream.read_u8().await.unwrap();
            if byte == 0 {
                break;
            }
            bytes.push(byte);
        }
        serde_json::from_slice(&bytes).unwrap()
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
        let event = events.recv().await.unwrap();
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
}
