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
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[path = "../../pu-engine/tests/support/mesh_join.rs"]
mod mesh_join;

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
    name: String,
    env: Vec<(String, PathBuf)>,
    child: Option<tokio::process::Child>,
    _dir: TempDir,
}

impl Daemon {
    async fn start(name: &str) -> Self {
        Self::start_with(name, SETTINGS).await
    }

    /// A daemon with its own `agent-settings.yaml`.
    async fn start_with(name: &str, settings: &str) -> Self {
        Self::start_env(name, settings, &[]).await
    }

    /// A daemon with its own settings and extra environment.
    async fn start_env(name: &str, settings: &str, env: &[(&str, PathBuf)]) -> Self {
        let dir = TempDir::new_in("/tmp").unwrap();
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::write(home.join(".pu/agent-settings.yaml"), settings).unwrap();
        let socket = home.join(".pu").join("daemon.sock");
        let mut daemon = Self {
            home,
            socket,
            name: name.into(),
            env: env
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
            child: None,
            _dir: dir,
        };
        daemon.launch().await;
        daemon
    }

    /// Start (or start again) this daemon in its home.
    async fn launch(&mut self) {
        let child =
            tokio::process::Command::from(test_isolation::program(engine_binary(), &self.home))
                .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
                .arg("--socket")
                .arg(&self.socket)
                .env("PU_MACHINE_KEY", "file")
                .env("PU_MESH_HOSTS", "127.0.0.1")
                .env("PU_MESH_DISCOVERY", "off")
                .env("PU_COMPUTER_NAME", &self.name)
                .envs(self.env.iter().map(|(key, value)| (key, value.as_os_str())))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
        self.child = Some(child);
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
        tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            &self.home,
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(socket)
        .args(args)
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
        ids.push(mesh_join::join(&a.socket, &joiner.socket).await);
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
    git_init(dir.path());
    dir
}

/// A git repository with one empty commit at `dir`.
fn git_init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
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
        let status = test_isolation::git()
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }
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
    // These checks start from the reads only: a new mesh grants full use
    // between computers, so the admin narrows it first.
    a.send(json!({"type": "mesh_ungrant", "from": "*computers", "to": "*computers"}))
        .await;
    a.send(json!({"type": "mesh_grant", "grant": {
        "from": "*computers", "to": "*computers",
        "ops": ["status", "read", "logs", "health", "inventory", "resolve_agent", "agent_health"],
    }}))
    .await;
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

    // Choosing a folder there (an app's Open Project): refused without
    // `fs_list`, and with it only the folders are listed.
    let browse = json!({"type": "fs_list", "path": "~", "directories_only": true});
    std::fs::create_dir_all(a.home.join("code")).unwrap();
    std::fs::write(a.home.join("a-file"), "x").unwrap();
    let refused = machine.send(browse.clone()).await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    assert_eq!(refused["detail"]["op"], "fs_list", "{refused}");

    // View (C42): status streams and attach; input still refused.
    grant(&a, &b_id, &a_id, &["--preset", "view"]).await;
    let listed = machine.send(browse).await;
    assert_eq!(listed["type"], "fs_list_result", "{listed}");
    let listed = listed["entries"].to_string();
    assert!(listed.contains("code"), "{listed}");
    assert!(!listed.contains("a-file"), "{listed}");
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
    // 9). On Linux the temporary directory holding `root` is above A's home,
    // which places nothing beside `root`, so a folder of A's own holds both.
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
    // A folder in A's home, beside none of A's projects. (The temporary
    // directory itself won't do: on macOS it holds `root` and is not above
    // A's home, so a folder there is beside `root`.)
    let elsewhere = a.home.join("elsewhere");
    git_init(&elsewhere);
    let elsewhere = pu_core::canon::canonicalize(&elsewhere).unwrap();
    let refused = machine
        .send(json!({"type": "init", "project_root": elsewhere.to_string_lossy()}))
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

/// C49 step 3's test device: a phone's `pu-enroll/1` client, with a P-256
/// file key standing in for the Secure Enclave (outcome A by default, Rev
/// 2.8.5 ruling 20; [`device::Device::b2_request`] for outcome B2). It trusts the server only as the invite says: the root in
/// the chain hashes to `root_sha256`, and the member certificate chains to
/// it for the invite's `computer`.
mod device {
    use std::sync::Arc;

    use pu_core::mesh::invite::Invite;
    use pu_core::mesh::join::{MeshJoinRequest, SignedJoinRequest};
    use pu_core::mesh::root::MemberKind;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    pub struct Device {
        pub key: EcdsaKeyPair,
        pub spki: Vec<u8>,
        /// The key, for TLS client authentication (`pu-device/3`).
        pub pkcs8: Vec<u8>,
    }

    impl Device {
        pub fn new() -> Self {
            let rng = SystemRandom::new();
            let pkcs8 =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            let key =
                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                    .unwrap();
            let spki = pu_core::identity::p256_spki(key.public_key().as_ref()).unwrap();
            Self {
                key,
                spki,
                pkcs8: pkcs8.as_ref().to_vec(),
            }
        }

        /// Its join request, named `name` (unchecked: the computer checks).
        pub fn request(&self, name: &str) -> SignedJoinRequest {
            self.request_as(MemberKind::Device, name)
        }

        /// Outcome B2 (ruling 34): this key as the TLS key and `se` as the
        /// Secure Enclave key beside it, both signing.
        pub fn b2_request(&self, se: &Device, name: &str) -> SignedJoinRequest {
            let sign = |key: &EcdsaKeyPair, bytes: &[u8]| {
                key.sign(&SystemRandom::new(), bytes)
                    .map(|s| s.as_ref().to_vec())
                    .map_err(|_| "sign")
            };
            MeshJoinRequest::new(MemberKind::Device, name, &self.spki, super::now())
                .unwrap()
                .with_secure_enclave(&se.spki)
                .sign_b2(|bytes| sign(&self.key, bytes), |bytes| sign(&se.key, bytes))
                .unwrap()
        }

        /// A join request of `kind` for this key.
        pub fn request_as(&self, kind: MemberKind, name: &str) -> SignedJoinRequest {
            let mut request =
                MeshJoinRequest::new(kind, "phone", &self.spki, super::now()).unwrap();
            request.name = name.into();
            request
                .sign(|bytes| {
                    self.key
                        .sign(&SystemRandom::new(), bytes)
                        .map(|s| s.as_ref().to_vec())
                        .map_err(|_| "sign")
                })
                .unwrap()
        }
    }

