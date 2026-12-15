//! The bridge behind `pu-device/1` (C45, R21; Rev 2.8.5 ruling 26).
//!
//! - **Where it is** ([`locate`]): the Node and `bridge/main.js` this
//!   daemon shipped with. In the macOS app, the Point Guard runtime beside
//!   the daemon (`Contents/Resources/PointGuard/runtime-manifest.json`);
//!   elsewhere, the phone access payload for this exact version
//!   (`~/.pu/pointguard/<version>/`, as `pu phone` runs it). `PU_DEVICE_BRIDGE`
//!   and `PU_DEVICE_BRIDGE_NODE` name both outright (tests, development).
//!   With no Node found the edge doesn't offer `pu-device/1`, and
//!   `pu mesh status` says why (ruling 26).
//! - **Who runs it.** Whatever listens on `~/.pu/mesh/device.sock` takes
//!   device sessions: the macOS app's or `pu phone`'s bridge, or one this
//!   daemon starts when a device session finds nobody there. The daemon
//!   runs its own in device mode (`--device`, no LANP listener), restarts it
//!   with [`super::link::backoff`] when a session needs it again, and stops
//!   it [`IDLE_STOP`] after the last device session. It never stops a bridge
//!   it didn't start, and its bridge ends with the daemon (stdin closes).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::engine::Engine;

/// How long the daemon's own bridge outlives its last device session.
pub const IDLE_STOP: Duration = Duration::from_secs(10 * 60);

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
fn in_app_bundle(exe: &Path) -> Option<Result<Launch, String>> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    let resources = contents.join("Resources/PointGuard");
    Some(from_manifest(&resources, |manifest| {
        let paths = &manifest["paths"];
        Some((
            paths["node"].as_str()?.to_string(),
            paths["entry"].as_str()?.to_string(),
        ))
    }))
}

/// The phone access payload for this version (Linux, Windows).
fn in_payload(payload: &Path) -> Result<Launch, String> {
    from_manifest(payload, |manifest| {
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

fn from_manifest(
    dir: &Path,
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
        let path = dir.join(relative);
        (!Path::new(relative).is_absolute() && !relative.contains("..") && trusted(&path))
            .then_some(path)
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
    })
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
    /// Starts since the last session that the bridge took.
    attempt: u32,
    not_before: Option<Instant>,
    watching: bool,
}

/// The daemon's view of the bridge.
#[derive(Default)]
pub struct Bridge {
    located: Mutex<Option<Result<Launch, String>>>,
    inner: Mutex<Inner>,
}

impl Bridge {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The bridge this daemon can run, looked for once (ruling 26).
    pub fn available(&self) -> Result<Launch, String> {
        self.located
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(locate)
            .clone()
    }

    /// A device session found nobody on the hand-off socket: start this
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
        inner.not_before = Some(now + super::link::backoff(inner.attempt));
        inner.attempt = inner.attempt.saturating_add(1);
        match spawn(&launch, &socket) {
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

    /// A device session reached the bridge.
    pub fn session_opened(&self) {
        let mut inner = self.lock();
        inner.sessions += 1;
        inner.idle_since = None;
        inner.attempt = 0;
        inner.not_before = None;
    }

    /// A device session ended.
    pub fn session_closed(&self) {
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
            .located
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

/// Run the bridge in device mode for `socket`; it ends when its stdin
/// closes, so it never outlives the daemon.
fn spawn(launch: &Launch, socket: &Path) -> std::io::Result<tokio::process::Child> {
    let daemon = pu_core::paths::daemon_socket_path()?;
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
