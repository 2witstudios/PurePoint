//! Publishing against local bare repositories standing in for the remote.

use super::*;
use pu_core::protocol::{Request, Response};
use std::path::PathBuf;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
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
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A registered repository with one commit on `main` and no remote, and an
/// empty bare repository beside it to publish to.
async fn setup(tmp: &tempfile::TempDir, engine: &Engine) -> (String, PathBuf) {
    use pu_core::canon::CanonicalPath as _;
    let dir = tmp.path().join("app");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let bare = tmp.path().join("remote.git");
    git(tmp.path(), &["init", "-q", "--bare", "remote.git"]);
    let root = dir.canonical().unwrap().to_string_lossy().into_owned();
    let response = engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );
    (root, bare.canonical().unwrap())
}

fn publish(root: &str, url: &str, push: bool) -> Request {
    Request::PublishProject {
        project_root: root.into(),
        remote_url: url.into(),
        remote_name: None,
        push,
    }
}

fn error_code(response: &Response) -> &str {
    match response {
        Response::Error { code, .. } => code,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn given_a_local_only_project_publishing_with_push_should_add_origin_push_and_report_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare) = setup(&tmp, &engine).await;
    let before = engine.git_identity(&root).await;
    assert!(before.project_id.as_deref().unwrap().starts_with("l-"));
    let mut changed = engine.subscribe_projects();
    let url = bare.to_string_lossy().into_owned();

    let response = engine.handle_request(publish(&root, &url, true)).await;

    let Response::PublishProjectResult {
        project_root,
        identity,
        pushed_branch,
    } = response
    else {
        panic!("{response:?}")
    };
    assert_eq!(project_root, root);
    assert_eq!(pushed_branch.as_deref(), Some("main"));
    // A local-path remote keeps a local ID (D-H16), but a new one: the
    // checkout now groups by its remote.
    assert_ne!(identity.project_id, before.project_id, "{identity:?}");
    assert!(identity.remote_key.is_some(), "{identity:?}");
    assert_eq!(identity.remote_url.as_deref(), Some(url.as_str()));
    assert_eq!(identity.default_branch.as_deref(), Some("main"));
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(Path::new(&root), &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git(Path::new(&root), &["config", "branch.main.remote"]),
        "origin"
    );
    // Pushed, within the daemon's one-a-second coalescing (MESH-ISSUE.25):
    // setup's registration push was moments ago.
    tokio::time::timeout(std::time::Duration::from_secs(2), changed.recv())
        .await
        .expect("the project list is pushed")
        .unwrap();
    // The cache now holds the published identity, as clients will read it.
    assert_eq!(engine.git_identity(&root).await, identity);
}

#[tokio::test]
async fn given_publish_without_push_should_add_the_remote_only() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare) = setup(&tmp, &engine).await;
    let url = bare.to_string_lossy().into_owned();

    let response = engine
        .handle_request(Request::PublishProject {
            project_root: root.clone(),
            remote_url: url.clone(),
            remote_name: Some("upstream".into()),
            push: false,
        })
        .await;

    assert!(
        matches!(response, Response::PublishProjectResult { pushed_branch: None, ref identity, .. }
            if identity.remote_url.as_deref() == Some(url.as_str())),
        "{response:?}"
    );
    assert_eq!(git(Path::new(&root), &["remote"]), "upstream");
    assert_eq!(git(&bare, &["for-each-ref"]), "", "nothing pushed");
}

#[tokio::test]
async fn given_an_existing_remote_of_that_name_should_refuse_with_remote_exists() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare) = setup(&tmp, &engine).await;
    git(
        Path::new(&root),
        &["remote", "add", "origin", "https://example.com/o/r.git"],
    );

    let response = engine
        .handle_request(publish(&root, &bare.to_string_lossy(), false))
        .await;

    assert_eq!(error_code(&response), pu_core::protocol::REMOTE_EXISTS);
    assert_eq!(
        git(Path::new(&root), &["remote", "get-url", "origin"]),
        "https://example.com/o/r.git"
    );
}

#[tokio::test]
async fn given_an_unreadable_remote_should_refuse_with_invalid_remote_and_add_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _) = setup(&tmp, &engine).await;
    let missing = tmp
        .path()
        .join("missing.git")
        .to_string_lossy()
        .into_owned();

    let response = engine.handle_request(publish(&root, &missing, true)).await;

    assert_eq!(error_code(&response), pu_core::protocol::INVALID_REMOTE);
    assert_eq!(git(Path::new(&root), &["remote"]), "");
}

#[tokio::test]
async fn given_command_or_option_urls_should_refuse_them_without_running_them() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _) = setup(&tmp, &engine).await;
    let marker = tmp.path().join("ran");
    for url in [
        format!("ext::sh -c touch% {}", marker.display()),
        "--upload-pack=touch /tmp/x".to_owned(),
        String::new(),
    ] {
        let response = engine.handle_request(publish(&root, &url, false)).await;
        assert_eq!(
            error_code(&response),
            pu_core::protocol::INVALID_REMOTE,
            "{url}"
        );
    }
    assert!(!marker.exists());
    assert_eq!(git(Path::new(&root), &["remote"]), "");
}

