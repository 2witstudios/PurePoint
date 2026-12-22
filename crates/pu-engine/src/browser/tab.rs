//! One browser tab: its state as clients see it, its latest screencast frame,
//! its console, and the refs from its latest snapshot.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use pu_core::protocol::{BrowserConsoleEntry, BrowserDriver, BrowserTabInfo};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::cdp::{Cdp, CdpEvent};
use super::passkeys;

/// Console entries kept per tab; older ones are dropped.
const CONSOLE_LIMIT: usize = 500;
/// JPEG quality for screencast frames: sharp enough for text, small enough for another machine's link.
const SCREENCAST_QUALITY: u32 = 70;
/// Frames are capped at this many device pixels on a side.
const MAX_FRAME_EDGE: f64 = 3840.0;

/// One screencast frame, shared by every viewer of the tab.
#[derive(Debug)]
pub struct Frame {
    pub seq: u64,
    /// Base64 JPEG, as Chromium sent it.
    pub data: String,
    /// The CSS viewport the frame shows.
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

/// A URL without its `#fragment`: a fragment change stays in the same document.
fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(base, _)| base)
}

/// The document and URL a snapshot started on.
#[derive(Debug, Clone)]
pub struct DocumentMark {
    generation: u64,
    url: String,
}

pub struct Tab {
    pub target_id: String,
    pub session_id: String,
    info: watch::Sender<BrowserTabInfo>,
    frame: watch::Sender<Option<Arc<Frame>>>,
    closed: watch::Sender<bool>,
    frame_seq: AtomicU64,
    viewers: Mutex<usize>,
    viewport: Mutex<Viewport>,
    console: Mutex<VecDeque<BrowserConsoleEntry>>,
    refs: Mutex<HashMap<String, i64>>,
    /// Bumped on every top-level navigation, under the `refs` lock.
    document: AtomicU64,
    /// Bumped as each `navigate` starts: only the latest one may publish its URL.
    navigation: AtomicU64,
    /// The address last asked for, before redirects or client-side routing changed it.
    requested: Mutex<Option<String>>,
    /// Held while a resize is checked, applied and recorded, across every viewer
    /// stream of the tab, so the recorded viewport is the one Chromium last accepted.
    resizing: tokio::sync::Mutex<()>,
    /// Held while a snapshot is taken and its refs stored, so ref numbers are
    /// handed out in order.
    snapshotting: tokio::sync::Mutex<()>,
    /// The number the next snapshot's first ref gets.
    next_ref: AtomicU64,
    /// Bumped as each history refresh starts: only the latest may publish.
    history: Mutex<u64>,
    /// Whether the recorded viewport is known to be the one Chromium uses (false
    /// after a resize failed partway, so the next one is applied, not skipped).
    viewport_confirmed: std::sync::atomic::AtomicBool,
    /// The origin of the page whose passkey request was refused, while the
    /// notice stands.
    passkey_origin: Mutex<Option<String>>,
}

impl Tab {
    pub fn new(target_id: String, session_id: String, viewport: Viewport) -> Self {
        let info = BrowserTabInfo {
            tab_id: target_id.clone(),
            url: "about:blank".into(),
            title: String::new(),
            loading: false,
            driver: BrowserDriver::Agent,
            can_go_back: false,
            can_go_forward: false,
            width: viewport.width,
            height: viewport.height,
            opener: None,
            sign_in: false,
            passkey_refused: None,
        };
        Self {
            target_id,
            session_id,
            info: watch::Sender::new(info),
            frame: watch::Sender::new(None),
            closed: watch::Sender::new(false),
            frame_seq: AtomicU64::new(0),
            viewers: Mutex::new(0),
            viewport: Mutex::new(viewport),
            console: Mutex::default(),
            refs: Mutex::default(),
            document: AtomicU64::new(0),
            navigation: AtomicU64::new(0),
            requested: Mutex::default(),
            resizing: tokio::sync::Mutex::new(()),
            snapshotting: tokio::sync::Mutex::new(()),
            next_ref: AtomicU64::new(1),
            history: Mutex::new(0),
            viewport_confirmed: std::sync::atomic::AtomicBool::new(true),
            passkey_origin: Mutex::default(),
        }
    }

