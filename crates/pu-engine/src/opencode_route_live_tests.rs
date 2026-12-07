//! The OpenCode route through the engine against the replies a real
//! `opencode serve` 2.1.3 gave, read from the live captures under
//! `pu-core/tests/fixtures/conversation/live/opencode-server/`. The stub
//! serves each recorded reply byte for byte (envelope, `204`s and all), so
//! these tests run today's route on what OpenCode actually sends.

use std::sync::atomic::AtomicUsize;

use pu_core::conversation::McpServerStatus;

use super::*;

const LIVE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../pu-core/tests/fixtures/conversation/live/opencode-server/"
);

/// The session the `revert-undo-redo` capture ran in.
const REVERT_SESSION: &str = "ses_db153eb39ffeb22KbsLmMIFZNF";
/// The session the `same-session-symlinked-cwd` capture ran in.
const RENAME_SESSION: &str = "ses_db1619414ffehIxHoe1STUCI3P";

/// The live user prompts of `revert-undo-redo`, oldest first.
const FIRST_PROMPT: &str = "Run exactly this shell command once: echo hi > c.txt . Then create a file named b.txt whose entire content is the single word: one. Then reply with just: ok";
const SECOND_PROMPT: &str =
    "Overwrite b.txt so its entire content is the single word: two. Then reply with just: ok";

