//! The OpenCode route replayed against live `opencode serve` 2.1.3 bodies.
//!
//! The stub sidecar answers each request with the response body OpenCode
//! itself sent for that request in a committed capture
//! (`crates/pu-core/tests/fixtures/conversation/live/opencode-server/`),
//! envelope and all, so these tests run today's route against the real
//! shapes instead of hand-made ones.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pu_core::conversation::{
    ActionResult, ConversationAction, ItemBody, McpServerStatus, PermissionAction,
};
use pu_core::protocol::Response;
use serde_json::Value;

use super::OpencodeRoute;
use super::tests::{World, notices, world_served};
use crate::opencode_sidecar::tests::{Reply, Responder, Seen};

const REVERT: &str = include_str!(
    "../../pu-core/tests/fixtures/conversation/live/opencode-server/revert-undo-redo.ndjson"
);
const SAVED: &str = include_str!(
    "../../pu-core/tests/fixtures/conversation/live/opencode-server/saved-permissions-and-mcp.ndjson"
);
const DAEMON: &str = include_str!(
    "../../pu-core/tests/fixtures/conversation/live/opencode-server/daemon-live-verify.ndjson"
);

/// The session the revert capture was taken on.
const SES: &str = "ses_db153eb39ffeb22KbsLmMIFZNF";
/// Its second prompt's OpenCode message ID, and the first reply of each turn.
const SECOND_PROMPT: &str = "msg_24eac6487001nlHblTRLQsTTab";
const FIRST_REPLY: &str = "msg_24eac2a97001k65X3Ts6g9vsUQ";
const SECOND_REPLY: &str = "msg_24eac67a80017cusnvq2YNQEsN";
/// The saved rule in the permissions capture.
const RULE: &str = "psv_24eb0cada001Rqiyq5lxYo062M";
/// linear-test's integration (and OAuth method) ID, and its sign-in attempt.
const INTEGRATION: &str = "mcp_233313f27f316cca";
const ATTEMPT: &str = "con_24eb2003a001gUcb0aQ1cbjEAO";

fn lines(capture: &str) -> Vec<Value> {
    capture
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Every `(request, response)` HTTP exchange in a capture.
fn exchanges(capture: &str) -> Vec<(Value, Value)> {
    let lines = lines(capture);
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l["dir"] == "out" && l.get("http").is_some())
        .map(|(n, l)| {
            let answer = lines[n + 1..]
                .iter()
                .find(|r| r["dir"] == "in" && r.get("http").is_some())
                .expect("an answer");
            (l["http"].clone(), answer["http"].clone())
        })
        .collect()
}

/// The body OpenCode answered to the first `method path` request that
/// `matches`, as the stub sends it (leaked: the stub wants `'static`).
fn answer(
    capture: &str,
    method: &str,
    path: &str,
    matches: impl Fn(&Value, &Value) -> bool,
) -> &'static str {
    let (_, response) = exchanges(capture)
        .into_iter()
        .find(|(req, res)| {
            req["method"] == method
                && req["path"].as_str().unwrap().split('?').next() == Some(path)
                && matches(req, res)
        })
        .unwrap_or_else(|| panic!("no captured {method} {path}"));
    let body = response
        .get("body")
        .map(|b| b.to_string())
        .unwrap_or_default();
    Box::leak(body.into_boxed_str())
}

fn status(capture: &str, method: &str, path: &str) -> u16 {
    exchanges(capture)
        .into_iter()
        .find(|(req, _)| req["method"] == method && req["path"].as_str().unwrap().starts_with(path))
        .map(|(_, res)| res["status"].as_u64().unwrap() as u16)
        .unwrap_or_else(|| panic!("no captured {method} {path}"))
}

/// The raw `stats?tools=detail` frame from the daemon live run.
fn stats_frame() -> &'static str {
    let frame = lines(DAEMON)
        .into_iter()
        .find_map(|l| l.get("stats").filter(|s| s.get("data").is_some()).cloned())
        .expect("the raw stats frame");
    Box::leak(frame.to_string().into_boxed_str())
}