    /// Marks the tab as one of the visible sign-in window's.
    pub fn mark_sign_in(&self) {
        self.info
            .send_if_modified(|info| !std::mem::replace(&mut info.sign_in, true));
    }

    pub fn info(&self) -> BrowserTabInfo {
        self.info.borrow().clone()
    }

    pub fn subscribe_info(&self) -> watch::Receiver<BrowserTabInfo> {
        self.info.subscribe()
    }

    pub fn subscribe_frames(&self) -> watch::Receiver<Option<Arc<Frame>>> {
        self.frame.subscribe()
    }

    pub fn subscribe_closed(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    pub fn mark_closed(&self) {
        self.closed.send_replace(true);
    }

    pub fn driver(&self) -> BrowserDriver {
        self.info.borrow().driver
    }

    /// Record the agent that opened this tab (`None`: the person).
    pub fn set_opener(&self, opener: Option<String>) {
        self.info.send_if_modified(|info| {
            let changed = info.opener != opener;
            info.opener = opener;
            changed
        });
    }

    /// Record the address a navigation was asked to load (normalized).
    pub fn set_requested(&self, url: &str) {
        *self.requested.lock().unwrap_or_else(|e| e.into_inner()) = Some(url.to_string());
    }

    /// The tab was last asked to load `url`, or shows it now (a normalized address, ignoring
    /// a trailing slash). Matching the request survives redirects and route changes.
    pub fn shows(&self, url: &str) -> bool {
        let same = |a: &str| a.trim_end_matches('/') == url.trim_end_matches('/');
        let requested = self.requested.lock().unwrap_or_else(|e| e.into_inner());
        requested.as_deref().is_some_and(same) || same(&self.info.borrow().url)
    }

    pub fn set_driver(&self, driver: BrowserDriver) {
        self.info.send_if_modified(|info| {
            let changed = info.driver != driver;
            info.driver = driver;
            changed
        });
    }

    pub fn viewport(&self) -> Viewport {
        *self.viewport.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_viewport(&self, viewport: Viewport) {
        self.viewport_confirmed.store(true, Ordering::SeqCst);
        *self.viewport.lock().unwrap_or_else(|e| e.into_inner()) = viewport;
        self.info.send_if_modified(|info| {
            let changed = info.width != viewport.width || info.height != viewport.height;
            info.width = viewport.width;
            info.height = viewport.height;
            changed
        });
    }

    pub fn begin_history_refresh(&self) -> u64 {
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        *history += 1;
        *history
    }

    /// `set_history` for refresh `revision`, ignored once a later refresh started.
    /// Checked and published under the lock a refresh starts under, so a newer
    /// refresh can never start between an older one's check and its publication.
    pub fn set_history_for(&self, revision: u64, can_go_back: bool, can_go_forward: bool) {
        let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        if *history == revision {
            self.set_history(can_go_back, can_go_forward);
        }
    }

    /// Whether `viewport` is what Chromium is known to use now.
    pub fn viewport_is(&self, viewport: Viewport) -> bool {
        self.viewport_confirmed.load(Ordering::SeqCst) && self.viewport() == viewport
    }

    /// A resize failed partway: Chromium's viewport is unknown until the next one.
    pub fn viewport_unknown(&self) {
        self.viewport_confirmed.store(false, Ordering::SeqCst);
    }

    pub fn set_history(&self, can_go_back: bool, can_go_forward: bool) {
        self.info.send_if_modified(|info| {
            let changed = info.can_go_back != can_go_back || info.can_go_forward != can_go_forward;
            info.can_go_back = can_go_back;
            info.can_go_forward = can_go_forward;
            changed
        });
    }

    /// Publishes the page's URL and title. Held under the refs lock, so a snapshot
    /// commit never sees the URL change halfway (see `store_refs_for`).
    ///
    /// A URL for another document (a `navigate`'s own report or `targetInfoChanged`,
    /// which can arrive before `frameNavigated` reaches the event pump) also drops
    /// the refs, so a click can never send the old page's node ids to the new one.
    pub fn set_page(&self, url: Option<&str>, title: Option<&str>) {
        let mut refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        self.set_page_locked(&mut refs, url, title);
    }

    fn set_page_locked(
        &self,
        refs: &mut HashMap<String, i64>,
        url: Option<&str>,
        title: Option<&str>,
    ) {
        if let Some(url) = url
            && without_fragment(url) != without_fragment(&self.info.borrow().url)
        {
            refs.clear();
        }
        self.publish_page(url, title);
    }

    fn publish_page(&self, url: Option<&str>, title: Option<&str>) {
        self.info.send_if_modified(|info| {
            let mut changed = false;
            if let Some(url) = url.filter(|u| *u != info.url) {
                info.url = url.to_string();
                changed = true;
            }
            if let Some(title) = title.filter(|t| *t != info.title) {
                info.title = title.to_string();
                changed = true;
            }
            changed
        });
    }

    fn set_loading(&self, loading: bool) {
        self.info.send_if_modified(|info| {
            let changed = info.loading != loading;
            info.loading = loading;
            changed
        });
    }

    pub fn store_refs(&self, refs: HashMap<String, i64>) {
        *self.refs.lock().unwrap_or_else(|e| e.into_inner()) = refs;
    }

    /// Which document the page shows, and at what URL, as a snapshot starts.
    pub fn document_mark(&self) -> DocumentMark {
        let _refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        DocumentMark {
            generation: self.document.load(Ordering::SeqCst),
            url: self.info.borrow().url.clone(),
        }
    }

    /// Stores a snapshot's refs if the page is still the document and URL in
    /// `mark`, and returns the tab as it is at that moment. A new document bumps
    /// the generation; the URL check also catches a URL published before the
    /// browser's `frameNavigated` reached the event pump (a navigate's own
    /// report, `targetInfoChanged`). Every URL change holds the refs lock, so the
    /// refs and the page info a snapshot returns always match.
    pub fn store_refs_for(
        &self,
        mark: &DocumentMark,
        refs: HashMap<String, i64>,
    ) -> Option<BrowserTabInfo> {
        let mut current = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        let info = self.info();
        if self.document.load(Ordering::SeqCst) != mark.generation || info.url != mark.url {
            return None;
        }
        *current = refs;
        Some(info)
    }

    /// A new document at `url`: under the refs lock, earlier snapshots become
    /// stale, the old refs go, and only then is the new page published.
    fn new_document(&self, url: Option<&str>) {
        let mut refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        self.document.fetch_add(1, Ordering::SeqCst);
        refs.clear();
        self.publish_page(url, None);
        drop(refs);
        if let Some(url) = url {
            self.end_passkey_notice_off(url);
        }
    }

    /// Records a passkey request the page's script refused, for the panes.
    fn passkey_refused(&self, refused: passkeys::Refused) {
        let verb = if refused.kind == "create" {
            "create a passkey"
        } else {
            "sign in with a passkey"
        };
        self.log(
            "warning",
            format!(
                "{} asked to {verb}; refused: passkeys are not available in the PurePoint browser",
                refused.site
            ),
        );
        let origin = if refused.origin.is_empty() {
            passkeys::origin_of(&self.info.borrow().url).to_string()
        } else {
            refused.origin
        };
        *self
            .passkey_origin
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(origin);
        self.info.send_if_modified(|info| {
            let changed = info.passkey_refused.as_deref() != Some(refused.site.as_str());
            info.passkey_refused = Some(refused.site);
            changed
        });
    }

    /// Ends the passkey notice once the tab shows a page of another site.
    fn end_passkey_notice_off(&self, url: &str) {
        let mut origin = self
            .passkey_origin
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if origin
            .as_deref()
            .is_none_or(|origin| origin == passkeys::origin_of(url))
        {
            return;
        }
        *origin = None;
        self.info
            .send_if_modified(|info| info.passkey_refused.take().is_some());
    }

    pub fn resolve_ref(&self, reference: &str) -> Option<i64> {
        self.resolve_ref_on_page(reference).map(|(node, _)| node)
    }

    /// A ref's node and the page it belongs to, read together: an action on the
    /// node must check `is_on(&mark)` before acting, since the tab may navigate
    /// while the action is underway.
    pub fn resolve_ref_on_page(&self, reference: &str) -> Option<(i64, DocumentMark)> {
        let reference = reference
            .trim()
            .trim_matches(|c| c == '[' || c == ']')
            .trim_start_matches('@');
        let reference = reference.strip_prefix("ref=").unwrap_or(reference);
        let refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        let node = refs.get(reference).copied()?;
        Some((
            node,
            DocumentMark {
                generation: self.document.load(Ordering::SeqCst),
                url: self.info.borrow().url.clone(),
            },
        ))
    }

    /// Whether the tab still shows the document and URL in `mark`.
    pub fn is_on(&self, mark: &DocumentMark) -> bool {
        let _refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        self.document.load(Ordering::SeqCst) == mark.generation
            && self.info.borrow().url == mark.url
    }

    /// Starts a navigation; its URL reports go through `set_page_for`.
    pub fn begin_navigation(&self) -> u64 {
        self.navigation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// `set_page` for navigation `revision`, ignored once a later navigation has
    /// started: an older navigation's late report must not overwrite the current URL.
    pub fn set_page_for(&self, revision: u64, url: Option<&str>, title: Option<&str>) {
        let mut refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        if self.navigation.load(Ordering::SeqCst) != revision {
            return;
        }
        self.set_page_locked(&mut refs, url, title);
    }

    /// Serializes this tab's snapshots; with the guard held, `next_ref` is this
    /// snapshot's first number and `advance_refs` reserves the ones it used.
    pub async fn lock_snapshot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.snapshotting.lock().await
    }

    pub fn next_ref(&self) -> usize {
        self.next_ref.load(Ordering::SeqCst) as usize
    }

    pub fn advance_refs(&self, used: usize) {
        self.next_ref.fetch_add(used as u64, Ordering::SeqCst);
    }

    /// Serializes this tab's resizes (see the `resizing` field).
    pub async fn lock_resize(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.resizing.lock().await
    }

    pub fn console(&self, clear: bool) -> Vec<BrowserConsoleEntry> {
        let mut console = self.console.lock().unwrap_or_else(|e| e.into_inner());
        let entries = console.iter().cloned().collect();
        if clear {
            console.clear();
        }
        entries
    }

    fn log(&self, level: &str, text: String) {
        let mut console = self.console.lock().unwrap_or_else(|e| e.into_inner());
        if console.len() >= CONSOLE_LIMIT {
            console.pop_front();
        }
        console.push_back(BrowserConsoleEntry {
            level: level.to_string(),
            text,
            timestamp_ms: now_ms(),
        });
    }

    // --- Viewers ---

    /// Counts a viewer in, starting the screencast for the first.
    pub fn add_viewer(&self, cdp: &Cdp) {
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        *viewers += 1;
        if *viewers == 1 {
            self.start_screencast(cdp);
        }
    }

    /// Counts a viewer out, stopping the screencast after the last.
    pub fn remove_viewer(&self, cdp: &Cdp) {
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        *viewers = viewers.saturating_sub(1);
        if *viewers == 0 {
            cdp.send(Some(&self.session_id), "Page.stopScreencast", json!({}));
            // The last frame of the ended cast is stale by the time anyone attaches
            // again: the next viewer waits for the new cast's first frame instead.
            self.frame.send_replace(None);
            // Control belongs to a person at a pane: with no pane left, agents resume.
            self.set_driver(BrowserDriver::Agent);
        }
    }

    /// Hands the tab to the person at a pane, if a pane is watching it. Checked and
    /// set under the viewer count's lock, so the last viewer leaving (which hands the
    /// tab back to agents) cannot slip between the check and the change.
    pub fn take_control(&self) -> bool {
        let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        if *viewers == 0 {
            return false;
        }
        self.set_driver(BrowserDriver::Human);
        true
    }

    pub fn has_viewers(&self) -> bool {
        *self.viewers.lock().unwrap_or_else(|e| e.into_inner()) > 0
    }

    pub fn start_screencast(&self, cdp: &Cdp) {
        let viewport = self.viewport();
        let max_width = (f64::from(viewport.width) * viewport.scale).min(MAX_FRAME_EDGE);
        let max_height = (f64::from(viewport.height) * viewport.scale).min(MAX_FRAME_EDGE);
        cdp.send(
            Some(&self.session_id),
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": SCREENCAST_QUALITY,
                "maxWidth": max_width.round() as u32,
                "maxHeight": max_height.round() as u32,
                "everyNthFrame": 1,
            }),
        );
    }

