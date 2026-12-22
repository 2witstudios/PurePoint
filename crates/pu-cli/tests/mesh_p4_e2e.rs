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
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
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
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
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
    // Where to dial the admin, as discovery would say.
    eventually("the admin listens", Duration::from_secs(10), async || {
        admin.status().await["listening"][0].is_string()
    })
    .await;
    let status = admin.status().await;
    let added = computer
        .send(
            json!({"type": "mesh_peer_add", "member": status["mesh"]["member_id"],
                     "address": status["listening"][0]}),
        )
        .await;
    assert_ne!(added["type"], "error", "{added}");
}

/// Waits until each of `members` holds the admin's newest policy, which
/// reaches it by itself (V9).
async fn policy_reaches(admin: &Daemon, members: &[&Daemon]) {
    let version = admin.status().await["mesh"]["policy_version"].clone();
    for member in members {
        eventually("the policy arrives", Duration::from_secs(15), async || {
            member.status().await["mesh"]["policy_version"] == version
        })
        .await;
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

/// An attach to `agent` on `member`, relayed through `daemon`
/// (`MeshPeerCall`): its stream's bytes as they come.
struct Attach {
    read: tokio::io::BufReader<pu_transport::ReadHalf>,
    _write: pu_transport::WriteHalf,
}

struct Ended {
    bytes: Vec<u8>,
    closed: bool,
}

impl Attach {
    async fn open(daemon: &Daemon, member: &str, agent: &str) -> Self {
        let stream = pu_transport::connect(&Endpoint::for_socket(&daemon.socket).unwrap())
            .await
            .unwrap();
        let (read, mut write) = stream.into_split();
        let call = json!({"type": "mesh_peer_call", "member": member,
                          "request": {"type": "attach", "agent_id": agent, "replay": "full"}});
        write
            .write_all(format!("{call}\n").as_bytes())
            .await
            .unwrap();
        let mut read = BufReader::new(read);
        let mut first = String::new();
        read.read_line(&mut first).await.unwrap();
        assert!(first.contains("attach_ready"), "{first}");
        Self {
            read,
            _write: write,
        }
    }

    /// The next stream line, within `left`: `Ok(Some(bytes))` for output,
    /// `Ok(None)` for another line, `Err(true)` at the end of the stream
    /// (or its closing error line), `Err(false)` when `left` passes.
    async fn next(&mut self, left: Duration) -> Result<Option<Vec<u8>>, bool> {
        let mut line = String::new();
        match tokio::time::timeout(left, self.read.read_line(&mut line)).await {
            Err(_) => Err(false),
            Ok(Ok(0)) | Ok(Err(_)) => Err(true),
            Ok(Ok(_)) => match serde_json::from_str::<Response>(line.trim()) {
                Ok(Response::Output { data, .. }) => Ok(Some(data)),
                Ok(Response::Error { .. }) => Err(true),
                _ => Ok(None),
            },
        }
    }

    /// The output that arrives within `wait`.
    async fn read_for(&mut self, wait: Duration) -> Vec<u8> {
        let mut out = Vec::new();
        let deadline = Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.next(left).await {
                Ok(Some(data)) => out.extend_from_slice(&data),
                Ok(None) => {}
                Err(_) => break,
            }
        }
        out
    }

    /// Read output until the stream ends (`closed`), or `wait` passes.
    async fn until_end(&mut self, wait: Duration) -> Ended {
        let mut bytes = Vec::new();
        let deadline = Instant::now() + wait;
        loop {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Ended {
                    bytes,
                    closed: false,
                };
            };
            match self.next(left).await {
                Ok(Some(data)) => bytes.extend_from_slice(&data),
                Ok(None) => {}
                Err(closed) => return Ended { bytes, closed },
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_should_meet_c40() {
    // 1. H makes the mesh and turns hub mode on; A and B join; both link.
    let port = free_port();
    let mut h = Daemon::start("hotel", &format!("meshPort: {port}\n"), &[]).await;
    let a = Daemon::start("alpha", "meshPort: 0\n", &[("PU_MESH_LISTEN", "off")]).await;
    let b = Daemon::start("bravo", "meshPort: 0\n", &[]).await;
    let created = h.send(json!({"type": "mesh_create", "name": "home"})).await;
    let paper = created["recovery_key"]
        .as_str()
        .unwrap_or_else(|| panic!("{created}"))
        .to_string();
    join(&h, &a).await;
    join(&h, &b).await;
    let hub_address = format!("127.0.0.1:{port}");
    let on = h
        .pu(&["mesh", "hub", "on", "--address", &hub_address])
        .await;
    assert!(on.ok, "{on:?}");
    policy_reaches(&h, &[&a, &b]).await;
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
        .send(json!({"type": "mesh_grant", "grant": {"from": b_id, "to": a_id, "ops": ["input", "attach"]}}))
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

    // 3 and 4. An attach from B to A through H is open when H stops: it
    // ends visibly. A keeps running; input B sent before, and input A takes
    // meanwhile, are each written once. H comes back, both relink, and
    // B's reattach resumes by byte offset: what B saw is a prefix of the
    // buffer, and nothing is repeated or lost.
    let mut attach = Attach::open(&b, &a_id, &agent).await;
    let seen_before = attach.read_for(Duration::from_millis(800)).await;
    assert!(
        String::from_utf8_lossy(&seen_before).contains("hub-marker-one"),
        "attached"
    );
    let sent = b
        .pu(&["send", &format!("alpha:{agent}"), "hub-marker-two"])
        .await;
    assert!(sent.ok, "{sent:?}");
    eventually(
        "the second send arrives",
        Duration::from_secs(10),
        async || occurrences(&a, &agent, "hub-marker-two").await > 0,
    )
    .await;
    let mut seen = seen_before;
    seen.extend(attach.read_for(Duration::from_millis(500)).await);
    h.stop().await;
    let ended = attach.until_end(Duration::from_secs(10)).await;
    seen.extend(ended.bytes);
    assert!(ended.closed, "the attach ends visibly when the hub goes");
    let local = a.send(json!({"type": "health"})).await;
    assert_eq!(local["type"], "health_report", "A keeps running");
    let down = b.pu(&["logs", &format!("alpha:{agent}")]).await;
    assert!(
        !down.ok && down.stderr.contains("PEER_UNREACHABLE"),
        "{down:?}"
    );
    assert!(down.took < Duration::from_secs(12), "{down:?}");
    a.send(json!({"type": "input", "agent_id": agent, "data": hex("hub-marker-three\r"), "submit": false}))
        .await;
    h.run().await;
    eventually("A and B relink", Duration::from_secs(25), async || {
        a.linked().await && b.linked().await
    })
    .await;
    let mut again = Attach::open(&b, &a_id, &agent).await;
    let replayed = again.read_for(Duration::from_millis(800)).await;
    assert!(
        replayed.len() >= seen.len(),
        "the buffer holds at least what was seen"
    );
    assert_eq!(
        &replayed[..seen.len()],
        &seen[..],
        "resumed at byte {}: nothing changed before it",
        seen.len()
    );
    let tail = String::from_utf8_lossy(&replayed[seen.len()..]).into_owned();
    assert!(
        tail.contains("hub-marker-three"),
        "the input A took meanwhile follows: {tail:?}"
    );
    for marker in ["hub-marker-one", "hub-marker-two", "hub-marker-three"] {
        let on_a = occurrences(&a, &agent, marker).await;
        let through = String::from_utf8_lossy(&replayed).matches(marker).count();
        assert_eq!(through, on_a, "{marker}: written once, read back the same");
    }
    drop(again);

    // 6. Revoking C on H, within a second: its link, a splice to it (B's
    // attach to C) and a splice from it (C's attach to A, closed by A,
    // which the revocation reaches through the hub) all end.
    let c = Daemon::start("charlie", "meshPort: 0\n", &[("PU_MESH_LISTEN", "off")]).await;
    join(&h, &c).await;
    policy_reaches(&h, &[&c]).await;
    eventually("C links", Duration::from_secs(5), async || c.linked().await).await;
    let c_id = c.member_id().await;
    let (_c_project, c_agent) = agent_on(&c).await;
    let reads = h
        .send(json!({"type": "mesh_grant", "grant": {"from": "*computers", "to": "*computers", "ops": ["attach"]}}))
        .await;
    assert_ne!(reads["type"], "error", "{reads}");
    eventually(
        "everyone has the grant",
        Duration::from_secs(5),
        async || {
            let v = h.status().await["mesh"]["policy_version"].clone();
            a.status().await["mesh"]["policy_version"] == v
                && c.status().await["mesh"]["policy_version"] == v
        },
    )
    .await;
    let mut to_c = Attach::open(&b, &c_id, &c_agent).await;
    let mut from_c = Attach::open(&c, &a_id, &agent).await;
    to_c.read_for(Duration::from_millis(300)).await;
    from_c.read_for(Duration::from_millis(300)).await;
    let revoked = h.send(json!({"type": "mesh_revoke", "member": c_id})).await;
    assert_ne!(revoked["type"], "error", "{revoked}");
    let started = Instant::now();
    assert!(
        to_c.until_end(Duration::from_secs(1)).await.closed,
        "the splice to C ends"
    );
    assert!(
        from_c.until_end(Duration::from_secs(1)).await.closed,
        "the splice from C ends"
    );
    assert!(
        started.elapsed() <= Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    let presence = h.send(json!({"type": "mesh_presence"})).await;
    assert!(!presence.to_string().contains(&c_id), "{presence}");

    // 7 runs as `given_32_concurrent_splices_should_keep_the_hubs_status_within_c15`
    // (pu-engine, mesh::link tests): 32 real splices at once need the
    // per-source caps raised, which this one-host run can't do per daemon.

    // 5. B, an admin that isn't the hub, moves the hub to itself: A relinks
    // to B, and B reaches A through its own front door. Then H, an admin
    // that is no longer the hub, turns it off, and every link ends.
    // B becomes an admin with the paper key (MESH-ISSUE.23).
    let recovered = b
        .send(json!({"type": "mesh_recover", "recovery_key": paper}))
        .await;
    assert_ne!(recovered["type"], "error", "{recovered}");
    let b_address = b.status().await["listening"][0]
        .as_str()
        .unwrap()
        .to_string();
    let moved = b
        .pu(&["mesh", "hub", "set", "bravo", "--address", &b_address])
        .await;
    assert!(moved.ok, "{moved:?}");
    eventually("A links to B", Duration::from_secs(10), async || {
        let status = a.status().await;
        status["hub"]["member_id"] == b_id.as_str() && status["hub"]["linked"] == true
    })
    .await;
    eventually("H links to B", Duration::from_secs(10), async || {
        let status = h.status().await;
        status["hub"]["is_hub"] == false && status["hub"]["linked"] == true
    })
    .await;
    let logs = b.pu(&["logs", &format!("alpha:{agent}")]).await;
    assert!(logs.ok, "{logs:?}");
    let presence = b.pu(&["mesh", "hub", "presence", "--json"]).await;
    assert!(
        presence.ok && presence.stdout.contains(&a_id),
        "{presence:?}"
    );
    let off = h.pu(&["mesh", "hub", "off"]).await;
    assert!(off.ok, "{off:?}");
    eventually("no hub anywhere", Duration::from_secs(10), async || {
        let (a, b) = (a.status().await, b.status().await);
        a["hub"].is_null() && b["hub"].is_null()
    })
    .await;
}

/// C40 for ruling 13 (MESH-ISSUE.48): the new hub's daemon is down for the
/// whole move, past `HANDOVER_GRACE` (2 s), so the old hub's handover never
/// reaches it. When it comes back, the first refusal teaches it the move
/// (from a member that has it, or from the old hub, which hands it on), and
/// every member links to it within 5 s, with nobody applying it by hand.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_new_hub_down_for_the_move_should_take_every_link_when_it_returns() {
    let port = free_port();
    let b_port = free_port();
    let h = Daemon::start("hotel", &format!("meshPort: {port}\n"), &[]).await;
    let a = Daemon::start("alpha", "meshPort: 0\n", &[("PU_MESH_LISTEN", "off")]).await;
    let mut b = Daemon::start("bravo", &format!("meshPort: {b_port}\n"), &[]).await;
    h.send(json!({"type": "mesh_create", "name": "home"})).await;
    join(&h, &a).await;
    join(&h, &b).await;
    let hub_address = format!("127.0.0.1:{port}");
    let on = h
        .pu(&["mesh", "hub", "on", "--address", &hub_address])
        .await;
    assert!(on.ok, "{on:?}");
    policy_reaches(&h, &[&a, &b]).await;
    eventually("A and B link", Duration::from_secs(5), async || {
        a.linked().await && b.linked().await
    })
    .await;
    let b_id = b.member_id().await;
    let b_address = b.status().await["listening"][0]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(b_address, format!("127.0.0.1:{b_port}"));

    // B is down; H moves the hub to it, and hands the move to A only.
    b.stop().await;
    let moved = h
        .pu(&["mesh", "hub", "set", "bravo", "--address", &b_address])
        .await;
    assert!(moved.ok, "{moved:?}");
    let version = h.status().await["mesh"]["policy_version"].clone();
    eventually("A has the move", Duration::from_secs(5), async || {
        a.status().await["mesh"]["policy_version"] == version
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    // B comes back still naming H the hub.
    b.run().await;
    eventually(
        "A and H link to B within 5 s",
        Duration::from_secs(5),
        async || {
            let (a, h) = (a.status().await, h.status().await);
            a["hub"]["member_id"] == b_id.as_str()
                && a["hub"]["linked"] == true
                && h["hub"]["is_hub"] == false
                && h["hub"]["linked"] == true
        },
    )
    .await;
    let status = b.status().await;
    assert_eq!(status["mesh"]["policy_version"], version, "{status}");
    assert_eq!(status["hub"]["is_hub"], true, "{status}");
    // The audit is written in batches: wait for the refusal's line.
    let carried = async || {
        let learned =
            std::fs::read_to_string(b.home.join(".pu/mesh/audit.log")).unwrap_or_default();
        let handed = std::fs::read_to_string(h.home.join(".pu/mesh/audit.log")).unwrap_or_default();
        learned.contains("NOT_THE_HUB;policy:learned:")
            || handed.contains("NOT_THE_HUB;policy:handed:")
    };
    eventually(
        "a refusal carried the move (B's or H's audit)",
        Duration::from_secs(5),
        carried,
    )
    .await;
}
