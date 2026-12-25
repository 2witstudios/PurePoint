//! Updating this PC when another machine in the mesh asks for it.
//!
//! The app registers with its own daemon and keeps that connection open; the daemon sends an
//! `AppUpdateRequested` on it, or, when the app isn't connected, opens the app with
//! `--install-update <id>` ([`INSTALL_UPDATE_ARG`]), which a running copy receives from the
//! second one (the single-instance plugin, `lib.rs`). Either way the update goes through
//! [`UpdaterService`], signature checks included, and asks nothing here: the person confirmed it
//! on the machine they asked from. One the person already started on this PC is joined.
//!
//! Every phase is reported to the daemon, whose record the asking machine reads. The daemon
//! refuses a report when the update isn't the running one (over, or an ID it never gave), and the
//! app then stops: `--install-update` alone never installs anything. That also ends the run of an
//! app relaunched by the installer, which gets the same arguments again.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response, UpdatePhase};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Error as UpdateError, Updater};

use crate::daemon::DaemonState;
use crate::daemon::client::{DaemonClient, DaemonError, write_request};
use crate::updater::{self, UpdaterService, UpdaterStatus};

/// How the daemon opens the app for an update; the update's ID follows.
pub const INSTALL_UPDATE_ARG: &str = "--install-update";

/// A download that keeps moving is reported this often, so its record keeps moving too.
const PROGRESS_EVERY: Duration = Duration::from_secs(10);

/// How long to wait before registering again after the daemon went away.
const REGISTER_AGAIN: Duration = Duration::from_secs(2);

/// How long one report may take, and how often it is tried while the daemon doesn't answer.
const REPORT_TIMEOUT: Duration = Duration::from_secs(5);
const REPORT_TRIES: u32 = 3;

/// The update ID in the app's arguments, when the daemon opened it for one.
pub fn requested_update<S: AsRef<str>>(args: &[S]) -> Option<String> {
    let at = args
        .iter()
        .position(|arg| arg.as_ref() == INSTALL_UPDATE_ARG)?;
    let id = args.get(at + 1)?.as_ref();
    (!id.is_empty()).then(|| id.to_owned())
}

/// The update the daemon opened this copy of the app for.
pub fn opened_for() -> Option<String> {
    let args: Vec<_> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    requested_update(&args)
}

/// How far the update got, as the daemon records it.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub phase: UpdatePhase,
    pub to_version: Option<String>,
    pub message: Option<String>,
}

impl Report {
    fn new(phase: UpdatePhase, to_version: Option<&str>) -> Self {
        Self {
            phase,
            to_version: to_version.map(str::to_owned),
            message: None,
        }
    }

    fn failed(reason: &str) -> Self {
        Self {
            phase: UpdatePhase::Failed,
            to_version: None,
            message: Some(reason.to_owned()),
        }
    }
}

/// What an update needs of the app (tests stand in).
pub trait Host: Send + Sync {
    fn updater(&self) -> Result<Updater, UpdateError>;
    /// Tell the daemon; false when the update is to stop.
    fn report(&self, report: Report) -> impl Future<Output = bool> + Send;
    /// Install the verified download. Returns only when the installer did not start.
    fn install(&self) -> impl Future<Output = ()> + Send;
}

/// Check, download and install, asking nothing and reporting every phase.
pub async fn update(service: &UpdaterService, host: &impl Host) {
    if !host
        .report(Report::new(UpdatePhase::Downloading, None))
        .await
    {
        return;
    }
    // A check or download the person just started here is this update's too.
    let mut checked = !service.status().can_check();
    loop {
        if !follow(service, host, service.settled()).await {
            return;
        }
        let wanted = match service.status() {
            UpdaterStatus::Available { .. } if checked => {
                follow(service, host, service.download()).await
            }
            UpdaterStatus::ReadyToRestart { version } if checked => {
                // Installing stops the daemon, so the restart is reported first.
                let wanted = host
                    .report(Report::new(UpdatePhase::Installing, Some(&version)))
                    .await
                    && host
                        .report(Report::new(UpdatePhase::Restarting, Some(&version)))
                        .await;
                if wanted {
                    host.install().await;
                }
                wanted
            }
            UpdaterStatus::UpToDate { current_version } if checked => {
                host.report(Report::new(UpdatePhase::Done, Some(&current_version)))
                    .await;
                return;
            }
            UpdaterStatus::Error { reason, .. } if checked => {
                host.report(Report::failed(&reason)).await;
                return;
            }
            UpdaterStatus::NotConfigured => {
                host.report(Report::failed(
                    "The PurePoint app on that PC is a build that can't update itself.",
                ))
                .await;
                return;
            }
            _ => {
                checked = true;
                follow(service, host, service.check(|| host.updater())).await
            }
        };
        if !wanted {
            return;
        }
    }
}

