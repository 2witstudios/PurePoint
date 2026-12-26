//! What `pu mcp` does when an answer or the daemon itself is lost (MCP-3,
//! MCP-4). Unix only: a socket of the test's own stands in the way, and the
//! daemon is killed.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::client::{Mcp, NEWEST, Project, commit, pu, repository};
use crate::tools::{configure, id, listed, project, wait};

/// What a [`proxy`] does with a request.
enum Pass {
    /// Send it on.
    On,
    /// Send it on, and lose the answer.
    LoseAnswer,
    /// Answer it here.
    Answer(Value),
}

/// A socket between `pu mcp` and the daemon.
fn proxy(project: &Project, decide: impl Fn(&Value) -> Pass + Send + Sync + 'static) -> PathBuf {
    let socket = project.socket.with_file_name("proxy.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (upstream, decide) = (project.socket.clone(), Arc::new(decide));
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let (upstream, decide) = (upstream.clone(), decide.clone());
            tokio::spawn(async move {
                let mut client = BufReader::new(client);
                // Who asks comes first, then what for.
                let (mut said, mut line) = (String::new(), String::new());
                let request: Value = loop {
                    line.clear();
                    client.read_line(&mut line).await.unwrap();
                    said.push_str(&line);
                    match serde_json::from_str::<Value>(&line) {
                        Ok(request) if request["type"] == "identify" => {}
                        Ok(request) => break request,
                        Err(_) => return,
                    }
                };
                let pass = decide(&request);
                if let Pass::Answer(answer) = pass {
                    client
                        .write_all(format!("{answer}\n").as_bytes())
                        .await
                        .unwrap();
                    return;
                }
                let mut daemon = UnixStream::connect(upstream).await.unwrap();
                daemon.write_all(said.as_bytes()).await.unwrap();
                if matches!(pass, Pass::LoseAnswer) {
                    BufReader::new(daemon).read_line(&mut line).await.unwrap();
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut daemon).await;
            });
        }
    });
    socket
}

fn is_launch(request: &Value) -> bool {
    request["type"] == "spawn"
}

async fn through(project: &Project, socket: &Path) -> Mcp {
    let mut command = pu();
    command.arg("--socket").arg(socket).arg("mcp");
    command.current_dir(&project.root);
    Mcp::open(command, NEWEST).await
}

