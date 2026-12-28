//! A daemon in this process, and `pu mcp` as a harness runs it: the real
//! program, spoken to over its pipes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_engine::test_isolation;
use pu_engine::{agent_tools::AgentTools, engine::Engine, ipc_server::IpcServer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;

use crate::schema;

/// The longest any call here may take, a slow computer allowed for.
pub const BUDGET: Duration = Duration::from_secs(60);

pub const NEWEST: &str = "2026-07-28";
pub const VERSIONS: [&str; 3] = ["2025-06-18", "2025-11-25", NEWEST];

/// A repository with a daemon that knows it.
pub struct Project {
    dir: tempfile::TempDir,
    pub root: PathBuf,
    pub socket: PathBuf,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Project {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Project {
    pub async fn new() -> Self {
        Self::start(false).await
    }

    /// Its daemon gives agents their tools, as the real one does.
    pub async fn with_agent_tools() -> Self {
        Self::start(true).await
    }

    async fn start(agent_tools: bool) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("pu-mcp-")
            .tempdir()
            .unwrap();
        let base = dir.path().canonical().unwrap();
        let root = repository(&base.join("project"));
        let socket = base.join("test.sock");
        let registry = pu_core::paths::project_registry_path(&socket);
        let mut engine = Engine::with_project_registry(registry).unwrap();
        if agent_tools {
            let tools = AgentTools::new(&socket, env!("CARGO_BIN_EXE_pu").into());
            engine = engine.with_agent_tools(tools);
        }
        engine = engine.with_own_tools_and_keys_in_memory(&socket);
        // Receipts, so that a repeated start is one start.
        engine.init_engine_state(&base.join("home")).await.unwrap();
        // A key in a file: a test must not reach for this computer's own.
        let key = pu_core::identity::BackendChoice::File;
        engine.init_machine_identity(&base.join("home"), Some(key));
        engine.init_mesh(&base.join("home"));
        engine.init_agents_audit(&base.join("home"));
        let server = IpcServer::bind(&socket, engine).unwrap();
        let server = tokio::spawn(async move { server.run().await.unwrap() });
        let project = Self {
            dir,
            root,
            socket,
            server,
        };
        project.register(&project.root).await;
        project
    }

    /// Another repository the same daemon knows.
    pub async fn another(&self, name: &str) -> PathBuf {
        let root = repository(&self.dir.path().canonical().unwrap().join(name));
        self.register(&root).await;
        root
    }

    async fn register(&self, root: &Path) {
        let done = pu()
            .arg("--socket")
            .arg(&self.socket)
            .arg("--project")
            .arg(root)
            .args(["init", "--json"])
            .output()
            .await
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
    }

    pub async fn mcp(&self, version: &'static str) -> Mcp {
        Mcp::open(self.command(), version).await
    }

    /// `pu mcp`, as a harness starts it in this project's folder.
    pub fn command(&self) -> Command {
        let mut command = pu();
        command
            .arg("--socket")
            .arg(&self.socket)
            .arg("mcp")
            .current_dir(&self.root);
        command
    }
}

pub fn pu() -> Command {
    let mut command = Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ));
    command
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .kill_on_drop(true);
    command
}

pub fn repository(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join(".gitignore"), ".pu/\n").unwrap();
    git(root, &["add", "."]);
    commit(root);
    root.canonical().unwrap()
}

pub fn commit(root: &Path) -> String {
    let name = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
    ];
    let args = ["commit", "-q", "--allow-empty", "-m", "a commit"];
    git(root, &[name.as_slice(), args.as_slice()].concat());
    git(root, &["rev-parse", "HEAD"])
}