/// The two prompts of the revert capture, as the person typed them.
fn captured_prompts() -> (String, String) {
    let list: Value = serde_json::from_str(answer(
        REVERT,
        "GET",
        &format!("/api/session/{SES}/message"),
        |_, _| true,
    ))
    .unwrap();
    let mut users: Vec<String> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["type"] == "user")
        .map(|m| m["text"].as_str().unwrap().to_owned())
        .collect();
    users.reverse(); // the list is newest first
    (users[0].clone(), users[1].clone())
}

/// A stand-in `opencode acp` on the captured session: each turn's reply
/// carries the message ID OpenCode gave the first reply of that turn.
fn captured_agent() -> String {
    format!(
        r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{\"loadSession\":true}}}}}}" ;;
    *'"session/new"'*|*'"session/load"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"sessionId\":\"{SES}\"}}}}" ;;
    *'"session/prompt"'*)
      case "$line" in *'word: two'*) mid={SECOND_REPLY} ;; *) mid={FIRST_REPLY} ;; esac
      printf '%s\n' "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{SES}\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"messageId\":\"$mid\",\"content\":{{\"type\":\"text\",\"text\":\"ok\"}}}}}}}}"
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"stopReason\":\"end_turn\"}}}}" ;;
  esac
done
"#
    )
}