#[tokio::test]
async fn given_an_invalid_remote_name_should_refuse_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare) = setup(&tmp, &engine).await;
    for name in ["-f", "", "a..b", "a b"] {
        let response = engine
            .handle_request(Request::PublishProject {
                project_root: root.clone(),
                remote_url: bare.to_string_lossy().into_owned(),
                remote_name: Some(name.into()),
                push: false,
            })
            .await;
        assert_eq!(error_code(&response), "INVALID_ARGUMENT", "{name:?}");
    }
}

#[tokio::test]
async fn given_a_detached_head_publish_with_push_should_fail_before_adding_the_remote() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare) = setup(&tmp, &engine).await;
    git(Path::new(&root), &["checkout", "-q", "--detach"]);

    let response = engine
        .handle_request(publish(&root, &bare.to_string_lossy(), true))
        .await;

    assert_eq!(error_code(&response), pu_core::protocol::PUSH_FAILED);
    assert_eq!(git(Path::new(&root), &["remote"]), "");
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_remote_that_rejects_the_push_should_keep_the_remote_and_report_push_failed() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare) = setup(&tmp, &engine).await;
    let hook = bare.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho rejected by policy >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let response = engine
        .handle_request(publish(&root, &bare.to_string_lossy(), true))
        .await;

    let Response::Error { code, message } = &response else {
        panic!("{response:?}")
    };
    assert_eq!(code, pu_core::protocol::PUSH_FAILED);
    assert!(message.contains("rejected by policy"), "{message}");
    assert_eq!(git(Path::new(&root), &["remote"]), "origin");
    let identity = engine.git_identity(&root).await;
    assert!(identity.remote_key.is_some(), "{identity:?}");
}

#[tokio::test]
async fn given_an_unregistered_root_should_refuse_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (_, bare) = setup(&tmp, &engine).await;
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q"]);

    let response = engine
        .handle_request(publish(
            &other.to_string_lossy(),
            &bare.to_string_lossy(),
            false,
        ))
        .await;

    assert!(matches!(response, Response::Error { .. }), "{response:?}");
    assert_eq!(git(&other, &["remote"]), "");
}

// --- Clone (C5) ---

/// `path` as the `file:///…` URL the daemon reports (forward slashes, and
/// `file:///C:/…` on Windows), so tests compare equal on every platform.
fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

/// A bare repository with one commit on `main`, as a `file://` URL so git
/// uses its transport (and reports progress) rather than a local copy.
fn source_repo(tmp: &Path) -> (PathBuf, String) {
    use pu_core::canon::CanonicalPath as _;
    let work = tmp.join("source-work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("README.md"), "hello\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(tmp, &["clone", "-q", "--bare", "source-work", "source.git"]);
    let bare = tmp.join("source.git").canonical().unwrap();
    let url = file_url(&bare);
    (bare, url)
}

/// A git daemon stand-in that accepts connections and never answers, so a
/// clone from it waits until it is cancelled.
async fn silent_git_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    (format!("git://127.0.0.1:{port}/repo.git"), handle)
}

fn clone_request(id: &str, url: &str, dest: &Path) -> Request {
    Request::CloneProject {
        request_id: id.into(),
        remote_url: url.into(),
        dest_dir: dest.to_string_lossy().into_owned(),
    }
}

#[tokio::test]
async fn given_a_remote_clone_project_should_clone_register_and_report_progress() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (_, url) = source_repo(tmp.path());
    let dest = tmp.path().join("code").join("source");
    let (sink, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let mut changed = engine.subscribe_projects();

    let response = engine
        .clone_project(
            &Principal::Local,
            "c1",
            &url,
            &dest.to_string_lossy(),
            Some(sink),
        )
        .await;

    let Response::CloneProjectResult {
        request_id,
        project_root,
        identity,
    } = response
    else {
        panic!("{response:?}")
    };
    assert_eq!(request_id, "c1");
    assert!(Path::new(&project_root).join("README.md").exists());
    assert!(engine.registered_projects().contains(&project_root));
    assert_eq!(identity.remote_url.as_deref(), Some(url.as_str()));
    assert_eq!(identity.default_branch.as_deref(), Some("main"));
    assert!(changed.try_recv().is_ok(), "the project list is pushed");
    let mut phases = Vec::new();
    while let Ok(update) = updates.try_recv() {
        let Response::CloneProgress {
            request_id,
            phase,
            percent,
        } = update
        else {
            panic!("{update:?}")
        };
        assert_eq!(request_id, "c1");
        assert!(percent.is_none_or(|p| p <= 100));
        phases.push(phase);
    }
    assert_eq!(
        phases.first(),
        Some(&pu_core::protocol::ClonePhase::Connecting)
    );
}

#[tokio::test]
async fn given_a_clone_its_project_id_matches_other_checkouts_of_the_same_remote() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (_, url) = source_repo(tmp.path());
    // The same repository already checked out here, with origin = the URL.
    let (root, _) = setup(&tmp, &engine).await;
    git(Path::new(&root), &["remote", "add", "origin", &url]);
    let existing = engine.refresh_identity_after_change(&root).await.project_id;

    let response = engine
        .handle_request(clone_request("c2", &url, &tmp.path().join("again")))
        .await;

    let Response::CloneProjectResult { identity, .. } = response else {
        panic!("{response:?}")
    };
    assert!(existing.is_some());
    assert_eq!(identity.project_id, existing);
}

