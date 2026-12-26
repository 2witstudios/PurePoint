//! The rules of the Model Context Protocol, by their numbers in the epic's
//! reference page. Every answer is also checked against the official schema
//! ([`crate::client::Mcp::exchange`]).
//!
//! No test here:
//! - P9 (honest hints) and the wording of the tools: `pu-tools/tests/tools.json`
//!   is the reviewed list.
//! - P13 (change notices): the list is fixed for a run, so none are sent.

use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{Mcp, NEWEST, Project, VERSIONS};
use crate::schema;

/// P1: a client learns the versions and the server from one request.
#[tokio::test]
async fn p1_given_a_discover_request_should_say_which_versions_it_speaks() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let found = mcp.ask("server/discover", json!({})).await["result"].clone();
    assert_eq!(found["supportedVersions"], json!(VERSIONS));
    let server = &found["_meta"]["io.modelcontextprotocol/serverInfo"];
    assert_eq!(server["name"], "purepoint");
    assert!(
        found["instructions"]
            .as_str()
            .unwrap()
            .contains("agent_list")
    );
}

/// P1: on the newest version an unknown one is an error that names ours.
#[tokio::test]
async fn p1_given_a_request_in_an_unknown_version_should_refuse_with_ours() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    for version in ["2099-01-01", "2024-11-05"] {
        let meta = json!({"io.modelcontextprotocol/protocolVersion": version});
        let answer = mcp.ask("tools/list", json!({"_meta": meta})).await;
        assert_eq!(answer["error"]["code"], -32022, "{answer}");
        assert_eq!(
            answer["error"]["data"]["supported"],
            json!(VERSIONS),
            "{answer}"
        );
    }
}

/// P1: the older handshake answers an unknown version with one of ours.
#[tokio::test]
async fn p1_given_an_older_handshake_should_answer_with_a_version_we_speak() {
    let project = Project::new().await;
    for (asked, answered) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2025-11-25"),
        ("2099-01-01", "2025-11-25"),
    ] {
        let mcp = Mcp::connect(project.command(), "2025-11-25");
        let client = json!({"name": "test", "version": "1"});
        let opening = json!({"protocolVersion": asked, "capabilities": {}, "clientInfo": client});
        let opened = mcp.ask("initialize", opening).await;
        assert_eq!(opened["result"]["protocolVersion"], answered, "{opened}");
        mcp.notify("notifications/initialized", json!({})).await;
        assert!(mcp.ask("tools/list", json!({})).await["result"]["tools"].is_array());
    }
}

/// P1: what Claude Code 2.1.358, Codex 0.173.0 and OpenCode 2.1.3 really
/// send, recorded on 25 December 2026.
#[tokio::test]
async fn p1_given_the_openings_real_clients_send_should_serve_each() {
    let project = Project::new().await;
    for (client, version, recorded) in [
        (
            "claude",
            NEWEST,
            include_str!("../fixtures/mcp/claude.jsonl"),
        ),
        ("codex", NEWEST, include_str!("../fixtures/mcp/codex.jsonl")),
        (
            "opencode",
            "2025-11-25",
            include_str!("../fixtures/mcp/opencode.jsonl"),
        ),
    ] {
        let mcp = Mcp::connect(project.command(), version);
        for line in recorded.lines() {
            let message: Value = serde_json::from_str(line).unwrap();
            if message.get("id").is_none() {
                mcp.write(&message).await;
                continue;
            }
            let answer = mcp.exchange(message.clone()).await;
            assert!(answer.get("result").is_some(), "{client}: {answer}");
            match message["method"].as_str().unwrap() {
                "tools/list" => assert_eq!(names(&answer["result"])[0], "agent_list"),
                "tools/call" => assert_ne!(answer["result"]["isError"], true, "{answer}"),
                _ => {}
            }
        }
    }
}

