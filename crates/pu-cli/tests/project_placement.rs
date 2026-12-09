//! `pu projects publish` (and later clone) end to end, against an in-process
//! daemon on its own socket and local bare repositories as remotes.
// Talks to the daemon over its Unix socket.
#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use std::path::{Path, PathBuf};

struct Daemon {
    socket: PathBuf,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn daemon(tmp: &Path) -> Daemon {
    let socket = tmp.join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });
    Daemon { socket, handle }
}

async fn pu(socket: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"))
        .arg("--socket")
        .arg(socket)
        .args(args)
        .current_dir(cwd)
        .env_remove("PU_PROJECT_ROOT")
        .env_remove("PU_AGENT_ID")
        .output()
        .await
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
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
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A project with one commit on `main` and no remote, registered with `pu init`.
async fn local_project(socket: &Path, tmp: &Path) -> PathBuf {
    let dir = tmp.join("app");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let output = pu(socket, &dir, &["init", "--json"]).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    dir.canonical().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_local_project_pu_projects_publish_push_should_publish_and_report_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let root = local_project(&daemon.socket, tmp.path()).await;
    git(tmp.path(), &["init", "-q", "--bare", "remote.git"]);
    let bare = tmp.path().join("remote.git").canonical().unwrap();
    let url = bare.to_string_lossy().into_owned();

    let output = pu(
        &daemon.socket,
        &root,
        &["projects", "publish", &url, "--push", "--json"],
    )
    .await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["type"], "publish_project_result");
    assert_eq!(result["project_root"], root.to_string_lossy().as_ref());
    assert_eq!(result["identity"]["remote_url"], url.as_str());
    assert_eq!(result["pushed_branch"], "main");
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&root, &["rev-parse", "HEAD"])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_second_publish_the_cli_should_fail_with_remote_exists_in_words() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let root = local_project(&daemon.socket, tmp.path()).await;
    git(tmp.path(), &["init", "-q", "--bare", "remote.git"]);
    let url = tmp.path().join("remote.git").to_string_lossy().into_owned();
    let first = pu(
        &daemon.socket,
        &root,
        &["projects", "publish", &url, "--name", "up"],
    )
    .await;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(String::from_utf8_lossy(&first.stdout).contains("Published"));

    let second = pu(
        &daemon.socket,
        &root,
        &["projects", "publish", &url, "--name", "up"],
    )
    .await;

    assert!(!second.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        text.contains("REMOTE_EXISTS") || text.contains("already has a remote"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_tokened_remote_that_fails_the_cli_should_never_print_the_token() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let root = local_project(&daemon.socket, tmp.path()).await;
    let url = "https://user:ghp_CLISECRET77@127.0.0.1:9/o/r.git";

    for json in [false, true] {
        let mut args = vec!["projects", "publish", url];
        if json {
            args.push("--json");
        }
        let output = pu(&daemon.socket, &root, &args).await;
        assert!(!output.status.success());
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("INVALID_REMOTE") || text.contains("127.0.0.1"),
            "{text}"
        );
        assert!(!text.contains("CLISECRET"), "{text}");
    }
}
