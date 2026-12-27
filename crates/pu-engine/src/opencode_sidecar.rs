//! The OpenCode server-API sidecar (OC-F): one PurePoint-owned
//! `opencode serve --stdio --port 0` per worktree, next to the `opencode acp`
//! process that runs the turns. Both are clients of OpenCode's one SQLite
//! store, so the sidecar reaches the ACP session by ID for what ACP cannot
//! (undo/redo, rename, stats, MCP sign-in, saved permissions). See
//! `docs/research/cli-parity-audits/opencode-server-captures.md`.
//!
//! Security: the server binds 127.0.0.1 on a random port and requires HTTP
//! Basic auth with a random per-sidecar password that lives only in this
//! process (OpenCode strips it from its own env before running tools).
//! Lifetime: the server exits when its stdin closes, so a daemon that dies,
//! even by SIGKILL, leaves no sidecar behind.
//!
//! An OpenCode agent in a terminal has a server like it to itself, which does
//! run its turns (`engine/opencode_server.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use pu_core::opencode_server::{self as api, ApiError, Request, ServerEvent, SseDecoder};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Mutex, mpsc, watch};

use crate::chat::{AgentChild, AgentStdin, AgentStream};
use crate::engine_state::{EngineState, ProcessIdentity};

/// How long a fresh sidecar may take to print its URL.
const READY_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a booting location may answer 503 before a call gives up. A
/// location's first request waits for its plugins (30–60 s under load).
const BOOT_PATIENCE: Duration = Duration::from_secs(120);
/// Default per-request timeout; slow operations pass their own.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Stats walk the project's whole history.
pub const STATS_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a closed stdin gets before the sidecar is killed.
const EXIT_GRACE: Duration = Duration::from_secs(5);
/// Pause before the event stream reconnects.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("could not start opencode serve: {0}")]
    Spawn(String),
    #[error("opencode serve did not become ready: {0}")]
    NotReady(String),
    #[error("opencode serve is not running")]
    Exited,
    #[error("opencode serve request failed: {0}")]
    Transport(String),
    #[error("{0}")]
    Api(ApiError),
}

impl SidecarError {
    /// The server's error tag, when it answered with one.
    pub fn tag(&self) -> Option<&str> {
        match self {
            SidecarError::Api(e) => e.tag.as_deref(),
            _ => None,
        }
    }
}

/// How to start a sidecar: the same program and env the ACP chat runs.
#[derive(Debug, Clone)]
pub struct SidecarLaunch {
    pub command: String,
    /// Args before `serve --stdio --port 0` (normally none; tests use them).
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    /// The chat's own decision: a sidecar of a chat launched for another
    /// computer disclaims responsibility as the chat does (C14).
    pub disclaim: bool,
}

/// Canonical form of a worktree path. OpenCode records file snapshots (and so
/// can undo file changes) only when the session's directory is canonical:
/// under a symlinked path (`/tmp` on macOS) a revert restores nothing.
pub fn canonical_dir(path: &Path) -> PathBuf {
    pu_core::canon::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The first OpenCode whose terminal interface shows a server's session. An
/// older one runs everything itself.
const SHOWS_SERVERS: u64 = 2;

/// Whether an agent about to start in a terminal is an OpenCode that would
/// show the server it is told to. A person who chose its server keeps theirs,
/// and a wrapper or a subcommand may not take one.
pub(crate) fn terminal_takes_server(
    agent_type: &str,
    command: &str,
    args: &[String],
    version: Option<&str>,
) -> bool {
    let chosen = |arg: &String| matches!(arg.split('=').next(), Some("--server" | "--standalone"));
    agent_type == "opencode"
        && Path::new(command).file_stem() == Some(std::ffi::OsStr::new(agent_type))
        && args.first().is_none_or(|arg| arg.starts_with('-'))
        && !args.iter().take_while(|arg| *arg != "--").any(chosen)
        && version
            .and_then(pu_core::conversation::version_parts)
            .is_none_or(|parts| parts.first().is_none_or(|major| *major >= SHOWS_SERVERS))
}

/// One running sidecar.
pub struct Sidecar {
    base: String,
    password: String,
    auth: String,
    directory: String,
    pid: Option<u32>,
    client: reqwest::Client,
    stream_client: reqwest::Client,
    stdin: StdMutex<Option<AgentStdin>>,
    child: Mutex<Option<AgentChild>>,
    /// Windows: the kill-on-close job the server runs in. Dropping it ends
    /// the server, so it lives as long as the sidecar.
    _containment: crate::chat::Containment,
    stopped: watch::Sender<bool>,
    /// Its record as a daemon-owned process (C14 Rev 2.2.5), dropped when it
    /// is shut down.
    owned: StdMutex<Option<(EngineState, String)>>,
}

impl std::fmt::Debug for Sidecar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the auth header.
        f.debug_struct("Sidecar")
            .field("base", &self.base)
            .field("directory", &self.directory)
            .field("pid", &self.pid)
            .finish()
    }
}

