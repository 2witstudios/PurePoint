//! Port of `State/BrowserSession.swift`'s stream half: one browser pane's live view of a tab of
//! one of the project's tabs in its machine's browser.
//!
//! The browser runs on the project's daemon's machine (this PC's daemon, or a machine's over the
//! virtual machine socket: the session is handed that daemon's [`DaemonClient`], exactly as a terminal's
//! attach session is). A session holds one `browser_attach` stream, forwards what the daemon
//! streams to a [`BrowserSink`], and writes the pane's ops on the same connection.
//!
//! The loop follows the Swift `run()`/`attachOnce()`:
//! - a session without a tab opens one first (a one-shot `browser {op: open, url: last_url}`);
//! - `BROWSER_TAB_NOT_FOUND` / `BROWSER_NO_TAB` on attach means the tab is gone (the browser or
//!   daemon restarted): forget it and open a new one on its last page;
//! - any other daemon error is final ([`BrowserEvent::Failed`]): the person has to act;
//! - `browser_tab_closed` ends the session ([`BrowserEvent::Closed`]); the pane offers Reopen,
//!   which is a new session without a tab;
//! - every other failure retries for as long as the session is open: 300 ms apart for the first
//!   three, then every 2 s ([`retry_delay`]); the view shows "failed" after the third.
//!
//! Frames are forwarded as they come (base64 JPEG, see [`BrowserEvent::Frame`]); the view acks
//! each one with a `frame_ack` op once it is drawn, so the daemon keeps at most two frames
//! ahead of the screen. Ops sent while no stream is up are dropped, as on the Mac, except the
//! last `resize`, which is replayed on every attach.
//!
//! Difference from Swift: the failure count resets once a stream is live, so a long-lived pane
//! that loses its connection now and then retries fast again each time.

use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{BrowserOp, BrowserTabInfo, Request, Response};
use serde::Serialize;
use tokio::sync::mpsc;

use crate::daemon::client::{DaemonClient, DaemonError, write_request};

/// What the session tells the view.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum BrowserEvent {
    /// The tab the session shows, or its new state (url, title, loading, driver, history).
    /// `tab` keeps the protocol's snake_case fields (`BrowserTabInfo`).
    Tab { tab: BrowserTabInfo },
    /// The stream is attached; frames follow.
    Live,
    /// One screencast frame: `data` is the daemon's base64 JPEG, unchanged; `width` and
    /// `height` are the CSS viewport it shows. Ack `seq` once drawn.
    Frame {
        seq: u64,
        data: String,
        width: f64,
        height: f64,
    },
    /// The answer to an `eval` sent on the stream.
    EvalResult { value: serde_json::Value },
    /// A transient problem to show over the page (a failed navigation, a refused action).
    Notice { code: String, message: String },
    /// The connection failed; the session tries again after `delay_ms`.
    Retrying {
        attempt: u32,
        delay_ms: u64,
        message: String,
    },
    /// The tab closed (`pu browser close`, or the browser exited). The session has ended.
    Closed,
    /// The daemon refused in a way only the person can fix. The session has ended.
    Failed { code: String, message: String },
}

/// Where a session delivers what the daemon streams.
pub trait BrowserSink: Send + Sync + 'static {
    fn event(&self, event: BrowserEvent);
}

/// How a pane opens its session.
#[derive(Debug, Clone)]
pub struct BrowserOptions {
    pub project_root: String,
    /// The daemon's tab, `None` to open one.
    pub tab_id: Option<String>,
    /// The last page shown: a new tab opens on it.
    pub url: Option<String>,
    /// Waits between attempts (tests shorten them).
    pub fast_delay: Duration,
    pub slow_delay: Duration,
    /// How long the daemon may take to answer an attach (tests shorten it).
    pub attach_timeout: Duration,
    /// How long one write to the stream may take before the connection counts as
    /// stalled and is replaced (tests shorten it).
    pub write_timeout: Duration,
    /// How long a stream must stay live before a later drop counts as a fresh
    /// start of the retry schedule; one that drops sooner keeps counting failures.
    pub stable_after: Duration,
}