/// The answer to a start is lost: it is asked for again, and is the first
/// agent's.
#[tokio::test]
async fn given_a_lost_answer_to_a_start_should_find_the_one_agent() {
    let (project, direct) = project().await;
    let launches = Arc::new(Mutex::new(Vec::new()));
    let seen = launches.clone();
    let socket = proxy(&project, move |request| {
        if !is_launch(request) {
            return Pass::On;
        }
        let mut seen = seen.lock().unwrap();
        seen.push(request.clone());
        if seen.len() == 1 {
            Pass::LoseAnswer
        } else {
            Pass::On
        }
    });
    let mcp = through(&project, &socket).await;
    let started = mcp
        .call("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    let launches = launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[0], launches[1]);
    assert_eq!(launches[0]["op_id"], started["start_id"]);
    assert_eq!(launches[0]["base_commit"], started["commit"]);
    assert_eq!(listed(&direct, json!({})).await, [id(&started)]);
}

/// A start whose outcome stays unknown can be repeated until it is known, by
/// this server or the next one, and starts one agent.
#[tokio::test]
async fn given_a_start_of_unknown_outcome_should_settle_when_repeated() {
    let (project, direct) = project().await;
    let lost = Arc::new(Mutex::new(true));
    let losing = lost.clone();
    let socket = proxy(&project, move |request| {
        if is_launch(request) && *losing.lock().unwrap() {
            Pass::LoseAnswer
        } else {
            Pass::On
        }
    });
    let mcp = through(&project, &socket).await;
    let arguments = json!({"name": "once", "prompt": "say hi"});
    let error = mcp.refused("agent_spawn", arguments.clone()).await;
    assert_eq!(error["code"], "START_UNKNOWN", "{error}");
    let start = error["start_id"].as_str().unwrap().to_owned();
    // It can be waited for too, and says the same.
    let waited = mcp.refused("agent_wait", json!({"ids": [start]})).await;
    assert_eq!(waited["code"], "START_UNKNOWN");

    // The branch moves on, and the repeat still means the first start.
    commit(&project.root);
    *lost.lock().unwrap() = false;
    let mut again = arguments;
    again["start_id"] = json!(start);
    let started = mcp.call("agent_spawn", again.clone()).await;
    assert_eq!(started["commit"], error["commit"]);
    again["base"] = error["commit"].clone();
    assert_eq!(
        id(&mcp.call("agent_spawn", again.clone()).await),
        id(&started)
    );

    // The next server knows nothing of it, and says how to ask.
    let next = project.mcp(NEWEST).await;
    let unknown = next.refused("agent_wait", json!({"ids": [start]})).await;
    assert_eq!(unknown["code"], "UNKNOWN_START");
    assert_eq!(
        id(&next.call("agent_spawn", again.clone()).await),
        id(&started)
    );
    assert_eq!(listed(&direct, json!({})).await, [id(&started)]);

    // Another request under its ID is refused, here and by the daemon.
    again["prompt"] = json!("say something else");
    for server in [&mcp, &next, &project.mcp(NEWEST).await] {
        let error = server.refused("agent_spawn", again.clone()).await;
        assert_eq!(error["code"], "OP_CONFLICT", "{error}");
        assert!(error["next"].is_string());
    }
    assert_eq!(listed(&direct, json!({})).await.len(), 1);
}

/// The daemon is still carrying the start out, then says who it is.
#[tokio::test]
async fn given_a_start_in_progress_should_ask_until_it_is_done() {
    let (project, _direct) = project().await;
    let asked = Mutex::new(0);
    let socket = proxy(&project, move |request| {
        let mut asked = asked.lock().unwrap();
        *asked += u32::from(is_launch(request));
        if is_launch(request) && *asked == 1 {
            let code = "OP_IN_PROGRESS";
            return Pass::Answer(json!({"type": "error", "code": code, "message": "running"}));
        }
        Pass::On
    });
    let mcp = through(&project, &socket).await;
    let started = mcp
        .call("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    assert_eq!(wait(&mcp, id(&started)).await["said"], "hi");
    let start = wait(&mcp, started["start_id"].as_str().unwrap()).await;
    assert_eq!(
        (&start["state"], id(&start)),
        (&json!("started"), id(&started))
    );
}

/// A daemon that restarted during a start can't say what became of it.
#[tokio::test]
async fn given_a_start_cut_short_by_a_restart_should_say_to_look_first() {
    let (project, _direct) = project().await;
    let socket = proxy(&project, |request| match is_launch(request) {
        true => {
            Pass::Answer(json!({"type": "error", "code": "OP_UNKNOWN", "message": "cut short"}))
        }
        false => Pass::On,
    });
    let mcp = through(&project, &socket).await;
    let error = mcp
        .refused("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    assert_eq!(error["code"], "OP_UNKNOWN");
    assert!(error["next"].as_str().unwrap().contains("agent_list"));
}

/// The receipt of a message is lost: it is not sent again, and its ID tells
/// whether it arrived.
#[tokio::test]
async fn given_a_lost_receipt_should_say_so_and_never_send_twice() {
    let (project, direct) = project().await;
    let started = direct
        .call(
            "agent_spawn",
            json!({"name": "say-one", "prompt": "say one"}),
        )
        .await;
    let agent = id(&started);
    wait(&direct, agent).await;
    let deliver = Arc::new(Mutex::new(true));
    let delivers = deliver.clone();
    let socket = proxy(&project, move |request| {
        match (
            request["type"] == "conversation_submit",
            *delivers.lock().unwrap(),
        ) {
            (false, _) => Pass::On,
            (true, true) => Pass::LoseAnswer,
            // Nothing the daemon would say: the connection just broke.
            (true, false) => Pass::Answer(json!("")),
        }
    });
    let mcp = through(&project, &socket).await;
    let send = json!({"agent": agent, "message": "say two"});
    let error = mcp.refused("agent_send", send.clone()).await;
    assert_eq!(error["code"], "DELIVERY_UNKNOWN", "{error}");
    assert_eq!(
        wait(&mcp, error["message_id"].as_str().unwrap()).await["said"],
        "two"
    );

    *deliver.lock().unwrap() = false;
    let error = mcp.refused("agent_send", send).await;
    assert_eq!(error["code"], "DELIVERY_UNKNOWN", "{error}");
    let ids = json!({"ids": [error["message_id"]]});
    let missing = mcp.refused("agent_wait", ids).await;
    assert_eq!(missing["code"], "DELIVERY_NOT_FOUND", "{missing}");
    assert!(missing["next"].as_str().unwrap().contains("send it again"));

    let read = direct.call("agent_read", json!({"agents": [agent]})).await;
    let messages = read["agents"][0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4, "{read:#}");
}

/// A daemon of its own, which `pu mcp` starts and this kills.
struct OwnDaemon {
    home: tempfile::TempDir,
    root: PathBuf,
}

impl OwnDaemon {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("pu-mcp-")
            .tempdir()
            .unwrap();
        let built = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
        assert!(built.exists(), "run `cargo build -p pu-engine`");
        // `pu` refuses an engine its group can write.
        let engine = home.path().join("pu-engine");
        std::fs::copy(built, &engine).unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        let root = repository(&home.path().join("project"));
        Self { home, root }
    }

    fn command(&self, engine: &str) -> tokio::process::Command {
        let program = env!("CARGO_BIN_EXE_pu");
        let command = pu_engine::test_isolation::program(program, self.home.path());
        let mut command = tokio::process::Command::from(command);
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .env("PU_ENGINE_PATH", self.home.path().join(engine))
            .arg("--socket")
            .arg(self.home.path().join("test.sock"))
            .arg("mcp")
            .current_dir(&self.root)
            .kill_on_drop(true);
        command
    }

    async fn init(&self) {
        let mut command = self.command("pu-engine");
        // The same command, but `init` for `mcp`.
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_owned())
            .collect();
        let mut init =
            pu_engine::test_isolation::program(env!("CARGO_BIN_EXE_pu"), self.home.path());
        init.args(&args[..args.len() - 1]).args(["init", "--json"]);
        for (name, value) in command.as_std().get_envs() {
            if let Some(value) = value {
                init.env(name, value);
            }
        }
        init.current_dir(&self.root);
        command.kill_on_drop(true);
        let done = tokio::process::Command::from(init).output().await.unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        configure(&self.root);
    }

    fn kill(&self) {
        let file = self.home.path().join("test.sock.pid");
        let pid = std::fs::read_to_string(file).unwrap();
        let killed = std::process::Command::new("kill")
            .args(["-9", pid.trim()])
            .status();
        assert!(killed.unwrap().success());
    }
}

impl Drop for OwnDaemon {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(self.home.path().join("test.sock.pid")) {
            let _ = std::process::Command::new("kill")
                .args(["-9", pid.trim()])
                .status();
        }
    }
}