/// The sidecar side, answered from the captures. `staged` follows the
/// revert boundary; `connected` flips once the MCP server reconnects.
fn captured_server() -> (Arc<AtomicBool>, super::tests::Delays, Responder) {
    let staged = Arc::new(AtomicBool::new(false));
    let state = Arc::clone(&staged);
    let renamed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let session = format!("/api/session/{SES}");
    let has_revert = |_: &Value, res: &Value| res["body"]["data"].get("revert").is_some();
    let no_revert = |_: &Value, res: &Value| res["body"]["data"].get("revert").is_none();
    let session_staged = answer(REVERT, "GET", &session, has_revert);
    let session_clear = answer(REVERT, "GET", &session, no_revert);
    let messages = answer(REVERT, "GET", &format!("{session}/message"), |_, _| true);
    let stage = answer(
        REVERT,
        "POST",
        &format!("{session}/revert/stage"),
        |req, _| req["body"]["messageID"] == SECOND_PROMPT && req["body"]["files"] == true,
    );
    let cleared = status(REVERT, "DELETE", &format!("{session}/revert"));
    let mcp = answer(SAVED, "GET", "/api/mcp", |_, _| true);
    let connect = status(SAVED, "POST", "/api/experimental/mcp/linear-test/connect");
    let saved = answer(SAVED, "GET", "/api/permission/saved", |_, res| {
        res["body"]["data"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    });
    let revoked = status(SAVED, "DELETE", &format!("/api/permission/saved/{RULE}"));
    let saved_after = answer(SAVED, "GET", "/api/permission/saved", |req, res| {
        req["path"] == "/api/permission/saved"
            && res["body"]["data"].as_array().is_some_and(|a| a.is_empty())
    });
    let gone = Arc::new(AtomicBool::new(false));
    let revoke_seen = Arc::clone(&gone);
    let stats = stats_frame();
    let integrations = answer(REVERT, "GET", "/api/integration", |_, _| true);
    let oauth = format!("/api/integration/{INTEGRATION}/connect/oauth");
    let attempt = answer(SAVED, "POST", &oauth, |_, _| true);
    let pending = answer(SAVED, "GET", &format!("{oauth}/{ATTEMPT}"), |_, _| true);
    let responder: Responder = Arc::new(move |seen: &Seen, _| {
        let path = seen.path.split('?').next().unwrap_or_default();
        match (seen.method.as_str(), path) {
            ("GET", "/api/event") => Reply::Sse(vec![]),
            ("GET", "/api/info") => Reply::Json(200, r#"{"version":"2.1.3"}"#),
            ("GET", p) if p == session => {
                if let Some(title) = renamed.lock().unwrap().clone() {
                    let mut body: Value = serde_json::from_str(session_clear).unwrap();
                    body["data"]["title"] = title.into();
                    return Reply::Json(200, Box::leak(body.to_string().into_boxed_str()));
                }
                Reply::Json(
                    200,
                    if state.load(Ordering::SeqCst) {
                        session_staged
                    } else {
                        session_clear
                    },
                )
            }
            ("PATCH", p) if p == session => {
                let body: Value = serde_json::from_str(&seen.body).unwrap();
                *renamed.lock().unwrap() = body["title"].as_str().map(str::to_owned);
                Reply::Json(204, "")
            }
            ("GET", p) if p == format!("{session}/message") => Reply::Json(200, messages),
            ("POST", p)
                if p == format!("{session}/revert/stage") && seen.body.contains(SECOND_PROMPT) =>
            {
                state.store(true, Ordering::SeqCst);
                Reply::Json(200, stage)
            }
            ("DELETE", p) if p == format!("{session}/revert") => {
                state.store(false, Ordering::SeqCst);
                Reply::Json(cleared, "")
            }
            ("GET", "/api/mcp") => Reply::Json(200, mcp),
            ("POST", "/api/experimental/mcp/linear-test/connect") => Reply::Json(connect, ""),
            ("GET", "/api/permission/saved") if gone.load(Ordering::SeqCst) => {
                Reply::Json(200, saved_after)
            }
            ("GET", "/api/permission/saved") => Reply::Json(200, saved),
            ("DELETE", p) if p == format!("/api/permission/saved/{RULE}") => {
                revoke_seen.store(true, Ordering::SeqCst);
                Reply::Json(revoked, "")
            }
            ("GET", "/api/experimental/session/stats") => Reply::Json(200, stats),
            ("GET", "/api/integration") => Reply::Json(200, integrations),
            ("POST", p) if p == oauth => Reply::Json(200, attempt),
            ("GET", p) if p == format!("{oauth}/{ATTEMPT}") => Reply::Json(200, pending),
            _ => Reply::Json(
                404,
                r#"{"name":"NotFoundError","data":{"message":"not captured"}}"#,
            ),
        }
    });
    (staged, Arc::default(), responder)
}

async fn captured_world() -> World {
    world_served(
        &captured_agent(),
        captured_server(),
        OpencodeRoute::with_launch,
    )
    .await
}

/// The captured server, but `stats` answered with the older `tools=summary`
/// frame from the revert capture.
async fn summary_stats_world() -> World {
    let summary = answer(REVERT, "GET", "/api/experimental/session/stats", |_, _| {
        true
    });
    let (staged, delays, inner) = captured_server();
    let responder: Responder = Arc::new(move |seen: &Seen, n| {
        if seen.path.starts_with("/api/experimental/session/stats") {
            Reply::Json(200, summary)
        } else {
            inner(seen, n)
        }
    });
    world_served(
        &captured_agent(),
        (staged, delays, responder),
        OpencodeRoute::with_launch,
    )
    .await
}

/// Both captured turns, finished and re-read.
async fn two_turns(world: &World) {
    let (first, second) = captured_prompts();
    world.send(&first).await;
    world
        .until(|s| s.session.title.is_some() && !super::turn_running(s))
        .await;
    world.send(&second).await;
    world
        .until(|s| {
            !super::turn_running(s)
                && s.items
                    .iter()
                    .filter(|i| matches!(i.body, ItemBody::UserMessage { .. }))
                    .count()
                    == 2
        })
        .await;
}

fn ok(response: &Response) -> bool {
    matches!(
        response,
        Response::ConversationActionResult {
            result: ActionResult::Ok,
            ..
        }
    )
}

#[tokio::test]
async fn given_the_live_revert_capture_should_undo_the_second_turn_at_its_opencode_message_then_redo_it()
 {
    // given: the captured session after its two turns
    let world = captured_world().await;
    two_turns(&world).await;
    let before = world.snapshot().await;
    let second = before
        .items
        .iter()
        .rev()
        .find(|i| matches!(i.body, ItemBody::UserMessage { .. }))
        .unwrap()
        .id
        .clone();

    // when
    let undo = world
        .act(ConversationAction::Rewind {
            item_id: second.clone(),
            option_id: "undo".into(),
        })
        .await;

    // then: staged at OpenCode's own ID for the second prompt, with files,
    // and the notice names the file the capture restored
    assert!(ok(&undo), "{undo:?}");
    let stage = world.seen("POST", &format!("/api/session/{SES}/revert/stage"));
    assert_eq!(stage.len(), 1);
    let body: Value = serde_json::from_str(&stage[0].body).unwrap();
    assert_eq!(body["messageID"], SECOND_PROMPT);
    assert_eq!(body["files"], true);
    let undone = world.snapshot().await;
    assert!(
        !undone.items.iter().any(|i| i.id == second),
        "{:#?}",
        undone.items
    );
    assert!(
        notices(&undone)
            .iter()
            .any(|n| n.contains("Files restored: b.txt (modified).")),
        "{:?}",
        notices(&undone)
    );
    assert!(
        undone
            .items
            .iter()
            .any(|i| matches!(i.body, ItemBody::UserMessage { .. })),
        "turn one stays"
    );

    // when
    let redo = world.act(ConversationAction::Redo).await;

    // then: the newest boundary was undone, so redo clears it and the turn is back
    assert!(ok(&redo), "{redo:?}");
    assert_eq!(
        world
            .seen("DELETE", &format!("/api/session/{SES}/revert"))
            .len(),
        1
    );
    assert!(!world.staged.load(Ordering::SeqCst));
    let redone = world.snapshot().await;
    for item in &before.items {
        assert!(
            redone.items.iter().any(|i| i.id == item.id),
            "{} is back",
            item.id
        );
    }
}

#[tokio::test]
async fn given_the_live_session_should_rename_it_and_show_the_re_read_title() {
    // given
    let world = captured_world().await;
    two_turns(&world).await;
    assert_eq!(
        world.snapshot().await.session.title.as_deref(),
        Some("Create c.txt and b.txt")
    );

    // when
    let renamed = world
        .act(ConversationAction::Rename {
            title: "Renamed live".into(),
        })
        .await;

    // then
    assert!(ok(&renamed), "{renamed:?}");
    let patch = world.seen("PATCH", &format!("/api/session/{SES}"));
    assert_eq!(
        serde_json::from_str::<Value>(&patch[0].body).unwrap(),
        serde_json::json!({"title": "Renamed live"})
    );
    assert_eq!(
        world.snapshot().await.session.title.as_deref(),
        Some("Renamed live")
    );
}

#[tokio::test]
async fn given_stats_should_ask_for_per_tool_detail_in_the_sessions_project_and_map_the_live_frame()
{
    // given
    let world = captured_world().await;
    two_turns(&world).await;

    // when
    let reply = world.act(ConversationAction::Stats).await;

    // then: scoped to the captured session's project, with tool detail
    let asked = world.seen("GET", "/api/experimental/session/stats");
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].path,
        "/api/experimental/session/stats?tools=detail&project=060e38619cdf2d0ef08f6b86483baf21e765cd26"
    );
    let Response::ConversationActionResult {
        result: ActionResult::Stats { stats },
        ..
    } = reply
    else {
        panic!("expected stats, got {reply:?}");
    };
    assert_eq!(stats.sessions, Some(1));
    assert_eq!(stats.tokens.as_ref().map(|t| t.input_tokens), Some(1200));
    let tools: Vec<(&str, u64, Option<u64>)> = stats
        .tools
        .iter()
        .map(|t| (t.name.as_str(), t.calls, t.failures))
        .collect();
    assert_eq!(tools, [("shell", 3, Some(0)), ("write", 2, Some(0))]);
    assert_eq!(stats.models.len(), 1);
}

