//! The daemon's browser (`docs/product/browser.md`).
//!
//! Each project gets its own headless Chromium, started on first use with a
//! persistent profile under `~/.pu/browser/profiles/`, so logins survive
//! restarts. Agents drive it with `Request::Browser`; browser panes watch and
//! drive it over `Request::BrowserAttach`. Both go through the machine's
//! daemon connection, so a pane works the same for a local or a remote project.

pub mod cdp;
pub mod keys;
pub mod launch;
pub mod passkeys;
pub mod session_cookies;
pub mod snapshot;
pub mod tab;

use std::collections::HashMap;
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
use tab::{Tab, Viewport};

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
/// How long a browser asked to close (`Browser.close`) may take to write its
/// cookies and storage and exit before it is killed. Chromium writes cookies to
/// disk only every ~30 s and on a clean exit, so a kill loses a sign-in made
/// just before the stop. 5 s was too short on a loaded machine: Windows CI
/// lost such sign-ins (cookie gone, localStorage kept) when two browsers shut
/// down at once, on runners where a start may take well over 30 s.
const GRACEFUL_EXIT: Duration = Duration::from_secs(20);
/// How long the `Browser.close` request itself may take to be answered.
const CLOSE_CALL: Duration = Duration::from_secs(5);
const IDLE_CHECK: Duration = Duration::from_secs(60);

/// Who sent an op. Ops from a viewer's attach stream are the person at the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Agent,
    Viewer,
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

/// One project's running browser.
pub struct Instance {
    cdp: Arc<Cdp>,
    pid: Option<u32>,
    child: std::sync::Mutex<Option<platform::Child>>,
    /// Open tabs, least recently used first: the last is the default tab.
    tabs: std::sync::Mutex<IndexMap<String, Arc<Tab>>>,
    /// The `about:blank` tab Chromium starts with, closed once a real tab exists.
    initial_targets: std::sync::Mutex<Vec<String>>,
    screenshots: PathBuf,
    /// When an op or viewer last used this browser.
    last_used: std::sync::Mutex<tokio::time::Instant>,
    /// Opens creating a tab right now: the browser is not retired while any runs.
    pending_opens: std::sync::atomic::AtomicUsize,
    /// Set once the browser has been asked to close: its tabs go before its pipe
    /// does, and no op may land on a browser that is exiting.
    closing: std::sync::atomic::AtomicBool,
    /// The browser's profile directory, where its session cookies are kept between runs.
    profile: PathBuf,
    /// A visible sign-in window (`launch::Mode::SignIn`) rather than the headless browser.
    sign_in: bool,
}

impl Drop for Instance {
    fn drop(&mut self) {
        for tab in self.tabs.lock().unwrap_or_else(|e| e.into_inner()).values() {
            tab.mark_closed();
        }
    }
}

impl Instance {
    /// Closes the browser (killing it if it does not close) and waits for it to exit.
    /// Returns whether the exit is confirmed; if not, this instance keeps owning
    /// the process (and its profile), so the caller must not start another on it.
    async fn stop_and_wait(&self, wait: Duration) -> bool {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let child = self.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        match close_child(&self.cdp, &self.profile, child, wait).await {
            Ok(()) => true,
            Err(child) => {
                *self.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
                false
            }
        }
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
        self.cdp
            .call(None, "Target.closeTarget", json!({ "targetId": target_id }))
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

    /// Unused for `idle` with nobody watching any of its tabs and no open underway.
    fn is_idle(&self, idle: Duration) -> bool {
        let opening = self.pending_opens.load(std::sync::atomic::Ordering::SeqCst) > 0;
        if opening || self.tab_list().iter().any(|t| t.has_viewers()) {
            self.touch();
            return false;
        }
        self.last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            >= idle
    }

    fn tab_list(&self) -> Vec<Arc<Tab>> {
        self.tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn tab_for_session(&self, session_id: &str) -> Option<Arc<Tab>> {
        self.tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .find(|t| t.session_id == session_id)
            .cloned()
    }

    /// The named tab, or the most recently used one; either becomes the most recent.
    fn resolve(&self, tab_id: Option<&str>) -> Result<Arc<Tab>> {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        let id = match tab_id {
            Some(id) => id.to_string(),
            None => tabs.keys().last().cloned().ok_or_else(|| {
                BrowserError::new(
                    "BROWSER_NO_TAB",
                    "no open tab; open one with `pu browser open <url>`",
                )
            })?,
        };
        let tab = tabs
            .shift_remove(&id)
            .ok_or_else(|| BrowserError::new("BROWSER_TAB_NOT_FOUND", format!("no tab {id}")))?;
        tabs.insert(id, tab.clone());
        Ok(tab)
    }

    fn remove_tab(&self, target_id: &str) -> Option<Arc<Tab>> {
        let tab = self
            .tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shift_remove(target_id);
        if let Some(tab) = &tab {
            tab.mark_closed();
        }
        tab
    }

    fn is_empty(&self) -> bool {
        self.has_only(None)
    }

    /// No tabs, or only `target_id`.
    fn has_only(&self, target_id: Option<&str>) -> bool {
        let tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        match (tabs.len(), target_id) {
            (0, _) => true,
            (1, Some(id)) => tabs.contains_key(id),
            _ => false,
        }
    }

    async fn create_tab(self: &Arc<Self>) -> Result<Arc<Tab>> {
        let created = self
            .cdp
            .call(None, "Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let target_id = created
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                BrowserError::new("BROWSER_ERROR", "Target.createTarget returned no target")
            })?
            .to_string();
        // The new target is this call's until it is adopted: if attaching fails, close
        // it, or it would stay open in the browser with no id anyone was given.
        let tab = match self.adopt(&target_id).await {
            Ok(tab) => tab,
            Err(error) => {
                self.cdp
                    .send(None, "Target.closeTarget", json!({ "targetId": target_id }));
                return Err(error);
            }
        };
        // Chromium's own startup tab is not one of ours.
        let initial: Vec<String> = std::mem::take(
            &mut *self
                .initial_targets
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for target in initial {
            self.cdp
                .send(None, "Target.closeTarget", json!({ "targetId": target }));
        }
        Ok(tab)
    }

    /// Attaches to a page target and registers it as a tab.
    async fn adopt(self: &Arc<Self>, target_id: &str) -> Result<Arc<Tab>> {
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
            })?
            .to_string();
        let (width, height) = launch::default_size();
        let tab = Arc::new(Tab::new(
            target_id.to_string(),
            session_id.clone(),
            Viewport {
                width,
                height,
                scale: 1.0,
            },
        ));
        // Registered before enabling domains, so their first events are routed.
        self.tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(target_id.to_string(), tab.clone());
        if let Err(error) = self.init_tab(&tab).await {
            // A half-initialized tab must not be listed or become the default.
            self.remove_tab(target_id);
            self.cdp
                .send(None, "Target.closeTarget", json!({ "targetId": target_id }));
            return Err(error);
        }
        Ok(tab)
    }