fn names(list: &Value) -> Vec<String> {
    let tools = list["tools"].as_array().unwrap().iter();
    tools
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

/// P2, P5 and P11: the newest version wants a type on every result, how long
/// a list may be kept and who answered; the older ones know none of these.
#[tokio::test]
async fn p2_p5_p11_given_each_version_should_wrap_results_as_it_wants() {
    let project = Project::new().await;
    for version in VERSIONS {
        let mcp = project.mcp(version).await;
        let list = mcp.ask("tools/list", json!({})).await["result"].clone();
        let called = mcp.result("agent_list", json!({})).await;
        if version == NEWEST {
            for result in [&list, &called] {
                assert_eq!(result["resultType"], "complete");
                let server = &result["_meta"]["io.modelcontextprotocol/serverInfo"];
                assert_eq!(server["name"], "purepoint");
            }
            assert_eq!(list["ttlMs"], 60_000);
            assert_eq!(list["cacheScope"], "private");
            let found = mcp.ask("server/discover", json!({})).await["result"].clone();
            assert_eq!(
                (&found["ttlMs"], &found["cacheScope"]),
                (&json!(60_000), &json!("private"))
            );
        } else {
            for field in ["resultType", "ttlMs", "cacheScope", "_meta"] {
                assert!(
                    list.get(field).is_none() && called.get(field).is_none(),
                    "{field}"
                );
            }
        }
    }
}

/// P3: the same list on every connection and version, and after calls.
#[tokio::test]
async fn p3_given_other_connections_versions_and_calls_should_list_the_same() {
    let project = Project::new().await;
    let mut lists = Vec::new();
    for version in VERSIONS {
        let mcp = project.mcp(version).await;
        for _ in 0..2 {
            let list = mcp.ask("tools/list", json!({})).await;
            lists.push(list["result"]["tools"].clone());
            mcp.call("worktree_list", json!({})).await;
        }
    }
    assert!(lists.windows(2).all(|two| two[0] == two[1]));
}

/// P4: input schemas are valid ones for objects, and a structured result is
/// also there as text. The same call says the same in every version.
#[tokio::test]
async fn p4_given_a_call_in_each_version_should_say_the_same_as_json_and_text() {
    let project = Project::new().await;
    let mut said = Vec::new();
    for version in VERSIONS {
        let mcp = project.mcp(version).await;
        let list = mcp.ask("tools/list", json!({})).await;
        for tool in list["result"]["tools"].as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object");
            schema::check_input(&tool["inputSchema"]);
        }
        for arguments in [json!({}), json!({"state": "asleep"})] {
            let result = mcp.result("agent_list", arguments).await;
            let text = result["content"][0]["text"].as_str().unwrap();
            let text: Value = serde_json::from_str(text).unwrap();
            assert_eq!(text, result["structuredContent"]);
            said.push(text);
        }
    }
    assert_eq!(said[..2], said[2..4]);
    assert_eq!(said[..2], said[4..]);
}

/// P6: it ends soon after its stdin does, even with a call under way.
/// [`Mcp::connect`] checks that stdout has nothing but messages.
#[tokio::test]
async fn p6_given_a_closed_stdin_should_end_soon_and_cleanly() {
    let project = Project::new().await;
    for version in VERSIONS {
        let mcp = project.mcp(version).await;
        mcp.ask("tools/list", json!({})).await;
        let (status, took) = mcp.close().await;
        assert!(
            status.success() && took < Duration::from_secs(3),
            "{status} {took:?}"
        );
    }
    // One that never says anything.
    let (status, _) = Mcp::connect(project.command(), NEWEST).close().await;
    assert!(status.success(), "{status}");
}

/// P6: a log line never reaches stdout, not even about a broken message.
#[tokio::test]
async fn p6_given_a_line_that_is_no_message_should_go_on_serving() {
    let project = Project::new().await;
    let mcp = project.mcp("2025-11-25").await;
    mcp.write(&json!("not a request")).await;
    assert!(mcp.ask("tools/list", json!({})).await["result"]["tools"].is_array());
}