type Recorded = (u16, &'static str);

/// The server's reply at `line` (1-based) of the live capture `capture`.
fn recorded(capture: &str, line: usize) -> Recorded {
    let text = std::fs::read_to_string(format!("{LIVE}{capture}.ndjson")).unwrap();
    let frame: serde_json::Value =
        serde_json::from_str(text.lines().nth(line - 1).expect("line in capture")).unwrap();
    assert_eq!(frame["dir"], "in", "{capture}:{line} is not a server reply");
    let http = &frame["http"];
    let status = u16::try_from(http["status"].as_u64().expect("a status")).unwrap();
    let body = http.get("body").map(|b| b.to_string()).unwrap_or_default();
    (status, Box::leak(body.into_boxed_str()))
}

/// A stub answering `"METHOD /path"` (query left off) with recorded replies.
/// Phase `n` overrides phases before it; serving a request named in
/// `advancing` moves to the next phase, as the server's state changed then.
fn replay(
    phases: Vec<Vec<(String, Recorded)>>,
    advancing: &[&str],
) -> (
    Arc<AtomicBool>,
    Delays,
    crate::opencode_sidecar::tests::Responder,
) {
    let phase = Arc::new(AtomicUsize::new(0));
    let advancing: Vec<String> = advancing.iter().map(|s| (*s).to_owned()).collect();
    let info = recorded("same-session-symlinked-cwd", 23);
    let responder = Arc::new(move |seen: &Seen, _| {
        let path = seen.path.split('?').next().unwrap_or_default();
        let key = format!("{} {path}", seen.method);
        match key.as_str() {
            "GET /api/event" => return Reply::Sse(vec![]),
            "GET /api/info" => return Reply::Json(info.0, info.1),
            _ => {}
        }
        let now = phase.load(Ordering::SeqCst);
        let found = phases[..=now.min(phases.len() - 1)]
            .iter()
            .rev()
            .find_map(|replies| replies.iter().find(|(k, _)| *k == key))
            .map(|(_, reply)| *reply);
        if found.is_some() && advancing.contains(&key) {
            phase.fetch_add(1, Ordering::SeqCst);
        }
        match found {
            Some((status, body)) => Reply::Json(status, body),
            None => Reply::Json(404, r#"{"name":"NotFoundError","data":{"message":"no"}}"#),
        }
    });
    (Arc::default(), Delays::default(), responder)
}

fn at(request: &str, reply: Recorded) -> (String, Recorded) {
    (request.to_owned(), reply)
}

/// The stand-in ACP agent, in the capture's session.
fn agent_in(session: &str) -> String {
    crate::chat::FAKE_ACP_TURNS.replace("ses_turns", session)
}

async fn live_world(
    session: &str,
    phases: Vec<Vec<(String, Recorded)>>,
    advancing: &[&str],
) -> World {
    world_on(
        &agent_in(session),
        replay(phases, advancing),
        OpencodeRoute::with_launch,
    )
    .await
}

fn user_item(snapshot: &Snapshot, text: &str) -> Option<String> {
    snapshot.items.iter().find_map(|item| match &item.body {
        ItemBody::UserMessage { text: t, .. } if t == text => Some(item.id.clone()),
        _ => None,
    })
}

/// The OpenCode session and MCP list `revert-undo-redo` read after its turns.
fn revert_session_phase() -> Vec<(String, Recorded)> {
    vec![
        at(
            &format!("GET /api/session/{REVERT_SESSION}"),
            recorded("revert-undo-redo", 88),
        ),
        at("GET /api/mcp", recorded("revert-undo-redo", 122)),
    ]
}

#[tokio::test]
async fn given_the_live_session_and_mcp_replies_should_show_their_title_usage_and_servers() {
    // given: OC-F, the session info a finished turn re-reads
    let world = live_world(REVERT_SESSION, vec![revert_session_phase()], &[]).await;

    // when
    world.send("hello").await;

    // then: what OpenCode 2.1.3 reported, through its `data` envelope
    let snapshot = world
        .until(|s| s.session.title.as_deref() == Some("Create c.txt and b.txt"))
        .await;
    let usage = snapshot.session.usage.clone().unwrap();
    assert_eq!(usage.total.unwrap().input_tokens, 484);
    assert_eq!(usage.cost.unwrap().amount, 0.00405319);
    assert_eq!(snapshot.session.mcp_servers.len(), 1);
    assert_eq!(snapshot.session.mcp_servers[0].name, "linear-test");
    assert_eq!(
        snapshot.session.mcp_servers[0].status,
        McpServerStatus::NeedsAuth
    );
    world
        .until(|s| {
            s.items.iter().any(|i| {
                matches!(&i.body, ItemBody::UserMessage { rewind: Some(r), .. } if r == &["undo".to_owned()])
            })
        })
        .await;
}

#[tokio::test]
async fn given_the_live_revert_replies_should_undo_the_last_prompt_and_redo_it() {
    // given: OC-G, two prompts with the capture's texts, and the server as
    // it answered before the undo, after staging it, and after clearing it
    let session = format!("/api/session/{REVERT_SESSION}");
    let stage = format!("POST {session}/revert/stage");
    let clear = format!("DELETE {session}/revert");
    let world = live_world(
        REVERT_SESSION,
        vec![
            [
                revert_session_phase(),
                vec![
                    at(
                        &format!("GET {session}/message"),
                        recorded("revert-undo-redo", 43),
                    ),
                    at(&stage, recorded("revert-undo-redo", 49)),
                ],
            ]
            .concat(),
            vec![
                at(&format!("GET {session}"), recorded("revert-undo-redo", 53)),
                at(
                    &format!("GET {session}/message"),
                    recorded("revert-undo-redo", 55),
                ),
                at(&clear, recorded("revert-undo-redo", 82)),
            ],
            vec![at(
                &format!("GET {session}"),
                recorded("revert-undo-redo", 88),
            )],
        ],
        &[&stage, &clear],
    )
    .await;
    world.send(FIRST_PROMPT).await;
    world.until(|s| s.turn.is_none() || !turn_running(s)).await;
    world.send(SECOND_PROMPT).await;
    let snapshot = world
        .until(|s| user_item(s, SECOND_PROMPT).is_some() && !turn_running(s))
        .await;
    let second = user_item(&snapshot, SECOND_PROMPT).unwrap();

    // when
    let undone = world
        .act(ConversationAction::Rewind {
            item_id: second.clone(),
            option_id: "undo".into(),
        })
        .await;

    // then: the newest live user message is staged, with its files
    assert!(ok(&undone), "{undone:?}");
    let staged = world.seen("POST", &format!("{session}/revert/stage"));
    let body: serde_json::Value = serde_json::from_str(&staged[0].body).unwrap();
    assert_eq!(body["messageID"], "msg_24eac6487001nlHblTRLQsTTab");
    assert_eq!(body["files"], true);
    let snapshot = world.snapshot().await;
    assert_eq!(user_item(&snapshot, SECOND_PROMPT), None);
    assert!(user_item(&snapshot, FIRST_PROMPT).is_some());
    assert!(
        notices(&snapshot)
            .iter()
            .any(|n| n.contains("Files restored: b.txt (modified).")),
        "{:?}",
        notices(&snapshot)
    );

    // when: redo, at the live boundary (the newest user message)
    let redone = world.act(ConversationAction::Redo).await;

    // then: OpenCode clears the revert and the prompt is back
    assert!(ok(&redone), "{redone:?}");
    assert_eq!(world.seen("DELETE", &format!("{session}/revert")).len(), 1);
    let snapshot = world.snapshot().await;
    assert_eq!(user_item(&snapshot, SECOND_PROMPT), Some(second));
}

#[tokio::test]
async fn given_the_live_rename_replies_should_patch_the_title_and_show_opencodes() {
    // given: OC-I, the session before the rename, the `204` the PATCH got,
    // and the session after it
    let session = format!("/api/session/{RENAME_SESSION}");
    let patch = format!("PATCH {session}");
    let world = live_world(
        RENAME_SESSION,
        vec![
            vec![
                at(
                    &format!("GET {session}"),
                    recorded("same-session-symlinked-cwd", 25),
                ),
                at("GET /api/mcp", recorded("saved-permissions-and-mcp", 82)),
                at(&patch, recorded("same-session-symlinked-cwd", 56)),
            ],
            vec![at(
                &format!("GET {session}"),
                recorded("same-session-symlinked-cwd", 59),
            )],
        ],
        &[&patch],
    )
    .await;
    world.send("hello").await;
    world.until(|s| s.session.mcp_servers.len() == 1).await;
    assert_eq!(world.snapshot().await.session.title, None);

    // when
    let renamed = world
        .act(ConversationAction::Rename {
            title: "Renamed by server".into(),
        })
        .await;

    // then
    assert!(ok(&renamed), "{renamed:?}");
    let sent = world.seen("PATCH", &session);
    let body: serde_json::Value = serde_json::from_str(&sent[0].body).unwrap();
    assert_eq!(body["title"], "Renamed by server");
    world
        .until(|s| s.session.title.as_deref() == Some("Renamed by server"))
        .await;
}

#[tokio::test]
async fn given_the_live_stats_reply_should_report_its_totals_for_the_sessions_project() {
    // given: OC-J. The capture asked for `tools=summary`; the route asks for
    // `tools=detail`, whose shape no capture has, so the summary reply
    // stands in for it here.
    let world = live_world(
        REVERT_SESSION,
        vec![
            [
                revert_session_phase(),
                vec![at(
                    "GET /api/experimental/session/stats",
                    recorded("revert-undo-redo", 118),
                )],
            ]
            .concat(),
        ],
        &[],
    )
    .await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;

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
    assert_eq!(stats.tools.len(), 1);
    assert_eq!(stats.tools[0].calls, 32_052);
    assert_eq!(stats.tools[0].failures, Some(407));
    let asked = world.seen("GET", "/api/experimental/session/stats");
    assert_eq!(
        asked[0].path,
        "/api/experimental/session/stats?tools=detail&project=060e38619cdf2d0ef08f6b86483baf21e765cd26"
    );
}

#[tokio::test]
async fn given_the_live_mcp_replies_should_reconnect_the_server_and_re_read_its_status() {
    // given: OC-K, the MCP list, the `204` the connect got, and the list after
    let connect = "POST /api/experimental/mcp/linear-test/connect";
    let world = live_world(
        REVERT_SESSION,
        vec![
            [
                revert_session_phase(),
                vec![
                    at("GET /api/mcp", recorded("saved-permissions-and-mcp", 82)),
                    at(connect, recorded("saved-permissions-and-mcp", 95)),
                ],
            ]
            .concat(),
            vec![at(
                "GET /api/mcp",
                recorded("saved-permissions-and-mcp", 98),
            )],
        ],
        &[connect],
    )
    .await;
    world.send("hello").await;
    world.until(|s| s.session.mcp_servers.len() == 1).await;
    let lists_before = world.seen("GET", "/api/mcp").len();

    // when
    let reconnected = world
        .act(ConversationAction::McpReconnect {
            server: "linear-test".into(),
        })
        .await;
    let unknown = world
        .act(ConversationAction::McpReconnect {
            server: "nope".into(),
        })
        .await;

    // then: connected in the chat's directory, then re-read
    assert!(ok(&reconnected), "{reconnected:?}");
    let sent = world.seen("POST", "/api/experimental/mcp/linear-test/connect");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].path.contains("location%5Bdirectory%5D="),
        "{}",
        sent[0].path
    );
    assert!(world.seen("GET", "/api/mcp").len() >= lists_before + 2);
    assert_eq!(
        world.snapshot().await.session.mcp_servers[0].status,
        McpServerStatus::NeedsAuth
    );
    // a server OpenCode does not list is refused before any connect
    assert_eq!(code(&unknown), "INVALID_STATE", "{unknown:?}");
    assert_eq!(world.seen("POST", "/api/experimental/mcp/").len(), 1);
}

