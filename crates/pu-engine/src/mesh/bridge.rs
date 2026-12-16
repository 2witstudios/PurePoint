//! The bridge behind `pu-device/1` (C45, R21; Rev 2.8.5 ruling 26).
//!
//! - **Where it is** ([`locate`]): the Node and `bridge/main.js` this
//!   daemon shipped with. In the macOS app, the Point Guard runtime beside
//!   the daemon (`Contents/Resources/PointGuard/runtime-manifest.json`,
//!   whose Node is in `Contents/Helpers`); elsewhere, the phone access
//!   payload for this exact version (`~/.pu/pointguard/<version>/`, as
//!   `pu phone` runs it). Each file must be the user's (or root's), a
//!   regular file writable by nobody else, inside the bundle or payload; it
//!   is checked when found and again before each start. It is looked for
//!   again every [`LOCATE_AGAIN`], so a payload installed later is offered.
//!   `PU_DEVICE_BRIDGE` and `PU_DEVICE_BRIDGE_NODE` name both outright
//!   (tests, development) and are trusted as the daemon's own user's
//!   choice. With no Node found the edge doesn't offer `pu-device/1`, and
//!   `pu mesh status` says why (ruling 26).
//! - **The hand-off socket.** The daemon serves `~/.pu/mesh/device.sock`
//!   itself with its transport's listener (owner-only; same-user peers
//!   only), so it, not Node, owns that socket's security. A bridge in
//!   device mode connects and parks connections there; the daemon writes
//!   each device session down one ([`super::device`]).
//! - **Who runs it.** Whichever bridge parks connections takes device
//!   sessions: the macOS app's or `pu phone`'s, or one this daemon starts
//!   when a session finds none parked. The daemon runs its own in device
//!   mode (`--device`, no LANP listener) against the socket it serves,
//!   restarts it with [`super::link::backoff`] when a session needs it
//!   again (the backoff starts over only once the bridge took a session),
//!   and stops it [`IDLE_STOP`] after the last device session. It never
//!   stops a bridge it didn't start, and its bridge ends with the daemon
//!   (stdin closes).

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::engine::Engine;

/// How long the daemon's own bridge outlives its last device session.
pub const IDLE_STOP: Duration = Duration::from_secs(10 * 60);
/// How long a bridge found (or not) is taken as found before looking again.
pub const LOCATE_AGAIN: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(30)
};
/// The most bridge connections kept parked; past it the oldest goes.
const PARKED_MAX: usize = 8;

/// The version this daemon was released as (the payload records the same).
const PU_VERSION: &str = match option_env!("PU_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// How to run the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub node: PathBuf,
    pub entry: PathBuf,
    /// Found in a bundle or payload: both files are checked again
    /// ([`trusted`]) before each start. Named by the environment: not.
    pub checked: bool,
}

/// The bridge this daemon can run, or why there is none (ruling 26).
pub fn locate() -> Result<Launch, String> {
    if let (Some(entry), Some(node)) = (
        std::env::var_os("PU_DEVICE_BRIDGE"),
        std::env::var_os("PU_DEVICE_BRIDGE_NODE"),
    ) {
        return Ok(Launch {
            node: PathBuf::from(node),
            entry: PathBuf::from(entry),
            checked: false,
        });
    }
    let exe = std::env::current_exe().map_err(|e| format!("no daemon path: {e}"))?;
    if let Some(launch) = in_app_bundle(&exe) {
        return launch;
    }
    let home = pu_core::paths::home_dir().map_err(|e| format!("no home directory: {e}"))?;
    in_payload(&home.join(".pu/pointguard").join(PU_VERSION))
}

/// The macOS app's bundled runtime, when this daemon runs from the bundle.
/// Its manifest names the Node in `Contents/Helpers` (`../../Helpers/…`):
/// paths may leave the runtime's directory, never the bundle's `Contents`.
fn in_app_bundle(exe: &Path) -> Option<Result<Launch, String>> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    let resources = contents.join("Resources/PointGuard");
    Some(from_manifest(&resources, contents, |manifest| {
        let paths = &manifest["paths"];
        Some((
            paths["node"].as_str()?.to_string(),
            paths["entry"].as_str()?.to_string(),
        ))
    }))
}

