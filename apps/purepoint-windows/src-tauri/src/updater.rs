//! In-place updates (WIN-10.3, REQ-WINAPP-076), the port of `Services/CheckForUpdatesViewModel.swift`:
//! Sparkle is replaced by `tauri-plugin-updater` (WINAPP-024).
//!
//! The feed is `latest-windows.json` on the fixed `appcast` GitHub release, beside the Mac's
//! Sparkle `appcast.xml` (`plugins.updater.endpoints` in `tauri.conf.json`). The update is the
//! NSIS setup exe, verified against `plugins.updater.pubkey` (minisign) before it runs, and its
//! signature must name the version the feed announces (`requireSignedVersion`). The committed key
//! is [`PLACEHOLDER_PUBKEY`]; `scripts/build-release.mjs` merges the real one from
//! `TAURI_UPDATER_PUBKEY`. While the placeholder is in use the app never fetches or installs an
//! update and reports [`UpdaterStatus::NotConfigured`] ("Updates not configured").
//!
//! States follow Sparkle's standard driver: check → up to date or available (version and notes)
//! → download (progress, signature verified) → ready to install → install and relaunch. Before
//! the installer runs the daemon is shut down; the installer's hooks then stop anything left.
//! An update asked for from another machine takes the same steps (`crate::remote_update`).
//!
//! Tauri surface (front end: `ui/src/services/updater.ts`): commands `updater_status`,
//! `updater_check`, `updater_download` and `updater_install`, and the `updater-state` event
//! carrying an [`UpdaterStatus`] on every change. The plugin's own commands are not granted to
//! the window (`capabilities/default.json`), so every install goes through these.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_updater::{Error as UpdateError, Update, Updater, UpdaterExt};

/// The committed `plugins.updater.pubkey`: no release key exists yet (WIN-10.6). A build with it
/// refuses to update.
pub const PLACEHOLDER_PUBKEY: &str =
    "PLACEHOLDER-NOT-A-KEY: set TAURI_UPDATER_PUBKEY when running scripts/build-release.mjs";

/// Event emitted with the new [`UpdaterStatus`] whenever it changes.
pub const UPDATER_STATE_EVENT: &str = "updater-state";

/// How long reading the feed may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a download may receive nothing before it counts as stalled. One that keeps moving
/// may take as long as it needs.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a download that stalls or is cut off starts again before it fails.
const DOWNLOAD_RETRIES: u32 = 2;

/// Download progress is emitted at most once per this many bytes (and at the end).
const PROGRESS_STEP: u64 = 256 * 1024;
/// And this often while anything arrives, so a slow download is seen to move.
const PROGRESS_AT_LEAST: Duration = Duration::from_secs(5);

/// What the updater is doing, as the menu item and the About status show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdaterStatus {
    /// No check yet.
    Idle,
    /// The build carries the placeholder key (or none): updates are off.
    NotConfigured,
    Checking,
    UpToDate {
        current_version: String,
    },
    Available {
        version: String,
        current_version: String,
        notes: Option<String>,
        /// RFC 3339, when the feed gives one.
        date: Option<String>,
    },
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
    /// Downloaded and verified; installing quits and relaunches the app.
    ReadyToRestart {
        version: String,
    },
    /// The daemon is stopping, then the installer runs.
    Installing {
        version: String,
    },
    Error {
        message: String,
        /// Why, in one plain sentence, for the person who asked from another machine.
        #[serde(skip)]
        reason: String,
    },
}

impl UpdaterStatus {
    fn failed(error: &UpdateError, unreachable: &str) -> Self {
        Self::Error {
            message: describe(error),
            reason: plain_reason(error, unreachable).into(),
        }
    }

    /// Whether a new check may start (Sparkle's `canCheckForUpdates`).
    pub fn can_check(&self) -> bool {
        !matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing { .. }
        )
    }
}

/// The public key a config carries, unless it is missing or the placeholder.
pub fn configured_pubkey(config: &tauri::Config) -> Option<String> {
    config
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("pubkey"))
        .and_then(|key| key.as_str())
        .map(str::trim)
        .filter(|key| is_release_key(key))
        .map(str::to_owned)
}

/// A key the updater can trust: not empty and not the placeholder.
pub fn is_release_key(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty() && key != PLACEHOLDER_PUBKEY && !key.starts_with("PLACEHOLDER")
}

