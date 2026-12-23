//! One browser tab: its project, its state as clients see it, its latest screencast
//! frame, its console, and the refs from its latest snapshot.
//!
//! A tab outlives the Chromium page that shows it. Signing in restarts the browser, so
//! each tab lets go of its page, waits, and gets a new one ([`Tab::bind`]) under the
//! same id: a pane's stream and an agent's tab id stay good throughout.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use pu_core::protocol::{
    BrowserConsoleEntry, BrowserDriver, BrowserSignInNeeded, BrowserSignInReason, BrowserTabInfo,
};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::cdp::{Cdp, CdpError, CdpEvent};
use super::{google, passkeys};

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

/// How many times in a row a wrong-sized frame gets the page's size sent again. Past that
/// the frames are shown as they come: a stretched page is better than a blank one.
const SIZE_RESTORES: u32 = 3;

/// What an event leaves for the browser to do ([`Tab::on_event`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUp {
    None,
    /// The main frame finished loading.
    RefreshHistory,
    /// Chromium drew the page at another size than the tab's.
    RestoreSize,
}

/// The document and URL a snapshot started on.
#[derive(Debug, Clone)]
pub struct DocumentMark {
    generation: u64,
    url: String,
}

/// The Chromium page behind a tab: its target and session on one browser's DevTools pipe.
pub struct Page {
    pub cdp: Arc<Cdp>,
    pub target_id: String,
    pub session_id: String,
    /// In the sign-in window, where a person at this machine may be typing.
    pub window: bool,
}

impl Page {
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.cdp.call(Some(&self.session_id), method, params).await
    }

    pub fn send(&self, method: &str, params: Value) {
        self.cdp.send(Some(&self.session_id), method, params);
    }

    fn is_main_frame(&self, params: &Value) -> bool {
        // The main frame's id is the target's.
        params.get("frameId").and_then(Value::as_str) == Some(self.target_id.as_str())
    }
}

/// Whether the page is kept visible and drawing behind other tabs ([`Tab::wake`]).
struct Attention {
    used: tokio::time::Instant,
    awake: bool,
}

pub struct Tab {
    /// The daemon's own id for the tab, not Chromium's: it stays the same when a
    /// restarted browser shows the tab on a new target.
    pub id: String,
    /// The project it belongs to. No other project can see or use it.
    pub project: String,
    /// The page showing the tab; none while it waits for a sign-in to finish.
    page: Mutex<Option<Arc<Page>>>,
    /// Someone holds this tab's id (a pane, an agent), so it comes back after a sign-in
    /// even if its page in the window was closed. False for the window's own extra tabs.
    kept: AtomicBool,
    /// Someone closed it during a sign-in, and was refused: it closes when the sign-in
    /// ends, unless it is used again before ([`Tab::use_now`]).
    close_wanted: AtomicBool,
    attention: Mutex<Attention>,
    /// The page has just been replaced and has loaded nothing yet: the new page's
    /// `about:blank` must not pass for the tab's address.
    reopening: AtomicBool,
    /// The last page that was not one of Google's account pages: where a Google sign-in
    /// started from.
    before_google: Mutex<Option<String>>,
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
    viewport_confirmed: AtomicBool,
    /// Wrong-sized frames since the last right one, each answered by one size restore.
    misfits: AtomicU32,
}

impl Tab {
    /// A tab of `project`, with no page yet.
    pub fn new(project: String, viewport: Viewport) -> Self {
        let id = pu_core::id::session_id();
        let info = BrowserTabInfo {
            tab_id: id.clone(),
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
            sign_in_owner: false,
            sign_in_needed: None,
        };
        Self {
            id,
            project,
            page: Mutex::default(),
            kept: AtomicBool::new(true),
            close_wanted: AtomicBool::new(false),
            attention: Mutex::new(Attention {
                used: tokio::time::Instant::now(),
                awake: false,
            }),
            reopening: AtomicBool::new(false),
            before_google: Mutex::default(),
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
            viewport_confirmed: AtomicBool::new(true),
            misfits: AtomicU32::new(0),
        }
    }

