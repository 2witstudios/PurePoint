// Machine-first definition commands: `--scope global` works without a
// project, from any cwd. Unix-only: talks to the daemon over its Unix
// socket, like global_inventory. HOME is isolated to a temp dir because
// global definitions live in the daemon account's real ~/.pu; this file
// holds a single test so the process-wide HOME change races with nothing.
#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn wire(socket: &Path, request: Request) -> Response {
    let stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all(format!("{}\n", serde_json::to_string(&request).unwrap()).as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(reader).read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn cli(socket: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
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

async fn ok_json(socket: &Path, cwd: &Path, args: &[&str]) -> serde_json::Value {
    let output = cli(socket, cwd, args).await;
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_any_cwd_global_scope_definitions_should_work_without_a_project() {
    // Isolate the daemon account's home before the engine reads it. This
    // file has exactly one test, so the process-wide change races with
    // nothing; the engine resolves global dirs from HOME per request.
    let home = tempfile::TempDir::new().unwrap();
    // SAFETY: single-threaded test setup before any engine request.
    unsafe { std::env::set_var("HOME", home.path()) };

    let tmp = tempfile::TempDir::new().unwrap();
    let socket = tmp.path().join("test.sock");
    let registry = pu_core::paths::project_registry_path(&socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let handle = tokio::spawn(async move {
        server.run().await.unwrap();
    });

    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let first = tmp.path().join("first");
    std::fs::create_dir_all(&first).unwrap();
    let first_s = first.canonical().unwrap().to_str().unwrap().to_string();
    let result = ok_json(
        &socket,
        &outside,
        &["--project", &first_s, "init", "--json"],
    )
    .await;
    assert_eq!(result["created"], true);

    // A global-scope definition needs no project and no cwd registration.
    ok_json(
        &socket,
        &outside,
        &[
            "prompt",
            "create",
            "mguard-global",
            "--body",
            "hello {name}",
            "--scope",
            "global",
            "--json",
        ],
    )
    .await;

    // Machine list hoists it into the global section.
    let global_dir = home.path().join(".pu/templates");
    eprintln!(
        "GLOBAL DIR exists={} files={:?}",
        global_dir.exists(),
        std::fs::read_dir(&global_dir).map(|d| d
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>())
    );
    let raw = cli(&socket, &outside, &["prompt", "list", "--json"]).await;
    eprintln!("CHILD STDERR: {}", String::from_utf8_lossy(&raw.stderr));
    let list: serde_json::Value = serde_json::from_slice(&raw.stdout).unwrap();
    assert_eq!(list["type"], "machine_templates");
    let global = list["global"].as_array().unwrap();
    assert!(
        global
            .iter()
            .any(|t| t["name"] == "mguard-global" && t["source"] == "global"),
        "{list}"
    );

    // Show resolves it from anywhere; delete cleans it up from anywhere.
    let shown = ok_json(
        &socket,
        &outside,
        &["prompt", "show", "mguard-global", "--json"],
    )
    .await;
    assert_eq!(shown["name"], "mguard-global");
    assert_eq!(shown["source"], "global");
    ok_json(
        &socket,
        &outside,
        &[
            "prompt",
            "delete",
            "mguard-global",
            "--scope",
            "global",
            "--json",
        ],
    )
    .await;
    let rejected = cli(
        &socket,
        &outside,
        &["prompt", "show", "mguard-global", "--json"],
    )
    .await;
    assert!(!rejected.status.success());

    let second = tmp.path().join("second");
    std::fs::create_dir_all(&second).unwrap();
    let second_s = second.canonical().unwrap().to_str().unwrap().to_string();
    let result = ok_json(
        &socket,
        &outside,
        &["--project", &second_s, "init", "--json"],
    )
    .await;
    assert_eq!(result["created"], true);

    // Global storage scope, but the explicitly selected project stays the
    // execution root (registry order must not reorder it).
    ok_json(
        &socket,
        &outside,
        &[
            "--project",
            &second_s,
            "schedule",
            "create",
            "mguard-exec-root",
            "--start-at",
            "2026-12-20T08:00:00",
            "--trigger",
            "inline-prompt",
            "--trigger-prompt",
            "check",
            "--scope",
            "global",
            "--root",
            "--json",
        ],
    )
    .await;
    let shown = ok_json(
        &socket,
        &outside,
        &["schedule", "show", "mguard-exec-root", "--json"],
    )
    .await;
    assert_eq!(shown["project_root"], second_s.as_str());

    // Creating from inside a served project (no flags) keeps that project as
    // the execution root too — the registry's first project must not win.
    ok_json(
        &socket,
        &second,
        &[
            "schedule",
            "create",
            "mguard-exec-root-2",
            "--start-at",
            "2099-01-01T00:00:00Z",
            "--trigger",
            "inline-prompt",
            "--trigger-prompt",
            "check",
            "--scope",
            "global",
            "--root",
            "--json",
        ],
    )
    .await;
    let shown = ok_json(
        &socket,
        &outside,
        &["schedule", "show", "mguard-exec-root-2", "--json"],
    )
    .await;
    assert_eq!(shown["project_root"], second_s.as_str());

    // Enable and disable from an unserved cwd refuse instead of writing a
    // local override into the registry's first project.
    let rejected = cli(
        &socket,
        &outside,
        &["schedule", "enable", "mguard-exec-root", "--json"],
    )
    .await;
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        stderr.contains("not a project this daemon serves"),
        "{stderr}"
    );
    // With a project selected, the mutation proceeds.
    ok_json(
        &socket,
        &outside,
        &[
            "--project",
            &first_s,
            "schedule",
            "disable",
            "mguard-exec-root",
            "--json",
        ],
    )
    .await;
    // The disable wrote first's local override (the daemon's shadow
    // semantics); the global definition itself stays enabled, which an
    // unserved-cwd show reads.
    let first_show = ok_json(
        &socket,
        &outside,
        &[
            "--project",
            &first_s,
            "schedule",
            "show",
            "mguard-exec-root",
            "--json",
        ],
    )
    .await;
    assert_eq!(first_show["enabled"], false);
    let global_show = ok_json(
        &socket,
        &outside,
        &["schedule", "show", "mguard-exec-root", "--json"],
    )
    .await;
    assert_eq!(global_show["enabled"], true);

    tokio::time::timeout(Duration::from_secs(5), async {
        wire(&socket, Request::Shutdown).await;
    })
    .await
    .unwrap();
    handle.await.unwrap();
}