#[tokio::test]
async fn given_a_non_empty_destination_should_refuse_with_dest_exists_and_keep_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (_, url) = source_repo(tmp.path());
    let dest = tmp.path().join("taken");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("keep.txt"), "mine").unwrap();

    let response = engine
        .handle_request(clone_request("c3", &url, &dest))
        .await;

    assert_eq!(error_code(&response), pu_core::protocol::DEST_EXISTS);
    assert_eq!(
        std::fs::read_to_string(dest.join("keep.txt")).unwrap(),
        "mine"
    );
}

#[tokio::test]
async fn given_a_failed_clone_should_remove_only_what_it_created_and_register_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let missing = file_url(&tmp.path().join("missing.git"));
    let created = tmp.path().join("new-parent");
    let given = tmp.path().join("given-empty");
    std::fs::create_dir_all(&given).unwrap();

    let fresh = engine
        .handle_request(clone_request("c4", &missing, &created.join("child")))
        .await;
    let into_empty = engine
        .handle_request(clone_request("c5", &missing, &given))
        .await;

    assert!(matches!(fresh, Response::Error { .. }), "{fresh:?}");
    assert!(
        matches!(into_empty, Response::Error { .. }),
        "{into_empty:?}"
    );
    assert!(!created.exists(), "the folders this clone made are gone");
    assert!(given.is_dir(), "a folder it was given stays");
    assert_eq!(std::fs::read_dir(&given).unwrap().count(), 0);
    assert!(engine.registered_projects().is_empty());
}

#[tokio::test]
async fn given_cancel_clone_should_answer_ok_at_once_end_the_clone_cancelled_and_clean_up() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = std::sync::Arc::new(Engine::new());
    let (url, server) = silent_git_server().await;
    let dest = tmp.path().join("slow").join("repo");
    let (sink, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let clone = tokio::spawn({
        let engine = engine.clone();
        let dest = dest.clone();
        async move {
            engine
                .clone_project(
                    &Principal::Local,
                    "c7",
                    &url,
                    &dest.to_string_lossy(),
                    Some(sink),
                )
                .await
        }
    });
    // The clone has started once it reports its first phase.
    assert!(updates.recv().await.is_some());

    let cancel = engine
        .handle_request(Request::CancelClone {
            request_id: "c7".into(),
        })
        .await;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), clone)
        .await
        .expect("the clone ends after a cancel")
        .unwrap();

    assert!(matches!(cancel, Response::Ok), "{cancel:?}");
    assert_eq!(error_code(&ended), pu_core::protocol::CANCELLED);
    assert!(!tmp.path().join("slow").exists());
    assert!(engine.registered_projects().is_empty());
    // Idempotent: again, and for an ID never seen.
    for id in ["c7", "never-started"] {
        let again = engine
            .handle_request(Request::CancelClone {
                request_id: id.into(),
            })
            .await;
        assert!(matches!(again, Response::Ok), "{again:?}");
    }
    server.abort();
}

#[tokio::test]
async fn given_a_finished_clone_a_late_cancel_is_ok_and_the_result_stands() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (_, url) = source_repo(tmp.path());

    let done = engine
        .handle_request(clone_request("c8", &url, &tmp.path().join("done")))
        .await;
    let cancel = engine
        .handle_request(Request::CancelClone {
            request_id: "c8".into(),
        })
        .await;

    let Response::CloneProjectResult { project_root, .. } = done else {
        panic!("{done:?}")
    };
    assert!(matches!(cancel, Response::Ok), "{cancel:?}");
    assert!(engine.registered_projects().contains(&project_root));
    assert!(Path::new(&project_root).join("README.md").exists());
}

#[tokio::test]
async fn given_a_request_id_already_running_a_second_clone_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = std::sync::Arc::new(Engine::new());
    let (url, server) = silent_git_server().await;
    let (sink, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let first = tokio::spawn({
        let engine = engine.clone();
        let dest = tmp.path().join("one");
        let url = url.clone();
        async move {
            engine
                .clone_project(
                    &Principal::Local,
                    "same",
                    &url,
                    &dest.to_string_lossy(),
                    Some(sink),
                )
                .await
        }
    });
    assert!(updates.recv().await.is_some());

    let second = engine
        .handle_request(clone_request("same", &url, &tmp.path().join("two")))
        .await;

    assert_eq!(error_code(&second), "INVALID_ARGUMENT");
    assert!(!tmp.path().join("two").exists());
    engine.cancel_clone_by_id(&Principal::Local, "same");
    assert_eq!(
        error_code(&first.await.unwrap()),
        pu_core::protocol::CANCELLED
    );
    server.abort();
}

fn peer(member: &str) -> Principal {
    Principal::Peer(crate::principal::PeerContext {
        machine_id: member.into(),
        grants: ["cancel_clone".to_string(), "clone_project".to_string()].into(),
    })
}