#[tokio::test]
async fn given_mcp_reconnect_should_post_connect_for_the_worktree_then_re_read_the_servers() {
    // given: the live list shows linear-test needing sign-in
    let world = captured_world().await;
    two_turns(&world).await;
    let listed = world.until(|s| !s.session.mcp_servers.is_empty()).await;
    assert_eq!(listed.session.mcp_servers[0].name, "linear-test");
    let reads = world.seen("GET", "/api/mcp").len();

    // when
    let reconnect = world
        .act(ConversationAction::McpReconnect {
            server: "linear-test".into(),
        })
        .await;

    // then: the capture's own reconnect request, then a fresh read
    assert!(ok(&reconnect), "{reconnect:?}");
    let posted = world.seen("POST", "/api/experimental/mcp/linear-test/connect");
    assert_eq!(posted.len(), 1);
    assert!(
        posted[0].path.contains("location%5Bdirectory%5D="),
        "{}",
        posted[0].path
    );
    assert!(
        world.seen("GET", "/api/mcp").len() > reads,
        "re-read after reconnecting"
    );
    let reread = world.snapshot().await;
    assert_eq!(
        reread.session.mcp_servers[0].status,
        McpServerStatus::NeedsAuth,
        "still waiting for sign-in, as OpenCode re-listed it"
    );
}