/// The user-facing reason for a failed check or download.
fn describe(error: &UpdateError) -> String {
    match error {
        UpdateError::Minisign(_)
        | UpdateError::Base64(_)
        | UpdateError::SignatureUtf8(_)
        | UpdateError::SignedVersionMismatch { .. }
        | UpdateError::MissingSignedVersion => {
            format!("The update is improperly signed and could not be validated. ({error})")
        }
        UpdateError::ReleaseNotFound
        | UpdateError::Reqwest(_)
        | UpdateError::Network(_)
        | UpdateError::Serialization(_)
        | UpdateError::TargetNotFound(_)
        | UpdateError::TargetsNotFound(_) => {
            format!("An error occurred in retrieving update information. ({error})")
        }
        _ => error.to_string(),
    }
}

/// [`describe`] without the technical part; `unreachable` when the network failed.
fn plain_reason<'a>(error: &UpdateError, unreachable: &'a str) -> &'a str {
    match error {
        UpdateError::Minisign(_)
        | UpdateError::Base64(_)
        | UpdateError::SignatureUtf8(_)
        | UpdateError::SignedVersionMismatch { .. }
        | UpdateError::MissingSignedVersion => {
            "The update's signature could not be verified, so it was not installed."
        }
        UpdateError::Reqwest(_) | UpdateError::Network(_) => unreachable,
        UpdateError::ReleaseNotFound
        | UpdateError::Serialization(_)
        | UpdateError::TargetNotFound(_)
        | UpdateError::TargetsNotFound(_) => "No release was found for that PC.",
        _ => "The update could not be prepared.",
    }
}

/// A download worth starting again: the connection stalled or was cut off. A refusal or a bad
/// signature would only come back the same.
fn is_interrupted(error: &UpdateError) -> bool {
    matches!(error, UpdateError::Reqwest(_))
}

type Listener = Box<dyn Fn(&UpdaterStatus) + Send + Sync>;

/// The release found, with its own verified download once there is one: never another's.
struct Release {
    update: Update,
    bytes: Option<Vec<u8>>,
}

struct Inner {
    configured: bool,
    current_version: String,
    status: Mutex<UpdaterStatus>,
    /// Taken and replaced only by the step that `status` says is running.
    pending: Mutex<Option<Release>>,
    listeners: Mutex<Vec<Listener>>,
    /// Raised with every status, for [`UpdaterService::changes`].
    changes: tokio::sync::watch::Sender<()>,
}

/// The update state machine; the Tauri commands drive it.
#[derive(Clone)]
pub struct UpdaterService {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl UpdaterService {
    /// `configured`: the app carries a release key ([`configured_pubkey`]); `current_version`:
    /// the app's version, which the feed's is compared with.
    pub fn new(configured: bool, current_version: impl Into<String>) -> Self {
        let status = if configured {
            UpdaterStatus::Idle
        } else {
            UpdaterStatus::NotConfigured
        };
        Self {
            inner: Arc::new(Inner {
                configured,
                current_version: current_version.into(),
                status: Mutex::new(status),
                pending: Mutex::new(None),
                listeners: Mutex::new(Vec::new()),
                changes: tokio::sync::watch::Sender::new(()),
            }),
        }
    }

    pub fn is_configured(&self) -> bool {
        self.inner.configured
    }

    pub fn on_change(&self, listener: impl Fn(&UpdaterStatus) + Send + Sync + 'static) {
        lock(&self.inner.listeners).push(Box::new(listener));
    }

    /// Marked changed after every status change.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.inner.changes.subscribe()
    }

