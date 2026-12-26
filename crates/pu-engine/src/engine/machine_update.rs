//! Updating this machine and saying what happened (MESH-ADMIN, C51).
//!
//! - One [`UpdateState`], kept beside the daemon's other state so it
//!   survives the restart an update ends with. A request while one runs
//!   answers that one. `done` is written only by a daemon running the new
//!   version: at its start ([`Engine::init_updates`]), or at once when it
//!   was already the latest. While the desktop app installs, the old daemon
//!   may come back for a moment (a service or a `pu` command starts it): it
//!   goes on with the record instead of failing it.
//! - Who installs it is who installed the daemon: the desktop app that
//!   registered itself on a local connection, as long as it is still there;
//!   else the release installer. The app's path is only ever run after
//!   [`AppHost::check`], and no peer can name one.
//! - Every update ends. A download that stops moving, an install over its
//!   limit and an app that never answers each fail it, with a reason to show
//!   as it is.
//! - Whoever asked may be removed from the mesh meanwhile: that is checked
//!   before the app is asked, on each of its reports, and before the
//!   restart.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use pu_core::VERSION;
use pu_core::mesh::policy::OP_DAEMON_UPDATE;
use pu_core::protocol::{Request, Response, UpdatePhase, UpdateState};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::Engine;
use crate::desktop_app::{AppHost, System};
use crate::engine_state::codes::{REVOKED, UPDATE_OVER, UPDATE_UNSUPPORTED};
use crate::principal::Principal;

/// The most a reason shown to a person holds.
const MAX_MESSAGE: usize = 400;
/// Tells the installer which version runs here: with no version named, it
/// stops when the latest is the same.
const RUNNING_VERSION: &str = "PU_RUNNING_VERSION";

/// How long each part of an update may take.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// A download that shows no movement. The installer gives up by itself
    /// after three tries of 30 s, with a better reason.
    pub quiet: Duration,
    /// From the start of the install to the new daemon.
    pub install: Duration,
    /// For the desktop app to say it has started.
    pub pickup: Duration,
    /// How often a running installer is looked at.
    pub poll: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            quiet: Duration::from_secs(150),
            install: Duration::from_secs(600),
            pickup: Duration::from_secs(60),
            poll: Duration::from_secs(2),
        }
    }
}

type Installer = dyn Fn(Option<&str>) -> Result<Command, String> + Send + Sync;

/// What an update runs. Tests put their own here.
pub(super) struct Tools {
    pub app: Arc<dyn AppHost>,
    pub installer: Box<Installer>,
    pub limits: Limits,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            app: Arc::new(System),
            installer: Box::new(super::mesh_admin::update_command),
            limits: Limits::default(),
        }
    }
}

/// A desktop app as it registered itself, kept on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RegisteredApp {
    path: PathBuf,
    version: String,
    can_update: bool,
}

#[derive(Default)]
struct Apps {
    registered: Option<RegisteredApp>,
    /// The open `RegisterApp` connection, by its number.
    connected: Option<(u64, mpsc::UnboundedSender<String>)>,
}

/// The update that is running now.
struct Run {
    /// Who asked, for the audit.
    by: String,
    /// Whether they were removed from the mesh since.
    revoked: Box<dyn Fn() -> bool + Send + Sync>,
    by_app: bool,
    /// The app reported something.
    heard: bool,
    /// The record on disk is as the one here.
    saved: bool,
    /// When it fails unless it moves.
    deadline: Instant,
}

/// `state` is running exactly while `run` is set.
#[derive(Default)]
struct Current {
    state: Option<UpdateState>,
    run: Option<Run>,
}

/// The record on disk.
#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    state: UpdateState,
    /// Set while it runs.
    run: Option<SavedRun>,
}

/// What a daemon that starts during a [`Run`] needs to go on with it.
#[derive(Debug, Serialize, Deserialize)]
struct SavedRun {
    by: String,
    by_app: bool,
    /// [`Run::deadline`] in Unix seconds, as of the last change of phase.
    deadline: i64,
}