/// MESH-ISSUE.18 (C5 Rev 2.1.2): a clone in flight is cancelled only by the
/// principal that started it or by this computer's owner. Another peer,
/// even with the cancel_clone grant, gets `not_granted` and the clone keeps
/// running, by request and by a hang-up alike. An unknown ID stays `Ok`.
#[tokio::test]
async fn given_a_clone_started_by_one_peer_should_be_cancelled_only_by_it_or_the_owner() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = std::sync::Arc::new(Engine::new());
    let (url, server) = silent_git_server().await;
    let start = |id: &'static str, by: Principal| {
        let (sink, updates) = tokio::sync::mpsc::unbounded_channel();
        let engine = engine.clone();
        let dest = tmp.path().join(id);
        let url = url.clone();
        let clone = tokio::spawn(async move {
            engine
                .clone_project(&by, id, &url, &dest.to_string_lossy(), Some(sink))
                .await
        });
        (clone, updates)
    };
    let cancel = |by: Principal, id: &'static str| {
        let engine = engine.clone();
        async move {
            engine
                .handle_request_as(
                    &by,
                    Request::CancelClone {
                        request_id: id.into(),
                    },
                )
                .await
        }
    };

    // A peer's clone: another peer is refused, by request and by hang-up.
    let (mine, mut updates) = start("p-a", peer("m-a"));
    assert!(updates.recv().await.is_some());
    let foreign = cancel(peer("m-b"), "p-a").await;
    assert!(
        matches!(&foreign, Response::Error { code, .. } if code == crate::principal::NOT_GRANTED),
        "{foreign:?}"
    );
    engine.cancel_clone_by_id(&peer("m-b"), "p-a");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !mine.is_finished(),
        "a foreign cancel must not stop the clone"
    );
    // Its starter cancels it.
    assert!(matches!(cancel(peer("m-a"), "p-a").await, Response::Ok));
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), mine)
        .await
        .expect("the starter's cancel ends the clone")
        .unwrap();
    assert_eq!(error_code(&ended), pu_core::protocol::CANCELLED);

    // The owner (local) cancels a peer's clone; the starter's hang-up does too.
    let (owned, mut updates) = start("p-b", peer("m-a"));
    assert!(updates.recv().await.is_some());
    assert!(matches!(
        cancel(Principal::Local, "p-b").await,
        Response::Ok
    ));
    let ended = owned.await.unwrap();
    assert_eq!(error_code(&ended), pu_core::protocol::CANCELLED);
    let (hung_up, mut updates) = start("p-c", peer("m-a"));
    assert!(updates.recv().await.is_some());
    engine.cancel_clone_by_id(&peer("m-a"), "p-c");
    let ended = hung_up.await.unwrap();
    assert_eq!(error_code(&ended), pu_core::protocol::CANCELLED);

    // A local clone is not a peer's to cancel.
    let (local, mut updates) = start("p-d", Principal::Local);
    assert!(updates.recv().await.is_some());
    let refused = cancel(peer("m-a"), "p-d").await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == crate::principal::NOT_GRANTED),
        "{refused:?}"
    );
    engine.cancel_clone_by_id(&Principal::Local, "p-d");
    assert_eq!(
        error_code(&local.await.unwrap()),
        pu_core::protocol::CANCELLED
    );

    // Unknown or finished: Ok for anyone (idempotent).
    for id in ["p-a", "never-started"] {
        assert!(matches!(cancel(peer("m-b"), id).await, Response::Ok));
    }
    server.abort();
}

#[tokio::test]
async fn given_suggest_clone_dir_should_go_beside_the_last_registered_project_else_home() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let url = "git@github.com:owner/widgets.git";

    let before = engine
        .handle_request(Request::SuggestCloneDir {
            remote_url: url.into(),
        })
        .await;
    let (root, _) = setup(&tmp, &engine).await;
    let after = engine
        .handle_request(Request::SuggestCloneDir {
            remote_url: url.into(),
        })
        .await;
    let invalid = engine
        .handle_request(Request::SuggestCloneDir {
            remote_url: "https://github.com/".into(),
        })
        .await;

    let home = pu_core::paths::home_dir().unwrap();
    assert!(
        matches!(&before, Response::SuggestedCloneDir { path } if Path::new(path) == home.join("widgets")),
        "{before:?}"
    );
    let parent = Path::new(&root).parent().unwrap();
    assert!(
        matches!(&after, Response::SuggestedCloneDir { path } if Path::new(path) == parent.join("widgets")),
        "{after:?}"
    );
    assert!(matches!(invalid, Response::Error { .. }), "{invalid:?}");
}

#[test]
fn given_git_clone_stderr_the_parser_reports_each_phase_once_per_change() {
    let mut parser = ProgressParser::default();
    let stderr = b"Cloning into 'r'...\nremote: Enumerating objects: 5, done.\nReceiving objects:  10% (1/10)\rReceiving objects:  10% (1/10)\rReceiving objects: 100% (10/10), done.\nResolving deltas:  50% (1/2)\rResolving deltas: 100% (2/2), done.\nUpdating files: 100% (3/3), done.\nfatal: something broke\n";
    let changes = parser.feed(stderr);
    use pu_core::protocol::ClonePhase::*;
    assert_eq!(
        changes,
        vec![
            (Connecting, None),
            (Receiving, Some(10)),
            (Receiving, Some(100)),
            (Resolving, Some(50)),
            (Resolving, Some(100)),
            (Checkout, Some(100)),
        ]
    );
    assert_eq!(parser.message(), "fatal: something broke");
}

#[test]
fn given_git_failure_messages_should_map_to_the_contract_codes() {
    use pu_core::protocol::*;
    for (message, code) in [
        (
            "fatal: Authentication failed for 'https://h/r.git/'",
            AUTH_FAILED,
        ),
        ("git@h: Permission denied (publickey).", AUTH_FAILED),
        (
            "fatal: could not read Username for 'https://h': terminal prompts disabled",
            AUTH_FAILED,
        ),
        ("Host key verification failed.", HOST_KEY),
        ("fatal: write error: No space left on device", NO_SPACE),
        (
            "fatal: unable to access 'https://h/': Could not resolve host: h",
            NETWORK,
        ),
        ("fatal: unable to connect to h: Connection refused", NETWORK),
    ] {
        assert_eq!(classify_clone_failure(message), code, "{message}");
    }
}

