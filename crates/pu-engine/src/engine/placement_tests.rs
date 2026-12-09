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
    assert!(changed.try_recv().is_ok(), "the project list is pushed");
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
async fn given_a_tokened_url_that_fails_should_never_echo_the_token() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let (root, _) = setup(&tmp, &engine).await;
    // Port 9 on loopback refuses at once.
    let url = "https://user:ghp_PUBLISHSECRET42@127.0.0.1:9/o/r.git";

    let response = engine.handle_request(publish(&root, url, false)).await;

    assert_eq!(error_code(&response), pu_core::protocol::INVALID_REMOTE);
    let json = serde_json::to_string(&response).unwrap();
    assert!(!json.contains("PUBLISHSECRET"), "{json}");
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
