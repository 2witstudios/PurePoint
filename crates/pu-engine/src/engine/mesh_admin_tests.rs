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

/// The installer is there without a download, and says why it failed in its
/// last line. With an archive named it needs no network.
#[tokio::test]
async fn given_an_update_should_run_the_installer_that_came_with_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.tar.gz");
    let result = super::installer(cfg!(windows))
        .env("PU_ARCHIVE", &missing)
        .env("PU_INSTALL_DIR", dir.path().join("bin"))
        .output()
        .await
        .unwrap();
    assert!(!result.status.success());
    let said = String::from_utf8_lossy(&result.stderr);
    let last = said.lines().rfind(|line| !line.trim().is_empty());
    let why = format!("PU_ARCHIVE not found: {}", missing.display());
    assert!(last.is_some_and(|last| last.ends_with(&why)), "{said}");
}

#[tokio::test]
async fn given_an_update_should_install_both_programs() {
    let dir = tempfile::tempdir().unwrap();
    let programs =
        ["pu", "pu-engine"].map(|name| format!("{name}{}", std::env::consts::EXE_SUFFIX));
    for name in &programs {
        std::fs::write(dir.path().join(name), name).unwrap();
    }
    let (archive, mut pack) = if cfg!(windows) {
        let mut pack = std::process::Command::new("powershell.exe");
        let zip = "Compress-Archive -Path *.exe -DestinationPath purepoint.zip";
        pack.args(["-NoProfile", "-Command", zip]);
        ("purepoint.zip", pack)
    } else {
        let mut pack = std::process::Command::new("tar");
        pack.args(["-czf", "purepoint.tar.gz"]).args(&programs);
        ("purepoint.tar.gz", pack)
    };
    assert!(pack.current_dir(&dir).status().unwrap().success());
    let bin = dir.path().join("bin");
    let result = super::installer(cfg!(windows))
        .env("PU_ARCHIVE", dir.path().join(archive))
        .env("PU_INSTALL_DIR", &bin)
        .output()
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{said}");
    for name in &programs {
        assert_eq!(&std::fs::read_to_string(bin.join(name)).unwrap(), name);
    }
}

/// Windows holds no longer variable, and Linux no longer argument.
#[test]
fn given_the_installers_should_fit_where_they_are_handed_over() {
    assert!(INSTALL_PS1.encode_utf16().count() < 32_000);
    assert!(INSTALL_SH.len() < 128 * 1024);
}