    async fn init_tab(&self, tab: &Tab) -> Result<()> {
        let session = Some(tab.session_id.as_str());
        for domain in [
            "Page.enable",
            "Runtime.enable",
            "DOM.enable",
            "Accessibility.enable",
        ] {
            self.cdp.call(session, domain, json!({})).await?;
        }
        if self.sign_in {
            // The window sets the page's size; the pane only watches it.
            tab.mark_sign_in();
            return Ok(());
        }
        refuse_passkeys(&self.cdp, session).await;
        apply_viewport(&self.cdp, tab, tab.viewport()).await
    }

    fn on_event(self: &Arc<Self>, event: &CdpEvent) {
        if let Some(session_id) = &event.session_id {
            if let Some(tab) = self.tab_for_session(session_id)
                && tab.on_event(event, &self.cdp)
            {
                let cdp = self.cdp.clone();
                tokio::spawn(async move { refresh_history(&cdp, &tab).await });
            }
            return;
        }
        let info = event.params.get("targetInfo");
        match event.method.as_str() {
            "Target.targetInfoChanged" => {
                let Some(info) = info else { return };
                let Some(id) = info.get("targetId").and_then(Value::as_str) else {
                    return;
                };
                let tab = self
                    .tabs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(id)
                    .cloned();
                if let Some(tab) = tab {
                    tab.set_page(
                        info.get("url").and_then(Value::as_str),
                        info.get("title").and_then(Value::as_str),
                    );
                }
            }
            "Target.targetCreated" => {
                // A page opened by another (window.open, target=_blank) is a new tab.
                let Some(info) = info else { return };
                let is_popup = info.get("type").and_then(Value::as_str) == Some("page")
                    && info.get("openerId").and_then(Value::as_str).is_some();
                let Some(id) = info.get("targetId").and_then(Value::as_str) else {
                    return;
                };
                if is_popup {
                    let instance = self.clone();
                    let id = id.to_string();
                    tokio::spawn(async move {
                        if let Err(e) = instance.adopt(&id).await {
                            tracing::debug!(target = id, "could not adopt popup: {}", e.message);
                        }
                    });
                }
            }
            "Target.targetDestroyed" | "Target.detachedFromTarget" => {
                let id = event
                    .params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        let session = event.params.get("sessionId").and_then(Value::as_str)?;
                        self.tab_for_session(session).map(|t| t.target_id.clone())
                    });
                if let Some(id) = id {
                    self.remove_tab(&id);
                }
            }
            _ => {}
        }
    }
}

