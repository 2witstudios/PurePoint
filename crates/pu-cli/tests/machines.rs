//! `pu --machine` and `pu machine` against a fake ssh (`PU_SSH`). The fake
//! treats a local directory as the remote home and "forwards" by symlinking
//! the CLI's local socket to the daemon socket in that home.
// Uses a /bin/sh fake ssh, symlinks and Unix sockets.
#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const FAKE_SSH: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE_SSH_LOG"
if [ -n "$FAKE_SSH_FAIL" ]; then
  echo "ssh: Could not resolve hostname fakehost" >&2
  exit 255
fi
if [ "$1" = "-G" ]; then
  printf 'host fakehost\nuser me\nhostname fakehost.example\nport 22\nserveraliveinterval 0\nconnecttimeout none\ntcpkeepalive yes\ncontrolmaster false\ncontrolpersist no\n'
  exit 0
fi
forward=""
prev=""
last=""
for arg in "$@"; do
  if [ "$prev" = "-L" ]; then forward="$arg"; fi
  prev="$arg"
  last="$arg"
done
if [ -n "$forward" ]; then
  if [ -n "$FAKE_SSH_NO_FORWARD" ]; then exec sleep 600; fi
  ln -s "${forward#*:}" "${forward%%:*}" || exit 255
  exec sleep 600
fi
case "$last" in
  *printf*) printf %s "$FAKE_REMOTE_HOME"; exit 0 ;;
  *"pu health"*) echo "remote daemon started"; exit 0 ;;
  true) exit 0 ;;
  "/bin/sh -s")
    HOME="$FAKE_REMOTE_HOME" SSH_CLIENT="192.0.2.7 50000 22" exec /bin/sh -s ;;
esac
echo "unexpected ssh invocation: $*" >&2
exit 255
"#;

/// Stands in for pu-engine on PATH: any local auto-start leaves a marker.
const FAKE_ENGINE: &str = "#!/bin/sh\ntouch \"$FAKE_ENGINE_MARKER\"\n";

struct Env {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    local_home: PathBuf,
    remote_socket: PathBuf,
    ssh: PathBuf,
    bin: PathBuf,
}

impl Env {
    fn new() -> Self {
        // Unix socket paths are limited to ~104 bytes; keep the root short.
        let tmp = tempfile::Builder::new()
            .prefix("pum")
            .tempdir_in("/tmp")
            .unwrap();
        let root = tmp.path().canonical().unwrap();
        let local_home = root.join("h");
        let remote_home = root.join("r");
        std::fs::create_dir_all(&local_home).unwrap();
        std::fs::create_dir_all(remote_home.join(".pu")).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let ssh = root.join("fake-ssh");
        for (path, body) in [(&ssh, FAKE_SSH), (&bin.join("pu-engine"), FAKE_ENGINE)] {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Env {
            remote_socket: remote_home.join(".pu").join("daemon.sock"),
            _tmp: tmp,
            root,
            local_home,
            ssh,
            bin,
        }
    }

    fn engine_marker(&self) -> PathBuf {
        self.root.join("local-engine-started")
    }

    async fn pu(&self, args: &[&str], extra_env: &[(&str, &str)]) -> std::process::Output {
        self.command(args, extra_env).output().await.unwrap()
    }

    fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu"));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .args(args)
            .current_dir(&self.root)
            .env("HOME", &self.local_home)
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("PU_SSH", &self.ssh)
            .env("FAKE_SSH_LOG", self.root.join("ssh.log"))
            .env("FAKE_REMOTE_HOME", self.root.join("r"))
            .env("FAKE_ENGINE_MARKER", self.engine_marker())
            .env_remove("PU_PROJECT_ROOT")
            .env_remove("PU_AGENT_ID")
            .env_remove("FAKE_SSH_FAIL")
            .env_remove("FAKE_SUDO")
            .env_remove("FAKE_SSH_NO_FORWARD");
        for (key, value) in extra_env {
            command.env(key, value);
        }
        command
    }