#[tokio::test]
async fn given_mcp_reconnect_for_a_server_opencode_does_not_list_should_refuse_without_connecting()
{
    // given
    let world = captured_world().await;
    two_turns(&world).await;

    // when
    let reconnect = world
        .act(ConversationAction::McpReconnect {
            server: "nope".into(),
        })
        .await;

    // then
    assert!(
        matches!(&reconnect, Response::Error { code, .. } if code == "INVALID_STATE"),
        "{reconnect:?}"
    );
    assert!(world.seen("POST", "/api/experimental/mcp/").is_empty());
}

#[tokio::test]
async fn given_the_live_saved_rule_should_list_it_and_revoke_it_by_its_opencode_id() {
    // given
    let world = captured_world().await;
    two_turns(&world).await;

    // when
    let listed = world.act(ConversationAction::SavedPermissions).await;
    let revoked = world
        .act(ConversationAction::RevokePermission { id: RULE.into() })
        .await;
    let after = world.act(ConversationAction::SavedPermissions).await;

    // then
    let Response::ConversationActionResult {
        result: ActionResult::SavedPermissions { rules },
        ..
    } = listed
    else {
        panic!("expected saved permissions, got {listed:?}");
    };
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (rules[0].id.as_str(), rules[0].pattern.as_str()),
        (RULE, "echo *")
    );
    assert_eq!(rules[0].action, PermissionAction::Allow);
    assert_eq!(
        world.seen("GET", "/api/permission/saved")[0].path,
        "/api/permission/saved?projectID=060e38619cdf2d0ef08f6b86483baf21e765cd26"
    );
    assert!(ok(&revoked), "{revoked:?}");
    assert_eq!(
        world
            .seen("DELETE", &format!("/api/permission/saved/{RULE}"))
            .len(),
        1
    );
    // the list OpenCode gave after the revoke is empty
    assert!(
        matches!(&after, Response::ConversationActionResult {
            result: ActionResult::SavedPermissions { rules }, ..
        } if rules.is_empty()),
        "{after:?}"
    );
    assert_eq!(world.seen("GET", "/api/permission/saved").len(), 2);
}

