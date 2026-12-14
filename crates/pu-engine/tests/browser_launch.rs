//! Browser startup failures, with a stand-in browser (its own test binary:
//! it sets `PU_BROWSER` for the whole process, so its tests take turns).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use pu_core::protocol::{BrowserOp, Response};
use pu_engine::browser::{BrowserManager, Caller};
use tempfile::TempDir;

/// `PU_BROWSER` is process-wide: one test at a time points it at its stand-in.
static BROWSER_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A stand-in browser that records its pid, then closes its DevTools pipe but keeps
/// running, like a browser that started and then hung.
fn hung_browser(dir: &std::path::Path) -> std::path::PathBuf {
    let pid_file = dir.join("pid");
    let fake = dir.join("fake-browser");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec 3<&- 4>&-\nexec sleep 60\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: tests here hold BROWSER_ENV; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("PU_BROWSER", &fake) };
    pid_file
}

async fn open(manager: &BrowserManager) -> Response {
    tokio::time::timeout(
        Duration::from_secs(20),
        manager.handle(
            "/p",
            BrowserOp::Open {
                url: Some("about:blank".into()),
                opener: None,
            },
            Caller::Agent,
        ),
    )
    .await
    .expect("a browser that closed its pipe must fail the open fast")
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_that_never_answers_should_fail_the_open_and_reap_it_first() {
    let _env = BROWSER_ENV.lock().await;
    let tmp = TempDir::new().unwrap();
    // The open must fail fast, and the process must be gone (reaped, not left
    // exiting) before the open returns, since a retry reuses its profile.
    let pid_file = hung_browser(tmp.path());
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    for round in 0..2 {
        let open = open(&manager).await;
        assert!(
            matches!(&open, Response::Error { code, .. } if code == "BROWSER_LAUNCH_FAILED"),
            "round {round}: {open:?}"
        );
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            !alive(pid),
            "round {round}: the failed browser {pid} still exists"
        );
        std::fs::remove_file(&pid_file).unwrap();
    }
    assert!(matches!(
        manager.handle("/p", BrowserOp::List, Caller::Agent).await,
        Response::BrowserTabs { tabs } if tabs.is_empty()
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_failed_browser_whose_exit_is_not_confirmed_should_not_relaunch_on_its_profile() {
    let _env = BROWSER_ENV.lock().await;
    let tmp = TempDir::new().unwrap();
    let pid_file = hung_browser(tmp.path());
    let base = tmp.path().join("browser");
    // A zero exit wait never confirms an exit: a browser that will not go away.
    let manager = BrowserManager::new(Some(base.clone())).with_exit_wait(Duration::ZERO);

    let first = open(&manager).await;
    assert!(
        matches!(&first, Response::Error { code, .. } if code == "BROWSER_LAUNCH_FAILED"),
        "{first:?}"
    );
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // Still owned (not reaped): the daemon keeps the child until its exit is confirmed.
    assert!(alive(pid), "the unconfirmed browser {pid} was let go");
    std::fs::remove_file(&pid_file).unwrap();

    // The profile's locks belong to that process: a retry must neither remove them
    // nor start a second browser on the profile.
    let profile = base
        .join("profiles")
        .join(pu_engine::browser::launch::profile_key("/p"));
    let lock = profile.join("SingletonLock");
    std::fs::write(&lock, "held").unwrap();
    let retry = open(&manager).await;
    assert!(
        matches!(&retry, Response::Error { code, message, .. } if code == "BROWSER_LAUNCH_FAILED" && message.contains("has not exited yet")),
        "{retry:?}"
    );
    assert!(
        lock.exists(),
        "the retry removed the old browser's profile lock"
    );
    assert!(
        !pid_file.exists(),
        "the retry started another browser on the profile"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_another_daemon_owns_the_profile_should_refuse_to_touch_it() {
    let _env = BROWSER_ENV.lock().await;
    let tmp = TempDir::new().unwrap();
    hung_browser(tmp.path());
    let base = tmp.path().join("browser");
    // Two daemons (different sockets) sharing one `~/.pu/browser`.
    let first = BrowserManager::new(Some(base.clone()));
    let second = BrowserManager::new(Some(base.clone()));
    // The first takes the profile (its stand-in browser then fails to answer).
    let opened = open(&first).await;
    assert!(
        matches!(&opened, Response::Error { code, .. } if code == "BROWSER_LAUNCH_FAILED"),
        "{opened:?}"
    );
    let lock = base
        .join("profiles")
        .join(pu_engine::browser::launch::profile_key("/p"))
        .join("SingletonLock");
    std::fs::write(&lock, "first daemon's browser").unwrap();
    // The second is refused before it removes the first's singleton files.
    let refused = open(&second).await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_PROFILE_IN_USE"),
        "{refused:?}"
    );
    assert!(lock.exists());
    // Once the first daemon is gone the profile is free again.
    first.shutdown().await;
    let retried = open(&second).await;
    assert!(
        matches!(&retried, Response::Error { code, .. } if code == "BROWSER_LAUNCH_FAILED"),
        "{retried:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_shutdown_cannot_confirm_a_browser_exit_should_keep_its_profile_locked() {
    let _env = BROWSER_ENV.lock().await;
    let tmp = TempDir::new().unwrap();
    let pid_file = hung_browser(tmp.path());
    let base = tmp.path().join("browser");
    // A zero exit wait never confirms an exit: a browser that will not go away.
    let first = BrowserManager::new(Some(base.clone())).with_exit_wait(Duration::ZERO);
    let second = BrowserManager::new(Some(base.clone()));
    let opened = open(&first).await;
    assert!(
        matches!(&opened, Response::Error { code, .. } if code == "BROWSER_LAUNCH_FAILED"),
        "{opened:?}"
    );
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    std::fs::remove_file(&pid_file).unwrap();

    // Shutdown cannot confirm that browser is gone, so the profile stays locked:
    // another daemon must not clear the singleton files of a browser that may live.
    first.shutdown().await;
    assert!(alive(pid), "the unconfirmed browser {pid} was let go");
    let refused = open(&second).await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_PROFILE_IN_USE"),
        "{refused:?}"
    );
    assert!(
        !pid_file.exists(),
        "a second browser started on the profile"
    );

    // Once the first daemon is really gone (its child killed, its lock released by
    // the kernel), the profile is free again.
    drop(first);
    let retried = open(&second).await;
    assert!(
        matches!(&retried, Response::Error { code, .. } if code == "BROWSER_LAUNCH_FAILED"),
        "{retried:?}"
    );
    second.shutdown().await;
}
