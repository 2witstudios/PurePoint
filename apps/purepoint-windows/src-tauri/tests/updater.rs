//! The updater (WIN-10.3) against a feed served from 127.0.0.1: newer, same and replayed
//! versions, a signature from another key, the placeholder key, an unreachable feed. Nothing is
//! installed: a verified download stops at the bytes the installer would run.
//!
//! An integration test, not a unit test: the mock app links `TaskDialogIndirect`, so the test
//! exe needs the app manifest, which build.rs embeds in test targets only.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::UpdatePhase;
use purepoint_windows_lib::remote_update::{self, Report};
use purepoint_windows_lib::updater::{
    PLACEHOLDER_PUBKEY, UpdaterService, UpdaterStatus, app_updater, app_updater_with,
    configured_pubkey, install_with, is_release_key,
};
use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

// A throwaway minisign key pair made for these tests with `tauri signer generate` in a temp
// dir; only the public key and two signatures of PAYLOAD are kept. FOREIGN_SIG is the same
// payload signed by a second throwaway key. Both sign version 0.2.0 (`--app-version`).
const DEV_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEMyNEJDMDNFQUQ1QkIwMEUKUldRT3NGdXRQc0JMd2tCZzg5dGxnWnV1Q3RHdkdWSVM2Z1NzaE5iL1NVOWp6YWlRVmY2aG1FengK";
const PAYLOAD: &[u8] = b"PurePoint updater test payload (WIN-10.3). Not an installer.\n";
const GOOD_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRT3NGdXRQc0JMd2lOZE1JQ1o4emVoT2lBSVhpZDNjNGZlVW1xOUdNZXd5cWVybjNwOVN1UmhseW44QmV6NytsdDVOak5Fazl0eExibUgxOFY5OENadEw3R0cvaVdBcWdFPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk1Njg5MDEyCWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjowLjIuMApZL21GUFcxN0pHS2RNM1FvOWMwOS9DRFNERXdRUFNsdFRZTWdXTE9OZ2p4bTZ0d2JrVGNRU3M4WVhSdzA2Q0M1aFhOdFVEUlVaN3hDSEVrMHpRSjZBdz09Cg==";
const FOREIGN_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSOHUrZm10RVF0ZEtzS2VqaG4vZ01LRnRaOGR4dXFFTFQ2N1hNaDZYNWcrTTlHa2VPekZZUTNKTVFZZHpiM29yNlFnQUQ5ajZodlE2ai93WXpPaVB5dzZNcWg0dE93cUE0PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk1Njg5MDEyCWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjowLjIuMApRd3JsTUw2NWNyU1c2RWkrMXFhSjJLUXFMZFEzcHJzQ2VtaE9aYlYyWlZ3UUJvTDNIZFZMdVFRN3U2K3BnVi9jUVhsZ2RvR2ZyR20xa0lQNm9PYTBDZz09Cg==";

/// The stall limit in these tests.
const STALL: Duration = Duration::from_millis(250);

/// A one-file-per-path HTTP server on 127.0.0.1, counting requests.
struct FeedServer {
    base: String,
    requests: Arc<AtomicUsize>,
}

/// `stalls`: how many downloads still stop half way, their connection left open.
fn respond(
    mut stream: TcpStream,
    routes: &[(String, Vec<u8>)],
    requests: &AtomicUsize,
    stalls: &AtomicUsize,
) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        match reader.read_line(&mut header) {
            Ok(0) | Err(_) => break,
            Ok(_) if header == "\r\n" || header == "\n" => break,
            Ok(_) => {}
        }
    }
    requests.fetch_add(1, Ordering::SeqCst);
    let path = request_line.split_whitespace().nth(1).unwrap_or("/");
    let reply = match routes.iter().find(|(route, _)| route == path) {
        Some((_, body)) => {
            let mut reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            let stalled = path == "/setup.exe"
                && stalls
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                        left.checked_sub(1)
                    })
                    .is_ok();
            if stalled {
                reply.extend_from_slice(&body[..body.len() / 2]);
                let _ = stream.write_all(&reply);
                std::thread::sleep(STALL * 4);
                return;
            }
            reply.extend_from_slice(body);
            reply
        }
        None => {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        }
    };
    let _ = stream.write_all(&reply);
    let _ = stream.flush();
    let mut rest = [0u8; 64];
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let _ = stream.read(&mut rest);
}

