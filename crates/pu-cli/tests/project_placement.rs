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
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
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
    let output = pu_core::git_env::git()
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
        // D-H29: refused before git ever sees it.
        assert!(
            text.contains("remove the credentials from the URL"),
            "{text}"
        );
        assert!(!text.contains("CLISECRET"), "{text}");
    }
}

// --- Clone (C5) ---

use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn open(socket: &Path, request: &Request) -> BufReader<tokio::net::UnixStream> {
    let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    stream
        .write_all(format!("{}\n", serde_json::to_string(request).unwrap()).as_bytes())
        .await
        .unwrap();
    BufReader::new(stream)
}

async fn next(reader: &mut BufReader<tokio::net::UnixStream>) -> Response {
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        reader.read_line(&mut line),
    )
    .await
    .expect("a reply within 15 s")
    .unwrap();
    assert!(!line.is_empty(), "the daemon closed the stream");
    serde_json::from_str(&line).unwrap()
}

/// A bare repository with one commit, as a `file://` URL.
fn source(tmp: &Path) -> String {
    let work = tmp.join("src-work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("README.md"), "hi\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(tmp, &["clone", "-q", "--bare", "src-work", "src.git"]);
    file_url(&tmp.join("src.git").canonical().unwrap())
}
/// `path` as the `file:///…` URL the daemon reports (forward slashes, and
/// `file:///C:/…` on Windows), so tests compare equal on every platform.
fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_clone_project_over_ipc_should_stream_progress_then_the_result() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let url = source(tmp.path());
    let dest = tmp.path().join("clones").join("src");

    let mut stream = open(
        &daemon.socket,
        &Request::CloneProject {
            request_id: "r-1".into(),
            remote_url: url.clone(),
            dest_dir: dest.to_string_lossy().into_owned(),
        },
    )
    .await;
    let mut progress = 0;
    let result = loop {
        match next(&mut stream).await {
            Response::CloneProgress { request_id, .. } => {
                assert_eq!(request_id, "r-1");
                progress += 1;
            }
            other => break other,
        }
    };

    assert!(progress > 0);
    let Response::CloneProjectResult {
        request_id,
        project_root,
        identity,
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(request_id, "r-1");
    assert_eq!(identity.remote_url.as_deref(), Some(url.as_str()));
    // A late cancel is still Ok, and the clone stays registered.
    let mut cancel = open(
        &daemon.socket,
        &Request::CancelClone {
            request_id: "r-1".into(),
        },
    )
    .await;
    assert!(matches!(next(&mut cancel).await, Response::Ok));
    let output = pu(&daemon.socket, tmp.path(), &["projects", "list", "--json"]).await;
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(list["projects"][0]["project_root"], project_root.as_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_cancel_clone_over_ipc_should_answer_ok_and_end_the_clone_stream_cancelled() {
    // Rev 2.1: CancelClone answers Ok at once and is idempotent; the clone's
    // own stream then ends with CANCELLED and nothing is left behind.
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "git://127.0.0.1:{}/r.git",
        listener.local_addr().unwrap().port()
    );
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let dest = tmp.path().join("slow").join("r");
    let mut clone = open(
        &daemon.socket,
        &Request::CloneProject {
            request_id: "r-2".into(),
            remote_url: url,
            dest_dir: dest.to_string_lossy().into_owned(),
        },
    )
    .await;
    assert!(matches!(
        next(&mut clone).await,
        Response::CloneProgress { .. }
    ));

    let started = std::time::Instant::now();
    let mut cancel = open(
        &daemon.socket,
        &Request::CancelClone {
            request_id: "r-2".into(),
        },
    )
    .await;
    let reply = next(&mut cancel).await;
    let answered_in = started.elapsed();
    let ended = loop {
        match next(&mut clone).await {
            Response::CloneProgress { .. } => continue,
            other => break other,
        }
    };

    assert!(matches!(reply, Response::Ok), "{reply:?}");
    assert!(
        answered_in < std::time::Duration::from_secs(2),
        "{answered_in:?}"
    );
    assert!(
        matches!(&ended, Response::Error { code, .. } if code == "CANCELLED"),
        "{ended:?}"
    );
    assert!(!tmp.path().join("slow").exists());
    for id in ["r-2", "unknown"] {
        let mut again = open(
            &daemon.socket,
            &Request::CancelClone {
                request_id: id.into(),
            },
        )
        .await;
        assert!(matches!(next(&mut again).await, Response::Ok));
    }
    silent.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_pu_projects_clone_should_print_the_project_id_and_register_the_clone() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let url = source(tmp.path());
    let dest = tmp.path().join("work").join("src");

    let output = pu(
        &daemon.socket,
        tmp.path(),
        &["projects", "clone", &url, &dest.to_string_lossy()],
    )
    .await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert!(id.starts_with("l-") || id.starts_with("p-"), "{id:?}");
    assert!(dest.join("README.md").exists());
    let list = pu(&daemon.socket, tmp.path(), &["projects", "list", "--json"]).await;
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list["projects"][0]["project_id"], id.as_str());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_pu_projects_clone_into_a_non_empty_folder_should_fail_with_dest_exists() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let url = source(tmp.path());
    let dest = tmp.path().join("busy");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("x"), "x").unwrap();

    let output = pu(
        &daemon.socket,
        tmp.path(),
        &["projects", "clone", &url, &dest.to_string_lossy(), "--json"],
    )
    .await;

    assert!(!output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("DEST_EXISTS"), "{text}");
}

// --- Fetch-first spawn (C6) ---

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_pu_spawn_fetch_with_a_dead_remote_should_fail_and_offer_the_local_base() {
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let url = source(tmp.path());
    git(tmp.path(), &["clone", "-q", &url, "app"]);
    let root = tmp.path().join("app").canonical().unwrap();
    let init = pu(&daemon.socket, &root, &["init", "--json"]).await;
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let local = git(&root, &["rev-parse", "main"]);
    std::fs::remove_dir_all(tmp.path().join("src.git")).unwrap();

    let output = pu(
        &daemon.socket,
        &root,
        &[
            "spawn",
            "--fetch",
            "--name",
            "fetchy",
            "--base",
            "main",
            "--terminal",
            "--command",
            "true",
        ],
    )
    .await;

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not fetch main"), "{stderr}");
    assert!(
        stderr.contains("--allow-local-base") && stderr.contains(&local),
        "{stderr}"
    );
    let manifest = pu_core::manifest::read_manifest(&root).unwrap();
    assert!(manifest.worktrees.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_line_on_the_clone_stream_a_later_hang_up_should_still_cancel_the_clone() {
    // Gate code review #8: a client line must not stop the daemon watching
    // for the hang-up that cancels the clone.
    use tokio::io::AsyncWriteExt as _;
    let tmp = tempfile::TempDir::new().unwrap();
    let daemon = daemon(tmp.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "git://127.0.0.1:{}/r.git",
        listener.local_addr().unwrap().port()
    );
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let dest = tmp.path().join("hangup").join("r");
    let mut clone = open(
        &daemon.socket,
        &Request::CloneProject {
            request_id: "r-8".into(),
            remote_url: url,
            dest_dir: dest.to_string_lossy().into_owned(),
        },
    )
    .await;
    assert!(matches!(
        next(&mut clone).await,
        Response::CloneProgress { .. }
    ));
    assert!(dest.exists(), "the clone is running");

    clone
        .get_mut()
        .write_all(b"{\"type\":\"health\"}\n")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    drop(clone);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while tmp.path().join("hangup").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the hang-up never cancelled the clone"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    silent.abort();
}