// --- Fetch-first worktrees (C6, Rev 2.1) ---

/// A registered checkout cloned from a bare remote, plus a second clone that
/// pushes a commit the first has not fetched. Returns (root, bare, new tip).
async fn behind_remote(tmp: &tempfile::TempDir, engine: &Engine) -> (String, PathBuf, String) {
    use pu_core::canon::CanonicalPath as _;
    let (bare, url) = source_repo(tmp.path());
    git(tmp.path(), &["clone", "-q", &url, "app"]);
    let root = tmp
        .path()
        .join("app")
        .canonical()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let response = engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );
    git(tmp.path(), &["clone", "-q", &url, "other"]);
    let other = tmp.path().join("other");
    git(&other, &["commit", "-q", "--allow-empty", "-m", "newer"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let tip = git(&other, &["rev-parse", "HEAD"]);
    (root, bare, tip)
}

fn create(root: &str, name: &str, fetch_base: bool, allow_local_base: bool) -> Request {
    Request::CreateWorktree {
        project_root: root.into(),
        name: Some(name.into()),
        base: Some("main".into()),
        fetch_base,
        allow_local_base,
    }
}

fn worktree_head(root: &str, id: &str) -> String {
    let manifest = pu_core::manifest::read_manifest(Path::new(root)).unwrap();
    git(
        Path::new(&manifest.worktrees[id].path),
        &["rev-parse", "HEAD"],
    )
}

fn worktree_count(root: &str) -> usize {
    pu_core::manifest::read_manifest(Path::new(root))
        .unwrap()
        .worktrees
        .len()
}

#[tokio::test]
async fn given_fetch_base_a_new_worktree_should_start_at_the_remote_tip_not_the_stale_local_one() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _, tip) = behind_remote(&tmp, &engine).await;
    let local = git(Path::new(&root), &["rev-parse", "main"]);
    assert_ne!(local, tip);

    let fetched = engine
        .handle_request(create(&root, "fresh", true, false))
        .await;
    let plain = engine
        .handle_request(create(&root, "plain", false, false))
        .await;

    let Response::CreateWorktreeResult { worktree_id: fresh } = fetched else {
        panic!("{fetched:?}")
    };
    let Response::CreateWorktreeResult { worktree_id: plain } = plain else {
        panic!("{plain:?}")
    };
    assert_eq!(worktree_head(&root, &fresh), tip);
    assert_eq!(
        worktree_head(&root, &plain),
        local,
        "without the flag nothing changes"
    );
    let manifest = pu_core::manifest::read_manifest(Path::new(&root)).unwrap();
    assert_eq!(
        manifest.worktrees[&fresh].base_branch.as_deref(),
        Some("main")
    );
    assert_eq!(
        git(Path::new(&root), &["rev-parse", "main"]),
        local,
        "local main is untouched"
    );
}

#[tokio::test]
async fn given_a_failed_fetch_should_answer_worktree_fetch_failed_with_the_local_tip_and_create_nothing()
 {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare, _) = behind_remote(&tmp, &engine).await;
    let local = git(Path::new(&root), &["rev-parse", "main"]);
    std::fs::remove_dir_all(&bare).unwrap();

    let response = engine
        .handle_request(create(&root, "offline", true, false))
        .await;

    let Response::WorktreeFetchFailed {
        project_root,
        base,
        reason,
        local_tip,
    } = response
    else {
        panic!("{response:?}")
    };
    assert_eq!(project_root, root);
    assert_eq!(base, "main");
    assert!(!reason.is_empty());
    assert_eq!(local_tip.as_deref(), Some(local.as_str()));
    assert_eq!(worktree_count(&root), 0);
    assert!(
        git(Path::new(&root), &["branch", "--list", "pu/offline"]).is_empty(),
        "no branch was made"
    );
}

#[tokio::test]
async fn given_allow_local_base_should_use_the_local_tip_without_fetching_even_with_fetch_base() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare, _) = behind_remote(&tmp, &engine).await;
    let local = git(Path::new(&root), &["rev-parse", "main"]);
    std::fs::remove_dir_all(&bare).unwrap();

    // Rev 2.1: clients send fetch_base false with allow_local_base; true
    // with it must not fetch either.
    for (name, fetch) in [("local-a", false), ("local-b", true)] {
        let response = engine
            .handle_request(create(&root, name, fetch, true))
            .await;
        let Response::CreateWorktreeResult { worktree_id } = response else {
            panic!("{response:?}")
        };
        assert_eq!(worktree_head(&root, &worktree_id), local);
    }
}

#[tokio::test]
async fn given_no_remote_fetch_base_should_fail_with_a_reason_and_create_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _) = setup(&tmp, &engine).await;

    let response = engine
        .handle_request(create(&root, "lonely", true, false))
        .await;

    assert!(
        matches!(&response, Response::WorktreeFetchFailed { reason, local_tip: Some(_), .. }
            if reason.contains("no remote")),
        "{response:?}"
    );
    assert_eq!(worktree_count(&root), 0);
}