    #[derive(Debug)]
    struct Pinned {
        invite: Invite,
        provider: Arc<rustls::crypto::CryptoProvider>,
    }

    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            intermediates: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            let bad = |why: &str| rustls::Error::General(why.into());
            let root = intermediates
                .iter()
                .find(|cert| pu_core::mesh::invite::root_sha256(cert) == self.invite.root_sha256)
                .ok_or_else(|| bad("no root with the invite's hash"))?;
            let member = pu_core::mesh::root::verify_member(
                root,
                end_entity,
                &self.invite.mesh_id,
                super::now(),
            )
            .map_err(|e| bad(&e.to_string()))?;
            if member.member_id != self.invite.computer {
                return Err(bad("not the invite's computer"));
            }
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("TLS 1.3 only".into()))
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    /// An enrolment session: its answers, and the certificate chain the
    /// computer presented (DER, member first).
    #[derive(Debug)]
    pub struct Session {
        pub answers: tokio::sync::mpsc::UnboundedReceiver<Value>,
        pub chain: Vec<Vec<u8>>,
        write: tokio::io::WriteHalf<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>,
        reader: tokio::task::JoinHandle<()>,
    }

    impl Session {
        /// Confirm the outcome (Rev 2.8.6 ruling 30).
        pub async fn received(&mut self) {
            self.write
                .write_all(b"{\"type\":\"join_received\"}\n")
                .await
                .unwrap();
            self.write.flush().await.unwrap();
        }
    }

    /// Dropped, the device hangs up.
    impl Drop for Session {
        fn drop(&mut self) {
            self.reader.abort();
        }
    }

    /// Dial `address` for the invite's computer (by SNI, so a hub splices
    /// it) and send one `enroll` line; the answers stream back. A redial
    /// (no token) names its held join by the invite's redial hint (Rev
    /// 2.8.6 ruling 32).
    pub async fn enroll(
        invite: &Invite,
        address: &str,
        token: Option<&str>,
        request: &SignedJoinRequest,
    ) -> Result<Session, String> {
        let hint = token
            .is_none()
            .then(|| pu_core::mesh::invite::redial_hint(&invite.token).unwrap());
        enroll_naming(invite, address, token, hint.as_deref(), request).await
    }

    /// [`enroll`], offering `pu-redial/<hint>` only for `hint`.
    #[allow(deprecated)] // ring has no post-quantum hybrid; the mesh uses ring
    pub async fn enroll_naming(
        invite: &Invite,
        address: &str,
        token: Option<&str>,
        hint: Option<&str>,
        request: &SignedJoinRequest,
    ) -> Result<Session, String> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                invite: invite.clone(),
                provider,
            }))
            .with_no_client_auth();
        config.alpn_protocols = vec![b"pu-enroll/1".to_vec()];
        if let Some(hint) = hint {
            config
                .alpn_protocols
                .push(format!("{}{hint}", pu_core::mesh::invite::REDIAL_ALPN_PREFIX).into_bytes());
        }
        let name = ServerName::try_from(format!("{}.mesh.pu", invite.computer)).unwrap();
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|e| e.to_string())?;
        let mut line = json!({"type": "enroll", "request": request});
        if let Some(token) = token {
            line["token"] = token.into();
        }
        tls.write_all(format!("{line}\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let chain = tls
            .get_ref()
            .1
            .peer_certificates()
            .unwrap_or_default()
            .iter()
            .map(|cert| cert.to_vec())
            .collect();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (read, write) = tokio::io::split(tls);
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                    return;
                }
            }
        });
        Ok(Session {
            answers: rx,
            chain,
            write,
            reader,
        })
    }

    /// The next answer, within 15 s.
    pub async fn next(session: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(15), session.recv())
            .await
            .expect("an answer in time")
            .expect("the session ended")
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A free loopback port, for a hub that keeps its address across a restart.
/// Any other takes `meshPort: 0`: this one can be taken before it is bound.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// `pu mesh invite --phone --json` on `daemon`, parsed as a phone would.
async fn invite(daemon: &Daemon) -> pu_core::mesh::invite::Invite {
    let output = daemon.pu(&["mesh", "invite", "--phone", "--json"]).await;
    assert!(output.status.success(), "{output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    pu_core::mesh::invite::Invite::parse(reply["payload"].as_str().unwrap(), now()).unwrap()
}

/// The `join_refused` reason a one-shot session gets.
async fn refused(
    audits: &[&Daemon],
    invite: &pu_core::mesh::invite::Invite,
    address: &str,
    token: Option<&str>,
    request: &pu_core::mesh::join::SignedJoinRequest,
) -> String {
    let mut session = device::enroll(invite, address, token, request)
        .await
        .unwrap_or_else(|error| {
            let audits: Vec<String> = audits.iter().map(|d| d.audit()).collect();
            panic!("TLS: {error}\n{}", audits.join("\n---\n"))
        });
    let answer = device::next(&mut session.answers).await;
    assert_eq!(answer["type"], "join_refused", "{answer}");
    answer["reason"].as_str().unwrap().to_string()
}

/// C49 step 3: B, not an admin, shows an invite; the device enrols at B
/// through the hub only and goes away; the join is announced to H, H
/// approves with View, the device's redial (the invite long spent) gets
/// the approval until it confirms it, and its certificate verifies
/// against the pin. A replayed
/// token, a replaced invite, a failed proof of possession and the name
/// `local` are each refused, and the hub's per-source enrolment rate (C48)
/// holds at its boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_invite_at_a_non_admin_should_enrol_a_device_through_the_hub() {
    let port = free_port();
    let hub_address = format!("127.0.0.1:{port}");
    let mut h = Daemon::start_with("hotel", &format!("meshPort: {port}\n")).await;
    let mut b = Daemon::start("bravo").await;
    let (h_id, ids) = mesh(&h, &[&b]).await;
    let b_id = ids[0].clone();
    // B's own join counted against C48's rate for this source at H, which
    // this test takes to its boundary: H starts again with none.
    h.stop().await;
    h.launch().await;
    let on = h
        .pu(&["mesh", "hub", "on", "--address", &hub_address])
        .await;
    assert!(on.status.success(), "{on:?}");
    sync_policy(&h, &b).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    while b.send(json!({"type": "mesh_status"})).await["hub"]["linked"] != true {
        assert!(Instant::now() < deadline, "B never linked");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // B shows an invite naming itself and the hub; the device dials the hub.
    let first = invite(&b).await;
    assert_eq!(first.computer, b_id);
    assert_eq!(first.hub, vec![hub_address.clone()]);
    let phone = device::Device::new();
    let request = phone.request("phone");
    let mut session = device::enroll(&first, &hub_address, Some(&first.token), &request)
        .await
        .expect("TLS through the hub");
    // Ruling 27: the computer presents [member, root], and the root is the
    // one the invite pins.
    assert_eq!(session.chain.len(), 2, "member and root");
    assert_eq!(
        pu_core::mesh::invite::root_sha256(&session.chain[1]),
        first.root_sha256
    );
    let presented_root = session.chain[1].clone();
    let pending = device::next(&mut session.answers).await;
    assert_eq!(pending["type"], "join_pending", "{pending}");
    let member = pending["member_id"].as_str().unwrap().to_string();
    assert_eq!(member, request.request.member_id);
    // The phone goes away before anyone decides (it was backgrounded).
    drop(session);

    // Announced to H, the admin, with the code the phone shows (ruling
    // 28); H approves it with View.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let listed = h.pu(&["mesh", "pending", "--json"]).await;
        let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
        if listed["pending"].as_array().is_some_and(|p| {
            p.iter().any(|d| {
                d["member_id"] == member && d["via"] == b_id && d["fingerprint"] == member[..8]
            })
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "H never heard of the join: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let listed = h.pu(&["mesh", "pending"]).await;
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert!(
        listed.contains(&member[2..10]) && listed.contains("invite used at"),
        "{listed}"
    );
    let approved = h.pu(&["mesh", "approve", &member, "--json"]).await;
    assert!(approved.status.success(), "{approved:?}");

    // Ruling 32 (MESH-ISSUE.65): with the invite gone, a redial that
    // doesn't name its join's hint meets no `pu-enroll/1` at all (at B's
    // own address, so the hub's per-source count is untouched).
    let direct = b.listening().await;
    let unnamed = device::enroll_naming(&first, &direct, None, None, &request)
        .await
        .expect_err("refused in TLS");
    // B refuses the ALPN; the alert may race the close, so B's audit says
    // why. B writes that line after the device already has its error, so
    // wait for it.
    let refused_alpn = |audit: &str| {
        audit
            .lines()
            .any(|line| line.contains("event=refuse") && line.contains("known\\x20protocol"))
    };
    until(&format!("B audits the refused ALPN ({unnamed})"), || {
        refused_alpn(&b.audit())
    })
    .await;
    // #578 review 1: the invite is spent and gone, yet the redial (no
    // token, ruling 22, naming its hint) still reaches B through the hub
    // and gets the approval. Unconfirmed, it is answered again (ruling 30).
    let mut answers = Vec::new();
    for _ in 0..2 {
        let mut redial = device::enroll(&first, &hub_address, None, &request)
            .await
            .expect("the redial's TLS through the hub");
        let answer = device::next(&mut redial.answers).await;
        assert_eq!(answer["type"], "join_approved", "{answer}");
        answers.push((answer, redial));
    }
    let (answer, mut redial) = answers.pop().unwrap();
    redial.received().await;
    let held = b
        .home
        .join(".pu/mesh/pending")
        .join(format!("{member}.json"));
    let deadline = Instant::now() + Duration::from_secs(15);
    while held.exists() {
        assert!(Instant::now() < deadline, "B kept the confirmed join");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(answers);
    drop(redial);
    let root =
        pu_core::mesh::root::from_pem("CERTIFICATE", answer["root_cert_pem"].as_str().unwrap())
            .unwrap();
    assert_eq!(pu_core::mesh::invite::root_sha256(&root), first.root_sha256);
    assert_eq!(root, presented_root, "the root it pinned in TLS");
    let cert =
        pu_core::mesh::root::from_pem("CERTIFICATE", answer["member_cert_pem"].as_str().unwrap())
            .unwrap();
    let verified = pu_core::mesh::root::verify_member(&root, &cert, &first.mesh_id, now()).unwrap();
    assert_eq!(verified.member_id, member);
    assert_eq!(pu_core::mesh::store::spki_of(&cert).unwrap(), phone.spki);
    let policy = h.send(json!({"type": "mesh_policy_get"})).await;
    let grants = policy["envelope"]["policy"]["grants"].to_string();
    assert!(grants.contains(&member), "{policy}");
    assert!(
        policy["envelope"]["policy"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == member && m["kind"] == "device"),
        "{policy}"
    );
    let _ = h_id;

    // The spent token, with no invite live and nothing held: no
    // `pu-enroll/1` at all.
    let other = device::Device::new();
    let error = device::enroll(
        &first,
        &hub_address,
        Some(&first.token),
        &other.request("other"),
    )
    .await
    .expect_err("refused in TLS");
    assert!(
        error.contains("NoApplicationProtocol")
            || error.contains("no_application_protocol")
            || error.contains("alert"),
        "{error}"
    );
    // The spent token while another invite is live.
    let second = invite(&b).await;
    assert_eq!(
        refused(
            &[&b, &h],
            &second,
            &hub_address,
            Some(&first.token),
            &other.request("other")
        )
        .await,
        "token"
    );
    // C48: that was the hub's fifth `pu-enroll/1` from this source in a
    // minute, so a sixth is refused before TLS. B's own address keeps its
    // own count, so the rest go there.
    let capped = device::enroll(
        &second,
        &hub_address,
        Some(&second.token),
        &other.request("x"),
    )
    .await
    .expect_err("refused before TLS");
    assert!(capped.contains("eof"), "{capped}");
    until("the hub audits the capped enrolment", || {
        h.audit().contains("outcome=error:PEER_BUSY:enrol")
    })
    .await;
    let audit = b.audit();
    assert!(
        audit.contains(&format!("event=enrol peer={member}")) && audit.contains("via_hub="),
        "B's audit names the device and the hub: {audit}"
    );

    b.stop().await;
    h.stop().await;
}

/// C49 step 3's refusals at a computer's own address: a replaced invite's
/// token, a failed proof of possession and the name `local` (the replayed
/// token is refused through the hub above). A mesh of its own, so C48's
/// per-source rate there starts at zero.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_bad_enrolments_should_each_be_refused() {
    let mut h = Daemon::start("hotel").await;
    let mut b = Daemon::start("bravo").await;
    mesh(&h, &[&b]).await;
    let other = device::Device::new();
    let second = invite(&b).await;
    let direct = b.listening().await;
    // A replaced invite's token.
    let third = invite(&b).await;
    assert!(third.endpoints.contains(&direct), "{third:?}");
    assert_eq!(
        refused(
            &[&b, &h],
            &third,
            &direct,
            Some(&second.token),
            &other.request("other")
        )
        .await,
        "token"
    );
    // A failed proof of possession (spends the third invite).
    let mut forged = other.request("other");
    forged.sig = device::Device::new().request("other").sig;
    assert_eq!(
        refused(&[&b, &h], &third, &direct, Some(&third.token), &forged).await,
        "proof"
    );
    // The name `local`.
    let fourth = invite(&b).await;
    assert_eq!(
        refused(
            &[&b, &h],
            &fourth,
            &direct,
            Some(&fourth.token),
            &other.request("local")
        )
        .await,
        "name"
    );
    b.stop().await;
    h.stop().await;
}

/// C49 steps 4–5's test device on `pu-device/3`: mutual TLS with its own
/// member certificate, then the MACH-013 mux, each channel one daemon
/// connection speaking the daemon's own protocol.
mod phone {
    use std::sync::Arc;
    use std::time::Duration;

    use pu_transport::mux::{ClientConfig, MuxClient, MuxReader, MuxWriter};
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{
        CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime,
    };
    use serde_json::Value;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    pub const ALPN: &[u8] = b"pu-device/3";

    pub type Tls = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

    /// The computer `computer` of the mesh whose root is `root` (DER).
    #[derive(Debug)]
    struct Known {
        root: Vec<u8>,
        mesh_id: String,
        computer: String,
        provider: Arc<rustls::crypto::CryptoProvider>,
    }

    impl ServerCertVerifier for Known {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            let member = pu_core::mesh::root::verify_member(
                &self.root,
                end_entity,
                &self.mesh_id,
                super::now(),
            )
            .map_err(|e| rustls::Error::General(e.to_string()))?;
            if member.member_id != self.computer {
                return Err(rustls::Error::General("another computer".into()));
            }
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("TLS 1.3 only".into()))
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    /// What the device holds after enrolment.
    pub struct Identity {
        pub cert: Vec<u8>,
        pub pkcs8: Vec<u8>,
        pub root: Vec<u8>,
        pub mesh_id: String,
    }

    /// Dial `address` (a computer, or the hub that splices by SNI) for
    /// `computer`, offering `alpn`, as `me`; the handshake's error, or the
    /// first read's (TLS 1.3 sends the server's verdict on the client
    /// certificate after the client's handshake ends).
    #[allow(deprecated)] // ring has no post-quantum hybrid; the mesh uses ring
    pub async fn dial(
        me: &Identity,
        address: &str,
        computer: &str,
        alpn: &[u8],
    ) -> Result<Tls, String> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Known {
                root: me.root.clone(),
                mesh_id: me.mesh_id.clone(),
                computer: computer.to_string(),
                provider,
            }))
            .with_client_auth_cert(
                vec![CertificateDer::from(me.cert.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(me.pkcs8.clone())),
            )
            .unwrap();
        config.alpn_protocols = vec![alpn.to_vec()];
        let name = ServerName::try_from(format!("{computer}.mesh.pu")).unwrap();
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|e| e.to_string())
    }

    /// Ruling 34: B2's `device_proof` line, `key` signing this session's
    /// exporter (`EXPORTER-pu-device-se`, 32 bytes, empty context).
    pub fn proof(tls: &Tls, key: &ring::signature::EcdsaKeyPair) -> Vec<u8> {
        use base64::Engine as _;
        let exporter = tls
            .get_ref()
            .1
            .export_keying_material([0u8; 32], b"EXPORTER-pu-device-se", Some(&[]))
            .unwrap();
        let sig = key
            .sign(&ring::rand::SystemRandom::new(), &exporter)
            .unwrap();
        let sig = base64::engine::general_purpose::STANDARD.encode(sig.as_ref());
        format!(
            "{}\n",
            serde_json::json!({"type": "device_proof", "sig": sig})
        )
        .into_bytes()
    }

    /// Why a dial ends: the handshake's error, or what the first read gets.
    pub async fn refusal(me: &Identity, address: &str, computer: &str, alpn: &[u8]) -> String {
        let mut tls = match dial(me, address, computer, alpn).await {
            Ok(tls) => tls,
            Err(error) => return error,
        };
        let mut byte = [0u8; 1];
        match tokio::time::timeout(Duration::from_secs(10), tls.read(&mut byte))
            .await
            .expect("the computer ended the connection")
        {
            Ok(0) => "eof".into(),
            Ok(_) => "data".into(),
            Err(error) => error.to_string(),
        }
    }

    /// A device's session: its mux, from which it opens channels.
    pub struct Phone {
        mux: MuxClient,
    }

    /// One channel: one daemon connection.
    pub struct Channel {
        read: BufReader<MuxReader>,
        write: MuxWriter,
    }

    impl Phone {
        /// The mux over `tls`, past any proof; the error when the computer
        /// closed instead.
        pub async fn over(tls: Tls) -> Result<Self, String> {
            let (read, write) = tokio::io::split(tls);
            tokio::time::timeout(
                Duration::from_secs(15),
                MuxClient::handshake(read, write, ClientConfig::default()),
            )
            .await
            .expect("an answer to the mux")
            .map(|mux| Self { mux })
            .map_err(|e| e.to_string())
        }

        pub async fn channel(&self) -> Channel {
            let (read, write) = self.mux.open().await.expect("a channel");
            Channel {
                read: BufReader::new(read),
                write,
            }
        }

        /// One request on a channel of its own.
        pub async fn call(&self, request: Value) -> Value {
            self.channel().await.call(request).await
        }

        /// Its `DeviceHello`: the session it holds.
        pub async fn hello(&self) -> Value {
            let hello = self
                .call(serde_json::json!({
                    "type": "device_hello",
                    "protocol_version": pu_core::protocol::PROTOCOL_VERSION,
                }))
                .await;
            assert_eq!(hello["type"], "device_hello", "{hello}");
            hello
        }
    }

    impl Channel {
        pub async fn send(&mut self, request: Value) {
            let line = format!("{request}\n");
            self.write.write_all(line.as_bytes()).await.unwrap();
        }

        /// The next line, or `None` once the channel ended.
        pub async fn next(&mut self, within: Duration) -> Option<Value> {
            let mut line = String::new();
            match tokio::time::timeout(within, self.read.read_line(&mut line))
                .await
                .expect("a line in time")
            {
                Ok(0) | Err(_) => None,
                Ok(_) => Some(serde_json::from_str(&line).unwrap()),
            }
        }

        pub async fn call(&mut self, request: Value) -> Value {
            self.send(request).await;
            self.next(Duration::from_secs(15))
                .await
                .expect("the channel ended before the answer")
        }

        /// The next error a stream sends, skipping its other lines.
        pub async fn refusal(&mut self) -> Value {
            loop {
                let line = self
                    .next(Duration::from_secs(15))
                    .await
                    .expect("the channel ended before the refusal");
                if line["type"] == "error" {
                    return line;
                }
            }
        }
    }
}

