//! C49 steps 1–2 (P5, Rev 2.8): the virtual machine socket (C41) over real
//! `pu-engine` daemons on loopback, driven through plain IPC and the `pu`
//! CLI, as a desktop app would drive it.
//!
//! - A makes the mesh (an admin), B joins and keeps A's address. B serves
//!   `~/.pu/mesh/machines/<A>/daemon.sock`, and every request on it runs on
//!   A as B (C26): A's grants for B decide.
//! - The daemons are the `pu-engine` binary beside `pu` (see
//!   `mesh_p3_e2e.rs`). Homes are under `/tmp`, so the virtual socket's
//!   path fits a Unix socket address on macOS too.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SETTINGS: &str = "meshPort: 0\n";

fn engine_binary() -> PathBuf {
    let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
    assert!(
        engine.exists(),
        "{} is missing: run `cargo build -p pu-engine` (workspace `cargo test --all-targets` builds it)",
        engine.display()
    );
    engine
}

struct Daemon {
    home: PathBuf,
    socket: PathBuf,
    child: Option<tokio::process::Child>,
    _dir: TempDir,
}

impl Daemon {
    async fn start(name: &str) -> Self {
        let dir = TempDir::new_in("/tmp").unwrap();
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::write(home.join(".pu/agent-settings.yaml"), SETTINGS).unwrap();
        let socket = home.join(".pu").join("daemon.sock");
        let child = tokio::process::Command::new(engine_binary())
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &home)
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_HOSTS", "127.0.0.1")
            .env("PU_MESH_DISCOVERY", "off")
            .env("PU_COMPUTER_NAME", name)
            .env_remove("PU_MESH_PEER_VERSIONS")
            .env_remove("PU_MESH_LISTEN")
            .env_remove("PU_MESH_HUB_ADDRESSES")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let daemon = Self {
            home,
            socket,
            child: Some(child),
            _dir: dir,
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            while !matches!(
                try_send(&daemon.socket, &Request::Health).await,
                Ok(Response::HealthReport { .. })
            ) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the daemon never answered health");
        daemon
    }

    async fn send(&self, request: Value) -> Value {
        let request: Request = serde_json::from_value(request).unwrap();
        serde_json::to_value(try_send(&self.socket, &request).await.unwrap()).unwrap()
    }

    /// `pu --socket <this daemon> <args>`, as a person on this computer.
    async fn pu(&self, args: &[&str]) -> std::process::Output {
        self.pu_via(&self.socket, args).await
    }

    /// `pu --socket <socket> <args>`, as a person on this computer.
    async fn pu_via(&self, socket: &Path, args: &[&str]) -> std::process::Output {
        tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"))
            .arg("--socket")
            .arg(socket)
            .args(args)
            .env("HOME", &self.home)
            .env_remove("PU_AGENT_ID")
            .env_remove("PU_PROJECT_ROOT")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap()
    }

    fn audit(&self) -> String {
        std::fs::read_to_string(self.home.join(".pu/mesh/audit.log")).unwrap_or_default()
    }

