//! P7 (MESH-BRIDGE, MESH-PLACE): remote execution over two real `pu-engine`
//! daemons on loopback, driven by the real `pu` CLI as in C32.
//!
//! - Both computers have a checkout of one project: clones of a bare
//!   "origin" repository served by `git daemon` on loopback, so they share
//!   a project ID.
//! - `pu spawn --at alpha` from bravo starts the new worktree at bravo's
//!   exact commit, which alpha fetches from its own origin; a commit no
//!   source has is refused and nothing is created.
//! - The R2 abrupt-death lifetime proof for a remote-spawned run: alpha's
//!   daemon is killed outright and the run's whole tree dies with it. On
//!   macOS alpha keeps its default `macos_responsibility` (`remote`), so the
//!   run disclaims responsibility only because a peer launched it.
//! - The daemons are the `pu-engine` binary beside `pu` (see
//!   `mesh_p3_e2e.rs`).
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
    name: String,
    home: PathBuf,
    socket: PathBuf,
    child: Option<tokio::process::Child>,
    _dir: TempDir,
}

impl Daemon {
    async fn start(name: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::write(home.join(".pu/agent-settings.yaml"), SETTINGS).unwrap();
        let socket = home.join(".pu").join("daemon.sock");
        let mut daemon = Self {
            name: name.into(),
            home,
            socket,
            child: None,
            _dir: dir,
        };
        daemon.launch().await;
        daemon
    }

    /// Start (or start again) this computer's daemon in its home.
    async fn launch(&mut self) {
        // Its log, kept for a failure to show (a daemon that died says why).
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("daemon.log"))
            .unwrap();
        let child =
            tokio::process::Command::from(test_isolation::program(engine_binary(), &self.home))
                // Dies with this test (MESH-ISSUE.74).
                .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
                .arg("--socket")
                .arg(&self.socket)
                .env("PU_MACHINE_KEY", "file")
                .env("PU_MESH_HOSTS", "127.0.0.1")
                .env("PU_MESH_DISCOVERY", "off")
                .env("PU_COMPUTER_NAME", &self.name)
                // The default (`remote`): only what a peer launches disclaims.
                .env_remove("PU_MACOS_RESPONSIBILITY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(log)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
        self.child = Some(child);
        let socket = self.socket.clone();
        tokio::time::timeout(Duration::from_secs(20), async move {
            while !matches!(
                try_send(&socket, &Request::Health).await,
                Ok(Response::HealthReport { .. })
            ) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the daemon never answered health");
    }

    /// Kill the daemon outright: no shutdown, no exit records.
    async fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            child.start_kill().unwrap();
            child.wait().await.unwrap();
        }
    }

    async fn send(&self, request: Value) -> Value {
        let request: Request = serde_json::from_value(request).unwrap();
        serde_json::to_value(try_send(&self.socket, &request).await.unwrap()).unwrap()
    }

    /// `pu --socket <this daemon> <args>`, as a person on this computer.
    async fn pu(&self, args: &[&str]) -> Run {
        self.pu_in(&std::env::current_dir().unwrap(), args).await
    }