#[tokio::test]
async fn given_a_nested_worktree_the_fetch_flags_are_ignored() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare, _) = behind_remote(&tmp, &engine).await;
    let parent = engine
        .handle_request(create(&root, "parent", false, false))
        .await;
    let Response::CreateWorktreeResult {
        worktree_id: parent,
    } = parent
    else {
        panic!("{parent:?}")
    };
    std::fs::remove_dir_all(&bare).unwrap();

    let nested = engine
        .handle_request(Request::NestedWorktree {
            project_root: root.clone(),
            parent_worktree_id: parent.clone(),
            request: Box::new(Request::CreateWorktree {
                project_root: root.clone(),
                name: Some("child".into()),
                base: None,
                fetch_base: true,
                allow_local_base: false,
            }),
        })
        .await;

    assert!(
        matches!(nested, Response::CreateWorktreeResult { .. }),
        "a nested worktree never fetches, so a dead remote does not matter: {nested:?}"
    );
}

#[tokio::test]
async fn given_a_spawn_with_fetch_base_and_a_dead_remote_should_answer_worktree_fetch_failed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare, _) = behind_remote(&tmp, &engine).await;
    std::fs::remove_dir_all(&bare).unwrap();

    let response = engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "claude", "prompt": "",
                "name": "fetchy", "base": "main", "fetch_base": true,
            }))
            .unwrap(),
        )
        .await;

    assert!(
        matches!(response, Response::WorktreeFetchFailed { ref base, .. } if base == "main"),
        "{response:?}"
    );
    let manifest = pu_core::manifest::read_manifest(Path::new(&root)).unwrap();
    assert!(manifest.worktrees.is_empty());
    assert!(manifest.all_agents().is_empty());
}

fn terminal_spawn(
    root: &str,
    name: &str,
    base: Option<&str>,
    fetch_base: bool,
    allow_local_base: bool,
) -> Request {
    serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "",
        "name": name, "base": base, "command": "true",
        "fetch_base": fetch_base, "allow_local_base": allow_local_base,
    }))
    .unwrap()
}

fn spawned_worktree(response: &Response) -> String {
    let Response::SpawnResult {
        worktree_id: Some(worktree_id),
        ..
    } = response
    else {
        panic!("{response:?}")
    };
    worktree_id.clone()
}

#[tokio::test]
async fn given_a_nested_spawn_the_fetch_flags_are_ignored_and_never_fail_it() {
    // C6 Rev 2.1 (a): WorktreeFetchFailed is only a top-level reply; a
    // nested spawn branches from its parent and never fetches.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, bare, _) = behind_remote(&tmp, &engine).await;
    let parent = engine
        .handle_request(create(&root, "parent", false, false))
        .await;
    let Response::CreateWorktreeResult {
        worktree_id: parent,
    } = parent
    else {
        panic!("{parent:?}")
    };
    let parent_tip = worktree_head(&root, &parent);
    std::fs::remove_dir_all(&bare).unwrap();

    for (name, fetch, local) in [("child-a", true, false), ("child-b", true, true)] {
        let response = engine
            .handle_request(Request::NestedWorktree {
                project_root: root.clone(),
                parent_worktree_id: parent.clone(),
                request: Box::new(terminal_spawn(&root, name, None, fetch, local)),
            })
            .await;
        let child = spawned_worktree(&response);
        assert_eq!(worktree_head(&root, &child), parent_tip, "{name}");
    }
}

#[tokio::test]
async fn given_allow_local_base_with_a_reachable_newer_remote_should_use_the_shown_local_tip() {
    // C6 Rev 2.1 (b): "Use local <base> at <sha>" sends fetch_base false and
    // allow_local_base true; the worktree starts at that sha and nothing is
    // fetched, even though the remote is reachable and ahead.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _, remote_tip) = behind_remote(&tmp, &engine).await;
    let shown = git(Path::new(&root), &["rev-parse", "main"]);
    let tracking = git(Path::new(&root), &["rev-parse", "refs/remotes/origin/main"]);
    assert_ne!(shown, remote_tip);

    let created = engine
        .handle_request(create(&root, "use-local", false, true))
        .await;
    let Response::CreateWorktreeResult { worktree_id } = created else {
        panic!("{created:?}")
    };
    assert_eq!(worktree_head(&root, &worktree_id), shown);

    let spawned = engine
        .handle_request(terminal_spawn(
            &root,
            "use-local-spawn",
            Some("main"),
            false,
            true,
        ))
        .await;
    assert_eq!(worktree_head(&root, &spawned_worktree(&spawned)), shown);

    // Overrides fetch_base too.
    let both = engine
        .handle_request(create(&root, "use-local-both", true, true))
        .await;
    let Response::CreateWorktreeResult { worktree_id } = both else {
        panic!("{both:?}")
    };
    assert_eq!(worktree_head(&root, &worktree_id), shown);

    assert_eq!(
        git(Path::new(&root), &["rev-parse", "refs/remotes/origin/main"]),
        tracking,
        "nothing was fetched"
    );
}

// --- PF gate review fixes ---

const NO_CREDENTIALS: &str =
    "remove the credentials from the URL; this computer's git credential helper is used";

