//! MESH-SSH over two real `pu-engine` daemons (separate homes and sockets,
//! file-backed machine keys): an admin enrols a registered SSH machine with
//! `pu mesh join --ssh`, and then reaches it by `--machine` over the mesh's
//! SSH route, `ssh <host> pu mesh relay`, with its listener off so no other
//! route exists.
//!
//! The fake ssh (`PU_SSH`) runs the remote command as the other computer:
//! the real `pu` with that computer's home.
//!
//! - The daemons are the `pu-engine` binary beside `pu` in the target
//!   directory: workspace `cargo test --all-targets` builds it before any
//!   test runs. With `cargo test -p pu-cli` alone, build it first
//!   (`cargo build -p pu-engine`).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SETTINGS: &str = "meshPort: 0\n";

/// Runs the remote command as the computer whose home is
/// `$FAKE_REMOTE_HOME`; anything else is a failed login.
const FAKE_SSH: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE_SSH_LOG"
last=""
for arg in "$@"; do last="$arg"; done
case "$last" in
  "uname -s") echo Darwin; exit 0 ;;
  *"exec pu mesh relay'") HOME="$FAKE_REMOTE_HOME" exec "$PU_BIN" mesh relay ;;
  *"exec pu mesh join --stdio --json'")
    HOME="$FAKE_REMOTE_HOME" exec "$PU_BIN" mesh join --stdio --json ;;
esac
echo "unexpected ssh invocation: $*" >&2
exit 255
"#;

fn engine_binary() -> PathBuf {
    let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
    assert!(
        engine.exists(),
        "{} is missing: run `cargo build -p pu-engine` (workspace `cargo test --all-targets` builds it)",
        engine.display()
    );
    engine
}

/// The fake ssh and where it logs, reaching `remote`'s home.
struct Ssh {
    program: PathBuf,
    log: PathBuf,
    remote_home: PathBuf,
    _dir: TempDir,
}

impl Ssh {
    fn to(remote_home: &Path) -> Self {
        let dir = TempDir::new().unwrap();
        let program = dir.path().join("ssh");
        std::fs::write(&program, FAKE_SSH).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            program,
            log: dir.path().join("ssh.log"),
            remote_home: remote_home.to_path_buf(),
            _dir: dir,
        }
    }

    fn env(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("PU_SSH", self.program.clone()),
            ("FAKE_SSH_LOG", self.log.clone()),
            ("FAKE_REMOTE_HOME", self.remote_home.clone()),
            ("PU_BIN", PathBuf::from(env!("CARGO_BIN_EXE_pu"))),
        ]
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

struct Daemon {
    home: PathBuf,
    socket: PathBuf,
    env: Vec<(&'static str, PathBuf)>,
    _child: tokio::process::Child,
    _dir: TempDir,
}

impl Daemon {
    async fn start(name: &str, listen: bool, env: Vec<(&'static str, PathBuf)>) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::write(home.join(".pu/agent-settings.yaml"), SETTINGS).unwrap();
        // The default socket, so `pu` finds it from HOME as on a computer.
        let socket = home.join(".pu").join("daemon.sock");
        let mut command = tokio::process::Command::new(engine_binary());
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &home)
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_HOSTS", "127.0.0.1")
            .env("PU_MESH_DISCOVERY", "off")
            .env("PU_COMPUTER_NAME", name)
            .env_remove("PU_MESH_PEER_VERSIONS")
            .envs(env.iter().map(|(k, v)| (*k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if listen {
            command.env_remove("PU_MESH_LISTEN");
        } else {
            command.env("PU_MESH_LISTEN", "off");
        }
        let child = command.spawn().unwrap();
        let daemon = Self {
            home,
            socket,
            env,
            _child: child,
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

    /// `pu <args>` as a person on this computer (its default socket, so
    /// `--machine` can be given).
    async fn pu(&self, args: &[&str]) -> Run {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"))
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .args(args)
            .env("HOME", &self.home)
            .envs(self.env.iter().map(|(k, v)| (*k, v)))
            .env_remove("PU_AGENT_ID")
            .env_remove("PU_PROJECT_ROOT")
            .env_remove("PU_SOCKET")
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

    fn audit(&self) -> String {
        std::fs::read_to_string(self.home.join(".pu/mesh/audit.log")).unwrap_or_default()
    }

    fn machines(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.home.join(".pu/machines.json")).unwrap())
            .unwrap()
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

/// A git project on `daemon` with a terminal agent in it: the agent ID.
async fn agent_on(daemon: &Daemon) -> (TempDir, String) {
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
        let status = pu_core::git_env::git()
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
    (dir, agent)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_an_ssh_machine_should_enrol_it_and_reach_it_over_the_ssh_route() {
    // B has no listener: the SSH route is the only way to it.
    let b = Daemon::start("bravo", false, Vec::new()).await;
    let ssh = Ssh::to(&b.home);
    let a = Daemon::start("alpha", true, ssh.env()).await;
    a.send(json!({"type": "mesh_create", "name": "home"})).await;
    let added = a.pu(&["machine", "add", "box", "fakehost"]).await;
    assert!(added.ok, "{added:?}");
    let (_project, agent) = agent_on(&b).await;

    // Neither enrolled nor trusted: refused, saying how to enrol it.
    let refused = a
        .pu(&["--machine", "box", "status", "--agent", &agent, "--json"])
        .await;
    assert!(!refused.ok, "{refused:?}");
    assert!(
        refused.stderr.contains("pu mesh join --ssh box")
            && refused.stderr.contains("pu machine trust box"),
        "{refused:?}"
    );

    // Enrolment: B signs a request with its own key over the SSH login, A
    // signs it, B joins, and the machine records B's member ID.
    let enrolled = a.pu(&["mesh", "join", "--ssh", "box"]).await;
    assert!(enrolled.ok, "{enrolled:?}\nssh: {}", ssh.log());
    let b_status = b.send(json!({"type": "mesh_status"})).await;
    let b_id = b_status["mesh"]["member_id"]
        .as_str()
        .unwrap_or_else(|| panic!("B did not join: {b_status}"))
        .to_string();
    assert_eq!(a.machines()["machines"][0]["member_id"], b_id.as_str());
    assert!(
        a.audit().contains(&format!("member={b_id}")),
        "A's audit records the signing: {}",
        a.audit()
    );

    // `--machine box` is now B over the mesh: the SSH route carries it.
    let status = a
        .pu(&["--machine", "box", "status", "--agent", &agent, "--json"])
        .await;
    assert!(status.ok, "{status:?}\nssh: {}", ssh.log());
    let status = status.json();
    assert_eq!(status["id"], agent.as_str(), "{status}");
    assert_eq!(status["machine"]["member_id"], b_id.as_str(), "{status}");
    let sessions = a.send(json!({"type": "mesh_status"})).await["sessions"].clone();
    assert!(
        sessions
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["member_id"] == b_id.as_str() && s["route"] == "ssh"),
        "A's session to B is on the SSH route: {sessions}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !b.audit().contains("via=ssh") {
        assert!(Instant::now() < deadline, "B's audit: {}", b.audit());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ssh.log().contains("mesh relay"), "{}", ssh.log());
    // No raw forward of B's owner socket was ever opened.
    assert!(!ssh.log().contains(" -L "), "{}", ssh.log());
    assert!(!ssh.log().contains("daemon proxy"), "{}", ssh.log());
}
