//! V9: a signed policy spreads by itself between real `pu-engine` daemons
//! in a mesh with no hub. The daemons are the `pu-engine` binary beside `pu`
//! (see `mesh_p3_e2e.rs`); discovery is off, so each machine dials only the
//! addresses a test gives it.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[path = "../../pu-engine/tests/support/mesh_join.rs"]
mod mesh_join;

struct Daemon {
    name: String,
    home: TempDir,
    child: Option<tokio::process::Child>,
}

impl Daemon {
    async fn start(name: &str) -> Self {
        Self::start_on(name, 0).await
    }

    /// [`Self::start`], listening on `port`: the same one after a stop.
    async fn start_on(name: &str, port: u16) -> Self {
        let home = TempDir::new_in("/tmp").unwrap();
        std::fs::create_dir_all(home.path().join(".pu")).unwrap();
        std::fs::write(
            home.path().join(".pu/agent-settings.yaml"),
            format!("meshPort: {port}\n"),
        )
        .unwrap();
        let mut daemon = Self {
            name: name.into(),
            home,
            child: None,
        };
        daemon.run().await;
        daemon
    }

    /// Start the daemon on its home, as after a stop.
    async fn run(&mut self) {
        let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
        assert!(engine.exists(), "build pu-engine first: {engine:?}");
        self.child = Some(
            tokio::process::Command::from(test_isolation::program(engine, self.home.path()))
                .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
                .arg("--socket")
                .arg(self.socket())
                .env("PU_MACHINE_KEY", "file")
                .env("PU_MESH_HOSTS", "127.0.0.1")
                .env("PU_MESH_DISCOVERY", "off")
                .env("PU_COMPUTER_NAME", &self.name)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap(),
        );
        eventually("the daemon answers", async || {
            matches!(
                try_send(&self.socket(), &Request::Health).await,
                Ok(Response::HealthReport { .. })
            )
        })
        .await;
    }

    async fn stop(&mut self) {
        let _ = try_send(&self.socket(), &Request::Shutdown).await;
        let mut child = self.child.take().unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join(".pu/daemon.sock")
    }

    async fn send(&self, request: Value) -> Value {
        let request: Request = serde_json::from_value(request).unwrap();
        serde_json::to_value(try_send(&self.socket(), &request).await.unwrap()).unwrap()
    }

    async fn ok(&self, request: Value) -> Value {
        let answer = self.send(request).await;
        assert_ne!(answer["type"], "error", "{}: {answer}", self.name);
        answer
    }

    async fn version(&self) -> Value {
        self.ok(json!({"type": "mesh_policy_get"})).await["version"].clone()
    }

    async fn id(&self) -> String {
        let status = self.ok(json!({"type": "mesh_status"})).await;
        status["mesh"]["member_id"].as_str().unwrap().to_string()
    }

    /// Make this machine, an admin, the hub.
    async fn be_the_hub(&self) {
        let addresses = self.ok(json!({"type": "mesh_status"})).await["listening"].clone();
        self.ok(json!({"type": "mesh_hub_set", "member": self.id().await,
                       "addresses": addresses}))
            .await;
    }

    /// Join `admin`'s mesh with its code, which leaves its address here.
    async fn join(&self, admin: &Daemon) {
        mesh_join::join(&admin.socket(), &self.socket()).await;
    }

    /// Lose the address of `other`, and any session with it.
    async fn forget(&mut self, other: &Daemon) {
        self.ok(json!({"type": "mesh_peer_remove", "member": other.id().await}))
            .await;
        self.stop().await;
        self.run().await;
    }

    /// Know where to dial `other`.
    async fn can_dial(&self, other: &Daemon) {
        eventually("it listens", async || {
            other.ok(json!({"type": "mesh_status"})).await["listening"][0].is_string()
        })
        .await;
        let status = other.ok(json!({"type": "mesh_status"})).await;
        self.ok(json!({"type": "mesh_peer_add", "member": other.id().await,
                       "address": status["listening"][0]}))
            .await;
    }

    async fn has(&self, version: &Value) {
        eventually(&format!("{} has {version}", self.name), async || {
            self.version().await == *version
        })
        .await;
    }

    async fn call(&self, member: &str) -> Value {
        self.send(
            json!({"type": "mesh_peer_call", "member": member, "request": {"type": "health"}}),
        )
        .await
    }

