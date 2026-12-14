//! C27 (Rev 2.5): what MESH-ACCEPT proves for P2, over real `pu-engine`
//! daemons (separate homes and sockets, file-backed machine keys) on
//! loopback, driven only through IPC.
//!
//! - Discovery here is the explicit peer: DNS-SD advertises private-network
//!   addresses only, never loopback, so it is proven over the real
//!   responder by `mesh/discovery_tests.rs` and stays off here
//!   (`PU_MESH_DISCOVERY=off`).
//! - A second loopback address (`127.0.0.2`) is not used: the LANP rule
//!   accepts `127.0.0.1` alone, so the listener could not bind it.
//! - The frame cap is not reachable through IPC (the local daemon refuses a
//!   line over 1 MiB before relaying it); `mesh/ingress_tests.rs` proves it
//!   over a real session. An accepted, unstarted delivery refused with
//!   `REVOKED` needs a held delivery lock, which `engine/mesh_tests.rs`
//!   proves.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// A terminal command that echoes what it is sent.
#[cfg(unix)]
const ECHO_COMMAND: &str = "/bin/cat";
#[cfg(windows)]
const ECHO_COMMAND: &str = "findstr.exe x*";

struct Daemon {
    home: PathBuf,
    socket: PathBuf,
    child: tokio::process::Child,
    _dirs: Vec<TempDir>,
}

/// The settings every daemon here starts with: an ephemeral mesh port and
/// one inbound session per member, so a second session is refused.
const SETTINGS: &str = "meshPort: 0\nmeshLimits:\n  memberSessions: 1\n";

fn fresh_home() -> TempDir {
    let home = TempDir::new().unwrap();
    std::fs::create_dir_all(home.path().join(".pu")).unwrap();
    std::fs::write(home.path().join(".pu/agent-settings.yaml"), SETTINGS).unwrap();
    home
}