/// The phone access payload for this version (Linux, Windows).
fn in_payload(payload: &Path) -> Result<Launch, String> {
    from_manifest(payload, payload, |manifest| {
        (manifest["puVersion"].as_str() == Some(PU_VERSION)).then(|| {
            let node = if cfg!(windows) {
                "bin/node.exe"
            } else {
                "bin/node"
            };
            (node.to_string(), "bridge/main.js".to_string())
        })
    })
}

/// The Node and entry `dir`'s `runtime-manifest.json` names, relative to
/// `dir` and inside `within`.
fn from_manifest(
    dir: &Path,
    within: &Path,
    paths: impl FnOnce(&serde_json::Value) -> Option<(String, String)>,
) -> Result<Launch, String> {
    let file = dir.join("runtime-manifest.json");
    let text = std::fs::read_to_string(&file)
        .map_err(|_| format!("no bridge runtime at {}", dir.display()))?;
    let manifest: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| format!("{} is unreadable", file.display()))?;
    let (node, entry) = paths(&manifest)
        .ok_or_else(|| format!("{} is not for this daemon ({PU_VERSION})", file.display()))?;
    let resolve = |relative: &str| {
        inside(dir, relative, within)
            .filter(|path| trusted(path))
            .ok_or_else(|| {
                format!(
                    "{} is missing or not safe to run",
                    dir.join(relative).display()
                )
            })
    };
    Ok(Launch {
        node: resolve(&node)?,
        entry: resolve(&entry)?,
        checked: true,
    })
}

/// `relative` joined to `dir`, its `..` resolved by name, when it stays
/// inside `within`; never an absolute path.
fn inside(dir: &Path, relative: &str, within: &Path) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(name) => path.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (path.starts_with(within) && path != within).then_some(path)
}

/// A file the daemon will run: a regular file, not a link, owned by this
/// user (or root) and writable by nobody else.
fn trusted(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        if (meta.uid() != uid && meta.uid() != 0) || meta.permissions().mode() & 0o022 != 0 {
            return false;
        }
    }
    true
}

#[derive(Default)]
struct Inner {
    /// The bridge this daemon started, while it runs.
    child: Option<tokio::process::Child>,
    sessions: usize,
    idle_since: Option<Instant>,
    /// Starts since the bridge last took a session.
    attempt: u32,
    not_before: Option<Instant>,
    watching: bool,
}

/// Bridge connections parked at the hand-off socket, oldest first.
#[derive(Default)]
struct Parked {
    waiting: Mutex<VecDeque<pu_transport::Stream>>,
    arrived: tokio::sync::Notify,
}

impl Parked {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<pu_transport::Stream>> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

type Locator = Box<dyn Fn() -> Result<Launch, String> + Send + Sync>;

/// The daemon's view of the bridge.
pub struct Bridge {
    locator: Locator,
    located: Mutex<Option<(Instant, Result<Launch, String>)>>,
    #[cfg(test)]
    fixed: Mutex<Option<Result<Launch, String>>>,
    inner: Mutex<Inner>,
    parked: Arc<Parked>,
    listening: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The socket this daemon serves, for its bridge to reach it.
    daemon_socket: Mutex<Option<PathBuf>>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self::with_locator(Box::new(locate))
    }
}