/// Run `step` to its end, reporting a download's progress meanwhile. False when the daemon no
/// longer wants the update; the step still finishes, so the updater is never left half way.
async fn follow<T>(
    service: &UpdaterService,
    host: &impl Host,
    step: impl Future<Output = T>,
) -> bool {
    let mut changes = service.changes();
    let mut reported: Option<Instant> = None;
    let mut wanted = true;
    tokio::pin!(step);
    loop {
        tokio::select! {
            _ = &mut step => return wanted,
            _ = changes.changed() => {}
        }
        if let UpdaterStatus::Downloading { version, .. } = service.status()
            && wanted
            && reported.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY)
        {
            wanted = host
                .report(Report::new(UpdatePhase::Downloading, Some(&version)))
                .await;
            reported = Some(Instant::now());
        }
    }
}

/// The update asked for last, and whether one is being installed.
#[derive(Default)]
struct Asked {
    id: Option<String>,
    running: bool,
}

/// Tauri state: what this PC was asked to install.
#[derive(Clone, Default)]
pub struct RemoteUpdates {
    asked: Arc<Mutex<Asked>>,
}

impl RemoteUpdates {
    fn asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.asked
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Note a request; true when an update has to be started for it. The same one can arrive
    /// twice, on the connection and as an argument. A new one takes over an update under way.
    fn begin(&self, id: &str) -> bool {
        let mut asked = self.asked();
        if asked.id.as_deref() == Some(id) {
            return false;
        }
        asked.id = Some(id.to_owned());
        !std::mem::replace(&mut asked.running, true)
    }

    /// The run for `id` ended; true when another was asked for meanwhile.
    fn again(&self, id: &str) -> bool {
        let mut asked = self.asked();
        asked.running = asked.id.as_deref() != Some(id);
        asked.running
    }

    fn current(&self) -> Option<String> {
        self.asked().id.clone()
    }
}

/// Install the update the daemon asked for as `id`.
pub fn request(app: &AppHandle, id: &str) {
    let Some(updates) = app.try_state::<RemoteUpdates>() else {
        // Still starting: the daemon sends it again on the connection.
        return;
    };
    let updates = updates.inner().clone();
    if !updates.begin(id) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let service = app.state::<UpdaterService>().inner().clone();
        // The launch install may still be replacing the daemon.
        if let Err(error) = app.state::<DaemonState>().ready_lifecycle().await {
            eprintln!("PurePoint: no daemon to report an update to: {error}");
        }
        while let Some(id) = updates.current() {
            let host = AppHost {
                app: app.clone(),
                updates: updates.clone(),
            };
            update(&service, &host).await;
            if !updates.again(&id) {
                break;
            }
        }
    });
}

struct AppHost {
    app: AppHandle,
    updates: RemoteUpdates,
}

impl Host for AppHost {
    fn updater(&self) -> Result<Updater, UpdateError> {
        updater::app_updater(&self.app)
    }

    async fn report(&self, report: Report) -> bool {
        let (Some(id), Ok(lifecycle)) = (
            self.updates.current(),
            self.app.state::<DaemonState>().lifecycle(),
        ) else {
            return false;
        };
        send_report(lifecycle.client(), id, report).await
    }

    async fn install(&self) {
        updater::install(&self.app).await;
    }
}

/// Send one report; false when the daemon refused it, or never answered.
async fn send_report(client: &DaemonClient, id: String, report: Report) -> bool {
    let request = Request::ReportAppUpdate {
        id,
        phase: report.phase,
        to_version: report.to_version,
        message: report.message,
    };
    for attempt in 0..REPORT_TRIES {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        match client.request_with_timeout(&request, REPORT_TIMEOUT).await {
            Ok(Response::Error { message, .. }) => {
                eprintln!("PurePoint: the update stopped: {message}");
                return false;
            }
            Ok(_) => return true,
            Err(error) => eprintln!("PurePoint: could not report the update: {error}"),
        }
    }
    false
}