#[tokio::test]
async fn given_mcp_authenticate_should_start_the_live_oauth_attempt_and_hand_back_its_url() {
    // given: linear-test needs sign-in and lists an OAuth method
    let world = captured_world().await;
    two_turns(&world).await;
    world.until(|s| !s.session.mcp_servers.is_empty()).await;

    // when
    let reply = world
        .act(ConversationAction::McpAuthenticate {
            server: "linear-test".into(),
        })
        .await;

    // then: the attempt starts with the server's own method, for this worktree,
    // and the person gets OpenCode's authorize URL and instructions
    let Response::ConversationActionResult {
        result: ActionResult::AuthUrl { url },
        ..
    } = reply
    else {
        panic!("expected an auth URL, got {reply:?}");
    };
    assert!(
        url.starts_with("https://mcp.linear.app/authorize?response_type=code"),
        "{url}"
    );
    assert!(
        url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"),
        "a loopback callback: {url}"
    );
    let started = world.seen(
        "POST",
        &format!("/api/integration/{INTEGRATION}/connect/oauth"),
    );
    assert_eq!(started.len(), 1);
    assert!(
        started[0].path.contains("location%5Bdirectory%5D="),
        "{}",
        started[0].path
    );
    assert_eq!(
        serde_json::from_str::<Value>(&started[0].body).unwrap(),
        serde_json::json!({"methodID": INTEGRATION})
    );
    let shown = world.snapshot().await;
    assert!(
        notices(&shown)
            .iter()
            .any(|n| n.contains("Authorize linear-test in your browser")),
        "{:?}",
        notices(&shown)
    );
}

#[tokio::test]
async fn given_the_live_session_and_mcp_bodies_should_show_their_title_usage_and_servers() {
    // given
    let world = captured_world().await;

    // when
    two_turns(&world).await;

    // then: what OpenCode 2.1.3 reported for the session, through its envelope
    let snapshot = world.until(|s| !s.session.mcp_servers.is_empty()).await;
    assert_eq!(
        snapshot.session.title.as_deref(),
        Some("Create c.txt and b.txt")
    );
    let usage = snapshot.session.usage.clone().unwrap();
    assert_eq!(usage.total.unwrap().input_tokens, 484);
    assert_eq!(usage.cost.unwrap().amount, 0.00405319);
    assert_eq!(snapshot.session.mcp_servers.len(), 1);
    assert_eq!(snapshot.session.mcp_servers[0].name, "linear-test");
    assert_eq!(
        snapshot.session.mcp_servers[0].status,
        McpServerStatus::NeedsAuth
    );
    assert_eq!(snapshot.session.rewind_options[0].id, "undo");
}

#[tokio::test]
async fn given_an_agent_that_gives_no_message_ids_should_undo_the_live_prompt_found_by_its_text() {
    // given: the same capture, but an agent whose replies carry no IDs, so
    // the route can only match the prompt by its text
    let world = world_served(
        &crate::chat::FAKE_ACP_TURNS.replace("ses_turns", SES),
        captured_server(),
        OpencodeRoute::with_launch,
    )
    .await;
    two_turns(&world).await;
    let (_, second_text) = captured_prompts();
    let second = world
        .snapshot()
        .await
        .items
        .iter()
        .find(|i| matches!(&i.body, ItemBody::UserMessage { text, .. } if *text == second_text))
        .unwrap()
        .id
        .clone();

    // when
    let undo = world
        .act(ConversationAction::Rewind {
            item_id: second.clone(),
            option_id: "undo".into(),
        })
        .await;

    // then: staged at OpenCode's message with that text
    assert!(ok(&undo), "{undo:?}");
    let stage = world.seen("POST", &format!("/api/session/{SES}/revert/stage"));
    let body: Value = serde_json::from_str(&stage[0].body).unwrap();
    assert_eq!(body["messageID"], SECOND_PROMPT);
    assert!(!world.snapshot().await.items.iter().any(|i| i.id == second));
}

#[tokio::test]
async fn given_a_summary_stats_frame_should_report_all_tools_as_one_row() {
    // given: OpenCode answering with the `tools=summary` shape it gave in
    // the revert capture
    let world = summary_stats_world().await;
    two_turns(&world).await;

    // when
    let reply = world.act(ConversationAction::Stats).await;

    // then
    let Response::ConversationActionResult {
        result: ActionResult::Stats { stats },
        ..
    } = reply
    else {
        panic!("expected stats, got {reply:?}");
    };
    assert_eq!(stats.sessions, Some(195));
    assert_eq!(stats.messages, Some(1007));
    assert_eq!(stats.days, Some(52));
    assert_eq!(stats.tokens.unwrap().input_tokens, 135_081_131);
    assert_eq!(stats.models.len(), 2);
    let tools: Vec<(&str, u64, Option<u64>)> = stats
        .tools
        .iter()
        .map(|t| (t.name.as_str(), t.calls, t.failures))
        .collect();
    assert_eq!(tools, [("all tools", 32_052, Some(407))]);
}