#[tokio::test]
async fn given_the_live_oauth_replies_should_start_the_sign_in_and_hand_back_its_url() {
    // given: OC-K sign-in, the integrations and the attempt OpenCode started
    let integration = "/api/integration/mcp_233313f27f316cca/connect/oauth";
    let world = live_world(
        REVERT_SESSION,
        vec![
            [
                revert_session_phase(),
                vec![
                    at("GET /api/integration", recorded("revert-undo-redo", 124)),
                    at(
                        &format!("POST {integration}"),
                        recorded("saved-permissions-and-mcp", 86),
                    ),
                    at(
                        &format!("GET {integration}/con_24eb2003a001gUcb0aQ1cbjEAO"),
                        recorded("saved-permissions-and-mcp", 88),
                    ),
                ],
            ]
            .concat(),
        ],
        &[],
    )
    .await;
    world.send("hello").await;
    world.until(|s| s.session.mcp_servers.len() == 1).await;

    // when
    let reply = world
        .act(ConversationAction::McpAuthenticate {
            server: "linear-test".into(),
        })
        .await;

    // then: the URL OpenCode gave, its method chosen from the integration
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
    let started = world.seen("POST", integration);
    let body: serde_json::Value = serde_json::from_str(&started[0].body).unwrap();
    assert_eq!(body["methodID"], "mcp_233313f27f316cca");
    world
        .until(|s| {
            notices(s)
                .iter()
                .any(|n| n.starts_with("Signing in to linear-test:"))
        })
        .await;
}