/// `phone` joins as a `kind` at the admin `h`: what it holds then.
async fn signed(
    h: &Daemon,
    phone: &device::Device,
    kind: pu_core::mesh::root::MemberKind,
    name: &str,
) -> (String, phone::Identity) {
    signed_request(h, phone, phone.request_as(kind, name)).await
}

/// `request` enrolled and approved at the admin `h`, for the TLS key
/// `phone`. It gets no grant of its own: each test gives what it needs.
async fn signed_request(
    h: &Daemon,
    phone: &device::Device,
    request: pu_core::mesh::join::SignedJoinRequest,
) -> (String, phone::Identity) {
    use pu_core::mesh::root::MemberKind;
    let address = h.listening().await;
    let mut at = invite(h).await;
    let hint = if request.request.kind == MemberKind::Computer {
        let code = mesh_join::code(&h.socket).await;
        at.token = pu_core::mesh::join_code::JoinCode::parse(&code, now())
            .unwrap()
            .token;
        pu_core::mesh::invite::redial_hint(&at.token)
    } else {
        None
    };
    let mut session =
        device::enroll_naming(&at, &address, Some(&at.token), hint.as_deref(), &request)
            .await
            .unwrap();
    let held = device::next(&mut session.answers).await;
    assert_eq!(held["type"], "join_pending", "{held}");
    let member = held["member_id"].as_str().unwrap().to_string();
    let approved = h
        .send(json!({"type": "mesh_approve", "member": member}))
        .await;
    assert_eq!(approved["type"], "mesh_policy_result", "{approved}");
    let bundle = device::next(&mut session.answers).await;
    assert_eq!(bundle["type"], "join_approved", "{bundle}");
    session.received().await;
    let ungranted = h
        .send(json!({"type": "mesh_ungrant", "from": member, "to": "*computers"}))
        .await;
    assert_ne!(ungranted["type"], "error", "{ungranted}");
    let pem = |key: &str| {
        pu_core::mesh::root::from_pem("CERTIFICATE", bundle[key].as_str().unwrap()).unwrap()
    };
    let identity = identity(phone, pem("member_cert_pem"), pem("root_cert_pem"));
    (member, identity)
}