    async fn ok_json(&self, args: &[&str]) -> serde_json::Value {
        let output = self.pu(args, &[]).await;
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    async fn fails(&self, args: &[&str]) -> String {
        let output = self.pu(args, &[]).await;
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    fn machine_dir(&self, machine_id: &str) -> PathBuf {
        self.local_home
            .join(".pu")
            .join("machines")
            .join(machine_id)
    }

    /// Registers `studio` -> `fakehost` with trusted SSH (its raw forward,
    /// which these tests exercise) and returns its id.
    async fn add_studio(&self) -> String {
        let added = self
            .ok_json(&["machine", "add", "studio", "fakehost", "--json"])
            .await;
        let trusted = self
            .ok_json(&["machine", "trust", "studio", "--json"])
            .await;
        assert_eq!(trusted["trusted"], true);
        added["id"].as_str().unwrap().to_string()
    }

    fn ssh_log(&self) -> String {
        std::fs::read_to_string(self.root.join("ssh.log")).unwrap_or_default()
    }

    fn leftover_cli_sockets(&self, machine_id: &str) -> Vec<String> {
        std::fs::read_dir(self.machine_dir(machine_id))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("cli-"))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A real daemon on the "remote" socket; returns its task handle.
fn serve_remote_daemon(env: &Env) -> tokio::task::JoinHandle<()> {
    let registry = pu_core::paths::project_registry_path(&env.remote_socket);
    let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
    let server = pu_engine::ipc_server::IpcServer::bind(&env.remote_socket, engine).unwrap();
    tokio::spawn(async move {
        server.run().await.unwrap();
    })
}

/// A fake daemon on the "remote" socket: answers every request with `reply`,
/// or never answers when `reply` is `None`.
fn serve_fake_daemon(env: &Env, reply: Option<&'static str>) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::UnixListener::bind(&env.remote_socket).unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            match reply {
                Some(reply) => {
                    tokio::spawn(async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut line = String::new();
                        let _ = BufReader::new(reader).read_line(&mut line).await;
                        let _ = writer.write_all(format!("{reply}\n").as_bytes()).await;
                    });
                }
                None => held.push(stream),
            }
        }
    })
}

