//! C45 (R21): finding the bridge and supervising the one this daemon runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use super::Using;
use super::{Bridge, LOCATE_AGAIN, Launch, from_manifest};
#[cfg(unix)]
use crate::test_helpers::MeshComputer;

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn paths(manifest: &serde_json::Value) -> Option<(String, String)> {
    Some((
        manifest["paths"]["node"].as_str()?.to_string(),
        manifest["paths"]["entry"].as_str()?.to_string(),
    ))
}

/// A manifest names the Node and entry beside it.
#[test]
fn given_a_runtime_manifest_should_find_node_and_the_entry_beside_it() {
    let dir = tempfile::TempDir::new().unwrap();
    write(&dir.path().join("runtime/node"), "");
    write(&dir.path().join("bridge/main.js"), "");
    write(
        &dir.path().join("runtime-manifest.json"),
        r#"{"paths":{"node":"runtime/node","entry":"bridge/main.js"}}"#,
    );

    let launch = from_manifest(dir.path(), dir.path(), paths).unwrap();

    assert_eq!(
        launch,
        Launch {
            node: dir.path().join("runtime/node"),
            entry: dir.path().join("bridge/main.js"),
            checked: true,
        }
    );
}

/// The macOS app's runtime, as `package-runtime.py` writes its manifest:
/// its Node is `../../Helpers/point-guard-node`, in the bundle's `Contents`
/// beside the runtime. A path out of `Contents` is still refused.
#[test]
fn given_the_apps_runtime_manifest_should_find_node_in_the_bundles_helpers() {
    let dir = tempfile::TempDir::new().unwrap();
    let contents = dir.path().join("PurePoint.app/Contents");
    let runtime = contents.join("Resources/PointGuard");
    write(&contents.join("MacOS/pu-engine"), "");
    write(&contents.join("Helpers/point-guard-node"), "");
    write(&runtime.join("bridge/main.js"), "");
    let manifest = serde_json::json!({
        "schemaVersion": 1,
        "contractVersion": 1,
        "piVersion": "1.3.0",
        "nodeVersion": "24.0.0",
        "architecture": "arm64",
        "sourceSHA": "0000000",
        "paths": {
            "node": "../../Helpers/point-guard-node",
            "pu": "../../Helpers/pu",
            "lockHelper": "../../Helpers/point-guard-lock",
            "entry": "bridge/main.js",
            "instructions": "docs/point-guard.md",
            "workflowPackage": "support/pointguard-workflows",
            "skills": ["support/pu/SKILL.md", "support/pu-cli/SKILL.md"],
        },
    });
    write(
        &runtime.join("runtime-manifest.json"),
        &manifest.to_string(),
    );

    let launch = super::in_app_bundle(&contents.join("MacOS/pu-engine"))
        .expect("a bundle")
        .unwrap();

    assert_eq!(
        launch,
        Launch {
            node: contents.join("Helpers/point-guard-node"),
            entry: runtime.join("bridge/main.js"),
            checked: true,
        }
    );

    write(&dir.path().join("PurePoint.app/node"), "");
    write(
        &runtime.join("runtime-manifest.json"),
        r#"{"paths":{"node":"../../../node","entry":"bridge/main.js"}}"#,
    );
    let outside = super::in_app_bundle(&contents.join("MacOS/pu-engine"))
        .expect("a bundle")
        .unwrap_err();
    assert!(outside.contains("not safe to run"), "{outside}");
}

/// Ruling 26: no runtime, or one the daemon shouldn't run, says why.
#[test]
fn given_no_runtime_or_an_unsafe_one_should_say_why() {
    let dir = tempfile::TempDir::new().unwrap();
    let missing = from_manifest(dir.path(), dir.path(), paths).unwrap_err();
    assert!(missing.contains("no bridge runtime"), "{missing}");

    write(
        &dir.path().join("runtime-manifest.json"),
        r#"{"paths":{"node":"../node","entry":"bridge/main.js"}}"#,
    );
    let outside = from_manifest(dir.path(), dir.path(), paths).unwrap_err();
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
        let writable = from_manifest(dir.path(), dir.path(), paths).unwrap_err();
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

/// A bridge installed after the daemon started (`pu phone`) is offered
/// once the daemon looks again, without a restart.
#[test]
fn given_a_bridge_installed_later_should_find_it_when_it_looks_again() {
    let installed = Arc::new(AtomicBool::new(false));
    let seen = installed.clone();
    let bridge = Bridge::with_locator(Box::new(move || {
        if seen.load(Ordering::SeqCst) {
            Ok(Launch {
                node: "node".into(),
                entry: "main.js".into(),
                checked: false,
            })
        } else {
            Err("no bridge runtime".into())
        }
    }));
    assert!(bridge.available().is_err());

    installed.store(true, Ordering::SeqCst);
    assert!(bridge.available().is_err(), "looked for once in a while");
    std::thread::sleep(LOCATE_AGAIN + std::time::Duration::from_millis(20));

    assert!(bridge.available().is_ok());
}

/// How many times the test bridge `starts` file says it started.
#[cfg(unix)]
fn starts(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .count()
}

/// Wait up to a second for `check`.
#[cfg(unix)]
async fn until(check: impl Fn() -> bool) {
    for _ in 0..50 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
    let started = dir.path().join("starts");
    write(
        &entry,
        &format!("echo started >> '{}'\nexec sleep 30\n", started.display()),
    );
    a.engine.mesh_bridge().set_for_test(Ok(Launch {
        node: "/bin/sh".into(),
        entry,
        checked: false,
    }));
    let bridge = a.engine.mesh_bridge();

    bridge.wanted(&a.engine);
    bridge.wanted(&a.engine);
    assert!(bridge.running());
    drop(Using::new(a.engine.clone()));
    for _ in 0..100 {
        if !bridge.running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(!bridge.running(), "stopped after the idle time");
    until(|| starts(&started) > 0).await;
    assert_eq!(starts(&started), 1, "started once");
}

/// R21: a session still open (one of two ended) keeps the bridge running
/// past the idle time, and a session that ends by panicking counts as
/// ended.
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
        checked: false,
    }));
    let bridge = a.engine.mesh_bridge();
    bridge.wanted(&a.engine);
    let held = Using::new(a.engine.clone());
    drop(Using::new(a.engine.clone()));

    tokio::time::sleep(super::idle_after() * 3).await;
    assert!(bridge.running());

    let panicked = tokio::spawn(async move {
        let _using = held;
        panic!("a session's task panics");
    })
    .await;
    assert!(panicked.is_err());
    for _ in 0..100 {
        if !bridge.running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!bridge.running(), "the panicked session ended");
}