async fn apply_viewport(cdp: &Cdp, tab: &Tab, viewport: Viewport) -> Result<()> {
    cdp.call(
        Some(&tab.session_id),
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

async fn refresh_history(cdp: &Cdp, tab: &Tab) {
    // Refreshes run concurrently (after navigations and after load events): only the
    // latest one started may publish, so an older reply never overwrites a newer one.
    let revision = tab.begin_history_refresh();
    let Ok(history) = cdp
        .call(
            Some(&tab.session_id),
            "Page.getNavigationHistory",
            json!({}),
        )
        .await
    else {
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
async fn refuse_passkeys(cdp: &Cdp, session: Option<&str>) {
    let installed = async {
        cdp.call(
            session,
            "Runtime.addBinding",
            json!({ "name": passkeys::BINDING }),
        )
        .await?;
        cdp.call(
            session,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": passkeys::SCRIPT, "runImmediately": true }),
        )
        .await
    };
    if let Err(error) = installed.await {
        tracing::debug!("could not install the passkey script: {error:?}");
    }
}

/// Saves its session cookies (see `session_cookies`), then asks the browser to
/// close (`Browser.close`), so it writes its cookies and storage to the profile, and waits up to `GRACEFUL_EXIT` for it to exit; a
/// browser that does not is stopped as `stop_child` does. One whose pipe has
/// already closed is usually exiting, so it gets the same time before a kill.
/// A zero `wait` skips all this, as `stop_child` never confirms an exit then.
async fn close_child(
    cdp: &Cdp,
    profile: &Path,
    child: Option<platform::Child>,
    wait: Duration,
) -> std::result::Result<(), platform::Child> {
    let Some(mut child) = child else {
        return Ok(()); // already reaped
    };
    if !wait.is_zero() && track_exit(&child) {
        if cdp.is_alive() {
            session_cookies::save(cdp, profile).await;
            // The browser may exit before it answers; either way it has the request.
            let _ = cdp
                .call_within(CLOSE_CALL, None, "Browser.close", json!({}))
                .await;
        }
        if let Ok(Ok(())) = tokio::time::timeout(GRACEFUL_EXIT, child.wait()).await {
            return Ok(());
        }
        tracing::warn!(
            pid = child.id(),
            "browser did not close within {GRACEFUL_EXIT:?}; stopping it, which may lose what it had not yet saved"
        );
    }
    stop_child(Some(child), wait).await
}

/// Before a browser exits on its own, Windows needs its processes tracked so the
/// exit can be confirmed once the job's count reaches zero. False if they cannot
/// be, and the browser is stopped instead.
fn track_exit(child: &platform::Child) -> bool {
    #[cfg(windows)]
    if let Err(error) = child.remember_processes() {
        tracing::debug!(%error, "could not track browser shutdown; stopping it instead");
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

/// The browsers of every project on this daemon.
pub struct BrowserManager {
    instances: Mutex<HashMap<String, Arc<Instance>>>,
    /// Serializes each project's browser startup.
    startups: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// A browser whose startup failed and whose exit was not confirmed yet: its
    /// profile is not reused until it has exited.
    lingering: Mutex<HashMap<String, platform::Child>>,
    /// Profiles this daemon owns: an exclusive file lock on each, taken before its
    /// first launch and held until shutdown, so a second daemon (another socket,
    /// same `~/.pu/browser`) can never start a browser on a profile in use here.
    profile_locks: std::sync::Mutex<HashMap<String, std::fs::File>>,
    /// Set once shutdown starts: no startup may publish a browser after it.
    closing: std::sync::atomic::AtomicBool,
    base_dir: Option<PathBuf>,
    /// The browser to run instead of the one found on this machine (tests).
    executable: Option<PathBuf>,
    /// How long a starting browser may take to answer ([`STARTUP_TIMEOUT`]).
    startup_timeout: Duration,
    idle_stop: Duration,
    /// How long a stopped browser may take to exit before it counts as still running.
    exit_wait: Duration,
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
    /// `base_dir` holds profiles, screenshots and the browser log (`~/.pu/browser`).
    pub fn new(base_dir: Option<PathBuf>) -> Self {
        Self {
            instances: Mutex::new(HashMap::new()),
            startups: Mutex::new(HashMap::new()),
            lingering: Mutex::new(HashMap::new()),
            profile_locks: std::sync::Mutex::new(HashMap::new()),
            closing: std::sync::atomic::AtomicBool::new(false),
            base_dir,
            executable: None,
            startup_timeout: STARTUP_TIMEOUT,
            idle_stop: IDLE_STOP,
            exit_wait: EXIT_WAIT,
        }
    }

    /// Stop a project's browser after `idle` unused instead of 30 minutes.
    pub fn with_idle_stop(mut self, idle: Duration) -> Self {
        self.idle_stop = idle;
        self
    }

    /// How long a stopped browser may take to exit (5 s). A zero wait never
    /// confirms an exit: tests use it for a browser that will not go away.
    #[doc(hidden)]
    pub fn with_exit_wait(mut self, wait: Duration) -> Self {
        self.exit_wait = wait;
        self
    }

    /// Run `executable` instead of the browser found on this machine, without
    /// touching the process environment other managers read.
    #[doc(hidden)]
    pub fn with_executable(mut self, executable: PathBuf) -> Self {
        self.executable = Some(executable);
        self
    }

    /// How long a starting browser may take to answer (90 s).
    #[doc(hidden)]
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Stops every project's browser.
    ///
    /// Startups in flight are waited for (each holds its project's startup lock) and
    /// may not publish once this has begun; every browser, including one an op still
    /// holds, is stopped and waited for rather than just forgotten.
    pub async fn shutdown(&self) {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Every project's startup lock is held until the end: a launch or a retirement
        // already running finishes first, and none starts during the drain (so a
        // retirement cannot take an instance out of the map and leave it exiting
        // unseen while this returns).
        let startups: Vec<_> = self.startups.lock().await.values().cloned().collect();
        let mut held = Vec::with_capacity(startups.len());
        for startup in startups {
            held.push(startup.lock_owned().await);
        }
        let instances: Vec<_> = self.instances.lock().await.drain().collect();
        // Projects whose browser may still be running: their profile stays locked.
        let mut unconfirmed = std::collections::HashSet::new();
        for (root, instance) in instances {
            if !instance.stop_and_wait(self.exit_wait).await {
                // Kept, so the process stays owned (and is killed when dropped).
                self.instances.lock().await.insert(root.clone(), instance);
                unconfirmed.insert(root);
            }
        }
        let lingering: Vec<_> = self.lingering.lock().await.drain().collect();
        for (root, child) in lingering {
            if let Err(child) = stop_child(Some(child), self.exit_wait).await {
                self.lingering.lock().await.insert(root.clone(), child);
                unconfirmed.insert(root);
            }
        }
        // Only a profile whose browser is confirmed gone is released: another daemon
        // could otherwise take it and clear the singleton files of a live browser.
        self.profile_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|root, _| unconfirmed.contains(root));
        drop(held);
    }

    fn closing_error() -> BrowserError {
        BrowserError::new("BROWSER_SHUTTING_DOWN", "the daemon is shutting down")
    }

    /// The project's running browser. A dead one stays in the map: only
    /// `get_or_launch` removes it, after stopping it and waiting for it to exit,
    /// so its profile is never reused while the old process lives.
    async fn existing(&self, root: &str) -> Option<Arc<Instance>> {
        self.instances
            .lock()
            .await
            .get(root)
            .filter(|instance| instance.is_usable())
            .cloned()
    }

    async fn running(&self, root: &str) -> Result<Arc<Instance>> {
        self.existing(root).await.ok_or_else(|| {
            BrowserError::new(
                "BROWSER_NO_TAB",
                "no open tab; open one with `pu browser open <url>`",
            )
        })
    }

    async fn get_or_launch(&self, root: &str) -> Result<Arc<Instance>> {
        // One startup per project at a time; other projects are never held up by it.
        let startup = self
            .startups
            .lock()
            .await
            .entry(root.to_string())
            .or_default()
            .clone();
        let _starting = startup.lock().await;
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Self::closing_error());
        }
        let dead = {
            let mut instances = self.instances.lock().await;
            match instances.get(root) {
                Some(instance) if instance.is_usable() => {
                    // Counted while the map is held, so a Close cannot retire it in between.
                    instance
                        .pending_opens
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return Ok(instance.clone());
                }
                Some(_) => instances.remove(root),
                None => None,
            }
        };
        if let Some(dead) = dead
            && !dead.stop_and_wait(self.exit_wait).await
        {
            // Its profile is reused next: never while the old process may live.
            self.instances.lock().await.insert(root.to_string(), dead);
            return Err(BrowserError::new(
                "BROWSER_LAUNCH_FAILED",
                "the project's previous browser has not exited yet; try again shortly",
            ));
        }
        let instance = self.launch(root, launch::Mode::Headless).await?;
        // Shutdown began while this browser started: it never becomes reachable.
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            // Not confirmed gone: kept, so shutdown (waiting on this startup lock)
            // finds it, keeps owning it and keeps its profile locked.
            if !instance.stop_and_wait(self.exit_wait).await {
                self.instances
                    .lock()
                    .await
                    .insert(root.to_string(), instance);
            }
            return Err(Self::closing_error());
        }
        instance
            .pending_opens
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.instances
            .lock()
            .await
            .insert(root.to_string(), instance.clone());
        Ok(instance)
    }

    /// Forgets a project's browser once it has no tabs and no open in progress.
    /// Serialized with startup (same per-project lock), so a new browser never
    /// starts on the profile while this one is still exiting.
    async fn retire_if_unused(&self, root: &str, instance: &Arc<Instance>) {
        self.retire(root, instance, None).await;
    }

    /// Retires the browser (as `retire_if_unused`) when `target_id` is its only
    /// tab, closing that tab with it. True when it did.
    ///
    /// Closing the last tab with `Target.closeTarget` makes Chromium quit on
    /// its own on Windows and Linux (not macOS). That exit beats the graceful
    /// close: the daemon finds the pipe gone, so it neither saves the session
    /// cookies nor asks for `Browser.close`, and a cookie set just before is
    /// lost (MESH-ISSUE.75). Retiring first closes the tab by `Browser.close`.
    async fn retire_with_last_tab(
        &self,
        root: &str,
        instance: &Arc<Instance>,
        target_id: &str,
    ) -> bool {
        self.retire(root, instance, Some(target_id)).await
    }

    /// Retires when the browser has no tabs but `closing` and no open in
    /// progress. True when it was taken out of use (even if its exit is not yet
    /// confirmed: it is then kept, so the next open waits for it).
    async fn retire(&self, root: &str, instance: &Arc<Instance>, closing: Option<&str>) -> bool {
        let startup = self
            .startups
            .lock()
            .await
            .entry(root.to_string())
            .or_default()
            .clone();
        let _starting = startup.lock().await;
        let retired = {
            let mut instances = self.instances.lock().await;
            let same = instances
                .get(root)
                .is_some_and(|current| Arc::ptr_eq(current, instance));
            let unused = instance.has_only(closing)
                && instance
                    .pending_opens
                    .load(std::sync::atomic::Ordering::SeqCst)
                    == 0;
            if same && unused {
                instances.remove(root)
            } else {
                None
            }
        };
        let Some(retired) = retired else {
            return false;
        };
        if let Some(target_id) = closing {
            retired.remove_tab(target_id);
        }
        if !retired.stop_and_wait(self.exit_wait).await {
            // Not confirmed gone: keep owning it, so the next open waits for it.
            self.instances
                .lock()
                .await
                .entry(root.to_string())
                .or_insert(retired);
        }
        true
    }

    /// Replaces the project's headless browser with a visible window on the same
    /// profile (closed gracefully first, so nothing signed in is lost). A sign-in
    /// window already open is kept. When the person closes the window, it is closed
    /// in turn, and the next op starts the headless browser on what they signed in to.
    async fn begin_sign_in(&self, root: &str) -> Result<()> {
        let startup = self
            .startups
            .lock()
            .await
            .entry(root.to_string())
            .or_default()
            .clone();
        let _starting = startup.lock().await;
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Self::closing_error());
        }
        if self
            .instances
            .lock()
            .await
            .get(root)
            .is_some_and(|i| i.sign_in && i.is_usable())
        {
            return Ok(());
        }
        let executable = self.executable.clone().or_else(Self::executable);
        if executable
            .as_deref()
            .is_some_and(|e| !launch::can_sign_in(e))
            || !launch::has_display()
        {
            return Err(BrowserError::new(
                "BROWSER_NO_WINDOW",
                "this machine's browser cannot open a window (no display, or only chrome-headless-shell); sign in on a machine with Chrome and a screen",
            ));
        }
        let current = self.instances.lock().await.remove(root);
        if let Some(current) = current
            && !current.stop_and_wait(self.exit_wait).await
        {
            self.instances
                .lock()
                .await
                .insert(root.to_string(), current);
            return Err(BrowserError::new(
                "BROWSER_LAUNCH_FAILED",
                "the project's browser has not exited yet; try again shortly",
            ));
        }
        let instance = self.launch(root, launch::Mode::SignIn).await?;
        self.instances
            .lock()
            .await
            .insert(root.to_string(), instance.clone());
        tokio::spawn(watch_sign_in(Arc::downgrade(&instance)));
        Ok(())
    }

    fn executable() -> Option<PathBuf> {
        let path = std::env::var_os("PATH");
        let configured = std::env::var_os(launch::BROWSER_ENV);
        launch::find_browser(configured.as_deref(), path.as_deref())
    }

    pub(crate) fn available(&self) -> bool {
        self.base_dir.is_some() && (self.executable.is_some() || Self::executable().is_some())
    }

    async fn launch(&self, root: &str, mode: launch::Mode) -> Result<Arc<Instance>> {
        let executable = self
            .executable
            .clone()
            .or_else(Self::executable)
            .ok_or_else(|| {
                BrowserError::new(
                    "BROWSER_NOT_FOUND",
                    format!(
                        "no Chrome, Chromium, Edge or Brave found on this machine; install one or set {} to its executable",
                        launch::BROWSER_ENV
                    ),
                )
            })?;
        let base = self.base_dir.clone().ok_or_else(|| {
            BrowserError::new("BROWSER_ERROR", "no home directory for browser profiles")
        })?;
        let profile = base.join("profiles").join(launch::profile_key(root));
        let screenshots = base.join("screenshots");
        // Each Windows ancestor must have an inheritable private DACL before Chromium
        // creates files beneath it. Unix keeps the existing profile/screenshot modes.
        #[cfg(windows)]
        let dirs = [&base, &base.join("profiles"), &profile, &screenshots];
        #[cfg(unix)]
        let dirs = [&profile, &screenshots];
        for dir in dirs {
            platform::create_private_dir(dir).map_err(|e| {
                BrowserError::new("BROWSER_ERROR", format!("{}: {e}", dir.display()))
            })?;
        }
        // A failed earlier startup's browser must be gone before its profile is reused.
        let lingering = self.lingering.lock().await.remove(root);
        if let Err(child) = stop_child(lingering, self.exit_wait).await {
            self.lingering.lock().await.insert(root.to_string(), child);
            return Err(BrowserError::new(
                "BROWSER_LAUNCH_FAILED",
                "the project's previous browser has not exited yet; try again shortly",
            ));
        }
        // Only the profile's owner may prepare Chromium's singleton files.
        self.own_profile(root, &profile).await?;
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
                    self.lingering.lock().await.insert(root.to_string(), child);
                }
                return Err(error);
            }
        };
        // Before any tab opens, so the first page already has them.
        session_cookies::restore(&cdp, &profile).await;
        tracing::info!(project_root = root, pid, browser = %executable.display(), "browser started");
        let instance = Arc::new(Instance {
            cdp: cdp.clone(),
            pid,
            child: std::sync::Mutex::new(child),
            tabs: std::sync::Mutex::new(IndexMap::new()),
            initial_targets: std::sync::Mutex::new(initial),
            screenshots,
            last_used: std::sync::Mutex::new(tokio::time::Instant::now()),
            pending_opens: std::sync::atomic::AtomicUsize::new(0),
            closing: std::sync::atomic::AtomicBool::new(false),
            profile,
            sign_in: mode == launch::Mode::SignIn,
        });
        tokio::spawn(pump(Arc::downgrade(&instance), cdp, events));
        tokio::spawn(stop_when_idle(Arc::downgrade(&instance), self.idle_stop));
        Ok(instance)
    }

    /// Takes (once per daemon) an exclusive lock on the project's profile, held until
    /// shutdown. Refused while another process holds it; a lock left by a process that
    /// died is released by the kernel, so a stale profile is still reclaimed.
    async fn own_profile(&self, root: &str, profile: &Path) -> Result<()> {
        // A process forked in this daemon (another project's browser, an agent)
        // holds a copy of every descriptor, this lock's included, until it execs, so
        // a lock just released here can still read as held for a moment.
        let deadline = tokio::time::Instant::now() + PROFILE_LOCK_WAIT;
        loop {
            match self.try_own_profile(root, profile) {
                Err(error)
                    if error.code == "BROWSER_PROFILE_IN_USE"
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(PROFILE_LOCK_RETRY).await;
                }
                result => return result,
            }
        }
    }

    fn try_own_profile(&self, root: &str, profile: &Path) -> Result<()> {
        let mut locks = self.profile_locks.lock().unwrap_or_else(|e| e.into_inner());
        if locks.contains_key(root) {
            return Ok(());
        }
        let path = profile.join(".pu-daemon.lock");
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
                        "another PurePoint daemon is using this project's browser profile ({}); stop it or use its socket",
                        profile.display()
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
        locks.insert(root.to_string(), file);
        Ok(())
    }

    /// The tab a new attach stream will show. Never starts the browser.
    pub async fn attach(&self, root: &str, tab_id: Option<&str>) -> Result<(Arc<Cdp>, Arc<Tab>)> {
        let instance = self.running(root).await?;
        instance.touch();
        let tab = instance.resolve(tab_id)?;
        Ok((instance.cdp.clone(), tab))
    }

    pub async fn handle(&self, root: &str, op: BrowserOp, caller: Caller) -> Response {
        match self.run(root, op, caller, None).await {
            Ok(response) => response,
            Err(error) => error.into_response(),
        }
    }

    /// A viewer stream's `resize`, applied only while the stream lives: `ended` is
    /// checked once the tab's resize turn comes, so a pane that left while waiting
    /// behind another pane's resize never sets the size for the panes that remain.
    pub async fn resize_for_viewer(
        &self,
        root: &str,
        op: BrowserOp,
        ended: &std::sync::atomic::AtomicBool,
    ) -> Response {
        debug_assert!(matches!(op, BrowserOp::Resize { .. }));
        match self.run(root, op, Caller::Viewer, Some(ended)).await {
            Ok(response) => response,
            Err(error) => error.into_response(),
        }
    }

    async fn run(
        &self,
        root: &str,
        op: BrowserOp,
        caller: Caller,
        ended: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Response> {
        match op {
            BrowserOp::List => {
                let tabs = match self.existing(root).await {
                    Some(instance) => instance.tab_list().iter().map(|t| t.info()).collect(),
                    None => Vec::new(),
                };
                return Ok(Response::BrowserTabs { tabs });
            }
            BrowserOp::SignIn { url, done } => {
                if done {
                    if let Some(instance) = self.existing(root).await.filter(|i| i.sign_in) {
                        instance.stop_and_wait(self.exit_wait).await;
                    }
                    return Ok(Response::Ok);
                }
                self.begin_sign_in(root).await?;
                let opened =
                    Box::pin(self.run(root, BrowserOp::Open { url, opener: None }, caller, None))
                        .await?;
                if let Response::BrowserTab { tab, .. } = &opened
                    && let Some(instance) = self.existing(root).await
                    && let Ok(tab) = instance.resolve(Some(&tab.tab_id))
                {
                    let _ = instance
                        .cdp
                        .call(Some(&tab.session_id), "Page.bringToFront", json!({}))
                        .await;
                }
                return Ok(opened);
            }
            BrowserOp::Open { url, opener } => {
                if opener.is_some() && self.existing(root).await.is_some_and(|i| i.sign_in) {
                    return Err(signing_in_error());
                }
                let url = url.filter(|u| !u.trim().is_empty());
                // Counted as a pending open from inside `get_or_launch`.
                let instance = self.get_or_launch(root).await?;
                instance.touch();
                // An agent opening a page it already has open gets that page back, reloaded.
                let reusable = match (&opener, &url) {
                    (Some(agent), Some(url)) => {
                        let url = normalize_url(url);
                        instance.tab_list().into_iter().find(|tab| {
                            tab.info().opener.as_deref() == Some(agent.as_str()) && tab.shows(&url)
                        })
                    }
                    _ => None,
                };
                if let Some(tab) = reusable {
                    instance
                        .pending_opens
                        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    if tab.driver() != BrowserDriver::Human
                        && let Some(url) = &url
                    {
                        navigate(&instance.cdp, &tab, url).await?;
                    }
                    return Ok(Response::BrowserTab {
                        tab: tab.info(),
                        reused: true,
                    });
                }
                let tab = match instance.create_tab().await {
                    Ok(tab) => tab,
                    Err(error) => {
                        instance
                            .pending_opens
                            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        self.retire_if_unused(root, &instance).await;
                        return Err(error);
                    }
                };
                tab.set_opener(opener);
                if let Some(url) = url
                    && let Err(error) = navigate(&instance.cdp, &tab, &url).await
                {
                    // The caller never learns this tab's id, so it must not linger:
                    // a retry would open another beside it. Forgotten only once
                    // Chromium closed it; a close that did not get through leaves it
                    // listed (closable, and stopped with its browser when idle).
                    let closed = instance.close_target(&tab.target_id).await;
                    if closed.is_ok() {
                        instance.remove_tab(&tab.target_id);
                    }
                    instance
                        .pending_opens
                        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    self.retire_if_unused(root, &instance).await;
                    return Err(error);
                }
                instance
                    .pending_opens
                    .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                return Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: false,
                });
            }
            BrowserOp::Close { tab_id } => {
                let instance = self.running(root).await?;
                let tab = instance.resolve(tab_id.as_deref())?;
                if self
                    .retire_with_last_tab(root, &instance, &tab.target_id)
                    .await
                {
                    return Ok(Response::Ok);
                }
                // The tab is forgotten only once Chromium has closed it: a close that
                // did not get through leaves it listed, so it can be closed again.
                instance.close_target(&tab.target_id).await?;
                instance.remove_tab(&tab.target_id);
                self.retire_if_unused(root, &instance).await;
                return Ok(Response::Ok);
            }
            _ => {}
        }

        let instance = self.running(root).await?;
        instance.touch();
        let tab = instance.resolve(op.tab_id())?;
        if op.acts_on_page() && caller == Caller::Agent && instance.sign_in {
            return Err(signing_in_error());
        }
        if op.acts_on_page() && caller == Caller::Agent && tab.driver() == BrowserDriver::Human {
            return Err(BrowserError::new(
                "BROWSER_HUMAN_DRIVING",
                "a person is driving this tab; wait for them to hand it back",
            ));
        }
        let cdp = &instance.cdp;
        let session = Some(tab.session_id.as_str());
        match op {
            BrowserOp::Open { .. }
            | BrowserOp::List
            | BrowserOp::Close { .. }
            | BrowserOp::SignIn { .. } => unreachable!(),
            BrowserOp::Navigate { url, .. } => {
                navigate(cdp, &tab, &url).await?;
                Ok(Response::BrowserTab {
                    tab: tab.info(),
                    reused: false,
                })
            }
            BrowserOp::History { direction, .. } => {
                history(cdp, &tab, direction).await?;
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
                let tree = cdp
                    .call(session, "Accessibility.getFullAXTree", json!({}))
                    .await?;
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
                let (backend, page) = element_ref(&tab, &element)?;
                let (x, y) = element_center(cdp, &tab, backend).await?;
                // The coordinates belong to `page`: a click after a navigation would
                // land on whatever the new page has there.
                click(cdp, &tab, &page, x, y).await?;
                Ok(Response::Ok)
            }
            BrowserOp::Type {
                element,
                text,
                submit,
                ..
            } => {
                if let Some(element) = element {
                    let (backend, page) = element_ref(&tab, &element)?;
                    focus_and_select(cdp, &tab, backend).await?;
                    ensure_on(&tab, &page)?;
                }
                cdp.call(session, "Input.insertText", json!({ "text": text }))
                    .await?;
                if submit {
                    press(cdp, &tab, "Enter").await?;
                }
                Ok(Response::Ok)
            }
            BrowserOp::Press { key, .. } => {
                press(cdp, &tab, &key).await?;
                Ok(Response::Ok)
            }
            BrowserOp::Scroll { dx, dy, .. } => {
                let viewport = tab.viewport();
                cdp.call(
                    session,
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
                let path = screenshot(cdp, &tab, &instance.screenshots, path, full_page).await?;
                Ok(Response::BrowserScreenshot {
                    tab_id: tab.target_id.clone(),
                    path,
                })
            }
            BrowserOp::Console { clear, .. } => Ok(Response::BrowserConsole {
                tab_id: tab.target_id.clone(),
                entries: tab.console(clear),
            }),
            BrowserOp::Eval { expression, .. } => {
                let value = evaluate(cdp, &tab, &expression).await?;
                Ok(Response::BrowserEvalResult {
                    tab_id: tab.target_id.clone(),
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
                wait(cdp, &tab, text.as_deref(), timeout).await?;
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
                dispatch_input(cdp, &tab, event);
                Ok(Response::Ok)
            }
            BrowserOp::Resize {
                width,
                height,
                scale,
                ..
            } => {
                if instance.sign_in {
                    // The window sets the page's size; panes only watch it.
                    return Ok(Response::Ok);
                }
                let viewport = Viewport {
                    width: width.clamp(200, 4000),
                    height: height.clamp(150, 4000),
                    scale: if scale.is_finite() {
                        scale.clamp(1.0, 3.0)
                    } else {
                        1.0
                    },
                };
                // One resize at a time per tab, across all its viewers: check, apply
                // and record as one step, so the record matches what Chromium uses.
                let _resizing = tab.lock_resize().await;
                if ended.is_some_and(|ended| ended.load(std::sync::atomic::Ordering::SeqCst)) {
                    return Ok(Response::Ok);
                }
                if !tab.viewport_is(viewport) {
                    // Recorded only once Chromium accepts it, so a failed resize is retried.
                    // A failure may still have applied part of it (a timeout after Chromium
                    // got the command): the record is then marked unknown, so the next
                    // request for any size, the recorded one included, is applied.
                    if let Err(error) = apply_viewport(cdp, &tab, viewport).await {
                        tab.viewport_unknown();
                        return Err(error);
                    }
                    tab.set_viewport(viewport);
                    if tab.has_viewers() {
                        // New frame bounds take effect on a fresh screencast.
                        cdp.send(session, "Page.stopScreencast", json!({}));
                        tab.start_screencast(cdp);
                    }
                }
                Ok(Response::Ok)
            }
            BrowserOp::FrameAck { .. } => Err(BrowserError::new(
                "ATTACH_REQUIRED",
                "frame_ack is only meaningful on a browser_attach stream",
            )),
        }
    }
}

fn signing_in_error() -> BrowserError {
    BrowserError::new(
        "BROWSER_SIGNING_IN",
        "a person is signing in, in the browser window; wait until they close it",
    )
}

/// How often an open sign-in window's session cookies are saved, so they survive
/// the person quitting the browser outright rather than closing its window.
const SIGN_IN_SAVE: Duration = Duration::from_secs(5);

/// Closes the sign-in window's browser once the person has closed its last tab,
/// saving its session cookies as it goes.
async fn watch_sign_in(instance: Weak<Instance>) {
    let mut had_tab = false;
    let mut since_save = Duration::ZERO;
    let tick = Duration::from_millis(500);
    loop {
        tokio::time::sleep(tick).await;
        let Some(instance) = instance.upgrade() else {
            return;
        };
        if !instance.is_usable() {
            return;
        }
        let opening = instance
            .pending_opens
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0;
        if !instance.is_empty() {
            had_tab = true;
        } else if had_tab && !opening {
            tracing::info!(
                pid = instance.pid,
                "sign-in window closed; back to headless"
            );
            instance.stop_and_wait(EXIT_WAIT).await;
            return;
        }
        since_save += tick;
        if since_save >= SIGN_IN_SAVE {
            since_save = Duration::ZERO;
            session_cookies::save(&instance.cdp, &instance.profile).await;
        }
    }
}

/// Stops the browser once it has gone unused, by closing it (or ending its process
/// tree if it does not close): the pump then closes its tabs, and the next op
/// starts a fresh browser.
async fn stop_when_idle(instance: Weak<Instance>, idle: Duration) {
    loop {
        tokio::time::sleep(IDLE_CHECK.min(idle)).await;
        let Some(instance) = instance.upgrade() else {
            return;
        };
        if !instance.cdp.is_alive() {
            return;
        }
        if instance.is_idle(idle) {
            tracing::info!(pid = instance.pid, "stopping idle browser");
            // Closed, not killed, so the profile keeps what was signed in lately.
            // The child stays with the instance: the next open reaps it.
            let tracked = instance
                .child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(track_exit);
            if tracked {
                instance
                    .closing
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                session_cookies::save(&instance.cdp, &instance.profile).await;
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
        for tab in instance.tab_list() {
            tab.mark_closed();
        }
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
    tab: &Tab,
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
                if event.session_id.as_deref() != Some(tab.session_id.as_str()) {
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
                    == Some(tab.target_id.as_str());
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

async fn navigate(cdp: &Cdp, tab: &Tab, url: &str) -> Result<()> {
    let url = normalize_url(&resolve_against(&tab.info().url, url));
    tab.set_requested(&url);
    // Only the latest navigation publishes its URL: an earlier one that finishes
    // late must not overwrite what a newer one already reported.
    let revision = tab.begin_navigation();
    let mut events = cdp.subscribe();
    let result = cdp
        .call(
            Some(&tab.session_id),
            "Page.navigate",
            json!({ "url": url }),
        )
        .await?;
    if let Some(error) = result.get("errorText").and_then(Value::as_str) {
        return Err(BrowserError::new(
            "BROWSER_NAVIGATION_FAILED",
            format!("could not load {url}: {error}"),
        ));
    }
    // A same-document navigation (a #fragment) has no loader and no load event.
    if let Some(loader) = result.get("loaderId").and_then(Value::as_str) {
        wait_for_load(&mut events, tab, Some(loader), LOAD_TIMEOUT).await;
    }
    tab.set_page_for(revision, Some(&url), None);
    refresh_history(cdp, tab).await;
    // `set_page` above may race the browser's own URL report; the browser wins.
    if let Ok(info) = cdp
        .call(
            None,
            "Target.getTargetInfo",
            json!({ "targetId": tab.target_id }),
        )
        .await
        && let Some(info) = info.get("targetInfo")
    {
        tab.set_page_for(
            revision,
            info.get("url").and_then(Value::as_str),
            info.get("title").and_then(Value::as_str),
        );
    }
    Ok(())
}

async fn history(cdp: &Cdp, tab: &Tab, direction: BrowserHistory) -> Result<()> {
    let session = Some(tab.session_id.as_str());
    let mut events = cdp.subscribe();
    match direction {
        BrowserHistory::Reload => {
            cdp.call(session, "Page.reload", json!({})).await?;
        }
        BrowserHistory::Back | BrowserHistory::Forward => {
            let history = cdp
                .call(session, "Page.getNavigationHistory", json!({}))
                .await?;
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
            cdp.call(
                session,
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await?;
        }
    }
    wait_for_load(&mut events, tab, None, LOAD_TIMEOUT).await;
    refresh_history(cdp, tab).await;
    Ok(())
}

/// Refuses to act once the tab has left the page an element was resolved on.
fn ensure_on(tab: &Tab, page: &tab::DocumentMark) -> Result<()> {
    if tab.is_on(page) {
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

async fn element_center(cdp: &Cdp, tab: &Tab, backend: i64) -> Result<(f64, f64)> {
    let session = Some(tab.session_id.as_str());
    // Best effort: an element in a fixed header cannot scroll and needs not.
    let _ = cdp
        .call(
            session,
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend }),
        )
        .await;
    let quads = cdp
        .call(
            session,
            "DOM.getContentQuads",
            json!({ "backendNodeId": backend }),
        )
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

async fn click(cdp: &Cdp, tab: &Tab, page: &tab::DocumentMark, x: f64, y: f64) -> Result<()> {
    let session = Some(tab.session_id.as_str());
    let mouse = |kind: &str, buttons: u32| {
        let button = if kind == "mouseMoved" { "none" } else { "left" };
        json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1 })
    };
    // Checked before the move and the press: never press on a page the element is
    // not on.
    ensure_on(tab, page)?;
    cdp.call(session, "Input.dispatchMouseEvent", mouse("mouseMoved", 0))
        .await?;
    ensure_on(tab, page)?;
    let pressed = cdp
        .call(
            session,
            "Input.dispatchMouseEvent",
            mouse("mousePressed", 1),
        )
        .await;
    // The release is sent even after a failed press (it may have reached the page,
    // say a timeout), so no button is left held down; the press's error is reported.
    let released = cdp
        .call(
            session,
            "Input.dispatchMouseEvent",
            mouse("mouseReleased", 0),
        )
        .await;
    pressed?;
    released?;
    Ok(())
}

/// Focuses an element and selects its contents, so typed text replaces them.
async fn focus_and_select(cdp: &Cdp, tab: &Tab, backend: i64) -> Result<()> {
    let session = Some(tab.session_id.as_str());
    let resolved = cdp
        .call(
            session,
            "DOM.resolveNode",
            json!({ "backendNodeId": backend }),
        )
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
    let focused = cdp.call(
        session,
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
async fn press(cdp: &Cdp, tab: &Tab, chord: &str) -> Result<()> {
    let session = Some(tab.session_id.as_str());
    let (mods, key) = parse_chord(chord);
    let info = keys::lookup(&key);
    cdp.call(
        session,
        "Input.dispatchKeyEvent",
        keys::key_event(true, &info, mods),
    )
    .await?;
    cdp.call(
        session,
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
    cdp: &Cdp,
    tab: &Tab,
    dir: &Path,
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
            let short: String = tab.target_id.chars().take(8).collect();
            dir.join(format!("{short}-{stamp}.png"))
        }
    };
    let result = cdp
        .call(
            Some(&tab.session_id),
            "Page.captureScreenshot",
            json!({ "format": "png", "captureBeyondViewport": full_page }),
        )
        .await?;
    let data = result.get("data").and_then(Value::as_str).ok_or_else(|| {
        BrowserError::new("BROWSER_ERROR", "Page.captureScreenshot returned no image")
    })?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| BrowserError::new("BROWSER_ERROR", format!("bad screenshot data: {e}")))?;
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

async fn evaluate(cdp: &Cdp, tab: &Tab, expression: &str) -> Result<Value> {
    let result = cdp
        .call(
            Some(&tab.session_id),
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

async fn wait(cdp: &Cdp, tab: &Tab, text: Option<&str>, timeout: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    match text {
        Some(text) => {
            let expression = format!(
                "!!(document.body && document.body.innerText.includes({}))",
                serde_json::to_string(text).unwrap_or_default()
            );
            loop {
                if evaluate(cdp, tab, &expression).await? == Value::Bool(true) {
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

fn dispatch_input(cdp: &Cdp, tab: &Tab, event: BrowserInputEvent) {
    let (method, params) = input_command(&event);
    cdp.send(Some(&tab.session_id), method, params);
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let profile = tmp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let first = BrowserManager::new(None);
        first.own_profile("/p", &profile).await.unwrap();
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
            second.try_own_profile("/p", &profile).map_err(|e| e.code),
            Err("BROWSER_PROFILE_IN_USE"),
            "the forked child still holds the lock"
        );
        second.own_profile("/p", &profile).await.unwrap();
        assert!(forked.join().unwrap().success());
    }

    #[tokio::test]
    async fn given_a_profile_another_daemon_keeps_should_still_refuse_it() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let other = BrowserManager::new(None);
        other.own_profile("/p", &profile).await.unwrap();
        let started = tokio::time::Instant::now();
        let refused = BrowserManager::new(None).own_profile("/p", &profile).await;
        assert_eq!(refused.map_err(|e| e.code), Err("BROWSER_PROFILE_IN_USE"));
        assert!(started.elapsed() >= PROFILE_LOCK_WAIT);
        drop(other);
    }

    #[tokio::test]
    async fn given_the_previous_page_loading_late_should_wait_for_the_new_pages_load() {
        let tab = Tab::new(
            "T1".into(),
            "S1".into(),
            Viewport {
                width: 800,
                height: 600,
                scale: 1.0,
            },
        );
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
            wait_for_load(&mut receiver, &tab, Some("L2"), Duration::from_secs(5)).await;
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