#[derive(Default)]
pub(crate) struct Updates {
    /// Where both files are; unset for an engine with no state home.
    dir: OnceLock<PathBuf>,
    current: Mutex<Current>,
    apps: Mutex<Apps>,
    /// The apps this daemon opened as its children, while they run. An app
    /// can still be open when the next one is.
    opened: Mutex<Vec<crate::callers::Registered>>,
    connections: AtomicU64,
    pub(super) tools: Tools,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn error(code: &str, message: impl Into<String>) -> Response {
    Response::error(code, message)
}

/// Whether `a` and `b` name one release: a tag's `v` doesn't count.
fn same_version(a: &str, b: &str) -> bool {
    let bare = |v: &str| v.strip_prefix('v').unwrap_or(v).to_string();
    bare(a) == bare(b)
}

/// Whether `version` can be a release's.
pub(super) fn is_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// `text` as one sentence for a person: its control characters and the
/// installer's own name gone, and not too long.
fn sentence(text: &str) -> String {
    let mut clean = String::new();
    let mut chars = text.trim().chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // A colour code: up to its final letter.
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else if c.is_control() {
            clean.push(' ');
        } else {
            clean.push(c);
        }
    }
    let mut clean = clean.trim();
    for name in ["install.sh:", "install.ps1:"] {
        clean = clean.strip_prefix(name).unwrap_or(clean).trim_start();
    }
    let mut out: String = clean.chars().take(MAX_MESSAGE).collect();
    if out.len() < clean.len() {
        out.push('…');
    }
    if let Some(first) = out.chars().next() {
        out.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    if !out.is_empty() && !out.ends_with(['.', '!', '?', '…']) {
        out.push('.');
    }
    out
}

/// `state` as another machine sent it, safe to show; `None` when its ID or a
/// version is not one.
pub(super) fn tidy(mut state: UpdateState) -> Option<UpdateState> {
    let plain = is_version(&state.id)
        && is_version(&state.from_version)
        && state.to_version.as_deref().is_none_or(is_version);
    state.message = state.message.map(|message| sentence(&message));
    plain.then_some(state)
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    serde_json::to_vec_pretty(value)
        .map_err(std::io::Error::from)
        .and_then(|json| pu_core::private_fs::write_private_file(path, &json))
        .inspect_err(|error| {
            tracing::warn!(file = %path.display(), %error, "could not save the update's state");
        })
}

/// Why an update did not start or go on.
#[derive(Debug)]
enum Stopped {
    /// Another one runs, or this one is over.
    Over,
    /// Its record can't be saved, so nobody could learn how it went.
    NotSaved(std::io::Error),
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "could not read the update's state");
            return None;
        }
    };
    serde_json::from_slice(&bytes)
        .inspect_err(|error| {
            tracing::warn!(file = %path.display(), %error, "the update's state does not read");
        })
        .ok()
}

impl Updates {
    fn state_path(&self) -> Option<PathBuf> {
        Some(self.dir.get()?.join("update.json"))
    }

    fn app_path(&self) -> Option<PathBuf> {
        Some(self.dir.get()?.join("desktop-app.json"))
    }

    fn save(&self, state: &UpdateState, run: Option<&Run>) -> std::io::Result<()> {
        let Some(path) = self.state_path() else {
            return Ok(());
        };
        let run = run.map(|run| {
            let left = run.deadline.saturating_duration_since(Instant::now());
            SavedRun {
                by: run.by.clone(),
                by_app: run.by_app,
                deadline: crate::mesh::unix_now().saturating_add_unsigned(left.as_secs()),
            }
        });
        let state = state.clone();
        write_json(&path, &Saved { state, run })
    }

    fn state(&self) -> Option<UpdateState> {
        lock(&self.current).state.clone()
    }

    /// The update running now, if one is.
    fn running(&self) -> Option<UpdateState> {
        let current = lock(&self.current);
        current.run.as_ref().and(current.state.clone())
    }

    /// Start a record, unless one runs or it can't be saved.
    fn begin(&self, run: Run, to_version: Option<String>) -> Result<UpdateState, Stopped> {
        let mut current = lock(&self.current);
        if current.run.is_some() {
            return Err(Stopped::Over);
        }
        let now = crate::mesh::unix_now();
        let state = UpdateState {
            id: pu_core::id::update_id(),
            phase: UpdatePhase::Downloading,
            from_version: VERSION.to_string(),
            to_version,
            message: None,
            started_at: now,
            updated_at: now,
        };
        self.save(&state, Some(&run)).map_err(Stopped::NotSaved)?;
        current.state = Some(state.clone());
        current.run = Some(run);
        Ok(state)
    }