    // --- Events ---

    /// Applies one event for this tab's session. Returns true when the main
    /// frame finished loading, so the caller can refresh history.
    pub fn on_event(&self, event: &CdpEvent, cdp: &Cdp) -> bool {
        let params = &event.params;
        match event.method.as_str() {
            "Page.screencastFrame" => {
                // Ack at once: the newest frame always replaces an undrawn one,
                // so a slow viewer only skips frames and never stalls the page.
                if let Some(id) = params.get("sessionId") {
                    cdp.send(
                        Some(&self.session_id),
                        "Page.screencastFrameAck",
                        json!({ "sessionId": id }),
                    );
                }
                let Some(data) = params.get("data").and_then(Value::as_str) else {
                    return false;
                };
                // A frame of a cast that ended (its last viewer left) arriving late must
                // not become the cached frame a later viewer is shown first. Checked and
                // published under the viewers lock, which `remove_viewer` holds while it
                // clears the cache, so the two can never interleave.
                let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
                if *viewers == 0 {
                    return false;
                }
                let metadata = params.get("metadata");
                let viewport = self.viewport();
                let dim = |key: &str, fallback: u32| {
                    metadata
                        .and_then(|m| m.get(key))
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::from(fallback))
                };
                let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
                self.frame.send_replace(Some(Arc::new(Frame {
                    seq,
                    data: data.to_string(),
                    width: dim("deviceWidth", viewport.width),
                    height: dim("deviceHeight", viewport.height),
                })));
            }
            "Page.frameStartedLoading" if self.is_main_frame(params) => self.set_loading(true),
            "Page.frameStoppedLoading" if self.is_main_frame(params) => {
                self.set_loading(false);
                return true;
            }
            "Page.frameNavigated" => {
                let frame = params.get("frame");
                let top = frame.is_some_and(|f| f.get("parentId").is_none());
                if top {
                    let url = frame.and_then(|f| f.get("url")).and_then(Value::as_str);
                    // Old refs point into the previous document.
                    self.new_document(url);
                }
            }
            "Page.navigatedWithinDocument" if self.is_main_frame(params) => {
                self.set_page(params.get("url").and_then(Value::as_str), None);
                return true;
            }
            "Runtime.consoleAPICalled" => {
                let level = params.get("type").and_then(Value::as_str).unwrap_or("log");
                let level = if level == "warn" { "warning" } else { level };
                let text = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .map(remote_object_text)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                self.log(level, text);
            }
            "Runtime.exceptionThrown" => {
                let details = params.get("exceptionDetails");
                let text = details
                    .and_then(|d| d.get("exception"))
                    .and_then(|e| e.get("description"))
                    .and_then(Value::as_str)
                    .or_else(|| details.and_then(|d| d.get("text")).and_then(Value::as_str))
                    .unwrap_or("uncaught exception");
                self.log("exception", text.to_string());
            }
            "Runtime.bindingCalled" => {
                if let Some(refused) = passkeys::refused(params) {
                    self.passkey_refused(refused);
                }
            }
            "Page.javascriptDialogOpening" => {
                // A dialog blocks the page for everyone; accept it and record it,
                // so agents and viewers are never stuck behind one.
                let kind = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("alert");
                let message = params.get("message").and_then(Value::as_str).unwrap_or("");
                self.log("dialog", format!("{kind}: {message} (accepted)"));
                cdp.send(
                    Some(&self.session_id),
                    "Page.handleJavaScriptDialog",
                    json!({ "accept": true }),
                );
            }
            _ => {}
        }
        false
    }

    fn is_main_frame(&self, params: &Value) -> bool {
        params.get("frameId").and_then(Value::as_str) == Some(self.target_id.as_str())
    }
}