/// Initializes a project on the remote daemon and returns its path.
async fn remote_project(env: &Env) -> String {
    let project = env.root.join("remote-project");
    std::fs::create_dir_all(&project).unwrap();
    let project_s = project.to_str().unwrap().to_string();
    env.ok_json(&[
        "--socket",
        env.remote_socket.to_str().unwrap(),
        "--project",
        &project_s,
        "init",
        "--json",
    ])
    .await;
    project_s
}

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_machine_registry_should_add_list_and_remove_machines() {
    let env = Env::new();
    env.add_studio().await;
    let registry_file = env.local_home.join(".pu").join("machines.json");
    assert_eq!(
        std::fs::metadata(&registry_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let listed = env.ok_json(&["machine", "list", "--json"]).await;
    assert_eq!(listed[0]["name"], "studio");
    assert_eq!(listed[0]["ssh_host"], "fakehost");
    assert_eq!(listed[0]["trusted"], true);
    assert_eq!(listed[0]["member_id"], serde_json::Value::Null);
    assert!(
        env.fails(&["machine", "add", "STUDIO", "other"])
            .await
            .contains("already exists")
    );
    env.ok_json(&["machine", "remove", "studio", "--json"])
        .await;
    let listed = env.ok_json(&["machine", "list", "--json"]).await;
    assert_eq!(listed, serde_json::json!([]));
}

/// MESH-SSH (D-H5): a machine neither enrolled into the mesh nor trusted
/// gets no raw forward of its owner socket; the error says how to reach it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_untrusted_machine_outside_the_mesh_should_refuse_before_running_ssh() {
    let env = Env::new();
    env.ok_json(&["machine", "add", "studio", "fakehost", "--json"])
        .await;
    let error = env.fails(&["--machine", "studio", "health"]).await;
    assert!(
        error.contains("pu mesh join --ssh studio") && error.contains("pu machine trust studio"),
        "{error}"
    );
    assert_eq!(env.ssh_log(), "", "ssh ran for an untrusted machine");
    // Trust turned off again refuses the same way.
    env.ok_json(&["machine", "trust", "studio", "--json"]).await;
    env.ok_json(&["machine", "trust", "studio", "--off", "--json"])
        .await;
    assert!(
        env.fails(&["--machine", "studio", "health"])
            .await
            .contains("not in the mesh")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_running_remote_daemon_should_serve_commands_over_a_private_forward() {
    let env = Env::new();
    let _server = serve_remote_daemon(&env);
    let id = env.add_studio().await;
    let project_s = remote_project(&env).await;

    // Inventory travels over the forward; names match case-insensitively.
    let projects = env
        .ok_json(&["--machine", "Studio", "projects", "list", "--json"])
        .await;
    assert_eq!(projects["projects"][0]["project_root"], project_s.as_str());
    let agents = env
        .ok_json(&[
            "--machine",
            "studio",
            "agents",
            "list",
            "--global",
            "--json",
        ])
        .await;
    assert_eq!(agents["summary"]["projects"], 1);
    let status = env
        .ok_json(&[
            "--machine",
            "studio",
            "--project",
            &project_s,
            "status",
            "--json",
        ])
        .await;
    assert!(status.is_object(), "{status}");
    let agent = env
        .ok_json(&[
            "--machine",
            "studio",
            "--project",
            &project_s,
            "spawn",
            "--root",
            "--agent",
            "terminal",
            "--command",
            "/bin/cat",
            "--name",
            "Remote Agent",
            "--json",
        ])
        .await;
    let agent_id = agent["agent_id"].as_str().unwrap();
    let note = Path::new(&project_s).join(format!(".pu/agent-context/{agent_id}.md"));
    let note = std::fs::read_to_string(note).unwrap();
    assert!(note.contains(&format!("You are \"Remote Agent\" (\"{agent_id}\")")));
    assert!(note.contains(&format!("Project on this host: {project_s:?}")));
    assert!(!note.contains(&env.local_home.display().to_string()));
    let exact = env
        .ok_json(&[
            "--machine",
            "studio",
            "--project",
            &project_s,
            "status",
            "--agent",
            agent_id,
            "--json",
        ])
        .await;
    assert_eq!(exact["id"], agent_id);
    env.ok_json(&[
        "--machine",
        "studio",
        "--project",
        &project_s,
        "kill",
        "--agent",
        agent_id,
        "--json",
    ])
    .await;
    let log = env.ssh_log();
    assert!(
        log.contains(
            "-o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none fakehost printf %s \"$HOME\""
        ),
        "{log}"
    );
    assert!(
        log.contains("-N -T -o BatchMode=yes -o ExitOnForwardFailure=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o StreamLocalBindUnlink=yes -o ControlMaster=no -o ControlPath=none -L "),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            ":{}/r/.pu/daemon.sock fakehost",
            env.root.display()
        )),
        "{log}"
    );
    let state = env
        .ok_json(&["machine", "status", "studio", "--json"])
        .await;
    assert_eq!(state[0]["status"], "running");
    // Every private forward was closed and its socket removed.
    assert!(env.leftover_cli_sockets(&id).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_machine_target_should_refuse_local_only_and_unknown_targets() {
    let env = Env::new();
    let _server = serve_remote_daemon(&env);
    env.add_studio().await;
    // Machine views (status, pulse) answer for that machine's whole registry;
    // project-bound commands still refuse without an explicit remote project.
    let board = env
        .ok_json(&["--machine", "studio", "status", "--json"])
        .await;
    assert_eq!(board["type"], "machine_status");
    assert_eq!(board["projects"].as_array().unwrap().len(), 0);
    let pulse = env
        .ok_json(&["--machine", "studio", "pulse", "--json"])
        .await;
    assert_eq!(pulse["type"], "machine_pulse");
    let error = env.fails(&["--machine", "studio", "spawn", "--json"]).await;
    assert!(error.contains("--project"), "{error}");
    let error = env
        .fails(&["--machine", "studio", "--project", "/srv/app", "init"])
        .await;
    assert!(error.contains("cannot be used with --machine"), "{error}");
    let error = env.fails(&["--machine", "nowhere", "health"]).await;
    assert!(error.contains("no computer is called"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_live_app_forward_should_reuse_it_without_ssh() {
    let env = Env::new();
    let _server = serve_remote_daemon(&env);
    let id = env.add_studio().await;
    let project_s = remote_project(&env).await;
    let dir = env.machine_dir(&id);
    std::fs::create_dir_all(&dir).unwrap();
    // The app's forward: its local socket reaches the remote daemon.
    std::os::unix::fs::symlink(&env.remote_socket, dir.join("daemon.sock")).unwrap();

    let projects = env
        .ok_json(&["--machine", "studio", "projects", "list", "--json"])
        .await;
    assert_eq!(projects["projects"][0]["project_root"], project_s.as_str());
    assert_eq!(env.ssh_log(), "", "ssh ran despite a live app forward");
    assert!(env.leftover_cli_sockets(&id).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_stopped_remote_daemon_should_fail_without_starting_a_local_one() {
    let env = Env::new();
    let server = serve_remote_daemon(&env);
    let id = env.add_studio().await;
    let project_s = remote_project(&env).await;
    assert!(matches!(
        wire(&env.remote_socket, Request::Shutdown).await,
        Response::ShuttingDown
    ));
    server.await.unwrap();

    let error = env
        .fails(&["--machine", "studio", "agents", "list", "--json"])
        .await;
    assert!(
        error.contains("daemon not running on studio") && error.contains("pu machine start studio"),
        "{error}"
    );
    let error = env
        .fails(&[
            "--machine",
            "studio",
            "--project",
            &project_s,
            "prompt",
            "list",
        ])
        .await;
    assert!(error.contains("pu machine start studio"), "{error}");
    assert!(!env.local_home.join(".pu").join("daemon.sock").exists());
    assert!(!env.engine_marker().exists(), "a local daemon was started");
    assert!(env.leftover_cli_sockets(&id).is_empty());
    let state = env.ok_json(&["machine", "status", "--json"]).await;
    assert_eq!(state[0]["status"], "stopped");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_machine_start_should_run_the_start_command_over_ssh() {
    let env = Env::new();
    env.add_studio().await;
    let output = env.pu(&["machine", "start", "studio"], &[]).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = env.ssh_log();
    assert!(
        log.contains(
            r#"-o ControlMaster=no -o ControlPath=none fakehost /bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu health'"#
        ),
        "{log}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_unreachable_host_should_report_unreachable() {
    let env = Env::new();
    env.add_studio().await;
    let output = env
        .pu(
            &["machine", "status", "studio", "--json"],
            &[("FAKE_SSH_FAIL", "1")],
        )
        .await;
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(state[0]["status"], "unreachable");
    assert!(
        state[0]["detail"]
            .as_str()
            .unwrap()
            .contains("Could not resolve hostname"),
        "{state}"
    );
    let output = env
        .pu(
            &["--machine", "studio", "health"],
            &[("FAKE_SSH_FAIL", "1")],
        )
        .await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unreachable"));
    assert!(!env.engine_marker().exists(), "a local daemon was started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_busy_remote_daemon_should_report_busy() {
    let env = Env::new();
    let _daemon = serve_fake_daemon(
        &env,
        Some(r#"{"type":"error","code":"BUSY","message":"daemon connection limit reached"}"#),
    );
    let id = env.add_studio().await;
    let error = env
        .fails(&["--machine", "studio", "agents", "list", "--json"])
        .await;
    assert!(
        error.contains("daemon on studio") && error.contains("connection limit"),
        "{error}"
    );
    let state = env
        .ok_json(&["machine", "status", "studio", "--json"])
        .await;
    assert_eq!(state[0]["status"], "busy");
    assert!(!env.engine_marker().exists(), "a local daemon was started");
    assert!(env.leftover_cli_sockets(&id).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_forward_never_ready_should_time_out_and_clean_up() {
    let env = Env::new();
    let id = env.add_studio().await;
    let output = env
        .pu(
            &["--machine", "studio", "health"],
            &[("FAKE_SSH_NO_FORWARD", "1")],
        )
        .await;
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("forward was not ready within"), "{error}");
    assert!(env.leftover_cli_sockets(&id).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_socket_path_too_long_should_fail_before_running_ssh() {
    let env = Env::new();
    let home = env.root.join("h".repeat(60));
    std::fs::create_dir_all(&home).unwrap();
    let home_s = home.to_str().unwrap();
    let output = env
        .pu(
            &["machine", "add", "studio", "fakehost", "--json"],
            &[("HOME", home_s)],
        )
        .await;
    assert!(output.status.success());
    let trusted = env
        .pu(&["machine", "trust", "studio"], &[("HOME", home_s)])
        .await;
    assert!(trusted.status.success());
    let output = env
        .pu(&["--machine", "studio", "health"], &[("HOME", home_s)])
        .await;
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("too long for a Unix socket"), "{error}");
    assert_eq!(env.ssh_log(), "", "ssh ran despite an unusable socket path");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_sigterm_should_close_the_private_forward() {
    let env = Env::new();
    // A daemon that accepts but never answers keeps the CLI waiting.
    let _daemon = serve_fake_daemon(&env, None);
    let id = env.add_studio().await;
    let mut child = env
        .command(&["--machine", "studio", "agents", "list", "--json"], &[])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid_file = env
        .machine_dir(&id)
        .join(format!("cli-{}.sock.pid", child.id().unwrap()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let ssh_pid: libc::pid_t = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            break pid;
        }
        assert!(std::time::Instant::now() < deadline, "forward never opened");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    // Let the CLI install its signal handler after the forward is up.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // SAFETY: plain signal delivery to the child this test spawned.
    unsafe {
        libc::kill(child.id().unwrap() as libc::pid_t, libc::SIGTERM);
    }
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
        .await
        .expect("pu did not exit on SIGTERM")
        .unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "{status}");
    assert!(env.leftover_cli_sockets(&id).is_empty());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    // SAFETY: signal 0 only checks for existence.
    while unsafe { libc::kill(ssh_pid, 0) } == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "forward ssh {ssh_pid} survived SIGTERM"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Stand-ins for the machine's tools, in the remote `~/.pu/bin` (first on the
/// doctor script's `PATH`). `sudo -n` works only with `FAKE_SUDO`; `sshd -T`
/// and `ufw status` answer only under it. `pu` is this build's.
const REMOTE_TOOLS: &[(&str, &str)] = &[
    ("uname", "#!/bin/sh\necho Linux\n"),
    (
        "sudo",
        "#!/bin/sh\n[ \"$1\" = -n ] && shift\nif [ -z \"$FAKE_SUDO\" ]; then echo 'sudo: a password is required' >&2; exit 1; fi\nFAKE_ROOT=1 exec \"$@\"\n",
    ),
    (
        "sshd",
        "#!/bin/sh\nif [ -z \"$FAKE_ROOT\" ]; then echo 'sshd: no hostkeys available -- exiting.' >&2; exit 1; fi\nprintf 'port 22\\nmaxstartups 10:30:100\\nmaxsessions 10\\nclientaliveinterval 0\\nclientalivecountmax 3\\ntcpkeepalive yes\\npermitrootlogin no\\n'\n",
    ),
    (
        "systemctl",
        "#!/bin/sh\ncase \"$1 $2\" in\n  'is-active --quiet') [ \"$3\" = fail2ban ]; exit $? ;;\n  is-enabled*) echo static; exit 0 ;;\nesac\nexit 1\n",
    ),
    ("pgrep", "#!/bin/sh\nexit 1\n"),
    (
        "ufw",
        "#!/bin/sh\nif [ -z \"$FAKE_ROOT\" ]; then echo 'ERROR: You need to be root to run this script' >&2; exit 1; fi\nprintf 'Status: active\\n\\nTo                         Action      From\\n--                         ------      ----\\n22/tcp                     LIMIT       Anywhere\\n80/tcp                     ALLOW       Anywhere\\n22/tcp (v6)                LIMIT       Anywhere (v6)\\n'\n",
    ),
];

fn install_remote_tools(env: &Env) {
    let bin = env.root.join("r").join(".pu").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, body) in REMOTE_TOOLS {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_pu"), bin.join("pu")).unwrap();
}

fn finding<'a>(report: &'a serde_json::Value, check: &str) -> &'a serde_json::Value {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["check"] == check)
        .unwrap_or_else(|| panic!("no {check} finding in {report:#}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_machine_without_sudo_doctor_should_report_fixes_and_skip_root_checks() {
    // given
    let env = Env::new();
    let _server = serve_remote_daemon(&env);
    env.add_studio().await;
    install_remote_tools(&env);

    // when
    let report = env
        .ok_json(&["doctor", "--machine", "studio", "--json"])
        .await;

    // then
    assert_eq!(report["reachable"], true, "{report:#}");
    assert_eq!(finding(&report, "ssh client")["status"], "ok");
    assert_eq!(finding(&report, "login")["status"], "ok");
    assert_eq!(finding(&report, "remote OS")["detail"], "Linux");
    for check in ["sshd settings", "ufw"] {
        let skipped = finding(&report, check);
        assert_eq!(skipped["status"], "skipped", "{skipped}");
        assert!(
            skipped["detail"]
                .as_str()
                .unwrap()
                .starts_with("skipped (needs sudo)"),
            "{skipped}"
        );
    }
    let fail2ban = finding(&report, "fail2ban");
    assert_eq!(fail2ban["status"], "warn");
    assert!(
        fail2ban["fix"]
            .as_str()
            .unwrap()
            .contains("ignoreip = 127.0.0.1/8 ::1 192.0.2.7"),
        "{fail2ban}"
    );
    assert_eq!(finding(&report, "sshguard")["status"], "ok");
    assert_eq!(finding(&report, "sleep")["status"], "warn");
    assert_eq!(finding(&report, "pu")["status"], "ok");
    assert_ne!(finding(&report, "pu --mux")["status"], "skipped");
    assert_eq!(finding(&report, "daemon")["status"], "ok", "{report:#}");

    let log = env.ssh_log();
    assert!(log.contains("-G fakehost\n"), "{log}");
    assert!(
        log.contains("-T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none fakehost true\n"),
        "{log}"
    );
    assert!(
        log.contains("-T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none fakehost /bin/sh -s\n"),
        "{log}"
    );
    assert!(!env.engine_marker().exists(), "a local daemon was started");

    // The text form says the same.
    let output = env.pu(&["doctor", "--machine", "studio"], &[]).await;
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    eprintln!("{text}");
    assert!(
        text.starts_with("Checking studio (fakehost). Nothing is changed on either machine."),
        "{text}"
    );
    assert!(
        text.contains("fix: Add this computer's address (192.0.2.7)"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_machine_with_sudo_doctor_should_check_sshd_and_ufw() {
    // given: no daemon on the machine
    let env = Env::new();
    env.add_studio().await;
    install_remote_tools(&env);

    // when
    let output = env
        .pu(
            &["doctor", "--machine", "studio", "--json"],
            &[("FAKE_SUDO", "1")],
        )
        .await;

    // then
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let max_startups = finding(&report, "sshd MaxStartups");
    assert_eq!(max_startups["status"], "warn");
    assert!(
        max_startups["fix"]
            .as_str()
            .unwrap()
            .starts_with("Set `MaxStartups 30:30:100`"),
        "{max_startups}"
    );
    assert_eq!(finding(&report, "sshd ClientAlive")["status"], "warn");
    assert_eq!(finding(&report, "sshd MaxSessions")["status"], "ok");
    assert_eq!(finding(&report, "sshd TCPKeepAlive")["status"], "ok");
    assert_eq!(
        finding(&report, "ufw")["fix"],
        "Allow ssh instead of limiting it: `sudo ufw allow 22/tcp` then `sudo ufw delete limit 22/tcp`."
    );
    assert_eq!(
        finding(&report, "daemon")["fix"],
        "Start it with `pu machine start studio`."
    );
    assert!(!env.engine_marker().exists(), "a local daemon was started");
    assert!(
        !env.remote_socket.exists(),
        "doctor started the remote daemon"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_unreachable_machine_doctor_should_exit_nonzero_with_the_cause() {
    // given
    let env = Env::new();
    env.add_studio().await;

    // when
    let output = env
        .pu(
            &["doctor", "--machine", "studio", "--json"],
            &[("FAKE_SSH_FAIL", "1")],
        )
        .await;

    // then
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["reachable"], false);
    let login = finding(&report, "login");
    assert_eq!(login["status"], "fail");
    assert!(
        login["detail"]
            .as_str()
            .unwrap()
            .contains("Could not resolve hostname fakehost — The machine could not be reached over the network"),
        "{login}"
    );
    assert_eq!(finding(&report, "machine checks")["status"], "skipped");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("machine studio (fakehost) could not be reached: The machine could not be reached over the network"),
        "{stderr}"
    );
    // Only `-G` and the login ran: no script after a failed login.
    assert!(!env.ssh_log().contains("/bin/sh -s"), "{}", env.ssh_log());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_wait_that_exits_nonzero_should_still_close_its_private_forward() {
    // given: a remote chat agent whose program fails on its first message
    let env = Env::new();
    let _server = serve_remote_daemon(&env);
    let id = env.add_studio().await;
    let project_s = remote_project(&env).await;
    let script = env.root.join("agent.sh");
    std::fs::write(
        &script,
        r#"while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*) echo 'not logged in' >&2; exit 3 ;;
  esac
done
"#,
    )
    .unwrap();
    std::fs::write(
        Path::new(&project_s).join(".pu/config.yaml"),
        format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
            script.display()
        ),
    )
    .unwrap();
    let remote = ["--machine", "studio", "--project", project_s.as_str()];
    let spawned = env
        .ok_json(
            &[
                &remote[..],
                &["spawn", "hello", "--agent", "fake", "--root", "--json"],
            ]
            .concat(),
        )
        .await;
    let agent_id = spawned["agent_id"].as_str().unwrap().to_string();

    // when: wait reports the failed turn with its own exit code
    let output = env
        .pu(
            &[&remote[..], &["wait", &agent_id, "--timeout", "30"]].concat(),
            &[],
        )
        .await;

    // then
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        env.leftover_cli_sockets(&id).is_empty(),
        "{:?}",
        env.leftover_cli_sockets(&id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_doctor_without_machine_should_check_agents_locally_and_not_use_ssh() {
    // given: a daemon on a socket of our choosing, so none is started
    let env = Env::new();
    let listener = tokio::net::UnixListener::bind(&env.remote_socket).unwrap();
    let _daemon = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut line = String::new();
                let _ = BufReader::new(reader).read_line(&mut line).await;
                let reply = match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Health) => serde_json::json!({
                        "type": "health_report", "pid": 1, "uptime_seconds": 1,
                        "protocol_version": pu_core::protocol::PROTOCOL_VERSION, "projects": [], "agent_count": 0,
                    }),
                    Ok(Request::AgentHealth { .. }) => serde_json::json!({
                        "type": "agent_health_report",
                        "agents": [
                            {"agent": "codex", "installed": true, "chat": "supported"},
                            {"agent": "opencode", "installed": true, "chat": "unknown",
                             "chat_fallback_reason": "OpenCode acp --help timed out after 5s"},
                        ],
                    }),
                    _ => {
                        serde_json::json!({"type": "error", "code": "UNEXPECTED", "message": line})
                    }
                };
                let _ = writer.write_all(format!("{reply}\n").as_bytes()).await;
            });
        }
    });
    let socket = env.remote_socket.display().to_string();

    // when
    let output = env
        .pu(&["--socket", &socket, "doctor", "--json"], &[])
        .await;

    // then: the agent check answered, and no machine was reached over ssh
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["type"], "agent_health_report", "{report}");
    assert!(report["agents"][0].get("chat_fallback_reason").is_none());
    assert_eq!(
        report["agents"][1]["chat_fallback_reason"],
        "OpenCode acp --help timed out after 5s"
    );

    let human = env.pu(&["--socket", &socket, "doctor"], &[]).await;
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(
        human
            .lines()
            .any(|line| line.starts_with("codex") && line.contains("chat: yes")),
        "{human}"
    );
    assert!(
        human.lines().any(|line| line.starts_with("opencode")
            && line.contains("terminal (OpenCode acp --help timed out after 5s)")),
        "{human}"
    );
    assert!(env.ssh_log().is_empty(), "{}", env.ssh_log());
    assert!(!env.engine_marker().exists(), "a local daemon was started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_unreachable_host_errors_should_name_the_cause() {
    // given
    let env = Env::new();
    env.add_studio().await;

    // when
    let output = env
        .pu(
            &["--machine", "studio", "health"],
            &[("FAKE_SSH_FAIL", "1")],
        )
        .await;

    // then
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ssh: Could not resolve hostname fakehost — The machine could not be reached over the network"),
        "{stderr}"
    );
}