impl FeedServer {
    /// Serves `/latest-windows.json` (announcing `version`, signed `signature`) and `/setup.exe`.
    fn start(version: &str, signature: &str) -> Self {
        Self::stalling(version, signature, 0)
    }

    /// [`Self::start`], whose first `stalls` downloads stop half way.
    fn stalling(version: &str, signature: &str, stalls: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let platform =
            serde_json::json!({ "signature": signature, "url": format!("{base}/setup.exe") });
        let feed = serde_json::json!({
            "version": version,
            "notes": "Faster agents.",
            "pub_date": "2026-11-20T12:00:00Z",
            "platforms": {
                "windows-x86_64": platform,
                "windows-aarch64": platform,
                "windows-x86_64-nsis": platform,
                "windows-aarch64-nsis": platform,
                // So these tests also run on a Mac.
                "darwin-x86_64": platform,
                "darwin-aarch64": platform,
            },
        });
        let routes = vec![
            (
                "/latest-windows.json".to_owned(),
                serde_json::to_vec(&feed).expect("feed json"),
            ),
            ("/setup.exe".to_owned(), PAYLOAD.to_vec()),
        ];
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        std::thread::spawn(move || {
            let stalls = AtomicUsize::new(stalls);
            // A thread each: a stalled download must not hold up the next try.
            std::thread::scope(|scope| {
                for stream in listener.incoming().flatten() {
                    scope.spawn(|| respond(stream, &routes, &counter, &stalls));
                }
            });
        });
        Self { base, requests }
    }

