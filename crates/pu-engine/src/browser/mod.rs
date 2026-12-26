//! The machine browser (`docs/product/browser.md`).
//!
//! The daemon runs one headless Chromium for all its projects, started on first use, on
//! one persistent profile (`~/.pu/browser/profile`): a person signs in to a site once, and
//! every project has it. Tabs are not shared. Each belongs to a project (`tab::Tab`), and
//! the [`Tabs`] registry shows a project its own and nobody else's.
//!
//! Agents drive it with `Request::Browser`; browser panes watch and drive it over
//! `Request::BrowserAttach`. Both go through the machine's daemon connection, so a pane
//! works the same for a local or a remote project.
//!
//! Signing in to some sites needs a window (`sign_in`): the same profile is restarted as a
//! visible browser, everyone's tabs wait without a page, and get a new one afterwards.

pub mod cdp;
pub mod google;
pub mod keys;
pub mod launch;
pub mod passkeys;
pub mod profile;
pub mod session_cookies;
pub mod snapshot;
pub mod tab;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use base64::Engine as _;
use indexmap::IndexMap;
pub use pu_core::protocol::modifiers;
use pu_core::protocol::{
    BrowserDriver, BrowserHistory, BrowserInputEvent, BrowserKeyAction, BrowserMouseAction,
    BrowserMouseButton, BrowserOp, Response,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use cdp::{Cdp, CdpError, CdpEvent};
use launch::platform;
use session_cookies::NotKept;
use tab::{FollowUp, Page, Tab, Viewport};

use crate::parts::Parts;

/// How long `open`, `navigate` and history moves wait for the page to load.
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a starting browser may take to answer its first commands. A cold
/// start on a slow machine (files not cached yet, scanned as they load) can
/// take well over the 30 s an ordinary command gets. A browser that exits
/// during startup fails at once instead of waiting this out.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(90);
const DEFAULT_WAIT: Duration = Duration::from_secs(10);
const MAX_WAIT: Duration = Duration::from_secs(120);
/// A browser nobody has used or watched for this long is stopped; its panes reopen
/// their last page when shown again, and agents open a new tab.
const IDLE_STOP: Duration = Duration::from_secs(30 * 60);
/// How long a stopped browser may take to exit before its profile is reused.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// How long a profile lock that reads as held is retried before the open fails:
/// long enough for a forked process's copy of a just-released lock to close.
const PROFILE_LOCK_WAIT: Duration = Duration::from_secs(2);
const PROFILE_LOCK_RETRY: Duration = Duration::from_millis(50);
/// How long an old profile still in use is waited for before a launch gives up adopting
/// it: a daemon killed a moment ago leaves a Chromium that is still exiting.
const ADOPT_WAIT: Duration = Duration::from_secs(5);
/// How long the tabs reopened after a sign-in may take to load before agents may use them
/// again: one that acted sooner would find a blank page.
const REOPEN_WAIT: Duration = Duration::from_secs(10);
/// How long a browser asked to close (`Browser.close`) may take to write its
/// cookies and storage and exit before it is killed. Chromium writes cookies to
/// disk only every ~30 s and on a clean exit, so a kill loses a sign-in made
/// just before the stop. 5 s was too short on a loaded machine: Windows CI
/// lost such sign-ins (cookie gone, localStorage kept) when two browsers shut
/// down at once, on runners where a start may take well over 30 s.
const GRACEFUL_EXIT: Duration = Duration::from_secs(20);
/// How long a request to close the browser or a tab may take to be answered.
const CLOSE_CALL: Duration = Duration::from_secs(5);
const IDLE_CHECK: Duration = Duration::from_secs(60);

/// How long a tab nobody watches or uses keeps drawing behind the others. Longer than any
/// one op (`MAX_WAIT`), so a page never goes to sleep under one.
const REST_AFTER: Duration = Duration::from_secs(3 * 60);

/// Who sent an op. Ops from a viewer's attach stream are the person at the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Agent,
    Viewer,
    /// A person at a pane on another machine or a device: as `Viewer`, but the sign-in
    /// window is on this machine's screen, and only watched from there.
    RemoteViewer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserError {
    pub code: &'static str,
    pub message: String,
}

impl BrowserError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn into_response(self) -> Response {
        Response::Error {
            code: self.code.into(),
            message: self.message,
            detail: None,
        }
    }
}

impl From<CdpError> for BrowserError {
    fn from(error: CdpError) -> Self {
        match error {
            CdpError::Closed => Self::new(
                "BROWSER_CLOSED",
                "the browser exited; open a tab to restart it",
            ),
            CdpError::Timeout(method) => Self::new(
                "BROWSER_TIMEOUT",
                format!("the browser did not answer {method} in time"),
            ),
            CdpError::Protocol { method, message } => {
                Self::new("BROWSER_ERROR", format!("{method}: {message}"))
            }
        }
    }
}

type Result<T> = std::result::Result<T, BrowserError>;

/// Every project's tabs, least recently used first. They outlive the browser showing them
/// (see `tab`), so ids stay good while a sign-in restarts it.
#[derive(Default)]
struct Tabs(std::sync::Mutex<IndexMap<String, Arc<Tab>>>);

impl Tabs {
    fn lock(&self) -> std::sync::MutexGuard<'_, IndexMap<String, Arc<Tab>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn all(&self) -> Vec<Arc<Tab>> {
        self.lock().values().cloned().collect()
    }

    /// The project's tabs, the default (most recently used) one last.
    fn of(&self, project: &str) -> Vec<Arc<Tab>> {
        self.lock()
            .values()
            .filter(|tab| tab.project == project && Self::is_open(tab))
            .cloned()
            .collect()
    }

    /// False for a tab whose browser has just died: the pump is about to remove it.
    fn is_open(tab: &Tab) -> bool {
        tab.info().sign_in || tab.page().is_none_or(|page| page.cdp.is_alive())
    }

    /// The project's named tab, or its most recently used one; either becomes the most
    /// recent. A tab of another project does not exist here.
    fn resolve(&self, project: &str, tab_id: Option<&str>) -> Result<Arc<Tab>> {
        let mut tabs = self.lock();
        let mine = |tab: &Arc<Tab>| tab.project == project && Self::is_open(tab);
        let tab = match tab_id {
            Some(id) => tabs
                .get(id)
                .filter(|tab| mine(tab))
                .cloned()
                .ok_or_else(|| {
                    BrowserError::new("BROWSER_TAB_NOT_FOUND", format!("no tab {id}"))
                })?,
            None => tabs
                .values()
                .rev()
                .find(|tab| mine(tab))
                .cloned()
                .ok_or_else(|| {
                    BrowserError::new(
                        "BROWSER_NO_TAB",
                        "no open tab; open one with `pu browser open <url>`",
                    )
                })?,
        };
        tabs.shift_remove(&tab.id);
        tabs.insert(tab.id.clone(), tab.clone());
        Ok(tab)
    }

    fn with_page(&self, matches: impl Fn(&Page) -> bool) -> Option<(Arc<Tab>, Arc<Page>)> {
        self.lock().values().find_map(|tab| {
            let page = tab.page().filter(|page| matches(page))?;
            Some((tab.clone(), page))
        })
    }

    fn insert(&self, tab: &Arc<Tab>) {
        self.lock().insert(tab.id.clone(), tab.clone());
    }

    /// Forgets a tab and tells its viewers it closed.
    fn close(&self, tab: &Tab) {
        self.lock().shift_remove(&tab.id);
        tab.mark_closed();
    }

    /// No tabs in any project, or only `tab_id`.
    fn has_only(&self, tab_id: Option<&str>) -> bool {
        let tabs = self.lock();
        match (tabs.len(), tab_id) {
            (0, _) => true,
            (1, Some(id)) => tabs.contains_key(id),
            _ => false,
        }
    }
}

/// The running browser.
struct Instance {
    cdp: Arc<Cdp>,
    pid: Option<u32>,
    child: std::sync::Mutex<Option<platform::Child>>,
    tabs: Arc<Tabs>,
    /// The `about:blank` tab Chromium starts with, closed once a real tab exists.
    initial_targets: Vec<String>,
    /// Set once a real tab was shown.
    shown: std::sync::atomic::AtomicBool,
    /// Held while the daemon creates a page, so the browser's report of it is not taken
    /// for one the person opened.
    creating: Mutex<()>,
    /// When an op or viewer last used this browser.
    last_used: std::sync::Mutex<tokio::time::Instant>,
    /// Opens creating a tab right now: the browser is not retired while any runs.
    pending_opens: std::sync::atomic::AtomicUsize,
    /// Set once the browser has been asked to close: its tabs go before its pipe
    /// does, and no op may land on a browser that is exiting.
    closing: std::sync::atomic::AtomicBool,
    /// The browser's profile directory, where its session cookies are kept between runs.
    profile: PathBuf,
    /// How long it may take to close ([`GRACEFUL_EXIT`]).
    graceful_exit: Duration,
    /// Why its start or close may have lost sign-ins.
    not_kept: std::sync::Mutex<Option<NotKept>>,
    /// The project that started the sign-in, when this is the visible sign-in window
    /// (`launch::Mode::SignIn`) rather than the headless browser.
    sign_in: Option<String>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.release_tabs();
    }
}

impl Instance {
    /// Closes the browser (killing it if it does not close) and waits for it to exit.
    /// Returns whether the exit is confirmed; if not, this instance keeps owning
    /// the process (and its profile), so the caller must not start another on it.
    async fn stop_and_wait(&self, wait: Duration) -> bool {
        self.stop_pages_and_wait(&self.page_sessions(), wait, None)
            .await
    }

    /// [`Instance::stop_and_wait`] for a caller that has already taken its tabs off `pages`,
    /// or wants its persistent cookies `carried` to the next browser.
    async fn stop_pages_and_wait(
        &self,
        pages: &[String],
        wait: Duration,
        carried: Option<&std::sync::Mutex<Vec<Value>>>,
    ) -> bool {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.release_tabs();
        let child = self.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        let save = async {
            // If they can't be read now, those of the last look stay.
            if let Some(persistent) = self.save_cookies(pages).await
                && let Some(carried) = carried
            {
                *carried.lock().unwrap_or_else(|e| e.into_inner()) = persistent;
            }
        };
        match close_child(&self.cdp, child, wait, self.graceful_exit, save).await {
            Ok(Exit::Closed) => true,
            Ok(Exit::Killed) => {
                if self.not_kept().is_none() {
                    self.note_kept(Err(NotKept::Killed));
                }
                true
            }
            Err(child) => {
                *self.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
                false
            }
        }
    }

    /// The DevTools sessions of the pages it shows.
    fn page_sessions(&self) -> Vec<String> {
        let tabs = self.own_tabs();
        let pages = tabs.iter().filter_map(|tab| tab.page());
        pages.map(|page| page.session_id.clone()).collect()
    }

    /// Saves its session cookies (see `session_cookies`), noting a failure. Returns the
    /// persistent ones, if it could read them.
    async fn save_cookies(&self, pages: &[String]) -> Option<Vec<Value>> {
        match session_cookies::read(&self.cdp, pages).await {
            Ok(cookies) => {
                self.note_kept(session_cookies::save(&self.profile, &cookies.session));
                Some(cookies.persistent)
            }
            Err(error) => {
                self.note_kept(Err(error));
                None
            }
        }
    }

    fn note_kept(&self, kept: std::result::Result<(), NotKept>) {
        let mut last = self.not_kept.lock().unwrap_or_else(|e| e.into_inner());
        // Once per failure: an open sign-in window saves every second.
        if let Err(error) = &kept
            && last.as_ref() != Some(error)
        {
            tracing::warn!(pid = self.pid, "sign-ins may be lost: {error}");
        }
        *last = kept.err();
    }

    fn not_kept(&self) -> Option<NotKept> {
        self.not_kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The browser is going: its tabs close with it, except those that wait for a sign-in
    /// window to give way to the headless browser.
    fn release_tabs(&self) {
        for tab in self.own_tabs() {
            self.release(&tab);
        }
    }

    /// The tab's page is gone.
    fn release(&self, tab: &Tab) {
        if self.sign_in.is_some() && tab.is_kept() {
            tab.unbind();
        } else {
            self.tabs.close(tab);
        }
    }

    /// The tabs this browser shows.
    fn own_tabs(&self) -> Vec<Arc<Tab>> {
        let mut tabs = self.tabs.all();
        tabs.retain(|tab| tab.is_on_browser(&self.cdp));
        tabs
    }

    /// Preserve handles before closing a tab can make Chromium exit on its own.
    async fn close_target(&self, target_id: &str) -> Result<()> {
        #[cfg(windows)]
        if let Some(child) = self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            child.remember_processes().map_err(|error| {
                BrowserError::new(
                    "BROWSER_ERROR",
                    format!("could not track browser shutdown: {error}"),
                )
            })?;
        }
        // Short: the caller holds the startup lock, which everything else waits for.
        self.cdp
            .call_within(
                CLOSE_CALL,
                None,
                "Target.closeTarget",
                json!({ "targetId": target_id }),
            )
            .await?;
        Ok(())
    }

    /// Running and not asked to close.
    fn is_usable(&self) -> bool {
        self.cdp.is_alive() && !self.closing.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = tokio::time::Instant::now();
    }

    /// Unused for `idle` with nobody in any project watching a tab and no open underway.
    fn is_idle(&self, idle: Duration) -> bool {
        let opening = self.pending_opens.load(std::sync::atomic::Ordering::SeqCst) > 0;
        if opening || self.tabs.all().iter().any(|t| t.has_viewers()) {
            self.touch();
            return false;
        }
        self.last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            >= idle
    }

