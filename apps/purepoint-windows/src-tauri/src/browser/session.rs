//! Port of `State/BrowserSession.swift`'s stream half: one browser pane's live view of one of
//! the project's tabs in its machine's browser.
//!
//! The browser runs on the project's daemon's machine (this PC's daemon, or a machine's over the
//! virtual machine socket: the session is handed that daemon's [`DaemonClient`], exactly as a terminal's
//! attach session is). A session holds one `browser_attach` stream, forwards what the daemon
//! streams to a [`BrowserSink`], and writes the pane's ops on the same connection.
//!
//! The attach loop is the one every live pane shares (`crate::viewer::stream`): retries,
//! stale input, size replay and stalled writes. What is the browser's own follows the Swift
//! `run()`/`attachOnce()`:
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

use crate::daemon::client::DaemonClient;
pub use crate::viewer::stream::{FAST_RETRIES, STABLE_AFTER, WRITE_TIMEOUT, retry_delay};
use crate::viewer::stream::{Step, Stream, Timing, Viewer, passes};
#[cfg(test)]
use tokio::sync::mpsc;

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
        let timing = Timing::default();
        Self {
            project_root: project_root.into(),
            tab_id,
            url,
            fast_delay: timing.fast_delay,
            slow_delay: timing.slow_delay,
            attach_timeout: timing.attach_timeout,
            write_timeout: timing.write_timeout,
            stable_after: timing.stable_after,
        }
    }

    fn timing(&self) -> Timing {
        Timing {
            fast_delay: self.fast_delay,
            slow_delay: self.slow_delay,
            attach_timeout: self.attach_timeout,
            write_timeout: self.write_timeout,
            stable_after: self.stable_after,
        }
    }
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

fn failed(code: String, message: String) -> BrowserEvent {
    let message = describe(&code, &message);
    BrowserEvent::Failed { code, message }
}

/// A running browser session. Dropping it closes the connection.
pub struct BrowserSession(Stream<BrowserViewer>);

impl BrowserSession {
    /// Start streaming on the current Tokio runtime.
    pub fn start(
        client: DaemonClient,
        options: BrowserOptions,
        sink: Arc<dyn BrowserSink>,
    ) -> Self {
        let viewer = BrowserViewer {
            project_root: options.project_root.clone(),
            tab_id: options.tab_id.clone(),
            last_url: options.url.clone(),
        };
        let sink = Arc::new(move |event| sink.event(event));
        Self(Stream::start(client, viewer, options.timing(), sink))
    }

    /// An op on the session's tab (a `None` tab id means it). Dropped while the stream is
    /// down, except `resize`, which is kept for the next attach.
    pub fn send(&self, op: BrowserOp) {
        self.0.send(op);
    }

    /// An op made for live stream `stream` (counted from 1, one per `Live` event). It is
    /// dropped if another stream is live by the time it is written, so a late ack or
    /// input from before a reconnect never reaches the replacement stream. A `resize`
    /// still applies: only the newest size matters.
    pub fn send_on(&self, op: BrowserOp, stream: u64) {
        self.0.send_on(op, stream);
    }
}

struct BrowserViewer {
    project_root: String,
    tab_id: Option<String>,
    last_url: Option<String>,
}

impl BrowserViewer {
    /// Swift `adopt`: the tab the stream shows, and its last real page.
    fn adopt(&mut self, tab: BrowserTabInfo) -> BrowserEvent {
        self.tab_id = Some(tab.tab_id.clone());
        if tab.url != "about:blank" {
            self.last_url = Some(tab.url.clone());
        }
        BrowserEvent::Tab { tab }
    }

    fn browser(&self, op: BrowserOp) -> Request {
        Request::Browser {
            project_root: self.project_root.clone(),
            op,
        }
    }
}

impl Viewer for BrowserViewer {
    type Op = BrowserOp;
    type Event = BrowserEvent;

    async fn prepare(&mut self, client: &DaemonClient) -> Step<BrowserEvent> {
        if self.tab_id.is_some() {
            return Step::Go(Vec::new());
        }
        // The person's own pane: no opener, so it always gets a tab of its own.
        let open = self.browser(BrowserOp::Open {
            url: self.last_url.clone(),
            opener: None,
        });
        match client.request(&open).await {
            Ok(Response::BrowserTab { tab, .. }) => Step::Go(vec![self.adopt(tab)]),
            Ok(Response::Error { code, message, .. }) => Step::End(failed(code, message)),
            Ok(_) => Step::Retry("Unexpected reply from the daemon".into()),
            Err(error) => Step::Retry(error.to_string()),
        }
    }

    fn attach(&self) -> Request {
        Request::BrowserAttach {
            project_root: self.project_root.clone(),
            tab_id: self.tab_id.clone(),
        }
    }

    fn attached(&mut self, first: Response) -> Step<BrowserEvent> {
        match first {
            Response::BrowserAttached { tab } => Step::Go(vec![self.adopt(tab)]),
            Response::BrowserTabClosed { .. } => Step::End(BrowserEvent::Closed),
            Response::Error { code, .. } if is_lost_tab(&code) => {
                // The tab is gone (browser or daemon restarted): open a new one on its last page.
                self.tab_id = None;
                Step::Retry("Reopening the tab".into())
            }
            Response::Error { message, code, .. } if passes(&code) => Step::Retry(message),
            Response::Error { code, message, .. } => Step::End(failed(code, message)),
            _ => Step::Retry("Unexpected reply from the daemon".into()),
        }
    }

    fn line(&mut self, response: Response) -> Step<BrowserEvent> {
        let event = match response {
            Response::BrowserFrame {
                seq,
                data,
                width,
                height,
                ..
            } => BrowserEvent::Frame {
                seq,
                data,
                width,
                height,
            },
            Response::BrowserTabState { tab } | Response::BrowserTab { tab, .. } => self.adopt(tab),
            Response::BrowserTabClosed { .. } => return Step::End(BrowserEvent::Closed),
            Response::BrowserEvalResult { value, .. } => BrowserEvent::EvalResult { value },
            Response::Error { code, message, .. } => BrowserEvent::Notice { code, message },
            _ => return Step::Go(Vec::new()),
        };
        Step::Go(vec![event])
    }

    fn request(&self, op: BrowserOp) -> Request {
        self.browser(op)
    }

    fn is_resize(op: &BrowserOp) -> bool {
        matches!(op, BrowserOp::Resize { .. })
    }

    fn live() -> BrowserEvent {
        BrowserEvent::Live
    }

    fn retrying(attempt: u32, delay_ms: u64, message: String) -> BrowserEvent {
        BrowserEvent::Retrying {
            attempt,
            delay_ms,
            message,
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