impl Bridge {
    fn with_locator(locator: Locator) -> Self {
        Self {
            locator,
            located: Mutex::new(None),
            #[cfg(test)]
            fixed: Mutex::new(None),
            inner: Mutex::new(Inner::default()),
            parked: Arc::new(Parked::default()),
            listening: Mutex::new(None),
            daemon_socket: Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The bridge this daemon can run (ruling 26), looked for again once
    /// [`LOCATE_AGAIN`] has passed since the last look.
    pub fn available(&self) -> Result<Launch, String> {
        #[cfg(test)]
        if let Some(fixed) = self
            .fixed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return fixed;
        }
        let mut located = self
            .located
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, found)) = located.as_ref()
            && at.elapsed() < LOCATE_AGAIN
        {
            return found.clone();
        }
        let found = (self.locator)();
        *located = Some((Instant::now(), found.clone()));
        found
    }

    /// The socket this daemon serves (`IpcServer::bind`): its own bridge
    /// binds device connections there.
    pub fn set_daemon_socket(&self, socket: &Path) {
        *self
            .daemon_socket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(socket.to_path_buf());
    }

    fn daemon_socket(&self) -> std::io::Result<PathBuf> {
        match self
            .daemon_socket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            Some(socket) => Ok(socket),
            None => pu_core::paths::daemon_socket_path(),
        }
    }

    /// Serve the hand-off socket, unless this daemon does already (the edge
    /// starts it; a device session makes sure).
    pub fn listen(&self, engine: &Engine) {
        let mut listening = self
            .listening
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if listening.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let Some(path) = super::device::socket_path(engine) else {
            return;
        };
        let bound = pu_transport::Endpoint::for_socket(&path)
            .and_then(|endpoint| pu_transport::Listener::bind(&endpoint));
        match bound {
            Ok(listener) => *listening = Some(tokio::spawn(park(listener, self.parked.clone()))),
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "cannot serve the device hand-off socket");
            }
        }
    }

    /// Stop serving the hand-off socket and let every parked connection go
    /// (`pu mesh leave`).
    pub fn stop_listening(&self) {
        if let Some(task) = self
            .listening
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
        self.parked.lock().clear();
    }

    /// A parked bridge connection, oldest first, waiting until `deadline`
    /// for one; with none parked, this daemon's bridge is wanted.
    pub(crate) async fn take(
        &self,
        engine: &Arc<Engine>,
        deadline: tokio::time::Instant,
    ) -> Option<pu_transport::Stream> {
        loop {
            let arrived = self.parked.arrived.notified();
            if let Some(stream) = self.parked.lock().pop_front() {
                return Some(stream);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            self.wanted(engine);
            let wake = (tokio::time::Instant::now() + Duration::from_millis(100)).min(deadline);
            let _ = tokio::time::timeout_at(wake, arrived).await;
        }
    }

    /// Connections parked now: a bridge (this daemon's, the app's or `pu
    /// phone`'s) is waiting for device sessions.
    pub fn parked(&self) -> usize {
        self.parked.lock().len()
    }

    /// Whether a device session can be served here: a bridge parked now,
    /// or one this daemon can run (ruling 26).
    pub fn serves_devices(&self) -> bool {
        self.parked() > 0 || self.available().is_ok()
    }

    /// A device session found no bridge connection parked: start this
    /// daemon's bridge, unless it runs already or is backing off.
    pub fn wanted(&self, engine: &Arc<Engine>) {
        let Ok(launch) = self.available() else {
            return;
        };
        let Some(socket) = super::device::socket_path(engine) else {
            return;
        };
        let mut inner = self.lock();
        if let Some(child) = inner.child.as_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                return;
            }
            inner.child = None;
        }
        let now = Instant::now();
        if inner.not_before.is_some_and(|at| now < at) {
            return;
        }
        // What was safe to run when found must still be (arch 8).
        if launch.checked && !(trusted(&launch.node) && trusted(&launch.entry)) {
            tracing::warn!(
                node = %launch.node.display(),
                entry = %launch.entry.display(),
                "the device bridge is no longer safe to run"
            );
            self.located
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            return;
        }
        inner.not_before = Some(now + super::link::backoff(inner.attempt));
        inner.attempt = inner.attempt.saturating_add(1);
        let daemon = match self.daemon_socket() {
            Ok(daemon) => daemon,
            Err(error) => {
                tracing::warn!(%error, "no daemon socket for the device bridge");
                return;
            }
        };
        match spawn(&launch, &socket, &daemon) {
            Ok(child) => {
                tracing::info!(pid = child.id(), "started the device bridge");
                inner.child = Some(child);
                if !std::mem::replace(&mut inner.watching, true) {
                    tokio::spawn(idle_stop(Arc::downgrade(engine)));
                }
            }
            Err(error) => tracing::warn!(%error, "could not start the device bridge"),
        }
    }

    /// The bridge took a session (its line was written): restarts start
    /// over from the first backoff.
    pub fn took(&self) {
        let mut inner = self.lock();
        inner.attempt = 0;
        inner.not_before = None;
    }

    fn session_opened(&self) {
        let mut inner = self.lock();
        inner.sessions += 1;
        inner.idle_since = None;
    }

    fn session_closed(&self) {
        let mut inner = self.lock();
        inner.sessions = inner.sessions.saturating_sub(1);
        if inner.sessions == 0 {
            inner.idle_since = Some(Instant::now());
        }
    }

    /// Stop this daemon's bridge if no session has needed it for `idle`.
    /// Returns whether the watch is still needed (a bridge still runs).
    fn stop_if_idle(&self, idle: Duration) -> bool {
        let mut inner = self.lock();
        let Some(child) = inner.child.as_mut() else {
            inner.watching = false;
            return false;
        };
        if !matches!(child.try_wait(), Ok(None)) {
            inner.child = None;
            inner.watching = false;
            return false;
        }
        if inner.sessions == 0
            && inner
                .idle_since
                .is_some_and(|since| since.elapsed() >= idle)
        {
            tracing::info!("stopping the idle device bridge");
            inner.child = None;
            inner.watching = false;
            return false;
        }
        true
    }

    /// Use `located` in place of looking for the bridge (tests).
    #[cfg(test)]
    pub fn set_for_test(&self, located: Result<Launch, String>) {
        *self
            .fixed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(located);
    }

    /// Whether this daemon's own bridge runs (tests).
    #[cfg(test)]
    pub fn running(&self) -> bool {
        self.lock()
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

/// A device session using the bridge, from its open to its end, however it
/// ends: while any is held this daemon's bridge isn't stopped as idle.
pub struct Using {
    engine: Arc<Engine>,
}

impl Using {
    pub fn new(engine: Arc<Engine>) -> Self {
        engine.mesh_bridge().session_opened();
        Self { engine }
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        self.engine.mesh_bridge().session_closed();
    }
}

/// Keep the same-user connections the hand-off socket accepts parked; a
/// connection from another user is closed at once.
async fn park(mut listener: pu_transport::Listener, parked: Arc<Parked>) {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) if peer.is_same_user() => {
                let mut waiting = parked.lock();
                if waiting.len() >= PARKED_MAX {
                    waiting.pop_front();
                }
                waiting.push_back(stream);
                drop(waiting);
                parked.arrived.notify_one();
            }
            Ok((_, peer)) => {
                tracing::warn!(pid = ?peer.pid, "refused another user's connection to the device hand-off socket");
            }
            Err(error) => {
                tracing::warn!(%error, "device hand-off accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Run the bridge in device mode against the hand-off `socket` and the
/// daemon socket `daemon`; it ends when its stdin closes, so it never
/// outlives the daemon.
fn spawn(launch: &Launch, socket: &Path, daemon: &Path) -> std::io::Result<tokio::process::Child> {
    // No console window on Windows (`pu_core::process::command`).
    tokio::process::Command::from(pu_core::process::command(&launch.node))
        .arg(&launch.entry)
        .arg("--device")
        .env("PU_DEVICE_SOCKET", socket)
        .env("PU_DAEMON_SOCKET", daemon)
        .env("POINT_GUARD_APP_LIFETIME", "stdin")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
}

async fn idle_stop(engine: std::sync::Weak<Engine>) {
    let every = if cfg!(test) {
        Duration::from_millis(50)
    } else {
        Duration::from_secs(30)
    };
    loop {
        tokio::time::sleep(every).await;
        let Some(engine) = engine.upgrade() else {
            return;
        };
        if !engine.mesh_bridge().stop_if_idle(idle_after()) {
            return;
        }
    }
}

fn idle_after() -> Duration {
    if cfg!(test) {
        Duration::from_millis(300)
    } else {
        IDLE_STOP
    }
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