    /// Shows `tab` on a new, blank page of this browser. A tab that cannot be shown is
    /// closed.
    async fn show(self: &Arc<Self>, tab: &Arc<Tab>) -> Result<()> {
        let creating = self.creating.lock().await;
        let created = async {
            let created = self
                .cdp
                .call(None, "Target.createTarget", json!({ "url": "about:blank" }))
                .await?;
            created
                .get("targetId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| {
                    BrowserError::new("BROWSER_ERROR", "Target.createTarget returned no target")
                })
        };
        let target_id = match created.await {
            Ok(target_id) => target_id,
            Err(error) => {
                self.tabs.close(tab);
                return Err(error);
            }
        };
        self.adopt(&target_id, tab).await?;
        drop(creating);
        // Chromium's own startup tab is not one of ours.
        if !self.shown.swap(true, std::sync::atomic::Ordering::SeqCst) {
            for target in &self.initial_targets {
                self.cdp
                    .send(None, "Target.closeTarget", json!({ "targetId": target }));
            }
        }
        Ok(())
    }

    /// Attaches to a page target and shows `tab` on it. The target is this call's until
    /// then: if that fails it is closed, or it would stay open with no id anyone was
    /// given, and so is the tab.
    async fn adopt(&self, target_id: &str, tab: &Arc<Tab>) -> Result<()> {
        let attached = async {
            let attached = self
                .cdp
                .call(
                    None,
                    "Target.attachToTarget",
                    json!({ "targetId": target_id, "flatten": true }),
                )
                .await?;
            let session_id = attached
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    BrowserError::new("BROWSER_ERROR", "Target.attachToTarget returned no session")
                })?;
            let page = Arc::new(Page {
                cdp: self.cdp.clone(),
                target_id: target_id.to_string(),
                session_id: session_id.to_string(),
                window: self.sign_in.is_some(),
            });
            // Registered before enabling domains, so their first events are routed.
            tab.bind(page.clone());
            self.tabs.insert(tab);
            self.init_page(&page, tab).await?;
            tab.resume_screencast();
            Ok(())
        };
        let shown = attached.await;
        if shown.is_err() || tab.is_closed() {
            self.tabs.close(tab);
            self.cdp
                .send(None, "Target.closeTarget", json!({ "targetId": target_id }));
        }
        shown
    }

    async fn init_page(&self, page: &Page, tab: &Tab) -> Result<()> {
        for domain in [
            "Page.enable",
            "Runtime.enable",
            "DOM.enable",
            "Accessibility.enable",
        ] {
            page.call(domain, json!({})).await?;
        }
        if self.sign_in.is_some() {
            // The window sets the page's size; the pane only watches it.
            return Ok(());
        }
        refuse_passkeys(page).await;
        tab.wake();
        let _resizing = tab.lock_resize().await;
        let viewport = tab.viewport();
        apply_viewport(page, viewport).await?;
        tab.set_viewport(viewport);
        Ok(())
    }

    fn on_event(self: &Arc<Self>, event: &CdpEvent) {
        if let Some(session_id) = &event.session_id {
            if self.sign_in.is_some() && event.method == "Page.frameNavigated" {
                self.touch(); // the person is using the window
            }
            if let Some((tab, page)) = self.tabs.with_page(|page| page.session_id == *session_id) {
                match tab.on_event(event, &page) {
                    FollowUp::None => {}
                    FollowUp::RefreshHistory => {
                        tokio::spawn(async move { refresh_history(&page, &tab).await });
                    }
                    FollowUp::RestoreSize => {
                        tokio::spawn(async move { restore_size(&page, &tab).await });
                    }
                }
            }
            return;
        }
        let info = event.params.get("targetInfo");
        let text = |key: &str| info.and_then(|info| info.get(key)).and_then(Value::as_str);
        match event.method.as_str() {
            "Target.targetInfoChanged" => {
                if let Some(id) = text("targetId")
                    && let Some((tab, _)) = self.tabs.with_page(|page| page.target_id == id)
                {
                    tab.set_page(text("url"), text("title"));
                }
            }
            "Target.targetCreated" if text("type") == Some("page") => {
                if let Some(id) = text("targetId") {
                    self.on_new_page(id, text("openerId"));
                }
            }
            "Target.targetDestroyed" | "Target.detachedFromTarget" => {
                let field = |key: &str| event.params.get(key).and_then(Value::as_str);
                let gone = match (field("targetId"), field("sessionId")) {
                    (Some(id), _) => self.tabs.with_page(|page| page.target_id == id),
                    (None, Some(id)) => self.tabs.with_page(|page| page.session_id == id),
                    (None, None) => None,
                };
                if let Some((tab, _)) = gone {
                    self.release(&tab);
                }
            }
            _ => {}
        }
    }

    /// A page appeared. One opened by another page (`window.open`, `target=_blank`) is a
    /// new tab of that page's project; one the person opened in the sign-in window belongs
    /// to the project that started the sign-in; the rest are the daemon's own.
    fn on_new_page(self: &Arc<Self>, target_id: &str, opener: Option<&str>) {
        let opener = opener.and_then(|id| {
            self.tabs
                .with_page(|page| page.target_id == id)
                .map(|(t, _)| t)
        });
        let project = match (&opener, &self.sign_in) {
            (Some(opener), _) => opener.project.clone(),
            (None, Some(starter)) => starter.clone(),
            (None, None) => return,
        };
        let tab = Arc::new(new_tab(&project));
        if let Some(opener) = &opener {
            tab.opened_from(opener);
        }
        if let Some(starter) = &self.sign_in {
            tab.begin_sign_in(starter);
            // Nobody was given its id: closed in the window, it stays closed.
            tab.set_kept(false);
        }
        let instance = self.clone();
        let target_id = target_id.to_string();
        tokio::spawn(async move {
            // The daemon's own pages are registered by the time this is free.
            let creating = instance.creating.lock().await;
            let known = instance
                .tabs
                .with_page(|page| page.target_id == target_id)
                .is_some()
                || instance.initial_targets.contains(&target_id);
            drop(creating);
            if known {
                return;
            }
            if let Err(e) = instance.adopt(&target_id, &tab).await {
                tracing::debug!(target = target_id, "could not adopt page: {}", e.message);
                return;
            }
            // It may have loaded before the daemon was listening.
            if let Some(info) = target_info(&instance.cdp, &target_id).await {
                let text = |key: &str| info.get(key).and_then(Value::as_str);
                tab.set_page(text("url"), text("title"));
            }
        });
    }
}

fn new_tab(project: &str) -> Tab {
    let (width, height) = launch::default_size();
    Tab::new(
        project.to_string(),
        Viewport {
            width,
            height,
            scale: 1.0,
        },
    )
}

async fn target_info(cdp: &Cdp, target_id: &str) -> Option<Value> {
    let mut reply = cdp
        .call(
            None,
            "Target.getTargetInfo",
            json!({ "targetId": target_id }),
        )
        .await
        .ok()?;
    reply.get_mut("targetInfo").map(Value::take)
}

async fn apply_viewport(page: &Page, viewport: Viewport) -> Result<()> {
    page.call(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": viewport.width,
            "height": viewport.height,
            "deviceScaleFactor": viewport.scale,
            "mobile": false,
        }),
    )
    .await?;
    Ok(())
}

/// Gives `page` the tab's size again, after Chromium drew it at another.
async fn restore_size(page: &Arc<Page>, tab: &Tab) {
    let _resizing = tab.lock_resize().await;
    // Settled while this waited its turn, or the tab is on another page now.
    if !tab.is_misfitting() || !tab.page().is_some_and(|now| Arc::ptr_eq(&now, page)) {
        return;
    }
    if let Err(error) = apply_viewport(page, tab.viewport()).await {
        tracing::debug!("could not restore a page's size: {}", error.message);
        tab.viewport_unknown();
    }
    // Even then: the fresh cast's first frame, if still wrong, asks for another restore
    // (`SIZE_RESTORES` at most), where a page that draws nothing new would stay stale.
    tab.recast(page);
}

async fn refresh_history(page: &Page, tab: &Tab) {
    // Refreshes run concurrently (after navigations and after load events): only the
    // latest one started may publish, so an older reply never overwrites a newer one.
    let revision = tab.begin_history_refresh();
    let Ok(history) = page.call("Page.getNavigationHistory", json!({})).await else {
        return;
    };
    let index = history
        .get("currentIndex")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let count = history
        .get("entries")
        .and_then(Value::as_array)
        .map_or(0, |e| e.len() as i64);
    tab.set_history_for(revision, index > 0, index + 1 < count);
}

/// Installs the passkey script (see `passkeys`) in the tab's current and later
/// documents. Best effort: a browser that refuses it still gets a working tab,
/// only without the passkey notice.
async fn refuse_passkeys(page: &Page) {
    let installed = async {
        page.call("Runtime.addBinding", json!({ "name": passkeys::BINDING }))
            .await?;
        page.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": passkeys::SCRIPT, "runImmediately": true }),
        )
        .await
    };
    if let Err(error) = installed.await {
        tracing::debug!("could not install the passkey script: {error:?}");
    }
}

/// Runs `save` (its session cookies, see `session_cookies`), then asks the browser to
/// close (`Browser.close`), so it writes its cookies and storage to the profile, and waits up to `graceful` for it to exit; a
/// browser that does not is stopped as `stop_child` does. One whose pipe has
/// already closed is usually exiting, so it gets the same time before a kill.
/// A zero `wait` skips all this, as `stop_child` never confirms an exit then.
async fn close_child(
    cdp: &Cdp,
    child: Option<platform::Child>,
    wait: Duration,
    graceful: Duration,
    save: impl Future<Output = ()>,
) -> std::result::Result<Exit, platform::Child> {
    if !wait.is_zero() && cdp.is_alive() {
        save.await;
    }
    let Some(mut child) = child else {
        return Ok(Exit::Closed); // already reaped
    };
    if !wait.is_zero() && track_exit(&child) {
        if cdp.is_alive() {
            // The browser may exit before it answers; either way it has the request.
            let _ = cdp
                .call_within(CLOSE_CALL, None, "Browser.close", json!({}))
                .await;
        }
        if let Ok(Ok(())) = tokio::time::timeout(graceful, child.wait()).await {
            return Ok(Exit::Closed);
        }
        tracing::warn!(
            pid = child.id(),
            "browser did not close within {graceful:?}; stopping it, which may lose what it had not yet saved"
        );
    }
    stop_child(Some(child), wait).await.map(|()| Exit::Killed)
}

/// How a browser that is gone went.
enum Exit {
    Closed,
    /// It may not have written its last cookies and storage.
    Killed,
}

/// Before a browser exits on its own, Windows needs its processes tracked so the
/// exit can be confirmed once the job's count reaches zero. False if they cannot
/// be, and the browser is stopped instead.
fn track_exit(child: &platform::Child) -> bool {
    #[cfg(windows)]
    if let Err(error) = child.remember_processes() {
        tracing::warn!(%error, "could not track browser shutdown; stopping it instead");
        return false;
    }
    #[cfg(not(windows))]
    let _ = child;
    true
}

/// Stops a browser's process tree and waits (up to `wait`) for it to exit.
/// Hands the child back if its exit is not confirmed; a zero `wait` never
/// confirms one (tests use it to stand in for a browser that will not exit).
async fn stop_child(
    child: Option<platform::Child>,
    wait: Duration,
) -> std::result::Result<(), platform::Child> {
    let Some(mut child) = child else {
        return Ok(()); // already reaped
    };
    child.stop();
    if wait.is_zero() {
        return Err(child);
    }
    match tokio::time::timeout(wait, child.wait()).await {
        Ok(Ok(_)) => Ok(()),
        _ => Err(child),
    }
}

