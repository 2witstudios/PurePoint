//! The server the daemon gives every chat (MCP-2): what the agent is told to
//! start, started.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::client::{Mcp, NEWEST, Project, pu};
use crate::tools::{configure, id, wait};

/// The server the scripted agent `name` was told of, and what its own
/// environment says about the tools.
fn told(root: &Path, agent: &str) -> (Value, String) {
    let log = std::fs::read_to_string(root.join(".pu/opened.log")).unwrap();
    let mut lines = log.lines();
    while let (Some(given), Some(frame)) = (lines.next(), lines.next()) {
        let frame: Value = serde_json::from_str(frame).unwrap();
        let servers = frame["params"]["mcpServers"].as_array().unwrap();
        let env = |server: &Value| server["env"].as_array().unwrap().clone();
        let is_its =
            |server: &&Value| env(server).contains(&json!({"name": "PU_AGENT_ID", "value": agent}));
        if let Some(server) = servers.iter().find(is_its) {
            assert_eq!(servers.len(), 1, "{frame:#}");
            return (server.clone(), given.to_owned());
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

/// Turn the tools on or off for chats.
async fn switch(project: &Project, on: bool) {
    let request = json!({"type": "update_global_agent_settings", "agent_tools": on});
    let answer = ask(project, request).await;
    assert_eq!(answer["agent_tools"], on, "{answer:#}");
}

#[tokio::test]
async fn given_a_new_chat_should_have_this_daemons_tools_as_itself() {
    let project = Project::with_chat_tools().await;
    configure(&project.root);
    let person = project.mcp(NEWEST).await;
    let hello = json!({"name": "greeter", "prompt": "say hello"});
    let started = person.call("agent_spawn", hello).await;
    let agent = id(&started);
    wait(&person, agent).await;

    let (server, given) = told(&project.root, agent);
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
    command.env("PU_CHAT_TOOLS", &given);
    let own = Mcp::open(command, NEWEST).await;
    let list = own.call("agent_list", json!({})).await;
    assert_eq!(list["agents"][0]["id"], agent);
    assert_eq!(list["agents"][0]["you"], true, "{list:#}");

    // The same tools again, which the person added by hand.
    let mut command = project.command();
    command.env("PU_CHAT_TOOLS", &given);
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
        note.contains("`agent_read`") && !note.contains("pu status"),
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
    let last: Vec<_> = log.lines().rev().take(2).collect();
    let opened: Value = serde_json::from_str(last[0]).unwrap();
    assert_eq!(opened["params"]["mcpServers"], json!([]));
    assert_eq!(last[1], "", "its environment says it has the tools");
}