    /// The running update `id` moved: to `phase` (never back to an earlier
    /// one), or further within it. The record here moves even when it can't
    /// be saved; what needs it on disk must not go on then.
    fn advance(
        &self,
        id: &str,
        phase: UpdatePhase,
        to_version: Option<String>,
    ) -> Result<(), Stopped> {
        let rank = |phase| match phase {
            UpdatePhase::Downloading => 0,
            UpdatePhase::Installing => 1,
            UpdatePhase::Restarting => 2,
            UpdatePhase::Done | UpdatePhase::Failed => 3,
        };
        let limits = self.tools.limits;
        let mut current = lock(&self.current);
        let Current {
            state: Some(state),
            run: Some(run),
        } = &mut *current
        else {
            return Err(Stopped::Over);
        };
        if state.id != id {
            return Err(Stopped::Over);
        }
        if rank(phase) < rank(state.phase) {
            return Ok(());
        }
        if phase == UpdatePhase::Downloading {
            run.deadline = Instant::now() + limits.quiet;
        } else if state.phase == UpdatePhase::Downloading {
            // Once: the rest shares one limit, however often it reports.
            run.deadline = Instant::now() + limits.install;
        }
        if phase != state.phase || (to_version.is_some() && to_version != state.to_version) {
            run.saved = false;
        }
        state.phase = phase;
        state.to_version = to_version.or(state.to_version.take());
        state.updated_at = crate::mesh::unix_now();
        if !run.saved {
            self.save(state, Some(run)).map_err(Stopped::NotSaved)?;
            run.saved = true;
        }
        Ok(())
    }

    /// End the running update `id`. `None` when it isn't running.
    fn end(&self, id: &str, result: Result<(), String>) -> Option<(UpdateState, String)> {
        let mut current = lock(&self.current);
        if current.state.as_ref().is_none_or(|state| state.id != id) {
            return None;
        }
        let run = current.run.take()?;
        let state = current.state.as_mut()?;
        match result {
            Ok(()) => {
                state.phase = UpdatePhase::Done;
                state.to_version = Some(VERSION.to_string());
            }
            Err(message) => {
                state.phase = UpdatePhase::Failed;
                state.message = Some(message);
            }
        }
        state.updated_at = crate::mesh::unix_now();
        // Logged when it fails: it is over either way.
        let _ = self.save(state, None);
        Some((state.clone(), run.by))
    }

    /// When the running update `id` fails unless it moves.
    fn deadline(&self, id: &str) -> Option<(Instant, UpdatePhase)> {
        let current = lock(&self.current);
        let state = current.state.as_ref().filter(|state| state.id == id)?;
        Some((current.run.as_ref()?.deadline, state.phase))
    }

    /// Whether whoever asked for the running update `id` was removed.
    fn revoked(&self, id: &str) -> bool {
        let current = lock(&self.current);
        current.state.as_ref().is_some_and(|state| state.id == id)
            && current.run.as_ref().is_some_and(|run| (run.revoked)())
    }
}

/// Whether a daemon on `version` is what `state` was to install.
fn arrived(state: &UpdateState, version: &str) -> bool {
    match &state.to_version {
        Some(to) => same_version(to, version),
        None => !same_version(&state.from_version, version),
    }
}

impl Saved {
    /// How long the update may still take, when this daemon on `version` is
    /// the old one, back while the desktop app installs or relaunches.
    fn goes_on(&self, version: &str) -> Option<Duration> {
        let run = self.run.as_ref().filter(|run| run.by_app)?;
        let left = run.deadline.saturating_sub(crate::mesh::unix_now());
        let installs = matches!(
            self.state.phase,
            UpdatePhase::Installing | UpdatePhase::Restarting
        );
        (installs
            && same_version(&self.state.from_version, version)
            && !arrived(&self.state, version))
        .then(|| Duration::from_secs(left.try_into().unwrap_or(0)))
        .filter(|left| !left.is_zero())
    }
}

