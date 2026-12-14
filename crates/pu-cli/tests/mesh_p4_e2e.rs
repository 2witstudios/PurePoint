//! C40 (Rev 2.7): what MESH-ACCEPT proves for P4, over real `pu-engine`
//! daemons on loopback, driven through the `pu` CLI and IPC only.
//!
//! - H is the hub. A runs with its listener off (`PU_MESH_LISTEN=off`), so
//!   it reports no address and the hub route is the only way to it: the
//!   loopback-only stand-in for a computer behind NAT.
//! - The daemons are the `pu-engine` binary beside `pu` (see
//!   `mesh_p3_e2e.rs`).
//! - The contract names `pu-engine/tests`; the CLI's binary is needed, so
//!   it lives with C32 here.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn engine_binary() -> PathBuf {
    let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
    assert!(
        engine.exists(),
        "{} is missing: run `cargo build -p pu-engine`",
        engine.display()
    );
    engine
}

struct Daemon {
    name: String,
    home: PathBuf,
    socket: PathBuf,
    env: Vec<(String, String)>,
    child: Option<tokio::process::Child>,
    _dir: Option<TempDir>,
}

impl Daemon {
    /// A daemon called `name` with `settings` (agent-settings.yaml) and
    /// extra `env`.
    async fn start(name: &str, settings: &str, env: &[(&str, &str)]) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::write(home.join(".pu/agent-settings.yaml"), settings).unwrap();
        let mut daemon = Self {
            name: name.into(),
            socket: home.join(".pu").join("daemon.sock"),
            home,
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            child: None,
            _dir: Some(dir),
        };
        daemon.run().await;
        daemon
    }

    async fn run(&mut self) {
        let mut command = tokio::process::Command::new(engine_binary());
        command
            .arg("--socket")
            .arg(&self.socket)
            .env("HOME", &self.home)
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_HOSTS", "127.0.0.1")
            .env("PU_MESH_DISCOVERY", "off")
            .env("PU_COMPUTER_NAME", &self.name)
            .env_remove("PU_MESH_PEER_VERSIONS")
            .env_remove("PU_MESH_LISTEN")
            .env_remove("PU_MESH_HUB_ADDRESSES")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        self.child = Some(command.spawn().unwrap());
        tokio::time::timeout(Duration::from_secs(20), async {
            while !matches!(
                try_send(&self.socket, &Request::Health).await,
                Ok(Response::HealthReport { .. })
            ) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the daemon never answered health");
    }

    async fn stop(&mut self) {
        let _ = try_send(&self.socket, &Request::Shutdown).await;
        if let Some(mut child) = self.child.take() {
            let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
            let _ = child.kill().await;
        }
    }

    async fn send(&self, request: Value) -> Value {
        let request: Request = serde_json::from_value(request).unwrap();
        serde_json::to_value(try_send(&self.socket, &request).await.unwrap()).unwrap()
    }

    async fn pu(&self, args: &[&str]) -> Run {
        let started = Instant::now();
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"))
            .arg("--socket")
            .arg(&self.socket)
            .args(args)
            .env("HOME", &self.home)
            .env_remove("PU_AGENT_ID")
            .env_remove("PU_PROJECT_ROOT")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        Run {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            took: started.elapsed(),
        }
    }

    async fn status(&self) -> Value {
        self.send(json!({"type": "mesh_status"})).await
    }

    async fn linked(&self) -> bool {
        self.status().await["hub"]["linked"] == true
    }

    async fn member_id(&self) -> String {
        self.status().await["mesh"]["member_id"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

#[derive(Debug)]
struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
    took: Duration,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("not JSON ({e}): {self:?}"))
    }
}

async fn try_send(socket: &Path, request: &Request) -> std::io::Result<Response> {
    let stream = pu_transport::connect(&Endpoint::for_socket(socket)?).await?;
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all((serde_json::to_string(request)? + "\n").as_bytes())
        .await?;
    let mut reply = String::new();
    BufReader::new(reader).read_line(&mut reply).await?;
    Ok(serde_json::from_str(&reply)?)
}

async fn eventually(what: &str, wait: Duration, mut check: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + wait;
    while !check().await {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A free loopback port, so the hub keeps one address across a restart.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// `computer` joins `admin`'s mesh offline.
async fn join(admin: &Daemon, computer: &Daemon) {
    let request = computer.send(json!({"type": "mesh_join"})).await["request"].clone();
    let signed = admin
        .send(json!({"type": "mesh_sign", "request": request}))
        .await;
    let joined = computer
        .send(json!({"type": "mesh_join", "bundle": signed["bundle"]}))
        .await;
    assert_eq!(joined["type"], "mesh_result", "{joined}");
}

/// The admin's newest policy, applied on each of `members` (P1's file
/// path; the hub hands on everything after the first link).
async fn push_policy(admin: &Daemon, members: &[&Daemon]) {
    let policy = admin.send(json!({"type": "mesh_policy_get"})).await;
    for member in members {
        let applied = member
            .send(json!({"type": "mesh_policy_apply", "envelope": policy["envelope"]}))
            .await;
        // A joiner's bundle may already carry the newest policy.
        let current = applied["message"]
            .as_str()
            .is_some_and(|m| m.contains("not newer"));
        assert!(applied["type"] != "error" || current, "{applied}");
    }
}

/// A terminal agent running `cat` in a fresh project on `daemon`.
async fn agent_on(daemon: &Daemon) -> (TempDir, String) {
    let dir = TempDir::new().unwrap();
    let root = pu_core::canon::canonicalize(dir.path())
        .unwrap()
        .to_string_lossy()
        .to_string();
    daemon
        .send(json!({"type": "init", "project_root": root}))
        .await;
    let agent = daemon
        .send(
            json!({"type": "spawn", "project_root": root, "agent": "terminal",
                     "prompt": "", "root": true, "command": "/bin/cat"}),
        )
        .await["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    (dir, agent)
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

async fn occurrences(daemon: &Daemon, agent: &str, marker: &str) -> usize {
    daemon
        .send(json!({"type": "logs", "agent_id": agent, "tail": 100_000}))
        .await
        .to_string()
        .matches(marker)
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_should_meet_c40() {
    // 1. H makes the mesh and turns hub mode on; A and B join; both link.
    let port = free_port();
    let mut h = Daemon::start("hotel", &format!("meshPort: {port}\n"), &[]).await;
    let a = Daemon::start("alpha", "meshPort: 0\n", &[("PU_MESH_LISTEN", "off")]).await;
    let b = Daemon::start("bravo", "meshPort: 0\n", &[]).await;
    h.send(json!({"type": "mesh_create", "name": "home"})).await;
    join(&h, &a).await;
    join(&h, &b).await;
    let hub_address = format!("127.0.0.1:{port}");
    let on = h
        .pu(&["mesh", "hub", "on", "--address", &hub_address])
        .await;
    assert!(on.ok, "{on:?}");
    push_policy(&h, &[&a, &b]).await;
    eventually("A and B link", Duration::from_secs(5), async || {
        a.linked().await && b.linked().await
    })
    .await;
    let status = a.pu(&["mesh", "status"]).await;
    assert!(status.stdout.contains("linked"), "{status:?}");
    let a_id = a.member_id().await;
    let b_id = b.member_id().await;

    // 2. From B, A answers only over the hub route.
    let (_project, agent) = agent_on(&a).await;
    let mesh = b.pu(&["status", "--mesh", "--json"]).await;
    assert!(mesh.ok, "{mesh:?}");
    let alpha = mesh.json()["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["machine"]["name"] == "alpha")
        .cloned()
        .unwrap();
    assert_eq!(alpha["state"], "ok", "{alpha}");
    assert_eq!(alpha["route"], "hub", "{alpha}");
    let logs = b.pu(&["logs", &format!("alpha:{agent}"), "--json"]).await;
    assert!(logs.ok, "{logs:?}");
    let granted = h
        .send(json!({"type": "mesh_grant", "grant": {"from": b_id, "to": a_id, "ops": ["input"]}}))
        .await;
    assert_ne!(granted["type"], "error", "{granted}");
    eventually("A has the grant", Duration::from_secs(5), async || {
        a.status().await["mesh"]["policy_version"] == h.status().await["mesh"]["policy_version"]
    })
    .await;
    let sent = b
        .pu(&["send", &format!("alpha:{agent}"), "hub-marker-one"])
        .await;
    assert!(sent.ok, "{sent:?}");
    eventually("the send arrives", Duration::from_secs(10), async || {
        occurrences(&a, &agent, "hub-marker-one").await > 0
    })
    .await;
    let audit = std::fs::read_to_string(a.home.join(".pu/mesh/audit.log")).unwrap_or_default();
    assert!(
        audit.contains(&format!("peer={b_id}")),
        "B is the peer, not H"
    );

    // 3. H stops: A keeps running, B's calls fail visibly within the
    // deadline; H comes back and both relink.
    h.stop().await;
    let local = a.send(json!({"type": "health"})).await;
    assert_eq!(local["type"], "health_report");
    let down = b.pu(&["logs", &format!("alpha:{agent}")]).await;
    assert!(
        !down.ok && down.stderr.contains("PEER_UNREACHABLE"),
        "{down:?}"
    );
    assert!(down.took < Duration::from_secs(12), "{down:?}");
    // 4. Meanwhile A gets input locally; after the relink B reads each
    // line once.
    a.send(json!({"type": "input", "agent_id": agent, "data": hex("hub-marker-two\r"), "submit": false}))
        .await;
    h.run().await;
    eventually("A and B relink", Duration::from_secs(25), async || {
        a.linked().await && b.linked().await
    })
    .await;
    let logs = b.pu(&["logs", &format!("alpha:{agent}"), "--json"]).await;
    assert!(logs.ok, "{logs:?}");
    let text = logs.stdout;
    let one = occurrences(&a, &agent, "hub-marker-one").await;
    let two = occurrences(&a, &agent, "hub-marker-two").await;
    assert_eq!(
        text.matches("hub-marker-one").count(),
        one,
        "nothing repeated or lost"
    );
    assert_eq!(text.matches("hub-marker-two").count(), two);

    // 6. Revoking a member on H closes its link at once.
    let c = Daemon::start("charlie", "meshPort: 0\n", &[("PU_MESH_LISTEN", "off")]).await;
    join(&h, &c).await;
    push_policy(&h, &[&c]).await;
    eventually("C links", Duration::from_secs(5), async || c.linked().await).await;
    let c_id = c.member_id().await;
    let revoked = h.send(json!({"type": "mesh_revoke", "member": c_id})).await;
    assert_ne!(revoked["type"], "error", "{revoked}");
    eventually("C's link closes", Duration::from_secs(2), async || {
        let presence = h.send(json!({"type": "mesh_presence"})).await;
        !presence.to_string().contains(&c_id)
    })
    .await;

    // 7. H's local status stays within C15 while 32 calls splice through.
    let calls: Vec<_> = (0..32)
        .map(|_| {
            let socket = b.socket.clone();
            let a_id = a_id.clone();
            tokio::spawn(async move {
                let call: Request = serde_json::from_value(
                    json!({"type": "mesh_peer_call", "member": a_id, "request": {"type": "health"}}),
                )
                .unwrap();
                try_send(&socket, &call).await
            })
        })
        .collect();
    let mut samples = Vec::new();
    for _ in 0..30 {
        let started = Instant::now();
        let _ = h.send(json!({"type": "health"})).await;
        samples.push(started.elapsed());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for call in calls {
        let _ = call.await;
    }
    samples.sort();
    let p99 = samples[(samples.len() * 99).div_ceil(100) - 1];
    assert!(p99 <= Duration::from_millis(50), "H's local p99 {p99:?}");

    // 5. The hub moves to B: A relinks to B, and B reaches A through its
    // own front door.
    let b_address = b.status().await["listening"][0]
        .as_str()
        .unwrap()
        .to_string();
    let moved = h
        .pu(&["mesh", "hub", "set", "bravo", "--address", &b_address])
        .await;
    assert!(moved.ok, "{moved:?}");
    eventually("A links to B", Duration::from_secs(10), async || {
        let status = a.status().await;
        status["hub"]["member_id"] == b_id.as_str() && status["hub"]["linked"] == true
    })
    .await;
    let logs = b.pu(&["logs", &format!("alpha:{agent}")]).await;
    assert!(logs.ok, "{logs:?}");
    // H is an ordinary member now, linked to B, and B's presence lists A.
    eventually("H links to B", Duration::from_secs(10), async || {
        let status = h.status().await;
        status["hub"]["is_hub"] == false && status["hub"]["linked"] == true
    })
    .await;
    let presence = b.pu(&["mesh", "hub", "presence", "--json"]).await;
    assert!(
        presence.ok && presence.stdout.contains(&a_id),
        "{presence:?}"
    );
}
