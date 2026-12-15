//! C45 (R21): finding the bridge and supervising the one this daemon runs.

#[cfg(unix)]
use std::time::Duration;

use super::{Launch, from_manifest};
#[cfg(unix)]
use crate::test_helpers::MeshComputer;

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The macOS app's manifest names the Node and entry beside it.
#[test]
fn given_a_runtime_manifest_should_find_node_and_the_entry_beside_it() {
    let dir = tempfile::TempDir::new().unwrap();
    write(&dir.path().join("runtime/node"), "");
    write(&dir.path().join("bridge/main.js"), "");
    write(
        &dir.path().join("runtime-manifest.json"),
        r#"{"paths":{"node":"runtime/node","entry":"bridge/main.js"}}"#,
    );

    let launch = from_manifest(dir.path(), |manifest| {
        Some((
            manifest["paths"]["node"].as_str()?.into(),
            manifest["paths"]["entry"].as_str()?.into(),
        ))
    })
    .unwrap();

    assert_eq!(
        launch,
        Launch {
            node: dir.path().join("runtime/node"),
            entry: dir.path().join("bridge/main.js"),
        }
    );
}

/// Ruling 26: no runtime, or one the daemon shouldn't run, says why.
#[test]
fn given_no_runtime_or_an_unsafe_one_should_say_why() {
    let dir = tempfile::TempDir::new().unwrap();
    let paths = |manifest: &serde_json::Value| {
        Some((
            manifest["paths"]["node"].as_str()?.to_string(),
            manifest["paths"]["entry"].as_str()?.to_string(),
        ))
    };
    let missing = from_manifest(dir.path(), paths).unwrap_err();
    assert!(missing.contains("no bridge runtime"), "{missing}");

    write(
        &dir.path().join("runtime-manifest.json"),
        r#"{"paths":{"node":"../node","entry":"bridge/main.js"}}"#,
    );
    let outside = from_manifest(dir.path(), paths).unwrap_err();
    assert!(outside.contains("not safe to run"), "{outside}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        write(&dir.path().join("node"), "");
        write(&dir.path().join("bridge/main.js"), "");
        std::fs::set_permissions(
            dir.path().join("node"),
            std::fs::Permissions::from_mode(0o777),
        )
        .unwrap();
        write(
            &dir.path().join("runtime-manifest.json"),
            r#"{"paths":{"node":"node","entry":"bridge/main.js"}}"#,
        );
        let writable = from_manifest(dir.path(), paths).unwrap_err();
        assert!(writable.contains("not safe to run"), "{writable}");
    }
}

/// A payload for another version isn't this daemon's bridge.
#[test]
fn given_a_payload_for_another_version_should_not_use_it() {
    let dir = tempfile::TempDir::new().unwrap();
    write(&dir.path().join("bin/node"), "");
    write(&dir.path().join("bridge/main.js"), "");
    write(
        &dir.path().join("runtime-manifest.json"),
        r#"{"schemaVersion":1,"puVersion":"0.0.0-other"}"#,
    );

    let error = super::in_payload(dir.path()).unwrap_err();

    assert!(error.contains("not for this daemon"), "{error}");
}

/// R21: the daemon starts its bridge when a device session finds nobody,
/// and stops it once no session has needed it for the idle time; it never
/// starts a second one while the first runs.
#[cfg(unix)]
#[tokio::test]
async fn given_a_wanted_bridge_should_start_it_once_and_stop_it_when_idle() {
    let a = MeshComputer::create();
    let dir = tempfile::TempDir::new().unwrap();
    let entry = dir.path().join("main.sh");
    let starts = dir.path().join("starts");
    write(
        &entry,
        &format!("echo started >> '{}'\nexec sleep 30\n", starts.display()),
    );
    a.engine.mesh_bridge().set_for_test(Ok(Launch {
        node: "/bin/sh".into(),
        entry,
    }));
    let bridge = a.engine.mesh_bridge();

    bridge.wanted(&a.engine);
    bridge.wanted(&a.engine);
    assert!(bridge.running());
    bridge.session_opened();
    bridge.session_closed();
    for _ in 0..100 {
        if !bridge.running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(!bridge.running(), "stopped after the idle time");
    for _ in 0..50 {
        if std::fs::read_to_string(&starts).is_ok_and(|text| !text.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        std::fs::read_to_string(&starts)
            .unwrap_or_default()
            .lines()
            .count(),
        1,
        "started once"
    );
}

/// R21: a session still open (one of two closed) keeps the bridge running
/// past the idle time.
#[cfg(unix)]
#[tokio::test]
async fn given_an_open_session_should_keep_the_bridge_running() {
    let a = MeshComputer::create();
    let dir = tempfile::TempDir::new().unwrap();
    let entry = dir.path().join("main.sh");
    write(&entry, "exec sleep 30\n");
    a.engine.mesh_bridge().set_for_test(Ok(Launch {
        node: "/bin/sh".into(),
        entry,
    }));
    let bridge = a.engine.mesh_bridge();
    bridge.wanted(&a.engine);
    bridge.session_opened();
    bridge.session_opened();
    bridge.session_closed();

    tokio::time::sleep(super::idle_after() * 3).await;

    assert!(bridge.running());
    bridge.session_closed();
}
