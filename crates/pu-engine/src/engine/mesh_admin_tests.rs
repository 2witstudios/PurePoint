use super::*;

#[tokio::test]
async fn given_daemon_restart_should_answer_then_ask_the_server_to_restart() {
    let engine = Engine::new();
    assert!(!engine.restart_requested());

    let answer = engine
        .handle_mesh_admin(&Principal::Local, Request::DaemonRestart)
        .await;

    assert!(matches!(answer, Response::Ok), "{answer:?}");
    tokio::time::timeout(Duration::from_secs(2), engine.restart_wanted())
        .await
        .expect("the server is asked to restart");
    assert!(engine.restart_requested());
}

#[tokio::test]
async fn given_a_daemon_nothing_installed_should_refuse_to_update_it() {
    let engine = Engine::new();

    let answer = engine
        .handle_mesh_admin(&Principal::Local, Request::DaemonUpdate { version: None })
        .await;

    match answer {
        Response::Error { code, message, .. } => {
            assert_eq!(
                code,
                crate::engine_state::codes::UPDATE_UNSUPPORTED,
                "{message}"
            );
            assert!(message.contains("Update it on that machine"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(!engine.restart_requested());
}

#[test]
fn given_a_version_that_is_not_a_release_should_refuse_it() {
    for bad in ["1.0; rm -rf ~", "$(id)", "1.0 2.0", "`x`"] {
        let refused = update_command(Some(bad)).err().unwrap();
        assert!(
            refused.contains("not a release version"),
            "{bad}: {refused}"
        );
    }
}

#[tokio::test]
async fn given_a_wake_outside_a_mesh_should_refuse_it() {
    let engine = Engine::new();
    let answer = engine
        .handle_mesh_admin(
            &Principal::Local,
            Request::Wake {
                member: "m-x".into(),
            },
        )
        .await;
    assert!(
        matches!(&answer, Response::Error { code, .. } if code == crate::engine_state::codes::NOT_IN_MESH),
        "{answer:?}"
    );
}

/// Review of MESH-ADMIN: the installer comes from the release being
/// installed, or the running one, never from `main`.
#[test]
fn given_an_update_should_fetch_the_installer_of_a_release_tag() {
    assert_eq!(
        super::installer_url("install.sh", Some("1.4.0")),
        "https://raw.githubusercontent.com/2witstudios/PurePoint/v1.4.0/scripts/install.sh"
    );
    assert_eq!(
        super::installer_url("install.ps1", Some("v1.4.0")),
        "https://raw.githubusercontent.com/2witstudios/PurePoint/v1.4.0/scripts/install.ps1"
    );
    let running = super::installer_url("install.sh", None);
    assert!(
        running.contains(&format!("/v{}/", pu_core::VERSION.trim_start_matches('v'))),
        "{running}"
    );
    assert!(!running.contains("/main/"), "{running}");
}

/// Code review 3: the update fails when the download does, or when the
/// installer does, and succeeds only when both do.
#[cfg(unix)]
#[test]
fn given_a_failed_installer_download_should_fail_the_update() {
    let dir = tempfile::tempdir().unwrap();
    let run = |url: &str| {
        std::process::Command::new("sh")
            .args(["-c", &super::installer_script(false, url)])
            .output()
            .unwrap()
            .status
            .success()
    };
    let ok = dir.path().join("ok.sh");
    std::fs::write(&ok, "exit 0\n").unwrap();
    let failing = dir.path().join("failing.sh");
    std::fs::write(&failing, "exit 3\n").unwrap();
    let missing = dir.path().join("missing.sh");
    let url = |path: &std::path::Path| format!("file://{}", path.display());
    assert!(run(&url(&ok)), "a good installer should succeed");
    assert!(!run(&url(&missing)), "a failed download should fail");
    assert!(!run(&url(&failing)), "a failed installer should fail");
}