/// A console argument as text: strings bare, other values as Chromium describes them.
fn remote_object_text(object: &Value) -> String {
    match object.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => object
            .get("description")
            .and_then(Value::as_str)
            .or_else(|| object.get("type").and_then(Value::as_str))
            .unwrap_or("")
            .to_string(),
        Some(other) => other.to_string(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn tab() -> Tab {
        Tab::new(
            "T1".into(),
            "S1".into(),
            Viewport {
                width: 800,
                height: 600,
                scale: 2.0,
            },
        )
    }

    fn event(method: &str, params: Value) -> CdpEvent {
        CdpEvent {
            method: method.into(),
            params,
            session_id: Some("S1".into()),
        }
    }

    fn cdp() -> Arc<Cdp> {
        let (client_out, _browser_in) = duplex(1 << 16);
        let (_browser_out, client_in) = duplex(1 << 16);
        Cdp::start(client_in, client_out)
    }

    #[tokio::test]
    async fn given_screencast_frames_should_keep_only_the_newest_numbered_in_order() {
        let tab = tab();
        let cdp = cdp();
        tab.add_viewer(&cdp);
        let frames = tab.subscribe_frames();
        for data in ["AAA", "BBB"] {
            tab.on_event(
                &event(
                    "Page.screencastFrame",
                    json!({"data": data, "sessionId": 1, "metadata": {"deviceWidth": 800, "deviceHeight": 600}}),
                ),
                &cdp,
            );
        }
        let latest = frames.borrow().clone().unwrap();
        assert_eq!((latest.seq, latest.data.as_str()), (2, "BBB"));
        assert_eq!((latest.width, latest.height), (800.0, 600.0));
    }

    #[tokio::test]
    async fn given_main_frame_loading_events_should_track_loading_and_report_the_stop() {
        let tab = tab();
        let cdp = cdp();
        assert!(!tab.on_event(
            &event("Page.frameStartedLoading", json!({"frameId": "T1"})),
            &cdp
        ));
        assert!(tab.info().loading);
        // A subframe never changes the tab's loading state.
        assert!(!tab.on_event(
            &event("Page.frameStoppedLoading", json!({"frameId": "X"})),
            &cdp
        ));
        assert!(tab.info().loading);
        assert!(tab.on_event(
            &event("Page.frameStoppedLoading", json!({"frameId": "T1"})),
            &cdp
        ));
        assert!(!tab.info().loading);
    }

    #[tokio::test]
    async fn given_a_top_level_navigation_should_update_the_url_and_drop_old_refs() {
        let tab = tab();
        let cdp = cdp();
        tab.store_refs(HashMap::from([("e1".to_string(), 5)]));
        tab.on_event(
            &event(
                "Page.frameNavigated",
                json!({"frame": {"id": "F2", "parentId": "T1", "url": "http://ad"}}),
            ),
            &cdp,
        );
        assert_eq!(tab.resolve_ref("e1"), Some(5));
        tab.on_event(
            &event(
                "Page.frameNavigated",
                json!({"frame": {"id": "T1", "url": "http://localhost:3000/"}}),
            ),
            &cdp,
        );
        assert_eq!(tab.info().url, "http://localhost:3000/");
        assert_eq!(tab.resolve_ref("e1"), None);
    }

    #[tokio::test]
    async fn given_console_messages_exceptions_and_dialogs_should_record_them() {
        let tab = tab();
        let cdp = cdp();
        tab.on_event(
            &event(
                "Runtime.consoleAPICalled",
                json!({"type": "warn", "args": [{"type": "string", "value": "low"}, {"type": "number", "value": 3}]}),
            ),
            &cdp,
        );
        tab.on_event(
            &event(
                "Runtime.exceptionThrown",
                json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": "TypeError: x is undefined"}}}),
            ),
            &cdp,
        );
        tab.on_event(
            &event(
                "Page.javascriptDialogOpening",
                json!({"type": "confirm", "message": "Leave?"}),
            ),
            &cdp,
        );
        let entries = tab.console(true);
        let summary: Vec<(&str, &str)> = entries
            .iter()
            .map(|e| (e.level.as_str(), e.text.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("warning", "low 3"),
                ("exception", "TypeError: x is undefined"),
                ("dialog", "confirm: Leave? (accepted)"),
            ]
        );
        assert!(tab.console(false).is_empty());
    }

    #[tokio::test]
    async fn given_a_navigation_during_a_snapshot_should_refuse_its_refs() {
        let tab = tab();
        let cdp = cdp();
        let mark = tab.document_mark();
        tab.on_event(
            &event(
                "Page.frameNavigated",
                json!({"frame": {"id": "T1", "url": "http://b/"}}),
            ),
            &cdp,
        );
        assert!(
            tab.store_refs_for(&mark, HashMap::from([("e1".to_string(), 1)]))
                .is_none()
        );
        assert_eq!(tab.resolve_ref("e1"), None);
        // A snapshot of the new page returns its refs with the new page's info.
        let info = tab
            .store_refs_for(&tab.document_mark(), HashMap::from([("e1".to_string(), 1)]))
            .expect("current generation");
        assert_eq!(info.url, "http://b/");
        assert_eq!(tab.resolve_ref("e1"), Some(1));
    }

    #[test]
    fn given_navigations_racing_snapshots_should_never_pair_refs_with_another_page() {
        // Generation n is page `p{n}`. A snapshot commit that succeeds for generation
        // n must return page p{n}, however the navigation thread interleaves.
        let tab = Arc::new(tab());
        let navigator = {
            let tab = tab.clone();
            std::thread::spawn(move || {
                for n in 1..=5000u64 {
                    tab.new_document(Some(&format!("http://p{n}/")));
                }
            })
        };
        while !navigator.is_finished() {
            let mark = tab.document_mark();
            if let Some(info) = tab.store_refs_for(&mark, HashMap::new())
                && mark.generation > 0
            {
                assert_eq!(info.url, format!("http://p{}/", mark.generation));
            }
        }
        navigator.join().unwrap();
    }

    #[test]
    fn given_the_url_published_before_frame_navigated_should_refuse_the_snapshot() {
        // `navigate` (or `targetInfoChanged`) can publish the new URL while the
        // event pump has not yet handled `frameNavigated`: the generation is still
        // the old page's, but a snapshot of page A must not come back as page B.
        let tab = tab();
        tab.set_page(Some("http://a/"), None);
        let mark = tab.document_mark();
        tab.set_page(Some("http://b/"), None);
        assert!(
            tab.store_refs_for(&mark, HashMap::from([("e1".to_string(), 1)]))
                .is_none()
        );
        assert_eq!(tab.resolve_ref("e1"), None);
    }

    #[test]
    fn given_another_documents_url_before_frame_navigated_should_drop_the_old_refs() {
        let tab = tab();
        tab.set_page(Some("http://a/"), None);
        let mark = tab.document_mark();
        tab.store_refs_for(&mark, HashMap::from([("e1".to_string(), 7)]))
            .expect("same page");
        // A fragment or a title stays on the same document: its refs still resolve.
        tab.set_page(Some("http://a/#section"), Some("A"));
        assert_eq!(tab.resolve_ref("e1"), Some(7));
        // `navigate` publishes page B while the pump has not seen `frameNavigated`.
        tab.set_page(Some("http://b/"), None);
        assert_eq!(tab.resolve_ref("e1"), None);
    }

    #[test]
    fn given_a_resolved_ref_should_know_when_the_tab_left_its_page() {
        let tab = tab();
        tab.set_page(Some("http://a/"), None);
        let mark = tab.document_mark();
        tab.store_refs_for(&mark, HashMap::from([("e1".to_string(), 7)]))
            .expect("same page");
        let (node, page) = tab.resolve_ref_on_page("e1").expect("stored");
        assert_eq!(node, 7);
        assert!(tab.is_on(&page));
        // A new document (or another page's URL) means coordinates from `page` are stale.
        tab.new_document(Some("http://b/"));
        assert!(!tab.is_on(&page));
    }

    #[test]
    fn given_an_older_navigation_reporting_late_should_keep_the_newer_url() {
        let tab = tab();
        let first = tab.begin_navigation();
        let second = tab.begin_navigation();
        tab.set_page_for(second, Some("http://b/"), None);
        // The first navigation's report arrives after the second one's.
        tab.set_page_for(first, Some("http://a/"), None);
        assert_eq!(tab.info().url, "http://b/");
        // The browser's own reports (events) still apply.
        tab.set_page(Some("http://c/"), None);
        assert_eq!(tab.info().url, "http://c/");
    }

    #[test]
    fn given_url_reports_racing_snapshots_should_never_pair_refs_with_another_url() {
        // Page A's outline is committed only while the tab still reports A.
        let tab = Arc::new(tab());
        tab.set_page(Some("http://a/"), None);
        let reporter = {
            let tab = tab.clone();
            std::thread::spawn(move || {
                for n in 0..5000u64 {
                    let url = if n % 2 == 0 { "http://b/" } else { "http://a/" };
                    tab.set_page(Some(url), None);
                }
            })
        };
        while !reporter.is_finished() {
            let mark = tab.document_mark();
            if let Some(info) = tab.store_refs_for(&mark, HashMap::new()) {
                assert_eq!(info.url, mark.url);
            }
        }
        reporter.join().unwrap();
    }

    #[tokio::test]
    async fn given_the_last_viewer_leaves_should_hand_the_tab_back_to_agents() {
        let tab = tab();
        let cdp = cdp();
        tab.add_viewer(&cdp);
        tab.add_viewer(&cdp);
        tab.set_driver(BrowserDriver::Human);
        tab.remove_viewer(&cdp);
        assert_eq!(tab.driver(), BrowserDriver::Human);
        tab.remove_viewer(&cdp);
        assert_eq!(tab.driver(), BrowserDriver::Agent);
    }

    #[tokio::test]
    async fn given_no_viewer_should_refuse_control_and_never_outlive_the_last_viewer() {
        let tab = tab();
        let cdp = cdp();
        assert!(!tab.take_control());
        assert_eq!(tab.driver(), BrowserDriver::Agent);
        tab.add_viewer(&cdp);
        assert!(tab.take_control());
        assert_eq!(tab.driver(), BrowserDriver::Human);
        tab.remove_viewer(&cdp);
        assert_eq!(tab.driver(), BrowserDriver::Agent);
        // A take-over racing the last viewer's departure: whichever lands first, a
        // tab with no viewer always ends with agents.
        for round in 0..500 {
            tab.add_viewer(&cdp);
            std::thread::scope(|scope| {
                scope.spawn(|| tab.take_control());
                scope.spawn(|| tab.remove_viewer(&cdp));
            });
            assert!(!tab.has_viewers());
            assert_eq!(tab.driver(), BrowserDriver::Agent, "round {round}");
        }
    }

    #[tokio::test]
    async fn given_the_last_viewer_leaves_should_drop_the_cached_frame_and_late_frames() {
        let tab = tab();
        let cdp = cdp();
        let frame = |data: &str| {
            event(
                "Page.screencastFrame",
                json!({"data": data, "sessionId": 1, "metadata": {"deviceWidth": 800, "deviceHeight": 600}}),
            )
        };
        tab.add_viewer(&cdp);
        tab.on_event(&frame("AAA"), &cdp);
        assert!(tab.subscribe_frames().borrow().is_some());
        tab.remove_viewer(&cdp);
        assert!(tab.subscribe_frames().borrow().is_none());
        // A frame of the ended cast arriving late is not cached for the next viewer.
        tab.on_event(&frame("LATE"), &cdp);
        assert!(tab.subscribe_frames().borrow().is_none());
    }

    #[test]
    fn given_an_older_history_refresh_replying_late_should_keep_the_newer_state() {
        let tab = tab();
        let older = tab.begin_history_refresh();
        let newer = tab.begin_history_refresh();
        tab.set_history_for(newer, true, false);
        tab.set_history_for(older, false, true);
        let info = tab.info();
        assert!(info.can_go_back && !info.can_go_forward);
    }

    #[test]
    fn given_a_resize_that_failed_partway_should_not_skip_the_recorded_size() {
        let tab = tab();
        let size = Viewport {
            width: 800,
            height: 600,
            scale: 2.0,
        };
        tab.set_viewport(size);
        assert!(tab.viewport_is(size));
        tab.viewport_unknown();
        assert!(!tab.viewport_is(size));
        tab.set_viewport(size);
        assert!(tab.viewport_is(size));
    }

    #[test]
    fn given_ref_spellings_should_resolve_the_same_element() {
        let tab = tab();
        tab.store_refs(HashMap::from([("e3".to_string(), 42)]));
        for spelling in ["e3", "@e3", "ref=e3", "[ref=e3]", " e3 "] {
            assert_eq!(tab.resolve_ref(spelling), Some(42), "{spelling}");
        }
        assert_eq!(tab.resolve_ref("e4"), None);
    }

    #[test]
    fn given_a_driver_or_viewport_change_should_publish_it() {
        let tab = tab();
        let mut info = tab.subscribe_info();
        info.mark_unchanged();
        tab.set_driver(BrowserDriver::Human);
        assert!(info.has_changed().unwrap());
        assert_eq!(info.borrow_and_update().driver, BrowserDriver::Human);
        tab.set_viewport(Viewport {
            width: 1024,
            height: 700,
            scale: 1.0,
        });
        assert_eq!((tab.info().width, tab.info().height), (1024, 700));
    }
}