/// The browser's first exchange: target discovery on, and its starting tabs.
async fn initialize(
    cdp: &Cdp,
    executable: &Path,
    log: &Path,
    budget: Duration,
) -> Result<Vec<String>> {
    let deadline = tokio::time::Instant::now() + budget;
    let left = || deadline.saturating_duration_since(tokio::time::Instant::now());
    cdp.call_within(
        left(),
        None,
        "Target.setDiscoverTargets",
        json!({ "discover": true }),
    )
    .await
    .map_err(|e| {
        BrowserError::new(
            "BROWSER_LAUNCH_FAILED",
            format!(
                "{} started but did not answer ({e}); see {}",
                executable.display(),
                log.display()
            ),
        )
    })?;
    let targets = cdp
        .call_within(left(), None, "Target.getTargets", json!({}))
        .await?;
    Ok(targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .map(|infos| {
            infos
                .iter()
                .filter(|i| i.get("type").and_then(Value::as_str) == Some("page"))
                .filter_map(|i| {
                    i.get("targetId")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default())
}

/// This daemon's machine browser, and every project's tabs in it.
pub struct BrowserManager {
    shared: Arc<Shared>,
}

/// What the manager shares with the task watching a sign-in window.
struct Shared {
    tabs: Arc<Tabs>,
    /// The running browser: headless, or the sign-in window.
    browser: Mutex<Option<Arc<Instance>>>,
    /// Held while the browser is started, stopped or swapped, so one at a time ever uses
    /// the profile.
    startup: Mutex<()>,
    /// The project whose person is signing in, from before the headless browser closes
    /// until every tab is back in one.
    signing_in: std::sync::Mutex<Option<String>>,
    /// A browser whose startup failed and whose exit was not confirmed yet: the
    /// profile is not reused until it has exited.
    lingering: Mutex<Option<platform::Child>>,
    /// The exclusive file lock on the profile, taken before the first launch and held
    /// until shutdown, so a second daemon can never start a browser on it.
    profile_lock: std::sync::Mutex<Option<std::fs::File>>,
    /// The project whose sign-in did not end well, and why, until its Done has said so: the
    /// window may have been closed by hand before it.
    sign_in_failure: std::sync::Mutex<Option<(String, BrowserError)>>,
    /// Session cookies lost since this sign-in began: as it switched to the window or back.
    sign_in_lost: std::sync::Mutex<Option<NotKept>>,
    /// The persistent cookies of the browser a sign-in closes, for the next one to start.
    /// Never on disk, and gone when the sign-in is over.
    carried: std::sync::Mutex<Vec<Value>>,
    /// Set once shutdown starts: no startup may publish a browser after it.
    closing: std::sync::atomic::AtomicBool,
    base_dir: Option<PathBuf>,
    /// The profile's directory in `base_dir` ([`profile::name_for_socket`]).
    profile_name: String,
    /// The browser to run instead of the one found on this machine (tests).
    executable: Option<PathBuf>,
    /// Runs the sign-in window headless (tests): everything but the window itself.
    windowless_sign_in: bool,
    /// How long a starting browser may take to answer ([`STARTUP_TIMEOUT`]).
    startup_timeout: Duration,
    idle_stop: Duration,
    /// How long an unused tab keeps drawing ([`REST_AFTER`]).
    rest_after: Duration,
    /// How long a stopped browser may take to exit before it counts as still running.
    exit_wait: Duration,
    /// How long a browser asked to close may take before it is killed ([`GRACEFUL_EXIT`]).
    graceful_exit: Duration,
}

impl Default for BrowserManager {
    fn default() -> Self {
        Self::new(
            pu_core::paths::global_pu_dir()
                .ok()
                .map(|d| d.join("browser")),
        )
    }
}

impl BrowserManager {
    /// `base_dir` holds the profile, screenshots and the browser log (`~/.pu/browser`).
    pub fn new(base_dir: Option<PathBuf>) -> Self {
        Self {
            shared: Arc::new(Shared {
                tabs: Arc::default(),
                browser: Mutex::new(None),
                startup: Mutex::new(()),
                signing_in: std::sync::Mutex::new(None),
                sign_in_failure: std::sync::Mutex::new(None),
                sign_in_lost: std::sync::Mutex::new(None),
                carried: std::sync::Mutex::default(),
                lingering: Mutex::new(None),
                profile_lock: std::sync::Mutex::new(None),
                closing: std::sync::atomic::AtomicBool::new(false),
                base_dir,
                profile_name: profile::SHARED.into(),
                executable: None,
                windowless_sign_in: false,
                startup_timeout: STARTUP_TIMEOUT,
                idle_stop: IDLE_STOP,
                rest_after: REST_AFTER,
                exit_wait: EXIT_WAIT,
                graceful_exit: GRACEFUL_EXIT,
            }),
        }
    }

    fn configure(mut self, set: impl FnOnce(&mut Shared)) -> Self {
        set(Arc::get_mut(&mut self.shared).expect("configured before it is used"));
        self
    }

    /// Use the profile `name` instead of the shared one (a daemon on its own socket).
    pub fn with_profile_name(self, name: String) -> Self {
        self.configure(|shared| shared.profile_name = name)
    }

    /// Stop the browser after `idle` unused instead of 30 minutes.
    pub fn with_idle_stop(self, idle: Duration) -> Self {
        self.configure(|shared| shared.idle_stop = idle)
    }

    /// Let an unused tab sleep after `after` instead of 3 minutes.
    #[doc(hidden)]
    pub fn with_rest_after(self, after: Duration) -> Self {
        self.configure(|shared| shared.rest_after = after)
    }

    /// How long a stopped browser may take to exit (5 s). A zero wait never
    /// confirms an exit: tests use it for a browser that will not go away.
    #[doc(hidden)]
    pub fn with_exit_wait(self, wait: Duration) -> Self {
        self.configure(|shared| shared.exit_wait = wait)
    }

    /// How long a browser asked to close may take before it is killed (20 s).
    #[doc(hidden)]
    pub fn with_graceful_exit(self, wait: Duration) -> Self {
        self.configure(|shared| shared.graceful_exit = wait)
    }

    /// Run `executable` instead of the browser found on this machine, without
    /// touching the process environment other managers read.
    #[doc(hidden)]
    pub fn with_executable(self, executable: PathBuf) -> Self {
        self.configure(|shared| shared.executable = Some(executable))
    }

    /// Sign in without showing a window, so tests need no display and put none on one.
    /// Not in a release build: a person could not see what they sign in to.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn with_windowless_sign_in(self) -> Self {
        self.configure(|shared| shared.windowless_sign_in = true)
    }

    /// How long a starting browser may take to answer (90 s).
    #[doc(hidden)]
    pub fn with_startup_timeout(self, timeout: Duration) -> Self {
        self.configure(|shared| shared.startup_timeout = timeout)
    }

    /// Moves logins kept per project by older versions to the shared profile, if there are
    /// any. Called as the daemon starts; a launch does it too, should this not have.
    pub async fn adopt_old_profiles(&self) {
        let shared = &self.shared;
        let _starting = shared.startup.lock().await;
        let Some(base) = shared.base_dir.as_deref() else {
            return;
        };
        if shared.closing.load(std::sync::atomic::Ordering::SeqCst) || !shared.has_old_profiles() {
            return;
        }
        if let Err(error) = shared.own_profile(base).await {
            tracing::warn!("browser logins not moved yet: {}", error.message);
        }
    }

    /// Stops the browser.
    ///
    /// A startup, stop or sign-in change in flight is waited for, and none may publish a
    /// browser once this has begun; the browser is stopped and waited for rather than just
    /// forgotten.
    pub async fn shutdown(&self) {
        let shared = &self.shared;
        shared
            .closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _starting = shared.startup.lock().await;
        let mut confirmed = true;
        let browser = shared.browser.lock().await.take();
        if let Some(browser) = browser
            && !browser.stop_and_wait(shared.exit_wait).await
        {
            // Kept, so the process stays owned (and is killed when dropped).
            *shared.browser.lock().await = Some(browser);
            confirmed = false;
        }
        let lingering = shared.lingering.lock().await.take();
        if let Err(child) = stop_child(lingering, shared.exit_wait).await {
            *shared.lingering.lock().await = Some(child);
            confirmed = false;
        }
        shared.set_signing_in(None);
        // Tabs that were waiting for a sign-in to finish have no browser to close with.
        for tab in shared.tabs.all() {
            shared.tabs.close(&tab);
        }
        // Released only once the browser is confirmed gone: another daemon could otherwise
        // take the profile and clear the singleton files of a live browser.
        if confirmed {
            *shared
                .profile_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// A tab of `project` with no page, for tests of who may reach it.
    #[cfg(test)]
    pub(crate) fn add_tab_for_test(&self, project: &str) -> Arc<Tab> {
        let tab = Arc::new(new_tab(project));
        self.shared.tabs.insert(&tab);
        tab
    }

    pub(crate) fn available(&self) -> bool {
        self.shared.base_dir.is_some() && self.shared.executable().is_some()
    }

    /// The tab a new attach stream will show. Never starts the browser.
    pub async fn attach(&self, project: &str, tab_id: Option<&str>) -> Result<Arc<Tab>> {
        let tab = self.shared.tabs.resolve(project, tab_id)?;
        if let Some(browser) = self.shared.running().await {
            browser.touch();
        }
        Ok(tab)
    }

    pub async fn handle(&self, project: &str, op: BrowserOp, caller: Caller) -> Response {
        self.shared.answer(project, op, caller, None).await
    }

    /// [`Self::handle`] with what a long reply takes set aside in `parts`.
    pub(crate) async fn reply(
        &self,
        project: &str,
        op: BrowserOp,
        caller: Caller,
        parts: &Parts,
    ) -> Response {
        match op {
            BrowserOp::Snapshot { .. } => {
                let page = || self.handle(project, op.clone(), caller);
                parts.page(page).await.unwrap_or_else(|too_large| {
                    too_large.tell("the page's outline", "read a part of it with `eval`")
                })
            }
            BrowserOp::Eval { .. } | BrowserOp::Console { .. } => {
                parts.once(self.handle(project, op, caller)).await
            }
            _ => parts.cover(self.handle(project, op, caller).await),
        }
    }

    /// A viewer stream's `resize`, applied only while the stream lives: `ended` is
    /// checked once the tab's resize turn comes, so a pane that left while waiting
    /// behind another pane's resize never sets the size for the panes that remain.
    pub async fn resize_for_viewer(
        &self,
        project: &str,
        op: BrowserOp,
        ended: &std::sync::atomic::AtomicBool,
    ) -> Response {
        debug_assert!(matches!(op, BrowserOp::Resize { .. }));
        self.shared
            .answer(project, op, Caller::Viewer, Some(ended))
            .await
    }
}

impl Shared {
    fn closing_error() -> BrowserError {
        BrowserError::new("BROWSER_SHUTTING_DOWN", "the daemon is shutting down")
    }

    /// The project whose person is signing in, if anyone is.
    fn signing_in(&self) -> Option<String> {
        self.signing_in
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_signing_in(&self, project: Option<&str>) {
        *self.signing_in.lock().unwrap_or_else(|e| e.into_inner()) = project.map(str::to_string);
    }

    fn carried(&self) -> std::sync::MutexGuard<'_, Vec<Value>> {
        self.carried.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The sign-in is over. A failure is recorded before anyone can see that it ended.
    fn finish_sign_in(&self, ended: Result<()>) -> Result<()> {
        if let (Err(error), Some(project)) = (&ended, self.signing_in()) {
            *self
                .sign_in_failure
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some((project, error.clone()));
        }
        self.carried().clear();
        self.set_signing_in(None);
        ended
    }

    /// Why `project`'s sign-in did not end well, once.
    fn take_sign_in_failure(&self, project: &str) -> Option<BrowserError> {
        self.sign_in_failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_if(|(starter, _)| starter == project)
            .map(|(_, error)| error)
    }

    /// Remembers what `browser` lost of the session cookies as it last started or closed.
    fn note_lost(&self, browser: &Instance) {
        if let Some(lost) = browser.not_kept() {
            self.lose(lost);
        }
    }

    /// The running browser. A dead one stays in its slot: only `get_or_launch` and a
    /// sign-in take it out, after stopping it and waiting for it to exit, so its profile is
    /// never reused while the old process lives.
    async fn running(&self) -> Option<Arc<Instance>> {
        self.browser
            .lock()
            .await
            .as_ref()
            .filter(|instance| instance.is_usable())
            .cloned()
    }

    /// The headless browser, started if need be, with an open counted on it. Refused
    /// while a person signs in.
    async fn get_or_launch(&self) -> Result<Arc<Instance>> {
        let _starting = self.startup.lock().await;
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Self::closing_error());
        }
        if self.signing_in().is_some() {
            return Err(signing_in_error());
        }
        let dead = {
            let mut browser = self.browser.lock().await;
            match browser.as_ref() {
                Some(instance) if instance.is_usable() => {
                    // Counted while the slot is held, so a Close cannot retire it in between.
                    instance
                        .pending_opens
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return Ok(instance.clone());
                }
                _ => browser.take(),
            }
        };
        if let Some(dead) = dead
            && !dead.stop_and_wait(self.exit_wait).await
        {
            // Its profile is reused next: never while the old process may live.
            *self.browser.lock().await = Some(dead);
            return Err(still_exiting_error());
        }
        let instance = self.launch(None).await?;
        // Shutdown began while this browser started: it never becomes reachable.
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            // Not confirmed gone: kept, so shutdown (waiting on the startup lock)
            // finds it, keeps owning it and keeps its profile locked.
            if !instance.stop_and_wait(self.exit_wait).await {
                *self.browser.lock().await = Some(instance);
            }
            return Err(Self::closing_error());
        }
        instance
            .pending_opens
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.browser.lock().await = Some(instance.clone());
        Ok(instance)
    }

    /// Stops the browser once no project has a tab but `closing` and no open is in
    /// progress. True when it was taken out of use (even if its exit is not yet
    /// confirmed: it is then kept, so the next open waits for it).
    ///
    /// The last tab is closed this way rather than with `Target.closeTarget`, which makes
    /// Chromium quit on its own on Windows and Linux (not macOS). That exit beats the
    /// graceful close: the daemon finds the pipe gone, so it neither saves the session
    /// cookies nor asks for `Browser.close`, and a cookie set just before is lost
    /// (MESH-ISSUE.75).
    async fn retire(&self, instance: &Arc<Instance>, closing: Option<&str>) -> bool {
        let _starting = self.startup.lock().await;
        self.retire_locked(instance, closing).await
    }

    /// [`Shared::retire`] for a caller that holds the startup lock.
    async fn retire_locked(&self, instance: &Arc<Instance>, closing: Option<&str>) -> bool {
        let retired = {
            let mut browser = self.browser.lock().await;
            let same = browser
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, instance));
            let unused = self.tabs.has_only(closing)
                && self.signing_in().is_none()
                && instance
                    .pending_opens
                    .load(std::sync::atomic::Ordering::SeqCst)
                    == 0;
            if same && unused { browser.take() } else { None }
        };
        let Some(retired) = retired else {
            return false;
        };
        if !retired.stop_and_wait(self.exit_wait).await {
            // Not confirmed gone: keep owning it, so the next open waits for it.
            *self.browser.lock().await = Some(retired);
        }
        true
    }

    /// Opens `url` in the sign-in window, opening the window first if there is none.
    ///
    /// `tab_id` moves into it, and returns to the headless browser on the page the window
    /// left it on; without one, `url` gets a tab of its own.
    async fn sign_in(
        self: &Arc<Self>,
        project: &str,
        tab_id: Option<&str>,
        url: Option<String>,
    ) -> Result<Response> {
        let starting = self.startup.lock().await;
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Self::closing_error());
        }
        let url = url.filter(|url| !url.trim().is_empty());
        let requested = url.is_some();
        let mut moved = match tab_id {
            Some(id) => Some(self.tabs.resolve(project, Some(id))?),
            None if url.is_none() => self.tabs.resolve(project, None).ok(),
            None => None,
        };
        let mut url = url.or_else(|| moved.as_ref().and_then(|tab| tab.sign_in_address()));
        let open = self
            .running()
            .await
            .filter(|browser| browser.sign_in.is_some());
        let opened = open.is_none();
        let window = match open {
            Some(window) => window,
            None => self.open_window(project).await?,
        };
        // Every project's: the headless browser had to close for the window.
        let lost = if opened { self.sign_in_lost() } else { None };
        window.touch();
        if moved.as_ref().is_some_and(|tab| tab.page().is_some()) {
            // Already in the window, where the person may be typing: never reload it. A
            // new address gets a tab of its own.
            if requested {
                moved = None;
            } else {
                url = None;
            }
        }
        let tab = moved.unwrap_or_else(|| Arc::new(new_tab(project)));
        if let Some(starter) = &window.sign_in {
            tab.begin_sign_in(starter);
        }
        tab.set_kept(true);
        tab.use_now();
        if tab.page().is_none()
            && let Err(error) = window.show(&tab).await
        {
            // A window with no page of its own would never be closed by hand.
            if window.own_tabs().is_empty() {
                let closed = self.close_window(&window).await;
                self.take_sign_in_failure(project); // said here
                closed?;
            }
            return Err(error);
        }
        drop(starting);
        if let Some(page) = tab.page() {
            if let Some(url) = &url
                && let Err(error) = navigate(&page, &tab, url).await
            {
                // The window shows why, and the person can type another address there.
                tracing::debug!("sign-in page did not load: {}", error.message);
            }
            let _ = page.call("Page.bringToFront", json!({})).await;
        }
        if let Some(lost) = lost {
            return Err(BrowserError::new(
                "BROWSER_SIGN_IN_NOT_KEPT",
                format!(
                    "the sign-in window is open, but some sites, in any project, may ask to sign in again: {lost}"
                ),
            ));
        }
        Ok(Response::BrowserTab {
            tab: tab.info(),
            reused: false,
        })
    }

    /// Replaces the headless browser with a window on the same profile (closed gracefully
    /// first, so nothing signed in is lost). Every project's tabs wait without a page. The
    /// caller holds the startup lock.
    async fn open_window(self: &Arc<Self>, project: &str) -> Result<Arc<Instance>> {
        let cannot = !self.windowless_sign_in
            && (self.executable().is_some_and(|e| !launch::can_sign_in(&e))
                || !launch::has_display());
        if cannot {
            return Err(BrowserError::new(
                "BROWSER_NO_WINDOW",
                "this machine's browser cannot open a window (no display, or only chrome-headless-shell); sign in on a machine with Chrome and a screen",
            ));
        }
        self.set_signing_in(Some(project));
        *self
            .sign_in_failure
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self.sign_in_lost.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let current = self.browser.lock().await.take();
        if let Some(current) = &current {
            // No op may land on it from here on.
            current
                .closing
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let pages = current.as_ref().map(|browser| browser.page_sessions());
        for tab in self.tabs.all() {
            tab.begin_sign_in(project);
            tab.set_kept(true);
            tab.unbind();
        }
        if let Some(current) = current {
            let exited = current
                .stop_pages_and_wait(
                    &pages.unwrap_or_default(),
                    self.exit_wait,
                    Some(&self.carried),
                )
                .await;
            self.note_lost(&current);
            if !exited {
                *self.browser.lock().await = Some(current);
                let failed = self.abandon_tabs(BrowserError::new(
                    "BROWSER_LAUNCH_FAILED",
                    "the sign-in did not start, because the browser has not exited, and every project's tabs are closed; open them again shortly",
                ));
                self.take_sign_in_failure(project); // said here
                return failed;
            }
        }
        match self.launch(Some(project)).await {
            Ok(window) => {
                self.note_lost(&window);
                *self.browser.lock().await = Some(window.clone());
                tokio::spawn(watch_sign_in(Arc::downgrade(self), Arc::downgrade(&window)));
                Ok(window)
            }
            Err(error) => {
                // The caller hears why there is no window, and what that cost.
                let reopened = self.reopen_tabs().await;
                self.take_sign_in_failure(project); // said here
                Err(match reopened {
                    Ok(()) => error,
                    Err(back) => BrowserError::new(
                        error.code,
                        format!("{}; {}", error.message, back.message),
                    ),
                })
            }
        }
    }

    /// Saves an open sign-in window's session cookies, leaving its pages alone: only the
    /// save as it closes waits for them. Holds the startup lock, so that one comes after
    /// this and an older read never replaces the last.
    async fn save_open_window(&self, window: &Instance) {
        if let Ok(_starting) = self.startup.try_lock()
            && window.is_usable()
            && let Some(persistent) = window.save_cookies(&[]).await
        {
            *self.carried() = persistent;
        }
    }

    /// Ends the sign-in, once: closes the window if it is still open, and puts every
    /// project's tabs back in the headless browser.
    async fn end_sign_in(self: &Arc<Self>, window: &Arc<Instance>) {
        let _starting = self.startup.lock().await;
        if let Err(error) = self.close_window(window).await {
            tracing::warn!("{}", error.message);
        }
    }

    /// `end_sign_in` for a caller that holds the startup lock. Fails when the tabs did not
    /// come back, or not every sign-in was kept.
    async fn close_window(&self, window: &Arc<Instance>) -> Result<()> {
        {
            let mut browser = self.browser.lock().await;
            if !browser
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, window))
            {
                return Ok(()); // already ended
            }
            browser.take();
        }
        if window.is_usable() {
            // Closed by Done: every page still open in the window comes back, including
            // those the person opened there.
            for tab in window.own_tabs() {
                tab.set_kept(true);
            }
        }
        let pages = window.page_sessions();
        if !window
            .stop_pages_and_wait(&pages, self.exit_wait, Some(&self.carried))
            .await
        {
            *self.browser.lock().await = Some(window.clone());
            return self.abandon_tabs(BrowserError::new(
                "BROWSER_LAUNCH_FAILED",
                "the sign-in ended, but its browser has not exited, and every project's tabs are closed; open them again shortly",
            ));
        }
        self.note_lost(window);
        self.reopen_tabs().await
    }

    /// What the sign-in has lost so far.
    fn sign_in_lost(&self) -> Option<NotKept> {
        self.sign_in_lost
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Notes a loss for Done to report. An earlier one keeps its reason.
    fn lose(&self, lost: NotKept) {
        self.sign_in_lost
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(lost);
    }

    /// Whether the sign-ins all made it through.
    fn sign_ins_kept(&self) -> Result<()> {
        let lost = self
            .sign_in_lost
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match lost {
            None => Ok(()),
            Some(lost) => Err(BrowserError::new(
                "BROWSER_SIGN_IN_NOT_KEPT",
                format!("the sign-in ended, but some sites may ask to sign in again: {lost}"),
            )),
        }
    }

    /// Shows the waiting tabs in a new headless browser, each at its last address and with
    /// the id it had. Fails when they did not come back, or not every sign-in was
    /// kept. The caller holds the startup lock.
    async fn reopen_tabs(&self) -> Result<()> {
        for tab in self.tabs.all() {
            if tab.take_close_due() {
                self.tabs.close(&tab);
            }
        }
        let tabs = self.tabs.all();
        // With no tab to show, a browser still starts to take the cookies.
        let unchecked = !self.carried().is_empty();
        let closing = self.closing.load(std::sync::atomic::Ordering::SeqCst);
        if closing || (tabs.is_empty() && !unchecked) {
            if unchecked {
                self.lose(NotKept::Unchecked);
            }
            return self.finish_sign_in(self.sign_ins_kept());
        }
        let not_reopened = |error: BrowserError| {
            self.abandon_tabs(BrowserError::new(
                error.code,
                format!(
                    "the sign-in ended, but the browser did not start again, and every project's tabs are closed: {}",
                    error.message
                ),
            ))
        };
        let instance = match self.launch(None).await {
            Ok(instance) => instance,
            Err(error) => return not_reopened(error),
        };
        self.note_lost(&instance);
        if tabs.is_empty() {
            // Closed before the sign-in ends, so Done can say what that lost.
            if !instance.is_usable() {
                self.lose(NotKept::Gone); // by itself: nothing asks it for its cookies
            }
            if !instance.stop_and_wait(self.exit_wait).await {
                *self.browser.lock().await = Some(instance);
                return self.abandon_tabs(BrowserError::new(
                    "BROWSER_LAUNCH_FAILED",
                    "the sign-in ended, but its browser has not exited; open the page again shortly",
                ));
            }
            self.note_lost(&instance);
            return self.finish_sign_in(self.sign_ins_kept());
        }
        *self.browser.lock().await = Some(instance.clone());
        let mut loading = tokio::task::JoinSet::new();
        let (mut shown, mut failure) = (0, None);
        for tab in tabs {
            let address = tab.address();
            if tab.is_closed() {
                continue; // closed while it waited
            }
            if let Err(error) = instance.show(&tab).await {
                tracing::warn!("could not reopen a tab after a sign-in: {}", error.message);
                failure = Some(error);
                continue;
            }
            shown += 1;
            tab.end_sign_in();
            if let Some(url) = address
                && let Some(page) = tab.page()
            {
                loading.spawn(async move {
                    if let Err(error) = navigate(&page, &tab, &url).await {
                        tracing::debug!("reopened tab did not load: {}", error.message);
                    }
                });
            }
        }
        let loaded = async { while loading.join_next().await.is_some() {} };
        if tokio::time::timeout(REOPEN_WAIT, loaded).await.is_err() {
            loading.detach_all(); // a slow page goes on loading
        }
        let ended = match failure {
            // Every tab went with a browser that exited again.
            _ if shown > 0 && !instance.is_usable() => not_reopened(BrowserError::new(
                "BROWSER_CLOSED",
                "it exited while the tabs were reopening",
            )),
            Some(error) if shown == 0 => not_reopened(error),
            _ => self.finish_sign_in(self.sign_ins_kept()),
        };
        // None may be left, if none could be shown.
        self.retire_locked(&instance, None).await;
        ended
    }

    /// There is no browser to put the waiting tabs in: close them, so panes offer to
    /// reopen their page. The sign-in ends with `error`.
    fn abandon_tabs<T>(&self, error: BrowserError) -> Result<T> {
        for tab in self.tabs.all() {
            self.tabs.close(&tab);
        }
        self.finish_sign_in(Err(error.clone()))?;
        Err(error)
    }

    /// A tab a person opens while someone is signing in: it waits with the others, and
    /// loads once the window closes. None if the sign-in has just ended.
    async fn open_waiting(&self, project: &str, url: Option<&str>) -> Option<Arc<Tab>> {
        let _starting = self.startup.lock().await;
        let starter = self.signing_in()?;
        let tab = Arc::new(new_tab(project));
        tab.begin_sign_in(&starter);
        if let Some(url) = url {
            let url = normalize_url(url);
            tab.set_requested(&url);
            tab.set_page(Some(&url), None);
        }
        self.tabs.insert(&tab);
        Some(tab)
    }

    /// The browser to run: the test's, else the one on this machine.
    fn executable(&self) -> Option<PathBuf> {
        self.executable.clone().or_else(|| {
            let path = std::env::var_os("PATH");
            let configured = std::env::var_os(launch::BROWSER_ENV);
            launch::find_browser(configured.as_deref(), path.as_deref())
        })
    }

    /// Starts the browser: headless, or as `sign_in`'s window. The caller holds the
    /// startup lock.
    async fn launch(&self, sign_in: Option<&str>) -> Result<Arc<Instance>> {
        let mode = match sign_in {
            Some(_) if !self.windowless_sign_in => launch::Mode::SignIn,
            _ => launch::Mode::Headless,
        };
        let executable = self.executable().ok_or_else(|| {
            BrowserError::new(
                "BROWSER_NOT_FOUND",
                format!(
                    "no Chrome, Chromium, Edge or Brave found on this machine; install one or set {} to its executable",
                    launch::BROWSER_ENV
                ),
            )
        })?;
        let base = self.base_dir.clone().ok_or_else(|| {
            BrowserError::new("BROWSER_ERROR", "no home directory for the browser profile")
        })?;
        // A failed earlier startup's browser must be gone before its profile is reused.
        let lingering = self.lingering.lock().await.take();
        if let Err(child) = stop_child(lingering, self.exit_wait).await {
            *self.lingering.lock().await = Some(child);
            return Err(still_exiting_error());
        }
        // Only the profile's owner may prepare Chromium's singleton files.
        self.own_profile(&base).await?;
        let profile = base.join(&self.profile_name);
        for dir in [&profile, &base.join("screenshots")] {
            private_dir(dir)?;
        }
        platform::prepare_profile(&profile).await.map_err(|e| {
            BrowserError::new(
                "BROWSER_PROFILE_IN_USE",
                format!("{}: {e}", profile.display()),
            )
        })?;
        let args = launch::args(&profile, platform::as_root(), mode);
        let log = base.join("chromium.log");
        // A window answers for its own Bluetooth permission (phone passkeys) on macOS.
        let own_permissions = mode == launch::Mode::SignIn;
        let launched = platform::spawn(&executable, &args, Some(&log), own_permissions)
            .await
            .map_err(|e| {
                BrowserError::new(
                    "BROWSER_LAUNCH_FAILED",
                    format!("could not start {}: {e}", executable.display()),
                )
            })?;
        let pid = launched.child.id();
        #[cfg(windows)]
        if let Err(error) = platform::record_browser(&profile, &launched.child, &executable) {
            tracing::warn!(%error, "could not record the browser for its profile's next reuse");
        }
        let mut child = Some(launched.child);
        let cdp = Cdp::start(launched.reader, launched.writer);
        let events = cdp.subscribe();
        // The handshake gets the startup budget, but a browser that exits
        // during it (a crash, a bad profile) fails the open at once.
        let started = {
            let exited = async {
                if let Some(child) = child.as_mut()
                    && child.wait().await.is_ok()
                {
                    return;
                }
                // Exit cannot be watched here: rely on the pipe closing.
                std::future::pending::<()>().await
            };
            tokio::select! {
                started = initialize(&cdp, &executable, &log, self.startup_timeout) => started,
                () = exited => Err(BrowserError::new(
                    "BROWSER_LAUNCH_FAILED",
                    format!(
                        "{} exited while starting; see {}",
                        executable.display(),
                        log.display()
                    ),
                )),
            }
        };
        let initial = match started {
            Ok(initial) => initial,
            Err(error) => {
                // Own the process until it has exited: a retry reuses its profile.
                if let Err(child) = stop_child(child.take(), self.exit_wait).await {
                    *self.lingering.lock().await = Some(child);
                }
                return Err(error);
            }
        };
        // Before any tab opens, so the first page already has them.
        let restored = session_cookies::restore(&cdp, &profile).await;
        let carried = std::mem::take(&mut *self.carried());
        let put_back = session_cookies::put_back(&cdp, carried).await;
        tracing::info!(pid, sign_in = sign_in.is_some(), browser = %executable.display(), "browser started");
        let instance = Arc::new(Instance {
            cdp: cdp.clone(),
            pid,
            child: std::sync::Mutex::new(child),
            tabs: self.tabs.clone(),
            initial_targets: initial,
            shown: std::sync::atomic::AtomicBool::new(false),
            creating: Mutex::new(()),
            last_used: std::sync::Mutex::new(tokio::time::Instant::now()),
            pending_opens: std::sync::atomic::AtomicUsize::new(0),
            closing: std::sync::atomic::AtomicBool::new(false),
            profile,
            graceful_exit: self.graceful_exit,
            not_kept: std::sync::Mutex::new(None),
            sign_in: sign_in.map(str::to_string),
        });
        instance.note_kept(restored.and(put_back));
        tokio::spawn(pump(Arc::downgrade(&instance), cdp, events));
        tokio::spawn(stop_when_idle(
            Arc::downgrade(&instance),
            self.idle_stop,
            self.rest_after,
        ));
        Ok(instance)
    }

    fn has_old_profiles(&self) -> bool {
        // A daemon on its own socket leaves the person's logins to the default one.
        self.profile_name == profile::SHARED
            && self.base_dir.as_deref().is_some_and(profile::has_old)
    }

    /// Takes (once per daemon) an exclusive lock on the profile, held until shutdown, and
    /// moves the old per-project logins into it if there are any. Refused while another
    /// process holds it; a lock left by a process that died is released by the kernel, so a
    /// stale profile is still reclaimed.
    async fn own_profile(&self, base: &Path) -> Result<()> {
        private_dir(base)?;
        // A process forked in this daemon (an agent) holds a copy of every descriptor,
        // this lock's included, until it execs, so a lock just released here can still read
        // as held for a moment.
        let deadline = tokio::time::Instant::now() + PROFILE_LOCK_WAIT;
        loop {
            match self.try_own_profile(base) {
                Err(error)
                    if error.code == "BROWSER_PROFILE_IN_USE"
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(PROFILE_LOCK_RETRY).await;
                }
                result => break result?,
            }
        }
        // Before the shared profile can be created: an empty one there would leave the
        // logins behind.
        let deadline = tokio::time::Instant::now() + ADOPT_WAIT;
        while self.has_old_profiles() {
            let base = base.to_path_buf();
            let adopted = tokio::task::spawn_blocking(move || profile::adopt(&base))
                .await
                .map_err(|e| BrowserError::new("BROWSER_ERROR", e.to_string()))?;
            match adopted {
                Ok(()) => break,
                Err(profile::AdoptError::Held(_)) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(PROFILE_LOCK_RETRY).await;
                }
                Err(error) => {
                    let code = match error {
                        profile::AdoptError::Held(_) => "BROWSER_PROFILE_IN_USE",
                        profile::AdoptError::Io { .. } => "BROWSER_ERROR",
                    };
                    return Err(BrowserError::new(
                        code,
                        format!("could not move the browser's logins: {error}"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn try_own_profile(&self, base: &Path) -> Result<()> {
        let mut held = self.profile_lock.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_some() {
            return Ok(());
        }
        let path = base.join(format!("{}.lock", self.profile_name));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| BrowserError::new("BROWSER_ERROR", format!("{}: {e}", path.display())))?;
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => {}
            Err(fs4::TryLockError::WouldBlock) => {
                return Err(BrowserError::new(
                    "BROWSER_PROFILE_IN_USE",
                    format!(
                        "another PurePoint daemon is using this machine's browser profile ({}); stop it or use its socket",
                        base.join(&self.profile_name).display()
                    ),
                ));
            }
            Err(fs4::TryLockError::Error(e)) => {
                return Err(BrowserError::new(
                    "BROWSER_ERROR",
                    format!("{}: {e}", path.display()),
                ));
            }
        }
        *held = Some(file);
        Ok(())
    }

    async fn answer(
        self: &Arc<Self>,
        project: &str,
        op: BrowserOp,
        caller: Caller,
        ended: Option<&std::sync::atomic::AtomicBool>,
    ) -> Response {
        match self.run(project, op, caller, ended).await {
            Ok(response) => response,
            // The browser closed under the op because a sign-in began.
            Err(error) if error.code == "BROWSER_CLOSED" && self.signing_in().is_some() => {
                signing_in_error().into_response()
            }
            Err(error) => error.into_response(),
        }
    }

    async fn run(
        self: &Arc<Self>,
        project: &str,
        op: BrowserOp,
        caller: Caller,
        ended: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Response> {
        match op {
            BrowserOp::List => {
                let tabs = self.tabs.of(project).iter().map(|t| t.info()).collect();
                return Ok(Response::BrowserTabs { tabs });
            }
            BrowserOp::SignIn { done: true, .. } => {
                let starter = self.signing_in();
                if starter.as_deref().is_some_and(|starter| starter != project) {
                    return Err(BrowserError::new(
                        "BROWSER_SIGNING_IN",
                        "the sign-in was started in another project; finish it there, or close the browser window",
                    ));
                }
                // Panes offer Done from the start: a window still opening is waited for, then
                // closed. Another project's sign-in may have begun during the wait, and that
                // window stays.
                let _starting = match starter {
                    Some(_) => Some(self.startup.lock().await),
                    None => None,
                };
                // Closed by hand first, and it did not end well. Asked before looking for a
                // window: one that would not exit is still there.
                if let Some(error) = self.take_sign_in_failure(project) {
                    return Err(error);
                }
                let window = self.browser.lock().await.clone();
                if let Some(window) = window.filter(|browser| {
                    starter.is_some() && browser.sign_in.as_deref() == Some(project)
                }) {
                    let ended = self.close_window(&window).await;
                    self.take_sign_in_failure(project); // said here
                    ended?;
                }
                return Ok(Response::Ok);
            }
            BrowserOp::SignIn { tab_id, url, .. } => {
                return self.sign_in(project, tab_id.as_deref(), url).await;
            }
            BrowserOp::Open { url, opener } => return self.open(project, url, opener).await,
            BrowserOp::Close { tab_id } => {
                let tab = self.tabs.resolve(project, tab_id.as_deref())?;
                // Whoever asks: the window ends with its last page, and the person may be
                // typing there. The close is remembered, or a pane closed meanwhile would
                // leave its tab open with nothing showing it.
                let refuse = || {
                    tab.want_close();
                    Err(BrowserError::new(
                        "BROWSER_SIGNING_IN",
                        "a person is signing in to a site in this machine's browser window; this tab closes when they finish, unless it is used again before",
                    ))
                };
                // No sign-in starts or ends until this returns: a close is either remembered
                // before the tabs are put back, or waits until they are and then goes through.
                let _starting = self.startup.lock().await;
                if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(Self::closing_error());
                }
                if self.signing_in().is_some() {
                    return refuse();
                }
                let page = match tab.page() {
                    Some(page) if page.window => return refuse(),
                    Some(page) => page,
                    None => {
                        self.tabs.close(&tab);
                        return Ok(Response::Ok);
                    }
                };
                let Some(instance) = self.running().await else {
                    self.tabs.close(&tab);
                    return Ok(Response::Ok);
                };
                if self.retire_locked(&instance, Some(&tab.id)).await {
                    return Ok(Response::Ok);
                }
                // The tab is forgotten only once Chromium has closed it: a close that
                // did not get through leaves it listed, so it can be closed again.
                instance.close_target(&page.target_id).await?;
                self.tabs.close(&tab);
                self.retire_locked(&instance, None).await;
                return Ok(Response::Ok);
            }
            _ => {}
        }

        let signing_in = self.signing_in().is_some();
        if signing_in && caller == Caller::Agent {
            return Err(signing_in_error());
        }
        let tab = self.tabs.resolve(project, op.tab_id())?;
        if let Some(instance) = self.running().await {
            instance.touch();
        }
        if op.acts_on_page() && caller == Caller::Agent && tab.driver() == BrowserDriver::Human {
            return Err(BrowserError::new(
                "BROWSER_HUMAN_DRIVING",
                "a person is driving this tab; wait for them to hand it back",
            ));
        }
        if let BrowserOp::Resize {
            width,
            height,
            scale,
            ..
        } = op
        {
            return resize(&tab, viewer_viewport(width, height, scale), ended).await;
        }
        let page = tab.page();
        // The window is on this machine's screen: only the person there drives it.
        if caller == Caller::RemoteViewer
            && (signing_in || page.as_ref().is_some_and(|page| page.window))
        {
            return Err(signing_in_error());
        }
        tab.use_now();
        let Some(page) = page else {
            return match op {
                // Saying so for every key would not help.
                BrowserOp::Input { .. } => Ok(Response::Ok),
                _ => Err(signing_in_error()),
            };
        };
        let page = &*page;
        match op {
            BrowserOp::Open { .. }
            | BrowserOp::List
            | BrowserOp::Close { .. }
            | BrowserOp::Resize { .. }
            | BrowserOp::SignIn { .. } => unreachable!(),
            BrowserOp::Navigate { url, .. } => {
                navigate(page, &tab, &url).await?;
                Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: false,
                })
            }
            BrowserOp::History { direction, .. } => {
                history(page, &tab, direction).await?;
                Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: false,
                })
            }
            BrowserOp::Snapshot { .. } => {
                // Refs continue one sequence per tab (e3 never comes back), so an agent's
                // ref from an earlier snapshot of the same page cannot name a new element.
                let _snapshotting = tab.lock_snapshot().await;
                let first = tab.next_ref();
                let mark = tab.document_mark();
                let tree = page.call("Accessibility.getFullAXTree", json!({})).await?;
                let nodes = tree
                    .get("nodes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let snapshot = snapshot::format_from(&nodes, first);
                // The page may have navigated while the outline was built; its refs
                // would then point into a document that is gone.
                let used = snapshot.refs.len();
                let Some(info) = tab.store_refs_for(&mark, snapshot.refs) else {
                    return Err(BrowserError::new(
                        "BROWSER_PAGE_CHANGED",
                        "the page navigated while it was read; take a new snapshot",
                    ));
                };
                tab.advance_refs(used);
                Ok(Response::BrowserSnapshot {
                    tab: info,
                    tree: snapshot.tree,
                })
            }
            BrowserOp::Click { element, .. } => {
                let (backend, mark) = element_ref(&tab, &element)?;
                let (x, y) = element_center(page, backend).await?;
                // The coordinates belong to `mark`: a click after a navigation would
                // land on whatever the new page has there.
                click(page, &tab, &mark, x, y).await?;
                Ok(Response::Ok)
            }
            BrowserOp::Type {
                element,
                text,
                submit,
                ..
            } => {
                if let Some(element) = element {
                    let (backend, mark) = element_ref(&tab, &element)?;
                    focus_and_select(page, backend).await?;
                    ensure_on(&tab, &mark)?;
                }
                page.call("Input.insertText", json!({ "text": text }))
                    .await?;
                if submit {
                    press(page, "Enter").await?;
                }
                Ok(Response::Ok)
            }
            BrowserOp::Press { key, .. } => {
                press(page, &key).await?;
                Ok(Response::Ok)
            }
            BrowserOp::Scroll { dx, dy, .. } => {
                let viewport = tab.viewport();
                page.call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": f64::from(viewport.width) / 2.0,
                        "y": f64::from(viewport.height) / 2.0,
                        "deltaX": dx,
                        "deltaY": dy,
                    }),
                )
                .await?;
                Ok(Response::Ok)
            }
            BrowserOp::Screenshot {
                path, full_page, ..
            } => {
                let dir = self.base_dir.as_deref().map(|dir| dir.join("screenshots"));
                let path = screenshot(page, &tab.id, dir.as_deref(), path, full_page).await?;
                Ok(Response::BrowserScreenshot {
                    tab_id: tab.id.clone(),
                    path,
                })
            }
            BrowserOp::Picture { full_page, .. } => {
                let png = capture(page, full_page).await?;
                let made =
                    tokio::task::spawn_blocking(move || crate::picture::pictures(&png, full_page));
                let (pictures, goes_on) = made
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|made| made.map_err(|e| e.to_string()))
                    .map_err(|e| BrowserError::new("BROWSER_ERROR", e))?;
                Ok(Response::Pictures {
                    of: tab.id.clone(),
                    pictures,
                    goes_on,
                })
            }
            BrowserOp::Console { clear, .. } => Ok(Response::BrowserConsole {
                tab_id: tab.id.clone(),
                entries: tab.console(clear),
            }),
            BrowserOp::Eval { expression, .. } => {
                let value = evaluate(page, &expression).await?;
                Ok(Response::BrowserEvalResult {
                    tab_id: tab.id.clone(),
                    value,
                })
            }
            BrowserOp::Wait {
                text, timeout_ms, ..
            } => {
                let timeout = timeout_ms
                    .map(Duration::from_millis)
                    .unwrap_or(DEFAULT_WAIT)
                    .min(MAX_WAIT);
                wait(page, &tab, text.as_deref(), timeout).await?;
                Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: false,
                })
            }
            BrowserOp::Control { driver, .. } => {
                // Control belongs to a person at a pane: with no pane watching the tab,
                // nobody could hand it back, so a human driver needs a viewer.
                // Checked and set as one step with the viewer count (`take_control`),
                // so the last pane leaving cannot slip in between. Handing back
                // needs no pane.
                if driver == BrowserDriver::Human {
                    if !tab.take_control() {
                        return Err(BrowserError::new(
                            "BROWSER_NO_VIEWER",
                            "take control from a browser pane showing this tab",
                        ));
                    }
                } else {
                    tab.set_driver(driver);
                }
                Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: false,
                })
            }
            BrowserOp::Input { event, .. } => {
                dispatch_input(page, &event);
                Ok(Response::Ok)
            }
            BrowserOp::FrameAck { .. } => Err(BrowserError::new(
                "ATTACH_REQUIRED",
                "frame_ack is only meaningful on a browser_attach stream",
            )),
        }
    }

    async fn open(
        self: &Arc<Self>,
        project: &str,
        url: Option<String>,
        opener: Option<String>,
    ) -> Result<Response> {
        let url = url.filter(|u| !u.trim().is_empty());
        let instance = loop {
            if opener.is_some() && self.signing_in().is_some() {
                return Err(signing_in_error());
            }
            match self.get_or_launch().await {
                Ok(instance) => break instance,
                Err(error) if error.code == "BROWSER_SIGNING_IN" && opener.is_none() => {
                    if let Some(tab) = self.open_waiting(project, url.as_deref()).await {
                        return Ok(Response::BrowserTab {
                            tab: tab.info(),
                            reused: false,
                        });
                    }
                }
                Err(error) => return Err(error),
            }
        };
        instance.touch();
        let opened = self.open_in(&instance, project, url, opener).await;
        // Counted as a pending open from inside `get_or_launch`.
        instance
            .pending_opens
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if opened.is_err() {
            self.retire(&instance, None).await;
        }
        opened
    }

    async fn open_in(
        &self,
        instance: &Arc<Instance>,
        project: &str,
        url: Option<String>,
        opener: Option<String>,
    ) -> Result<Response> {
        // An agent opening a page it already has open gets that page back, reloaded.
        if let (Some(agent), Some(url)) = (&opener, &url) {
            let address = normalize_url(url);
            let open = self.tabs.of(project).into_iter().find(|tab| {
                tab.info().opener.as_deref() == Some(agent.as_str()) && tab.shows(&address)
            });
            if let Some(tab) = open
                && let Some(page) = tab.page()
            {
                tab.use_now();
                if tab.driver() != BrowserDriver::Human {
                    navigate(&page, &tab, url).await?;
                }
                return Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: true,
                });
            }
        }
        let tab = Arc::new(new_tab(project));
        tab.set_opener(opener);
        instance.show(&tab).await?;
        if let Some(url) = url
            && let Some(page) = tab.page()
            && let Err(error) = navigate(&page, &tab, &url).await
        {
            // The caller never learns this tab's id, so it must not linger: a retry would
            // open another beside it. Forgotten only once Chromium closed it (or is gone
            // itself); a close that did not get through leaves it listed (closable, and
            // stopped with its browser when idle).
            let closed = instance.close_target(&page.target_id).await;
            if closed.is_ok() || !instance.is_usable() {
                self.tabs.close(&tab);
            }
            return Err(error);
        }
        Ok(Response::BrowserTab {
            tab: tab.info(),
            reused: false,
        })
    }
}