impl Daemon {
    async fn start(home: TempDir, env: &[(&str, &str)]) -> Self {
        // The daemon keeps its machine identity and mesh state next to its
        // socket.
        let socket = home.path().join(".pu").join("daemon.sock");
        let home_path = home.path().to_path_buf();
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu-engine"));
        command
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &home_path)
            .env("USERPROFILE", &home_path)
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_HOSTS", "127.0.0.1")
            .env("PU_MESH_DISCOVERY", "off")
            .env_remove("PU_MESH_PEER_VERSIONS")
            .env_remove("PU_MESH_LISTEN")
            .env_remove("PU_COMPUTER_NAME")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            // TEMPORARY CI DIAGNOSTIC (revert before merge): keep the log.
            .stderr(Stdio::from(
                std::fs::File::create(home_path.join(".pu").join("diag.log")).unwrap(),
            ))
            .kill_on_drop(true);
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command.spawn().unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                assert!(child.try_wait().unwrap().is_none(), "the daemon exited");
                if let Ok(Response::HealthReport { .. }) = try_send(&socket, &Request::Health).await
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the daemon never answered health");
        Self {
            home: home_path,
            socket,
            child,
            _dirs: vec![home],
        }
    }

    async fn send(&self, request: &Request) -> Response {
        try_send(&self.socket, request).await.unwrap()
    }

    async fn send_json(&self, request: Value) -> Response {
        self.send(&serde_json::from_value(request).unwrap()).await
    }

    /// `request` on `member`, relayed over this daemon's session to it.
    async fn call(&self, member: &str, request: Value) -> Value {
        let call = json!({"type": "mesh_peer_call", "member": member, "request": request});
        serde_json::to_value(self.send_json(call).await).unwrap()
    }

    async fn status(&self) -> Value {
        serde_json::to_value(self.send(&Request::MeshStatus).await).unwrap()
    }

    /// The listener's address once it is bound.
    async fn listening(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(address) = self.status().await["listening"][0].as_str() {
                return address.to_string();
            }
            assert!(Instant::now() < deadline, "the mesh listener never bound");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A copy of this computer's home (the same member: key, certificate,
    /// policy), for a second daemon.
    fn clone_home(&self) -> TempDir {
        let copy = TempDir::new().unwrap();
        copy_dir(&self.home.join(".pu"), &copy.path().join(".pu"));
        copy
    }

    async fn stop(mut self) {
        let _ = try_send(&self.socket, &Request::Shutdown).await;
        let _ = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else if kind.is_file()
            && !entry
                .file_name()
                .to_string_lossy()
                .starts_with("daemon.sock")
        {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

async fn try_send(socket: &Path, request: &Request) -> std::io::Result<Response> {
    let stream = pu_transport::connect(&Endpoint::for_socket(socket)?).await?;
    let (reader, mut writer) = stream.into_split();
    let line = serde_json::to_string(request)? + "\n";
    writer.write_all(line.as_bytes()).await?;
    let mut reply = String::new();
    BufReader::new(reader).read_line(&mut reply).await?;
    Ok(serde_json::from_str(&reply)?)
}

/// `Input` data travels as hex.
fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn code(response: &Value) -> Option<&str> {
    (response["type"] == "error")
        .then(|| response["code"].as_str())
        .flatten()
}

fn mesh_member(response: &Response) -> String {
    match response {
        Response::MeshResult {
            mesh: Some(summary),
            ..
        } => summary.member_id.clone(),
        other => panic!("{other:?}"),
    }
}

/// The agent IDs a status report lists.
fn agent_ids(status: &Value) -> Vec<String> {
    let mut ids: Vec<String> = status["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(
            status["worktrees"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|w| w["agents"].as_array().into_iter().flatten()),
        )
        .filter_map(|a| a["id"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids
}

/// How often `marker` appears in the agent's output, as A reads it locally.
async fn occurrences(a: &Daemon, agent: &str, marker: &str) -> usize {
    let logs = serde_json::to_value(
        a.send_json(json!({"type": "logs", "agent_id": agent, "tail": 100_000}))
            .await,
    )
    .unwrap();
    logs.to_string().matches(marker).count()
}

/// Wait until `marker` shows in the agent's output, then let it settle.
async fn settled_occurrences(a: &Daemon, agent: &str, marker: &str) -> usize {
    let deadline = Instant::now() + Duration::from_secs(10);
    while occurrences(a, agent, marker).await == 0 {
        assert!(
            Instant::now() < deadline,
            "{marker} never reached the agent"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    occurrences(a, agent, marker).await
}

/// A's local `status` latency, sampled every 20 ms until stopped (C27 step
/// 8 against C15's 50 ms p99).
fn sample_status(
    socket: PathBuf,
    project: String,
) -> (Arc<AtomicBool>, tokio::task::JoinHandle<Vec<Duration>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let task = tokio::spawn(async move {
        let mut samples = Vec::new();
        while !flag.load(Ordering::Relaxed) {
            let started = Instant::now();
            let response = try_send(
                &socket,
                &Request::Status {
                    project_root: project.clone(),
                    agent_id: None,
                },
            )
            .await;
            samples.push(started.elapsed());
            assert!(
                matches!(response, Ok(Response::StatusReport { .. })),
                "{response:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        samples
    });
    (stop, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::await_holding_lock)]
async fn given_two_daemons_should_meet_c27() {
    // TEMPORARY CI DIAGNOSTIC (revert before merge): never beside the diag runs.
    let _serial = DIAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 1. A makes the mesh; B joins offline with a bundle. Both listen.
    let a = Daemon::start(fresh_home(), &[("PU_COMPUTER_NAME", "a")]).await;
    let b = Daemon::start(fresh_home(), &[("PU_COMPUTER_NAME", "b")]).await;
    let a_id = mesh_member(
        &a.send_json(json!({"type": "mesh_create", "name": "a"}))
            .await,
    );
    let request = match b.send_json(json!({"type": "mesh_join"})).await {
        Response::MeshJoinRequestResult { request } => request,
        other => panic!("{other:?}"),
    };
    let (bundle, b_id) = match a
        .send(&Request::MeshSign {
            request: request.clone(),
        })
        .await
    {
        Response::MeshSigned {
            bundle, member_id, ..
        } => (bundle, member_id),
        other => panic!("{other:?}"),
    };
    let joined = b
        .send(&Request::MeshJoin {
            bundle: Some(bundle),
        })
        .await;
    assert_eq!(mesh_member(&joined), b_id);
    let a_address = a.listening().await;
    b.listening().await;

    // A project with a terminal agent on A.
    let project = TempDir::new().unwrap();
    let root = project
        .path()
        .canonical()
        .unwrap()
        .to_string_lossy()
        .to_string();
    a.send_json(json!({"type": "init", "project_root": root}))
        .await;
    let agent = match a
        .send_json(json!({
            "type": "spawn", "project_root": root, "agent": "terminal",
            "prompt": "", "root": true, "command": ECHO_COMMAND,
        }))
        .await
    {
        Response::SpawnResult { agent_id, .. } => agent_id,
        other => panic!("{other:?}"),
    };
    let (stop_sampling, sampler) = sample_status(a.socket.clone(), root.clone());

    // 6. A hello offering only version 2 fails closed (a copy of B, before
    // B holds the one session the cap allows).
    let b_old = Daemon::start(b.clone_home(), &[("PU_MESH_PEER_VERSIONS", "2")]).await;
    b_old
        .send_json(json!({"type": "mesh_peer_add", "member": a_id, "address": a_address}))
        .await;
    let refused = b_old
        .call(&a_id, json!({"type": "status", "project_root": root}))
        .await;
    assert_eq!(code(&refused), Some("PEER_VERSION"), "{refused}");
    b_old.stop().await;

    // 2. B finds A through the explicit peer; the session names both.
    let added = b
        .send_json(json!({"type": "mesh_peer_add", "member": "a", "address": a_address}))
        .await;
    assert!(
        matches!(added, Response::MeshPeersResult { .. }),
        "{added:?}"
    );

    // 3. Default reads from B match A's local answers.
    let remote = b
        .call(&a_id, json!({"type": "status", "project_root": root}))
        .await;
    let local = serde_json::to_value(
        a.send_json(json!({"type": "status", "project_root": root}))
            .await,
    )
    .unwrap();
    assert_eq!(remote["type"], "status_report", "{remote}");
    assert_eq!(agent_ids(&remote), agent_ids(&local));
    assert!(agent_ids(&local).contains(&agent));
    for read in [
        json!({"type": "logs", "agent_id": agent, "tail": 50}),
        json!({"type": "read", "project_root": root, "agent_id": agent, "limit": 5}),
    ] {
        let remote = b.call(&a_id, read.clone()).await;
        let local = serde_json::to_value(a.send_json(read.clone()).await).unwrap();
        assert_ne!(code(&remote), Some("not_granted"), "{read}: {remote}");
        assert_eq!(remote["type"], local["type"], "{read}: {remote} vs {local}");
    }
    let sessions = b.status().await["sessions"].clone();
    assert_eq!(sessions[0]["member_id"], a_id, "{sessions}");
    assert_eq!(sessions[0]["direction"], "outbound", "{sessions}");
    let sessions = a.status().await["sessions"].clone();
    assert_eq!(sessions[0]["member_id"], b_id, "{sessions}");
    assert_eq!(sessions[0]["direction"], "inbound", "{sessions}");

    // 4. Input needs a grant; with it, it is delivered exactly once.
    let input = |marker: &str| json!({"type": "input", "agent_id": agent, "data": hex(&format!("{marker}\r")), "submit": false});
    let refused = b.call(&a_id, input("peer-before-grant")).await;
    assert_eq!(code(&refused), Some("not_granted"), "{refused}");
    let granted = a
        .send_json(json!({"type": "mesh_grant", "grant": {
            "from": b_id, "to": a_id, "ops": ["input", "attach"],
        }}))
        .await;
    assert!(!matches!(granted, Response::Error { .. }), "{granted:?}");
    let local_marker = "local-once-marker";
    let sent = a.send_json(input(local_marker)).await;
    assert!(!matches!(sent, Response::Error { .. }), "{sent:?}");
    let once = settled_occurrences(&a, &agent, local_marker).await;
    let delivered = b.call(&a_id, input("peer-once-marker")).await;
    assert_ne!(delivered["type"], "error", "{delivered}");
    assert_eq!(
        settled_occurrences(&a, &agent, "peer-once-marker").await,
        once,
        "the peer's input arrived as often as one local input"
    );
    assert_eq!(occurrences(&a, &agent, "peer-before-grant").await, 0);

    // 8 (A4 load): with 32 peer requests in flight from B (the member's
    // in-flight limit), A's local status stays within C15's 50 ms p99.
    let (stop_window, window) = sample_status(a.socket.clone(), root.clone());
    let until = Instant::now() + Duration::from_secs(3);
    let status = json!({"type": "status", "project_root": root});
    let answered: usize = futures_util::future::join_all((0..32).map(|_| {
        let (b, a_id, status) = (&b, &a_id, status.clone());
        async move {
            let mut answered = 0;
            while Instant::now() < until {
                let response = b.call(a_id, status.clone()).await;
                match code(&response) {
                    None => answered += 1,
                    // Over the limit for a moment: the next one goes in.
                    Some("PEER_BUSY") => {}
                    Some(_) => panic!("{response}"),
                }
            }
            answered
        }
    }))
    .await
    .into_iter()
    .sum();
    stop_window.store(true, Ordering::Relaxed);
    let mut window = window.await.unwrap();
    window.sort();
    assert!(window.len() >= 20, "{} samples", window.len());
    let p99 = window[(window.len() * 99).div_ceil(100) - 1];
    // TEMPORARY CI DIAGNOSTIC (revert before merge).
    if p99 > Duration::from_millis(50) {
        let n = window.len();
        eprintln!(
            "DIAG samples {n}: min {:?} median {:?} p90 {:?} top {:?}",
            window[0],
            window[n / 2],
            window[n * 9 / 10],
            &window[n.saturating_sub(5)..]
        );
        for (name, daemon) in [("A", &a), ("B", &b)] {
            let log = std::fs::read_to_string(daemon.home.join(".pu").join("diag.log"))
                .unwrap_or_default();
            let lines: Vec<&str> = log.lines().collect();
            eprintln!("DIAG {name} log: {} lines", lines.len());
            for line in lines
                .iter()
                .filter(|l| l.contains("WARN") || l.contains("ERROR") || l.contains("virtual"))
                .take(60)
            {
                eprintln!("DIAG {name}: {line}");
            }
        }
    }
    assert!(
        p99 <= Duration::from_millis(50),
        "A's local status p99 with 32 peer requests in flight: {p99:?}"
    );
    assert!(answered >= 32, "{answered} peer requests answered");

    // 7. A second session from the same member is over the cap.
    let b_twin = Daemon::start(b.clone_home(), &[]).await;
    let busy = b_twin
        .call(&a_id, json!({"type": "status", "project_root": root}))
        .await;
    assert_eq!(code(&busy), Some("PEER_BUSY"), "{busy}");
    b_twin.stop().await;

    // 5. With an attach open from B, revoking B on A closes it within 1 s;
    // the agent keeps running and B cannot call again.
    let stream = pu_transport::connect(&Endpoint::for_socket(&b.socket).unwrap())
        .await
        .unwrap();
    let (reader, mut writer) = stream.into_split();
    let attach = json!({"type": "mesh_peer_call", "member": a_id,
        "request": {"type": "attach", "agent_id": agent}});
    writer
        .write_all(format!("{attach}\n").as_bytes())
        .await
        .unwrap();
    let mut reader = BufReader::new(reader);
    let mut first = String::new();
    reader.read_line(&mut first).await.unwrap();
    let first: Value = serde_json::from_str(&first).unwrap();
    assert_ne!(first["type"], "error", "{first}");
    let revoked = a
        .send_json(json!({"type": "mesh_revoke", "member": b_id}))
        .await;
    assert!(!matches!(revoked, Response::Error { .. }), "{revoked:?}");
    let revoked_at = Instant::now();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(1), reader.read_to_end(&mut rest))
        .await
        .expect("the attach stays open after the revocation")
        .unwrap();
    assert!(revoked_at.elapsed() <= Duration::from_secs(1));
    // The relay ends the attach with the session's code, on a line of its
    // own after the stream's bytes (review #8).
    let rest = String::from_utf8_lossy(&rest);
    let last = rest
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let last: Value =
        serde_json::from_str(last).unwrap_or_else(|e| panic!("no closing line ({e}): {rest:?}"));
    assert_eq!(code(&last), Some("REVOKED"), "{last}");
    let local = serde_json::to_value(
        a.send_json(json!({"type": "status", "project_root": root}))
            .await,
    )
    .unwrap();
    assert!(
        agent_ids(&local).contains(&agent),
        "the agent keeps running"
    );
    let again = b
        .call(&a_id, json!({"type": "status", "project_root": root}))
        .await;
    assert_eq!(again["type"], "error", "B is revoked: {again}");

    // 8. A's local status stayed within C15's p99 throughout.
    stop_sampling.store(true, Ordering::Relaxed);
    let mut samples = sampler.await.unwrap();
    samples.sort();
    assert!(samples.len() >= 20, "{} samples", samples.len());
    let p99 = samples[(samples.len() * 99).div_ceil(100) - 1];
    assert!(p99 <= Duration::from_millis(50), "status p99 {p99:?}");

    b.stop().await;
    a.stop().await;
}

// TEMPORARY CI DIAGNOSTIC (revert before merge): C27's load on two fresh
// daemons, with and without the virtual sockets, one after the other.
static DIAG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[allow(clippy::await_holding_lock)]
async fn diag_load(label: &str, env: &[(&str, &str)]) {
    let _serial = DIAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut a_env = vec![("PU_COMPUTER_NAME", "a")];
    a_env.extend_from_slice(env);
    let mut b_env = vec![("PU_COMPUTER_NAME", "b")];
    b_env.extend_from_slice(env);
    let a = Daemon::start(fresh_home(), &a_env).await;
    let b = Daemon::start(fresh_home(), &b_env).await;
    let a_id = mesh_member(
        &a.send_json(json!({"type": "mesh_create", "name": "a"}))
            .await,
    );
    let request = match b.send_json(json!({"type": "mesh_join"})).await {
        Response::MeshJoinRequestResult { request } => request,
        other => panic!("{other:?}"),
    };
    let bundle = match a.send(&Request::MeshSign { request }).await {
        Response::MeshSigned { bundle, .. } => bundle,
        other => panic!("{other:?}"),
    };
    b.send(&Request::MeshJoin {
        bundle: Some(bundle),
    })
    .await;
    let a_address = a.listening().await;
    b.listening().await;
    b.send_json(json!({"type": "mesh_peer_add", "member": "a", "address": a_address}))
        .await;
    let project = TempDir::new().unwrap();
    let root = project
        .path()
        .canonical()
        .unwrap()
        .to_string_lossy()
        .to_string();
    a.send_json(json!({"type": "init", "project_root": root}))
        .await;
    for round in 0..3 {
        let (stop_window, window) = sample_status(a.socket.clone(), root.clone());
        let until = Instant::now() + Duration::from_secs(3);
        let status = json!({"type": "status", "project_root": root});
        let answered: usize = futures_util::future::join_all((0..32).map(|_| {
            let (b, a_id, status) = (&b, &a_id, status.clone());
            async move {
                let mut answered = 0;
                while Instant::now() < until {
                    if code(&b.call(a_id, status.clone()).await).is_none() {
                        answered += 1;
                    }
                }
                answered
            }
        }))
        .await
        .into_iter()
        .sum();
        stop_window.store(true, Ordering::Relaxed);
        let mut window = window.await.unwrap();
        window.sort();
        let n = window.len();
        let line = format!(
            "C27 {label} round {round}: n {n} answered {answered} median {:?} p90 {:?} p99 {:?} max {:?}\n",
            window[n / 2],
            window[n * 9 / 10],
            window[(n * 99).div_ceil(100) - 1],
            window[n - 1]
        );
        // Straight to the handle: libtest captures only the print macros.
        {
            use std::io::Write as _;
            let _ = std::io::stderr().write_all(format!("DIAGLINE {line}").as_bytes());
        }
        if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
            use std::io::Write as _;
            let _ = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(summary)
                .and_then(|mut file| file.write_all(line.as_bytes()));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diag_c27_load_virtual_sockets_on() {
    diag_load("vsock-on", &[]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diag_c27_load_virtual_sockets_dir_only() {
    diag_load("vsock-dir", &[("PU_DIAG_VSOCK", "dir")]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diag_c27_load_virtual_sockets_pipe_only() {
    diag_load("vsock-pipe", &[("PU_DIAG_VSOCK", "pipe")]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diag_c27_load_virtual_sockets_bind_only() {
    diag_load("vsock-bind", &[("PU_DIAG_VSOCK", "bind")]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diag_c27_load_virtual_sockets_off() {
    diag_load("vsock-off", &[("PU_DIAG_VSOCK_OFF", "1")]).await;
}
