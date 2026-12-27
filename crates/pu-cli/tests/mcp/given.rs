//! The server the daemon gives every agent (MCP-2, MCP-15): what the agent is told to
//! start, started.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::client::{Mcp, NEWEST, Project, pu};
use crate::tools::{configure, id, run_of, wait};

/// The server the scripted `agent` was told of.
fn told(root: &Path, agent: &str) -> Value {
    let log = std::fs::read_to_string(root.join(".pu/opened.log")).unwrap();
    let mut lines = log.lines();
    while let (Some(_), Some(frame)) = (lines.next(), lines.next()) {
        let frame: Value = serde_json::from_str(frame).unwrap();
        let servers = frame["params"]["mcpServers"].as_array().unwrap();
        let env = |server: &Value| server["env"].as_array().unwrap().clone();
        let is_its =
            |server: &&Value| env(server).contains(&json!({"name": "PU_AGENT_ID", "value": agent}));
        if let Some(server) = servers.iter().find(is_its) {
            assert_eq!(servers.len(), 1, "{frame:#}");
            return server.clone();
        }
    }
    panic!("{agent} was told of no server:\n{log}");
}

/// Ask the daemon, as the apps do.
async fn ask(project: &Project, request: Value) -> Value {
    let endpoint = pu_transport::Endpoint::for_socket(&project.socket).unwrap();
    let mut daemon = pu_transport::connect(&endpoint).await.unwrap();
    daemon
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut answer = String::new();
    BufReader::new(daemon).read_line(&mut answer).await.unwrap();
    serde_json::from_str(&answer).unwrap()
}

/// Held by a test that turns the tools off: they are off for every daemon here.
static SETTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Turn the tools on or off for agents.
async fn switch(project: &Project, on: bool) {
    let request = json!({"type": "update_global_agent_settings", "agent_tools": on});
    let answer = ask(project, request).await;
    assert_eq!(answer["agent_tools"], on, "{answer:#}");
}

#[tokio::test]
async fn given_a_new_chat_should_have_this_daemons_tools_as_itself() {
    let _setting = SETTING.lock().await;
    let project = Project::with_agent_tools().await;
    configure(&project.root);
    let person = project.mcp(NEWEST).await;
    let hello = json!({"name": "greeter", "prompt": "say hello"});
    let started = person.call("agent_spawn", hello).await;
    let agent = id(&started);
    wait(&person, agent).await;

    let server = told(&project.root, agent);
    assert_eq!(server["name"], "purepoint");
    assert_eq!(
        Path::new(server["command"].as_str().unwrap()),
        PathBuf::from(env!("CARGO_BIN_EXE_pu"))
    );
    // As the harness starts it.
    let mut command = pu();
    command.current_dir(&project.root);
    for argument in server["args"].as_array().unwrap() {
        command.arg(argument.as_str().unwrap());
    }
    for variable in server["env"].as_array().unwrap() {
        let text = |key: &str| variable[key].as_str().unwrap();
        command.env(text("name"), text("value"));
    }
    let own = Mcp::open(command, NEWEST).await;
    let list = own.call("agent_list", json!({})).await;
    assert_eq!(list["agents"][0]["id"], agent);
    assert_eq!(list["agents"][0]["you"], true, "{list:#}");

    // The same tools again, which the person added by hand.
    let mut command = project.command();
    command.env("PU_RUN_ID", run_of(&project.root, agent).await);
    let added = Mcp::open(command, NEWEST).await;
    let listed = added.ask("tools/list", json!({})).await;
    assert_eq!(listed["result"]["tools"], json!([]));
    let about = added.ask("server/discover", json!({})).await;
    assert_eq!(about["result"].get("instructions"), None, "{about:#}");

    // A new name doesn't bring back the commands the tools replace.
    let renamed = ask(
        &project,
        json!({"type": "rename", "project_root": project.root, "agent_id": agent, "name": "Host"}),
    )
    .await;
    assert_eq!(renamed["name"], "Host", "{renamed:#}");
    let note = project.root.join(format!(".pu/agent-context/{agent}.md"));
    let note = std::fs::read_to_string(note).unwrap();
    assert!(note.contains("You are \"Host\""), "{note}");
    assert!(
        note.contains("`agent_*`") && !note.contains("pu status"),
        "{note}"
    );

    // Off, the next chat starts without them.
    switch(&project, false).await;
    let off = json!({"name": "plain", "prompt": "say plain"});
    let started = person.call("agent_spawn", off).await;
    let done = wait(&person, id(&started)).await;
    switch(&project, true).await;
    assert_eq!(done["said"], "plain");
    let log = std::fs::read_to_string(project.root.join(".pu/opened.log")).unwrap();
    let opened: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(opened["params"]["mcpServers"], json!([]));
}