/// The captured server, but the sign-in attempt's poll answers the captured
/// `pending` body with its status (and message) set to `status`.
async fn oauth_outcome_world(status: &'static str, message: Option<&'static str>) -> World {
    let poll = format!("/api/integration/{INTEGRATION}/connect/oauth/{ATTEMPT}");
    let mut body: Value = serde_json::from_str(answer(SAVED, "GET", &poll, |_, _| true)).unwrap();
    assert_eq!(body["data"]["status"], "pending", "the captured attempt");
    body["data"]["status"] = status.into();
    if let Some(message) = message {
        body["data"]["message"] = message.into();
    }
    let ended: &'static str = Box::leak(body.to_string().into_boxed_str());
    let (staged, delays, inner) = captured_server();
    let responder: Responder = Arc::new(move |seen: &Seen, n| {
        if seen.method == "GET" && seen.path.split('?').next() == Some(poll.as_str()) {
            Reply::Json(200, ended)
        } else {
            inner(seen, n)
        }
    });
    world_served(
        &captured_agent(),
        (staged, delays, responder),
        OpencodeRoute::with_launch,
    )
    .await
}

#[tokio::test]
async fn given_a_sign_in_that_completes_should_reconnect_the_server_and_say_signed_in() {
    // given
    let world = oauth_outcome_world("complete", None).await;
    two_turns(&world).await;
    world.until(|s| !s.session.mcp_servers.is_empty()).await;
    let reads = world.seen("GET", "/api/mcp").len();

    // when: the person signs in; the route follows the attempt in the background
    let reply = world
        .act(ConversationAction::McpAuthenticate {
            server: "linear-test".into(),
        })
        .await;
    assert!(
        matches!(
            reply,
            Response::ConversationActionResult {
                result: ActionResult::AuthUrl { .. },
                ..
            }
        ),
        "{reply:?}"
    );
    let done = world
        .until(|s| notices(s).iter().any(|n| n == "Signed in to linear-test."))
        .await;

    // then: polled the attempt for this worktree, reconnected the server,
    // and re-read the MCP list after
    let polled = world.seen(
        "GET",
        &format!("/api/integration/{INTEGRATION}/connect/oauth/{ATTEMPT}"),
    );
    assert!(!polled.is_empty());
    assert!(
        polled[0].path.contains("location%5Bdirectory%5D="),
        "{}",
        polled[0].path
    );
    let connect = world.seen("POST", "/api/experimental/mcp/linear-test/connect");
    assert_eq!(connect.len(), 1);
    assert!(
        connect[0].path.contains("location%5Bdirectory%5D="),
        "{}",
        connect[0].path
    );
    world
        .until(|_| world.seen("GET", "/api/mcp").len() > reads)
        .await;
    assert!(!notices(&done).iter().any(|n| n.contains("failed")));
}

#[tokio::test]
async fn given_a_sign_in_that_fails_should_say_why_and_not_reconnect() {
    // given
    let world = oauth_outcome_world("failed", Some("access_denied")).await;
    two_turns(&world).await;
    world.until(|s| !s.session.mcp_servers.is_empty()).await;

    // when
    world
        .act(ConversationAction::McpAuthenticate {
            server: "linear-test".into(),
        })
        .await;
    world
        .until(|s| {
            notices(s)
                .iter()
                .any(|n| n == "Signing in to linear-test failed: access_denied")
        })
        .await;

    // then
    assert!(world.seen("POST", "/api/experimental/mcp/").is_empty());
    assert!(
        !notices(&world.snapshot().await)
            .iter()
            .any(|n| n.starts_with("Signed in"))
    );
}
