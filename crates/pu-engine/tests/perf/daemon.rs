//! The real `pu-engine` binary under a temp HOME and socket, with the fake
//! agent configured as `claude`, plus the client calls the scenarios need.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::{Request, Response};
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::report::{PerfEvent, parse_perf_line};

/// How long the fake takes to draw its input box after launch, standing in
/// for Claude loading. Spawns without a prompt return before it matters.
pub const FAKE_READY_DELAY_MS: u64 = 500;

const FAKE_TUI: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_tui.py");

pub type Result<T> = std::result::Result<T, String>;

/// A running daemon. Dropping it kills the process.
pub struct Daemon {
    pub socket: PathBuf,
    child: tokio::process::Child,
    events: Arc<Mutex<Vec<PerfEvent>>>,
}

impl Daemon {
    /// Starts the daemon and returns once it answers health.
    pub async fn start(home: &Path, events: Arc<Mutex<Vec<PerfEvent>>>) -> Result<Self> {
        let socket = home.join(".pu").join("daemon.sock");
        let mut child = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu-engine"),
            home,
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(&socket)
        .env("PU_PERF_LOG", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("starting pu-engine: {e}"))?;
        let stderr = child.stderr.take().expect("stderr is piped");
        let sink = events.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match parse_perf_line(&line) {
                    Some(event) => sink.lock().unwrap().push(event),
                    None if std::env::var_os("PU_PERF_DAEMON_LOG").is_some() => {
                        eprintln!("[daemon] {line}")
                    }
                    None => {}
                }
            }
        });
        let daemon = Self {
            socket,
            child,
            events,
        };
        daemon.wait_healthy().await?;
        Ok(daemon)
    }

    async fn wait_healthy(&self) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(Response::HealthReport { .. }) = self.try_request(&Request::Health).await
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .map_err(|_| "daemon never answered health".to_string())
    }

    async fn try_request(&self, request: &Request) -> std::io::Result<Response> {
        let stream = pu_transport::connect(&Endpoint::for_socket(&self.socket)?).await?;
        let (reader, mut writer) = stream.into_split();
        let line = serde_json::to_string(request)? + "\n";
        writer.write_all(line.as_bytes()).await?;
        let mut reply = String::new();
        BufReader::new(reader).read_line(&mut reply).await?;
        Ok(serde_json::from_str(&reply)?)
    }

    /// One request on its own connection, as the CLI sends it.
    pub async fn request(&self, request: &Request) -> Result<Response> {
        match tokio::time::timeout(Duration::from_secs(120), self.try_request(request)).await {
            Ok(Ok(Response::Error {
                code,
                message,
                detail: _,
            })) => Err(format!("{code}: {message}")),
            Ok(Ok(response)) => Ok(response),
            Ok(Err(e)) => Err(format!("request failed: {e}")),
            Err(_) => Err("request timed out".into()),
        }
    }

    /// Inits `project` with the fake as `claude`, taking `knobs`
    /// (`NAME=VALUE`, see `fake_tui.py`).
    pub async fn init_with(&self, project: &Path, knobs: &[&str]) -> Result<()> {
        self.request(&Request::Init {
            project_root: root(project),
        })
        .await?;
        let perf_dir = perf_dir(project);
        std::fs::create_dir_all(&perf_dir).map_err(|e| e.to_string())?;
        let python = which::which("python3").map_err(|e| format!("python3: {e}"))?;
        let knobs: String = knobs.iter().map(|k| format!(" --knob {k}")).collect();
        // Paths are split on whitespace by the engine; temp paths have none.
        std::fs::write(
            project.join(".pu/config.yaml"),
            format!(
                "agents:\n  claude:\n    name: claude\n    command: {} {FAKE_TUI} --perf-dir {} --ready-delay-ms {FAKE_READY_DELAY_MS}{knobs}\n    mode: terminal\n",
                python.display(),
                perf_dir.display(),
            ),
        )
        .map_err(|e| e.to_string())
    }

    /// Spawns the fake as `claude`: in a new worktree when `name` is given,
    /// else in the project root. Returns `(agent_id, worktree_id)`.
    pub async fn spawn(
        &self,
        project: &Path,
        name: Option<&str>,
        prompt: &str,
    ) -> Result<(String, Option<String>)> {
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn",
            "project_root": root(project),
            "agent": "claude",
            "prompt": prompt,
            "name": name,
            "root": name.is_none(),
        }))
        .map_err(|e| e.to_string())?;
        match self.request(&request).await? {
            Response::SpawnResult {
                agent_id,
                worktree_id,
                ..
            } => Ok((agent_id, worktree_id)),
            other => Err(format!("spawn: unexpected {other:?}")),
        }
    }

    pub async fn delete_worktree(&self, project: &Path, worktree_id: &str) -> Result<()> {
        match self
            .request(&Request::DeleteWorktree {
                project_root: root(project),
                worktree_id: worktree_id.to_owned(),
                agreed: None,
            })
            .await?
        {
            Response::DeleteWorktreeResult { error: None, .. } => Ok(()),
            other => Err(format!("delete worktree: unexpected {other:?}")),
        }
    }

    /// Opens a status subscription and reads its first snapshot.
    pub async fn subscribe_status(&self, project: &Path) -> Result<StatusStream> {
        let stream =
            pu_transport::connect(&Endpoint::for_socket(&self.socket).map_err(|e| e.to_string())?)
                .await
                .map_err(|e| e.to_string())?;
        let (reader, mut writer) = stream.into_split();
        let line = serde_json::to_string(&Request::SubscribeStatus {
            project_root: root(project),
        })
        .unwrap()
            + "\n";
        writer
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut stream = StatusStream {
            reader: BufReader::new(Box::new(reader)),
            _writer: Box::new(writer),
        };
        loop {
            match stream.next().await? {
                Response::StatusSubscribed => {}
                Response::StatusEvent { .. } => return Ok(stream),
                other => return Err(format!("subscribe: unexpected {other:?}")),
            }
        }
    }

    /// Perf events the daemon has logged so far.
    pub fn events(&self) -> Vec<PerfEvent> {
        self.events.lock().unwrap().clone()
    }

    /// Asks the daemon to stop and waits for it to exit.
    pub async fn shutdown(mut self) -> Result<()> {
        self.request(&Request::Shutdown).await.ok();
        tokio::time::timeout(Duration::from_secs(20), self.child.wait())
            .await
            .map_err(|_| "daemon did not exit after shutdown".to_string())?
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub struct StatusStream {
    reader: BufReader<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    _writer: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
}

impl StatusStream {
    pub async fn next(&mut self) -> Result<Response> {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(30), self.reader.read_line(&mut line))
            .await
            .map_err(|_| "no status event within 30s".to_string())?
            .map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("status stream closed".into());
        }
        serde_json::from_str(&line).map_err(|e| format!("bad status event: {e}"))
    }
}