/// The daemon dies while a call waits: the call goes on with the next one,
/// which it starts itself, and so does everything after.
#[tokio::test]
async fn given_a_daemon_that_dies_during_a_wait_should_start_another_and_go_on() {
    let own = OwnDaemon::new();
    own.init().await;
    let mcp = Mcp::open(own.command("pu-engine"), NEWEST).await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let ids = json!({"name": "agent_wait", "arguments": {"ids": [id(&started)]}});
    let waiting = mcp.begin(&mcp.request("tools/call", ids)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    own.kill();
    let answer = tokio::time::timeout(Duration::from_secs(50), waiting).await;
    let waited = answer.expect("the wait hung").unwrap()["result"].clone();
    assert!(waited["structuredContent"].is_object(), "{waited:#}");
    assert_eq!(listed(&mcp, json!({})).await, [id(&started)]);

    own.kill();
    assert_eq!(listed(&mcp, json!({})).await, [id(&started)]);
}

/// No daemon can be started: the call says what to do, and the server works
/// once there is one.
#[tokio::test]
async fn given_a_daemon_that_cannot_start_should_say_so_and_stay_up() {
    let own = OwnDaemon::new();
    let mcp = Mcp::open(own.command("not-yet"), NEWEST).await;
    let error = mcp
        .refused("agent_list", json!({"all_projects": true}))
        .await;
    assert!(
        error["message"].as_str().unwrap().contains("pu-engine"),
        "{error}"
    );
    assert!(error["next"].is_string(), "{error}");
    std::fs::copy(
        own.home.path().join("pu-engine"),
        own.home.path().join("not-yet"),
    )
    .unwrap();
    assert!(listed(&mcp, json!({"all_projects": true})).await.is_empty());
}
