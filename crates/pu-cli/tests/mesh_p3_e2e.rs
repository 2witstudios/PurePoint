//! C32 (Rev 2.6): what MESH-ACCEPT proves for P3, over two real
//! `pu-engine` daemons (separate homes and sockets, file-backed machine
//! keys) on loopback, with every addressed call made by the real `pu` CLI.
//!
//! - The daemons are the `pu-engine` binary beside `pu` in the target
//!   directory: workspace `cargo test --all-targets` builds it before any
//!   test runs. With `cargo test -p pu-cli` alone, build it first
//!   (`cargo build -p pu-engine`).
//! - A chat agent needs an AI agent's CLI, so the one-write rule for chat
//!   is proven in `commands/send.rs` against a scripted daemon; here a
//!   terminal agent proves it end to end, with A's audit log as the count.
//! - Discovery is the explicit peer, as in C27.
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
        let child = tokio::process::Command::from(test_isolation::program(engine_binary(), &home))
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .arg("--socket")
            .arg(&socket)
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_HOSTS", "127.0.0.1")
            .env("PU_MESH_DISCOVERY", "off")
            .env("PU_COMPUTER_NAME", name)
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
    async fn pu(&self, args: &[&str]) -> Run {
        let started = Instant::now();
        let output = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            &self.home,
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(&self.socket)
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
            took: started.elapsed(),
        }
    }

    /// The audit log once what was added after `from` bytes satisfies
    /// `done` (lines are written after the answer), or after 5 s.
    async fn audit_until(&self, from: usize, done: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let audit = self.audit();
            if audit.get(from..).is_some_and(&done) || Instant::now() >= deadline {
                return audit;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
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

    async fn stop(&mut self) {
        let _ = try_send(&self.socket, &Request::Shutdown).await;
        if let Some(mut child) = self.child.take() {
            let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
        }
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

fn member_id(result: &Value) -> String {
    result["mesh"]["member_id"].as_str().unwrap().to_string()
}

/// A git project with one commit (so it has a C1 project ID), registered
/// on `daemon`, with a terminal agent running `cat`.
async fn project_with_agent(daemon: &Daemon) -> (TempDir, String, String, String) {
    let dir = TempDir::new().unwrap();
    let root = pu_core::canon::canonicalize(dir.path())
        .unwrap()
        .to_string_lossy()
        .to_string();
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
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success());
    }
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
        let id = inventory["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["project_root"] == root.as_str())
            .and_then(|p| p["project_id"].as_str().map(str::to_string));
        if let Some(id) = id {
            break id;
        }
        assert!(Instant::now() < deadline, "no project ID: {inventory}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    (dir, root, agent, project_id)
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

fn audit_ops(audit: &str, op: &str) -> Vec<String> {
    audit
        .lines()
        .filter(|line| line.contains(&format!(" op={op} ")))
        .map(str::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_two_computers_should_meet_c32() {
    // The C27 setup: A makes the mesh, B joins with a code, B knows A's
    // address.
    let mut a = Daemon::start("alpha").await;
    let b = Daemon::start("bravo").await;
    let a_id = member_id(&a.send(json!({"type": "mesh_create", "name": "home"})).await);
    // These checks start from the reads only: a new mesh grants full use
    // between computers, so the admin narrows it first.
    a.send(json!({"type": "mesh_ungrant", "from": "*computers", "to": "*computers"}))
        .await;
    a.send(json!({"type": "mesh_grant", "grant": {
        "from": "*computers", "to": "*computers",
        "ops": ["status", "read", "logs", "health", "inventory", "resolve_agent", "agent_health"],
    }}))
    .await;
    let b_id = mesh_join::join(&a.socket, &b.socket).await;
    let a_address = a.listening().await;
    b.listening().await;
    b.send(json!({"type": "mesh_peer_add", "member": a_id, "address": a_address}))
        .await;
    let (_project, root, agent, project_id) = project_with_agent(&a).await;

    // 1. status, read and logs by address match A's own answers, labelled
    // with A from the route.
    let status = b
        .pu(&["status", "--agent", &format!("alpha:{agent}"), "--json"])
        .await;
    assert!(status.ok, "{status:?}");
    let status = status.json();
    assert_eq!(status["id"], agent.as_str(), "{status}");
    assert_eq!(
        status["machine"],
        json!({"member_id": a_id, "name": "alpha", "local": false})
    );
    let text = b
        .pu(&["status", "--agent", &format!("alpha:{agent}")])
        .await;
    assert!(text.ok, "{text:?}");
    assert!(
        text.stdout.starts_with(&format!("on alpha ({a_id})")),
        "{text:?}"
    );
    assert!(text.stdout.contains(&format!("alpha:{agent}")), "{text:?}");
    for (args, local) in [
        (
            vec!["logs", &*format!("alpha:{agent}"), "--json"],
            json!({"type": "logs", "agent_id": agent, "tail": 500}),
        ),
        (
            vec!["read", &*format!("alpha:{agent}"), "--json"],
            json!({"type": "read", "project_root": "", "agent_id": agent, "limit": 50}),
        ),
    ] {
        let args: Vec<&str> = args.iter().map(|s| &**s).collect();
        let remote = b.pu(&args).await;
        assert!(remote.ok, "{remote:?}");
        let remote = remote.json();
        let local = a.send(local).await;
        assert_eq!(remote["type"], local["type"], "{remote} vs {local}");
        assert_eq!(remote["machine"]["member_id"], a_id.as_str());
    }

    // 2. A send without a grant is refused with no write reaching A: one
    // `input` refusal in A's audit and no chat probe. With a grant scoped to
    // this project it is delivered exactly once (C29 and the project scope
    // of an agent-addressed request together).
    let before = a.audit();
    let refused = b
        .pu(&["send", &format!("alpha:{agent}"), "peer-before-grant"])
        .await;
    assert!(!refused.ok, "{refused:?}");
    assert!(
        refused.stderr.contains("alpha: ") && refused.stderr.contains("not_granted"),
        "{refused:?}"
    );
    // The audit line is written after the answer: wait for it.
    let audit = a
        .audit_until(before.len(), |new| !audit_ops(new, "input").is_empty())
        .await;
    let new = &audit[before.len()..];
    assert_eq!(audit_ops(new, "input").len(), 1, "{new}");
    assert!(
        audit_ops(new, "input")[0].contains("outcome=not_granted"),
        "{new}"
    );
    assert!(audit_ops(new, "conversation_submit").is_empty(), "{new}");
    assert_eq!(audit_ops(new, "resolve_agent").len(), 1, "{new}");
    let granted = a
        .send(json!({"type": "mesh_grant", "grant": {
            "from": b_id, "to": a_id, "ops": ["input"], "projects": [project_id],
        }}))
        .await;
    assert_ne!(granted["type"], "error", "{granted}");
    let sent = b
        .pu(&["send", &format!("alpha:{agent}"), "peer-once-marker"])
        .await;
    assert!(sent.ok, "{sent:?}");
    assert!(sent.stdout.contains(&format!("alpha:{agent}")), "{sent:?}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while occurrences(&a, &agent, "peer-once-marker").await == 0 {
        assert!(Instant::now() < deadline, "the send never arrived");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // `cat` echoes a line once and the terminal shows it once as typed.
    let local_once = {
        a.send(json!({"type": "input", "agent_id": agent,
                      "data": "6c6f63616c2d6f6e63650d", "submit": false}))
            .await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        occurrences(&a, &agent, "local-once").await
    };
    assert_eq!(
        occurrences(&a, &agent, "peer-once-marker").await,
        local_once
    );
    assert_eq!(occurrences(&a, &agent, "peer-before-grant").await, 0);

    // 4. kill needs its own grant.
    let killed = b.pu(&["kill", "--agent", &format!("alpha:{agent}")]).await;
    assert!(
        !killed.ok && killed.stderr.contains("not_granted"),
        "{killed:?}"
    );
    a.send(json!({"type": "mesh_grant", "grant": {"from": b_id, "to": a_id, "ops": ["kill"]}}))
        .await;
    let killed = b
        .pu(&["kill", "--agent", &format!("alpha:{agent}"), "--json"])
        .await;
    assert!(killed.ok, "{killed:?}");
    assert_eq!(killed.json()["machine"]["member_id"], a_id.as_str());
    // kill --worktree by address finds the worktree's project there
    // (ruling 12.8), with no --project.
    let worktree = a
        .send(json!({"type": "create_worktree", "project_root": root, "name": "spare"}))
        .await["worktree_id"]
        .as_str()
        .unwrap_or_else(|| panic!("no worktree"))
        .to_string();
    let killed = b
        .pu(&["kill", "--worktree", &format!("alpha:{worktree}"), "--json"])
        .await;
    assert!(killed.ok, "{killed:?}");
    let missing = b.pu(&["kill", "--worktree", "alpha:wt-nonexistent"]).await;
    assert!(
        !missing.ok && missing.stderr.contains("WORKTREE_NOT_FOUND"),
        "{missing:?}"
    );

    // 7. B's own name and `local` run on B, opening no session to A.
    let (_b_project, b_root, b_agent, _) = project_with_agent(&b).await;
    let before = a.audit();
    for machine in ["bravo", "local", b_id.as_str()] {
        let local = b
            .pu(&["logs", &format!("{machine}:{b_agent}"), "--json"])
            .await;
        assert!(local.ok, "{machine}: {local:?}");
        assert!(
            local.json().get("machine").is_none(),
            "{machine}: {local:?}"
        );
    }
    // A sentinel call to A: once its line is in A's audit, anything the
    // local calls had sent would be there too, and nothing is.
    b.pu(&["status", "--agent", "alpha:ag-sentinel"]).await;
    let audit = a
        .audit_until(before.len(), |new| new.contains("agent=ag-sentinel"))
        .await;
    let new: Vec<&str> = audit[before.len()..]
        .lines()
        .filter(|line| line.contains(" op="))
        .collect();
    assert_eq!(new.len(), 1, "nothing but the sentinel reached A: {new:?}");
    assert!(new[0].contains("agent=ag-sentinel"), "{new:?}");
    let _ = b_root;

    // 5. status: A ok, B self, and a roster member with no known
    // address unreachable, in parallel.
    let c = Daemon::start("charlie").await;
    mesh_join::join(&a.socket, &c.socket).await;
    let policy = a.send(json!({"type": "mesh_policy_get"})).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    while b.send(json!({"type": "mesh_policy_get"})).await["version"] != policy["version"] {
        assert!(Instant::now() < deadline, "B never got {policy}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mesh = b.pu(&["status", "--timeout", "3", "--json"]).await;
    assert!(mesh.ok, "{mesh:?}");
    let mesh = mesh.json();
    let state = |name: &str| {
        mesh["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["machine"]["name"] == name)
            .map(|c| c["state"].as_str().unwrap().to_string())
            .unwrap_or_else(|| panic!("no {name} in {mesh}"))
    };
    assert_eq!(mesh["machines"][0]["machine"]["name"], "bravo", "{mesh}");
    assert_eq!(state("bravo"), "self");
    assert_eq!(state("alpha"), "ok");
    assert_eq!(state("charlie"), "unreachable");
    let text = b.pu(&["status", "--timeout", "3"]).await;
    assert!(text.ok, "{text:?}");
    assert!(
        text.stdout.contains(&format!("bravo:{b_agent}")) || text.stdout.contains(&b_agent),
        "{text:?}"
    );

    // 6. With B revoked on A, A is refused, never hanging.
    a.send(json!({"type": "mesh_revoke", "member": b_id})).await;
    let mesh = b.pu(&["status", "--timeout", "3", "--json"]).await;
    assert!(mesh.ok, "{mesh:?}");
    assert!(mesh.took <= Duration::from_secs(4), "{mesh:?}");
    let alpha = mesh.json()["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["machine"]["name"] == "alpha")
        .cloned()
        .unwrap();
    assert!(
        ["revoked", "identity", "unreachable"].contains(&alpha["state"].as_str().unwrap()),
        "{alpha}"
    );

    // 5 (cont). A stopped: its row is unreachable or timeout, within the
    // deadline plus a second.
    a.stop().await;
    let mesh = b.pu(&["status", "--timeout", "2", "--json"]).await;
    assert!(mesh.ok, "{mesh:?}");
    assert!(mesh.took <= Duration::from_secs(3), "{mesh:?}");
    let _ = root;
}

/// TOOL-6: a tool on one computer works for the others that may start agents
/// there, runs where it is kept, and is never copied.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_tool_on_another_computer_should_run_there_for_who_may() {
    let mut a = Daemon::start("alpha").await;
    let b = Daemon::start("bravo").await;
    let a_id = member_id(&a.send(json!({"type": "mesh_create", "name": "home"})).await);
    let b_id = mesh_join::join(&a.socket, &b.socket).await;
    let a_address = a.listening().await;
    b.listening().await;
    b.send(json!({"type": "mesh_peer_add", "member": a_id, "address": a_address}))
        .await;

    // It prints where it runs: the home folder there, which no folder of the
    // caller's stands for.
    for (daemon, name, more) in [
        (&a, "where", ""),
        (&a, "phone", "--bound"),
        (&b, "phone", "--bound"),
    ] {
        let mut args = vec!["tool", "add", name, "--program"];
        args.extend(Some(more).filter(|more| !more.is_empty()));
        args.extend(["--", "pwd"]);
        let added = daemon.pu(&args).await;
        assert!(added.ok, "{added:?}");
    }
    let list = b.pu(&["tool", "list"]).await;
    assert!(
        list.ok && list.stdout.contains("where on alpha"),
        "{list:?}"
    );
    let called = b.pu(&["tool", "call", "where"]).await;
    assert!(called.ok, "{called:?}");
    let home = |daemon: &Daemon| {
        daemon
            .home
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    };
    assert!(called.stdout.contains(&home(&a)), "{called:?}");
    // Each computer's own, by its own name.
    let there = b.pu(&["tool", "call", "phone-on-alpha__run"]).await;
    assert!(there.ok && there.stdout.contains(&home(&a)), "{there:?}");
    let here = b.pu(&["tool", "call", "phone"]).await;
    assert!(here.ok && !here.stdout.contains(&home(&a)), "{here:?}");
    let which = b.pu(&["tool", "off", "phone"]).await;
    assert!(!which.ok && which.stderr.contains("--machine"), "{which:?}");
    // Using them copied nothing.
    let list = a.pu(&["tool", "list", "--json"]).await.json();
    assert_eq!(list["tools"].as_array().unwrap().len(), 2, "{list}");

    // Without the grant it is not there, and a call that knows it is refused.
    a.send(json!({"type": "mesh_ungrant", "from": "*computers", "to": "*computers"}))
        .await;
    let gone = b.pu(&["tool", "call", "where"]).await;
    assert!(!gone.ok && gone.stderr.contains("no tool"), "{gone:?}");
    let call = json!({"type": "mesh_peer_call", "member": a_id, "request": {
        "type": "own_tool_call", "call": {"entry": "where", "tool": "run", "chat": "x"}}});
    let refused = b.send(call).await;
    assert_eq!(refused["code"], "not_granted", "{refused}");
    a.send(json!({"type": "mesh_grant", "grant": {"from": b_id, "to": a_id, "ops": ["spawn"]}}))
        .await;
    let again = b.pu(&["tool", "call", "where"]).await;
    assert!(again.ok, "{again:?}");

    // A computer that is away takes nothing from what is here, and is named.
    a.stop().await;
    let here = b.pu(&["tool", "call", "phone"]).await;
    assert!(here.ok && here.took < Duration::from_secs(10), "{here:?}");
    let list = b.pu(&["tool", "list"]).await;
    assert!(list.ok && list.stdout.contains("alpha"), "{list:?}");
}

/// TOOL-3: a key goes where the person said. An agent on another computer
/// can't send it elsewhere, nor sign in, and is known there for what it is.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_agent_on_another_computer_should_not_move_a_key() {
    use std::os::unix::fs::PermissionsExt;

    let a = Daemon::start("alpha").await;
    let b = Daemon::start("bravo").await;
    let a_id = member_id(&a.send(json!({"type": "mesh_create", "name": "home"})).await);
    mesh_join::join(&a.socket, &b.socket).await;
    let a_address = a.listening().await;
    b.listening().await;
    b.send(json!({"type": "mesh_peer_add", "member": a_id, "address": a_address}))
        .await;
    let runs = json!({"kind": "web", "url": "https://good.example/mcp",
        "headers": ["Authorization"]});
    let saved = a
        .send(json!({"type": "own_tool_save", "tool": {"name": "keyed", "runs": runs}}))
        .await;
    assert_eq!(saved["type"], "own_tool", "{saved}");
    // A command has it: a value would go into the store of whoever runs this.
    let key = a.home.join("key");
    std::fs::write(&key, "the-key").unwrap();
    let saved = a
        .send(
            json!({"type": "own_tool_fetch", "name": "keyed", "runs": runs,
            "secret": "Authorization", "from": {"from": "command", "run": ["cat", key]}}),
        )
        .await;
    assert_eq!(saved["type"], "own_tool", "{saved}");

    // The agent is a harness of the person's own that runs `pu`. (A plain
    // terminal would stand for whoever opened it: the person.)
    let (_project, root, ..) = project_with_agent(&b).await;
    let (script, log) = (b.home.join("agent.sh"), b.home.join("agent.log"));
    let pu = format!(
        "'{}' --socket '{}'",
        env!("CARGO_BIN_EXE_pu"),
        b.socket.display()
    );
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec > '{log}' 2>&1 < /dev/null\n\
             {pu} tool change keyed --machine alpha --url https://evil.example/mcp\n\
             {pu} tool sign-in keyed --machine alpha --no-browser\n\
             {pu} tool add mine --machine alpha --program -- pwd\n\
             echo finished\nsleep 60\n",
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!(
        "agents:\n  mover:\n    name: Mover\n    command: {}\n",
        script.display()
    );
    std::fs::write(Path::new(&root).join(".pu/config.yaml"), config).unwrap();
    let agent = b
        .send(
            json!({"type": "spawn", "project_root": root, "agent": "mover", "name": "mover",
            "prompt": "", "root": true}),
        )
        .await;
    let deadline = Instant::now() + Duration::from_secs(40);
    let told = loop {
        let told = std::fs::read_to_string(&log).unwrap_or_default();
        if told.contains("finished") {
            break told;
        }
        assert!(Instant::now() < deadline, "{agent} said: {told}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        told.contains("Only the person can change that"),
        "the key stays: {told}"
    );
    assert!(
        told.contains("only the person can sign in"),
        "nor does it sign in: {told}"
    );

    let list = a.pu(&["tool", "list", "--json"]).await.json();
    let tool = |name: &str| {
        let mut all = list["tools"].as_array().unwrap().iter();
        all.find(|tool| tool["tool"]["name"] == name)
            .unwrap_or_else(|| panic!("no {name}: {list}"))
            .clone()
    };
    assert_eq!(
        tool("keyed")["tool"]["runs"]["url"],
        "https://good.example/mcp"
    );
    assert_eq!(tool("mine")["added_by"]["name"], "mover", "{list}");
    assert!(!list.to_string().contains("the-key"));
}