fn http_client(timeout: Option<Duration>) -> Result<reqwest::Client, SidecarError> {
    // reqwest is built without a crypto provider (`rustls-no-provider`): never
    // depend on another part of the daemon having installed one first.
    // Installing fails harmlessly when a provider is already in place.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2));
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }
    builder
        .build()
        .map_err(|e| SidecarError::Spawn(format!("http client: {e}")))
}

impl Sidecar {
    /// Start a sidecar in `directory` and wait for its readiness line.
    pub async fn start(
        directory: &Path,
        launch: &SidecarLaunch,
    ) -> Result<Arc<Self>, SidecarError> {
        let directory = canonical_dir(directory);
        let password = api::new_password();
        let mut args = launch.args.clone();
        args.extend(api::launch_args().iter().map(|a| (*a).to_owned()));
        let mut command = crate::chat::agent_command(
            &launch.command,
            &args,
            &launch.env,
            &directory,
            launch.disclaim,
        )
        .map_err(|e| SidecarError::Spawn(format!("{}: {e}", launch.command)))?;
        command
            .current_dir(&directory)
            .env_clear()
            .envs(launch.env.iter().cloned())
            .env(api::PASSWORD_ENV, &password)
            .kill_on_drop(true);
        for key in &launch.env_remove {
            command.env_remove(key);
        }
        let (mut child, containment) = crate::chat::spawn_contained(
            &mut command,
            [AgentStream::Piped, AgentStream::Piped, AgentStream::Null],
        )
        .map_err(|e| SidecarError::Spawn(format!("{}: {e}", launch.command)))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped");
        let mut lines = BufReader::new(stdout).lines();
        let url = tokio::time::timeout(READY_TIMEOUT, async {
            while let Some(line) = lines.next_line().await.ok().flatten() {
                if let Some(url) = api::parse_announcement(&line) {
                    return Ok(url);
                }
            }
            Err(SidecarError::NotReady(
                "exited before printing its URL".into(),
            ))
        })
        .await
        .map_err(|_| SidecarError::NotReady(format!("no URL within {READY_TIMEOUT:?}")))?;
        let url = match url {
            Ok(url) => url,
            Err(e) => {
                let _ = child.start_kill();
                return Err(e);
            }
        };
        // Keep draining stdout so the server never blocks on a full pipe.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        let (stopped, _) = watch::channel(false);
        Ok(Arc::new(Self {
            base: url,
            auth: api::basic_auth(&password),
            password,
            directory: directory.to_string_lossy().into_owned(),
            pid,
            client: http_client(Some(CALL_TIMEOUT))?,
            stream_client: http_client(None)?,
            stdin: StdMutex::new(stdin),
            child: Mutex::new(Some(child)),
            _containment: containment,
            stopped,
            owned: StdMutex::new(None),
        }))
    }

    /// The canonical worktree path, for `location[directory]`.
    pub fn directory(&self) -> &str {
        &self.directory
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The loopback URL (for health reporting; carries no secret).
    pub fn url(&self) -> &str {
        &self.base
    }

    /// For the agent's own interface, which shows this server.
    pub(crate) fn password(&self) -> &str {
        &self.password
    }

    /// Record it as the daemon's, once it leads its own session: the guardian
    /// kills it with the daemon (C14 Rev 2.2.5).
    pub(crate) async fn record_in(&self, state: &EngineState) {
        let Some(pid) = self.pid else {
            return;
        };
        let Some(identity) = ProcessIdentity::capture_leader(pid).await else {
            return;
        };
        match state
            .record_owned_process("opencode_sidecar", &identity)
            .await
        {
            Ok(key) => *self.owned.lock().unwrap() = Some((state.clone(), key)),
            Err(error) => tracing::warn!(%error, "could not record the sidecar's process"),
        }
    }

    /// One attempt.
    pub async fn call_once(
        &self,
        request: &Request,
        timeout: Duration,
    ) -> Result<Value, SidecarError> {
        if *self.stopped.borrow() {
            return Err(SidecarError::Exited);
        }
        let method =
            reqwest::Method::from_bytes(request.method.as_str().as_bytes()).expect("static method");
        let mut builder = self
            .client
            .request(method, format!("{}{}", self.base, request.path))
            .header(reqwest::header::AUTHORIZATION, &self.auth)
            .timeout(timeout);
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let response = builder
            .send()
            .await
            .map_err(|e| SidecarError::Transport(e.without_url().to_string()))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|e| SidecarError::Transport(e.without_url().to_string()))?;
        let body = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        if (200..300).contains(&status) {
            Ok(body)
        } else {
            Err(SidecarError::Api(ApiError::parse(status, &body)))
        }
    }