/// Claude Code in a terminal, as far as its server goes: keeps what it was
/// told, then starts what the test asks for, as a child of its own.
#[cfg(unix)]
const TERMINAL_CLAUDE: &str = r#"#!/bin/sh
case "$1" in
  --help) echo stream-json; exit ;;
  --version) echo '2.1.358 (Claude Code)'; exit ;;
esac
at="$PU_PROJECT_ROOT/.pu"
rm -f "$at/told"
for arg in "$@"; do
  case "$arg" in --mcp-config=*) cat "${arg#--mcp-config=}" > "$at/told.new"; echo "$arg" > "$at/file" ;; esac
done
[ -f "$at/told.new" ] || echo none > "$at/told.new"
mv "$at/told.new" "$at/told"
while :; do
  if [ -f "$at/start.sh" ]; then mv "$at/start.sh" "$at/started.sh"; sh "$at/started.sh"; fi
  sleep 0.05
done
"#;

#[cfg(unix)]
async fn appears(path: &Path, whole: impl Fn(&str) -> bool) -> String {
    tokio::time::timeout(crate::client::BUDGET, async {
        loop {
            match std::fs::read_to_string(path) {
                Ok(text) if whole(&text) => return text,
                _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        let errors = std::fs::read_to_string(path.with_file_name("errors"));
        panic!("{} never came: {errors:?}", path.display())
    })
}

#[cfg(unix)]
const LIST: &str = r#"{"name": "agent_list", "arguments": {}}"#;

#[cfg(unix)]
fn request(method: &str, params: &str) -> Value {
    let mut params: Value = serde_json::from_str(params).unwrap();
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": NEWEST,
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

#[cfg(unix)]
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(unix)]
fn command_of(program: &Value, args: &[Value]) -> String {
    let parts = std::iter::once(program).chain(args);
    let parts: Vec<_> = parts.map(|part| quoted(part.as_str().unwrap())).collect();
    parts.join(" ")
}

/// What the server `command` answers to `request` when the scripted agent that
/// looks in `dir` starts it.
#[cfg(unix)]
async fn ask_below(dir: &Path, which: &str, command: &str, request: Value) -> Value {
    let at = |name: &str| dir.join(name);
    let (answers, over) = (
        at(&format!("{which}.answers")),
        at(&format!("{which}.over")),
    );
    std::fs::write(at("request"), format!("{request}\n")).unwrap();
    let file = |path: &Path| quoted(path.to_str().unwrap());
    let home = quoted(pu_engine::test_isolation::home().to_str().unwrap());
    let script = format!(
        "(cat {0}; while [ -f {0} ] && [ ! -f {1} ]; do sleep 0.05; done) | HOME={home} {command} > {2} 2> {3}\n",
        // Gone with the test's folder, so nothing waits on after the test.
        file(&at("request")),
        file(&over),
        file(&answers),
        file(&at("errors")),
    );
    std::fs::write(at("start.new"), script).unwrap();
    std::fs::rename(at("start.new"), at("start.sh")).unwrap();
    let answer = appears(&answers, |text| text.ends_with('\n')).await;
    std::fs::write(over, "").unwrap();
    serde_json::from_str(answer.lines().next().unwrap()).unwrap()
}

/// MCP-15: an agent in a terminal has the tools as a chat does, known by its
/// process instead of a secret.
#[cfg(unix)]
#[tokio::test]
async fn given_an_agent_in_a_terminal_should_have_the_tools_as_itself() {
    use std::os::unix::fs::PermissionsExt;

    let _setting = SETTING.lock().await;
    let project = Project::with_agent_tools().await;
    let at = |name: &str| project.root.join(".pu").join(name);
    let claude = at("claude");
    std::fs::write(&claude, TERMINAL_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!(
        "agents:\n  claude:\n    name: claude\n    command: {}\n",
        json!(claude)
    );
    std::fs::write(at("config.yaml"), config).unwrap();

    let spawn = json!({
        "type": "spawn", "project_root": project.root, "prompt": "", "agent": "claude",
        "name": "Shell", "root": true, "mode": "terminal",
    });
    let started = ask(&project, spawn).await;
    let agent = started["agent_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started:#}"));
    let told = appears(&at("told"), |_| true).await;
    let told: Value = serde_json::from_str(&told).unwrap();
    let server = &told["mcpServers"]["purepoint"];
    assert_eq!(server["env"]["PU_AGENT_ID"], agent, "{told:#}");
    assert_eq!(server["env"].as_object().unwrap().len(), 2, "no secret");
    let note = at(&format!("agent-context/{agent}.md"));
    let teaches_tools = || {
        let note = std::fs::read_to_string(&note).unwrap();
        note.contains("`agent_*`") && !note.contains("pu status")
    };
    assert!(teaches_tools());

    // Its own server, and one the person added by hand.
    let own = command_of(&server["command"], server["args"].as_array().unwrap());
    let socket = quoted(project.socket.to_str().unwrap());
    let by_hand = format!("{} --socket {socket} mcp", quoted(env!("CARGO_BIN_EXE_pu")));
    let run = async |which: &str, command: &str, request| {
        ask_below(&project.root.join(".pu"), which, command, request).await
    };
    let listed = run("own", &own, request("tools/call", LIST)).await;
    let agents = &listed["result"]["structuredContent"]["agents"];
    assert_eq!(agents[0]["id"], agent, "{listed:#}");
    assert_eq!(agents[0]["you"], true, "{listed:#}");
    let twice = run("by-hand", &by_hand, request("tools/list", "{}")).await;
    assert_eq!(twice["result"]["tools"], json!([]), "{twice:#}");

    // A new name keeps what the note teaches.
    ask(
        &project,
        json!({"type": "rename", "project_root": project.root, "agent_id": agent, "name": "Host"}),
    )
    .await;
    assert!(teaches_tools());

    // Suspended, its file goes; resumed, it has another.
    let file = std::fs::read_to_string(at("file")).unwrap();
    let file = PathBuf::from(file.trim().strip_prefix("--mcp-config=").unwrap());
    assert!(file.exists());
    let about = |kind: &str| json!({"type": kind, "project_root": project.root, "agent_id": agent});
    let mut suspend = about("suspend");
    suspend["target"] = json!({"agent": agent});
    let answer = ask(&project, suspend).await;
    assert_ne!(answer["type"], "error", "{answer:#}");
    tokio::time::timeout(crate::client::BUDGET, async {
        while file.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("its file stayed");
    std::fs::remove_file(at("told")).unwrap();
    let answer = ask(&project, about("resume")).await;
    assert_ne!(answer["type"], "error", "{answer:#}");
    let again = appears(&at("told"), |_| true).await;
    assert!(again.contains(agent), "{again}");
    assert!(teaches_tools());

    // Off, the next start goes without.
    switch(&project, false).await;
    let mut suspend = about("suspend");
    suspend["target"] = json!({"agent": agent});
    ask(&project, suspend).await;
    std::fs::remove_file(at("told")).unwrap();
    ask(&project, about("resume")).await;
    let off = appears(&at("told"), |_| true).await;
    switch(&project, true).await;
    assert_eq!(off.trim(), "none");
    assert!(!teaches_tools());
}

/// OpenCode in a terminal: its interface only shows what a server does, which
/// starts what the test asks for, as a child of its own.
#[cfg(unix)]
const TERMINAL_OPENCODE: &str = r#"#!/bin/sh
case "$1" in
  --version) echo 'opencode v2.1.3'; exit ;;
  acp) echo 'opencode acp'; exit ;;
esac
at="$PU_PROJECT_ROOT/.pu/$PU_AGENT_ID"
mkdir -p "$at"
if [ "$1" = serve ]; then
  printf '%s' "$OPENCODE_CONFIG_CONTENT" > "$at/config"
  echo $$ > "$at/server"
  while kill -0 $$ 2> /dev/null; do
    if [ -f "$at/start.sh" ]; then mv "$at/start.sh" "$at/started.sh"; sh "$at/started.sh"; fi
    sleep 0.05
  done &
  echo '{"url":"http://127.0.0.1:9"}'
  cat > /dev/null
  kill $!
  exit
fi
[ -n "$OPENCODE_PASSWORD" ] && echo "$*" > "$at/shows.new" && mv "$at/shows.new" "$at/shows"
exec sleep 600
"#;

/// MCP-18: OpenCode's terminals would share one background server, and with it
/// the first one's identity.
#[cfg(unix)]
#[tokio::test]
async fn given_two_opencode_terminals_should_each_act_as_itself() {
    use std::os::unix::fs::PermissionsExt;

    let _setting = SETTING.lock().await;
    let project = Project::with_agent_tools().await;
    let at = |name: &str| project.root.join(".pu").join(name);
    let opencode = at("opencode");
    std::fs::write(&opencode, TERMINAL_OPENCODE).unwrap();
    std::fs::set_permissions(&opencode, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!(
        "agents:\n  opencode:\n    name: opencode\n    command: {}\n",
        json!(opencode)
    );
    std::fs::write(at("config.yaml"), config).unwrap();

    let mut agents = Vec::new();
    for name in ["First", "Second"] {
        let spawn = json!({
            "type": "spawn", "project_root": project.root, "prompt": "", "agent": "opencode",
            "name": name, "root": true, "mode": "terminal",
        });
        let started = ask(&project, spawn).await;
        let id = started["agent_id"].as_str();
        agents.push(id.unwrap_or_else(|| panic!("{started:#}")).to_owned());
    }
    // Whether each is `you` to the tools its own server starts.
    let you = async |agent: &str, which: &str| {
        let shows = appears(&at(agent).join("shows"), |_| true).await;
        let server = "--server http://127.0.0.1:9 ";
        assert!(
            shows.starts_with(server) && shows.contains("--session ses_"),
            "{shows}"
        );
        let config = std::fs::read_to_string(at(agent).join("config")).unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        let server = &config["mcp"]["servers"]["purepoint"];
        assert_eq!(server["environment"]["PU_AGENT_ID"], agent, "{config:#}");
        let command = server["command"].as_array().unwrap();
        let command = command_of(&command[0], &command[1..]);
        let listed = ask_below(&at(agent), which, &command, request("tools/call", LIST)).await;
        let agents = listed["result"]["structuredContent"]["agents"].clone();
        let agents = agents
            .as_array()
            .unwrap_or_else(|| panic!("{listed:#}"))
            .clone();
        let mut you = agents.iter().filter(|agent| agent["you"] == true);
        let id = you.next().unwrap()["id"].as_str().unwrap().to_owned();
        assert!(you.next().is_none());
        id
    };
    for agent in &agents {
        assert_eq!(you(agent, "once").await, *agent);
    }

    // The first one ends, and only its own server with it.
    let server = |agent: &str| {
        let pid = std::fs::read_to_string(at(agent).join("server")).unwrap();
        pid.trim().to_owned()
    };
    let lives = |pid: &str| {
        let mut ps = std::process::Command::new("ps");
        ps.args(["-p", pid]).output().unwrap().status.success()
    };
    let (first, second) = (server(&agents[0]), server(&agents[1]));
    let about =
        |kind: &str| json!({"type": kind, "project_root": project.root, "agent_id": agents[0]});
    let mut suspend = about("suspend");
    suspend["target"] = json!({"agent": agents[0]});
    let answer = ask(&project, suspend).await;
    assert_ne!(answer["type"], "error", "{answer:#}");
    tokio::time::timeout(crate::client::BUDGET, async {
        while lives(&first) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("its server stayed");
    assert!(lives(&second));
    assert_eq!(you(&agents[1], "alone").await, agents[1]);

    // It comes back with the same session, on a new server.
    let session = std::fs::read_to_string(at(&agents[0]).join("shows")).unwrap();
    std::fs::remove_file(at(&agents[0]).join("shows")).unwrap();
    let answer = ask(&project, about("resume")).await;
    assert_ne!(answer["type"], "error", "{answer:#}");
    assert_eq!(you(&agents[0], "again").await, agents[0]);
    let resumed = std::fs::read_to_string(at(&agents[0]).join("shows")).unwrap();
    assert_eq!(resumed, session);
    assert_ne!(server(&agents[0]), first);
}
