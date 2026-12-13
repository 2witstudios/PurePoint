//! A token in a project's remote URL never reaches the daemon's logs (D-H21).
//! Its own test binary: tracing caches callsite interest process-wide, so a
//! capture is only reliable with no other test logging alongside it.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{InventoryKind, Request, Response};
use pu_engine::engine::Engine;

const TOKEN: &str = "ghp_LOGTESTSECRET0123456789";

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
}

#[tokio::test]
async fn given_a_token_bearing_remote_should_never_log_the_token() {
    let logs = Captured::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonical().unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            &format!("https://x-access-token:{TOKEN}@github.com/o/r.git"),
        ],
    );
    let engine = Engine::new();
    let mut pushes = engine.subscribe_projects();
    let root = dir.to_string_lossy().into_owned();
    let response = engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );

    // A watched refresh, which logs, and a broken config, whose error must
    // not quote the URL either.
    git(&dir, &["checkout", "-q", "-b", "topic"]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let Response::ProjectsChanged {
            identities: Some(entries),
            ..
        } = engine.project_list().await
        else {
            panic!("no entries");
        };
        if entries[0].identity.current_branch.as_deref() == Some("topic") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no refresh");
        let _ = tokio::time::timeout(Duration::from_millis(500), pushes.recv()).await;
    }
    std::fs::write(
        dir.join(".git/config"),
        format!("[remote \"origin\"\n\turl = https://{TOKEN}@github.com/o/r\n"),
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let Response::ProjectsChanged {
            identities: Some(entries),
            ..
        } = engine.project_list().await
        else {
            panic!("no entries");
        };
        if entries[0].identity.git_identity_error.is_some() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no refresh");
        let _ = tokio::time::timeout(Duration::from_millis(500), pushes.recv()).await;
    }
    let report = engine
        .handle_request(Request::Inventory {
            project_root: None,
            kind: InventoryKind::Projects,
            state: None,
        })
        .await;
    assert!(!serde_json::to_string(&report).unwrap().contains(TOKEN));

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("git identity changed"),
        "logs were captured: {logs}"
    );
    assert!(!logs.contains(TOKEN), "token logged: {logs}");
}