/// Gives the tab's page the size a pane asks for. One resize at a time per tab, across all
/// its viewers: check, apply and record as one step, so the record matches what Chromium
/// uses.
async fn resize(
    tab: &Tab,
    viewport: Viewport,
    ended: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Response> {
    let _resizing = tab.lock_resize().await;
    if ended.is_some_and(|ended| ended.load(std::sync::atomic::Ordering::SeqCst)) {
        return Ok(Response::Ok);
    }
    let Some(page) = tab.page().filter(|page| !page.window) else {
        // The sign-in window sets its pages' size, and a waiting tab has no page: this
        // size is applied when the tab is back in the headless browser.
        tab.set_viewport(viewport);
        return Ok(Response::Ok);
    };
    if !tab.viewport_is(viewport) {
        // Recorded only once Chromium accepts it, so a failed resize is retried.
        // A failure may still have applied part of it (a timeout after Chromium
        // got the command): the record is then marked unknown, so the next
        // request for any size, the recorded one included, is applied.
        if let Err(error) = apply_viewport(&page, viewport).await {
            tab.viewport_unknown();
            return Err(error);
        }
        tab.set_viewport(viewport);
        tab.recast(&page);
    }
    Ok(Response::Ok)
}

/// The page size a pane asks for, within what Chromium can show.
fn viewer_viewport(width: u32, height: u32, scale: f64) -> Viewport {
    Viewport {
        width: width.clamp(200, 4000),
        height: height.clamp(150, 4000),
        scale: if scale.is_finite() {
            scale.clamp(1.0, 3.0)
        } else {
            1.0
        },
    }
}

fn private_dir(dir: &Path) -> Result<()> {
    platform::create_private_dir(dir)
        .map_err(|e| BrowserError::new("BROWSER_ERROR", format!("{}: {e}", dir.display())))
}

fn still_exiting_error() -> BrowserError {
    BrowserError::new(
        "BROWSER_LAUNCH_FAILED",
        "the previous browser has not exited yet; try again shortly",
    )
}

fn signing_in_error() -> BrowserError {
    BrowserError::new(
        "BROWSER_SIGNING_IN",
        "a person is signing in to a site in this machine's browser window; every project's browser waits. Retry when they finish: they click Done in the pane, or close the window",
    )
}

/// How often an open sign-in window's session cookies are saved, for when its browser
/// exits before the daemon can ask it for them: the person quits it, or, on Windows and
/// Linux, closes its last window. What was set since the last save is then lost.
const SIGN_IN_SAVE: Duration = Duration::from_secs(1);

/// Ends the sign-in once the person has closed the window's last tab, or its browser has
/// gone, saving its session cookies until then.
async fn watch_sign_in(shared: Weak<Shared>, window: Weak<Instance>) {
    let mut since_save = Duration::ZERO;
    let tick = Duration::from_millis(500);
    loop {
        tokio::time::sleep(tick).await;
        let (Some(shared), Some(window)) = (shared.upgrade(), window.upgrade()) else {
            return;
        };
        // Its first tab may have come and gone between two looks.
        let had_tab = window.shown.load(std::sync::atomic::Ordering::SeqCst);
        if !window.is_usable() || (had_tab && window.own_tabs().is_empty()) {
            tracing::info!(pid = window.pid, "sign-in window closed; back to headless");
            shared.end_sign_in(&window).await;
            return;
        }
        since_save += tick;
        if since_save >= SIGN_IN_SAVE {
            since_save = Duration::ZERO;
            shared.save_open_window(&window).await;
        }
    }
}

/// Stops the browser once it has gone unused, by closing it (or ending its process
/// tree if it does not close): the pump then closes its tabs, and the next op
/// starts a fresh browser.
async fn stop_when_idle(instance: Weak<Instance>, idle: Duration, rest_after: Duration) {
    loop {
        tokio::time::sleep(IDLE_CHECK.min(idle).min(rest_after)).await;
        let Some(instance) = instance.upgrade() else {
            return;
        };
        if !instance.cdp.is_alive() {
            return;
        }
        for tab in instance.own_tabs() {
            tab.rest(rest_after);
        }
        if instance.is_idle(idle) {
            tracing::info!(pid = instance.pid, "stopping idle browser");
            instance
                .closing
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let pages = instance.page_sessions();
            instance.release_tabs();
            // Closed, not killed, so the profile keeps what was signed in lately.
            // The child stays with the instance: the next open reaps it.
            let tracked = instance
                .child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(track_exit);
            if tracked {
                instance.save_cookies(&pages).await;
                let _ = instance
                    .cdp
                    .call_within(CLOSE_CALL, None, "Browser.close", json!({}))
                    .await;
                let _ = tokio::time::timeout(GRACEFUL_EXIT, instance.cdp.closed()).await;
            }
            if instance.cdp.is_alive() {
                tracing::warn!(
                    pid = instance.pid,
                    "idle browser did not close within {GRACEFUL_EXIT:?}; stopping it"
                );
            }
            if instance.cdp.is_alive()
                && let Some(child) = instance
                    .child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
            {
                child.stop_tree();
            }
            return;
        }
    }
}

async fn pump(
    instance: Weak<Instance>,
    cdp: Arc<Cdp>,
    mut events: tokio::sync::broadcast::Receiver<Arc<CdpEvent>>,
) {
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => {
                    let Some(instance) = instance.upgrade() else { return };
                    instance.on_event(&event);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::debug!("browser event pump lagged {n} events");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            _ = cdp.closed() => break,
        }
    }
    // The browser is gone: every viewer of its tabs must learn it.
    if let Some(instance) = instance.upgrade() {
        tracing::info!(pid = instance.pid, "browser exited");
        instance.release_tabs();
    }
}