pub fn root(project: &Path) -> String {
    project.display().to_string()
}

/// Where the fake writes its per-agent `.ready` and `.submits` files.
pub fn perf_dir(project: &Path) -> PathBuf {
    project.with_extension("perf")
}

/// A git repo with one commit, as cheap as possible.
pub fn make_repo(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    std::fs::write(path.join("README.md"), "perf\n").map_err(|e| e.to_string())?;
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "README.md"],
        &[
            "-c",
            "user.name=perf",
            "-c",
            "user.email=perf@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    ] {
        let status = test_isolation::git()
            .args(args)
            .current_dir(path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .status()
            .map_err(|e| format!("git {args:?}: {e}"))?;
        if !status.success() {
            return Err(format!("git {args:?} failed in {}", path.display()));
        }
    }
    Ok(())
}

/// Waits until the fake for `agent_id` has drawn its input box.
pub async fn wait_ready(project: &Path, agent_id: &str) -> Result<()> {
    let ready = perf_dir(project).join(format!("{agent_id}.ready"));
    wait_for(Duration::from_secs(20), || ready.exists())
        .await
        .map_err(|_| format!("{agent_id} never drew its input box"))
}

/// The prompts the fake for `agent_id` has received, in order.
pub fn submits(project: &Path, agent_id: &str) -> Vec<String> {
    std::fs::read_to_string(perf_dir(project).join(format!("{agent_id}.submits")))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Polls `done` every 2ms until it holds or `limit` passes.
pub async fn wait_for(
    limit: Duration,
    mut done: impl FnMut() -> bool,
) -> std::result::Result<(), ()> {
    let deadline = tokio::time::Instant::now() + limit;
    while !done() {
        if tokio::time::Instant::now() >= deadline {
            return Err(());
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Ok(())
}

/// Whether a process still exists (a zombie counts until it is reaped).
pub fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