/// What a daemon starting now makes of a record that was running when the
/// last one stopped, unless it [goes on](Saved::goes_on).
fn settle(state: &mut UpdateState, version: &str) {
    if arrived(state, version) {
        state.phase = UpdatePhase::Done;
        state.to_version = Some(version.to_string());
    } else {
        state.message = Some(match (&state.to_version, state.phase) {
            (Some(to), UpdatePhase::Restarting) => {
                format!("PurePoint restarted on {version}, not on {to}.")
            }
            (None, UpdatePhase::Restarting) => {
                format!("PurePoint restarted, still on {version}.")
            }
            _ => "PurePoint stopped there before the update was finished.".into(),
        });
        state.phase = UpdatePhase::Failed;
    }
    state.updated_at = crate::mesh::unix_now();
}

/// The `RegisterApp` connection of the desktop app; dropping it is the app
/// going away.
pub(crate) struct AppConnection {
    engine: Arc<Engine>,
    number: u64,
    requests: mpsc::UnboundedReceiver<String>,
}

impl AppConnection {
    /// The next update the app is to install, by ID.
    pub(crate) async fn next(&mut self) -> Option<String> {
        self.requests.recv().await
    }
}

impl Drop for AppConnection {
    fn drop(&mut self) {
        let mut apps = lock(&self.engine.updates.apps);
        if matches!(&apps.connected, Some((number, _)) if *number == self.number) {
            apps.connected = None;
        }
    }
}

impl Engine {
    /// Keep updates in the state folder of the daemon on `socket`, and say how
    /// the one that restarted this daemon went. Before any request is
    /// admitted. A daemon on another socket never settles this one's.
    pub fn init_updates(&self, socket: &Path) {
        let dir = crate::engine_state::state_dir_for_socket(socket);
        if let Err(error) = pu_core::private_fs::create_private_dir(&dir) {
            tracing::warn!(dir = %dir.display(), %error, "no folder for the update's state");
        }
        self.keep_updates_in(&dir);
    }

    fn keep_updates_in(&self, dir: &Path) {
        if self.updates.dir.set(dir.to_path_buf()).is_err() {
            return;
        }
        lock(&self.updates.apps).registered = self
            .updates
            .app_path()
            .and_then(|path| read_json::<RegisteredApp>(&path));
        let Some(saved) = self
            .updates
            .state_path()
            .and_then(|path| read_json::<Saved>(&path))
        else {
            return;
        };
        let left = saved.goes_on(VERSION);
        let Saved { mut state, run } = saved;
        let run = run.zip(left).map(|(run, left)| Run {
            revoked: Box::new(self.revocation_fence_for(run.by.clone())),
            by: run.by,
            by_app: true,
            heard: true,
            saved: true,
            // A clock set back never makes it longer.
            deadline: Instant::now() + left.min(self.updates.tools.limits.install),
        });
        if run.is_some() {
            tracing::info!(id = %state.id, "the desktop app is still installing an update");
        } else if !state.phase.is_over() {
            settle(&mut state, VERSION);
            let _ = self.updates.save(&state, None);
            self.audit_update("-", &state);
        }
        *lock(&self.updates.current) = Current {
            state: Some(state),
            run,
        };
    }

    /// Hold an update that was already running when this daemon started to
    /// its limit.
    pub(super) fn watch_kept_update(self: &Arc<Self>) {
        if let Some(state) = self.updates.running() {
            tokio::spawn(watch(Arc::downgrade(self), state.id));
        }
    }

    fn audit_update(&self, by: &str, state: &UpdateState) {
        let outcome = match (&state.message, state.phase) {
            (Some(message), _) => message.as_str(),
            (None, UpdatePhase::Done) => "ok",
            (None, _) => "started",
        };
        tracing::info!(id = %state.id, phase = ?state.phase, outcome, "update");
        self.mesh_audit(format!(
            "admin op={OP_DAEMON_UPDATE} by={} id={} from={} to={} outcome={}",
            pu_core::audit::field(by),
            pu_core::audit::field(&state.id),
            pu_core::audit::field(&state.from_version),
            pu_core::audit::field(state.to_version.as_deref().unwrap_or("-")),
            pu_core::audit::field(outcome),
        ));
    }

    fn end_update(&self, id: &str, result: Result<(), String>) {
        if let Some((state, by)) = self.updates.end(id, result) {
            self.audit_update(&by, &state);
        }
    }

    pub(super) fn update_status(&self) -> Response {
        Response::UpdateStatus {
            member: self.mesh_me(),
            update: self.updates.state(),
        }
    }