#[tokio::test]
async fn given_a_url_with_a_password_or_token_publish_should_refuse_it_and_add_nothing() {
    // D-H29: the credential never reaches .git/config or the process table.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _) = setup(&tmp, &engine).await;
    for url in [
        "https://user:ghp_PUBLISHSECRET42@127.0.0.1:9/o/r.git",
        "https://ghp_PUBLISHSECRET42@github.com/o/r.git",
    ] {
        let response = engine.handle_request(publish(&root, url, true)).await;

        assert_eq!(error_code(&response), pu_core::protocol::INVALID_REMOTE);
        let Response::Error { message, .. } = &response else {
            unreachable!()
        };
        assert_eq!(message, NO_CREDENTIALS);
        assert!(!serde_json::to_string(&response).unwrap().contains("SECRET"));
        assert_eq!(git(Path::new(&root), &["remote"]), "", "nothing added");
    }
    // A bare SSH login is no credential, nor is codecommit's AWS profile
    // (D-H29 exception): each gets as far as git.
    for url in [
        "ssh://git@127.0.0.1:9/o/r.git",
        "codecommit://profile@MyRepo",
        "codecommit::us-east-1://profile@MyRepo",
    ] {
        let response = engine.handle_request(publish(&root, url, false)).await;
        assert!(
            !serde_json::to_string(&response)
                .unwrap()
                .contains(NO_CREDENTIALS),
            "{url}: {response:?}"
        );
        let _ = Command::new("git")
            .args(["remote", "remove", "origin"])
            .current_dir(&root)
            .output();
    }
}

#[tokio::test]
async fn given_a_url_with_a_password_or_token_clone_should_refuse_it_and_create_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let dest = tmp.path().join("new").join("r");
    for url in [
        "https://user:ghp_CLONESECRET9@127.0.0.1:9/o/r.git",
        "https://ghp_CLONESECRET9@github.com/o/r.git",
    ] {
        let response = engine.handle_request(clone_request("c6", url, &dest)).await;

        assert_eq!(error_code(&response), pu_core::protocol::INVALID_REMOTE);
        let Response::Error { message, .. } = &response else {
            unreachable!()
        };
        assert_eq!(message, NO_CREDENTIALS);
        assert!(!serde_json::to_string(&response).unwrap().contains("SECRET"));
        assert!(!tmp.path().join("new").exists(), "nothing created");
    }
    assert!(engine.registered_projects().is_empty());
}

#[tokio::test]
async fn given_fetch_base_the_new_branch_should_not_track_the_base() {
    // Review finding 1: a remote-tracking start point must not become the
    // pu/* branch's upstream, for an empty worktree or a spawn.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _, _) = behind_remote(&tmp, &engine).await;

    let created = engine
        .handle_request(create(&root, "fresh", true, false))
        .await;
    let Response::CreateWorktreeResult { worktree_id } = created else {
        panic!("{created:?}")
    };
    let spawned = engine
        .handle_request(terminal_spawn(
            &root,
            "fresh-spawn",
            Some("main"),
            true,
            false,
        ))
        .await;
    let spawned = spawned_worktree(&spawned);

    let manifest = pu_core::manifest::read_manifest(Path::new(&root)).unwrap();
    for id in [&worktree_id, &spawned] {
        let path = Path::new(&manifest.worktrees[id].path);
        let upstream = std::process::Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "@{u}"])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            !upstream.status.success(),
            "{id} tracks {}",
            String::from_utf8_lossy(&upstream.stdout)
        );
        let branch = git(path, &["branch", "--show-current"]);
        let merge = std::process::Command::new("git")
            .args(["config", &format!("branch.{branch}.merge")])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(!merge.status.success(), "{branch} has a merge config");
    }
}

#[tokio::test]
async fn given_two_clones_into_one_new_parent_a_failed_one_should_leave_its_sibling() {
    // Review finding 3: a failed clone removes its own destination and only
    // the ancestors it created that are still empty.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (_, url) = source_repo(tmp.path());
    let parent = tmp.path().join("new").join("src");
    let good = parent.join("a");
    let bad = parent.join("b");
    let missing = file_url(&tmp.path().join("missing.git"));

    let (good_dir, bad_dir) = (good.to_string_lossy(), bad.to_string_lossy());
    let (ok, failed) = tokio::join!(
        engine.clone_project(&Principal::Local, "ca", &url, &good_dir, None),
        engine.clone_project(&Principal::Local, "cb", &missing, &bad_dir, None),
    );

    let Response::CloneProjectResult { project_root, .. } = ok else {
        panic!("{ok:?}")
    };
    assert!(matches!(failed, Response::Error { .. }), "{failed:?}");
    assert!(
        Path::new(&project_root).join("README.md").exists(),
        "sibling kept"
    );
    assert!(!bad.exists(), "the failed clone's own folder is gone");
    assert!(parent.exists(), "a shared ancestor still in use stays");

    // Alone, a failed clone removes every ancestor it created (all empty).
    let lone = tmp.path().join("lone").join("deep").join("r");
    let failed = engine
        .clone_project(
            &Principal::Local,
            "cc",
            &missing,
            &lone.to_string_lossy(),
            None,
        )
        .await;
    assert!(matches!(failed, Response::Error { .. }), "{failed:?}");
    assert!(!tmp.path().join("lone").exists());
}

