//! Browser startup failures, with a stand-in browser (its own test binary:
//! it sets `PU_BROWSER` for the whole process).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use pu_core::protocol::{BrowserOp, Response};
use pu_engine::browser::{BrowserManager, Caller};
use tempfile::TempDir;

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_that_never_answers_should_fail_the_open_and_reap_it_first() {
    let tmp = TempDir::new().unwrap();
    // Closes its DevTools pipe at once but keeps running, like a browser that
    // started and then hung: the open must fail fast, and the process must be
    // gone (reaped, not left exiting) before the open returns, since a retry
    // reuses its profile.
    let pid_file = tmp.path().join("pid");
    let fake = tmp.path().join("fake-browser");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec 3<&- 4>&-\nexec sleep 60\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: the only test in this binary; nothing reads the environment concurrently.
    unsafe { std::env::set_var("PU_BROWSER", &fake) };

    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    for round in 0..2 {
        let open = tokio::time::timeout(
            Duration::from_secs(20),
            manager.handle(
                "/p",
                BrowserOp::Open {
                    url: Some("about:blank".into()),
                },
                Caller::Agent,
            ),
        )
        .await
        .expect("a browser that closed its pipe must fail the open fast");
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