    async fn listening(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(address) =
                self.send(json!({"type": "mesh_status"})).await["listening"][0].as_str()
            {
                return address.to_string();
            }
            assert!(Instant::now() < deadline, "the mesh listener never bound");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The virtual socket this daemon serves for `member`.
    fn machine_socket(&self, member: &str) -> PathBuf {
        self.home
            .join(".pu/mesh/machines")
            .join(member)
            .join("daemon.sock")
    }

    async fn stop(&mut self) {
        let _ = try_send(&self.socket, &Request::Shutdown).await;
        if let Some(mut child) = self.child.take() {
            let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
        }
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

/// A connection to a virtual socket that stays open across requests, as an
/// app's machine connection does.
struct Machine {
    read: BufReader<pu_transport::ReadHalf>,
    write: pu_transport::WriteHalf,
}

impl Machine {
    async fn connect(path: &Path) -> Self {
        let stream = pu_transport::connect(&Endpoint::for_socket(path).unwrap())
            .await
            .unwrap();
        let (read, write) = stream.into_split();
        Self {
            read: BufReader::new(read),
            write,
        }
    }

    /// The next line, or `None` when the connection ended.
    async fn line(&mut self, within: Duration) -> Option<Value> {
        let mut line = String::new();
        match tokio::time::timeout(within, self.read.read_line(&mut line))
            .await
            .expect("no line in time")
        {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
        }
    }

    /// Writes one line and waits for no answer (a stream frame).
    async fn frame(&mut self, request: Value) {
        let mut line = serde_json::to_vec(&request).unwrap();
        line.push(b'\n');
        self.write.write_all(&line).await.unwrap();
    }

    async fn send(&mut self, request: Value) -> Value {
        self.frame(request).await;
        self.line(Duration::from_secs(15))
            .await
            .expect("the connection closed")
    }

    /// The error lines read over `within`; panics if the connection ends.
    async fn errors(&mut self, within: Duration) -> Vec<Value> {
        let deadline = Instant::now() + within;
        let mut errors = Vec::new();
        loop {
            let mut line = String::new();
            let read = tokio::time::timeout_at(deadline.into(), self.read.read_line(&mut line));
            match read.await {
                Err(_) => return errors,
                Ok(Ok(0)) | Ok(Err(_)) => panic!("the stream closed: {errors:?}"),
                Ok(Ok(_)) => {
                    let value: Value = serde_json::from_str(&line).unwrap();
                    if value["type"] == "error" {
                        errors.push(value);
                    }
                }
            }
        }
    }
}

fn member_id(result: &Value) -> String {
    result["mesh"]["member_id"].as_str().unwrap().to_string()
}

/// A makes the mesh, `joiners` join it and keep A's address.
async fn mesh(a: &Daemon, joiners: &[&Daemon]) -> (String, Vec<String>) {
    let a_id = member_id(&a.send(json!({"type": "mesh_create", "name": "home"})).await);
    let a_address = a.listening().await;
    let mut ids = Vec::new();
    for joiner in joiners {
        let request = joiner.send(json!({"type": "mesh_join"})).await["request"].clone();
        let signed = a
            .send(json!({"type": "mesh_sign", "request": request}))
            .await;
        ids.push(signed["member_id"].as_str().unwrap().to_string());
        joiner
            .send(json!({"type": "mesh_join", "bundle": signed["bundle"]}))
            .await;
        joiner
            .send(json!({"type": "mesh_peer_add", "member": a_id, "address": a_address}))
            .await;
    }
    (a_id, ids)
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check() {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A git project with one commit, registered on `daemon`, with a terminal
/// agent running `cat`.
async fn project_with_agent(daemon: &Daemon) -> (TempDir, String, String, String) {
    let dir = git_project();
    let root = root_of(&dir);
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
    let deadline = Instant::now() + Duration::from_secs(15);
    let project_id = loop {
        let inventory = daemon
            .send(json!({"type": "inventory", "kind": "projects"}))
            .await;
        if let Some(id) = project_id(&inventory, &root) {
            break id;
        }
        assert!(Instant::now() < deadline, "no project ID: {inventory}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    (dir, root, agent, project_id)
}

fn git_project() -> TempDir {
    let dir = TempDir::new().unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
    }
    dir
}

fn root_of(dir: &TempDir) -> String {
    pu_core::canon::canonicalize(dir.path())
        .unwrap()
        .to_string_lossy()
        .to_string()
}

fn project_id(inventory: &Value, root: &str) -> Option<String> {
    inventory["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["project_root"] == root)
        .and_then(|p| p["project_id"].as_str().map(str::to_string))
}

fn audit_ops(audit: &str, op: &str) -> usize {
    audit
        .lines()
        .filter(|line| line.contains(&format!(" op={op} ")))
        .count()
}

/// How often `marker` shows in the agent's output, read on its own computer.
async fn occurrences(daemon: &Daemon, agent: &str, marker: &str) -> usize {
    daemon
        .send(json!({"type": "logs", "agent_id": agent, "tail": 100_000}))
        .await
        .to_string()
        .matches(marker)
        .count()
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

async fn grant(a: &Daemon, from: &str, to: &str, how: &[&str]) {
    let mut args = vec!["mesh", "grant", "--from", from, "--to", to];
    args.extend_from_slice(how);
    let output = a.pu(&args).await;
    assert!(output.status.success(), "{output:?}");
}

/// C49 step 1: B drives A through `~/.pu/mesh/machines/<A>/daemon.sock`
/// with plain IPC, as B, and A's grants decide.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_virtual_socket_should_drive_another_computer_as_this_one() {
    let mut a = Daemon::start("alpha").await;
    let mut b = Daemon::start("bravo").await;
    let (a_id, ids) = mesh(&a, &[&b]).await;
    let b_id = ids[0].clone();
    let to_a = b.machine_socket(&a_id);
    until("B serves A's virtual socket", || to_a.exists()).await;
    assert!(
        !b.machine_socket(&b_id).exists(),
        "no socket for this computer"
    );
    let (_project, root, agent, project) = project_with_agent(&a).await;

    let mut machine = Machine::connect(&to_a).await;
    // Health is A's.
    let health = machine.send(json!({"type": "health"})).await;
    assert_eq!(health["type"], "health_report", "{health}");
    assert_eq!(health["machine_id"], a_id.as_str());
    // Status and inventory on the same connection match A's own answers.
    let remote = machine
        .send(json!({"type": "status", "project_root": root}))
        .await;
    let local = a
        .send(json!({"type": "status", "project_root": root}))
        .await;
    assert_eq!(remote["type"], local["type"], "{remote}");
    assert!(remote.to_string().contains(&agent), "{remote}");
    let agents = machine
        .send(json!({"type": "inventory", "kind": "agents"}))
        .await;
    assert!(agents.to_string().contains(&agent), "{agents}");

    // Input without a grant: A refuses it and says what, where and which
    // project; B holds no root key, so no grant hint (ruling 7).
    let refused = machine
        .send(json!({"type": "input", "agent_id": agent, "data": hex("p5-marker\n")}))
        .await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    assert_eq!(refused["detail"]["op"], "input");
    assert_eq!(refused["detail"]["member_id"], a_id.as_str());
    assert_eq!(refused["detail"]["project_id"], project.as_str());
    assert!(refused["detail"].get("grant_hint").is_none(), "{refused}");
    assert_eq!(occurrences(&a, &agent, "p5-marker").await, 0);
    // `pu --socket <A's virtual socket> --json` prints the refusal with its
    // detail (code review #6).
    let killed = b
        .pu_via(
            &to_a,
            &["kill", "--agent", &agent, "--project", &root, "--json"],
        )
        .await;
    assert!(!killed.status.success(), "{killed:?}");
    let printed: Value = serde_json::from_slice(&killed.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&killed.stdout)));
    assert_eq!(printed["code"], "not_granted", "{printed}");
    assert_eq!(printed["detail"]["op"], "kill", "{printed}");
    assert_eq!(printed["detail"]["member_id"], a_id.as_str(), "{printed}");

    // Admin requests and Mesh* are refused before any dial: A never
    // hears of them.
    let before = a.audit();
    for request in [json!({"type": "shutdown"}), json!({"type": "mesh_status"})] {
        let refused = machine.send(request.clone()).await;
        assert_eq!(refused["code"], "not_granted", "{request}: {refused}");
    }
    assert_eq!(
        audit_ops(&a.audit(), "shutdown"),
        audit_ops(&before, "shutdown")
    );
    assert_eq!(
        audit_ops(&a.audit(), "mesh_status"),
        audit_ops(&before, "mesh_status")
    );

    // View (C42): status streams and attach; input still refused.
    grant(&a, &b_id, &a_id, &["--preset", "view"]).await;
    let mut status = Machine::connect(&to_a).await;
    let subscribed = status
        .send(json!({"type": "subscribe_status", "project_root": root}))
        .await;
    assert_eq!(subscribed["type"], "status_subscribed", "{subscribed}");
    let mut attach = Machine::connect(&to_a).await;
    let ready = attach
        .send(json!({"type": "attach", "agent_id": agent}))
        .await;
    assert_eq!(ready["type"], "attach_ready", "{ready}");
    let still = machine
        .send(json!({"type": "input", "agent_id": agent, "data": hex("p5-marker\n")}))
        .await;
    assert_eq!(still["code"], "not_granted", "{still}");
    // Nor inside the attach stream that View opened: each frame is its own
    // operation. The first refused frame is answered, the rest are dropped,
    // and the stream stays open.
    for _ in 0..3 {
        attach
            .frame(json!({"type": "input", "agent_id": agent, "data": hex("p5-marker\n")}))
            .await;
    }
    let refusals = attach.errors(Duration::from_secs(2)).await;
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0]["code"], "not_granted", "{}", refusals[0]);
    assert_eq!(refusals[0]["detail"]["op"], "input");
    assert_eq!(occurrences(&a, &agent, "p5-marker").await, 0);
    // Likewise a workspace subscription's answers.
    let mut workspace = Machine::connect(&to_a).await;
    let subscribed = workspace
        .send(json!({"type": "subscribe_workspace", "project_root": root}))
        .await;
    assert_eq!(subscribed["type"], "workspace_subscribed", "{subscribed}");
    for _ in 0..2 {
        workspace
            .frame(json!({
                "type": "answer_workspace",
                "project_root": root,
                "request_id": "p5-request",
                "answer": {"outcome": "applied", "message": "p5"},
            }))
            .await;
    }
    let refusals = workspace.errors(Duration::from_secs(2)).await;
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0]["detail"]["op"], "answer_workspace");

    // With `input`, the input reaches A's agent once.
    grant(&a, &b_id, &a_id, &["--ops", "input"]).await;
    let sent = machine
        .send(json!({"type": "input", "agent_id": agent, "data": hex("p5-marker\n")}))
        .await;
    assert_ne!(sent["type"], "error", "{sent}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while occurrences(&a, &agent, "p5-marker").await == 0 {
        assert!(Instant::now() < deadline, "the input never arrived");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    // `cat` echoes the line once and the terminal shows it once more.
    assert!(occurrences(&a, &agent, "p5-marker").await <= 2);
    // The open attach stream now delivers its input frames too.
    attach
        .frame(json!({"type": "input", "agent_id": agent, "data": hex("p5-attached\n")}))
        .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while occurrences(&a, &agent, "p5-attached").await == 0 {
        assert!(
            Instant::now() < deadline,
            "the attached input never arrived"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // `projects` (C42): adding a project on A is refused until granted, and
    // then allowed only beside a project A has registered (Rev 2.8.2 ruling
    // 9): the temporary directory holding `root` is above A's home, so a
    // folder of A's own holds both.
    let code = TempDir::new().unwrap();
    let code_root = root_of(&code);
    let (mine, other_root) = (format!("{code_root}/mine"), format!("{code_root}/other"));
    for dir in [&mine, &other_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let registered = a.send(json!({"type": "init", "project_root": mine})).await;
    assert_eq!(registered["type"], "init_result", "{registered}");
    let init = json!({"type": "init", "project_root": other_root});
    let refused = machine.send(init.clone()).await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    assert_eq!(refused["detail"]["op"], "projects");
    grant(&a, &b_id, &a_id, &["--ops", "projects"]).await;
    let elsewhere = git_project();
    let refused = machine
        .send(json!({"type": "init", "project_root": root_of(&elsewhere)}))
        .await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    assert_eq!(refused["detail"]["op"], "machine_home", "{refused}");
    let added = machine.send(init).await;
    assert_eq!(added["type"], "init_result", "{added}");
    let inventory = a
        .send(json!({"type": "inventory", "kind": "projects"}))
        .await;
    assert!(
        inventory.to_string().contains(&other_root),
        "registered on A: {inventory}"
    );

    // Driving A never made it one of B's registered machines (ruling 6).
    assert!(
        !b.home.join(".pu/machines.json").exists(),
        "never registered as a machine (ruling 6)"
    );
    drop((machine, status, attach, workspace));

    // Rev 2.8.2 ruling 11: Manage limited to a project signs its group
    // operations as their own unscoped grant, and says so.
    let manage = a
        .pu(&[
            "mesh",
            "grant",
            "--from",
            &b_id,
            "--to",
            &a_id,
            "--preset",
            "manage",
            "--projects",
            &project,
        ])
        .await;
    assert!(manage.status.success(), "{manage:?}");
    let said = String::from_utf8_lossy(&manage.stderr);
    assert!(said.contains("granted without --projects"), "{said}");
    let policy = a.send(json!({"type": "mesh_policy_get"})).await;
    let grants = policy["envelope"]["policy"]["grants"].as_array().unwrap();
    let groups = ["projects", "machine_home", "push_register"];
    let has = |grant: &serde_json::Value, op: &str| {
        grant["ops"].as_array().unwrap().iter().any(|o| o == op)
    };
    let scoped = grants
        .iter()
        .find(|g| g["projects"][0] == project.as_str() && has(g, "fs_write"))
        .unwrap_or_else(|| panic!("a scoped Manage grant: {policy}"));
    assert!(groups.iter().all(|op| !has(scoped, op)), "{scoped}");
    let unscoped = grants
        .iter()
        .find(|g| g["projects"].is_null() && groups.iter().all(|op| has(g, op)))
        .unwrap_or_else(|| panic!("an unscoped group grant: {policy}"));
    assert!(!has(unscoped, "fs_write"), "{unscoped}");

    // With A gone, `pu` on A's virtual socket reports why and never starts
    // a daemon there (code review #7, ruling 6).
    a.stop().await;
    let status = b.pu_via(&to_a, &["status", "--project", &root]).await;
    let said = String::from_utf8_lossy(&status.stderr);
    assert!(!status.status.success(), "{status:?}");
    assert!(said.contains("PEER_UNREACHABLE"), "{said}");
    assert!(!said.contains("did not start"), "{said}");
    // A clean stop leaves no virtual socket behind (MESH-ISSUE.53).
    b.stop().await;
    assert!(
        !to_a.parent().unwrap().exists(),
        "B's socket for A is removed at stop"
    );
}

/// C49 step 2: revoking B closes B's streams to A with `REVOKED` within a
/// second and removes the endpoint; leaving the mesh removes every
/// endpoint with `NOT_IN_MESH`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_revocation_or_leave_should_close_the_virtual_sockets() {
    let mut a = Daemon::start("alpha").await;
    let mut b = Daemon::start("bravo").await;
    let mut c = Daemon::start("charlie").await;
    let (a_id, ids) = mesh(&a, &[&b, &c]).await;
    let (b_id, _c_id) = (ids[0].clone(), ids[1].clone());
    let (_project, root, _agent, _) = project_with_agent(&a).await;
    let b_to_a = b.machine_socket(&a_id);
    let c_to_a = c.machine_socket(&a_id);
    until("B and C serve A", || b_to_a.exists() && c_to_a.exists()).await;

    // B holds a status stream open on A.
    grant(&a, &b_id, &a_id, &["--preset", "view"]).await;
    let mut stream = Machine::connect(&b_to_a).await;
    let subscribed = stream
        .send(json!({"type": "subscribe_status", "project_root": root}))
        .await;
    assert_eq!(subscribed["type"], "status_subscribed", "{subscribed}");

    // Status events before the revocation are skipped below.
    let revoked_at = Instant::now();
    let revoked = a
        .send(json!({"type": "mesh_revoke", "member": b_id, "reason": "lost"}))
        .await;
    assert_eq!(revoked["type"], "mesh_policy_result", "{revoked}");
    let last = loop {
        let line = stream
            .line(Duration::from_secs(5))
            .await
            .expect("a closing line");
        if line["type"] == "error" {
            break line;
        }
    };
    assert_eq!(last["code"], "REVOKED", "{last}");
    assert!(
        revoked_at.elapsed() < Duration::from_secs(1),
        "closed in {:?}",
        revoked_at.elapsed()
    );
    // B learns its revocation (P4 carries it through the hub; here it is
    // applied directly): its endpoints go.
    b.send(json!({"type": "mesh_policy_apply", "envelope": revoked["envelope"]}))
        .await;
    until("B's socket to A removed", || !b_to_a.exists()).await;

    // C leaves: an idle connection to A gets NOT_IN_MESH, and the
    // endpoint goes.
    let mut idle = Machine::connect(&c_to_a).await;
    let left = c.pu(&["mesh", "leave"]).await;
    assert!(left.status.success(), "{left:?}");
    let last = idle
        .line(Duration::from_secs(5))
        .await
        .expect("a closing line");
    assert_eq!(last["code"], "NOT_IN_MESH", "{last}");
    assert!(idle.line(Duration::from_secs(5)).await.is_none());
    until("C's socket to A removed", || !c_to_a.exists()).await;

    c.stop().await;
    b.stop().await;
    a.stop().await;
}