    /// A call that waits out a booting location (503) for up to
    /// [`BOOT_PATIENCE`].
    pub async fn call(&self, request: &Request, timeout: Duration) -> Result<Value, SidecarError> {
        let deadline = tokio::time::Instant::now() + BOOT_PATIENCE;
        let mut delay = Duration::from_millis(250);
        loop {
            match self.call_once(request, timeout).await {
                Err(SidecarError::Api(e))
                    if e.status == 503 && tokio::time::Instant::now() + delay < deadline =>
                {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(4));
                }
                other => return other,
            }
        }
    }

    /// Alive and answering `server.info`.
    pub async fn healthy(&self) -> bool {
        if !self.running().await {
            return false;
        }
        self.call_once(&Request::info(), Duration::from_secs(5))
            .await
            .is_ok()
    }

    async fn running(&self) -> bool {
        let mut child = self.child.lock().await;
        match child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Follow the event stream, reconnecting until the sidecar stops or the
    /// receiver is dropped. Each (re)connection starts with
    /// [`ServerEvent::Connected`]: events are volatile, so the consumer
    /// re-reads state on it.
    pub fn subscribe(self: &Arc<Self>) -> mpsc::Receiver<ServerEvent> {
        let (tx, rx) = mpsc::channel(256);
        let sidecar = Arc::clone(self);
        tokio::spawn(async move {
            let mut stopped = sidecar.stopped.subscribe();
            loop {
                if *stopped.borrow() || tx.is_closed() {
                    return;
                }
                tokio::select! {
                    _ = sidecar.stream_once(&tx) => {}
                    _ = stopped.changed() => return,
                }
                tokio::select! {
                    _ = tokio::time::sleep(RECONNECT_DELAY) => {}
                    _ = stopped.changed() => return,
                }
            }
        });
        rx
    }

    async fn stream_once(&self, tx: &mpsc::Sender<ServerEvent>) {
        let request = Request::events();
        let Ok(mut response) = self
            .stream_client
            .get(format!("{}{}", self.base, request.path))
            .header(reqwest::header::AUTHORIZATION, &self.auth)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .send()
            .await
        else {
            return;
        };
        if !response.status().is_success() {
            return;
        }
        let mut decoder = SseDecoder::default();
        while let Ok(Some(chunk)) = response.chunk().await {
            for event in decoder.push(&chunk) {
                if tx.send(event).await.is_err() {
                    return;
                }
            }
        }
    }

    /// Close stdin (the server exits on its own), then kill after a grace.
    /// The process record is dropped only once the server is reaped or
    /// killed, so a daemon that dies part-way still has it for the next one
    /// to sweep (P0 gate C4).
    pub async fn shutdown(&self) {
        self.stopped.send_replace(true);
        let owned = self.owned.lock().unwrap().take();
        drop(self.stdin.lock().unwrap().take());
        let child = self.child.lock().await.take();
        if let Some(mut child) = child {
            let exited = tokio::time::timeout(EXIT_GRACE, child.wait()).await.is_ok();
            // The server leads its own process group (MCP servers, language
            // servers): end the group, not just the server.
            match self.pid {
                Some(pid) if exited => crate::chat::kill_group(pid),
                Some(pid) => {
                    crate::chat::terminate(&mut child, pid).await;
                    let _ = tokio::time::timeout(EXIT_GRACE, child.wait()).await;
                }
                None if !exited => {
                    let _ = child.kill().await;
                }
                None => {}
            }
        }
        if let Some((state, key)) = owned
            && let Err(error) = state.forget_owned_process(&key).await
        {
            tracing::warn!(%error, "could not forget the sidecar's process record");
        }
    }
}

/// Health of one worktree's sidecar, for `pu doctor`-style reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarHealth {
    pub directory: String,
    /// Whether it disclaims macOS responsibility (it serves a peer's chats).
    pub disclaim: bool,
    pub users: usize,
    pub running: bool,
    pub pid: Option<u32>,
    pub url: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Default)]
struct Slot {
    users: usize,
    sidecar: Arc<Mutex<Option<Arc<Sidecar>>>>,
    last_error: Arc<StdMutex<Option<String>>>,
}