    /// This machine's name in the mesh, for a sentence shown on another.
    fn shown_name(&self) -> String {
        self.mesh_policy()
            .zip(self.mesh_me())
            .and_then(|(policy, me)| Some(policy.member(&me)?.name.clone()))
            .unwrap_or_else(|| "that machine".into())
    }

    /// `DaemonUpdate`: start one, or answer the one that runs.
    pub(super) async fn start_update(
        &self,
        principal: &Principal,
        version: Option<String>,
    ) -> Response {
        if self.updates.running().is_some() {
            return self.update_status();
        }
        if let Some(version) = version.as_deref().filter(|version| !is_version(version)) {
            return error(
                UPDATE_UNSUPPORTED,
                format!("{version:?} is not a release version."),
            );
        }
        let app = match self.app_that_updates().await {
            Ok(app) => app,
            Err(message) => return error(UPDATE_UNSUPPORTED, message),
        };
        if app.is_some() && version.is_some() {
            return error(
                UPDATE_UNSUPPORTED,
                "The PurePoint app updates that machine, and it installs only the latest version.",
            );
        }
        let running_it = version.as_deref().is_some_and(|v| same_version(v, VERSION));
        let installer = if app.is_some() || running_it {
            None
        } else {
            match (self.updates.tools.installer)(version.as_deref()) {
                Ok(command) => Some(command),
                Err(message) => return error(UPDATE_UNSUPPORTED, message),
            }
        };
        let Some(engine) = self.mesh_self.get().cloned() else {
            return error("INTERNAL", "The daemon is still starting. Try again.");
        };
        let by = principal.key();
        let run = Run {
            by: by.clone(),
            revoked: Box::new(self.revocation_fence(principal)),
            by_app: app.is_some(),
            heard: false,
            saved: true,
            deadline: Instant::now() + self.updates.tools.limits.quiet,
        };
        let to_version = version.map(|v| v.strip_prefix('v').unwrap_or(&v).to_string());
        let state = match self.updates.begin(run, to_version) {
            Ok(state) => state,
            // Another request started one since: that one is answered.
            Err(Stopped::Over) => return self.update_status(),
            Err(Stopped::NotSaved(why)) => {
                return error(
                    "INTERNAL",
                    format!(
                        "The update wasn't started: PurePoint there can't save how it goes ({why})."
                    ),
                );
            }
        };
        self.audit_update(&by, &state);
        if running_it {
            self.end_update(&state.id, Ok(()));
            return self.update_status();
        }
        if let Some(app) = app {
            tokio::spawn(watch(engine.clone(), state.id.clone()));
            tokio::spawn(ask_app(engine, state.id, app));
        } else if let Some(command) = installer {
            tokio::spawn(run_installer(engine, state.id, command));
        }
        self.update_status()
    }

    /// The desktop app that updates this daemon, when one registered itself
    /// and is still there.
    async fn app_that_updates(&self) -> Result<Option<PathBuf>, String> {
        let Some(app) = lock(&self.updates.apps).registered.clone() else {
            return Ok(None);
        };
        if let Err(why) = self.check_app(&app.path).await {
            tracing::info!(%why, "the registered desktop app is gone");
            return Ok(None);
        }
        if !app.can_update {
            return Err(
                "The PurePoint app there is a copy that can't update itself. Install the released app on that machine."
                    .into(),
            );
        }
        Ok(Some(app.path))
    }

    async fn check_app(&self, path: &Path) -> Result<(), String> {
        let (host, path) = (self.updates.tools.app.clone(), path.to_path_buf());
        tokio::task::spawn_blocking(move || host.check(&path))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    }

    /// `RegisterApp`, from a local connection only (`Principal::authorize`
    /// refuses it to every peer): remember the app, and tell it on this
    /// connection when to update.
    pub(crate) async fn register_app(
        self: &Arc<Self>,
        path: String,
        version: String,
        can_update: bool,
    ) -> Result<AppConnection, Box<Response>> {
        let app = RegisteredApp {
            path: PathBuf::from(path),
            version,
            can_update,
        };
        if let Err(why) = self.check_app(&app.path).await {
            return Err(Box::new(error("INVALID_ARGUMENT", why)));
        }
        let (requests, receiver) = mpsc::unbounded_channel();
        let number = self.updates.connections.fetch_add(1, Ordering::Relaxed);
        {
            let mut apps = lock(&self.updates.apps);
            if apps.registered.as_ref() != Some(&app) {
                if let Some(path) = self.updates.app_path() {
                    // Logged when it fails: it registers again each time it
                    // connects.
                    let _ = write_json(&path, &app);
                }
                apps.registered = Some(app);
            }
            apps.connected = Some((number, requests.clone()));
        }
        // One it was opened for, or that was asked for as it started.
        let waiting = {
            let current = lock(&self.updates.current);
            let waits = |run: &Run| run.by_app && !run.heard && !(run.revoked)();
            match (&current.run, &current.state) {
                (Some(run), Some(state)) if waits(run) => Some(state.id.clone()),
                _ => None,
            }
        };
        if let Some(id) = waiting {
            let _ = requests.send(id);
        }
        Ok(AppConnection {
            engine: self.clone(),
            number,
            requests: receiver,
        })
    }