/// R21 (#585 gate, arch 3): a bridge that dies at start isn't restarted at
/// every device dial: its backoff starts over only once it took a session.
#[cfg(unix)]
#[tokio::test]
async fn given_a_bridge_that_dies_at_start_should_back_off_until_it_takes_a_session() {
    let a = MeshComputer::create();
    let dir = tempfile::TempDir::new().unwrap();
    let entry = dir.path().join("main.sh");
    let started = dir.path().join("starts");
    write(
        &entry,
        &format!("echo started >> '{}'\nexit 1\n", started.display()),
    );
    a.engine.mesh_bridge().set_for_test(Ok(Launch {
        node: "/bin/sh".into(),
        entry,
        checked: false,
    }));
    let bridge = a.engine.mesh_bridge();
    bridge.wanted(&a.engine);
    until(|| starts(&started) == 1 && !bridge.running()).await;
    assert_eq!(starts(&started), 1);

    // A device dials: a session opens, the hand-off finds no bridge.
    let _dialed = Using::new(a.engine.clone());
    bridge.wanted(&a.engine);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(starts(&started), 1, "still backing off");

    bridge.took();
    bridge.wanted(&a.engine);
    until(|| starts(&started) == 2).await;
    assert_eq!(starts(&started), 2, "started over once it took a session");
}

/// #585 gate (code 3): the daemon's bridge reaches the socket this daemon
/// serves, not the default one.
#[cfg(unix)]
#[tokio::test]
async fn given_a_daemon_on_its_own_socket_should_give_its_bridge_that_socket() {
    let a = MeshComputer::create();
    let dir = tempfile::TempDir::new().unwrap();
    let entry = dir.path().join("main.sh");
    let told = dir.path().join("told");
    write(
        &entry,
        &format!(
            "printf '%s' \"$PU_DAEMON_SOCKET\" > '{}'\nexec sleep 30\n",
            told.display()
        ),
    );
    let socket = dir.path().join("other/daemon.sock");
    let bridge = a.engine.mesh_bridge();
    bridge.set_for_test(Ok(Launch {
        node: "/bin/sh".into(),
        entry,
        checked: false,
    }));
    bridge.set_daemon_socket(&socket);

    bridge.wanted(&a.engine);
    until(|| std::fs::read_to_string(&told).is_ok_and(|text| !text.is_empty())).await;

    assert_eq!(
        std::fs::read_to_string(&told).unwrap(),
        socket.display().to_string()
    );
}

/// #585 gate (code 4, arch 8): what was safe to run when found is checked
/// again before each start: a file since made writable by others isn't run.
#[cfg(unix)]
#[tokio::test]
async fn given_a_bridge_made_unsafe_since_found_should_not_start_it() {
    use std::os::unix::fs::PermissionsExt;
    let a = MeshComputer::create();
    let dir = tempfile::TempDir::new().unwrap();
    let node = dir.path().join("node");
    write(&node, "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let entry = dir.path().join("main.sh");
    let started = dir.path().join("starts");
    write(
        &entry,
        &format!("echo started >> '{}'\nexec sleep 30\n", started.display()),
    );
    std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o666)).unwrap();
    let bridge = a.engine.mesh_bridge();
    bridge.set_for_test(Ok(Launch {
        node,
        entry: entry.clone(),
        checked: true,
    }));

    bridge.wanted(&a.engine);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!bridge.running());
    assert_eq!(starts(&started), 0);

    std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o644)).unwrap();
    bridge.wanted(&a.engine);
    until(|| starts(&started) == 1).await;
    assert_eq!(starts(&started), 1, "safe again, it starts");
}