    /// `pu --socket <this daemon> <args>` (no `--socket` with `--machine`), run from the folder `cwd`.
    async fn pu_in(&self, cwd: &Path, args: &[&str]) -> Run {
        let mut command = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            &self.home,
        ));
        // `--machine` goes through the home's own daemon, which this is.
        if !args.contains(&"--machine") {
            command.arg("--socket").arg(&self.socket);
        }
        let output = command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .current_dir(cwd)
            .args(args)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        Run {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// The last lines of this daemon's log.
    fn log(&self) -> String {
        let log = std::fs::read_to_string(self.home.join("daemon.log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    }

    /// Whether this daemon's whole log has `text`.
    fn logged(&self, text: &str) -> bool {
        std::fs::read_to_string(self.home.join("daemon.log"))
            .unwrap_or_default()
            .contains(text)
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

    /// The project's ID once this daemon has read it.
    async fn project_id(&self, root: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let inventory = self
                .send(json!({"type": "inventory", "kind": "projects"}))
                .await;
            let id = inventory["projects"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["project_root"] == root)
                .and_then(|p| p["project_id"].as_str().map(str::to_string));
            if let Some(id) = id {
                return id;
            }
            assert!(Instant::now() < deadline, "no project ID: {inventory}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn worktrees(&self, root: &str) -> Vec<Value> {
        self.send(json!({"type": "inventory", "kind": "worktrees", "project_root": root}))
            .await["worktrees"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn agent_count(&self) -> usize {
        self.send(json!({"type": "inventory", "kind": "agents"}))
            .await["agents"]
            .as_array()
            .map_or(0, Vec::len)
    }
}

#[derive(Debug)]
struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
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

fn git(dir: &Path, args: &[&str]) -> String {
    let output = test_isolation::git()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn canonical(path: &Path) -> String {
    pu_core::canon::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .to_string()
}

/// Two computers in one mesh, alpha an admin, bravo knowing alpha's
/// address; and one project, cloned from a shared bare origin onto both
/// and registered there. Returns `(alpha, bravo, alpha id, bravo id,
/// origin, alpha's root, bravo's root, project ID)`.
struct World {
    a: Daemon,
    b: Daemon,
    a_id: String,
    b_id: String,
    a_root: String,
    b_root: String,
    project_id: String,
    origin: Option<GitDaemon>,
    _repos: TempDir,
}

/// alpha creates a mesh and bravo joins it; bravo knows alpha's address.
/// Returns `(alpha, bravo, alpha's member ID, bravo's member ID)`.
async fn mesh() -> (Daemon, Daemon, String, String) {
    let a = Daemon::start("alpha").await;
    let b = Daemon::start("bravo").await;
    let created = a.send(json!({"type": "mesh_create", "name": "home"})).await;
    let a_id = created["mesh"]["member_id"].as_str().unwrap().to_string();
    let b_id = mesh_join::join(&a.socket, &b.socket).await;
    let a_address = a.listening().await;
    b.listening().await;
    b.send(json!({"type": "mesh_peer_add", "member": a_id, "address": a_address}))
        .await;
    (a, b, a_id, b_id)
}

async fn world() -> World {
    let (a, b, a_id, b_id) = mesh().await;

    let repos = TempDir::new().unwrap();
    let seed = repos.path().join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(
        repos.path(),
        &["clone", "-q", "--bare", "seed", "origin.git"],
    );
    // A local-path origin keys a computer-scoped (`l-`) project, so the
    // origin is served over `git://` on loopback, as a network remote.
    let origin = GitDaemon::serve(repos.path()).await;
    let url = origin.url("origin.git");
    let clone = |name: &str| {
        git(repos.path(), &["clone", "-q", &url, name]);
        canonical(&repos.path().join(name))
    };
    let (a_root, b_root) = (clone("alpha"), clone("bravo"));
    a.send(json!({"type": "init", "project_root": a_root}))
        .await;
    b.send(json!({"type": "init", "project_root": b_root}))
        .await;
    let project_id = a.project_id(&a_root).await;
    assert_eq!(
        b.project_id(&b_root).await,
        project_id,
        "one project: {}",
        a.send(json!({"type": "inventory", "kind": "projects"}))
            .await
    );
    World {
        a,
        b,
        a_id,
        b_id,
        a_root,
        b_root,
        project_id,
        origin: Some(origin),
        _repos: repos,
    }
}

/// Grant `ops` on alpha to bravo for the project, and give bravo the new
/// policy (so its location hints see the grant).
async fn grant(w: &World, ops: &[&str]) {
    grant_in(w, ops, json!([w.project_id])).await;
}

/// alpha (the admin) grants `from` `ops` on `to` over the project, and
/// bravo gets the new policy.
async fn grant_on(w: &World, from: &str, to: &str, ops: &[&str]) {
    let granted =
        w.a.send(json!({"type": "mesh_grant", "grant": {
            "from": from, "to": to, "ops": ops, "projects": [w.project_id],
        }}))
        .await;
    assert_ne!(granted["type"], "error", "{granted}");
    policy_reaches_bravo(w).await;
}

/// Waits until bravo holds alpha's newest policy, which reaches it by
/// itself (V9).
async fn policy_reaches_bravo(w: &World) {
    let version = w.a.send(json!({"type": "mesh_policy_get"})).await["version"].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    while w.b.send(json!({"type": "mesh_policy_get"})).await["version"] != version {
        assert!(Instant::now() < deadline, "policy {version} never arrived");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `--machine` names the machine and `--project` its root there: nothing
/// on this machine is read, so the project need not be here at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_machine_and_its_project_root_should_spawn_there() {
    let w = world().await;
    let (a, b) = (&w.a, &w.b);
    // Only on alpha: no checkout, no remote, no such path for bravo.
    let only = TempDir::new().unwrap();
    git(only.path(), &["init", "-q", "-b", "main"]);
    git(only.path(), &["commit", "-q", "--allow-empty", "-m", "a"]);
    std::fs::create_dir_all(only.path().join(".pu/templates")).unwrap();
    std::fs::write(
        only.path().join(".pu/templates/there.md"),
        "---\nname: there\ndescription: d\nagent: terminal\ncommand: sleep 300\n---\n",
    )
    .unwrap();
    let root = canonical(only.path());
    a.send(json!({"type": "init", "project_root": root})).await;
    a.project_id(&root).await;
    let head = git(only.path(), &["rev-parse", "HEAD"]);
    let spawn = |more: &[&str]| {
        let mut line = vec!["--machine", "alpha", "--project", &root, "spawn", "--json"];
        line.extend_from_slice(more);
        line.into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let terminal = ["--agent", "terminal", "--command", "sleep 300"];

    // In the project's root.
    let in_root = b
        .pu(&args(&spawn(&[&terminal[..], &["--root"]].concat())))
        .await;
    assert!(in_root.ok, "{in_root:?}");
    assert_eq!(in_root.json()["machine"]["member_id"], w.a_id.as_str());
    assert!(a.worktrees(&root).await.is_empty());

    // In a new worktree: at the commit alpha's checkout is at.
    let new = b
        .pu(&args(&spawn(&[&terminal[..], &["--name", "new"]].concat())))
        .await;
    assert!(new.ok, "{new:?}");
    let worktrees = a.worktrees(&root).await;
    assert_eq!(worktrees.len(), 1, "{worktrees:?}");
    let path = worktrees[0]["path"].as_str().unwrap();
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), head);

    // From a commit named in full, repeatable by its operation ID; a
    // branch of alpha's can't be resolved here, so it is refused.
    let named = spawn(
        &[
            &terminal[..],
            &["--name", "named", "--base", &head, "--op-id", "o-p7-named"],
        ]
        .concat(),
    );
    let (first, second) = (b.pu(&args(&named)).await, b.pu(&args(&named)).await);
    assert!(first.ok && second.ok, "{first:?} {second:?}");
    assert_eq!(first.json()["agent_id"], second.json()["agent_id"]);
    let branch = b
        .pu(&args(&spawn(
            &[&terminal[..], &["--base", "main"]].concat(),
        )))
        .await;
    assert!(
        !branch.ok && branch.stderr.contains("full commit ID"),
        "{branch:?}"
    );

    // Its template, read on alpha: full use covers it, with no grant that
    // names `get_template`.
    let template = spawn(&["--template", "there", "--root"]);
    let templated = b.pu(&args(&template)).await;
    assert!(templated.ok, "{templated:?}");

    // Its swarm, by the grant that names it: each worktree starts at the
    // commit alpha's checkout is at.
    for (path, text) in [
        (
            ".pu/agents/sleeper.yaml",
            "name: sleeper\nagent_type: terminal\ncommand: sleep 300\n",
        ),
        (
            ".pu/swarms/pair.yaml",
            "name: pair\nworktree_count: 2\nroster:\n  - agent_def: sleeper\n    role: build\n",
        ),
    ] {
        let path = only.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    grant_in(&w, &["run_swarm"], Value::Null).await;
    let before = a.worktrees(&root).await.len();
    let swarm = ["--machine", "alpha", "--project", &root, "swarm", "run"];
    let ran = b.pu(&[&swarm[..], &["pair", "--json"]].concat()).await;
    assert!(ran.ok, "{ran:?}");
    let worktrees = a.worktrees(&root).await;
    assert_eq!(worktrees.len(), before + 2, "{worktrees:?}");
    for worktree in &worktrees {
        let path = Path::new(worktree["path"].as_str().unwrap());
        assert_eq!(git(path, &["rev-parse", "HEAD"]), head);
    }
}

/// Grants `ops` over `projects` (`null`: every project).
async fn grant_in(w: &World, ops: &[&str], projects: Value) {
    let granted =
        w.a.send(json!({"type": "mesh_grant", "grant": {
            "from": w.b_id, "to": w.a_id, "ops": ops, "projects": projects,
        }}))
        .await;
    assert_ne!(granted["type"], "error", "{granted}");
    policy_reaches_bravo(w).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_computers_should_spawn_and_resume_at_an_exact_commit() {
    let w = world().await;
    let (a, b) = (&w.a, &w.b);
    // These checks start from the reads only: a new mesh grants full use
    // between computers, so the admin narrows it first.
    a.send(json!({"type": "mesh_ungrant", "from": "*computers", "to": "*computers"}))
        .await;
    a.send(json!({"type": "mesh_grant", "grant": {
        "from": "*computers", "to": "*computers",
        "ops": ["status", "read", "logs", "health", "inventory", "resolve_agent", "agent_health"],
    }}))
    .await;
    // bravo has a commit alpha has not seen: pushed to origin, not fetched.
    git(
        Path::new(&w.b_root),
        &["commit", "-q", "--allow-empty", "-m", "bravo's"],
    );
    git(Path::new(&w.b_root), &["push", "-q", "origin", "main"]);
    let commit = git(Path::new(&w.b_root), &["rev-parse", "HEAD"]);
    let spawn = |name: &str| {
        vec![
            "--project".to_string(),
            w.b_root.clone(),
            "spawn".into(),
            "--at".into(),
            "alpha".into(),
            "--agent".into(),
            "terminal".into(),
            "--command".into(),
            "sleep 300".into(),
            "--name".into(),
            name.into(),
            "--json".into(),
        ]
    };

    // Without a `spawn` grant: refused at alpha, nothing created there.
    let refused = b.pu(&args(&spawn("refused"))).await;
    assert!(
        !refused.ok && refused.stderr.contains("not_granted"),
        "{refused:?}"
    );
    assert!(a.worktrees(&w.a_root).await.is_empty());
    assert!(
        a.audit()
            .lines()
            .any(|l| l.contains(" op=spawn ") && l.contains("outcome=not_granted")),
        "{}",
        a.audit()
    );

    // With it: the worktree starts at exactly bravo's commit, which alpha
    // fetched from its own origin; the answer is labelled with alpha.
    grant(&w, &["spawn", "resume", "suspend"]).await;
    let spawned = b.pu(&args(&spawn("exact"))).await;
    assert!(spawned.ok, "{spawned:?}");
    let spawned = spawned.json();
    assert_eq!(
        spawned["machine"]["member_id"],
        w.a_id.as_str(),
        "{spawned}"
    );
    let agent = spawned["agent_id"].as_str().unwrap().to_string();
    let worktrees = a.worktrees(&w.a_root).await;
    assert_eq!(worktrees.len(), 1, "{worktrees:?}");
    let path = worktrees[0]["path"].as_str().unwrap();
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), commit);
    let status = a
        .send(json!({"type": "status", "project_root": w.a_root, "agent_id": agent}))
        .await;
    assert_eq!(status["lifecycle"], "running", "{status}");

    // A commit no source has (never pushed): refused, nothing created.
    git(
        Path::new(&w.b_root),
        &["commit", "-q", "--allow-empty", "-m", "local only"],
    );
    let unpushed = b.pu(&args(&spawn("unpushed"))).await;
    assert!(
        !unpushed.ok && unpushed.stderr.contains("SOURCE_UNAVAILABLE"),
        "{unpushed:?}"
    );
    assert_eq!(a.worktrees(&w.a_root).await.len(), 1);
    git(
        Path::new(&w.b_root),
        &["reset", "-q", "--hard", "origin/main"],
    );

    // One operation ID is one launch: a repeat answers from the receipt.
    let before = a.agent_count().await;
    let mut once = spawn("once");
    once.extend(["--op-id".to_string(), "o-p7-once".to_string()]);
    let first = b.pu(&args(&once)).await;
    let second = b.pu(&args(&once)).await;
    assert!(first.ok && second.ok, "{first:?} {second:?}");
    assert_eq!(first.json()["agent_id"], second.json()["agent_id"]);
    assert_eq!(a.agent_count().await, before + 1);

    // A repeat names the commit it started at (`--base <sha>`, as the CLI
    // prints it), so a branch that moved since doesn't make it a conflict.
    let started = git(Path::new(&w.b_root), &["rev-parse", "HEAD"]);
    let mut moved = spawn("moved");
    moved.extend(["--op-id".to_string(), "o-p7-moved".to_string()]);
    let first = b.pu(&args(&moved)).await;
    assert!(first.ok, "{first:?}");
    git(
        Path::new(&w.b_root),
        &["commit", "-q", "--allow-empty", "-m", "moved on"],
    );
    moved.extend(["--base".to_string(), started.clone()]);
    let again = b.pu(&args(&moved)).await;
    assert!(again.ok, "{again:?}");
    assert_eq!(first.json()["agent_id"], again.json()["agent_id"]);
    assert_eq!(a.agent_count().await, before + 2);
    git(Path::new(&w.b_root), &["reset", "-q", "--hard", &started]);

    // A peer's new worktree starts at an exact commit: one without is
    // refused, nothing created.
    let unpinned = b
        .send(
            json!({"type": "mesh_peer_call", "member": w.a_id, "request": {
                "type": "spawn", "project_root": w.a_root, "prompt": "", "agent": "terminal",
                "command": "sleep 1", "name": "unpinned", "fetch_base": true,
            }}),
        )
        .await;
    assert_eq!(unpinned["code"], "INVALID_ARGUMENT", "{unpinned}");
    assert_eq!(a.agent_count().await, before + 2);

    // From inside the checkout, `--at` needs no `--project`: the project is
    // the one this folder is in, mapped to alpha's checkout of it.
    let here = b
        .pu_in(Path::new(&w.b_root), &args(&spawn("here")[2..]))
        .await;
    assert!(here.ok, "{here:?}");
    assert_eq!(here.json()["machine"]["member_id"], w.a_id.as_str());
    assert_eq!(a.agent_count().await, before + 3);

    // A launch from a peer names a registered project, never a folder:
    // even a grant over every project reaches no unregistered one.
    // Nor does any other request that names a project, a swarm included.
    grant_in(&w, &["spawn", "run_swarm"], Value::Null).await;
    // A folder of its own: `/tmp` would be an ancestor of a home under it
    // (Linux), refused before registration is even asked.
    let unregistered = TempDir::new().unwrap();
    let unregistered = unregistered.path().to_string_lossy().to_string();
    for request in [
        json!({"type": "spawn", "project_root": unregistered, "prompt": "", "agent": "terminal",
               "root": true, "command": "sleep 1"}),
        json!({"type": "run_swarm", "project_root": unregistered, "swarm_name": "any"}),
    ] {
        let stray = b
            .send(json!({"type": "mesh_peer_call", "member": w.a_id, "request": request}))
            .await;
        assert_eq!(stray["code"], "PROJECT_NOT_REGISTERED", "{stray}");
    }

    // Resume by address: suspended on alpha, put back in play from bravo.
    let suspended = a
        .send(json!({"type": "suspend", "project_root": w.a_root,
                     "target": {"agent": agent}}))
        .await;
    assert_ne!(suspended["type"], "error", "{suspended}");
    let resumed = b.pu(&["play", &format!("alpha:{agent}"), "--json"]).await;
    assert!(resumed.ok, "{resumed:?}");
    assert_eq!(resumed.json()["machine"]["member_id"], w.a_id.as_str());
    let status = a
        .send(json!({"type": "status", "project_root": w.a_root, "agent_id": agent}))
        .await;
    assert_eq!(status["status"], "running", "{status}");

    // The location picker's data (MESH-PLACE): this computer and alpha,
    // with alpha's checkout and the spawn grant; then alpha as the default.
    let shown = b
        .pu(&["--project", &w.b_root, "projects", "location", "--json"])
        .await;
    assert!(shown.ok, "{shown:?}");
    let shown = shown.json();
    assert_eq!(shown["default_location"], "local", "{shown}");
    let alpha = shown["locations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["key"] == w.a_id.as_str())
        .unwrap_or_else(|| panic!("no alpha in {shown}"))
        .clone();
    assert_eq!(alpha["state"], "ok", "{shown}");
    assert_eq!(alpha["checkout"], w.a_root.as_str(), "{shown}");
    assert_eq!(alpha["can_spawn"], true, "{shown}");
    let set = b
        .pu(&[
            "--project",
            &w.b_root,
            "projects",
            "location",
            "alpha",
            "--json",
        ])
        .await;
    assert!(set.ok, "{set:?}");
    assert_eq!(set.json()["default_location"], w.a_id.as_str());
}

/// Read pids that a run's command wrote, one per file, once all exist.
async fn wait_for_pids(files: &[PathBuf]) -> Vec<u32> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let pids: Vec<Option<u32>> = files
                .iter()
                .map(|f| std::fs::read_to_string(f).ok()?.trim().parse().ok())
                .collect();
            if pids.iter().all(Option::is_some) {
                return pids.into_iter().flatten().collect();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run never reported its processes")
}

fn alive(pid: u32) -> bool {
    // A zombie waiting for its parent is dead for this proof.
    let ps = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    let state = String::from_utf8_lossy(&ps.stdout).trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}

/// `setsid` for the scripts (macOS has no `setsid` command).
const SETSID: &str = r#"perl -MPOSIX -e "POSIX::setsid(); exec @ARGV""#;

/// R2 abrupt-death lifetime proof for a remote-spawned run (C14, MESH-BRIDGE):
/// a direct child, a descendant that ignores HUP and TERM, and double-forked
/// descendants in sessions of their own (one with its environment cleared)
/// all die within 3 s of alpha's daemon being killed, and the next daemon
/// settles the run `interrupted`.
/// MESH-MIRROR: with the origin gone (an offline mesh), worktrees still
/// start at exact unpushed commits at any location, through the hub's
/// mirror: pushed into it over the mesh and kept on the hub, and fetched
/// out of it over the mesh by another computer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_hub_mirror_should_start_worktrees_without_the_origin() {
    let mut w = world().await;
    // alpha is the hub; each computer can reach the other.
    let a_address = w.a.listening().await;
    let hub =
        w.a.send(json!({"type": "mesh_hub_set", "member": w.a_id, "addresses": [a_address]}))
            .await;
    assert_ne!(hub["type"], "error", "{hub}");
    let b_address = w.b.listening().await;
    w.a.send(json!({"type": "mesh_peer_add", "member": w.b_id, "address": b_address}))
        .await;
    grant_on(
        &w,
        &w.b_id,
        &w.a_id,
        &["spawn", "mirror_push", "mirror_fetch"],
    )
    .await;
    grant_on(&w, &w.a_id, &w.b_id, &["spawn"]).await;
    // No internet: the origin is gone.
    drop(w.origin.take());
    let spawn = |root: &str, at: &str, name: &str| {
        vec![
            "--project".to_string(),
            root.to_owned(),
            "spawn".into(),
            "--at".into(),
            at.into(),
            "--agent".into(),
            "terminal".into(),
            "--command".into(),
            "sleep 300".into(),
            "--name".into(),
            name.into(),
            "--json".into(),
        ]
    };

    // bravo's unpushed commit: bravo puts it in the hub's mirror over the
    // mesh, and alpha (the hub) starts from its own mirror.
    let b_root = Path::new(&w.b_root);
    git(
        b_root,
        &["commit", "-q", "--allow-empty", "-m", "bravo offline"],
    );
    let commit = git(b_root, &["rev-parse", "HEAD"]);
    let spawned =
        w.b.pu(&args(&spawn(&w.b_root, "alpha", "from-bravo")))
            .await;
    assert!(spawned.ok, "{spawned:?}\nalpha's log:\n{}", w.a.log());
    assert!(spawned.stderr.contains("hub's mirror"), "{spawned:?}");
    let worktrees = w.a.worktrees(&w.a_root).await;
    assert_eq!(worktrees.len(), 1, "{worktrees:?}");
    let path = worktrees[0]["path"].as_str().unwrap();
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), commit);

    // alpha's unpushed commit: kept in its own mirror, and bravo fetches
    // it from the hub over the mesh.
    let a_root = Path::new(&w.a_root);
    git(
        a_root,
        &["commit", "-q", "--allow-empty", "-m", "alpha offline"],
    );
    let commit = git(a_root, &["rev-parse", "HEAD"]);
    let spawned =
        w.a.pu(&args(&spawn(&w.a_root, "bravo", "from-alpha")))
            .await;
    assert!(spawned.ok, "{spawned:?}");
    let worktrees = w.b.worktrees(&w.b_root).await;
    assert_eq!(worktrees.len(), 1, "{worktrees:?}");
    let path = worktrees[0]["path"].as_str().unwrap();
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), commit);
    // From inside a worktree it is that worktree's code that goes, not the
    // main checkout's (MESH-RUN.4).
    let here = w.a.worktrees(&w.a_root).await[0]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let here = Path::new(&here);
    git(
        here,
        &["commit", "-q", "--allow-empty", "-m", "worktree only"],
    );
    std::fs::write(here.join("draft.txt"), "x").unwrap();
    let commit = git(here, &["rev-parse", "HEAD"]);
    let from_here = spawn("", "bravo", "from-worktree");
    let spawned = w.a.pu_in(here, &args(&from_here[2..])).await;
    assert!(spawned.ok, "{spawned:?}");
    assert!(
        spawned.stderr.contains("uncommitted changes"),
        "{spawned:?}"
    );
    let worktrees = w.b.worktrees(&w.b_root).await;
    let started = worktrees
        .iter()
        .find(|worktree| worktree["name"] == "from-worktree")
        .unwrap_or_else(|| panic!("{worktrees:?}"));
    let path = started["path"].as_str().unwrap();
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), commit);
    // All went through the hub's mirror, each under its own grant.
    let audit = w.a.audit();
    for op in ["mirror_push", "mirror_fetch"] {
        assert!(
            audit
                .lines()
                .any(|l| l.contains(&format!(" op={op} ")) && l.contains("outcome=ok")),
            "{op}: {audit}"
        );
    }
    // The hub mirrors only projects it has a checkout of: a project ID
    // a caller names is never a mirror, nor a fetch from anywhere, even
    // under a grant over every project.
    grant_in(&w, &["mirror_fetch"], Value::Null).await;
    let elsewhere = pu_core::git_identity::project_id("github.com/someone/elsewhere");
    let refused =
        w.b.send(
            json!({"type": "mesh_peer_call", "member": w.a_id, "request": {
                "type": "mirror_fetch", "project_id": elsewhere, "commit": commit,
            }}),
        )
        .await;
    assert_eq!(refused["code"], "MIRROR_UNAVAILABLE", "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|m| m.contains("no checkout")),
        "{refused}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_remote_spawned_run_should_not_outlive_its_daemon() {
    let mut w = world().await;
    grant(&w, &["spawn"]).await;
    let marks = TempDir::new().unwrap();
    let mark = |name: &str| marks.path().join(name).display().to_string();
    let detached = |name: &str, clear: bool| {
        format!(
            "({SETSID} {env}/bin/sh -c 'trap \"\" HUP TERM; echo $$ > {file}; exec /bin/sleep 120' &) ; ",
            env = if clear { "env -i " } else { "" },
            file = mark(name),
        )
    };
    let script = format!(
        "sleep 120 & echo $! > {child}; \
         (trap '' HUP TERM; sleep 120 & echo $! > {stubborn}; wait) & \
         {detached}{cleared}sleep 120",
        child = mark("child"),
        stubborn = mark("stubborn"),
        detached = detached("detached", false),
        cleared = detached("cleared", true),
    );
    let command = format!("sh -c '{}'", script.replace('\'', r"'\''"));
    let spawned =
        w.b.pu(&[
            "--project",
            &w.b_root,
            "spawn",
            "--at",
            "alpha",
            "--root",
            "--agent",
            "terminal",
            "--command",
            &command,
            "--json",
        ])
        .await;
    assert!(spawned.ok, "{spawned:?}");
    let agent = spawned.json()["agent_id"].as_str().unwrap().to_string();
    let status =
        w.a.send(json!({"type": "status", "project_root": w.a_root, "agent_id": agent}))
            .await;
    eprintln!("run mechanism: {}", status["lifetime_mechanism"]);
    let names = ["child", "stubborn", "detached", "cleared"];
    let files: Vec<PathBuf> = names.iter().map(|n| marks.path().join(n)).collect();
    let mut pids = wait_for_pids(&files).await;
    pids.push(status["pid"].as_u64().expect("the agent has a process") as u32);
    let down: Vec<_> = pids
        .iter()
        .zip(names.iter().chain(["agent"].iter()))
        .filter(|(pid, _)| !alive(**pid))
        .collect();
    assert!(
        down.is_empty(),
        "the tree is up, but for {down:?} of {pids:?}\nalpha's log:\n{}",
        w.a.log()
    );
    // macOS: the run disclaimed responsibility only because a peer launched
    // it (alpha keeps the default `remote`), so every process in it names
    // the run's root responsible, however it detached; a run alpha starts
    // for itself does not disclaim.
    #[cfg(target_os = "macos")]
    {
        let root = *pids.last().unwrap();
        for (pid, name) in pids.iter().zip(names.iter().chain(["agent"].iter())) {
            assert_eq!(responsible_for(*pid), root, "{name} ({pid})");
        }
        let local =
            w.a.pu(&[
                "--project",
                &w.a_root,
                "spawn",
                "--root",
                "--agent",
                "terminal",
                "--command",
                "sleep 120",
                "--json",
            ])
            .await;
        assert!(local.ok, "{local:?}");
        let local = local.json()["agent_id"].as_str().unwrap().to_string();
        let status =
            w.a.send(json!({"type": "status", "project_root": w.a_root, "agent_id": local}))
                .await;
        let pid = status["pid"]
            .as_u64()
            .expect("the local agent has a process") as u32;
        assert_ne!(responsible_for(pid), pid, "a local run does not disclaim");
        pids.push(pid);
    }

    // The guardian has scanned the run at least once.
    tokio::time::sleep(Duration::from_millis(600)).await;
    w.a.kill().await;
    let killed = Instant::now();
    while pids.iter().any(|p| alive(*p)) && killed.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<(u32, &str)> = pids
        .iter()
        .copied()
        .zip(names.iter().copied().chain(["agent", "local agent"]))
        .filter(|(p, _)| alive(*p))
        .collect();
    for (pid, _) in &left {
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
    }
    // The tree-sweep's documented gap (`guardian/sweep.rs`, DAEMON-012): a
    // descendant that clears its environment and leaves the run's session
    // between two scans can survive. Only a cgroup (Linux) or the
    // responsible process (macOS) closes it, and a CI runner has neither.
    let gap = status["lifetime_mechanism"] == "tree-sweep";
    let left: Vec<_> = left
        .into_iter()
        .filter(|(_, name)| !(gap && *name == "cleared"))
        .collect();
    assert!(
        left.is_empty(),
        "outlived alpha's daemon ({}): {left:?}\nalpha's log:\n{}",
        status["lifetime_mechanism"],
        w.a.log()
    );
    eprintln!("tree gone {:?} after the daemon died", killed.elapsed());

    // The next daemon settles the run before it serves anything.
    w.a.launch().await;
    let after =
        w.a.send(json!({"type": "status", "project_root": w.a_root, "agent_id": agent}))
            .await;
    assert_eq!(after["lifecycle"], "interrupted", "{after}");
}

/// The process macOS holds responsible for `pid` (0 when unknown).
#[cfg(target_os = "macos")]
fn responsible_for(pid: u32) -> u32 {
    unsafe extern "C" {
        fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
    }
    // SAFETY: takes a pid; returns -1 or 0 when there is none.
    let responsible = unsafe { responsibility_get_pid_responsible_for_pid(pid as libc::pid_t) };
    responsible.max(0) as u32
}

fn args(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// `git daemon` serving `base` read-write on a free loopback port; killed
/// on drop.
struct GitDaemon {
    child: std::process::Child,
    port: u16,
}

impl GitDaemon {
    async fn serve(base: &Path) -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // The daemon lives exactly as long as this test's end of a pipe: a
        // shell holds it and kills it when the pipe closes, which happens on
        // drop and also when the test process dies outright, so it is never
        // left behind holding a port (or a heavy-build lock).
        let child = test_isolation::program("sh", test_isolation::home())
            .args([
                "-c",
                r#"git daemon "$@" </dev/null & d=$!; cat >/dev/null; kill "$d"; wait "$d""#,
                "sh",
                "--reuseaddr",
                "--export-all",
                "--enable=receive-pack",
            ])
            .arg(format!("--base-path={}", base.display()))
            .args(["--listen=127.0.0.1", &format!("--port={port}")])
            .arg(base)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("git daemon");
        let daemon = Self { child, port };
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < deadline, "git daemon never listened");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        daemon
    }

    fn url(&self, repository: &str) -> String {
        format!("git://127.0.0.1:{}/{repository}", self.port)
    }
}

impl Drop for GitDaemon {
    fn drop(&mut self) {
        // Closing the pipe makes the shell kill the daemon and wait for it.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

/// MESH-LOAD.3, .4 over two real daemons: alpha's `pu status --json`
/// carries bravo's stats (read as a default read, with no grant), and a
/// `SubscribeMachineStats` routed to bravo streams snapshots until alpha's
/// client hangs up, after which bravo has no subscriber left sampling.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_computers_should_report_and_stream_each_others_load() {
    let (a, b, a_id, b_id) = mesh().await;
    let b_address = b.listening().await;
    a.send(json!({"type": "mesh_peer_add", "member": b_id, "address": b_address}))
        .await;

    let run = a.pu(&["status", "--json", "--timeout", "10"]).await;
    assert!(run.ok, "{run:?}");
    let status = run.json();
    let computers = status["machines"].as_array().unwrap();
    let row = |id: &str| {
        computers
            .iter()
            .find(|row| row["machine"]["member_id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {status}"))
            .clone()
    };
    let (me, bravo) = (row(&a_id), row(&b_id));
    assert_eq!(bravo["state"], "ok", "{bravo}\nbravo's log:\n{}", b.log());
    for stats in [&me["stats"], &bravo["stats"]] {
        assert!(stats["cpu_count"].as_u64().unwrap() >= 1, "{stats}");
        assert!(
            stats["mem_used_bytes"].as_u64().unwrap() <= stats["mem_total_bytes"].as_u64().unwrap(),
            "{stats}"
        );
        assert!(stats["disk_total_bytes"].as_u64().unwrap() > 0, "{stats}");
        let clis: Vec<&str> = stats["agent_clis"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cli| cli["name"].as_str().unwrap())
            .collect();
        assert_eq!(clis[..3], ["claude", "codex", "opencode"], "{stats}");
    }
    let text = a.pu(&["status", "--timeout", "10"]).await;
    assert!(text.ok, "{text:?}");
    assert!(
        text.stdout
            .lines()
            .filter(|line| line.contains("load ") && line.contains(" GB free"))
            .count()
            >= 2,
        "{}",
        text.stdout
    );

    // The stream, routed to bravo through alpha's daemon.
    let stream = pu_transport::connect(&Endpoint::for_socket(&a.socket).unwrap())
        .await
        .unwrap();
    let (reader, mut writer) = stream.into_split();
    let call = json!({"type": "mesh_peer_call", "member": b_id,
                      "request": {"type": "subscribe_machine_stats"}});
    writer
        .write_all((call.to_string() + "\n").as_bytes())
        .await
        .unwrap();
    let mut reader = BufReader::new(reader);
    let mut stamps = Vec::new();
    for _ in 0..2 {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
            .await
            .expect("a snapshot every 3 s")
            .unwrap();
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(frame["type"], "machine_stats", "{frame}");
        stamps.push(frame["sampled_at"].as_str().unwrap().to_string());
    }
    assert_ne!(stamps[0], stamps[1], "each snapshot is a new sample");
    assert!(
        b.logged("machine stats: sampling for a subscriber"),
        "{}",
        b.log()
    );
    drop((reader, writer));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !b.logged("machine stats: last subscriber left, sampling stopped") {
        assert!(
            Instant::now() < deadline,
            "bravo still samples for a client that left:\n{}",
            b.log()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// alpha may do on bravo what a machine's own sign-in allows (Manage).
async fn manage_bravo(w: &World) {
    let ops = pu_core::mesh::policy::presets::ops("manage").unwrap();
    let granted =
        w.a.send(json!({"type": "mesh_grant", "grant": {
            "from": w.a_id, "to": w.b_id, "ops": ops,
        }}))
        .await;
    assert_ne!(granted["type"], "error", "{granted}");
    policy_reaches_bravo(w).await;
}

/// `pu projects remove` on another machine, with the Full access a new mesh
/// gives: it refuses over live agents, then suspends them when told to, and
/// the folder stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_full_access_should_remove_a_project_from_another_machine() {
    let w = world().await;
    let b_address = w.b.listening().await;
    w.a.send(json!({"type": "mesh_peer_add", "member": w.b_id, "address": b_address}))
        .await;
    let spawned =
        w.b.send(
            json!({"type": "spawn", "project_root": w.b_root, "agent": "terminal",
            "prompt": "", "root": true, "command": "sleep 300"}),
        )
        .await;
    let agent = spawned["agent_id"].as_str().unwrap().to_owned();
    let remove = |extra: &[&str]| {
        let mut args = vec!["--machine", "bravo", "projects", "remove", &w.b_root];
        args.extend(extra);
        args.push("--json");
        args.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let asked = w.a.pu(&args(&remove(&[]))).await;
    let said = format!("{}{}", asked.stdout, asked.stderr);
    assert!(said.contains("PROJECT_HAS_LIVE_AGENTS"), "{asked:?}");
    let removed = w.a.pu(&args(&remove(&["--suspend-agents"]))).await;
    assert!(removed.ok, "{removed:?}\nbravo's log:\n{}", w.b.log());
    assert!(removed.stdout.contains(&agent), "{removed:?}");
    let left =
        w.b.send(json!({"type": "inventory", "kind": "projects"}))
            .await;
    assert!(!left.to_string().contains(&w.b_root), "{left}");
    assert!(pu_core::paths::manifest_path(Path::new(&w.b_root)).is_file());
}

/// MESH-RUN.1: `--at` a machine that has never had the project clones it
/// there, then starts at this machine's exact commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_without_the_project_should_clone_it_there_and_start() {
    let w = world().await;
    manage_bravo(&w).await;
    let removed =
        w.b.send(json!({"type": "remove_project", "project_root": w.b_root}))
            .await;
    assert_ne!(removed["type"], "error", "{removed}");
    let there = TempDir::new().unwrap();
    // Clones go beside the machine's last project.
    let neighbour = there.path().join("neighbour");
    std::fs::create_dir(&neighbour).unwrap();
    git(&neighbour, &["init", "-q", "-b", "main"]);
    git(
        &neighbour,
        &["commit", "-q", "--allow-empty", "-m", "first"],
    );
    w.b.send(json!({"type": "init", "project_root": canonical(&neighbour)}))
        .await;
    let b_address = w.b.listening().await;
    w.a.send(json!({"type": "mesh_peer_add", "member": w.b_id, "address": b_address}))
        .await;
    let commit = git(Path::new(&w.a_root), &["rev-parse", "HEAD"]);
    let spawn = |base: Option<&str>, name: &str| {
        let mut args = vec![
            "--project",
            &w.a_root,
            "spawn",
            "--at",
            "bravo",
            "--agent",
            "terminal",
            "--command",
            "sleep 300",
            "--json",
            "--name",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        args.push(name.to_owned());
        args.extend(
            base.into_iter()
                .flat_map(|b| ["--base".to_owned(), b.to_owned()]),
        );
        args
    };
    let clone = there.path().join("origin");

    let refused =
        w.a.pu(&args(&spawn(Some("no-such-branch"), "bad-base")))
            .await;
    assert!(!refused.ok, "{refused:?}");
    assert!(!clone.exists(), "a bad base clones nothing: {refused:?}");

    let spawned = w.a.pu(&args(&spawn(None, "first"))).await;
    assert!(spawned.ok, "{spawned:?}\nbravo's log:\n{}", w.b.log());
    assert!(spawned.stderr.contains("cloning"), "{spawned:?}");
    let root = canonical(&clone);
    assert_eq!(w.b.project_id(&root).await, w.project_id);
    let worktrees = w.b.worktrees(&root).await;
    assert_eq!(worktrees.len(), 1, "{worktrees:?}");
    let path = worktrees[0]["path"].as_str().unwrap();
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), commit);

    // Cloned once: the next spawn uses that checkout.
    let again = w.a.pu(&args(&spawn(None, "second"))).await;
    assert!(again.ok, "{again:?}");
    assert!(!again.stderr.contains("cloning"), "{again:?}");
    assert_eq!(w.b.worktrees(&root).await.len(), 2);
}

/// A clone that fails says why and leaves the other machine as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_clone_that_fails_should_say_why_and_register_nothing() {
    let mut w = world().await;
    manage_bravo(&w).await;
    w.b.send(json!({"type": "remove_project", "project_root": w.b_root}))
        .await;
    let b_address = w.b.listening().await;
    w.a.send(json!({"type": "mesh_peer_add", "member": w.b_id, "address": b_address}))
        .await;
    drop(w.origin.take());

    let refused =
        w.a.pu(&[
            "--project",
            &w.a_root,
            "spawn",
            "--at",
            "bravo",
            "--agent",
            "terminal",
            "--command",
            "sleep 300",
        ])
        .await;

    assert!(!refused.ok, "{refused:?}");
    assert!(refused.stderr.contains("could not clone"), "{refused:?}");
    let left =
        w.b.send(json!({"type": "inventory", "kind": "projects"}))
            .await;
    assert_eq!(left["projects"], json!([]), "{left}");
}

/// Every machine is one: from alpha, a view shows bravo's checkout of the
/// project beside its own, a bare ID of bravo's works, a bulk removal stays
/// on alpha and says what bravo still has, and a frozen bravo is named
/// within the wait instead of failing or holding up the command.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_no_machine_should_cover_and_find_across_the_mesh() {
    let w = world().await;
    let b_address = w.b.listening().await;
    w.a.send(json!({"type": "mesh_peer_add", "member": w.b_id, "address": b_address}))
        .await;
    let mut agents = Vec::new();
    for (on, root) in [(&w.a, &w.a_root), (&w.b, &w.b_root)] {
        let spawned = on
            .send(
                json!({"type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "name": "work", "command": "sleep 300"}),
            )
            .await;
        agents.push((
            spawned["agent_id"].as_str().unwrap().to_owned(),
            spawned["worktree_id"].as_str().unwrap().to_owned(),
        ));
    }
    let (_, a_worktree) = &agents[0];
    let (b_agent, b_worktree) = &agents[1];
    let nowhere = TempDir::new().unwrap();
    let run = async |args: &[&str]| w.a.pu_in(nowhere.path(), args).await;
    let json_of = async |args: &[&str]| {
        let ran = run(args).await;
        assert!(ran.ok, "{args:?}: {ran:?}\nbravo's log:\n{}", w.b.log());
        ran.json()
    };

    // One project, with a row for each machine's worktree.
    let wait = ["--timeout", "10", "--json"];
    let status = json_of(&[&["status"][..], &wait].concat()).await;
    let projects = status["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1, "{status}");
    assert_eq!(projects[0]["project_root"], w.a_root.as_str());
    assert_eq!(projects[0]["checkouts"].as_array().unwrap().len(), 2);
    let on = |rows: &Value, id: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {rows}"))["machine"]["name"]
            .clone()
    };
    assert_eq!(on(&projects[0]["worktrees"], a_worktree), "alpha");
    assert_eq!(on(&projects[0]["worktrees"], b_worktree), "bravo");
    let list = json_of(&[&["agents", "list"][..], &wait].concat()).await;
    assert_eq!(on(&list["agents"], b_agent), "bravo");
    assert_eq!(list["summary"]["projects"], 1, "{list}");
    assert_eq!(list["complete"], true, "{list}");
    // `--project` is this machine's root, and still covers both.
    let narrowed = [
        &["--project", w.a_root.as_str(), "worktrees", "list"][..],
        &wait,
    ]
    .concat();
    let list = json_of(&narrowed).await;
    assert_eq!(on(&list["worktrees"], b_worktree), "bravo");
    for view in ["pulse", "diff"] {
        let shown = json_of(&[&[view][..], &wait].concat()).await;
        assert_eq!(shown["projects"].as_array().unwrap().len(), 1, "{shown}");
        assert_eq!(shown["unanswered"], json!([]), "{shown}");
    }

    // bravo's IDs, with nothing to say where they are.
    let found = json_of(&["status", "--agent", b_agent, "--json"]).await;
    assert_eq!(found["machine"]["name"], "bravo", "{found}");
    let sent = json_of(&["send", b_agent, "hi", "--json"]).await;
    assert_eq!(sent["machine"]["name"], "bravo", "{sent}");
    let base = json_of(&["worktree-base", "--worktree", b_worktree, "--json"]).await;
    assert!(base.to_string().contains(b_worktree.as_str()), "{base}");
    let missing = run(&["status", "--agent", "ag-nowhere"]).await;
    assert!(missing.stderr.contains("AGENT_NOT_FOUND"), "{missing:?}");

    // `--all` is alpha's alone, and says what bravo has.
    let project = ["--project", w.a_root.as_str()];
    let killed = json_of(&[&project[..], &["kill", "--all", "--json"]].concat()).await;
    assert_eq!(killed["left_elsewhere"][0]["agents"], json!([b_agent]));
    let cleaned = run(&[&project[..], &["clean", "--all", "--json"]].concat()).await;
    assert!(cleaned.ok, "{cleaned:?}");
    assert_eq!(cleaned.json().as_array().unwrap().len(), 1, "{cleaned:?}");
    let left = format!(
        "Left on bravo: 1 worktree ({b_worktree}). To include them: pu --machine bravo --project {} clean --all",
        w.b_root
    );
    assert!(cleaned.stderr.contains(&left), "{cleaned:?}");
    assert!(w.a.worktrees(&w.a_root).await.is_empty());
    assert_eq!(w.b.worktrees(&w.b_root).await.len(), 1);

    // A machine that stops answering is named, and never waited for longer.
    let pid = w.b.child.as_ref().unwrap().id().unwrap().to_string();
    let signal = |signal: &str| {
        let sent = std::process::Command::new("kill")
            .args([signal, &pid])
            .status()
            .expect("kill runs");
        assert!(sent.success());
    };
    signal("-STOP");
    let started = Instant::now();
    let silent = run(&["status", "--json"]).await;
    let took = started.elapsed();
    let unknown = run(&["kill", "--agent", b_agent]).await;
    signal("-CONT");
    assert!(silent.ok, "{silent:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
    let silent = silent.json();
    assert_eq!(silent["unanswered"][0]["machine"]["name"], "bravo");
    assert_eq!(silent["projects"].as_array().unwrap().len(), 1, "{silent}");
    assert!(
        !unknown.ok && unknown.stderr.contains("MACHINES_UNANSWERED"),
        "{unknown:?}"
    );

    // And one worktree of bravo's is removed there by its ID.
    let removed = json_of(&["clean", "--worktree", b_worktree, "--json"]).await;
    assert_eq!(removed["machine"]["name"], "bravo", "{removed}");
    assert!(w.b.worktrees(&w.b_root).await.is_empty());
}