    /// `ReportAppUpdate`, from a local connection only.
    pub(super) fn report_app_update(&self, request: Request) -> Response {
        let Request::ReportAppUpdate {
            id,
            phase,
            to_version,
            message,
        } = request
        else {
            return error("INVALID_ARGUMENT", "not an app's update report");
        };
        {
            let mut current = lock(&self.updates.current);
            let running = current.state.as_ref().is_some_and(|state| state.id == id);
            match &mut current.run {
                Some(run) if running && run.by_app => run.heard = true,
                _ => return error(UPDATE_OVER, "That update is over."),
            }
        }
        if self.updates.revoked(&id) {
            let why = "Whoever asked for this update was removed from the mesh.";
            self.end_update(&id, Err(why.into()));
            return error(REVOKED, why);
        }
        if to_version.as_deref().is_some_and(|v| !is_version(v)) {
            return error("INVALID_ARGUMENT", "to_version is not a release version");
        }
        match phase {
            UpdatePhase::Done => {
                // What it says now, and what it said it was installing.
                let stored = self.updates.running().and_then(|state| state.to_version);
                let mut targets = [to_version, stored].into_iter().flatten();
                if targets.any(|v| !same_version(&v, VERSION)) {
                    return error(
                        "INVALID_ARGUMENT",
                        "only a daemon running the new version can say the update is done",
                    );
                }
                self.end_update(&id, Ok(()));
            }
            UpdatePhase::Failed => {
                let why = message.map(|m| sentence(&m)).filter(|m| !m.is_empty());
                let why = why.unwrap_or_else(|| "The PurePoint app couldn't update.".into());
                self.end_update(&id, Err(why));
            }
            phase => match self.updates.advance(&id, phase, to_version) {
                Ok(()) => {}
                Err(Stopped::Over) => return error(UPDATE_OVER, "That update is over."),
                // Nothing is replaced yet: the next report saves it.
                Err(Stopped::NotSaved(_)) if phase == UpdatePhase::Downloading => {}
                Err(Stopped::NotSaved(why)) => {
                    let why = format!(
                        "The update was stopped: PurePoint there can't save how it goes ({why})."
                    );
                    self.end_update(&id, Err(why.clone()));
                    return error("INTERNAL", why);
                }
            },
        }
        self.update_status()
    }
}

/// Why an update that ran out of time in `phase` failed.
fn overdue(engine: &Engine, phase: UpdatePhase) -> String {
    match phase {
        UpdatePhase::Downloading => "The download stopped before it was finished.".into(),
        UpdatePhase::Installing => "Installing took too long.".into(),
        _ => format!("PurePoint on {} didn't restart.", engine.shown_name()),
    }
}

/// Fail update `id` when it stops moving. While the release installer runs,
/// [`installed`] does that instead: it stops the installer first.
async fn watch(engine: Weak<Engine>, id: String) {
    loop {
        let Some((deadline, _)) = engine.upgrade().and_then(|e| e.updates.deadline(&id)) else {
            return;
        };
        tokio::time::sleep_until(deadline).await;
        let Some(engine) = engine.upgrade() else {
            return;
        };
        let Some((deadline, phase)) = engine.updates.deadline(&id) else {
            return;
        };
        if Instant::now() < deadline {
            continue;
        }
        engine.end_update(&id, Err(overdue(&engine, phase)));
        return;
    }
}

