//! Port of `Services/DaemonLifecycle.swift` (REQ-WINAPP-063): find `pu-engine.exe`, reuse a
//! healthy daemon, otherwise start one tied to the app, and restart a daemon speaking another
//! protocol or running a different image from the bundled engine.
//!
//! - The binary: `PU_ENGINE_PATH` alone when set, else beside the app exe (the Tauri
//!   sidecar), the resource dir, then `%USERPROFILE%\.pu\bin`. Every candidate must pass
//!   `pu_core::win_security::check_trusted_binary`; the order and check are `pu`'s
//!   ([`pu_core::engine_binary`]).
//! - Reuse: a compatible protocol and the same bundled image (or a byte-identical copy)
//!   identify a current daemon. BUSY proves the daemon is alive and leaves it running.
//! - Start: `pu-engine.exe --managed --parent-pid <app pid> --socket <socket>`, detached,
//!   with no window, stderr appended to `daemon.log`, then health polled with backoff.
//!
//! Operations are serialized, so N callers at launch start at most one daemon.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::{PROTOCOL_VERSION, Request, Response};
use serde::Serialize;

use super::client::{DaemonClient, DaemonError, write_request};
use super::compatibility::{self, Decision};

/// Longest a single health probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// The connection to the local daemon, as the UI shows it (`daemon-state` event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ConnectionState {
    /// Not yet checked.
    Idle,
    /// Probing, or starting a daemon.
    Starting,
    /// A compatible daemon answers. `pid` is unknown when it answered `BUSY`.
    Connected {
        pid: Option<u32>,
        /// This app started it, so it ends with the app (`--parent-pid`).
        launched: bool,
    },
    /// The daemon speaks another protocol version.
    Incompatible {
        daemon_version: u32,
        app_version: u32,
        message: String,
    },
    /// No daemon could be reached or started. `message` is the banner text.
    Failed { kind: String, message: String },
}

impl ConnectionState {
    fn failed(error: &DaemonError) -> Self {
        match error {
            DaemonError::Incompatible { daemon, app } => Self::Incompatible {
                daemon_version: *daemon,
                app_version: *app,
                message: error.to_string(),
            },
            _ => Self::Failed {
                kind: error.kind().into(),
                message: error.to_string(),
            },
        }
    }
}

/// Where to look for `pu-engine.exe`.
#[derive(Debug, Clone, Default)]
pub struct BinaryLocator {
    /// Searched in order: the app exe's directory, then the resource directory.
    pub dirs: Vec<PathBuf>,
    /// `%USERPROFILE%`, for `.pu\bin`.
    pub home: Option<PathBuf>,
    /// `PU_ENGINE_PATH`: the only candidate when set.
    pub explicit: Option<OsString>,
}

impl BinaryLocator {
    /// The app's own locations plus the user's install and `PU_ENGINE_PATH`.
    pub fn for_app(resource_dir: Option<PathBuf>) -> Self {
        let exe_dir = std::env::current_exe()
            .and_then(pu_core::canon::canonicalize)
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        Self {
            dirs: exe_dir.into_iter().chain(resource_dir).collect(),
            home: pu_core::paths::home_dir().ok(),
            explicit: std::env::var_os(pu_core::engine_binary::ENGINE_PATH_ENV)
                .filter(|v| !v.is_empty()),
        }
    }

    /// The first trusted candidate, or why each one was refused.
    pub fn find(&self) -> Result<PathBuf, String> {
        use pu_core::engine_binary;
        let candidates = match &self.explicit {
            Some(explicit) => match which::which(explicit) {
                Ok(path) => vec![path],
                Err(e) => {
                    return Err(format!(
                        "{}={}: {e}",
                        engine_binary::ENGINE_PATH_ENV,
                        explicit.to_string_lossy()
                    ));
                }
            },
            None => engine_binary::candidates(
                self.dirs.iter().map(PathBuf::as_path),
                self.home.as_deref(),
            ),
        };
        engine_binary::first_trusted(candidates)
    }

    /// Development installs may have only a CLI engine. Compare images only when the app
    /// supplies one, and honor PU_ENGINE_PATH as an explicit choice of executable.
    fn bundled(&self) -> Option<PathBuf> {
        if self.explicit.is_some() {
            return self.find().ok();
        }
        use pu_core::engine_binary;
        engine_binary::first_trusted(engine_binary::candidates(
            self.dirs.iter().map(PathBuf::as_path),
            None,
        ))
        .ok()
    }
}