    /// The page showing the tab, if it has one now.
    pub fn page(&self) -> Option<Arc<Page>> {
        self.page.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether the tab's page is on `cdp`'s browser.
    pub fn is_on_browser(&self, cdp: &Arc<Cdp>) -> bool {
        self.page().is_some_and(|page| Arc::ptr_eq(&page.cdp, cdp))
    }

    /// Shows the tab on `page` from now on. Viewers already watching keep their stream,
    /// and get the new page's frames after [`Tab::resume_screencast`].
    pub fn bind(&self, page: Arc<Page>) {
        self.reopening.store(true, Ordering::SeqCst);
        self.viewport_unknown();
        self.misfits.store(0, Ordering::SeqCst);
        let mut attention = self.attention.lock().unwrap_or_else(|e| e.into_inner());
        attention.awake = false;
        *self.page.lock().unwrap_or_else(|e| e.into_inner()) = Some(page);
    }

    /// A pane or an op uses the tab, so it is not to be closed after all.
    pub fn use_now(&self) {
        self.close_wanted.store(false, Ordering::SeqCst);
        self.wake();
    }

    /// Remembers a close refused because of a sign-in.
    pub fn want_close(&self) {
        self.close_wanted.store(true, Ordering::SeqCst);
    }

    /// Whether to close the tab now that the sign-in has ended: asked for, not used since,
    /// and no pane shows it. Asked once: what is kept now is not closed after a later one.
    pub fn take_close_due(&self) -> bool {
        self.close_wanted.swap(false, Ordering::SeqCst) && !self.has_viewers()
    }

    /// Keeps the page visible and drawing behind other tabs, until [`Tab::rest`].
    ///
    /// Chromium hides, and stops drawing, every tab but the front one, and all projects'
    /// tabs share one window. Without this a pane would freeze whenever another project
    /// opened a tab. Panes are not enough, though: an agent often works in a tab with no
    /// pane, and on a hidden page animation frames stop, so menus and content that wait for
    /// one never appear. Hence also every tab used in the last minutes (`REST_AFTER`).
    pub fn wake(&self) {
        let mut attention = self.attention.lock().unwrap_or_else(|e| e.into_inner());
        attention.used = tokio::time::Instant::now();
        if attention.awake {
            return;
        }
        if let Some(page) = self.page().filter(|page| !page.window) {
            attention.awake = true;
            page.send(
                "Emulation.setFocusEmulationEnabled",
                json!({ "enabled": true }),
            );
        }
    }

    /// Lets the page sleep behind the others once nobody has watched or used it for
    /// `after`, so forgotten tabs do not keep animating and polling.
    pub fn rest(&self, after: std::time::Duration) {
        let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        let mut attention = self.attention.lock().unwrap_or_else(|e| e.into_inner());
        if *viewers > 0 || !attention.awake || attention.used.elapsed() < after {
            return;
        }
        attention.awake = false;
        if let Some(page) = self.page() {
            page.send(
                "Emulation.setFocusEmulationEnabled",
                json!({ "enabled": false }),
            );
        }
    }

    /// Casts the tab's new page, once it is ready, to the viewers already there.
    pub fn resume_screencast(&self) {
        let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        if *viewers > 0 {
            self.start_screencast();
        }
    }

    /// Lets go of the tab's page, keeping its address, viewers and last frame.
    pub fn unbind(&self) {
        *self.page.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // Refs and history belong to the page that is going away.
        let mut refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        self.document.fetch_add(1, Ordering::SeqCst);
        refs.clear();
        drop(refs);
        // A navigation still running there reports nothing more.
        self.begin_navigation();
        let revision = self.begin_history_refresh();
        self.set_history_for(revision, false, false);
        self.set_loading(false);
    }

    pub fn is_kept(&self) -> bool {
        self.kept.load(Ordering::SeqCst)
    }

    pub fn set_kept(&self, kept: bool) {
        self.kept.store(kept, Ordering::SeqCst);
    }

    /// A sign-in window opened, started by `project`: the tab is in it, or waits for it.
    pub fn begin_sign_in(&self, project: &str) {
        let owner = self.project == project;
        self.info.send_if_modified(|info| {
            let changed = !info.sign_in || info.sign_in_owner != owner;
            info.sign_in = true;
            info.sign_in_owner = owner;
            // The person is dealing with it; the page asks again if it still has to.
            info.sign_in_needed.take().is_some() || changed
        });
    }

    pub fn end_sign_in(&self) {
        self.info.send_if_modified(|info| {
            info.sign_in_owner = false;
            std::mem::replace(&mut info.sign_in, false)
        });
    }

    /// The address to reopen the tab on: the one it shows, or was asked for when it had
    /// not got anywhere yet. Google's sign-in addresses do not restart cleanly, so a tab
    /// on one goes back to the page that led there.
    pub fn address(&self) -> Option<String> {
        let url = self.info.borrow().url.clone();
        if google::is_sign_in_page(&url) {
            return Some(self.page_before_google().unwrap_or(url));
        }
        if url != "about:blank" {
            return Some(url);
        }
        self.requested
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Where a sign-in started on this tab should begin.
    pub fn sign_in_address(&self) -> Option<String> {
        let needed = self.info.borrow().sign_in_needed.clone();
        needed.map(|needed| needed.url).or_else(|| self.address())
    }

    fn page_before_google(&self) -> Option<String> {
        self.before_google
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The tab was opened by a page of `opener` (a Google popup, say): what led there is
    /// the opener's page.
    pub fn opened_from(&self, opener: &Tab) {
        self.note_page(&opener.info().url);
        if self.page_before_google().is_none()
            && let Some(url) = opener.page_before_google()
        {
            self.note_page(&url);
        }
    }

    /// Remembers `url` as where a Google sign-in would have started from.
    fn note_page(&self, url: &str) {
        if url == "about:blank" || google::is_account_page(url) {
            return;
        }
        *self.before_google.lock().unwrap_or_else(|e| e.into_inner()) = Some(url.to_string());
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
        // An address that redirects straight to Google is never a page of its own, yet it
        // is the one that restarts that sign-in.
        self.note_page(url);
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
        match url {
            Some("about:blank") if self.reopening.load(Ordering::SeqCst) => return,
            Some(_) => self.reopening.store(false, Ordering::SeqCst),
            None => {}
        }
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
        if let Some(url) = url {
            self.check_sign_in(url);
        }
    }

    /// Starts or ends the sign-in notice for the page now at `url`.
    fn check_sign_in(&self, url: &str) {
        let google = google::is_sign_in_page(url).then(|| BrowserSignInNeeded {
            site: google::HOST.into(),
            reason: BrowserSignInReason::Google,
            url: self.page_before_google().unwrap_or_else(|| url.into()),
        });
        self.note_page(url);
        self.info.send_if_modified(|info| {
            // In the sign-in window the person is already where they need to be.
            let needed = if info.sign_in {
                None
            } else {
                google.or_else(|| {
                    info.sign_in_needed.clone().filter(|needed| {
                        needed.reason == BrowserSignInReason::Passkey
                            && passkeys::origin_of(&needed.url) == passkeys::origin_of(url)
                    })
                })
            };
            let changed = info.sign_in_needed != needed;
            info.sign_in_needed = needed;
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
    }

    /// Records a passkey request the page's script refused, for the panes.
    fn passkey_refused(&self, refused: passkeys::Refused) {
        let verb = if refused.kind == "create" {
            "create a passkey"
        } else {
            "sign in with a passkey"
        };
        let url = self.info.borrow().url.clone();
        let site = refused.site_on(&url);
        self.log(
            "warning",
            format!(
                "{site} asked to {verb}; refused: that needs the browser's sign-in window, which a person opens with Sign In… in the pane"
            ),
        );
        self.info.send_if_modified(|info| {
            // A passkey asked for on Google's sign-in page is part of that sign-in.
            if info.sign_in
                || info
                    .sign_in_needed
                    .as_ref()
                    .is_some_and(|needed| needed.reason == BrowserSignInReason::Google)
            {
                return false;
            }
            let needed = Some(BrowserSignInNeeded {
                site,
                reason: BrowserSignInReason::Passkey,
                url,
            });
            let changed = info.sign_in_needed != needed;
            info.sign_in_needed = needed;
            changed
        });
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
    pub fn add_viewer(&self) {
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        *viewers += 1;
        self.use_now();
        if *viewers == 1 {
            self.start_screencast();
        }
    }

    /// Counts a viewer out, stopping the screencast after the last.
    pub fn remove_viewer(&self) {
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        *viewers = viewers.saturating_sub(1);
        self.wake(); // in use until now
        if *viewers == 0 {
            if let Some(page) = self.page() {
                page.send("Page.stopScreencast", json!({}));
            }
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

    /// Starts the cast to the tab's viewers over, which new frame bounds need.
    pub fn recast(&self, page: &Page) {
        // Held through both, so the last viewer leaving meanwhile still ends the cast.
        let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        if *viewers > 0 {
            page.send("Page.stopScreencast", json!({}));
            self.start_screencast();
        }
    }

    pub fn start_screencast(&self) {
        let Some(page) = self.page() else {
            return; // starts with the tab's next page (`bind`)
        };
        let viewport = self.viewport();
        let max_width = (f64::from(viewport.width) * viewport.scale).min(MAX_FRAME_EDGE);
        let max_height = (f64::from(viewport.height) * viewport.scale).min(MAX_FRAME_EDGE);
        page.send(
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

    /// What to do instead of showing a frame of `page` that shows `width` x `height`;
    /// none if it is to be shown.
    ///
    /// Every tab shares one window, and Chromium draws a tab at that window's size, not the
    /// one it was given, once another tab closes or comes to the front. The page's layout
    /// keeps the right size, so its picture alone comes out squashed.
    fn misfit(&self, page: &Page, width: f64, height: f64) -> Option<FollowUp> {
        let viewport = self.viewport();
        let off = |shown: f64, wanted: u32| (shown - f64::from(wanted)).abs() > 1.0;
        // The sign-in window sets its own pages' size.
        if page.window || !(off(width, viewport.width) || off(height, viewport.height)) {
            self.misfits.store(0, Ordering::SeqCst);
            return None;
        }
        if self.resizing.try_lock().is_err() {
            // A pane being resized shows frames that lag its size, so it keeps moving; one
            // whose size is being restored waits for the right frame.
            return self.is_misfitting().then_some(FollowUp::None);
        }
        let restores = self.misfits.fetch_add(1, Ordering::SeqCst);
        (restores < SIZE_RESTORES).then_some(FollowUp::RestoreSize)
    }

    /// Whether the latest frame was wrong-sized.
    pub fn is_misfitting(&self) -> bool {
        self.misfits.load(Ordering::SeqCst) > 0
    }

    /// Applies one event of `page`, the tab's page, and returns what is left to do.
    pub fn on_event(&self, event: &CdpEvent, page: &Page) -> FollowUp {
        let params = &event.params;
        match event.method.as_str() {
            "Page.screencastFrame" => {
                // Ack at once: the newest frame always replaces an undrawn one,
                // so a slow viewer only skips frames and never stalls the page.
                if let Some(id) = params.get("sessionId") {
                    page.send("Page.screencastFrameAck", json!({ "sessionId": id }));
                }
                let Some(data) = params.get("data").and_then(Value::as_str) else {
                    return FollowUp::None;
                };
                // A frame of a cast that ended (its last viewer left) arriving late must
                // not become the cached frame a later viewer is shown first. Checked and
                // published under the viewers lock, which `remove_viewer` holds while it
                // clears the cache, so the two can never interleave.
                let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
                if *viewers == 0 {
                    return FollowUp::None;
                }
                let metadata = params.get("metadata");
                let viewport = self.viewport();
                let dim = |key: &str, fallback: u32| {
                    metadata
                        .and_then(|m| m.get(key))
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::from(fallback))
                };
                let width = dim("deviceWidth", viewport.width);
                let height = dim("deviceHeight", viewport.height);
                if let Some(instead) = self.misfit(page, width, height) {
                    return instead;
                }
                let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
                self.frame.send_replace(Some(Arc::new(Frame {
                    seq,
                    data: data.to_string(),
                    width,
                    height,
                })));
            }
            "Page.frameStartedLoading" if page.is_main_frame(params) => self.set_loading(true),
            "Page.frameStoppedLoading" if page.is_main_frame(params) => {
                self.set_loading(false);
                return FollowUp::RefreshHistory;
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
            "Page.navigatedWithinDocument" if page.is_main_frame(params) => {
                self.set_page(params.get("url").and_then(Value::as_str), None);
                return FollowUp::RefreshHistory;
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
                page.send("Page.handleJavaScriptDialog", json!({ "accept": true }));
            }
            _ => {}
        }
        FollowUp::None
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

/// A page with no browser behind it.
#[cfg(test)]
pub(crate) fn page_for_test(window: bool) -> Arc<Page> {
    let (client_out, _browser_in) = tokio::io::duplex(1 << 16);
    let (_browser_out, client_in) = tokio::io::duplex(1 << 16);
    Arc::new(Page {
        cdp: Cdp::start(client_in, client_out),
        target_id: "T1".into(),
        session_id: "S1".into(),
        window,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab() -> Tab {
        Tab::new(
            "/p".into(),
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

    fn page() -> Arc<Page> {
        page_for_test(false)
    }

    fn navigated(url: &str) -> CdpEvent {
        event(
            "Page.frameNavigated",
            json!({"frame": {"id": "T1", "url": url}}),
        )
    }

    fn passkey_asked(rp: &str) -> CdpEvent {
        event(
            "Runtime.bindingCalled",
            json!({"name": passkeys::BINDING, "payload": json!({"kind": "get", "rp": rp}).to_string()}),
        )
    }

    fn needed(tab: &Tab) -> Option<(String, BrowserSignInReason, String)> {
        tab.info()
            .sign_in_needed
            .map(|needed| (needed.site, needed.reason, needed.url))
    }

    const GOOGLE: &str = "https://accounts.google.com/v3/signin/identifier?continue=x";

    // BSI-7
    #[tokio::test]
    async fn given_a_google_sign_in_page_should_ask_for_the_window_from_the_page_that_led_there() {
        let (tab, page) = (tab(), page());
        tab.on_event(&navigated("https://app.test/login"), &page);
        assert_eq!(needed(&tab), None);
        tab.on_event(&navigated(GOOGLE), &page);
        let asked = Some((
            "accounts.google.com".to_string(),
            BrowserSignInReason::Google,
            "https://app.test/login".to_string(),
        ));
        assert_eq!(needed(&tab), asked);
        // Google's own passkey prompt is part of the same sign-in.
        tab.on_event(&passkey_asked("google.com"), &page);
        assert_eq!(needed(&tab), asked);
        // The account chooser of someone signed in needs no window.
        tab.on_event(
            &navigated("https://accounts.google.com/v3/signin/accountchooser"),
            &page,
        );
        assert_eq!(needed(&tab), None);
        tab.on_event(&navigated(GOOGLE), &page);
        assert_eq!(needed(&tab), asked);
        tab.on_event(&navigated("https://app.test/home"), &page);
        assert_eq!(needed(&tab), None);
    }

    // BSI-7
    #[tokio::test]
    async fn given_google_with_no_page_before_it_should_start_from_googles_own_address() {
        let (tab, page) = (tab(), page());
        tab.on_event(&navigated(GOOGLE), &page);
        assert_eq!(needed(&tab).unwrap().2, GOOGLE);
        assert_eq!(tab.address().as_deref(), Some(GOOGLE));
        // An address that redirects straight to Google restarts that sign-in.
        let tab = self::tab();
        tab.set_requested("https://app.test/auth/google");
        tab.on_event(&navigated(GOOGLE), &page);
        assert_eq!(needed(&tab).unwrap().2, "https://app.test/auth/google");
    }

    // BSI-7
    #[tokio::test]
    async fn given_a_google_popup_should_start_from_its_openers_page() {
        let (opener, page) = (tab(), page());
        opener.on_event(&navigated("https://app.test/login"), &page);
        let popup = tab();
        popup.opened_from(&opener);
        popup.on_event(&navigated(GOOGLE), &page);
        assert_eq!(needed(&popup).unwrap().2, "https://app.test/login");
        assert_eq!(needed(&opener), None);
    }

    // BSI-7
    #[tokio::test]
    async fn given_a_passkey_request_should_name_the_page_until_the_tab_leaves_its_site() {
        let (tab, page) = (tab(), page());
        tab.on_event(&navigated("https://login.app.test/a"), &page);
        tab.on_event(&passkey_asked("app.test"), &page);
        let asked = Some((
            "app.test".to_string(),
            BrowserSignInReason::Passkey,
            "https://login.app.test/a".to_string(),
        ));
        assert_eq!(needed(&tab), asked);
        tab.on_event(&navigated("https://login.app.test/b"), &page);
        assert_eq!(needed(&tab), asked);
        tab.on_event(&navigated("https://other.test/"), &page);
        assert_eq!(needed(&tab), None);
    }

    // BSI-6: the same tab object, and so its id and viewers, on another browser's page.
    #[tokio::test]
    async fn given_a_new_page_should_keep_the_id_address_viewers_and_last_frame() {
        let (tab, first) = (tab(), page());
        let id = tab.id.clone();
        tab.bind(first.clone());
        tab.add_viewer();
        tab.on_event(&navigated("https://app.test/a"), &first);
        tab.on_event(
            &event(
                "Page.screencastFrame",
                json!({"data": "AAA", "sessionId": 1}),
            ),
            &first,
        );
        tab.begin_sign_in("/other");
        tab.unbind();
        assert!(tab.page().is_none() && !tab.is_closed());
        assert!(tab.info().sign_in && !tab.info().sign_in_owner);
        assert!(tab.subscribe_frames().borrow().is_some());

        let second = page();
        tab.bind(second.clone());
        // The new page starts blank: that is not where the tab is.
        tab.set_page(Some("about:blank"), Some(""));
        tab.end_sign_in();
        assert_eq!(tab.id, id);
        assert_eq!(tab.info().url, "https://app.test/a");
        assert!(tab.is_on_browser(&second.cdp) && !tab.is_on_browser(&first.cdp));
        // Once it has loaded, a person can go to a blank page as before.
        tab.on_event(&navigated("https://app.test/a"), &second);
        tab.set_page(Some("about:blank"), None);
        assert_eq!(tab.info().url, "about:blank");
    }

    #[tokio::test]
    async fn given_a_tab_left_on_google_should_reopen_on_the_page_before_it() {
        let (tab, page) = (tab(), page());
        tab.on_event(&navigated("https://app.test/login"), &page);
        tab.on_event(&navigated(GOOGLE), &page);
        assert_eq!(tab.address().as_deref(), Some("https://app.test/login"));
    }

    #[tokio::test]
    async fn given_screencast_frames_should_keep_only_the_newest_numbered_in_order() {
        let tab = tab();
        let page = page();
        tab.add_viewer();
        let frames = tab.subscribe_frames();
        for data in ["AAA", "BBB"] {
            tab.on_event(
                &event(
                    "Page.screencastFrame",
                    json!({"data": data, "sessionId": 1, "metadata": {"deviceWidth": 800, "deviceHeight": 600}}),
                ),
                &page,
            );
        }
        let latest = frames.borrow().clone().unwrap();
        assert_eq!((latest.seq, latest.data.as_str()), (2, "BBB"));
        assert_eq!((latest.width, latest.height), (800.0, 600.0));
    }

    #[tokio::test]
    async fn given_main_frame_loading_events_should_track_loading_and_report_the_stop() {
        let tab = tab();
        let page = page();
        assert_eq!(
            tab.on_event(
                &event("Page.frameStartedLoading", json!({"frameId": "T1"})),
                &page
            ),
            FollowUp::None
        );
        assert!(tab.info().loading);
        // A subframe never changes the tab's loading state.
        assert_eq!(
            tab.on_event(
                &event("Page.frameStoppedLoading", json!({"frameId": "X"})),
                &page
            ),
            FollowUp::None
        );
        assert!(tab.info().loading);
        assert_eq!(
            tab.on_event(
                &event("Page.frameStoppedLoading", json!({"frameId": "T1"})),
                &page
            ),
            FollowUp::RefreshHistory
        );
        assert!(!tab.info().loading);
    }

    #[tokio::test]
    async fn given_a_top_level_navigation_should_update_the_url_and_drop_old_refs() {
        let tab = tab();
        let page = page();
        tab.store_refs(HashMap::from([("e1".to_string(), 5)]));
        tab.on_event(
            &event(
                "Page.frameNavigated",
                json!({"frame": {"id": "F2", "parentId": "T1", "url": "http://ad"}}),
            ),
            &page,
        );
        assert_eq!(tab.resolve_ref("e1"), Some(5));
        tab.on_event(
            &event(
                "Page.frameNavigated",
                json!({"frame": {"id": "T1", "url": "http://localhost:3000/"}}),
            ),
            &page,
        );
        assert_eq!(tab.info().url, "http://localhost:3000/");
        assert_eq!(tab.resolve_ref("e1"), None);
    }

    #[tokio::test]
    async fn given_console_messages_exceptions_and_dialogs_should_record_them() {
        let tab = tab();
        let page = page();
        tab.on_event(
            &event(
                "Runtime.consoleAPICalled",
                json!({"type": "warn", "args": [{"type": "string", "value": "low"}, {"type": "number", "value": 3}]}),
            ),
            &page,
        );
        tab.on_event(
            &event(
                "Runtime.exceptionThrown",
                json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": "TypeError: x is undefined"}}}),
            ),
            &page,
        );
        tab.on_event(
            &event(
                "Page.javascriptDialogOpening",
                json!({"type": "confirm", "message": "Leave?"}),
            ),
            &page,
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
        let page = page();
        let mark = tab.document_mark();
        tab.on_event(
            &event(
                "Page.frameNavigated",
                json!({"frame": {"id": "T1", "url": "http://b/"}}),
            ),
            &page,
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
        tab.add_viewer();
        tab.add_viewer();
        tab.set_driver(BrowserDriver::Human);
        tab.remove_viewer();
        assert_eq!(tab.driver(), BrowserDriver::Human);
        tab.remove_viewer();
        assert_eq!(tab.driver(), BrowserDriver::Agent);
    }

    #[tokio::test]
    async fn given_no_viewer_should_refuse_control_and_never_outlive_the_last_viewer() {
        let tab = tab();
        assert!(!tab.take_control());
        assert_eq!(tab.driver(), BrowserDriver::Agent);
        tab.add_viewer();
        assert!(tab.take_control());
        assert_eq!(tab.driver(), BrowserDriver::Human);
        tab.remove_viewer();
        assert_eq!(tab.driver(), BrowserDriver::Agent);
        // A take-over racing the last viewer's departure: whichever lands first, a
        // tab with no viewer always ends with agents.
        for round in 0..500 {
            tab.add_viewer();
            std::thread::scope(|scope| {
                scope.spawn(|| tab.take_control());
                scope.spawn(|| tab.remove_viewer());
            });
            assert!(!tab.has_viewers());
            assert_eq!(tab.driver(), BrowserDriver::Agent, "round {round}");
        }
    }

    #[tokio::test]
    async fn given_the_last_viewer_leaves_should_drop_the_cached_frame_and_late_frames() {
        let tab = tab();
        let page = page();
        let frame = |data: &str| {
            event(
                "Page.screencastFrame",
                json!({"data": data, "sessionId": 1, "metadata": {"deviceWidth": 800, "deviceHeight": 600}}),
            )
        };
        tab.add_viewer();
        tab.on_event(&frame("AAA"), &page);
        assert!(tab.subscribe_frames().borrow().is_some());
        tab.remove_viewer();
        assert!(tab.subscribe_frames().borrow().is_none());
        // A frame of the ended cast arriving late is not cached for the next viewer.
        tab.on_event(&frame("LATE"), &page);
        assert!(tab.subscribe_frames().borrow().is_none());
    }

    #[tokio::test]
    async fn given_a_frame_of_another_size_should_skip_it_and_restore_the_size_a_few_times() {
        let (tab, page) = (tab(), page());
        let Viewport { width, height, .. } = tab.viewport();
        let frame = |width: u32, height: u32| {
            event(
                "Page.screencastFrame",
                json!({"data": "AAA", "sessionId": 1, "metadata": {"deviceWidth": width, "deviceHeight": height}}),
            )
        };
        let (fits, squashed) = (frame(width, height), frame(width + 500, height - 87));
        tab.add_viewer();
        assert_eq!(tab.on_event(&squashed, &page), FollowUp::RestoreSize);
        // Nor is one that comes while the size is being restored shown.
        let restoring = tab.lock_resize().await;
        assert_eq!(tab.on_event(&squashed, &page), FollowUp::None);
        drop(restoring);
        assert!(tab.subscribe_frames().borrow().is_none());
        assert!(tab.is_misfitting());
        assert_eq!(tab.on_event(&fits, &page), FollowUp::None);
        assert!(!tab.is_misfitting());
        // Mid-resize, frames lag the size: shown, with nothing to restore.
        let resizing = tab.lock_resize().await;
        assert_eq!(tab.on_event(&squashed, &page), FollowUp::None);
        assert_eq!(
            tab.subscribe_frames().borrow().as_ref().unwrap().width,
            f64::from(width + 500)
        );
        drop(resizing);
        // A browser that never gives the size still shows the page.
        for _ in 0..SIZE_RESTORES {
            assert_eq!(tab.on_event(&squashed, &page), FollowUp::RestoreSize);
        }
        assert_eq!(tab.on_event(&squashed, &page), FollowUp::None);
        assert_eq!(
            tab.subscribe_frames().borrow().as_ref().unwrap().width,
            f64::from(width + 500)
        );
        // The sign-in window's own size is right for its pages.
        assert_eq!(
            tab.on_event(&squashed, &page_for_test(true)),
            FollowUp::None
        );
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