/// Register with the daemon for as long as the app runs, and take up the update the app was
/// opened for.
pub fn start(app: &AppHandle) {
    app.manage(RemoteUpdates::default());
    if let Some(id) = opened_for() {
        request(app, &id);
    }
    let Some(path) = std::env::current_exe()
        .and_then(pu_core::canon::canonicalize)
        .ok()
    else {
        eprintln!("PurePoint: could not find the app's own path; it can't be updated remotely");
        return;
    };
    let registration = Request::RegisterApp {
        path: path.display().to_string(),
        version: app.package_info().version.to_string(),
        can_update: app.state::<UpdaterService>().is_configured(),
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(lifecycle) = app.state::<DaemonState>().lifecycle() else {
            return;
        };
        loop {
            let ended = stay_registered(lifecycle.client(), &registration, |id| {
                request(&app, &id);
            })
            .await;
            if !matches!(ended, DaemonError::NotRunning(_) | DaemonError::Eof) {
                eprintln!("PurePoint: not registered with the daemon: {ended}");
            }
            tokio::time::sleep(REGISTER_AGAIN).await;
        }
    });
}

/// One registration: tell the daemon where the app is, then hand on each update it asks for,
/// until the connection ends.
async fn stay_registered(
    client: &DaemonClient,
    registration: &Request,
    on_request: impl Fn(String),
) -> DaemonError {
    let stream = async {
        // The writer stays open: closing it would end the registration.
        let (mut reader, mut writer) = client.connect().await?;
        write_request(&mut writer, registration).await?;
        loop {
            match reader.next_response().await? {
                Response::AppUpdateRequested { id } => on_request(id),
                Response::Error { message, .. } => return Err(DaemonError::Io(message)),
                _ => {}
            }
        }
    };
    let ended: Result<std::convert::Infallible, DaemonError> = stream.await;
    match ended {
        Err(error) => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::client::tests::{Reply, fake_daemon};

    #[test]
    fn given_the_apps_arguments_should_find_the_update_it_was_opened_for() {
        let found = |args: &[&str]| requested_update(args);
        assert_eq!(
            found(&["PurePoint.exe", "--install-update", "up-1"]),
            Some("up-1".into())
        );
        assert_eq!(found(&["PurePoint.exe"]), None);
        assert_eq!(found(&["PurePoint.exe", "--install-update"]), None);
        assert_eq!(found(&["PurePoint.exe", "--install-update", ""]), None);
    }

    #[test]
    fn given_the_same_request_twice_should_start_it_once_and_a_new_one_should_take_over() {
        let updates = RemoteUpdates::default();
        assert!(updates.begin("up-1"));
        assert!(!updates.begin("up-1"));
        // A second request while the first runs: no second run beside it, but one after it.
        assert!(!updates.begin("up-2"));
        assert_eq!(updates.current().as_deref(), Some("up-2"));
        assert!(updates.again("up-1"));
        assert!(!updates.again("up-2"));
        // Over, and still the same request: nothing starts again.
        assert!(!updates.begin("up-2"));
        assert!(updates.begin("up-3"));
    }

    #[tokio::test]
    async fn given_a_registration_should_hand_on_the_updates_the_daemon_asks_for() {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("app.sock");
        let server = fake_daemon(
            &socket,
            Reply::Line(
                "{\"type\":\"ok\"}\n{\"type\":\"app_update_requested\",\"id\":\"up-1\"}".into(),
            ),
        );
        let client = DaemonClient::local(&socket).unwrap();
        let registration = Request::RegisterApp {
            path: "/app".into(),
            version: "0.20.0".into(),
            can_update: true,
        };
        let asked = Mutex::new(Vec::new());
        let ended = stay_registered(&client, &registration, |id| {
            asked.lock().unwrap().push(id);
        })
        .await;
        assert_eq!(ended, DaemonError::Eof);
        assert_eq!(*asked.lock().unwrap(), ["up-1"]);
        server.abort();
    }

    #[tokio::test]
    async fn given_a_refused_report_should_stop_the_update() {
        let report = || Report::new(UpdatePhase::Installing, Some("0.20.0"));
        let tmp = tempfile::TempDir::new().unwrap();
        for (name, reply, wanted) in [
            (
                "ok",
                r#"{"type":"update_status","member":null,"update":null}"#,
                true,
            ),
            (
                "no",
                r#"{"type":"error","code":"NOT_FOUND","message":"over"}"#,
                false,
            ),
        ] {
            let socket = tmp.path().join(name);
            let server = fake_daemon(&socket, Reply::Line(reply.into()));
            let client = DaemonClient::local(&socket).unwrap();
            assert_eq!(send_report(&client, "up-1".into(), report()).await, wanted);
            server.abort();
        }
    }
}