/// Adds a scheme to a bare address: local hosts get `http://`, others `https://`.
pub fn normalize_url(url: &str) -> String {
    let url = url.trim();
    // A scheme only counts at the start (`localhost:3000/?r=http://x` has none).
    let has_scheme = url.find("://").is_some_and(|end| {
        let scheme = &url[..end];
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if has_scheme
        || [
            "about:",
            "data:",
            "file:",
            "javascript:",
            "chrome:",
            "blob:",
        ]
        .iter()
        .any(|scheme| url.starts_with(scheme))
    {
        return url.to_string();
    }
    let host = url.split(['/', '?', '#']).next().unwrap_or("");
    let bare_host = host
        .rsplit_once(':')
        .map_or(host, |(h, _)| h)
        .to_ascii_lowercase();
    let bare_host = bare_host.as_str();
    let local = bare_host == "localhost"
        || bare_host.ends_with(".localhost")
        || bare_host.ends_with(".local")
        || bare_host == "[::1]"
        || bare_host.parse::<std::net::Ipv4Addr>().is_ok()
        || (host.contains(':') && !bare_host.contains('.'));
    if local {
        format!("http://{url}")
    } else {
        format!("https://{url}")
    }
}

/// Waits for the tab's main frame to finish loading, given a subscription
/// taken before the navigation started.
/// Waits until the navigation that `loader` started has loaded. Load events
/// count only after the main frame has navigated to that loader: the page the
/// tab showed before (a new tab's `about:blank`) can still be finishing, and
/// its late load event must not pass for the new page's. `None` (no loader
/// known) takes the first load event, as for a reload or history step.
async fn wait_for_load(
    events: &mut tokio::sync::broadcast::Receiver<Arc<CdpEvent>>,
    page: &Page,
    loader: Option<&str>,
    timeout: Duration,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut navigated = loader.is_none();
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Err(_) => return, // a slow page is still usable; report what it shows now
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => return,
            Ok(Ok(event)) => {
                if event.session_id.as_deref() != Some(page.session_id.as_str()) {
                    continue;
                }
                if event.method == "Page.frameNavigated" {
                    let frame = &event.params["frame"];
                    // The main frame has no parent; its id is the target's.
                    if frame.get("parentId").is_none()
                        && frame.get("loaderId").and_then(Value::as_str) == loader
                    {
                        navigated = true;
                    }
                    continue;
                }
                if !navigated {
                    continue;
                }
                let main = event.params.get("frameId").and_then(Value::as_str)
                    == Some(page.target_id.as_str());
                if event.method == "Page.loadEventFired"
                    || (event.method == "Page.frameStoppedLoading" && main)
                {
                    return;
                }
            }
        }
    }
}