    fn feed_url(&self) -> String {
        format!("{}/latest-windows.json", self.base)
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// A mock app (version 0.1.0) with the updater plugin pointed at `endpoint`.
fn app(endpoint: &str, pubkey: &str) -> tauri::App<MockRuntime> {
    let mut context = mock_context(noop_assets());
    context.config_mut().plugins.0.insert(
        "updater".to_owned(),
        serde_json::json!({
            "pubkey": pubkey,
            "endpoints": [endpoint],
            "requireSignedVersion": true,
            "dangerousInsecureTransportProtocol": true,
        }),
    );
    mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .expect("mock app")
}

fn service_for(app: &tauri::App<MockRuntime>) -> UpdaterService {
    UpdaterService::new(
        configured_pubkey(app.config()).is_some(),
        app.package_info().version.to_string(),
    )
}

fn recorded(service: &UpdaterService) -> Arc<Mutex<Vec<UpdaterStatus>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    service.on_change(move |status| lock(&sink).push(status.clone()));
    seen
}

#[tokio::test]
async fn given_newer_signed_release_should_offer_download_and_verify_it() {
    let server = FeedServer::start("0.2.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let service = service_for(&app);
    let seen = recorded(&service);

    let status = service.check(|| app_updater(app.handle())).await;
    assert_eq!(
        status,
        UpdaterStatus::Available {
            version: "0.2.0".into(),
            current_version: "0.1.0".into(),
            notes: Some("Faster agents.".into()),
            date: Some("2026-11-20T12:00:00Z".into()),
        }
    );
    assert_eq!(lock(&seen)[0], UpdaterStatus::Checking);

    let status = service.download().await;
    assert_eq!(
        status,
        UpdaterStatus::ReadyToRestart {
            version: "0.2.0".into()
        }
    );
    assert!(lock(&seen).iter().any(|s| matches!(
        s,
        UpdaterStatus::Downloading { downloaded, .. } if *downloaded == PAYLOAD.len() as u64
    )));
    // The verified bytes are what the installer would run; nothing is installed here.
    let (_update, bytes) = service.take_for_install().expect("ready to install");
    assert_eq!(bytes, PAYLOAD);
    assert!(matches!(service.status(), UpdaterStatus::Installing { .. }));
}

#[tokio::test]
async fn given_same_version_should_be_up_to_date() {
    let server = FeedServer::start("0.1.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let service = service_for(&app);

    let status = service.check(|| app_updater(app.handle())).await;
    assert_eq!(
        status,
        UpdaterStatus::UpToDate {
            current_version: "0.1.0".into()
        }
    );
    assert_eq!(server.requests(), 1);
    // Nothing to download or install.
    assert_eq!(service.download().await, status);
    assert!(service.take_for_install().is_none());
}

#[tokio::test]
async fn given_signature_from_another_key_should_fail_and_keep_nothing() {
    let server = FeedServer::start("0.2.0", FOREIGN_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let service = service_for(&app);

    assert!(matches!(
        service.check(|| app_updater(app.handle())).await,
        UpdaterStatus::Available { .. }
    ));
    let status = service.download().await;
    let UpdaterStatus::Error { message, .. } = &status else {
        panic!("expected an error, got {status:?}");
    };
    assert!(
        message.starts_with("The update is improperly signed"),
        "{message}"
    );
    assert!(service.take_for_install().is_none());
}

#[tokio::test]
async fn given_signature_for_another_version_should_fail() {
    // GOOD_SIG is bound to 0.2.0; a feed announcing 0.3.0 with it is a replay.
    let server = FeedServer::start("0.3.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let service = service_for(&app);

    service.check(|| app_updater(app.handle())).await;
    let status = service.download().await;
    assert!(
        matches!(&status, UpdaterStatus::Error { message, .. } if message.contains("signed for version 0.2.0")),
        "{status:?}"
    );
}

#[tokio::test]
async fn given_placeholder_key_should_not_be_configured_and_never_fetch() {
    let server = FeedServer::start("0.2.0", GOOD_SIG);
    let app = app(&server.feed_url(), PLACEHOLDER_PUBKEY);
    let service = service_for(&app);
    assert!(!service.is_configured());
    assert_eq!(service.status(), UpdaterStatus::NotConfigured);

    let status = service
        .check(|| panic!("no updater is built without a release key"))
        .await;
    assert_eq!(status, UpdaterStatus::NotConfigured);
    assert_eq!(service.download().await, UpdaterStatus::NotConfigured);
    assert!(service.take_for_install().is_none());
    assert_eq!(server.requests(), 0);
}

#[tokio::test]
async fn given_unreachable_feed_should_report_retrieval_error() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!(
        "http://{}/latest-windows.json",
        listener.local_addr().expect("addr")
    );
    drop(listener);
    let app = app(&url, DEV_PUBKEY);
    let service = service_for(&app);
    let status = service.check(|| app_updater(app.handle())).await;
    assert!(
        matches!(&status, UpdaterStatus::Error { message, .. } if message.starts_with("An error occurred in retrieving update information")),
        "{status:?}"
    );
    // A failed check may be retried.
    assert!(status.can_check());
}

#[tokio::test]
async fn given_a_download_that_stalls_should_start_it_again_and_then_give_up() {
    for (stalls, ready) in [(2, true), (3, false)] {
        let server = FeedServer::stalling("0.2.0", GOOD_SIG, stalls);
        let app = app(&server.feed_url(), DEV_PUBKEY);
        let service = service_for(&app);
        service
            .check(|| app_updater_with(app.handle(), STALL))
            .await;
        let status = service.download().await;
        assert_eq!(server.requests(), 4, "the feed and three tries");
        if ready {
            assert!(matches!(status, UpdaterStatus::ReadyToRestart { .. }));
        } else {
            assert!(
                matches!(&status, UpdaterStatus::Error { reason, .. }
                    if reason == "The download kept stopping before it was complete."),
                "{status:?}"
            );
        }
    }
}

#[tokio::test]
async fn given_a_verified_download_should_keep_it_when_the_feed_is_checked_again() {
    let server = FeedServer::start("0.2.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let service = service_for(&app);
    service.check(|| app_updater(app.handle())).await;
    let ready = service.download().await;
    assert_eq!(service.check(|| app_updater(app.handle())).await, ready);
    let (_update, bytes) = service.take_for_install().expect("still ready");
    assert_eq!(bytes, PAYLOAD);
}

#[tokio::test]
async fn given_a_newer_release_should_never_offer_the_earlier_ones_download_as_it() {
    let server = FeedServer::start("0.2.0", GOOD_SIG);
    let app_now = app(&server.feed_url(), DEV_PUBKEY);
    let service = service_for(&app_now);
    service.check(|| app_updater(app_now.handle())).await;
    service.download().await;

    let newer = FeedServer::start("0.3.0", GOOD_SIG);
    let app_newer = app(&newer.feed_url(), DEV_PUBKEY);
    // Install is asked for while the check that finds the newer release runs.
    let during = service.clone();
    let taken = Arc::new(AtomicUsize::new(0));
    let count = taken.clone();
    service.on_change(move |status| {
        if *status == UpdaterStatus::Checking && during.take_for_install().is_some() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    for _ in 0..2 {
        let found = service.check(|| app_updater(app_newer.handle())).await;
        assert!(
            matches!(&found, UpdaterStatus::Available { version, .. } if version == "0.3.0"),
            "{found:?}"
        );
        assert!(service.take_for_install().is_none());
    }
    assert_eq!(taken.load(Ordering::SeqCst), 0);
}

/// The app's side of an update another machine asked for: the reports it sends, and an
/// installer that does not start.
struct Asked {
    app: tauri::AppHandle<MockRuntime>,
    service: UpdaterService,
    reports: Mutex<Vec<Report>>,
    /// The phase the daemon refuses.
    refused: Option<UpdatePhase>,
    /// What the window answers each time it is asked for unsaved work; then nothing is unsaved.
    unsaved: Mutex<Vec<Option<String>>>,
    installed: AtomicUsize,
    /// What installing did to the daemon.
    steps: Mutex<Vec<&'static str>>,
}

impl Asked {
    fn new(app: &tauri::App<MockRuntime>, refused: Option<UpdatePhase>) -> Self {
        Self {
            app: app.handle().clone(),
            service: service_for(app),
            reports: Mutex::default(),
            refused,
            unsaved: Mutex::default(),
            installed: AtomicUsize::new(0),
            steps: Mutex::default(),
        }
    }

    /// The reports of one update, without those of a download moving, which depend on timing.
    async fn update(&self) -> Vec<Report> {
        let update = remote_update::update(&self.service, self);
        tokio::time::timeout(Duration::from_secs(20), update)
            .await
            .expect("the update ends");
        let mut reports = lock(&self.reports).clone();
        reports.retain(|report| !is_progress(report));
        reports
    }

    fn installed(&self) -> usize {
        self.installed.load(Ordering::SeqCst)
    }
}

impl remote_update::Host for Asked {
    fn updater(&self) -> Result<tauri_plugin_updater::Updater, tauri_plugin_updater::Error> {
        app_updater_with(&self.app, STALL)
    }

    async fn report(&self, report: Report) -> bool {
        let wanted = self.refused != Some(report.phase);
        lock(&self.reports).push(report);
        wanted
    }

    async fn unsaved(&self) -> Option<String> {
        lock(&self.unsaved).pop().flatten()
    }

    async fn install(&self) -> Option<String> {
        let step = |name| async move { lock(&self.steps).push(name) };
        let launch = |_: &tauri_plugin_updater::Update, bytes: &[u8]| {
            assert_eq!(bytes, PAYLOAD);
            self.installed.fetch_add(1, Ordering::SeqCst);
            Err(tauri_plugin_updater::Error::EmptyEndpoints)
        };
        install_with(
            &self.service,
            step("daemon stopped"),
            self.unsaved(),
            launch,
            step("daemon started"),
        )
        .await
    }
}

fn is_progress(report: &Report) -> bool {
    report.phase == UpdatePhase::Downloading && report.to_version.is_some()
}

fn reported(phase: UpdatePhase, version: Option<&str>, message: Option<&str>) -> Report {
    Report {
        phase,
        to_version: version.map(str::to_owned),
        message: message.map(str::to_owned),
    }
}

#[tokio::test]
async fn given_another_machine_asks_should_install_without_asking_and_report_every_phase() {
    let server = FeedServer::start("0.2.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let asked = Asked::new(&app, None);
    let new = Some("0.2.0");
    assert_eq!(
        asked.update().await,
        [
            reported(UpdatePhase::Downloading, None, None),
            reported(UpdatePhase::Installing, new, None),
            reported(UpdatePhase::Restarting, new, None),
            // This installer does not start: the reason reaches the person who asked.
            reported(
                UpdatePhase::Failed,
                None,
                Some("Windows could not start the installer.")
            ),
        ]
    );
    assert_eq!(asked.installed(), 1);
}

#[tokio::test]
async fn given_the_newest_version_should_report_done_and_install_nothing() {
    let server = FeedServer::start("0.1.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let asked = Asked::new(&app, None);
    assert_eq!(
        asked.update().await,
        [
            reported(UpdatePhase::Downloading, None, None),
            reported(UpdatePhase::Done, Some("0.1.0"), None),
        ]
    );
    assert_eq!(asked.installed(), 0);
}

#[tokio::test]
async fn given_an_id_the_daemon_refuses_should_fetch_nothing() {
    let server = FeedServer::start("0.2.0", GOOD_SIG);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let asked = Asked::new(&app, Some(UpdatePhase::Downloading));
    assert_eq!(asked.update().await.len(), 1);
    assert_eq!(server.requests(), 0);
}

#[tokio::test]
async fn given_an_update_that_is_over_before_it_installs_should_not_install_it() {
    for refused in [UpdatePhase::Installing, UpdatePhase::Restarting] {
        let server = FeedServer::start("0.2.0", GOOD_SIG);
        let app = app(&server.feed_url(), DEV_PUBKEY);
        let asked = Asked::new(&app, Some(refused));
        asked.update().await;
        assert_eq!(asked.installed(), 0);
        assert!(lock(&asked.steps).is_empty(), "the daemon was left alone");
        // The person at this PC can still install it.
        assert!(matches!(
            asked.service.status(),
            UpdaterStatus::ReadyToRestart { .. }
        ));
    }
}

#[tokio::test]
async fn given_a_download_that_only_stalls_should_not_report_it_as_moving() {
    let server = FeedServer::stalling("0.2.0", GOOD_SIG, 3);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let asked = Asked::new(&app, None);
    assert_eq!(
        asked.update().await,
        [
            reported(UpdatePhase::Downloading, None, None),
            reported(
                UpdatePhase::Failed,
                None,
                Some("The download kept stopping before it was complete.")
            ),
        ]
    );
    assert!(!lock(&asked.reports).iter().any(is_progress));
}

#[tokio::test]
async fn given_unsaved_work_should_say_so_and_not_install_over_it() {
    let why = "A file open in PurePoint on studio has unsaved changes.";
    let restarting = reported(UpdatePhase::Restarting, Some("0.2.0"), None);
    // Before the download; when the work began during it; and while the daemon was stopping.
    // The last answer is given first.
    for (answers, requests, daemon) in [
        (vec![Some(why.to_owned())], 0, vec![]),
        (vec![Some(why.to_owned()), None], 2, vec![]),
        (
            vec![Some(why.to_owned()), None, None],
            2,
            vec!["daemon stopped", "daemon started"],
        ),
    ] {
        let server = FeedServer::start("0.2.0", GOOD_SIG);
        let app = app(&server.feed_url(), DEV_PUBKEY);
        let asked = Asked::new(&app, None);
        *lock(&asked.unsaved) = answers;
        let reports = asked.update().await;
        assert_eq!(
            reports.last(),
            Some(&reported(UpdatePhase::Failed, None, Some(why)))
        );
        // Restarting is said only once nothing stands in the way.
        assert_eq!(reports.contains(&restarting), !daemon.is_empty());
        assert_eq!(*lock(&asked.steps), daemon);
        if requests > 0 {
            // The person there can still install it.
            assert!(matches!(
                asked.service.status(),
                UpdaterStatus::ReadyToRestart { .. }
            ));
        }
        assert_eq!(server.requests(), requests);
        assert_eq!(asked.installed(), 0);
    }
}

#[tokio::test]
async fn given_a_bad_signature_or_no_release_key_should_report_why_and_install_nothing() {
    for (key, signature, why) in [
        (
            DEV_PUBKEY,
            FOREIGN_SIG,
            "The update's signature could not be verified, so it was not installed.",
        ),
        (
            PLACEHOLDER_PUBKEY,
            GOOD_SIG,
            "The PurePoint app on that PC is a build that can't update itself.",
        ),
    ] {
        let server = FeedServer::start("0.2.0", signature);
        let app = app(&server.feed_url(), key);
        let asked = Asked::new(&app, None);
        let reports = asked.update().await;
        assert_eq!(
            reports.last(),
            Some(&reported(UpdatePhase::Failed, None, Some(why)))
        );
        assert_eq!(asked.installed(), 0);
    }
}

#[tokio::test]
async fn given_the_person_is_already_downloading_should_join_that_download() {
    // Its first try stalls, so the request arrives while it is under way.
    let server = FeedServer::stalling("0.2.0", GOOD_SIG, 1);
    let app = app(&server.feed_url(), DEV_PUBKEY);
    let asked = Asked::new(&app, None);
    asked
        .service
        .check(|| app_updater_with(app.handle(), STALL))
        .await;
    let (_, reports) = tokio::join!(asked.service.download(), asked.update());
    assert_eq!(server.requests(), 3, "one check, one download tried twice");
    assert_eq!(asked.installed(), 1);
    assert_eq!(
        reports[1],
        reported(UpdatePhase::Installing, Some("0.2.0"), None)
    );
}

#[test]
fn committed_config_carries_the_placeholder_and_the_appcast_feed() {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
    let updater = &config["plugins"]["updater"];
    assert_eq!(updater["pubkey"], PLACEHOLDER_PUBKEY);
    assert_eq!(
        updater["endpoints"],
        serde_json::json!([
            "https://github.com/2witstudios/PurePoint/releases/download/appcast/latest-windows.json"
        ])
    );
    assert_eq!(updater["requireSignedVersion"], true);
    assert!(!is_release_key(PLACEHOLDER_PUBKEY));
    assert!(!is_release_key("  "));
    assert!(is_release_key(DEV_PUBKEY));
}

#[test]
fn given_status_should_serialize_for_the_ui() {
    let json = serde_json::to_value(UpdaterStatus::Downloading {
        version: "0.2.0".into(),
        downloaded: 10,
        total: Some(20),
    })
    .expect("json");
    assert_eq!(
        json,
        serde_json::json!({"state": "downloading", "version": "0.2.0", "downloaded": 10, "total": 20})
    );
    assert_eq!(
        serde_json::to_value(UpdaterStatus::NotConfigured).expect("json"),
        serde_json::json!({"state": "notConfigured"})
    );
    assert_eq!(
        serde_json::to_value(UpdaterStatus::UpToDate {
            current_version: "0.1.0".into()
        })
        .expect("json"),
        serde_json::json!({"state": "upToDate", "currentVersion": "0.1.0"})
    );
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