/// Have the desktop app at `path` install update `id`: over its connection,
/// else by opening it.
async fn ask_app(engine: Weak<Engine>, id: String, path: PathBuf) {
    let Some(this) = engine.upgrade() else { return };
    if this.updates.revoked(&id) {
        let why = "Whoever asked for this update was removed from the mesh.";
        this.end_update(&id, Err(why.into()));
        return;
    }
    let told = lock(&this.updates.apps)
        .connected
        .as_ref()
        .is_some_and(|(_, app)| app.send(id.clone()).is_ok());
    let host = this.updates.tools.app.clone();
    let mut opened = Ok(None);
    if !told {
        let (host, id) = (host.clone(), id.clone());
        opened = tokio::task::spawn_blocking(move || {
            host.check(&path)?;
            host.open(&path, &id)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    }
    // The app is the person's, whoever started it.
    if let Ok(Some(pid)) = opened {
        let app = this.callers.register(pid, &Principal::Local);
        let mut opened = lock(&this.updates.opened);
        opened.retain(crate::callers::Registered::lives);
        opened.push(app);
    }
    let pickup = this.updates.tools.limits.pickup;
    drop(this);
    match opened {
        Ok(_) => tokio::time::sleep(pickup).await,
        Err(why) => tracing::warn!(%why, "the desktop app did not open for an update"),
    }
    let Some(this) = engine.upgrade() else { return };
    let heard = {
        let current = lock(&this.updates.current);
        current.run.as_ref().is_none_or(|run| run.heard)
    };
    if heard {
        return;
    }
    let name = this.shown_name();
    let signed_in = tokio::task::spawn_blocking(move || host.signed_in())
        .await
        .unwrap_or(true);
    let why = if signed_in {
        format!("Open PurePoint on {name} and try again.")
    } else {
        format!("Nobody is signed in on {name}. Sign in there and try again.")
    };
    this.end_update(&id, Err(why));
}

/// What the installer said so far.
#[derive(Debug, Default)]
struct Said {
    /// Its last error line.
    error: Option<String>,
    up_to_date: bool,
}

/// Run the release installer for update `id`, then restart into what it
/// installed.
async fn run_installer(engine: Weak<Engine>, id: String, command: Command) {
    let ended = installed(&engine, &id, command).await;
    let Some(engine) = engine.upgrade() else {
        return;
    };
    match ended {
        Err(why) => engine.end_update(&id, Err(why)),
        Ok(Said {
            up_to_date: true, ..
        }) => engine.end_update(&id, Ok(())),
        Ok(_) if engine.updates.revoked(&id) => engine.end_update(
            &id,
            Err("The update is installed but not started: whoever asked for it was removed from the mesh.".into()),
        ),
        Ok(_) => match engine.updates.advance(&id, UpdatePhase::Restarting, None) {
            Ok(()) => {
                tokio::spawn(watch(Arc::downgrade(&engine), id));
                engine.request_restart();
            }
            Err(Stopped::Over) => {}
            Err(Stopped::NotSaved(why)) => engine.end_update(
                &id,
                Err(format!(
                    "The update is installed but not started: PurePoint there can't save how it goes ({why})."
                )),
            ),
        },
    }
}

/// Run `command` to its end: what it said, or why the update failed. One
/// that runs out of time is stopped first, so nothing installs after the
/// update is called failed, or beside the next one.
async fn installed(engine: &Weak<Engine>, id: &str, mut command: Command) -> Result<Said, String> {
    use std::process::Stdio;
    const NOT_STARTED: &str = "The installer couldn't be started.";
    let not_started = |error: std::io::Error| {
        tracing::warn!(%error, "the update's installer did not start");
        NOT_STARTED.to_string()
    };
    // Everything it downloads goes here: growing is how a slow download
    // differs from one that stopped, whichever release's installer it is.
    let work = tempfile::Builder::new()
        .prefix("pu-update-")
        .tempdir()
        .map_err(not_started)?;
    for name in ["TMPDIR", "TMP", "TEMP"] {
        command.env(name, work.path());
    }
    command
        .env(RUNNING_VERSION, VERSION)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Its own group, so stopping it stops what it started.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(not_started)?;
    let pid = child.id();
    // It restarts this daemon when it is done, for the person.
    let _registered = engine
        .upgrade()
        .zip(pid)
        .map(|(engine, pid)| engine.callers.register(pid, &Principal::Local));
    let said = Arc::new(Mutex::new(Said::default()));
    let out = child.stdout.take().map(|pipe| {
        let (engine, id, said) = (engine.clone(), id.to_string(), said.clone());
        tokio::spawn(read_lines(pipe, move |line| {
            heard_output(&engine, &id, &said, line)
        }))
    });
    let err = child.stderr.take().map(|pipe| {
        let said = said.clone();
        tokio::spawn(read_lines(pipe, move |line| {
            if !line.trim().is_empty() && !line.contains(": warning:") {
                lock(&said).error = Some(line.to_string());
            }
        }))
    });
    let poll = match engine.upgrade() {
        Some(engine) => engine.updates.tools.limits.poll,
        None => return Err(NOT_STARTED.into()),
    };
    let mut size = 0;
    let status = loop {
        tokio::select! {
            status = child.wait() => break status,
            () = tokio::time::sleep(poll) => {
                let now = size_of(work.path()).await;
                let over = match engine.upgrade() {
                    None => Some("The update was stopped.".to_string()),
                    Some(engine) => {
                        if now != size {
                            let _ = engine.updates.advance(id, UpdatePhase::Downloading, None);
                        }
                        let (deadline, phase) = engine
                            .updates
                            .deadline(id)
                            .unwrap_or((Instant::now(), UpdatePhase::Downloading));
                        (Instant::now() >= deadline).then(|| overdue(&engine, phase))
                    }
                };
                size = now;
                if let Some(why) = over {
                    stop(&mut child, pid).await;
                    return Err(why);
                }
            }
        }
    };
    // Its last lines; a program it left behind may keep a pipe open.
    for reader in [out, err].into_iter().flatten() {
        let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
    }
    let said = std::mem::take(&mut *lock(&said));
    match status {
        Ok(status) if status.success() => Ok(said),
        Ok(status) => {
            tracing::warn!(%status, error = ?said.error, "the update's installer failed");
            let why = said.error.map(|line| sentence(&line));
            Err(why
                .filter(|why| !why.is_empty())
                .unwrap_or_else(|| "The installer stopped without saying why.".into()))
        }
        Err(error) => Err(not_started(error)),
    }
}

/// Follow the installer's progress lines.
fn heard_output(engine: &Weak<Engine>, id: &str, said: &Mutex<Said>, line: &str) {
    let Some(engine) = engine.upgrade() else {
        return;
    };
    let version = |text: &str| Some(text.to_string()).filter(|text| is_version(text));
    if let Some(name) = line.strip_prefix("downloading purepoint-") {
        let to = name.split('-').next().and_then(version);
        let _ = engine.updates.advance(id, UpdatePhase::Downloading, to);
    } else if let Some(to) = line.strip_prefix("installing purepoint ") {
        let to = version(to.trim());
        let _ = engine.updates.advance(id, UpdatePhase::Installing, to);
    } else if line.starts_with("already up to date") {
        lock(said).up_to_date = true;
    }
}

async fn read_lines(pipe: impl AsyncRead + Unpin, mut each: impl FnMut(&str)) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line).await, Ok(read) if read > 0) {
        each(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
}

/// The bytes in `dir`, in every folder of it.
async fn size_of(dir: &Path) -> u64 {
    fn size(dir: &Path) -> u64 {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?)))
            .map(|(path, meta)| {
                if meta.is_dir() {
                    size(&path)
                } else {
                    meta.len()
                }
            })
            .sum()
    }
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || size(&dir))
        .await
        .unwrap_or(0)
}

/// Stop the installer and what it started, and wait until they are gone.
async fn stop(child: &mut tokio::process::Child, pid: Option<u32>) {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, killpg};
        let group = pid.and_then(|pid| i32::try_from(pid).ok());
        let group = group.map(nix::unistd::Pid::from_raw);
        if let Some(group) = group {
            let _ = killpg(group, Signal::SIGKILL);
        }
        let _ = child.kill().await;
        // The group lasts until the last of them has ended.
        for _ in 0..250 {
            if group.is_none_or(|group| killpg(group, None).is_err()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tracing::warn!("the stopped installer left a program that hasn't ended");
    }
    #[cfg(windows)]
    {
        if let Some(pid) = pid {
            let tree = move || crate::pty_manager::stop_process_tree(pid);
            let _ = tokio::task::spawn_blocking(tree).await;
        }
        let _ = child.kill().await;
    }
}

#[cfg(test)]
#[path = "machine_update_tests.rs"]
mod tests;