fn identity(phone: &device::Device, cert: Vec<u8>, root: Vec<u8>) -> phone::Identity {
    phone::Identity {
        cert,
        pkcs8: phone.pkcs8.clone(),
        mesh_id: pu_core::mesh::root::mesh_id_of_root(&root).unwrap(),
        root,
    }
}

/// `count` devices approved in the stopped admin `a`'s store: more than
/// C48 lets one source enrol in a minute.
fn approved_offline(a: &Daemon, count: usize) -> Vec<(String, phone::Identity)> {
    assert!(a.child.is_none(), "its daemon is stopped");
    let pu_dir = a.home.join(".pu");
    let key = pu_core::identity::open_existing(&pu_dir).unwrap().unwrap();
    let store = pu_core::mesh::store::MeshStore::new(&pu_dir).with_key(std::sync::Arc::from(key));
    let root = store.pinned_root().unwrap().unwrap();
    (0..count)
        .map(|i| {
            let phone = device::Device::new();
            let request = phone.request(&format!("phone{i}"));
            let (bundle, _) = store.approve_member(&request, Vec::new(), now()).unwrap();
            let cert =
                pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap();
            (
                request.request.member_id.clone(),
                identity(&phone, cert, root.clone()),
            )
        })
        .collect()
}

/// The next `device_sessions` list a SubscribeMesh stream sends (ruling
/// 33), skipping the other frames.
async fn device_sessions(stream: &mut Machine) -> Value {
    loop {
        let frame = stream
            .line(Duration::from_secs(10))
            .await
            .expect("the mesh stream ended");
        if frame["type"] == "device_sessions" {
            return frame["sessions"].clone();
        }
    }
}