/// What one health probe learned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Probe {
    Healthy {
        pid: u32,
        protocol_version: u32,
    },
    /// Alive, but turned the connection away at its connection limit.
    Busy,
    Unreachable,
}

/// How often a daemon that isn't this app's is replaced before it is kept, and the wait between.
const ENSURE_TRIES: u32 = 4;
const ENSURE_AGAIN: Duration = Duration::from_millis(250);

/// How one try at having this app's daemon run went.
struct Ensured {
    /// False when the daemon answering may be another version's.
    settled: bool,
    restarted: bool,
}

type Listener = Box<dyn Fn(&ConnectionState) + Send + Sync>;

/// Starts and tracks the local daemon for the app.
pub struct DaemonLifecycle {
    socket: PathBuf,
    client: DaemonClient,
    locator: BinaryLocator,
    /// The process the daemon watches (`--parent-pid`): the app.
    parent_pid: u32,
    /// Extra environment for the daemon (tests point `HOME` at a temp dir).
    spawn_env: Vec<(OsString, OsString)>,
    /// PID of the daemon this app launched, while it is the one answering.
    launched_pid: Mutex<Option<u32>>,
    operation: tokio::sync::Mutex<()>,
    state: Mutex<ConnectionState>,
    listener: Mutex<Option<Listener>>,
}

impl DaemonLifecycle {
    pub fn new(socket: &Path, locator: BinaryLocator) -> std::io::Result<Self> {
        Ok(Self {
            socket: socket.to_path_buf(),
            client: DaemonClient::local(socket)?,
            locator,
            parent_pid: std::process::id(),
            spawn_env: Vec::new(),
            launched_pid: Mutex::new(None),
            operation: tokio::sync::Mutex::new(()),
            state: Mutex::new(ConnectionState::Idle),
            listener: Mutex::new(None),
        })
    }

    /// Set environment variables for a daemon this lifecycle starts.
    pub fn with_spawn_env(mut self, env: Vec<(OsString, OsString)>) -> Self {
        self.spawn_env = env;
        self
    }

    /// Whether the daemon here is the app's: it comes with an engine, which a running daemon and
    /// the copy in `.pu\bin` are brought up to. Not so with `PU_ENGINE_PATH`, or a development
    /// build that has only the user's install.
    pub async fn supplies_engine(&self) -> bool {
        let locator = self.locator.clone();
        locator.explicit.is_none()
            && tokio::task::spawn_blocking(move || locator.bundled().is_some())
                .await
                .unwrap_or(false)
    }

    /// Called with every state change (the app emits `daemon-state`).
    pub fn on_change(&self, listener: impl Fn(&ConnectionState) + Send + Sync + 'static) {
        *lock(&self.listener) = Some(Box::new(listener));
    }

    pub fn client(&self) -> &DaemonClient {
        &self.client
    }

    pub fn state(&self) -> ConnectionState {
        lock(&self.state).clone()
    }

    /// The PID of the daemon this app started, if that daemon is the one running.
    pub fn launched_pid(&self) -> Option<u32> {
        *lock(&self.launched_pid)
    }

    fn set_state(&self, state: ConnectionState) {
        let changed = {
            let mut current = lock(&self.state);
            let changed = *current != state;
            *current = state.clone();
            changed
        };
        if changed && let Some(listener) = lock(&self.listener).as_ref() {
            listener(&state);
        }
    }

    /// Record a request failure that says the daemon is gone. While a start is under way the
    /// daemon is expected to be unreachable, so that is not a failure: reporting it would
    /// show a "not running" banner nothing clears, and would drop ownership of the daemon
    /// being launched.
    pub fn note_failure(&self, error: &DaemonError) {
        if matches!(error, DaemonError::NotRunning(_))
            && !matches!(self.state(), ConnectionState::Starting)
        {
            *lock(&self.launched_pid) = None;
            self.set_state(ConnectionState::failed(error));
        }
    }