/// P8: what the model can correct is a result that says how.
#[tokio::test]
async fn p8_given_wrong_arguments_should_answer_with_a_tool_error() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    for (tool, arguments) in [
        ("agent_list", json!({"stat": "idle"})),
        ("agent_list", json!({"state": 4})),
        ("agent_read", json!({})),
        ("agent_read", json!({"agents": []})),
        ("agent_read", json!({"agents": ["studio"]})),
        (
            "agent_send",
            json!({"agent": "ag-1a2b3c4d", "message": " "}),
        ),
        ("agent_wait", json!({"ids": vec!["ag-1"; 0]})),
        ("agent_spawn", json!({"prompt": "x"})),
        ("agent_spawn", json!({"name": "x"})),
        (
            "agent_spawn",
            json!({"name": "x", "prompt": "x", "template": "y"}),
        ),
        (
            "agent_spawn",
            json!({"name": "x", "prompt": "x", "worktree": "main_checkout", "base": "main"}),
        ),
        (
            "agent_spawn",
            json!({"name": "x", "prompt": "x", "start_id": "../../x"}),
        ),
    ] {
        let error = mcp.refused(tool, arguments.clone()).await;
        assert_eq!(
            error["code"], "INVALID_ARGUMENT",
            "{tool} {arguments}: {error}"
        );
        assert!(error["next"].is_string(), "{tool} {arguments}: {error}");
    }
}

/// The programs a tool runs don't read from the pipe this server is spoken to
/// over: on Windows one that has it waits for the next message.
#[tokio::test]
async fn given_a_tool_that_asks_git_should_answer_without_another_message() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let began = std::time::Instant::now();
    let start = json!({"name": "x", "prompt": "x", "base": "nowhere"});
    let error = mcp.refused("agent_spawn", start).await;
    assert_eq!(error["code"], "BASE_NOT_FOUND", "{error}");
    assert!(began.elapsed() < Duration::from_secs(30));
}

/// P10: it offers no tasks, and P13: of notices only that its tools changed.
#[tokio::test]
async fn p10_p13_given_its_abilities_should_name_tools_alone() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let found = mcp.ask("server/discover", json!({})).await;
    let expected = json!({"tools": {"listChanged": true}});
    assert_eq!(found["result"]["capabilities"], expected);
}

/// P11: an unknown tool or method, a missing version and a made-up page are
/// errors of the protocol. The deprecated parts are not there at all.
#[tokio::test]
async fn p11_given_a_request_it_cannot_serve_should_answer_with_a_protocol_error() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let unknown = mcp.ask(
        "tools/call",
        json!({"name": "agent_destroy", "arguments": {}}),
    );
    assert_eq!(unknown.await["error"]["code"], -32602);
    let page = mcp.ask("tools/list", json!({"cursor": "2"})).await;
    assert_eq!(page["error"]["code"], -32602);
    for gone in [
        "ping",
        "logging/setLevel",
        "tasks/get",
        "resources/list",
        "nonsense",
    ] {
        let params = json!({"level": "info", "taskId": "1"});
        let answer = mcp.ask(gone, params).await;
        assert_eq!(answer["error"]["code"], -32601, "{gone}: {answer}");
    }
    let bare = json!({"jsonrpc": "2.0", "id": 900, "method": "tools/list", "params": {}});
    assert_eq!(mcp.exchange(bare).await["error"]["code"], -32602);
}

/// P12: a chat stuck in a loop is told to stop, and may go on later.
#[tokio::test]
async fn p12_given_hundreds_of_calls_at_once_should_refuse_the_rest() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    for _ in 0..300 {
        let error = mcp.refused("agent_list", json!({"wrong": 1})).await;
        assert_eq!(error["code"], "INVALID_ARGUMENT");
    }
    let error = mcp.refused("agent_list", json!({})).await;
    assert_eq!(error["code"], "TOO_MANY_CALLS");
    assert!(error["next"].as_str().unwrap().contains("agent_wait"));
}