impl BrowserOptions {
    pub fn new(
        project_root: impl Into<String>,
        tab_id: Option<String>,
        url: Option<String>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            tab_id,
            url,
            fast_delay: Duration::from_millis(300),
            slow_delay: Duration::from_secs(2),
            attach_timeout: crate::daemon::client::REQUEST_TIMEOUT,
            write_timeout: WRITE_TIMEOUT,
            stable_after: STABLE_AFTER,
        }
    }
}

/// A stream live this long was a working connection: its loss restarts the retry schedule.
pub const STABLE_AFTER: Duration = Duration::from_secs(10);

/// A write the relay has not taken in this long means the connection is stalled.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// Swift's schedule: three quick retries, then every two seconds.
pub const FAST_RETRIES: u32 = 3;

/// The wait before retry `attempt` (1-based).
pub fn retry_delay(attempt: u32, fast: Duration, slow: Duration) -> Duration {
    if attempt <= FAST_RETRIES { fast } else { slow }
}

/// Whether a daemon error code means the tab is gone and a new one should be opened.
pub fn is_lost_tab(code: &str) -> bool {
    code == "BROWSER_TAB_NOT_FOUND" || code == "BROWSER_NO_TAB"
}

/// Swift `BrowserSession.describe`: the message the pane shows for a final error.
pub fn describe(code: &str, message: &str) -> String {
    match code {
        "BROWSER_NOT_FOUND" => "No Chrome, Chromium, Edge or Brave on the project's machine. Install one there, or set PU_BROWSER for its daemon.".into(),
        "BROWSER_UNSUPPORTED" => "This daemon does not support browser panes. Update PurePoint on the project’s machine and restart its daemon.".into(),
        _ => message.to_string(),
    }
}