/// Which sidecar: a worktree's, and whether it disclaims macOS
/// responsibility. A peer's chats and a local one's never share a sidecar,
/// so each runs attributed as its chat is (C14).
type SlotKey = (PathBuf, bool);

/// The daemon's sidecars, one per worktree and responsibility, shared by
/// that worktree's OpenCode chats. Started lazily, restarted when found
/// dead, stopped when the last chat lets go.
#[derive(Default)]
pub struct Sidecars {
    slots: StdMutex<HashMap<SlotKey, Slot>>,
    /// Where each sidecar is recorded as a daemon-owned process, so the
    /// guardian kills it with the daemon (C14 Rev 2.2.5). Not a run: it
    /// takes no capacity.
    owner: std::sync::OnceLock<EngineState>,
}

impl Sidecars {
    /// Record every sidecar started from now on in `state`.
    pub fn record_in(&self, state: EngineState) {
        let _ = self.owner.set(state);
    }

    /// Note one more chat using the worktree's sidecar.
    pub fn retain(&self, directory: &Path, disclaim: bool) {
        let key = (canonical_dir(directory), disclaim);
        self.slots.lock().unwrap().entry(key).or_default().users += 1;
    }

    /// One chat let go; the last one stops the sidecar.
    pub async fn release(&self, directory: &Path, disclaim: bool) {
        let key = (canonical_dir(directory), disclaim);
        let finished = {
            let mut slots = self.slots.lock().unwrap();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            slot.users = slot.users.saturating_sub(1);
            if slot.users > 0 {
                return;
            }
            slots.remove(&key).map(|slot| slot.sidecar)
        };
        if let Some(cell) = finished
            && let Some(sidecar) = cell.lock().await.take()
        {
            sidecar.shutdown().await;
        }
    }

    /// The worktree's running sidecar, starting (or restarting) it if needed.
    pub async fn get(
        &self,
        directory: &Path,
        launch: &SidecarLaunch,
    ) -> Result<Arc<Sidecar>, SidecarError> {
        let key = (canonical_dir(directory), launch.disclaim);
        let (cell, last_error) = {
            let mut slots = self.slots.lock().unwrap();
            let slot = slots.entry(key.clone()).or_default();
            (Arc::clone(&slot.sidecar), Arc::clone(&slot.last_error))
        };
        let mut current = cell.lock().await;
        if let Some(sidecar) = current.as_ref() {
            if sidecar.running().await {
                return Ok(Arc::clone(sidecar));
            }
            sidecar.shutdown().await;
            *current = None;
        }
        match Sidecar::start(&key.0, launch).await {
            Ok(sidecar) => {
                if let Some(state) = self.owner.get() {
                    sidecar.record_in(state).await;
                }
                *last_error.lock().unwrap() = None;
                *current = Some(Arc::clone(&sidecar));
                Ok(sidecar)
            }
            Err(e) => {
                *last_error.lock().unwrap() = Some(e.to_string());
                Err(e)
            }
        }
    }

    /// Health of every known sidecar.
    pub async fn health(&self) -> Vec<SidecarHealth> {
        let slots: Vec<_> = self
            .slots
            .lock()
            .unwrap()
            .iter()
            .map(|((dir, disclaim), slot)| {
                (
                    dir.clone(),
                    *disclaim,
                    slot.users,
                    Arc::clone(&slot.sidecar),
                    slot.last_error.lock().unwrap().clone(),
                )
            })
            .collect();
        let mut out = Vec::new();
        for (dir, disclaim, users, cell, last_error) in slots {
            let sidecar = cell.lock().await.clone();
            let running = match &sidecar {
                Some(s) => s.healthy().await,
                None => false,
            };
            out.push(SidecarHealth {
                directory: dir.to_string_lossy().into_owned(),
                disclaim,
                users,
                running,
                pid: sidecar.as_ref().and_then(|s| s.pid()),
                url: sidecar.as_ref().map(|s| s.url().to_owned()),
                last_error,
            });
        }
        out.sort_by(|a, b| (&a.directory, a.disclaim).cmp(&(&b.directory, b.disclaim)));
        out
    }

    /// Stop every sidecar (daemon shutdown).
    pub async fn shutdown_all(&self) {
        let cells: Vec<_> = self
            .slots
            .lock()
            .unwrap()
            .drain()
            .map(|(_, slot)| slot.sidecar)
            .collect();
        for cell in cells {
            if let Some(sidecar) = cell.lock().await.take() {
                sidecar.shutdown().await;
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "opencode_sidecar_tests.rs"]
pub(crate) mod tests;