/// Resolves a path (`/login`) against the current page's origin; anything else is kept.
pub fn resolve_against(current: &str, url: &str) -> String {
    let url = url.trim();
    if !url.starts_with('/') || url.starts_with("//") {
        return url.to_string();
    }
    let Some(scheme_end) = current.find("://") else {
        return url.to_string();
    };
    let after = &current[scheme_end + 3..];
    let host_end = after.find(['/', '?', '#']).unwrap_or(after.len());
    if after[..host_end].is_empty() {
        return url.to_string();
    }
    format!("{}{url}", &current[..scheme_end + 3 + host_end])
}

async fn navigate(page: &Page, tab: &Tab, url: &str) -> Result<()> {
    let url = normalize_url(&resolve_against(&tab.info().url, url));
    tab.set_requested(&url);
    // Only the latest navigation publishes its URL: an earlier one that finishes
    // late must not overwrite what a newer one already reported.
    let revision = tab.begin_navigation();
    let mut events = page.cdp.subscribe();
    let result = page.call("Page.navigate", json!({ "url": url })).await?;
    if let Some(error) = result.get("errorText").and_then(Value::as_str) {
        return Err(BrowserError::new(
            "BROWSER_NAVIGATION_FAILED",
            format!("could not load {url}: {error}"),
        ));
    }
    // A same-document navigation (a #fragment) has no loader and no load event.
    if let Some(loader) = result.get("loaderId").and_then(Value::as_str) {
        wait_for_load(&mut events, page, Some(loader), LOAD_TIMEOUT).await;
    }
    refresh_history(page, tab).await;
    // The address it ended on, which a redirect makes another than the one asked for.
    if let Some(info) = target_info(&page.cdp, &page.target_id).await {
        let text = |key: &str| info.get(key).and_then(Value::as_str);
        tab.set_page_for(revision, text("url"), text("title"));
    }
    Ok(())
}

async fn history(page: &Page, tab: &Tab, direction: BrowserHistory) -> Result<()> {
    let mut events = page.cdp.subscribe();
    match direction {
        BrowserHistory::Reload => {
            page.call("Page.reload", json!({})).await?;
        }
        BrowserHistory::Back | BrowserHistory::Forward => {
            let history = page.call("Page.getNavigationHistory", json!({})).await?;
            let index = history
                .get("currentIndex")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let target = if direction == BrowserHistory::Back {
                index - 1
            } else {
                index + 1
            };
            let entry = history
                .get("entries")
                .and_then(Value::as_array)
                .and_then(|entries| usize::try_from(target).ok().and_then(|i| entries.get(i)))
                .and_then(|e| e.get("id"))
                .cloned();
            let Some(entry_id) = entry else {
                return Ok(()); // nothing to go back or forward to
            };
            page.call(
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await?;
        }
    }
    wait_for_load(&mut events, page, None, LOAD_TIMEOUT).await;
    refresh_history(page, tab).await;
    Ok(())
}

/// Refuses to act once the tab has left the page an element was resolved on.
fn ensure_on(tab: &Tab, mark: &tab::DocumentMark) -> Result<()> {
    if tab.is_on(mark) {
        Ok(())
    } else {
        Err(BrowserError::new(
            "BROWSER_PAGE_CHANGED",
            "the page navigated before the action ran; take a new snapshot",
        ))
    }
}

fn element_ref(tab: &Tab, element: &str) -> Result<(i64, tab::DocumentMark)> {
    tab.resolve_ref_on_page(element).ok_or_else(|| {
        BrowserError::new(
            "BROWSER_REF_NOT_FOUND",
            format!("no element {element} in the latest snapshot; take a new snapshot"),
        )
    })
}

async fn element_center(page: &Page, backend: i64) -> Result<(f64, f64)> {
    // Best effort: an element in a fixed header cannot scroll and needs not.
    let _ = page
        .call(
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend }),
        )
        .await;
    let quads = page
        .call("DOM.getContentQuads", json!({ "backendNodeId": backend }))
        .await?;
    let quad = quads
        .get("quads")
        .and_then(Value::as_array)
        .and_then(|q| q.first())
        .and_then(Value::as_array)
        .filter(|q| q.len() == 8)
        .ok_or_else(|| {
            BrowserError::new(
                "BROWSER_NOT_VISIBLE",
                "the element has no visible box (hidden, or not rendered)",
            )
        })?;
    let coords: Vec<f64> = quad.iter().filter_map(Value::as_f64).collect();
    let x = (coords[0] + coords[2] + coords[4] + coords[6]) / 4.0;
    let y = (coords[1] + coords[3] + coords[5] + coords[7]) / 4.0;
    Ok((x, y))
}

async fn click(page: &Page, tab: &Tab, mark: &tab::DocumentMark, x: f64, y: f64) -> Result<()> {
    let mouse = |kind: &str, buttons: u32| {
        let button = if kind == "mouseMoved" { "none" } else { "left" };
        json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1 })
    };
    // Checked before the move and the press: never press on a page the element is
    // not on.
    ensure_on(tab, mark)?;
    page.call("Input.dispatchMouseEvent", mouse("mouseMoved", 0))
        .await?;
    ensure_on(tab, mark)?;
    let pressed = page
        .call("Input.dispatchMouseEvent", mouse("mousePressed", 1))
        .await;
    // The release is sent even after a failed press (it may have reached the page,
    // say a timeout), so no button is left held down; the press's error is reported.
    let released = page
        .call("Input.dispatchMouseEvent", mouse("mouseReleased", 0))
        .await;
    pressed?;
    released?;
    Ok(())
}