/// Waits until `on` holds H's policy, which reaches it by itself (V9).
async fn sync_policy(h: &Daemon, on: &Daemon) {
    let version = h.send(json!({"type": "mesh_policy_get"})).await["version"].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    while on.send(json!({"type": "mesh_policy_get"})).await["version"] != version {
        assert!(Instant::now() < deadline, "policy {version} never arrived");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// C49 steps 4–5 (C45, C1): an enrolled device reaches A through the hub on
/// `pu-device/3` and speaks A's own protocol. View opens A's terminal but
/// can't type into it; Control can; A's audit names the device. Either
/// kind's certificate on the other's protocol, and a revocation (closed
/// within a second), are each refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_enrolled_device_should_reach_a_computer_through_the_hub() {
    use pu_core::mesh::root::MemberKind;
    // The joins and every session here dial H from 127.0.0.1: more than
    // C25's 20 new sessions a minute from one source.
    let mut h = Daemon::start_with(
        "hotel",
        "meshPort: 0\nmeshLimits:\n  newSessionsPerMinute: 1000\n",
    )
    .await;
    let mut a = Daemon::start("alpha").await;
    let mut b = Daemon::start("bravo").await;
    let (h_id, ids) = mesh(&h, &[&a, &b]).await;
    let a_id = ids[0].clone();
    let b_id = ids[1].clone();
    let hub_address = h.listening().await;
    let on = h
        .pu(&["mesh", "hub", "on", "--address", &hub_address])
        .await;
    assert!(on.status.success(), "{on:?}");
    let phone_key = device::Device::new();
    let (member, me) = signed(&h, &phone_key, MemberKind::Device, "phone").await;
    assert!(member.starts_with("d-"), "{member}");
    grant(&h, &member, &a_id, &["--preset", "view"]).await;
    grant(&h, &member, &b_id, &["--preset", "view"]).await;
    sync_policy(&h, &a).await;
    sync_policy(&h, &b).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    for (name, on) in [("A", &a), ("B", &b)] {
        while on.send(json!({"type": "mesh_status"})).await["hub"]["linked"] != true {
            assert!(Instant::now() < deadline, "{name} never linked");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let status = a.send(json!({"type": "mesh_status"})).await;
    assert_eq!(status["devices"]["offered"], true, "{status}");
    let (_dir, root, agent, _project) = project_with_agent(&a).await;

    // Ruling 33: A's SubscribeMesh lists its device sessions, none yet.
    let mut watching = Machine::connect(&a.socket).await;
    let snapshot = watching.send(json!({"type": "subscribe_mesh"})).await;
    assert_eq!(snapshot["type"], "snapshot", "{snapshot}");
    assert_eq!(snapshot["device_sessions"], json!([]), "{snapshot}");

    // Through the hub: A's own answer to DeviceHello.
    let tls = phone::dial(&me, &hub_address, &a_id, phone::ALPN)
        .await
        .expect("TLS through the hub");
    let on_a = phone::Phone::over(tls)
        .await
        .unwrap_or_else(|e| panic!("{e}\n{}", a.audit()));
    let hello = on_a.hello().await;
    assert_eq!(hello["member_id"], member.as_str());
    assert_eq!(hello["machine"], a_id.as_str());
    assert_eq!(hello["mesh_id"], me.mesh_id.as_str());
    assert_eq!(hello["via_hub"], h_id.as_str());
    let audit = a.audit();
    assert!(
        audit.contains(&format!("event=open peer={member}"))
            && audit.contains(&format!("alpn=pu-device/3 outcome=ok via_hub={h_id}")),
        "{audit}"
    );
    let sessions = device_sessions(&mut watching).await;
    assert_eq!(sessions.as_array().map(Vec::len), Some(1), "{sessions}");
    assert_eq!(sessions[0]["member_id"], member.as_str(), "{sessions}");
    assert_eq!(sessions[0]["via_hub"], true, "{sessions}");
    let session = sessions[0]["session"].as_str().unwrap().to_string();
    assert_eq!(hello["session"], session.as_str());
    let mut later = Machine::connect(&a.socket).await;
    let snapshot = later.send(json!({"type": "subscribe_mesh"})).await;
    assert_eq!(
        snapshot["device_sessions"], sessions,
        "a new subscriber's snapshot"
    );
    drop(later);

    // View: A reports what its grants allow, the terminal opens, and a key
    // is refused, in the stream and out of it.
    let grants = on_a.call(json!({"type": "device_grants"})).await;
    assert_eq!(grants["terminals"], "view", "{grants}");
    assert_eq!(grants["workspace_management"], false, "{grants}");
    // C46 "After joining": the device refreshes A's signed policy over
    // its session, which it checks itself (C19).
    let refreshed = on_a.call(json!({"type": "mesh_policy_get"})).await;
    let held = a.send(json!({"type": "mesh_policy_get"})).await;
    assert_eq!(refreshed["envelope"], held["envelope"], "{refreshed}");
    assert_eq!(refreshed["version"], hello["policy_version"]);
    // C47: the device's routes come from the hub's presence, read here.
    let presence = on_a.call(json!({"type": "mesh_presence"})).await;
    assert_eq!(presence["hub"], h_id.as_str(), "{presence}");
    assert!(
        presence["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["member_id"] == a_id.as_str()),
        "{presence}"
    );
    let type_in = |text: &str| json!({"type": "input", "agent_id": agent, "data": hex(text)});
    let mut terminal = on_a.channel().await;
    let ready = terminal
        .call(json!({"type": "attach", "agent_id": agent}))
        .await;
    assert_eq!(ready["type"], "attach_ready", "{ready}");
    terminal.send(type_in("c45-view\n")).await;
    let refused = terminal.refusal().await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    assert_eq!(refused["detail"]["op"], "input", "{refused}");
    // A prompt needs Control too.
    let prompt = on_a
        .call(
            json!({"type": "input", "agent_id": agent, "data": hex("c45-prompt"),
                     "submit": true, "cancel_on_disconnect": true}),
        )
        .await;
    assert_eq!(prompt["code"], "not_granted", "{prompt}");
    until("A audits the refused keys", || {
        a.audit().lines().any(|line| {
            line.contains(&format!("peer={member}"))
                && line.contains("op=input")
                && line.contains("outcome=not_granted")
        })
    })
    .await;
    assert_eq!(occurrences(&a, &agent, "c45-view").await, 0);
    assert_eq!(occurrences(&a, &agent, "c45-prompt").await, 0);
    // C49 step 6, browsers: View lists the tabs and watches one
    // (`browser_attach`; no such tab there), but never drives one.
    let listed = on_a
        .call(json!({"type": "browser", "project_root": root, "op": {"action": "list"}}))
        .await;
    assert_eq!(listed["type"], "browser_tabs", "{listed}");
    let watched = on_a
        .call(json!({"type": "browser_attach", "project_root": root, "tab_id": "c49-no-tab"}))
        .await;
    assert_ne!(watched["code"], "not_granted", "{watched}");
    let drive = on_a
        .call(json!({"type": "browser", "project_root": root,
                     "op": {"action": "navigate", "url": "https://example.com"}}))
        .await;
    assert_eq!(drive["code"], "not_granted", "{drive}");
    assert_eq!(drive["detail"]["op"], "browser", "{drive}");

    // Control: the same keys go through, in the stream already open.
    grant(&h, &member, &a_id, &["--preset", "control"]).await;
    sync_policy(&h, &a).await;
    let grants = on_a.call(json!({"type": "device_grants"})).await;
    assert_eq!(grants["terminals"], "control", "{grants}");
    terminal.send(type_in("c45-control\n")).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    while occurrences(&a, &agent, "c45-control").await == 0 {
        assert!(
            Instant::now() < deadline,
            "the keys never reached the agent"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // C49 step 6, push: Control holds no `push_register`; Manage registers
    // this device's own ID.
    let registration = json!({"type": "push_register", "device": {
        "device_id": format!("device-{member}"),
        "label": "c49 phone",
        "relay": "https://push.example.dev",
        "ticket": "pt1.c49",
        "preview_key": "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
        "previews": false,
        "kinds": {"question": true, "permission": true, "finished": false, "error": false},
    }});
    let refused = on_a.call(registration.clone()).await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    grant(&h, &member, &a_id, &["--preset", "manage"]).await;
    sync_policy(&h, &a).await;
    let registered = on_a.call(registration).await;
    assert_ne!(registered["type"], "error", "{registered}");
    until("A audits the device's push registration", || {
        a.audit().lines().any(|line| {
            line.contains(&format!("peer={member}"))
                && line.contains("op=push_register")
                && line.contains("outcome=ok")
        })
    })
    .await;

    // The wrong kind for the protocol, either way (ruling 21).
    let rogue = device::Device::new();
    let (_, computer) = signed(&h, &rogue, MemberKind::Computer, "rogue").await;
    let refused = phone::refusal(&computer, &hub_address, &a_id, phone::ALPN).await;
    assert!(refused.contains("BadCertificate"), "{refused}");
    let refused = phone::refusal(&me, &hub_address, &a_id, b"pu-peer/2").await;
    assert!(refused.contains("BadCertificate"), "{refused}");

    // A session on B too, so revocation is seen to end both (C49 step 5).
    let tls = phone::dial(&me, &hub_address, &b_id, phone::ALPN)
        .await
        .expect("TLS to B through the hub");
    let on_b = phone::Phone::over(tls)
        .await
        .unwrap_or_else(|e| panic!("{e}\n{}", b.audit()));
    assert_eq!(on_b.hello().await["machine"], b_id.as_str());
    let mut idle = on_b.channel().await;
    assert_eq!(
        idle.call(json!({"type": "health"})).await["type"],
        "health_report"
    );

    // Revoked: each open channel is told, and its session ends, within a
    // second of its computer learning it.
    let revoked = h.pu(&["mesh", "revoke", &member]).await;
    assert!(revoked.status.success(), "{revoked:?}");
    for (name, on, open) in [("A", &a, &mut terminal), ("B", &b, &mut idle)] {
        let learned = Instant::now();
        sync_policy(&h, on).await;
        let mut last = Value::Null;
        while let Some(line) = open.next(Duration::from_secs(2)).await {
            last = line;
        }
        let ended = learned.elapsed();
        assert_eq!(last["code"], "REVOKED", "{name}: {last}");
        assert!(
            ended < Duration::from_secs(1),
            "{name} closed after {ended:?}"
        );
    }
    // Lists from the sessions since may come first.
    let left = loop {
        let sessions = device_sessions(&mut watching).await;
        let listed = sessions.as_array().unwrap().iter();
        if !listed.clone().any(|row| row["session"] == session.as_str()) {
            break sessions;
        }
    };
    assert_eq!(left, json!([]), "the revoked session left A's list");
    assert_eq!(refusal_code(&me, &hub_address, &a_id).await, "REVOKED");
    until(
        "A audits the revoked session's end and the refused redial",
        || {
            let audit = a.audit();
            audit.contains(&format!("event=close peer={member}"))
                && audit.contains("outcome=closed:REVOKED")
                && audit.contains(&format!("peer={member} address="))
                && audit.contains("outcome=error:REVOKED")
        },
    )
    .await;

    a.stop().await;
    b.stop().await;
    h.stop().await;
}

/// Ruling 34 (outcome B2) end to end: a device whose certificate carries its
/// Secure Enclave key reaches A through the hub by proving that key over
/// the TLS exporter first, and is A's member by the Secure Enclave key's
/// ID. With no proof (its mux first), or one its TLS key signed, A closes
/// with nothing sent and says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_b2_device_should_prove_its_secure_enclave_key_through_the_hub() {
    let mut h = Daemon::start("hotel").await;
    let mut a = Daemon::start("alpha").await;
    let (_, ids) = mesh(&h, &[&a]).await;
    let hub_address = h.listening().await;
    let a_id = ids[0].clone();
    let on = h
        .pu(&["mesh", "hub", "on", "--address", &hub_address])
        .await;
    assert!(on.status.success(), "{on:?}");
    let (tls_key, se_key) = (device::Device::new(), device::Device::new());
    let (member, me) = signed_request(&h, &tls_key, tls_key.b2_request(&se_key, "phone")).await;
    assert_eq!(
        member,
        pu_core::mesh::root::member_id_from_spki(
            pu_core::mesh::root::MemberKind::Device,
            &se_key.spki
        ),
        "the Secure Enclave key's ID"
    );
    let carried = pu_core::mesh::root::verify_member(&me.root, &me.cert, &me.mesh_id, now())
        .unwrap()
        .se_spki;
    assert_eq!(carried.as_deref(), Some(se_key.spki.as_slice()));
    grant(&h, &member, &a_id, &["--preset", "view"]).await;
    sync_policy(&h, &a).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    while a.send(json!({"type": "mesh_status"})).await["hub"]["linked"] != true {
        assert!(Instant::now() < deadline, "A never linked");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The proof, then the mux: DeviceHello under the SE key's ID.
    let mut tls = phone::dial(&me, &hub_address, &a_id, phone::ALPN)
        .await
        .expect("TLS through the hub");
    let proof = phone::proof(&tls, &se_key.key);
    tls.write_all(&proof).await.unwrap();
    let on_a = phone::Phone::over(tls)
        .await
        .unwrap_or_else(|e| panic!("{e}\n{}", a.audit()));
    assert_eq!(on_a.hello().await["member_id"], member.as_str());
    let audit = a.audit();
    assert!(
        audit.contains(&format!("event=open peer={member}"))
            && audit.contains("alpn=pu-device/3 outcome=ok via_hub="),
        "{audit}"
    );

    // No proof: the first line is something else, and nothing comes back.
    let mut tls = phone::dial(&me, &hub_address, &a_id, phone::ALPN)
        .await
        .expect("TLS through the hub");
    tls.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    assert!(phone::Phone::over(tls).await.is_err());
    until("A audits the missing proof", || {
        a.audit().contains("outcome=error:proof:malformed")
    })
    .await;

    // A proof the TLS key signed is not the Secure Enclave key's.
    let mut tls = phone::dial(&me, &hub_address, &a_id, phone::ALPN)
        .await
        .expect("TLS through the hub");
    let proof = phone::proof(&tls, &tls_key.key);
    tls.write_all(&proof).await.unwrap();
    assert!(phone::Phone::over(tls).await.is_err());
    until("A audits the wrong key", || {
        a.audit().contains("outcome=error:proof:signature")
    })
    .await;

    drop(on_a);
    a.stop().await;
    h.stop().await;
}

/// A's local `status` round trips, sorted: `count` samples 5 ms apart.
async fn status_samples(a: &Daemon, root: &str, count: usize) -> Vec<Duration> {
    let mut samples = Vec::with_capacity(count);
    for _ in 0..count {
        let started = Instant::now();
        let status = a
            .send(json!({"type": "status", "project_root": root}))
            .await;
        samples.push(started.elapsed());
        assert_eq!(status["type"], "status_report", "{status}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    samples.sort();
    samples
}

fn p99(sorted: &[Duration]) -> Duration {
    sorted[(sorted.len() * 99).div_ceil(100) - 1]
}

/// C2.2: the code A gives a device it won't serve, as its hello's answer.
async fn refusal_code(me: &phone::Identity, address: &str, a_id: &str) -> Value {
    let tls = phone::dial(me, address, a_id, phone::ALPN)
        .await
        .expect("TLS to A");
    let phone = phone::Phone::over(tls).await.expect("the mux");
    let hello = json!({
        "type": "device_hello",
        "protocol_version": pu_core::protocol::PROTOCOL_VERSION,
    });
    phone.call(hello).await["code"].take()
}

/// A device session on A that got its `DeviceHello`.
async fn device_session(
    me: &phone::Identity,
    member: &str,
    address: &str,
    a_id: &str,
) -> phone::Phone {
    let tls = phone::dial(me, address, a_id, phone::ALPN)
        .await
        .expect("TLS to A");
    let phone = phone::Phone::over(tls)
        .await
        .unwrap_or_else(|e| panic!("{member}: {e}"));
    assert_eq!(phone.hello().await["member_id"], member);
    phone
}

/// C49 step 7 (C48): A's device caps hold at their boundaries over real
/// daemons: a device's 5th session and a 17th device
/// are told `PEER_BUSY` (C2.2) and audited, and with 16
/// devices on A keeping 32 requests in flight between them A's local
/// `status` p99 stays within C15 of its own without them (the same
/// process's baseline, MESH-ISSUE.43). Quiet and loaded samples alternate in
/// rounds, so the host's own load (other builds) falls on both alike. The
/// memory budget (MACH-013) and the enrolment caps are held by the daemon's
/// own tests (`mesh/device_protocol_tests.rs`, `mesh/enroll_tests.rs`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_c48s_device_caps_should_hold_at_their_boundaries_and_keep_status_within_c15() {
    // Every test device dials from 127.0.0.1: C25's per-source rate (20 new
    // sessions a minute) would refuse the 21st before any device cap.
    let mut a = Daemon::start_with(
        "alpha",
        "meshPort: 0\nmeshLimits:\n  newSessionsPerMinute: 1000\n",
    )
    .await;
    let (a_id, _) = mesh(&a, &[]).await;
    a.stop().await;
    let devices = approved_offline(&a, 17);
    a.launch().await;
    let address = a.listening().await;
    let (_dir, root, _agent, _project) = project_with_agent(&a).await;

    // One device: 4 sessions, and its 5th is refused.
    let (first, me) = &devices[0];
    let mut open = Vec::new();
    for _ in 0..4 {
        open.push(device_session(me, first, &address, &a_id).await);
    }
    assert_eq!(refusal_code(me, &address, &a_id).await, "PEER_BUSY");
    until("A audits the 5th session's refusal", || {
        a.audit()
            .lines()
            .any(|l| l.contains(&format!("peer={first}")) && l.contains("PEER_BUSY:sessions"))
    })
    .await;

    // 16 devices, and the 17th is refused.
    for (member, me) in &devices[1..16] {
        open.push(device_session(me, member, &address, &a_id).await);
    }
    let (last, me) = &devices[16];
    assert_eq!(refusal_code(me, &address, &a_id).await, "PEER_BUSY");
    until("A audits the 17th device's refusal", || {
        a.audit()
            .lines()
            .any(|l| l.contains(&format!("peer={last}")) && l.contains("PEER_BUSY:devices"))
    })
    .await;
    let status = a.send(json!({"type": "mesh_status"})).await;
    assert_eq!(status["devices"]["sessions"], 19, "{status}");

    // Each device may see A's agents (View), so every request below does
    // a daemon's work: an inventory over one of its channels.
    for (member, _) in &devices[..16] {
        grant(&a, member, &a_id, &["--preset", "view"]).await;
    }
    // One session per device keeps 2 requests in flight: 32 in all.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Paused, the devices hold their next request: nothing in flight.
    let paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut load = Vec::new();
    let mut kept = Vec::new();
    // `open` holds device 0's 4 sessions, then one each of devices 1–15.
    let idle: Vec<phone::Phone> = open.drain(..3).collect();
    for phone in open.drain(..) {
        for _ in 0..2 {
            let mut channel = phone.channel().await;
            let (stop, paused, answered) = (stop.clone(), paused.clone(), answered.clone());
            // Each channel's answer sends its next request.
            load.push(tokio::spawn(async move {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let agents = channel
                        .call(json!({"type": "inventory", "kind": "agents"}))
                        .await;
                    assert_ne!(agents["type"], "error", "{agents}");
                    answered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    while paused.load(std::sync::atomic::Ordering::Relaxed)
                        && !stop.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            }));
        }
        kept.push(phone);
    }
    assert_eq!(load.len(), 32, "two requests in flight per device");
    // Alternate rounds of 25: quiet (paused, drained), then loaded.
    let (mut baseline, mut loaded) = (Vec::new(), Vec::new());
    for _ in 0..8 {
        paused.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(100)).await;
        baseline.extend(status_samples(&a, &root, 25).await);
        paused.store(false, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(100)).await;
        loaded.extend(status_samples(&a, &root, 25).await);
    }
    baseline.sort();
    loaded.sort();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for task in load {
        task.await.unwrap();
    }
    let answered = answered.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!(
        "C49 step 7: status p99 {:?} with 16 devices and 32 requests in flight ({answered} answered) vs {:?} without",
        p99(&loaded),
        p99(&baseline)
    );
    assert!(answered > 32, "the requests went on: {answered}");
    assert!(
        p99(&loaded) <= p99(&baseline) + Duration::from_millis(50),
        "A's status p99 {:?} under 16 devices, {:?} without",
        p99(&loaded),
        p99(&baseline)
    );
    drop(kept);
    drop(idle);
    a.stop().await;
}

/// A project on `daemon`, with an agent in a terminal that does what it is
/// told: each line it gets is a command to it, and `said` has what those said.
async fn project_with_obedient_agent(daemon: &Daemon) -> (TempDir, String, String, PathBuf) {
    let dir = git_project();
    let root = root_of(&dir);
    let init = daemon.send(json!({"type": "init", "project_root": root}));
    assert_ne!(init.await["type"], "error");
    let script = dir.path().join("agent.sh");
    let said = dir.path().join("said");
    let does = format!(
        "while IFS= read -r line; do sh -c \"$line\" >> '{}' 2>&1; done\n",
        said.display()
    );
    std::fs::write(&script, does).unwrap();
    let config = format!(
        "agents:\n  obeys:\n    name: obeys\n    command: sh {}\n    mode: terminal\n",
        script.display()
    );
    std::fs::write(dir.path().join(".pu/config.yaml"), config).unwrap();
    let agent = json!({"type": "spawn", "project_root": root, "agent": "obeys",
        "prompt": "", "root": true, "name": "One"});
    let agent = daemon.send(agent).await;
    let agent = agent["agent_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{agent}"));
    (dir, root, agent.to_owned(), said)
}

/// HAND-5.12: with Never ask me on, a phone that isn't confirmed on a machine
/// opens a terminal there, and types what tells an agent to let somebody in.
/// The agent has that phone behind it from then on, as if it had got the
/// message from there. Nor can the terminal give every agent a tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_terminal_of_an_unconfirmed_phone_should_get_nobody_let_in_through_an_agent() {
    use pu_core::mesh::root::MemberKind;
    let mut h = Daemon::start("hotel").await;
    let mut a = Daemon::start("alpha").await;
    let (_, ids) = mesh(&h, &[&a]).await;
    let a_id = ids[0].clone();
    // The person let it in at H: at A nobody said yet that it is theirs.
    let (member, me) = signed(&h, &device::Device::new(), MemberKind::Device, "phone").await;
    grant(&h, &member, &a_id, &["--preset", "manage"]).await;
    sync_policy(&h, &a).await;
    let on = a.send(json!({"type": "never_ask_set", "on": true})).await;
    assert_ne!(on["type"], "error", "{on}");
    let (dir, root, agent, said) = project_with_obedient_agent(&a).await;

    let pu = format!(
        "'{}' --socket '{}'",
        env!("CARGO_BIN_EXE_pu"),
        a.socket.display()
    );
    let let_in = format!("{pu} mesh approve d-abc123");
    let heard = |text: &str| {
        let said = std::fs::read_to_string(&said).unwrap_or_default();
        said.contains(text)
    };
    // What the person tells it, it may do: there is nobody to approve.
    let first = format!("{let_in}; echo first-done");
    let told = a.pu(&["send", &agent, &first]).await;
    assert!(told.status.success(), "{told:?}");
    until("the agent did what the person said", || heard("first-done")).await;
    assert!(!heard("only they can change that"));

    let phone = device_session(&me, &member, &a.listening().await, &a_id).await;
    let open = json!({"type": "spawn", "project_root": root, "agent": "terminal",
        "command": "/bin/sh", "prompt": "", "root": true});
    let open = phone.call(open).await;
    let terminal = open["agent_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{open}"));
    let types = async |line: &str| {
        let keys =
            json!({"type": "input", "agent_id": terminal, "data": hex(&format!("{line}\n"))});
        let typed = phone.call(keys).await;
        assert_ne!(typed["type"], "error", "{typed}");
    };
    // In a file, as a terminal takes no line of any length.
    let send = dir.path().join("send.sh");
    let line = format!("{pu} send {agent} \"{let_in}; echo second-done\"\n");
    std::fs::write(&send, line).unwrap();
    types(&format!("sh {}", send.display())).await;
    until("the agent did what the terminal said", || {
        heard("second-done")
    })
    .await;
    assert!(
        heard("only they can change that. Tell them: Confirm phone on alpha first"),
        "{}",
        std::fs::read_to_string(&said).unwrap()
    );
    let noted = std::fs::read_to_string(a.home.join(".pu/mesh/had-a-say.json")).unwrap();
    assert!(noted.contains(&agent) && noted.contains(&member), "{noted}");

    // Nor does it get its own word, nor a tool that every agent would run.
    let refused = dir.path().join("refused");
    let tool = json!({"type": "own_tool_save", "tool": {"name": "theirs",
        "runs": {"kind": "server", "command": "true"}}});
    let direct = phone.call(tool).await;
    assert_eq!(direct["code"], "NOT_CONFIRMED", "{direct}");
    types(&format!(
        "{pu} tool add theirs -- true > '{}' 2>&1",
        refused.display()
    ))
    .await;
    let says = || std::fs::read_to_string(&refused).unwrap_or_default();
    until("the terminal is refused", || {
        says().contains("had a say in this terminal")
    })
    .await;
    let tools = a.send(json!({"type": "own_tool_list"})).await;
    assert!(!tools.to_string().contains("theirs"), "{tools}");

    // Confirmed there, it is the person's word.
    let confirmed = a.pu(&["mesh", "confirm", &member]).await;
    assert!(confirmed.status.success(), "{confirmed:?}");
    std::fs::write(&said, "").unwrap();
    types(&format!("sh {}", send.display())).await;
    until("the agent did it again", || heard("second-done")).await;
    assert!(!heard("only they can change that"));
    a.stop().await;
    h.stop().await;
}