#[tokio::test(start_paused = true)]
async fn given_a_quiet_clone_should_send_a_keepalive_progress_at_least_every_30_seconds() {
    // Review finding 6: a client's idle timeout must never see a running
    // clone go quiet. Time is paused and git's stderr is an in-memory pipe,
    // not a process: on Windows a child's pipe is read on a blocking thread,
    // which stops paused time from advancing (the #470 hang).
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(600), async {
        let (mut git, stderr) = tokio::io::duplex(64);
        let (cancel_tx, mut cancel) = tokio::sync::watch::channel(false);
        let sent = std::sync::Mutex::new(Vec::new());
        let send = |phase, percent| {
            sent.lock()
                .unwrap()
                .push((tokio::time::Instant::now(), phase, percent))
        };
        let start = tokio::time::Instant::now();
        let mut parser = ProgressParser::default();
        let pump = pump_progress(stderr, &mut parser, &mut cancel, &send);
        tokio::pin!(pump);

        // Quiet from the start: Connecting again every 30 s.
        let quiet = tokio::time::sleep(std::time::Duration::from_secs(61));
        tokio::select! {
            ended = &mut pump => panic!("ended early: {ended:?}"),
            () = quiet => {}
        }
        // One progress line, then quiet again: that progress is repeated.
        tokio::io::AsyncWriteExt::write_all(&mut git, b"Receiving objects:  40% (4/10)\r")
            .await
            .unwrap();
        let quiet = tokio::time::sleep(std::time::Duration::from_secs(31));
        tokio::select! {
            ended = &mut pump => panic!("ended early: {ended:?}"),
            () = quiet => {}
        }
        cancel_tx.send(true).unwrap();
        let ended = pump.await;
        let sent = sent.lock().unwrap().clone();
        (ended, start, sent)
    })
    .await;
    let (ended, start, sent) = outcome.expect("the pump ends instead of hanging");

    assert_eq!(ended, Pumped::Cancelled);
    let at: Vec<_> = sent
        .iter()
        .map(|(at, ..)| at.duration_since(start).as_secs())
        .collect();
    let frames: Vec<_> = sent
        .iter()
        .map(|(_, phase, percent)| (*phase, *percent))
        .collect();
    assert_eq!(at, [30, 60, 61, 91], "{sent:?}");
    assert_eq!(
        frames,
        [
            (ClonePhase::Connecting, None),
            (ClonePhase::Connecting, None),
            (ClonePhase::Receiving, Some(40)),
            (ClonePhase::Receiving, Some(40)),
        ]
    );
}

#[tokio::test]
async fn given_git_closes_its_stderr_the_pump_should_end_closed() {
    let (git, stderr) = tokio::io::duplex(64);
    drop(git);
    let (_cancel_tx, mut cancel) = tokio::sync::watch::channel(false);
    let mut parser = ProgressParser::default();
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        pump_progress(stderr, &mut parser, &mut cancel, &|_, _| {}),
    )
    .await
    .expect("ends");
    assert_eq!(ended, Pumped::Closed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_concurrent_fetch_first_creates_both_should_start_at_the_remote_tip() {
    // Gate code review #2: our own fetches of one repository take turns
    // instead of failing on each other's ref lock.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = std::sync::Arc::new(Engine::new());
    let (root, _, tip) = behind_remote(&tmp, &engine).await;

    let runs: Vec<_> = ["first", "second", "third"]
        .into_iter()
        .map(|name| {
            let (engine, root) = (engine.clone(), root.clone());
            tokio::spawn(async move {
                engine
                    .handle_request(create(&root, name, true, false))
                    .await
            })
        })
        .collect();
    for run in runs {
        let response = run.await.unwrap();
        let Response::CreateWorktreeResult { worktree_id } = response else {
            panic!("{response:?}")
        };
        assert_eq!(worktree_head(&root, &worktree_id), tip);
    }
}

#[tokio::test]
async fn given_another_git_holding_the_ref_lock_a_fetch_first_create_should_retry_once() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _, tip) = behind_remote(&tmp, &engine).await;
    // As an agent's own `git fetch` leaves it, for a moment.
    let lock = Path::new(&root).join(".git/refs/remotes/origin/main.lock");
    std::fs::write(&lock, "").unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        std::fs::remove_file(lock).unwrap();
    });

    let response = engine
        .handle_request(create(&root, "locked", true, false))
        .await;

    release.await.unwrap();
    let Response::CreateWorktreeResult { worktree_id } = response else {
        panic!("{response:?}")
    };
    assert_eq!(worktree_head(&root, &worktree_id), tip);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_slow_fetch_project_removal_should_not_wait_for_it() {
    // Gate code review #5: the fetch holds no project lock.
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = std::sync::Arc::new(Engine::new());
    let (root, _) = setup(&tmp, &engine).await;
    let (url, server) = silent_git_server().await;
    git(Path::new(&root), &["remote", "add", "origin", &url]);
    let creating = tokio::spawn({
        let (engine, root) = (engine.clone(), root.clone());
        async move {
            engine
                .handle_request(create(&root, "slow", true, false))
                .await
        }
    });
    // Let the fetch start and hang on the silent server.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!creating.is_finished(), "the fetch is still waiting");

    let removed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        engine.handle_request(Request::RemoveProject {
            project_root: root.clone(),
            suspend_agents: false,
        }),
    )
    .await
    .expect("removal does not wait for the fetch");

    assert!(!matches!(removed, Response::Error { .. }), "{removed:?}");
    assert!(!engine.registered_projects().contains(&root));
    creating.abort();
    server.abort();
}