#[tokio::test]
async fn given_the_live_saved_permission_replies_should_list_the_rule_and_revoke_it() {
    // given: OC-L, the rule "always" saved, the `204` the revoke got, and the
    // empty list after
    let revoke = "DELETE /api/permission/saved/psv_24eb0cada001Rqiyq5lxYo062M";
    let world = live_world(
        REVERT_SESSION,
        vec![
            [
                revert_session_phase(),
                vec![
                    at(
                        "GET /api/permission/saved",
                        recorded("saved-permissions-and-mcp", 33),
                    ),
                    at(revoke, recorded("saved-permissions-and-mcp", 57)),
                ],
            ]
            .concat(),
            vec![at(
                "GET /api/permission/saved",
                recorded("saved-permissions-and-mcp", 59),
            )],
        ],
        &[revoke],
    )
    .await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;

    // when
    let listed = world.act(ConversationAction::SavedPermissions).await;
    let revoked = world
        .act(ConversationAction::RevokePermission {
            id: "psv_24eb0cada001Rqiyq5lxYo062M".into(),
        })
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
    assert_eq!(rules[0].id, "psv_24eb0cada001Rqiyq5lxYo062M");
    assert_eq!(rules[0].pattern, "echo *");
    assert_eq!(rules[0].action, PermissionAction::Allow);
    assert!(ok(&revoked), "{revoked:?}");
    assert!(
        matches!(&after, Response::ConversationActionResult {
            result: ActionResult::SavedPermissions { rules }, ..
        } if rules.is_empty()),
        "{after:?}"
    );
    assert_eq!(
        world
            .seen(
                "GET",
                "/api/permission/saved?projectID=060e38619cdf2d0ef08f6b86483baf21e765cd26"
            )
            .len(),
        2
    );
}