    fn audit(&self) -> String {
        std::fs::read_to_string(self.home.path().join(".pu/mesh/audit.log")).unwrap_or_default()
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

async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check().await {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `alpha` (the admin) and `charlie` can't reach each other: only `bravo`
/// reaches both. A revocation signed on alpha gets to charlie through
/// bravo, which then refuses the revoked machine. One that was off for the
/// next change catches up when it starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_no_hub_should_carry_a_revocation_through_another_machine() {
    let (a, b, mut c, d) = tokio::join!(
        Daemon::start("alpha"),
        Daemon::start("bravo"),
        Daemon::start("charlie"),
        Daemon::start("delta")
    );
    a.ok(json!({"type": "mesh_create", "name": "home"})).await;
    for joiner in [&b, &c, &d] {
        joiner.join(&a).await;
    }
    // The join is the last charlie hears from alpha itself.
    let a_id = a.id().await;
    c.forget(&a).await;
    let from_alpha = |c: &Daemon| c.audit().matches(&format!("peer={a_id}")).count();
    let while_joining = from_alpha(&c);
    c.can_dial(&b).await;
    d.can_dial(&c).await;
    let all = a.version().await;
    c.has(&all).await;
    let (c_id, d_id) = (c.id().await, d.id().await);
    // Delta may have asked before charlie knew it, and holds that answer for
    // a few seconds.
    eventually("charlie lets delta in", async || {
        d.call(&c_id).await["type"] == "health_report"
    })
    .await;

    a.ok(json!({"type": "mesh_revoke", "member": d_id, "reason": "lost"}))
        .await;
    c.has(&a.version().await).await;
    let refused = d.call(&c_id).await;
    assert_eq!(refused["type"], "error", "{refused}");
    eventually("charlie refuses delta as revoked", async || {
        let _ = d.call(&c_id).await;
        c.audit().lines().any(|line| {
            line.contains(&format!("peer={d_id}")) && line.contains("outcome=error:REVOKED")
        })
    })
    .await;
    assert_eq!(
        from_alpha(&c),
        while_joining,
        "alpha never reached charlie itself"
    );

    c.stop().await;
    a.ok(json!({"type": "mesh_rename", "member": c_id, "name": "attic"}))
        .await;
    let latest = a.version().await;
    b.has(&latest).await;
    c.run().await;
    c.has(&latest).await;
}

/// A machine that runs but can't be reached misses the change, and gets it
/// as soon as there is a way to reach the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_out_of_reach_should_catch_up_once_it_is_reachable() {
    let (a, mut c, d) = tokio::join!(
        Daemon::start("alpha"),
        Daemon::start("charlie"),
        Daemon::start("delta")
    );
    a.ok(json!({"type": "mesh_create", "name": "home"})).await;
    d.join(&a).await;
    c.join(&a).await;
    c.forget(&a).await;
    let old = c.version().await;
    a.ok(json!({"type": "mesh_revoke", "member": d.id().await, "reason": "lost"}))
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(c.version().await, old, "nobody can reach charlie yet");
    c.can_dial(&a).await;
    c.has(&a.version().await).await;
}

/// Both `admins`, as every one of `machines` lists them, and no conflict.
async fn all_list(machines: &[&Daemon], admins: &[&str]) {
    let mut admins = admins.to_vec();
    admins.sort_unstable();
    for machine in machines {
        eventually(&format!("{} lists {admins:?}", machine.name), async || {
            let status = machine.ok(json!({"type": "mesh_status"})).await;
            let mut listed: Vec<&str> = status["policy"]["members"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|member| member["admin"] == true)
                .map(|member| member["id"].as_str().unwrap())
                .collect();
            listed.sort_unstable();
            assert!(status["policy_conflict"].is_null(), "{status}");
            listed == admins
        })
        .await;
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// The recovery key used on `daemon`, every other admin staying one.
async fn recover(daemon: &Daemon, key: &str) -> Value {
    let status = daemon.ok(json!({"type": "mesh_status"})).await;
    let me = &status["mesh"]["member_id"];
    let admins = status["admins"].as_array().unwrap().iter();
    let keep: Vec<&Value> = admins
        .map(|a| &a["member_id"])
        .filter(|id| *id != me)
        .collect();
    daemon
        .send(json!({"type": "mesh_recover", "recovery_key": key, "keep": keep}))
        .await
}

/// The recovery key makes a machine that joined with a code an admin, and
/// every machine then lists both, through the hub, which can be the other
/// admin.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_recovery_key_on_a_joined_machine_should_make_every_machine_list_both_admins() {
    let (a, b, c) = tokio::join!(
        Daemon::start("alpha"),
        Daemon::start("bravo"),
        Daemon::start("charlie")
    );
    let made = a.ok(json!({"type": "mesh_create", "name": "home"})).await;
    let key = made["recovery_key"].as_str().unwrap();
    b.join(&a).await;
    c.join(&a).await;
    a.be_the_hub().await;
    b.has(&a.version().await).await;
    let (a_id, b_id) = (a.id().await, b.id().await);

    let answer = recover(&b, key).await;
    assert_eq!(answer["mesh"]["admin"], true, "{answer}");
    all_list(&[&a, &b, &c], &[&a_id, &b_id]).await;
    // Either admin's next change reaches every machine.
    for (admin, name) in [(&b, "den"), (&a, "attic")] {
        admin
            .ok(json!({"type": "mesh_rename", "member": c.id().await, "name": name}))
            .await;
        let version = admin.version().await;
        for machine in [&a, &b, &c] {
            machine.has(&version).await;
        }
    }
}

/// The other admin, and hub, is off when the key is used: it takes the new
/// admins when it is back, even over a change of its own nobody had seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_other_admin_off_should_list_both_admins_once_it_is_back() {
    let (mut a, mut b, c) = tokio::join!(
        Daemon::start_on("alpha", free_port()),
        Daemon::start_on("bravo", free_port()),
        Daemon::start("charlie")
    );
    let made = a.ok(json!({"type": "mesh_create", "name": "home"})).await;
    let key = made["recovery_key"].as_str().unwrap();
    b.join(&a).await;
    c.join(&a).await;
    a.be_the_hub().await;
    b.has(&a.version().await).await;
    c.has(&a.version().await).await;
    let (a_id, b_id) = (a.id().await, b.id().await);

    b.stop().await;
    a.ok(json!({"type": "mesh_rename", "member": b_id, "name": "den"}))
        .await;
    a.stop().await;
    b.run().await;
    let answer = recover(&b, key).await;
    assert_eq!(answer["mesh"]["admin"], true, "{answer}");
    a.run().await;
    all_list(&[&a, &b, &c], &[&a_id, &b_id]).await;
}

/// A machine removed while it was off never heard it: no other machine
/// would take its admin set, so the key is refused and says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_removed_while_off_should_refuse_the_recovery_key_and_say_so() {
    let (a, mut b) = tokio::join!(
        Daemon::start_on("alpha", free_port()),
        Daemon::start_on("bravo", free_port())
    );
    let made = a.ok(json!({"type": "mesh_create", "name": "home"})).await;
    let key = made["recovery_key"].as_str().unwrap();
    b.join(&a).await;
    let a_id = a.id().await;
    let b_id = b.id().await;
    b.stop().await;
    a.ok(json!({"type": "mesh_revoke", "member": b_id, "reason": "lost"}))
        .await;
    b.run().await;
    let refused = recover(&b, key).await;
    assert_eq!(refused["code"], "REVOKED", "{refused}");
    assert_eq!(refused["detail"]["member_id"], a_id, "{refused}");
    let status = b.ok(json!({"type": "mesh_status"})).await;
    assert_eq!(status["mesh"]["admin"], false, "{status}");
}

/// A key that isn't one, and another mesh's, are told apart, at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_wrong_recovery_key_should_say_which_way_it_is_wrong() {
    let (a, b, c) = tokio::join!(
        Daemon::start("alpha"),
        Daemon::start("bravo"),
        Daemon::start("charlie")
    );
    a.ok(json!({"type": "mesh_create", "name": "home"})).await;
    let other = c.ok(json!({"type": "mesh_create", "name": "other"})).await;
    b.join(&a).await;
    let refused = recover(&b, "ABCDE-FGHIJ").await;
    assert_eq!(refused["code"], "RECOVERY_KEY_INVALID", "{refused}");
    let refused = recover(&b, other["recovery_key"].as_str().unwrap()).await;
    assert_eq!(refused["code"], "RECOVERY_KEY_OTHER_MESH", "{refused}");
}
