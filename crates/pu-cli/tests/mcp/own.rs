//! The person's own tools, from `pu tool` to a chat (TOOL-2, TOOL-3, TOOL-5).

use serde_json::{Value, json};

#[cfg(unix)]
use crate::client::VERSIONS;
use crate::client::{Mcp, NEWEST, Project, pu};

/// Run `pu tool` in `project`, and give what it printed.
async fn tool(project: &Project, args: &[&str]) -> (bool, String) {
    let done = pu()
        .arg("--socket")
        .arg(&project.socket)
        .arg("tool")
        .args(args)
        .current_dir(&project.root)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap();
    let said = [done.stdout, done.stderr].concat();
    (
        done.status.success(),
        String::from_utf8_lossy(&said).into_owned(),
    )
}

async fn done(project: &Project, args: &[&str]) -> String {
    let (worked, said) = tool(project, args).await;
    assert!(worked, "pu tool {args:?}: {said}");
    said
}

async fn names(mcp: &Mcp) -> Vec<String> {
    let listed = mcp.ask("tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let name = |tool: &Value| tool["name"].as_str().unwrap().to_owned();
    let own = tools.iter().map(name).filter(|name| name.contains("__"));
    own.collect()
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

#[cfg(unix)]
const FAKE_SERVER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../pu-engine/tests/fixtures/fake_mcp.py"
);

const CHANGED: &str = "notifications/tools/list_changed";

/// A tool that is added reaches a chat that is open, and leaves it again.
/// The program is `pu` itself, which every system has here.
#[tokio::test]
async fn given_a_program_should_reach_an_open_chat_and_run_for_it() {
    let project = Project::new().await;
    let mcp = project.mcp("2025-11-25").await;
    assert_eq!(names(&mcp).await, [""; 0]);

    let program = env!("CARGO_BIN_EXE_pu");
    let command = ["add", "teller", "--program", "--", program, "--help"];
    let added = done(&project, &command).await;
    assert!(added.contains("Added teller."), "{added}");
    mcp.told(CHANGED, 1).await;
    assert_eq!(names(&mcp).await, ["teller__run"]);
    // Told once, and not of what it has listed since.
    assert_eq!(names(&project.mcp("2025-06-18").await).await.len(), 1);
    let result = mcp.result("teller__run", json!({})).await;
    assert!(text(&result).contains("Usage: pu"), "{result:#}");
    let called = done(&project, &["call", "teller"]).await;
    assert!(called.contains("Usage: pu"), "{called}");
    // What a program says went wrong is a result too.

    let row = mcp.call("tool_list", json!({})).await["tools"][0].clone();
    assert_eq!(
        (&row["name"], &row["is"], &row["called"]),
        (&json!("teller"), &json!("program"), &json!("teller__*"))
    );

    done(&project, &["off", "teller"]).await;
    mcp.told(CHANGED, 2).await;
    assert_eq!(names(&mcp).await, [""; 0]);
    let answer = mcp.ask("tools/call", json!({"name": "teller__run"})).await;
    assert_eq!(answer["error"]["code"], -32602, "{answer}");
}

/// 2026-07-28: a client is told on the stream it opened, by that stream's ID.
#[tokio::test]
async fn given_a_client_that_listens_should_tell_it_there() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    assert_eq!(names(&mcp).await, [""; 0]);
    let wanted = json!({"notifications": {"toolsListChanged": true}});
    let listen = mcp.request("subscriptions/listen", wanted);
    let _stream = mcp.begin(&listen).await;
    mcp.told("notifications/subscriptions/acknowledged", 1)
        .await;
    let program = env!("CARGO_BIN_EXE_pu");
    done(&project, &["add", "teller", "--program", "--", program]).await;
    let told = mcp.told(CHANGED, 1).await;
    let of = &told["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"];
    assert_eq!(*of, listen["id"], "{told:#}");
    assert_eq!(names(&mcp).await, ["teller__run"]);
}

/// An agent adds a tool, and never gets to give or see its secrets.
#[tokio::test]
async fn given_an_agent_that_adds_a_tool_should_ask_the_person_for_its_secret() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let program = env!("CARGO_BIN_EXE_pu");
    let new = json!({"action": "add", "name": "teller", "is": "program", "command": program,
        "secrets": ["TELLER_KEY"], "guide": "# Teller\n\nTells the version."});
    let added = mcp.call("tool_change", new.clone()).await;
    assert!(
        added["needs"].as_str().unwrap().contains("TELLER_KEY"),
        "{added:#}"
    );
    assert_eq!(mcp.refused("tool_change", new).await["code"], "TOOL_EXISTS");
    let in_full = mcp.call("tool_list", json!({"name": "Teller"})).await;
    let guide = in_full["tools"][0]["guide"].as_str().unwrap();
    assert!(guide.contains("Tells the version."), "{in_full:#}");
    let nothing = json!({"action": "try", "name": "nobody"});
    let error = mcp.refused("tool_change", nothing).await;
    assert_eq!(error["code"], "TOOL_NOT_FOUND");
    let removed = json!({"action": "remove", "name": "teller"});
    assert_eq!(mcp.call("tool_change", removed).await["state"], "removed");
}