    /// Ensure a compatible daemon is running, starting one if needed.
    pub async fn ensure_daemon(&self) -> Result<(), DaemonError> {
        let _serial = self.operation.lock().await;
        if let ConnectionState::Connected { pid, .. } = self.state() {
            let probe = self.probe().await;
            if probe == Probe::Busy
                || matches!(probe, Probe::Healthy { pid: live, protocol_version: PROTOCOL_VERSION } if pid == Some(live))
            {
                return Ok(());
            }
        }
        self.check_and_record().await.map(|_| ())
    }

    async fn check_and_record(&self) -> Result<bool, DaemonError> {
        self.set_state(ConnectionState::Starting);
        let result = self.ensure_now().await;
        if let Err(error) = &result {
            self.set_state(ConnectionState::failed(error));
        }
        result
    }

    /// Recheck after a binary was replaced by the installer, even if already connected.
    pub async fn check_after_install(&self) -> Result<bool, DaemonError> {
        let _serial = self.operation.lock().await;
        self.check_and_record().await
    }

    /// Shut the running daemon down (`Shutdown`, then terminate after 3 s) before an update
    /// installs (WIN-10.3); agents are suspended and resume on the next start. No daemon is
    /// started while the returned guard is held.
    pub async fn stop_daemon(&self) -> tokio::sync::MutexGuard<'_, ()> {
        let serial = self.operation.lock().await;
        self.stop_existing().await;
        *lock(&self.launched_pid) = None;
        self.set_state(ConnectionState::Idle);
        serial
    }

    /// One health request (the `daemon_health` command).
    pub async fn health(&self) -> Result<Response, DaemonError> {
        self.client
            .request_with_timeout(&Request::Health, PROBE_TIMEOUT)
            .await
    }

    /// Have this app's daemon running; true when it replaced one that was. Another program can
    /// start an older daemon at the same moment (a service, a `pu` command, just after an
    /// update), and that one can win the daemon lock: it is looked at again, and replaced too.
    async fn ensure_now(&self) -> Result<bool, DaemonError> {
        let mut restarted = false;
        for _ in 1..ENSURE_TRIES {
            match self.ensure_once().await {
                Ok(ensured) => {
                    restarted |= ensured.restarted;
                    if ensured.settled {
                        return Ok(restarted);
                    }
                }
                Err(DaemonError::Incompatible { daemon, app }) if daemon < app => {}
                Err(error) => return Err(error),
            }
            tokio::time::sleep(ENSURE_AGAIN).await;
        }
        let ensured = self.ensure_once().await?;
        Ok(restarted || ensured.restarted)
    }

    /// The daemon this app launched is the one that answered.
    fn launched(&self, restarted: bool) -> Ensured {
        Ensured {
            settled: self.launched_pid().is_some(),
            restarted,
        }
    }

    async fn ensure_once(&self) -> Result<Ensured, DaemonError> {
        let probe = self.probe_with_retries().await;
        let locator = self.locator.clone();
        let healthy_pid = match probe {
            Probe::Healthy { pid, .. } => Some(pid),
            _ => None,
        };
        let (binary, verified, matching_image) = tokio::task::spawn_blocking(move || {
            let binary = locator.find();
            let verified =
                healthy_pid.and_then(|pid| process::Engine::open(pid).map(|engine| (pid, engine)));
            let matching_image = verified
                .as_ref()
                .zip(locator.bundled())
                .and_then(|((_, engine), expected)| engine.matches_image(&expected));
            (binary, verified, matching_image)
        })
        .await
        .map_err(|e| DaemonError::Io(format!("Checking the daemon executable failed: {e}")))?;
        match compatibility::decide(probe.clone(), binary.is_ok(), matching_image) {
            Decision::Attach => self.adopt(probe, false).map(|()| Ensured {
                settled: true,
                restarted: false,
            }),
            Decision::Launch => {
                let binary = binary.map_err(DaemonError::BinaryNotFound)?;
                self.stop_existing().await;
                self.launch(Ok(binary)).await.map(|()| self.launched(false))
            }
            Decision::Restart => {
                if let Some((pid, engine)) = verified
                    && Self::pid_from_file(&self.pid_path()) == Some(pid)
                    && self.stop_engine(pid, engine).await
                {
                    return self.launch(binary).await.map(|()| self.launched(true));
                }
                self.adopt(probe, false).map(|()| Ensured {
                    settled: false,
                    restarted: false,
                })
            }
        }
    }

    /// Take the answering daemon as the connected one, or fail if it is incompatible.
    fn adopt(&self, probe: Probe, launched_now: bool) -> Result<(), DaemonError> {
        let (pid, launched) = match probe {
            Probe::Healthy {
                protocol_version, ..
            } if protocol_version != PROTOCOL_VERSION => {
                return Err(DaemonError::Incompatible {
                    daemon: protocol_version,
                    app: PROTOCOL_VERSION,
                });
            }
            Probe::Healthy { pid, .. } => {
                let mut launched = lock(&self.launched_pid);
                if launched_now {
                    // Ours only if the daemon answering is the one we spawned: if another
                    // instance won the daemon lock, ours exited and we attached to theirs.
                    let ours = *launched == Some(pid);
                    if !ours {
                        *launched = None;
                    }
                }
                (Some(pid), *launched == Some(pid))
            }
            // BUSY: alive, so it cannot be a daemon we just started; attach without owning.
            Probe::Busy => {
                *lock(&self.launched_pid) = None;
                (None, false)
            }
            Probe::Unreachable => return Err(DaemonError::StartupTimeout),
        };
        self.set_state(ConnectionState::Connected { pid, launched });
        Ok(())
    }

    fn pid_path(&self) -> PathBuf {
        pu_transport::Endpoint::for_socket(&self.socket)
            .map(|e| e.pid_path())
            .unwrap_or_else(|_| {
                let mut p = self.socket.as_os_str().to_os_string();
                p.push(".pid");
                p.into()
            })
    }

    async fn probe(&self) -> Probe {
        match self.health().await {
            Ok(Response::HealthReport {
                pid,
                protocol_version,
                ..
            }) => Probe::Healthy {
                pid,
                protocol_version,
            },
            Err(DaemonError::Busy(_)) => Probe::Busy,
            _ => Probe::Unreachable,
        }
    }

    /// Retry a failed check so one slow answer from a busy daemon is not mistaken for a
    /// dead one (which would end its agents).
    async fn probe_with_retries(&self) -> Probe {
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let probe = self.probe().await;
            if probe != Probe::Unreachable {
                return probe;
            }
        }
        Probe::Unreachable
    }

    fn pid_from_file(pid_path: &Path) -> Option<u32> {
        std::fs::read_to_string(pid_path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .filter(|pid| *pid > 0)
    }

    async fn stop_existing(&self) {
        let pid_path = self.pid_path();
        let verified = Self::pid_from_file(&pid_path)
            .and_then(|pid| process::Engine::open(pid).map(|engine| (pid, engine)));
        if let Some((pid, engine)) = verified {
            self.stop_engine(pid, engine).await;
        } else {
            let _ = std::fs::remove_file(&pid_path);
        }
    }

    /// Use the same verified handle that identified the executable. This prevents PID reuse
    /// between the identity check and a later shutdown or termination.
    async fn stop_engine(&self, pid: u32, engine: process::Engine) -> bool {
        let pid_path = self.pid_path();
        // The pipe connection is pinned to one process. Check the PID file after connecting
        // so a replacement daemon cannot receive this daemon's shutdown request.
        let shutdown = async {
            let (mut reader, mut writer) = self.client.connect().await?;
            if Self::pid_from_file(&pid_path) != Some(pid) {
                return Ok(false);
            }
            let sent = write_request(&mut writer, &Request::Shutdown).await;
            match reader.next_response().await {
                Err(DaemonError::Busy(_)) => Ok(false),
                _ => sent.map(|()| true),
            }
        };
        // The first health probe may have succeeded just before the daemon hit its limit.
        if matches!(
            tokio::time::timeout(PROBE_TIMEOUT, shutdown).await,
            Ok(Ok(false))
        ) {
            return false;
        }
        *lock(&self.launched_pid) = None;
        tokio::task::spawn_blocking(move || {
            if !engine.wait_exit(Duration::from_secs(3)) {
                engine.terminate();
                return engine.wait_exit(Duration::from_secs(3));
            }
            true
        })
        .await
        .unwrap_or(false)
    }

    async fn launch(&self, binary: Result<PathBuf, String>) -> Result<(), DaemonError> {
        let binary = binary.map_err(DaemonError::BinaryNotFound)?;
        let pid = spawn_daemon(&binary, &self.socket, self.parent_pid, &self.spawn_env)
            .map_err(|e| DaemonError::Io(format!("Could not start {}: {e}", binary.display())))?;
        *lock(&self.launched_pid) = Some(pid);
        // Backoff 100, 200, 400, 800, 1600 ms (~3 s). If another pu-engine holds the daemon
        // lock, ours exits at once and this attaches to the running one.
        for attempt in 0..5 {
            tokio::time::sleep(Duration::from_millis(100 << attempt)).await;
            let probe = self.probe().await;
            if probe != Probe::Unreachable {
                return self.adopt(probe, true);
            }
        }
        *lock(&self.launched_pid) = None;
        Err(DaemonError::StartupTimeout)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Start `binary --managed --parent-pid <parent> --socket <socket>` detached, with no
/// window, stdin and stdout on NUL and stderr appended to `daemon.log`. Returns its PID.
fn spawn_daemon(
    binary: &Path,
    socket: &Path,
    parent_pid: u32,
    env: &[(OsString, OsString)],
) -> std::io::Result<u32> {
    use std::process::Stdio;
    let log_path = env
        .iter()
        .find(|(key, _)| key == "HOME" || key == "USERPROFILE")
        .map(|(_, home)| PathBuf::from(home).join(".pu").join("daemon.log"))
        .or_else(|| pu_core::paths::daemon_log_path().ok());
    let stderr = log_path
        .and_then(|path| {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        })
        .map_or_else(Stdio::null, Stdio::from);
    let socket = std::path::absolute(socket)?;
    let mut command = pu_core::process::command(binary);
    command
        .arg("--managed")
        .arg("--parent-pid")
        .arg(parent_pid.to_string())
        .arg("--socket")
        .arg(&socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .envs(env.iter().map(|(k, v)| (k, v)));
    // Never pin the app's working directory: Windows cannot delete a directory that is some
    // process's working directory.
    if let Some(home) = pu_core::paths::home_dir().ok().filter(|h| h.is_dir()) {
        command.current_dir(home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::DETACHED_PROCESS;
        // The daemon survives the app and has no console of its own.
        command.creation_flags(DETACHED_PROCESS | pu_core::process::HELPER_CREATION_FLAGS);
    }
    // Dropping the handle neither waits for nor kills the daemon.
    Ok(command.spawn()?.id())
}

/// The running `pu-engine.exe` named by a PID file.
#[cfg(windows)]
pub(crate) mod process {
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetMappedFileNameW};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ,
        QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    };

    struct Process(HANDLE);

    impl Process {
        fn open(pid: u32, access: u32) -> Option<Self> {
            // SAFETY: OpenProcess has no preconditions; null means failure.
            let handle = unsafe { OpenProcess(access, 0, pid) };
            (!handle.is_null()).then_some(Self(handle))
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: a handle we own, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    // SAFETY: a process handle may be used and closed from any thread.
    unsafe impl Send for Process {}

    /// A live `pu-engine.exe`, held open by one handle that can query, wait on and terminate
    /// it: a PID file outlives a killed daemon and the PID may since belong to an unrelated
    /// process, so the image is checked on the same handle that is later waited on and
    /// killed (the PID cannot be reused while it is open).
    pub struct Engine(Process, u32);

    impl Engine {
        pub fn open(pid: u32) -> Option<Self> {
            let process = Process::open(
                pid,
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
            )?;
            is_engine_image(&process).then_some(Self(process, pid))
        }

        pub fn matches_image(&self, expected: &Path) -> Option<bool> {
            let process = Process::open(self.1, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
            let image = mapped_image_path(&process)?;
            let matches = super::compatibility::same_engine(expected, &image)?;
            (mapped_image_path(&process)? == image).then_some(matches)
        }

        /// Wait up to `timeout` for it to exit; true once it has.
        pub fn wait_exit(&self, timeout: Duration) -> bool {
            wait_handle(&self.0, timeout)
        }

        pub fn terminate(&self) {
            // SAFETY: a live process handle opened with PROCESS_TERMINATE.
            unsafe { TerminateProcess(self.0.0, 1) };
        }
    }

    fn mapped_image_path(process: &Process) -> Option<PathBuf> {
        use std::ffi::OsString;

        let mut module: HMODULE = std::ptr::null_mut();
        let mut required = 0;
        // SAFETY: PSAPI writes at most one module handle into this buffer. The first
        // module is the main executable. The module handle belongs to the target process.
        let ok = unsafe {
            K32EnumProcessModules(
                process.0,
                &mut module,
                std::mem::size_of::<HMODULE>() as u32,
                &mut required,
            )
        };
        if ok == 0 || module.is_null() {
            return None;
        }
        let prefix = r"\\?\GLOBALROOT";
        let mut path: Vec<u16> = prefix.encode_utf16().collect();
        let offset = path.len();
        path.resize(32768, 0);
        // SAFETY: module is a base address in process and the remaining path buffer is writable.
        let len = unsafe {
            K32GetMappedFileNameW(
                process.0,
                module.cast(),
                path[offset..].as_mut_ptr(),
                (path.len() - offset) as u32,
            )
        } as usize;
        if len == 0 || len == path.len() - offset {
            return None;
        }
        path.truncate(offset + len);
        Some(PathBuf::from(OsString::from_wide(&path)))
    }

    fn is_engine_image(process: &Process) -> bool {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: buf and len describe a writable buffer of len u16s.
        let ok = unsafe {
            QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        if ok == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let name = path.rsplit('\\').next().unwrap_or("").to_ascii_lowercase();
        name == pu_core::engine_binary::ENGINE_EXE
            || name.split_once(".old-").is_some_and(|(base, index)| {
                base == pu_core::engine_binary::ENGINE_EXE && index.parse::<u32>().is_ok()
            })
    }

    fn wait_handle(process: &Process, timeout: Duration) -> bool {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: a live process handle we own, opened with SYNCHRONIZE.
        unsafe { WaitForSingleObject(process.0, ms) == WAIT_OBJECT_0 }
    }

    /// Wait up to `timeout` for `pid` to exit; true once it has (or cannot be opened).
    #[cfg(test)]
    pub fn wait_exit(pid: u32, timeout: Duration) -> bool {
        Process::open(pid, PROCESS_SYNCHRONIZE).is_none_or(|p| wait_handle(&p, timeout))
    }
}

#[cfg(not(windows))]
pub(crate) mod process {
    use std::time::Duration;
    pub struct Engine;
    impl Engine {
        pub fn open(_pid: u32) -> Option<Self> {
            None
        }
        pub fn matches_image(&self, _expected: &std::path::Path) -> Option<bool> {
            None
        }
        pub fn wait_exit(&self, _timeout: Duration) -> bool {
            true
        }
        pub fn terminate(&self) {}
    }
}

/// Shared handle for Tauri state.
pub type SharedLifecycle = Arc<DaemonLifecycle>;

#[cfg(test)]
mod tests {
    use super::super::client::tests::{Reply, fake_daemon, health_line};
    use super::*;

    fn lifecycle(socket: &Path) -> DaemonLifecycle {
        // No candidates: nothing may be started, so only reuse is exercised.
        DaemonLifecycle::new(socket, BinaryLocator::default()).unwrap()
    }

    #[tokio::test]
    async fn given_compatible_daemon_should_reuse_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let server = fake_daemon(&socket, Reply::Line(health_line(9, PROTOCOL_VERSION)));
        let lifecycle = lifecycle(&socket);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        lifecycle.on_change(move |state| sink.lock().unwrap().push(state.clone()));
        lifecycle.ensure_daemon().await.unwrap();
        let connected = ConnectionState::Connected {
            pid: Some(9),
            launched: false,
        };
        assert_eq!(lifecycle.state(), connected);
        assert_eq!(
            *seen.lock().unwrap(),
            [ConnectionState::Starting, connected]
        );
        server.abort();
    }

    #[test]
    fn given_start_under_way_should_not_report_unreachable_daemon_as_failed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let lifecycle = lifecycle(&tmp.path().join("d.sock"));
        let gone = DaemonError::NotRunning("Daemon is not running (test)".into());
        lifecycle.set_state(ConnectionState::Starting);
        *lock(&lifecycle.launched_pid) = Some(7);
        lifecycle.note_failure(&gone);
        assert_eq!(lifecycle.state(), ConnectionState::Starting);
        assert_eq!(lifecycle.launched_pid(), Some(7));

        lifecycle.set_state(ConnectionState::Connected {
            pid: Some(7),
            launched: true,
        });
        lifecycle.note_failure(&gone);
        assert_eq!(lifecycle.state(), ConnectionState::failed(&gone));
        assert_eq!(lifecycle.launched_pid(), None);
    }

    #[tokio::test]
    async fn given_daemon_of_other_protocol_should_report_incompatible() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let server = fake_daemon(&socket, Reply::Line(health_line(9, PROTOCOL_VERSION + 1)));
        let lifecycle = lifecycle(&socket);
        let result = lifecycle.ensure_daemon().await;
        assert!(
            matches!(result, Err(DaemonError::Incompatible { daemon, app }) if daemon == PROTOCOL_VERSION + 1 && app == PROTOCOL_VERSION),
            "{result:?}"
        );
        match lifecycle.state() {
            ConnectionState::Incompatible { message, .. } => assert_eq!(
                message,
                format!(
                    "Incompatible daemon (protocol {}); this app speaks protocol {PROTOCOL_VERSION}. Update PurePoint and restart the daemon after saving active agent work.",
                    PROTOCOL_VERSION + 1
                )
            ),
            other => panic!("expected Incompatible, got {other:?}"),
        }
        server.abort();
    }

    #[tokio::test]
    async fn given_busy_daemon_should_attach_without_owning_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("d.sock");
        let busy = r#"{"type":"error","code":"BUSY","message":"full"}"#;
        let server = fake_daemon(&socket, Reply::Line(busy.into()));
        let lifecycle = lifecycle(&socket);
        lifecycle.ensure_daemon().await.unwrap();
        assert_eq!(
            lifecycle.state(),
            ConnectionState::Connected {
                pid: None,
                launched: false
            }
        );
        server.abort();
    }

    #[tokio::test]
    async fn given_no_daemon_and_no_binary_should_fail_with_banner_text() {
        let tmp = tempfile::TempDir::new().unwrap();
        let lifecycle = lifecycle(&tmp.path().join("d.sock"));
        let result = lifecycle.ensure_daemon().await;
        assert!(
            matches!(result, Err(DaemonError::BinaryNotFound(_))),
            "{result:?}"
        );
        let value = serde_json::to_value(lifecycle.state()).unwrap();
        assert_eq!(value["state"], "failed");
        assert_eq!(value["kind"], "binary_not_found");
        assert_eq!(
            value["message"],
            "Could not find pu-engine.exe (no candidate locations). Reinstall PurePoint or set PU_ENGINE_PATH."
        );
    }

    #[cfg(windows)]
    #[test]
    fn given_a_running_engine_renamed_aside_compares_its_mapped_image() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let tmp = tempfile::TempDir::new().unwrap();
        let old = tmp.path().join(pu_core::engine_binary::ENGINE_EXE);
        let copy = tmp.path().join("copy.exe");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let cmd = system.join("System32").join("cmd.exe");
        std::fs::copy(&cmd, &old).unwrap();
        std::fs::copy(&cmd, &copy).unwrap();
        let running = Child(
            Command::new(&old)
                .args(["/D", "/K"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap(),
        );
        let engine = process::Engine::open(running.0.id()).expect("verified engine process");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while engine.matches_image(&old).is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(engine.matches_image(&old), Some(true));
        assert_eq!(engine.matches_image(&copy), Some(true));
        std::fs::rename(&old, tmp.path().join("pu-engine.exe.old-1")).unwrap();
        std::fs::write(&old, "new engine").unwrap();
        assert_eq!(engine.matches_image(&old), Some(false));
    }

    #[test]
    fn given_states_should_serialize_tagged_camel_case() {
        let value = serde_json::to_value(ConnectionState::Incompatible {
            daemon_version: 3,
            app_version: 14,
            message: "m".into(),
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({"state": "incompatible", "daemonVersion": 3, "appVersion": 14, "message": "m"})
        );
    }

    /// The real engine built from this repo (`cargo build -p pu-engine` at the root), or
    /// `PU_ENGINE_TEST_BIN`.
    #[cfg(windows)]
    fn built_engine() -> Option<PathBuf> {
        let path = std::env::var_os("PU_ENGINE_TEST_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../target/debug")
                    .join(pu_core::engine_binary::ENGINE_EXE)
            });
        path.is_file()
            .then(|| pu_core::canon::canonicalize(&path).unwrap_or(path))
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn given_built_engine_should_start_it_and_report_health() {
        let Some(engine) = built_engine() else {
            eprintln!(
                "skipped: build pu-engine first (`cargo build -p pu-engine` at the repo root)"
            );
            return;
        };
        let home = tempfile::TempDir::new().unwrap();
        let socket = home.path().join(".pu").join("daemon.sock");
        let locator = BinaryLocator {
            dirs: vec![engine.parent().unwrap().to_path_buf()],
            home: None,
            explicit: None,
        };
        let lifecycle = DaemonLifecycle::new(&socket, locator)
            .unwrap()
            .with_spawn_env(vec![
                ("HOME".into(), home.path().into()),
                ("USERPROFILE".into(), home.path().into()),
            ]);
        let started = lifecycle.ensure_daemon().await;
        let log =
            std::fs::read_to_string(home.path().join(".pu").join("daemon.log")).unwrap_or_default();
        started.unwrap_or_else(|e| panic!("{e}; daemon.log:\n{log}"));

        let pid = lifecycle
            .launched_pid()
            .expect("this lifecycle launched the daemon");
        assert_eq!(
            lifecycle.state(),
            ConnectionState::Connected {
                pid: Some(pid),
                launched: true
            }
        );
        match lifecycle.health().await.unwrap() {
            Response::HealthReport {
                pid: reported,
                protocol_version,
                ..
            } => {
                assert_eq!(reported, pid);
                assert_eq!(protocol_version, PROTOCOL_VERSION);
            }
            other => panic!("expected HealthReport, got {other:?}"),
        }
        // A second ensure reuses the running daemon.
        lifecycle.ensure_daemon().await.unwrap();
        assert_eq!(lifecycle.launched_pid(), Some(pid));

        lifecycle
            .client()
            .request(&Request::Shutdown)
            .await
            .unwrap();
        assert!(
            tokio::task::spawn_blocking(move || process::wait_exit(pid, Duration::from_secs(10)))
                .await
                .unwrap(),
            "daemon did not exit after Shutdown"
        );
    }

    /// After an update, a service or a `pu` command may start the old daemon just as the new app
    /// starts its own.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn given_an_old_daemon_starting_at_the_same_moment_should_end_with_this_apps() {
        let Some(engine) = built_engine() else {
            eprintln!("skipped: build pu-engine first");
            return;
        };
        for head_start in [0, 50, 400] {
            let home = tempfile::TempDir::new().unwrap();
            let socket = home.path().join(".pu").join("daemon.sock");
            let old_dir = home.path().join("old");
            std::fs::create_dir_all(&old_dir).unwrap();
            // Bytes after the image change what it is, not how it runs.
            let old = old_dir.join(pu_core::engine_binary::ENGINE_EXE);
            let mut image = std::fs::read(&engine).unwrap();
            image.extend_from_slice(b"older");
            std::fs::write(&old, image).unwrap();
            let env: Vec<(OsString, OsString)> = vec![
                ("HOME".into(), home.path().into()),
                ("USERPROFILE".into(), home.path().into()),
            ];
            let locator = BinaryLocator {
                dirs: vec![engine.parent().unwrap().to_path_buf()],
                home: None,
                explicit: None,
            };
            let lifecycle = DaemonLifecycle::new(&socket, locator)
                .unwrap()
                .with_spawn_env(env.clone());
            spawn_daemon(&old, &socket, std::process::id(), &env).unwrap();
            tokio::time::sleep(Duration::from_millis(head_start)).await;
            lifecycle.ensure_daemon().await.unwrap();

            let Probe::Healthy { pid, .. } = lifecycle.probe().await else {
                panic!("no daemon answers");
            };
            let running = process::Engine::open(pid).unwrap();
            assert_eq!(running.matches_image(&engine), Some(true));
            drop(running);
            lifecycle
                .client()
                .request(&Request::Shutdown)
                .await
                .unwrap();
            tokio::task::spawn_blocking(move || process::wait_exit(pid, Duration::from_secs(10)))
                .await
                .unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn given_a_process_that_is_not_the_engine_should_not_open_it() {
        // This test binary is alive but is not pu-engine.exe: never verified, never killed.
        assert!(process::Engine::open(std::process::id()).is_none());
        assert!(process::Engine::open(0).is_none());
    }
}