pub fn git(root: &Path, args: &[&str]) -> String {
    let done = test_isolation::git()
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// What the server sent, read as it comes.
#[derive(Default)]
struct Received {
    waiting: HashMap<String, oneshot::Sender<Value>>,
    notes: Vec<Value>,
}

/// A client of one `pu mcp`.
pub struct Mcp {
    child: Child,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    received: Arc<Mutex<Received>>,
    next: std::sync::atomic::AtomicU64,
    version: &'static str,
    /// What the client says it can do.
    abilities: Value,
    reader: tokio::task::JoinHandle<()>,
}

impl Mcp {
    /// Start `command` and open the connection as `version` has it.
    pub async fn open(command: Command, version: &'static str) -> Self {
        Self::able(command, version, json!({})).await
    }

    /// The same, for a client that can do `abilities`.
    pub async fn able(command: Command, version: &'static str, abilities: Value) -> Self {
        let mut mcp = Self::connect(command, version);
        mcp.abilities = abilities;
        if version != NEWEST {
            let opened = mcp
                .ask(
                    "initialize",
                    json!({
                        "protocolVersion": version, "capabilities": mcp.abilities,
                        "clientInfo": {"name": "test", "version": "1"},
                    }),
                )
                .await;
            assert_eq!(opened["result"]["protocolVersion"], version, "{opened}");
            mcp.notify("notifications/initialized", json!({})).await;
        }
        mcp
    }

    /// Start `command` and say nothing yet.
    pub fn connect(mut command: Command, version: &'static str) -> Self {
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let received = Arc::new(Mutex::new(Received::default()));
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let into = received.clone();
        let reader = tokio::spawn(async move {
            while let Some(line) = lines.next_line().await.unwrap() {
                // P6: nothing but MCP messages is ever on stdout.
                let message: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|_| panic!("not a message on stdout: {line}"));
                assert_eq!(message["jsonrpc"], "2.0", "{line}");
                let mut into = into.lock().unwrap();
                match message.get("id") {
                    // It asks something itself.
                    Some(_) if message.get("method").is_some() => into.notes.push(message),
                    Some(id) => {
                        let waiting = into.waiting.remove(&id.to_string());
                        let _ = waiting.expect("an answer nobody asked for").send(message);
                    }
                    None => into.notes.push(message),
                }
            }
            // Dropping the senders tells those who wait that it has ended.
            into.lock().unwrap().waiting.clear();
        });
        Self {
            stdin: tokio::sync::Mutex::new(child.stdin.take()),
            child,
            received,
            next: 1.into(),
            version,
            abilities: json!({}),
            reader,
        }
    }

    pub async fn write(&self, message: &Value) {
        let line = format!("{message}\n");
        let mut stdin = self.stdin.lock().await;
        let stdin = stdin.as_mut().expect("still open");
        stdin.write_all(line.as_bytes()).await.unwrap();
    }

    /// Send a whole request and return its answer, checked against the
    /// official schema of this connection's version.
    pub async fn exchange(&self, request: Value) -> Value {
        let answer = self.begin(&request).await;
        let answer = tokio::time::timeout(BUDGET, answer)
            .await
            .unwrap_or_else(|_| panic!("no answer to {request}"))
            .unwrap_or_else(|_| panic!("it ended before it answered {request}"));
        schema::check(self.version, request["method"].as_str().unwrap(), &answer);
        answer
    }

    /// Send a request; its answer comes later.
    pub async fn begin(&self, request: &Value) -> oneshot::Receiver<Value> {
        let (send, answer) = oneshot::channel();
        let id = request["id"].to_string();
        self.received.lock().unwrap().waiting.insert(id, send);
        self.write(request).await;
        answer
    }

    pub fn request(&self, method: &str, mut params: Value) -> Value {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.version == NEWEST {
            let meta = params["_meta"].take();
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": NEWEST,
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": self.abilities,
            });
            for (key, value) in meta.as_object().into_iter().flatten() {
                params["_meta"][key] = value.clone();
            }
        }
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    pub async fn ask(&self, method: &str, params: Value) -> Value {
        self.exchange(self.request(method, params)).await
    }

    pub async fn notify(&self, method: &str, params: Value) {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await;
    }

    /// Call a tool and return its whole result.
    pub async fn result(&self, tool: &str, arguments: Value) -> Value {
        let params = json!({"name": tool, "arguments": arguments});
        let answer = self.ask("tools/call", params).await;
        assert!(answer.get("result").is_some(), "{answer}");
        answer["result"].clone()
    }

    /// Call a tool that should work, and return what it says.
    pub async fn call(&self, tool: &str, arguments: Value) -> Value {
        let result = self.result(tool, arguments).await;
        assert_ne!(result["isError"], true, "{tool}: {result:#}");
        result["structuredContent"].clone()
    }

    /// Call a tool that should fail in a way the model can correct.
    pub async fn refused(&self, tool: &str, arguments: Value) -> Value {
        let result = self.result(tool, arguments).await;
        assert_eq!(result["isError"], true, "{tool}: {result:#}");
        let error = result["structuredContent"]["error"].clone();
        assert!(error["message"].is_string(), "{result:#}");
        error
    }

    /// Wait for the server to say `method`, `times` in all, and give the last.
    pub async fn told(&self, method: &str, times: usize) -> Value {
        let began = std::time::Instant::now();
        loop {
            let mut notes = self.notes();
            notes.retain(|note| note["method"] == method);
            if notes.len() >= times {
                return notes.swap_remove(times - 1);
            }
            assert!(
                began.elapsed() < BUDGET,
                "{method} came {} times",
                notes.len()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The notifications so far, and what it asked.
    pub fn notes(&self) -> Vec<Value> {
        self.received.lock().unwrap().notes.clone()
    }

    /// Close its stdin and wait for it to end.
    pub async fn close(mut self) -> (std::process::ExitStatus, Duration) {
        let started = std::time::Instant::now();
        drop(self.stdin.lock().await.take());
        let status = tokio::time::timeout(BUDGET, self.child.wait()).await;
        let took = started.elapsed();
        // Anything but messages on stdout, to the very end, fails the test.
        self.reader.await.unwrap();
        (status.expect("it never ended").unwrap(), took)
    }
}