/// Focuses an element and selects its contents, so typed text replaces them.
async fn focus_and_select(page: &Page, backend: i64) -> Result<()> {
    let resolved = page
        .call("DOM.resolveNode", json!({ "backendNodeId": backend }))
        .await?;
    let object_id = resolved
        .get("object")
        .and_then(|o| o.get("objectId"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            BrowserError::new(
                "BROWSER_REF_NOT_FOUND",
                "the element is gone; take a new snapshot",
            )
        })?;
    let focused = page.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            // Reports whether focus really moved to the element, in its own document or
            // shadow root: `focus()` on a disabled field neither throws nor moves focus.
            "functionDeclaration": "function() { this.scrollIntoView({block: 'center', inline: 'center'}); this.focus(); const root = this.getRootNode(); const active = root && root.activeElement; if (active !== this && !(this.isContentEditable && active && active.contains(this))) { return false; } if (typeof this.select === 'function') { this.select(); } else if (this.isContentEditable) { const r = document.createRange(); r.selectNodeContents(this); const s = getSelection(); s.removeAllRanges(); s.addRange(r); } return true; }",
            "returnByValue": true,
        }),
    )
    .await?;
    // A throw (say, an element that cannot take focus) is a successful reply with
    // `exceptionDetails`; typing on would land in whatever field had focus before.
    if let Some(details) = focused.get("exceptionDetails") {
        let text = details
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(Value::as_str)
            .or_else(|| details.get("text").and_then(Value::as_str))
            .unwrap_or("the element could not take focus");
        return Err(BrowserError::new("BROWSER_NOT_FOCUSABLE", text));
    }
    let took_focus = focused
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(Value::as_bool)
        == Some(true);
    if !took_focus {
        return Err(BrowserError::new(
            "BROWSER_NOT_FOCUSABLE",
            "the element did not take focus (disabled, or not focusable); nothing was typed",
        ));
    }
    Ok(())
}

/// Presses a key or chord such as `Enter`, `Shift+Tab` or `Control+a`.
async fn press(page: &Page, chord: &str) -> Result<()> {
    let (mods, key) = parse_chord(chord);
    let info = keys::lookup(&key);
    page.call("Input.dispatchKeyEvent", keys::key_event(true, &info, mods))
        .await?;
    page.call(
        "Input.dispatchKeyEvent",
        keys::key_event(false, &info, mods),
    )
    .await?;
    Ok(())
}

/// Splits `Control+Shift+a` into modifier bits and the key.
pub fn parse_chord(chord: &str) -> (u32, String) {
    let chord = chord.trim();
    // `+` alone (or a trailing `++`) is the plus key itself.
    let (prefix, key) = match chord.strip_suffix("++") {
        Some(prefix) => (prefix, "+"),
        None => match chord.rsplit_once('+') {
            Some((prefix, key)) if !key.is_empty() => (prefix, key),
            _ => ("", chord),
        },
    };
    let mut mods = 0;
    for part in prefix.split('+').filter(|p| !p.is_empty()) {
        mods |= match part.to_ascii_lowercase().as_str() {
            "alt" | "option" => modifiers::ALT,
            "ctrl" | "control" => modifiers::CTRL,
            "meta" | "cmd" | "command" | "super" => modifiers::META,
            "shift" => modifiers::SHIFT,
            _ => 0,
        };
    }
    (mods, key.to_string())
}

async fn screenshot(
    page: &Page,
    tab_id: &str,
    dir: Option<&Path>,
    path: Option<String>,
    full_page: bool,
) -> Result<String> {
    let path = match path {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(BrowserError::new(
                    "BROWSER_INVALID_PATH",
                    "a screenshot path must be absolute on the daemon's machine",
                ));
            }
            path
        }
        None => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let short: String = tab_id.chars().take(8).collect();
            let dir = dir.ok_or_else(|| {
                BrowserError::new("BROWSER_ERROR", "no home directory for screenshots")
            })?;
            dir.join(format!("{short}-{stamp}.png"))
        }
    };
    let bytes = capture(page, full_page).await?;
    let write_path = path.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = write_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&write_path, bytes)
    })
    .await
    .map_err(|e| BrowserError::new("BROWSER_ERROR", e.to_string()))?
    .map_err(|e| BrowserError::new("BROWSER_INVALID_PATH", format!("{}: {e}", path.display())))?;
    Ok(path.to_string_lossy().into_owned())
}

/// The page as a PNG.
async fn capture(page: &Page, full_page: bool) -> Result<Vec<u8>> {
    let result = page
        .call(
            "Page.captureScreenshot",
            json!({ "format": "png", "captureBeyondViewport": full_page }),
        )
        .await?;
    let data = result.get("data").and_then(Value::as_str).ok_or_else(|| {
        BrowserError::new("BROWSER_ERROR", "Page.captureScreenshot returned no image")
    })?;
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| BrowserError::new("BROWSER_ERROR", format!("bad screenshot data: {e}")))
}

async fn evaluate(page: &Page, expression: &str) -> Result<Value> {
    let result = page
        .call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
                "userGesture": true,
            }),
        )
        .await?;
    if let Some(details) = result.get("exceptionDetails") {
        let text = details
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(Value::as_str)
            .or_else(|| details.get("text").and_then(Value::as_str))
            .unwrap_or("evaluation failed");
        return Err(BrowserError::new("BROWSER_EVAL_FAILED", text));
    }
    let object = result.get("result").cloned().unwrap_or(Value::Null);
    Ok(match object.get("value") {
        Some(value) => value.clone(),
        None => object
            .get("description")
            .or_else(|| object.get("type"))
            .cloned()
            .unwrap_or(Value::Null),
    })
}