/// Aborts the session task when the session is dropped.
struct TaskGuard(tokio::task::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A running browser session. Dropping it closes the connection.
pub struct BrowserSession {
    ops: mpsc::UnboundedSender<(BrowserOp, Option<u64>)>,
    _task: TaskGuard,
}

impl BrowserSession {
    /// Start streaming on the current Tokio runtime.
    pub fn start(
        client: DaemonClient,
        options: BrowserOptions,
        sink: Arc<dyn BrowserSink>,
    ) -> Self {
        let (ops, rx) = mpsc::unbounded_channel();
        let worker = Worker {
            client,
            project_root: options.project_root,
            tab_id: options.tab_id,
            last_url: options.url,
            fast_delay: options.fast_delay,
            slow_delay: options.slow_delay,
            attach_timeout: options.attach_timeout,
            write_timeout: options.write_timeout,
            stable_after: options.stable_after,
            live_since: None,
            streams: 0,
            viewport: None,
            sink,
            ops: rx,
        };
        Self {
            ops,
            _task: TaskGuard(tokio::spawn(worker.run())),
        }
    }

    /// An op on the session's tab (a `None` tab id means it). Dropped while the stream is
    /// down, except `resize`, which is kept for the next attach.
    pub fn send(&self, op: BrowserOp) {
        let _ = self.ops.send((op, None));
    }

    /// An op made for live stream `stream` (counted from 1, one per `Live` event). It is
    /// dropped if another stream is live by the time it is written, so a late ack or
    /// input from before a reconnect never reaches the replacement stream. A `resize`
    /// still applies: only the newest size matters.
    pub fn send_on(&self, op: BrowserOp, stream: u64) {
        let _ = self.ops.send((op, Some(stream)));
    }
}

/// Why one attach attempt ended.
#[derive(Debug)]
enum End {
    /// The session was dropped.
    Stopped,
    /// The daemon closed the tab.
    TabClosed,
    /// A final daemon error.
    Daemon(String, String),
    /// Anything else: try again. `live` when the stream had attached.
    Retry { message: String, live: bool },
}

struct Worker {
    client: DaemonClient,
    project_root: String,
    tab_id: Option<String>,
    last_url: Option<String>,
    fast_delay: Duration,
    slow_delay: Duration,
    attach_timeout: Duration,
    write_timeout: Duration,
    stable_after: Duration,
    /// When the current attempt's stream went live, if it did.
    live_since: Option<tokio::time::Instant>,
    /// How many streams have gone live (the current one's number while live).
    streams: u64,
    /// The last `resize` the pane sent: (width, height, scale).
    viewport: Option<(u32, u32, f64)>,
    sink: Arc<dyn BrowserSink>,
    ops: mpsc::UnboundedReceiver<(BrowserOp, Option<u64>)>,
}

impl Worker {
    async fn run(mut self) {
        let mut failures = 0;
        loop {
            match self.attach_once().await {
                End::Stopped => return,
                End::TabClosed => return self.sink.event(BrowserEvent::Closed),
                End::Daemon(code, message) => {
                    let message = describe(&code, &message);
                    return self.sink.event(BrowserEvent::Failed { code, message });
                }
                End::Retry { message, live } => {
                    // Only a stream that stayed up resets the schedule: one that attaches
                    // and drops at once keeps backing off like any other failure.
                    let stable = live
                        && self
                            .live_since
                            .is_some_and(|since| since.elapsed() >= self.stable_after);
                    failures = if stable { 1 } else { failures + 1 };
                    let delay = retry_delay(failures, self.fast_delay, self.slow_delay);
                    self.sink.event(BrowserEvent::Retrying {
                        attempt: failures,
                        delay_ms: delay.as_millis() as u64,
                        message,
                    });
                    if !self.wait(delay).await {
                        return;
                    }
                }
            }
        }
    }

    /// Sleep between attempts, still taking ops (only a resize is kept). False once stopped.
    async fn wait(&mut self, delay: Duration) -> bool {
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => return true,
                op = self.ops.recv() => match op {
                    None => return false,
                    Some((op, _)) => self.remember(&op),
                },
            }
        }
    }

    fn remember(&mut self, op: &BrowserOp) {
        if let BrowserOp::Resize {
            width,
            height,
            scale,
            ..
        } = op
        {
            self.viewport = Some((*width, *height, *scale));
        }
    }

    /// Swift `adopt`: the tab the stream shows, and its last real page.
    fn adopt(&mut self, tab: BrowserTabInfo) {
        self.tab_id = Some(tab.tab_id.clone());
        if tab.url != "about:blank" {
            self.last_url = Some(tab.url.clone());
        }
        self.sink.event(BrowserEvent::Tab { tab });
    }

    /// Writes one request within `write_timeout`. A stalled relay (it stopped taking
    /// bytes) ends the attempt: the connection is dropped and a new one made, since
    /// the daemon may already hold part of the request.
    async fn write(
        &self,
        writer: &mut crate::daemon::client::BoxWrite,
        request: &Request,
    ) -> Result<(), String> {
        match tokio::time::timeout(self.write_timeout, write_request(writer, request)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("The connection stopped taking data".into()),
        }
    }

    /// Ops the pane sent while no stream was live: keep the latest resize (it is
    /// replayed), drop the rest, since input aimed at the old stream must not reach a
    /// new one (possibly a replacement tab). False once the session is stopped.
    fn drop_stale_ops(&mut self) -> bool {
        loop {
            match self.ops.try_recv() {
                Ok((op, _)) => self.remember(&op),
                Err(mpsc::error::TryRecvError::Empty) => return true,
                Err(mpsc::error::TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn request(&self, op: BrowserOp) -> Request {
        Request::Browser {
            project_root: self.project_root.clone(),
            op,
        }
    }

    async fn attach_once(&mut self) -> End {
        self.live_since = None;
        let retry = |message: String| End::Retry {
            message,
            live: false,
        };
        if self.tab_id.is_none() {
            // The person's own pane: no opener, so it always gets a tab of its own.
            let open = self.request(BrowserOp::Open {
                url: self.last_url.clone(),
                opener: None,
            });
            match self.client.request(&open).await {
                Ok(Response::BrowserTab { tab, .. }) => self.adopt(tab),
                Ok(Response::Error { code, message, .. }) => return End::Daemon(code, message),
                Ok(_) => return retry("Unexpected reply from the daemon".into()),
                Err(error) => return retry(error.to_string()),
            }
        }

        // Dropping the session aborts this task, so a connect needs no close check.
        let (mut reader, mut writer) = match self.client.connect().await {
            Ok(halves) => halves,
            Err(error) => return retry(error.to_string()),
        };
        let attach = Request::BrowserAttach {
            project_root: self.project_root.clone(),
            tab_id: self.tab_id.clone(),
        };
        if let Err(error) = self.write(&mut writer, &attach).await {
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

        // The first line: the attach's answer. Ops wait in the channel meanwhile.
        // Bounded, so a daemon that accepts but never answers leads to a retry;
        // the live stream after it may rightly stay quiet, so it is not.
        let first = match tokio::time::timeout(self.attach_timeout, lines.recv()).await {
            Ok(first) => first,
            Err(_) => return retry("The daemon did not answer the attach in time".into()),
        };
        match first {
            Some(Ok(Response::BrowserAttached { tab })) => self.adopt(tab),
            Some(Ok(Response::BrowserTabClosed { .. })) => return End::TabClosed,
            Some(Ok(Response::Error { code, .. })) if is_lost_tab(&code) => {
                // The tab is gone (browser or daemon restarted): open a new one on its last page.
                self.tab_id = None;
                return retry("Reopening the tab".into());
            }
            Some(Ok(Response::Error { code, message, .. })) => return End::Daemon(code, message),
            Some(Ok(_)) => return retry("Unexpected reply from the daemon".into()),
            Some(Err(error)) => return retry(error.to_string()),
            None => return retry(DaemonError::Eof.to_string()),
        }
        // Live from here: what the pane sent before belongs to no stream.
        if !self.drop_stale_ops() {
            return End::Stopped;
        }
        self.live_since = Some(tokio::time::Instant::now());
        self.streams += 1;
        self.sink.event(BrowserEvent::Live);
        if let Some((width, height, scale)) = self.viewport {
            let resize = self.request(BrowserOp::Resize {
                tab_id: None,
                width,
                height,
                scale,
            });
            if let Err(message) = self.write(&mut writer, &resize).await {
                return End::Retry {
                    message,
                    live: true,
                };
            }
        }

        // Unbiased: a backlog of pane input must not hold back a buffered reply
        // (a closed tab, say); each side still keeps its own order.
        loop {
            tokio::select! {
                op = self.ops.recv() => {
                    let Some((op, made_for)) = op else { return End::Stopped };
                    self.remember(&op);
                    let stale = made_for.is_some_and(|stream| stream != self.streams);
                    if stale && !matches!(op, BrowserOp::Resize { .. }) {
                        continue;
                    }
                    let request = self.request(op);
                    if let Err(message) = self.write(&mut writer, &request).await {
                        return End::Retry { message, live: true };
                    }
                }
                line = lines.recv() => {
                    let response = match line {
                        Some(Ok(response)) => response,
                        Some(Err(error)) => return End::Retry { message: error.to_string(), live: true },
                        None => return End::Retry { message: DaemonError::Eof.to_string(), live: true },
                    };
                    match response {
                        Response::BrowserFrame { seq, data, width, height, .. } => {
                            self.sink.event(BrowserEvent::Frame { seq, data, width, height });
                        }
                        Response::BrowserTabState { tab } | Response::BrowserTab { tab, .. } => {
                            self.adopt(tab);
                        }
                        Response::BrowserTabClosed { .. } => return End::TabClosed,
                        Response::BrowserEvalResult { value, .. } => {
                            self.sink.event(BrowserEvent::EvalResult { value });
                        }
                        Response::Error { code, message, .. } => {
                            self.sink.event(BrowserEvent::Notice { code, message });
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