/// What an agent adds or changes is started, and the answer is about that,
/// not about what the chat had before.
#[cfg(unix)]
#[tokio::test]
async fn given_an_agent_that_changes_what_runs_should_answer_whether_it_works() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let new = json!({"action": "add", "name": "asker", "is": "server", "command": "python3",
        "args": [FAKE_SERVER, "--speaks", "new"]});
    let added = mcp.call("tool_change", new).await;
    assert_eq!(added["state"], "running", "{added:#}");
    let had = added["tools"].as_u64().unwrap();
    assert!(had > 0, "{added:#}");
    assert_eq!(names(&mcp).await.len() as u64, had);

    let broken =
        json!({"action": "change", "name": "asker", "args": ["-c", "raise SystemExit(3)"]});
    let changed = mcp.call("tool_change", broken).await;
    assert_eq!(changed["state"], "failed", "{changed:#}");
    assert!(changed["problem"].is_string(), "{changed:#}");
    assert!(
        changed["tools"].is_null() && changed["called"].is_null(),
        "{changed:#}"
    );
}

/// TOOL-3: a server's question reaches the person in every version, whichever
/// the server itself speaks.
#[cfg(unix)]
#[tokio::test]
async fn given_a_server_that_asks_should_reach_the_person_in_every_version() {
    let project = Project::new().await;
    for speaks in ["old", "new"] {
        let command = [
            "add",
            speaks,
            "--",
            "python3",
            FAKE_SERVER,
            "--speaks",
            speaks,
        ];
        done(&project, &command).await;
    }
    for version in VERSIONS {
        for speaks in ["old", "new"] {
            let abilities = json!({"elicitation": {}});
            let mcp = Mcp::able(project.command(), version, abilities).await;
            let params = json!({"name": format!("{speaks}__ask"), "arguments": {}});
            let answer = json!({"action": "accept", "content": {"one": "blue"}});
            let result = if version == NEWEST {
                let asked = mcp.ask("tools/call", params.clone()).await["result"].clone();
                assert_eq!(asked["resultType"], "input_required", "{asked:#}");
                let (name, _) = asked["inputRequests"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .next()
                    .unwrap();
                let mut again = params;
                again["inputResponses"] = json!({name.as_str(): answer});
                again["requestState"] = asked["requestState"].clone();
                mcp.ask("tools/call", again).await["result"].clone()
            } else {
                let call = mcp.request("tools/call", params);
                let ends = mcp.begin(&call).await;
                let asked = mcp.told("elicitation/create", 1).await;
                let message = asked["params"]["message"].as_str().unwrap();
                assert!(
                    message.starts_with(&format!("{speaks} asks: ")),
                    "{message}"
                );
                mcp.write(&json!({"jsonrpc": "2.0", "id": asked["id"], "result": answer}))
                    .await;
                ends.await.unwrap()["result"].clone()
            };
            assert!(
                text(&result).contains("blue"),
                "{version} {speaks}: {result:#}"
            );

            // A client that can't ask anybody gets an answer all the same.
            let mute = project.mcp(version).await;
            mute.result(&format!("{speaks}__ask"), json!({})).await;
            assert!(mute.notes().is_empty());
        }
    }
}

/// The person signs in, in their browser, while the chat goes on. Here a
/// script is that browser and follows where the page sends it.
#[cfg(unix)]
#[tokio::test]
async fn given_a_server_to_sign_in_to_should_open_it_for_the_person_and_go_on() {
    use std::os::unix::fs::PermissionsExt as _;

    let project = Project::new().await;
    let base = project.socket.parent().unwrap();
    let port = base.join("port");
    let mut server =
        tokio::process::Command::from(pu_engine::test_isolation::program("python3", base))
            .args([FAKE_SERVER, "--auth", "--http"])
            .arg(&port)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
    let browser = base.join("bin");
    std::fs::create_dir(&browser).unwrap();
    for name in ["open", "xdg-open"] {
        let file = browser.join(name);
        std::fs::write(&file, "#!/bin/sh\nexec curl -sLo /dev/null \"$1\" &\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::var("PATH").unwrap();
    let mut command = project.command();
    command.env("PATH", format!("{}:{path}", browser.display()));
    let mcp = Mcp::open(command, NEWEST).await;

    let wait = std::time::Duration::from_millis(50);
    let ready = async {
        loop {
            if let Ok(port) = std::fs::read_to_string(&port) {
                break port;
            }
            let ended = server.try_wait().unwrap();
            assert!(ended.is_none(), "the server ended: {ended:?}");
            tokio::time::sleep(wait).await;
        }
    };
    let ready = tokio::time::timeout(std::time::Duration::from_secs(30), ready);
    let port = ready.await.expect("the server starts");
    let new = json!({"action": "add", "name": "web", "is": "web",
        "url": format!("http://127.0.0.1:{port}/mcp")});
    let added = mcp.call("tool_change", new).await;
    assert_eq!(added["state"], "needs_sign_in", "{added:#}");

    let sign_in = json!({"action": "sign_in", "name": "web"});
    let waits = mcp.call("tool_change", sign_in).await;
    assert_eq!(waits["state"], "waiting_for_the_person", "{waits:#}");
    assert_eq!(waits["opened"], true, "{waits:#}");
    let state = async || {
        let all = mcp.call("tool_list", json!({"name": "web"})).await;
        all["tools"][0]["state"].as_str().unwrap().to_owned()
    };
    let signed_in = async {
        while state().await != "running" {
            tokio::time::sleep(wait).await;
        }
    };
    let within = std::time::Duration::from_secs(30);
    if tokio::time::timeout(within, signed_in).await.is_err() {
        panic!("still {}", state().await);
    }
    let out = json!({"action": "sign_out", "name": "web"});
    let out = mcp.call("tool_change", out).await;
    assert_eq!(out["state"], "signed_out", "{out:#}");
    let again = json!({"action": "try", "name": "web"});
    let tried = mcp.call("tool_change", again).await;
    assert_eq!(tried["state"], "needs_sign_in", "{tried:#}");
}