async fn wait(page: &Page, tab: &Tab, text: Option<&str>, timeout: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    match text {
        Some(text) => {
            let expression = format!(
                "!!(document.body && document.body.innerText.includes({}))",
                serde_json::to_string(text).unwrap_or_default()
            );
            loop {
                if evaluate(page, &expression).await? == Value::Bool(true) {
                    return Ok(());
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(BrowserError::new(
                        "BROWSER_TIMEOUT",
                        format!(
                            "\"{text}\" did not appear within {} ms",
                            timeout.as_millis()
                        ),
                    ));
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        None => {
            let mut info = tab.subscribe_info();
            let loaded = tokio::time::timeout_at(deadline, info.wait_for(|i| !i.loading)).await;
            match loaded {
                Ok(_) => Ok(()),
                Err(_) => Err(BrowserError::new(
                    "BROWSER_TIMEOUT",
                    format!(
                        "the page was still loading after {} ms",
                        timeout.as_millis()
                    ),
                )),
            }
        }
    }
}

fn mouse_button(button: BrowserMouseButton) -> &'static str {
    match button {
        BrowserMouseButton::None => "none",
        BrowserMouseButton::Left => "left",
        BrowserMouseButton::Middle => "middle",
        BrowserMouseButton::Right => "right",
    }
}

/// Chromium's `buttons` bitmask for a button held during a move.
fn buttons_mask(button: BrowserMouseButton) -> u32 {
    match button {
        BrowserMouseButton::None => 0,
        BrowserMouseButton::Left => 1,
        BrowserMouseButton::Right => 2,
        BrowserMouseButton::Middle => 4,
    }
}

/// The DevTools command for one viewer input event.
pub fn input_command(event: &BrowserInputEvent) -> (&'static str, Value) {
    match event {
        BrowserInputEvent::Mouse {
            action,
            x,
            y,
            button,
            click_count,
            modifiers,
        } => {
            let kind = match action {
                BrowserMouseAction::Down => "mousePressed",
                BrowserMouseAction::Up => "mouseReleased",
                BrowserMouseAction::Move => "mouseMoved",
            };
            let buttons = match action {
                BrowserMouseAction::Up => 0,
                _ => buttons_mask(*button),
            };
            (
                "Input.dispatchMouseEvent",
                json!({
                    "type": kind,
                    "x": x,
                    "y": y,
                    "button": mouse_button(*button),
                    "buttons": buttons,
                    "clickCount": if *action == BrowserMouseAction::Move { 0 } else { (*click_count).max(1) },
                    "modifiers": modifiers,
                }),
            )
        }
        BrowserInputEvent::Wheel {
            x,
            y,
            dx,
            dy,
            modifiers,
        } => (
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": modifiers }),
        ),
        BrowserInputEvent::Key {
            action,
            key,
            code,
            text,
            modifiers,
        } => {
            let mut info = keys::lookup(key);
            if let Some(code) = code.as_ref().filter(|c| !c.is_empty()) {
                info.code = code.clone();
            }
            if text.is_some() {
                info.text = text.clone().filter(|t| !t.is_empty());
            }
            // Windows layouts report AltGr as Ctrl+Alt; the key still types its text
            // (`@`). Typed text must not carry Ctrl: Linux Chromium drops it as a
            // shortcut. Only a viewer's key with text gets here; an agent's
            // `press Control+Alt+q` stays a chord.
            let mut mods = *modifiers;
            let alt_gr = mods & (modifiers::CTRL | modifiers::ALT)
                == modifiers::CTRL | modifiers::ALT
                && mods & modifiers::META == 0;
            if alt_gr && info.text.is_some() && text.is_some() {
                mods &= !(modifiers::CTRL | modifiers::ALT);
            }
            (
                "Input.dispatchKeyEvent",
                keys::key_event(*action == BrowserKeyAction::Down, &info, mods),
            )
        }
        BrowserInputEvent::Text { text } => ("Input.insertText", json!({ "text": text })),
    }
}

fn dispatch_input(page: &Page, event: &BrowserInputEvent) {
    let (method, params) = input_command(event);
    page.send(method, params);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sign-in window from project /a, on a browser at the other end of the pipe.
    fn sign_in_window(shared: &Shared, cdp: Arc<Cdp>, profile: PathBuf) -> Arc<Instance> {
        Arc::new(Instance {
            cdp,
            pid: None,
            child: std::sync::Mutex::new(None),
            tabs: shared.tabs.clone(),
            initial_targets: Vec::new(),
            shown: std::sync::atomic::AtomicBool::new(true),
            creating: Mutex::new(()),
            last_used: std::sync::Mutex::new(tokio::time::Instant::now()),
            pending_opens: std::sync::atomic::AtomicUsize::new(0),
            closing: std::sync::atomic::AtomicBool::new(false),
            profile,
            graceful_exit: GRACEFUL_EXIT,
            not_kept: std::sync::Mutex::new(None),
            sign_in: Some("/a".into()),
        })
    }

    // Done comes while the window's regular save still waits for its answer, which holds the
    // cookies from before the person signed in. The save as the window closes is answered at once.
    #[tokio::test]
    async fn given_done_during_a_regular_save_should_keep_the_cookies_of_the_last_one() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let (out, commands) = tokio::io::duplex(64 * 1024);
        let (answers, input) = tokio::io::duplex(64 * 1024);
        let (asked, first_asked) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let mut commands = tokio::io::BufReader::new(commands);
            let answers = Arc::new(Mutex::new(answers));
            let mut asked = Some(asked);
            loop {
                let mut command = Vec::new();
                if commands.read_until(0, &mut command).await.unwrap_or(0) == 0 {
                    return;
                }
                command.pop();
                let command: Value = serde_json::from_slice(&command).unwrap();
                assert_eq!(command["method"], "Storage.getCookies");
                let first = asked.take();
                let value = if first.is_some() {
                    "before"
                } else {
                    "signed-in"
                };
                let late = Duration::from_millis(if first.is_some() { 200 } else { 0 });
                let cookie = json!({ "name": "sid", "value": value, "session": true });
                let reply = json!({ "id": command["id"], "result": { "cookies": [cookie] } });
                let answers = answers.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(late).await;
                    let reply = format!("{reply}\0");
                    let _ = answers.lock().await.write_all(reply.as_bytes()).await;
                });
                if let Some(first) = first {
                    let _ = first.send(());
                }
            }
        });
        let manager = BrowserManager::new(None);
        let shared = manager.shared.clone();
        let window = sign_in_window(&shared, Cdp::start(input, out), dir.path().into());
        *shared.browser.lock().await = Some(window.clone());
        shared.set_signing_in(Some("/a"));
        let regular = tokio::spawn(async move { shared.save_open_window(&window).await });
        first_asked.await.unwrap();
        let done = BrowserOp::SignIn {
            tab_id: None,
            url: None,
            done: true,
        };
        let done = manager.handle("/a", done, Caller::Viewer).await;
        assert!(matches!(done, Response::Ok), "{done:?}");
        regular.await.unwrap();
        let saved = std::fs::read(dir.path().join(session_cookies::FILE)).unwrap();
        let saved: Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(saved[0]["value"], "signed-in");
    }

    /// A browser that answers every command, `Browser.close` too, and goes on running.
    #[cfg(unix)]
    async fn stubborn(shared: &Shared, profile: &Path, sign_in: Option<&str>) -> Arc<Instance> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (out, commands) = tokio::io::duplex(64 * 1024);
        let (mut answers, input) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let mut commands = tokio::io::BufReader::new(commands);
            loop {
                let mut command = Vec::new();
                if commands.read_until(0, &mut command).await.unwrap_or(0) == 0 {
                    return;
                }
                command.pop();
                let command: Value = serde_json::from_slice(&command).unwrap();
                let reply = json!({ "id": command["id"], "result": { "cookies": [] } });
                if answers
                    .write_all(format!("{reply}\0").as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        let running = platform::spawn(Path::new("/bin/sleep"), &["60".into()], None, false)
            .await
            .unwrap();
        let mut browser = sign_in_window(shared, Cdp::start(input, out), profile.into());
        let instance = Arc::get_mut(&mut browser).unwrap();
        instance.child = std::sync::Mutex::new(Some(running.child));
        instance.graceful_exit = Duration::from_millis(50);
        instance.sign_in = sign_in.map(str::to_string);
        browser
    }

    #[cfg(unix)]
    fn sign_in_op(url: Option<&str>) -> BrowserOp {
        BrowserOp::SignIn {
            tab_id: None,
            url: url.map(str::to_string),
            done: url.is_none(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_window_that_ignores_being_closed_should_tell_done() {
        let dir = tempfile::tempdir().unwrap();
        let manager = BrowserManager::new(None);
        let shared = &manager.shared;
        let window = stubborn(shared, dir.path(), Some("/a")).await;
        *shared.browser.lock().await = Some(window);
        shared.set_signing_in(Some("/a"));
        let done = manager.handle("/a", sign_in_op(None), Caller::Viewer).await;
        assert!(
            matches!(&done, Response::Error { code, .. } if code == "BROWSER_SIGN_IN_NOT_KEPT"),
            "{done:?}"
        );
    }

    // Nobody was told as it closed, so the next Done is, once.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_window_closed_by_hand_that_has_to_be_killed_should_tell_the_next_done() {
        let dir = tempfile::tempdir().unwrap();
        let manager = BrowserManager::new(None);
        let shared = &manager.shared;
        let window = stubborn(shared, dir.path(), Some("/a")).await;
        *shared.browser.lock().await = Some(window.clone());
        shared.set_signing_in(Some("/a"));
        shared.end_sign_in(&window).await;
        let done = manager.handle("/a", sign_in_op(None), Caller::Viewer).await;
        assert!(
            matches!(&done, Response::Error { code, .. } if code == "BROWSER_SIGN_IN_NOT_KEPT"),
            "{done:?}"
        );
        let again = manager.handle("/a", sign_in_op(None), Caller::Viewer).await;
        assert!(matches!(again, Response::Ok), "{again:?}");
    }

    // The headless browser, killed as a sign-in starts. No window opens after it here, so
    // the sign-in ends at once and says it itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_headless_browser_killed_as_a_sign_in_starts_should_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let manager = BrowserManager::new(Some(dir.path().into()))
            .with_windowless_sign_in()
            .with_executable("/nowhere/chromium".into());
        let shared = &manager.shared;
        let headless = stubborn(shared, dir.path(), None).await;
        *shared.browser.lock().await = Some(headless);
        let sign_in = sign_in_op(Some("https://a.test/"));
        let started = manager.handle("/a", sign_in, Caller::Viewer).await;
        assert!(
            matches!(&started, Response::Error { message, .. }
                if message.contains("may ask to sign in again")),
            "{started:?}"
        );
        let done = manager.handle("/a", sign_in_op(None), Caller::Viewer).await;
        assert!(matches!(done, Response::Ok), "said once: {done:?}");
    }

    // Closed by hand where Chromium goes with its last window: it is gone before it can be
    // asked again, so what it had at the last look is carried, and only until the sign-in ends.
    #[tokio::test]
    async fn given_a_window_already_gone_should_carry_the_cookies_of_the_last_look() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let (out, commands) = tokio::io::duplex(64 * 1024);
        let (mut answers, input) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let mut command = Vec::new();
            let mut commands = tokio::io::BufReader::new(commands);
            commands.read_until(0, &mut command).await.unwrap();
            command.pop();
            let command: Value = serde_json::from_slice(&command).unwrap();
            let token = json!({ "name": "token", "value": "secret", "domain": "a.b", "path": "/",
                                "expires": 32_503_680_000.0, "session": false });
            let reply = json!({ "id": command["id"], "result": { "cookies": [token] } });
            let reply = format!("{reply}\0");
            answers.write_all(reply.as_bytes()).await.unwrap();
        });
        let manager = BrowserManager::new(None);
        let shared = &manager.shared;
        let window = sign_in_window(shared, Cdp::start(input, out), dir.path().into());
        shared.save_open_window(&window).await;
        window.cdp.closed().await;
        assert!(
            window
                .stop_pages_and_wait(&[], EXIT_WAIT, Some(&shared.carried))
                .await
        );
        assert_eq!(shared.carried()[0]["name"], "token");
        assert_eq!(shared.carried()[0]["expires"], 32_503_680_000.0);
        let files = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(files, 0, "nothing persistent on disk");
        assert!(shared.finish_sign_in(Ok(())).is_ok());
        assert!(shared.carried().is_empty());
    }

    // No browser starts any more to see whether Chromium kept the cookies.
    #[tokio::test]
    async fn given_a_sign_in_ending_as_the_daemon_stops_should_not_say_ok() {
        let manager = BrowserManager::new(None);
        let shared = &manager.shared;
        let (out, _) = tokio::io::duplex(64);
        let (_, input) = tokio::io::duplex(64);
        let window = sign_in_window(shared, Cdp::start(input, out), PathBuf::new());
        window.cdp.closed().await;
        *shared.browser.lock().await = Some(window.clone());
        shared.set_signing_in(Some("/a"));
        *shared.carried() = vec![json!({ "name": "token" })];
        shared
            .closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let ended = shared.close_window(&window).await;
        assert_eq!(ended.unwrap_err().code, "BROWSER_SIGN_IN_NOT_KEPT");
        assert!(shared.carried().is_empty());
    }

    // A window closed by hand did not exit in time, and lost the tabs. It has exited by the
    // time the Done that waited for all that gets its turn, so closing it again would succeed.
    #[tokio::test]
    async fn given_done_behind_a_window_that_failed_to_exit_should_report_that() {
        let manager = BrowserManager::new(None);
        let shared = &manager.shared;
        let (out, _browser_in) = tokio::io::duplex(64);
        let (_browser_out, input) = tokio::io::duplex(64);
        let window = sign_in_window(shared, Cdp::start(input, out), PathBuf::new());
        window
            .closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *shared.browser.lock().await = Some(window);
        shared.set_signing_in(Some("/a"));
        let starting = shared.startup.lock().await;
        let done = || BrowserOp::SignIn {
            tab_id: None,
            url: None,
            done: true,
        };
        let mut waiting = Box::pin(manager.handle("/a", done(), Caller::Viewer));
        let early = futures_util::FutureExt::now_or_never(&mut waiting);
        assert!(early.is_none(), "{early:?}");
        let error = BrowserError::new("BROWSER_LAUNCH_FAILED", "it has not exited");
        assert!(shared.abandon_tabs::<()>(error).is_err());
        drop(starting);
        assert!(
            matches!(&waiting.await, Response::Error { message, .. } if message == "it has not exited")
        );
        let again = manager.handle("/a", done(), Caller::Viewer).await;
        assert!(matches!(again, Response::Ok), "{again:?}");
    }

    fn cdp_event(method: &str, params: Value) -> Arc<CdpEvent> {
        Arc::new(CdpEvent {
            method: method.into(),
            params,
            session_id: Some("S1".into()),
        })
    }

    // A process forked while the daemon holds a profile lock keeps a copy of it
    // until it execs (agents, other projects' browsers, a sibling test's Chrome).
    // A lock released in that window must not refuse the next open.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_released_profile_lock_still_held_by_a_forked_child_should_wait_for_it() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("browser");
        let first = BrowserManager::new(None);
        first.shared.own_profile(&base).await.unwrap();
        // Forked from another thread, as a sibling's launch is: spawn returns only
        // once the child has exec'd.
        let forked = std::thread::spawn(|| {
            let mut child = std::process::Command::new("/usr/bin/true");
            // SAFETY: nanosleep is async-signal-safe.
            unsafe {
                child.pre_exec(|| {
                    std::thread::sleep(Duration::from_millis(500));
                    Ok(())
                });
            }
            child.status().unwrap()
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        drop(first);
        let second = BrowserManager::new(None);
        assert_eq!(
            second.shared.try_own_profile(&base).map_err(|e| e.code),
            Err("BROWSER_PROFILE_IN_USE"),
            "the forked child still holds the lock"
        );
        second.shared.own_profile(&base).await.unwrap();
        assert!(forked.join().unwrap().success());
    }

    #[tokio::test]
    async fn given_a_profile_another_daemon_keeps_should_still_refuse_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("browser");
        let other = BrowserManager::new(None);
        other.shared.own_profile(&base).await.unwrap();
        let started = tokio::time::Instant::now();
        let refused = BrowserManager::new(None).shared.own_profile(&base).await;
        assert_eq!(refused.map_err(|e| e.code), Err("BROWSER_PROFILE_IN_USE"));
        assert!(started.elapsed() >= PROFILE_LOCK_WAIT);
        drop(other);
    }

    #[tokio::test]
    async fn given_the_previous_page_loading_late_should_wait_for_the_new_pages_load() {
        let (client_out, _browser_in) = tokio::io::duplex(64);
        let (_browser_out, client_in) = tokio::io::duplex(64);
        let page = Page {
            cdp: Cdp::start(client_in, client_out),
            target_id: "T1".into(),
            session_id: "S1".into(),
            window: false,
        };
        let (events, mut receiver) = tokio::sync::broadcast::channel(16);
        // A new tab's about:blank finishes loading after the navigation began.
        events
            .send(cdp_event(
                "Page.loadEventFired",
                json!({ "timestamp": 1.0 }),
            ))
            .unwrap();
        events
            .send(cdp_event(
                "Page.frameStoppedLoading",
                json!({ "frameId": "T1" }),
            ))
            .unwrap();
        let waiting = tokio::spawn(async move {
            wait_for_load(&mut receiver, &page, Some("L2"), Duration::from_secs(5)).await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiting.is_finished(),
            "returned on the previous page's load"
        );

        // An iframe navigating does not count as the page navigating.
        events
            .send(cdp_event(
                "Page.frameNavigated",
                json!({ "frame": { "id": "F2", "parentId": "T1", "loaderId": "L2" } }),
            ))
            .unwrap();
        events
            .send(cdp_event(
                "Page.loadEventFired",
                json!({ "timestamp": 1.5 }),
            ))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiting.is_finished(),
            "returned before the main frame navigated"
        );

        events
            .send(cdp_event(
                "Page.frameNavigated",
                json!({ "frame": { "id": "T1", "loaderId": "L2", "url": "data:," } }),
            ))
            .unwrap();
        events
            .send(cdp_event(
                "Page.loadEventFired",
                json!({ "timestamp": 2.0 }),
            ))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .expect("the new page's load ends the wait")
            .unwrap();
    }

    #[test]
    fn given_bare_addresses_should_pick_a_scheme() {
        assert_eq!(normalize_url("localhost:3000"), "http://localhost:3000");
        assert_eq!(normalize_url("127.0.0.1:8080/x"), "http://127.0.0.1:8080/x");
        assert_eq!(normalize_url("devbox:5173"), "http://devbox:5173");
        assert_eq!(normalize_url("app.localhost"), "http://app.localhost");
        assert_eq!(
            normalize_url("example.com/docs"),
            "https://example.com/docs"
        );
        assert_eq!(normalize_url(" https://a.b "), "https://a.b");
        assert_eq!(normalize_url("about:blank"), "about:blank");
        assert_eq!(
            normalize_url("localhost:3000/?r=http://x"),
            "http://localhost:3000/?r=http://x"
        );
        assert_eq!(normalize_url("file:///tmp/a.html"), "file:///tmp/a.html");
    }

    #[test]
    fn given_a_path_should_resolve_it_against_the_current_origin() {
        assert_eq!(
            resolve_against("http://localhost:3000/a/b?x=1", "/login"),
            "http://localhost:3000/login"
        );
        assert_eq!(
            resolve_against("https://ex.com", "/docs"),
            "https://ex.com/docs"
        );
        assert_eq!(resolve_against("about:blank", "/x"), "/x");
        assert_eq!(resolve_against("http://a.com/", "b.com"), "b.com");
        assert_eq!(
            resolve_against("http://a.com/", "//cdn.com/x"),
            "//cdn.com/x"
        );
    }

    #[test]
    fn given_chords_should_split_modifiers_from_the_key() {
        assert_eq!(parse_chord("Enter"), (0, "Enter".into()));
        assert_eq!(
            parse_chord("Control+Shift+a"),
            (modifiers::CTRL | modifiers::SHIFT, "a".into())
        );
        assert_eq!(parse_chord("Cmd+L"), (modifiers::META, "L".into()));
        assert_eq!(parse_chord("+"), (0, "+".into()));
        assert_eq!(parse_chord("Shift++"), (modifiers::SHIFT, "+".into()));
    }

    #[test]
    fn given_viewer_mouse_events_should_map_to_devtools_mouse_events() {
        let (method, params) = input_command(&BrowserInputEvent::Mouse {
            action: BrowserMouseAction::Down,
            x: 10.0,
            y: 20.0,
            button: BrowserMouseButton::Left,
            click_count: 2,
            modifiers: modifiers::SHIFT,
        });
        assert_eq!(method, "Input.dispatchMouseEvent");
        assert_eq!(params["type"], "mousePressed");
        assert_eq!(params["button"], "left");
        assert_eq!(params["buttons"], 1);
        assert_eq!(params["clickCount"], 2);
        assert_eq!(params["modifiers"], modifiers::SHIFT);

        let (_, drag) = input_command(&BrowserInputEvent::Mouse {
            action: BrowserMouseAction::Move,
            x: 11.0,
            y: 21.0,
            button: BrowserMouseButton::Left,
            click_count: 0,
            modifiers: 0,
        });
        assert_eq!(
            (drag["type"].as_str(), drag["buttons"].as_u64()),
            (Some("mouseMoved"), Some(1))
        );

        let (_, up) = input_command(&BrowserInputEvent::Mouse {
            action: BrowserMouseAction::Up,
            x: 11.0,
            y: 21.0,
            button: BrowserMouseButton::Left,
            click_count: 1,
            modifiers: 0,
        });
        assert_eq!(up["buttons"], 0);
    }

    #[test]
    fn given_altgr_text_from_a_viewer_should_type_it_without_ctrl() {
        let (_, params) = input_command(&BrowserInputEvent::Key {
            action: BrowserKeyAction::Down,
            key: "@".into(),
            code: Some("KeyQ".into()),
            text: Some("@".into()),
            modifiers: modifiers::CTRL | modifiers::ALT,
        });
        assert_eq!(params["type"], "keyDown");
        assert_eq!(params["text"], "@");
        assert_eq!(params["modifiers"], 0);
        // A chord without text stays a chord.
        let (_, chord) = input_command(&BrowserInputEvent::Key {
            action: BrowserKeyAction::Down,
            key: "q".into(),
            code: None,
            text: None,
            modifiers: modifiers::CTRL | modifiers::ALT,
        });
        assert_eq!(chord["type"], "rawKeyDown");
        assert!(chord.get("text").is_none());
    }

    #[test]
    fn given_viewer_keys_and_text_should_map_to_key_events_and_inserted_text() {
        let (method, params) = input_command(&BrowserInputEvent::Key {
            action: BrowserKeyAction::Down,
            key: "Enter".into(),
            code: None,
            text: None,
            modifiers: 0,
        });
        assert_eq!(method, "Input.dispatchKeyEvent");
        assert_eq!(params["windowsVirtualKeyCode"], 13);
        let (method, params) = input_command(&BrowserInputEvent::Text {
            text: "héllo".into(),
        });
        assert_eq!(
            (method, params["text"].as_str()),
            ("Input.insertText", Some("héllo"))
        );
        let (_, wheel) = input_command(&BrowserInputEvent::Wheel {
            x: 1.0,
            y: 2.0,
            dx: 0.0,
            dy: 120.0,
            modifiers: 0,
        });
        assert_eq!(
            (wheel["type"].as_str(), wheel["deltaY"].as_f64()),
            (Some("mouseWheel"), Some(120.0))
        );
    }

    #[tokio::test]
    async fn given_no_browser_should_list_no_tabs_and_refuse_tab_ops_without_launching() {
        let manager = BrowserManager::new(None);
        assert!(matches!(
            manager.handle("/p", BrowserOp::List, Caller::Agent).await,
            Response::BrowserTabs { tabs } if tabs.is_empty()
        ));
        match manager
            .handle("/p", BrowserOp::Snapshot { tab_id: None }, Caller::Agent)
            .await
        {
            Response::Error { code, .. } => assert_eq!(code, "BROWSER_NO_TAB"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(manager.attach("/p", None).await.is_err());
    }
}