    /// Wait until no check, download or install is running.
    pub async fn settled(&self) {
        let mut changes = self.changes();
        while !self.status().can_check() {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    fn announce(&self, status: &UpdaterStatus) {
        for listener in lock(&self.inner.listeners).iter() {
            listener(status);
        }
        self.inner.changes.send_replace(());
    }

    pub fn status(&self) -> UpdaterStatus {
        lock(&self.inner.status).clone()
    }

    fn set_status(&self, status: UpdaterStatus) {
        let changed = {
            let mut current = lock(&self.inner.status);
            let changed = *current != status;
            *current = status.clone();
            changed
        };
        if changed {
            self.announce(&status);
        }
    }

    /// Claim the next step, with what it needs of the release found. `next` says what that step
    /// is, or `None` (and nothing changes) when it can't start now. Both are read and changed
    /// together, so no other step comes between.
    fn begin<T>(
        &self,
        next: impl FnOnce(&UpdaterStatus, &mut Option<Release>) -> Option<(UpdaterStatus, T)>,
    ) -> Option<T> {
        let (status, claimed) = {
            let mut current = lock(&self.inner.status);
            let (status, claimed) = next(&current, &mut lock(&self.inner.pending))?;
            *current = status.clone();
            (status, claimed)
        };
        self.announce(&status);
        Some(claimed)
    }

    /// Check the feed. `updater` builds the plugin's updater; it is not called when updates are
    /// not configured or a check, download or install is already running. A verified download of
    /// the version found is kept.
    pub async fn check<F>(&self, updater: F) -> UpdaterStatus
    where
        F: FnOnce() -> Result<Updater, UpdateError>,
    {
        if !self.inner.configured {
            self.set_status(UpdaterStatus::NotConfigured);
            return self.status();
        }
        let Some(earlier) = self.begin(|status, pending| {
            status
                .can_check()
                .then(|| (UpdaterStatus::Checking, pending.take()))
        }) else {
            return self.status();
        };
        let downloaded = earlier.filter(|had| had.bytes.is_some());
        let result = match updater() {
            Ok(updater) => updater.check().await,
            Err(error) => Err(error),
        };
        let status = match result {
            Ok(Some(update))
                if downloaded.as_ref().is_some_and(|had| {
                    had.update.version == update.version && had.update.signature == update.signature
                }) =>
            {
                *lock(&self.inner.pending) = downloaded;
                UpdaterStatus::ReadyToRestart {
                    version: update.version,
                }
            }
            Ok(Some(update)) => {
                let status = UpdaterStatus::Available {
                    version: update.version.clone(),
                    current_version: update.current_version.clone(),
                    notes: update.body.clone().filter(|notes| !notes.trim().is_empty()),
                    date: update.date.and_then(|date| {
                        date.format(&time::format_description::well_known::Rfc3339)
                            .ok()
                    }),
                };
                *lock(&self.inner.pending) = Some(Release {
                    update,
                    bytes: None,
                });
                status
            }
            Ok(None) => UpdaterStatus::UpToDate {
                current_version: self.inner.current_version.clone(),
            },
            Err(error) => {
                UpdaterStatus::failed(&error, "PurePoint's releases could not be reached.")
            }
        };
        self.set_status(status);
        self.status()
    }

    /// Download the available update and verify its signature (Sparkle's Install Update).
    pub async fn download(&self) -> UpdaterStatus {
        let Some(update) = self.begin(|status, pending| {
            if !matches!(status, UpdaterStatus::Available { .. }) {
                return None;
            }
            let update = pending.as_ref()?.update.clone();
            let start = UpdaterStatus::Downloading {
                version: update.version.clone(),
                downloaded: 0,
                total: None,
            };
            Some((start, update))
        }) else {
            return self.status();
        };
        let version = update.version.clone();
        let mut retries = 0;
        let result = loop {
            match self.download_once(&update).await {
                Err(error) if is_interrupted(&error) && retries < DOWNLOAD_RETRIES => {
                    retries += 1;
                    self.set_status(UpdaterStatus::Downloading {
                        version: version.clone(),
                        downloaded: 0,
                        total: None,
                    });
                }
                result => break result,
            }
        };
        let status = match result {
            Ok(bytes) => {
                *lock(&self.inner.pending) = Some(Release {
                    update,
                    bytes: Some(bytes),
                });
                UpdaterStatus::ReadyToRestart { version }
            }
            Err(error) => {
                *lock(&self.inner.pending) = None;
                UpdaterStatus::failed(&error, "The download kept stopping before it was complete.")
            }
        };
        self.set_status(status);
        self.status()
    }

    /// One try at the download, its progress reported, its signature verified.
    async fn download_once(&self, update: &Update) -> Result<Vec<u8>, UpdateError> {
        let mut downloaded: u64 = 0;
        let mut reported: u64 = 0;
        let mut reported_at = std::time::Instant::now();
        update
            .download(
                |chunk, total| {
                    downloaded += chunk as u64;
                    if downloaded - reported >= PROGRESS_STEP
                        || Some(downloaded) == total
                        || reported_at.elapsed() >= PROGRESS_AT_LEAST
                    {
                        reported = downloaded;
                        reported_at = std::time::Instant::now();
                        self.set_status(UpdaterStatus::Downloading {
                            version: update.version.clone(),
                            downloaded,
                            total,
                        });
                    }
                },
                || {},
            )
            .await
    }

    /// Take the verified download for installing; `None` unless one is ready.
    pub fn take_for_install(&self) -> Option<(Update, Vec<u8>)> {
        self.begin(|status, pending| {
            if !matches!(status, UpdaterStatus::ReadyToRestart { .. }) {
                return None;
            }
            let Release { update, bytes } = pending.take()?;
            let version = update.version.clone();
            Some((UpdaterStatus::Installing { version }, (update, bytes?)))
        })
    }

    /// What was taken for installing is not installed now, and stays ready.
    fn put_back(&self, update: Update, bytes: Vec<u8>) {
        let version = update.version.clone();
        *lock(&self.inner.pending) = Some(Release {
            update,
            bytes: Some(bytes),
        });
        self.set_status(UpdaterStatus::ReadyToRestart { version });
    }

    /// The installer could not be started.
    pub fn fail(&self, message: String, reason: &str) {
        *lock(&self.inner.pending) = None;
        self.set_status(UpdaterStatus::Error {
            message,
            reason: reason.into(),
        });
    }
}

/// The plugin's updater for this app, with the time limits.
pub fn app_updater<R: Runtime>(app: &AppHandle<R>) -> Result<Updater, UpdateError> {
    app_updater_with(app, STALL_TIMEOUT)
}

/// [`app_updater`] with its own stall limit (tests shorten it).
pub fn app_updater_with<R: Runtime>(
    app: &AppHandle<R>,
    stall: Duration,
) -> Result<Updater, UpdateError> {
    app.updater_builder()
        // For the feed alone: the plugin gives the download no overall limit.
        .timeout(CHECK_TIMEOUT)
        .configure_client(move |client| client.read_timeout(stall))
        .build()
}

/// Manage the service, emitting `updater-state`.
pub fn manage(app: &AppHandle) {
    let service = UpdaterService::new(
        configured_pubkey(app.config()).is_some(),
        app.package_info().version.to_string(),
    );
    let emitter = app.clone();
    service.on_change(move |status| {
        let _ = emitter.emit(UPDATER_STATE_EVENT, status);
    });
    app.manage(service);
}

/// The last state (the last `updater-state` payload).
#[tauri::command]
pub fn updater_status(state: State<'_, UpdaterService>) -> UpdaterStatus {
    state.status()
}

/// Check for updates (the Check for Updates… command).
#[tauri::command]
pub async fn updater_check(app: AppHandle) -> Result<UpdaterStatus, String> {
    let service = app.state::<UpdaterService>().inner().clone();
    Ok(service.check(|| app_updater(&app)).await)
}

/// Download and verify the available update.
#[tauri::command]
pub async fn updater_download(state: State<'_, UpdaterService>) -> Result<UpdaterStatus, String> {
    let service = state.inner().clone();
    Ok(service.download().await)
}

/// Install and relaunch: the daemon shut down, then the NSIS installer (passive, `/UPDATE`,
/// relaunching the app) and this process exits.
#[tauri::command]
pub async fn updater_install(app: AppHandle) -> Result<UpdaterStatus, String> {
    // The person here chose it, and sees what is open.
    install(&app, async { None }).await;
    Ok(app.state::<UpdaterService>().status())
}

/// Install the verified download, if one is ready. Returns only when the installer did not
/// start: the daemon runs again by then. `unsaved` is [`install_with`]'s.
pub(crate) async fn install(
    app: &AppHandle,
    unsaved: impl Future<Output = Option<String>>,
) -> Option<String> {
    let service = app.state::<UpdaterService>().inner().clone();
    let lifecycle = app
        .try_state::<crate::daemon::DaemonState>()
        .and_then(|daemon| daemon.lifecycle().ok());
    let stop = async {
        match &lifecycle {
            Some(lifecycle) => Some(lifecycle.stop_daemon().await),
            None => None,
        }
    };
    let start = async {
        if let Some(lifecycle) = &lifecycle {
            // The daemon's own state shows a start that fails.
            let _ = lifecycle.ensure_daemon().await;
        }
    };
    // On Windows this launches the installer and exits the process.
    let launch = |update: &Update, bytes: &[u8]| update.install(bytes);
    install_with(&service, stop, unsaved, launch, start).await
}

/// `stop` the daemon, `launch` the installer, and `start` the daemon again if that returns. No
/// daemon starts while what `stop` gave is held. Stopping takes a while, so `unsaved` is asked
/// after it: when it gives a reason, nothing is launched, the download is kept, and the reason
/// is returned.
pub async fn install_with<Stopped>(
    service: &UpdaterService,
    stop: impl Future<Output = Stopped>,
    unsaved: impl Future<Output = Option<String>>,
    launch: impl FnOnce(&Update, &[u8]) -> Result<(), UpdateError>,
    start: impl Future<Output = ()>,
) -> Option<String> {
    let (update, bytes) = service.take_for_install()?;
    let stopped = stop.await;
    let reason = unsaved.await;
    let launched = match reason {
        Some(_) => Ok(()),
        None => launch(&update, &bytes),
    };
    drop(stopped);
    start.await;
    if reason.is_some() {
        service.put_back(update, bytes);
    } else if let Err(error) = launched {
        service.fail(
            format!("The update could not be installed. ({error})"),
            "Windows could not start the installer.",
        );
    }
    reason
}
