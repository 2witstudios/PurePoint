//! The OpenCode server-API sidecar's pure layer against the live captures in
//! `tests/fixtures/conversation/live/opencode-server/` (opencode 2.1.3).

use serde_json::{Value, json};

use super::*;

const SAME_SESSION: &str = include_str!(
    "../tests/fixtures/conversation/live/opencode-server/same-session-symlinked-cwd.ndjson"
);
const REVERT: &str =
    include_str!("../tests/fixtures/conversation/live/opencode-server/revert-undo-redo.ndjson");
const PERMS_MCP: &str = include_str!(
    "../tests/fixtures/conversation/live/opencode-server/saved-permissions-and-mcp.ndjson"
);
const BUSY: &str =
    include_str!("../tests/fixtures/conversation/live/opencode-server/busy-turn.ndjson");

/// Every `(request, response)` pair a capture recorded, in order.
fn exchanges(capture: &str) -> Vec<(Value, Value)> {
    let lines: Vec<Value> = capture
        .lines()
        .map(|l| serde_json::from_str(l).expect("capture line is JSON"))
        .collect();
    let mut out = Vec::new();
    for pair in lines.windows(2) {
        if let (Some(req), Some(resp)) = (pair[0].get("http"), pair[1].get("http"))
            && pair[0]["dir"] == "out"
            && pair[1]["dir"] == "in"
        {
            out.push((req.clone(), resp.clone()));
        }
    }
    out
}

/// The response body of the `nth` captured request whose method and path
/// match.
fn response(capture: &str, method: &str, path_has: &str, nth: usize) -> Value {
    exchanges(capture)
        .into_iter()
        .filter(|(req, _)| {
            let path = req["path"].as_str().unwrap();
            req["method"] == method
                && path.contains(path_has)
                // `/api/session/ses_` means the session itself, not its sub-routes
                && !(path_has.ends_with("ses_") && path.matches('/').count() > 3)
        })
        .nth(nth)
        .unwrap_or_else(|| panic!("no {method} {path_has} #{nth} in capture"))
        .1["body"]
        .clone()
}

/// Every SSE `data` object a capture recorded.
fn sse_events(capture: &str) -> Vec<Value> {
    capture
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter_map(|l| l.get("sse").and_then(|s| s.get("data")).cloned())
        .filter(Value::is_object)
        .collect()
}

// ---- launch and auth

#[test]
fn given_the_stdio_readiness_line_should_return_the_loopback_url() {
    // given
    let line = r#"{"url":"http://127.0.0.1:63128"}"#;

    // then
    assert_eq!(
        parse_announcement(line).as_deref(),
        Some("http://127.0.0.1:63128")
    );
}

#[test]
fn given_a_non_loopback_or_garbage_announcement_should_refuse_it() {
    assert_eq!(parse_announcement(r#"{"url":"http://0.0.0.0:4096"}"#), None);
    assert_eq!(
        parse_announcement(r#"{"url":"http://192.168.1.4:4096"}"#),
        None
    );
    assert_eq!(
        parse_announcement("server listening on http://127.0.0.1:1"),
        None
    );
}

#[test]
fn given_a_password_should_build_basic_auth_for_the_opencode_user() {
    // base64("opencode:pw") = b3BlbmNvZGU6cHc=
    assert_eq!(basic_auth("pw"), "Basic b3BlbmNvZGU6cHc=");
}

#[test]
fn given_two_new_passwords_should_be_long_url_safe_and_distinct() {
    let (a, b) = (new_password(), new_password());
    assert_eq!(a.len(), 43);
    assert!(
        a.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    );
    assert_ne!(a, b);
}

#[test]
fn given_launch_args_should_bind_loopback_on_a_random_port_over_stdio() {
    assert_eq!(launch_args(), ["serve", "--stdio", "--port", "0"]);
}

// ---- requests

#[test]
fn given_each_operation_should_build_the_captured_method_path_and_body() {
    let loc = "/work";
    let cases: Vec<(Request, &str, &str, Option<Value>)> = vec![
        (Request::info(), "GET", "/api/info", None),
        (Request::session("ses_1"), "GET", "/api/session/ses_1", None),
        (
            Request::messages("ses_1"),
            "GET",
            "/api/session/ses_1/message",
            None,
        ),
        (
            Request::revert_stage("ses_1", "msg_2", true),
            "POST",
            "/api/session/ses_1/revert/stage",
            Some(json!({"messageID": "msg_2", "files": true})),
        ),
        (
            Request::revert_clear("ses_1"),
            "DELETE",
            "/api/session/ses_1/revert",
            None,
        ),
        (
            Request::revert_commit("ses_1"),
            "POST",
            "/api/session/ses_1/revert/commit",
            None,
        ),
        (
            Request::rename("ses_1", "New title"),
            "PATCH",
            "/api/session/ses_1",
            Some(json!({"title": "New title"})),
        ),
        (
            Request::stats(Some("proj")),
            "GET",
            "/api/experimental/session/stats?tools=detail&project=proj",
            None,
        ),
        (
            Request::stats(None),
            "GET",
            "/api/experimental/session/stats?tools=detail",
            None,
        ),
        (
            Request::mcp_list(loc),
            "GET",
            "/api/mcp?location%5Bdirectory%5D=%2Fwork",
            None,
        ),
        (
            Request::integrations(loc),
            "GET",
            "/api/integration?location%5Bdirectory%5D=%2Fwork",
            None,
        ),
        (
            Request::oauth_connect(loc, "mcp_1", "mcp_1"),
            "POST",
            "/api/integration/mcp_1/connect/oauth?location%5Bdirectory%5D=%2Fwork",
            Some(json!({"methodID": "mcp_1"})),
        ),
        (
            Request::oauth_status(loc, "mcp_1", "con_1"),
            "GET",
            "/api/integration/mcp_1/connect/oauth/con_1?location%5Bdirectory%5D=%2Fwork",
            None,
        ),
        (
            Request::oauth_complete(loc, "mcp_1", "con_1", "the-code"),
            "POST",
            "/api/integration/mcp_1/connect/oauth/con_1/complete?location%5Bdirectory%5D=%2Fwork",
            Some(json!({"code": "the-code"})),
        ),
        (
            Request::oauth_cancel(loc, "mcp_1", "con_1"),
            "DELETE",
            "/api/integration/mcp_1/connect/oauth/con_1?location%5Bdirectory%5D=%2Fwork",
            None,
        ),
        (
            Request::mcp_connect(loc, "linear test"),
            "POST",
            "/api/experimental/mcp/linear%20test/connect?location%5Bdirectory%5D=%2Fwork",
            None,
        ),
        (
            Request::mcp_disconnect(loc, "linear"),
            "POST",
            "/api/experimental/mcp/linear/disconnect?location%5Bdirectory%5D=%2Fwork",
            None,
        ),
        (
            Request::saved_permissions(Some("proj")),
            "GET",
            "/api/permission/saved?projectID=proj",
            None,
        ),
        (
            Request::saved_permissions(None),
            "GET",
            "/api/permission/saved",
            None,
        ),
        (
            Request::revoke_permission("psv_1"),
            "DELETE",
            "/api/permission/saved/psv_1",
            None,
        ),
        (Request::events(), "GET", "/api/event", None),
    ];
    for (request, method, path, body) in cases {
        assert_eq!(request.method.as_str(), method, "{path}");
        assert_eq!(request.path, path);
        assert_eq!(request.body, body, "{path}");
    }
}

#[test]
fn given_ids_with_reserved_characters_should_percent_encode_path_segments() {
    assert_eq!(Request::session("a/b?c").path, "/api/session/a%2Fb%3Fc");
}

#[test]
fn given_the_captured_requests_should_match_what_the_builders_produce() {
    // given: the live run's own revert, rename and permission requests
    let captured: Vec<(String, String, Option<Value>)> = [REVERT, PERMS_MCP, SAME_SESSION]
        .iter()
        .flat_map(|c| exchanges(c))
        .map(|(req, _)| {
            (
                req["method"].as_str().unwrap().to_owned(),
                req["path"].as_str().unwrap().to_owned(),
                req.get("body").cloned(),
            )
        })
        .collect();
    let staged = captured
        .iter()
        .find(|(m, p, _)| m == "POST" && p.ends_with("/revert/stage"))
        .unwrap();
    let session = staged.1.split('/').nth(3).unwrap();
    let message = staged.2.as_ref().unwrap()["messageID"].as_str().unwrap();

    // then
    let built = Request::revert_stage(session, message, true);
    assert_eq!(
        (
            built.method.as_str(),
            built.path.as_str(),
            built.body.as_ref()
        ),
        (staged.0.as_str(), staged.1.as_str(), staged.2.as_ref())
    );
    let renamed = captured.iter().find(|(m, _, _)| m == "PATCH").unwrap();
    let built = Request::rename(renamed.1.rsplit('/').next().unwrap(), "Renamed by server");
    assert_eq!(
        (built.path.as_str(), built.body.as_ref()),
        (renamed.1.as_str(), renamed.2.as_ref())
    );
}

// ---- responses

#[test]
fn given_a_session_with_a_staged_revert_should_read_title_boundary_files_and_usage() {
    // given: GET session right after "undo last turn" in the capture
    let body = response(REVERT, "GET", "/api/session/ses_", 0);

    // when
    let state = SessionState::parse(&body).unwrap();

    // then
    assert_eq!(state.title.as_deref(), Some("Create c.txt and b.txt"));
    let revert = state.revert.expect("a staged boundary");
    assert!(revert.message_id.starts_with("msg_"));
    assert_eq!(revert.files.len(), 1);
    assert_eq!(revert.files[0].file, "b.txt");
    assert_eq!(revert.files[0].status, FileRevertStatus::Modified);
    assert!(state.tokens.input > 0);
    assert!(state.cost > 0.0);
    assert!(state.project_id.is_some());
}

#[test]
fn given_a_session_without_a_boundary_should_have_no_revert() {
    let body = response(REVERT, "GET", "/api/session/ses_", 1);
    assert_eq!(SessionState::parse(&body).unwrap().revert, None);
}

#[test]
fn given_a_fresh_untitled_session_should_have_no_title() {
    let body = response(SAME_SESSION, "GET", "/api/session/ses_", 0);
    assert_eq!(SessionState::parse(&body).unwrap().title, None);
}

#[test]
fn given_the_message_list_newest_first_should_return_user_messages_oldest_first() {
    // given
    let body = response(REVERT, "GET", "/message", 0);

    // when
    let users = user_messages(&body);

    // then
    assert_eq!(users.len(), 2);
    assert!(users[0] < users[1], "ids are time-ordered: {users:?}");
}

#[test]
fn given_a_stage_response_should_read_what_was_restored() {
    // given: "undo one more" deleted both files
    let body = response(REVERT, "POST", "/revert/stage", 1);

    // when
    let revert = RevertState::parse_response(&body).unwrap();

    // then
    let files: Vec<_> = revert
        .files
        .iter()
        .map(|f| (f.file.as_str(), f.status))
        .collect();
    assert_eq!(
        files,
        [
            ("b.txt", FileRevertStatus::Deleted),
            ("c.txt", FileRevertStatus::Deleted)
        ]
    );
}

#[test]
fn given_the_mcp_list_should_read_needs_auth_and_its_integration() {
    // given
    let body = response(PERMS_MCP, "GET", "/api/mcp", 0);

    // when
    let servers = McpServer::parse_list(&body);

    // then
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "linear-test");
    assert_eq!(
        servers[0].integration_id.as_deref(),
        Some("mcp_233313f27f316cca")
    );
    assert!(
        matches!(&servers[0].status, McpStatus::NeedsAuth(m) if m.contains("requires a login"))
    );
}

#[test]
fn given_each_mcp_status_should_map_it() {
    let parse = |v: Value| McpStatus::parse(&v);
    assert_eq!(parse(json!({"status": "connected"})), McpStatus::Connected);
    assert_eq!(parse(json!({"status": "pending"})), McpStatus::Pending);
    assert_eq!(parse(json!({"status": "disabled"})), McpStatus::Disabled);
    assert_eq!(
        parse(json!({"status": "failed", "error": "boom"})),
        McpStatus::Failed("boom".into())
    );
    assert_eq!(
        parse(json!({"status": "brand-new"})),
        McpStatus::Unknown("brand-new".into())
    );
}

#[test]
fn given_the_integration_list_should_find_the_mcp_oauth_method() {
    let body = response(REVERT, "GET", "/api/integration", 0);
    assert_eq!(
        oauth_method(&body, "mcp_233313f27f316cca").as_deref(),
        Some("mcp_233313f27f316cca")
    );
    assert_eq!(oauth_method(&body, "302ai"), None, "key-only integration");
}

#[test]
fn given_an_oauth_start_should_read_the_url_mode_and_attempt() {
    // given
    let body = response(PERMS_MCP, "POST", "/connect/oauth", 0);

    // when
    let attempt = OAuthAttempt::parse(&body).unwrap();

    // then
    assert!(attempt.attempt_id.starts_with("con_"));
    assert!(attempt.url.starts_with("https://mcp.linear.app/authorize?"));
    assert_eq!(attempt.mode, OAuthMode::Auto);
    assert!(attempt.instructions.contains("browser"));
    assert!(attempt.expires_at_ms > 0);
}

#[test]
fn given_oauth_statuses_should_map_each() {
    let body = response(PERMS_MCP, "GET", "/connect/oauth/con_", 0);
    assert_eq!(OAuthStatus::parse(&body), Some(OAuthStatus::Pending));
    let t = json!({"created": 1, "expires": 2});
    assert_eq!(
        OAuthStatus::parse(&json!({"data": {"status": "complete", "time": t}})),
        Some(OAuthStatus::Complete)
    );
    assert_eq!(
        OAuthStatus::parse(&json!({"data": {"status": "failed", "message": "denied", "time": t}})),
        Some(OAuthStatus::Failed("denied".into()))
    );
    assert_eq!(
        OAuthStatus::parse(&json!({"data": {"status": "expired", "time": t}})),
        Some(OAuthStatus::Expired)
    );
}

#[test]
fn given_saved_permissions_should_read_action_and_pattern() {
    // given: after an ACP "always" for `echo hi > c.txt`
    let body = response(PERMS_MCP, "GET", "/api/permission/saved", 0);

    // when
    let saved = SavedPermission::parse_list(&body);

    // then
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].action, "shell");
    assert_eq!(saved[0].resource, "echo *");
    assert!(saved[0].id.starts_with("psv_"));
    assert!(saved[0].created_ms > 0);
    // and the list after the revoke is empty
    let after = response(PERMS_MCP, "GET", "/api/permission/saved", 1);
    assert!(SavedPermission::parse_list(&after).is_empty());
}

#[test]
fn given_stats_should_read_totals_and_tool_reliability() {
    // given
    let body = response(REVERT, "GET", "/session/stats", 0);

    // when
    let stats = Stats::parse(&body).unwrap();

    // then
    assert!(stats.sessions > 0);
    assert!(stats.prompts > 0);
    assert!(stats.tokens.output > 0);
    assert!(stats.cost > 0.0);
    let tools = stats.tools.expect("summary mode");
    assert!(tools.calls >= tools.succeeded + tools.failed);
    assert_eq!(stats.models.len(), 2);
    assert!(stats.models[0].model.contains('/'));
}

#[test]
fn given_an_error_body_should_read_its_tag_and_message() {
    let body =
        json!({"_tag": "SessionBusyError", "sessionID": "ses_1", "message": "Session is busy"});
    assert_eq!(
        ApiError::parse(409, &body),
        ApiError {
            status: 409,
            tag: Some("SessionBusyError".into()),
            message: "Session is busy".into()
        }
    );
    let plain = ApiError::parse(500, &Value::String("oops".into()));
    assert_eq!(plain.tag, None);
    assert_eq!(plain.message, "HTTP 500: oops");
    assert!(ApiError::parse(503, &json!({"_tag": "ServiceUnavailableError", "message": "Location plugins did not finish activating"})).retryable());
    assert!(
        !ApiError::parse(
            404,
            &json!({"_tag": "MessageNotFoundError", "message": "x"})
        )
        .retryable()
    );
}

// ---- events

#[test]
fn given_sse_bytes_split_anywhere_should_decode_whole_events() {
    // given
    let stream = "data: heartbeat\n\ndata: {\"id\":\"evt_1\",\"type\":\"session.renamed\",\"data\":{\"sessionID\":\"ses_1\",\"title\":\"T\"}}\n\n: comment\n\nevent: x\ndata: {\"type\":\"mcp.status.changed\",\r\ndata: \"data\":{\"server\":\"s\"}}\r\n\r\n";
    let mut decoder = SseDecoder::default();
    let mut events = Vec::new();

    // when: fed one byte at a time
    for b in stream.as_bytes() {
        events.extend(decoder.push(std::slice::from_ref(b)));
    }

    // then
    assert_eq!(
        events,
        [
            ServerEvent::Renamed {
                session_id: "ses_1".into(),
                title: "T".into()
            },
            ServerEvent::McpStatusChanged { server: "s".into() },
        ]
    );
}

#[test]
fn given_the_captured_event_stream_should_classify_every_session_event() {
    // given
    let events: Vec<ServerEvent> = [SAME_SESSION, REVERT, PERMS_MCP, BUSY]
        .iter()
        .flat_map(|c| sse_events(c))
        .map(|d| ServerEvent::classify(&d))
        .collect();

    // then
    assert!(events.contains(&ServerEvent::Connected));
    assert!(
        events.iter().any(
            |e| matches!(e, ServerEvent::Renamed { title, .. } if title == "Renamed by server")
        )
    );
    assert!(events.iter().any(|e| matches!(e, ServerEvent::RevertStaged { message_id, .. } if message_id.starts_with("msg_"))));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::RevertCleared { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::RevertCommitted { .. }))
    );
    assert!(
        events.iter().any(
            |e| matches!(e, ServerEvent::McpStatusChanged { server } if server == "linear-test")
        )
    );
    assert!(events.contains(&ServerEvent::IntegrationUpdated));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::ExecutionStarted { .. }))
    );
    // location-level refreshes stay visible, not dropped
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::Other(t) if t == "vcs.branch.updated"))
    );
}

// ---- undo/redo boundary

#[test]
fn given_no_boundary_should_undo_to_the_last_prompt_and_have_nothing_to_redo() {
    let users = ids(&["m1", "m2", "m3"]);
    assert_eq!(undo_target(&users, None), Some("m3".into()));
    assert_eq!(redo_step(&users, None), None);
}

#[test]
fn given_a_boundary_should_undo_further_back_and_redo_forward() {
    let users = ids(&["m1", "m2", "m3"]);
    assert_eq!(undo_target(&users, Some("m2")), Some("m1".into()));
    assert_eq!(
        undo_target(&users, Some("m1")),
        None,
        "nothing before the first prompt"
    );
    assert_eq!(
        redo_step(&users, Some("m1")),
        Some(RedoStep::Stage("m2".into()))
    );
    assert_eq!(redo_step(&users, Some("m3")), Some(RedoStep::Clear));
}

#[test]
fn given_an_empty_session_should_have_nothing_to_undo() {
    assert_eq!(undo_target(&[], None), None);
}

#[test]
fn given_a_boundary_not_among_the_prompts_should_redo_by_clearing() {
    // a boundary the list no longer has (e.g. a fork) is still a staged revert
    let users = ids(&["m1"]);
    assert_eq!(redo_step(&users, Some("gone")), Some(RedoStep::Clear));
    assert_eq!(undo_target(&users, Some("gone")), Some("m1".into()));
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

// ---- contract mapping

use crate::conversation as contract;

#[test]
fn given_the_message_list_should_return_user_ids_with_text_oldest_first() {
    let body = response(REVERT, "GET", "/message", 0);
    let users = user_message_texts(&body);
    assert_eq!(users.len(), 2);
    assert!(
        users[0]
            .1
            .starts_with("Run exactly this shell command once")
    );
    assert!(users[1].1.starts_with("Overwrite b.txt"));
}

#[test]
fn given_a_short_prompt_inside_an_earlier_one_should_match_its_own_message() {
    // given: "yes" is contained in the earlier "fix the yes button".
    let items = pairs(&[("i1", "fix the yes button"), ("i2", "yes")]);
    let native = pairs(&[("m1", "fix the yes button"), ("m2", "yes")]);

    // then: undoing "yes" reverts only to "yes".
    assert_eq!(
        match_user_message(&items, "i2", &native).as_deref(),
        Some("m2")
    );
    assert_eq!(
        match_user_message(&items, "i1", &native).as_deref(),
        Some("m1")
    );
}

#[test]
fn given_transcript_prompts_should_find_the_same_prompt_in_opencode() {
    // given: the transcript's prompts and OpenCode's, where OpenCode's first
    // one carries the workspace note PurePoint prepends
    let items = pairs(&[("i1", "fix it"), ("i2", "again"), ("i3", "fix it")]);
    let native = pairs(&[
        ("m1", "<workspace>…</workspace>\nfix it"),
        ("m2", "again"),
        ("m3", "fix it"),
    ]);

    // then: matched by text and occurrence, not by position alone
    assert_eq!(
        match_user_message(&items, "i1", &native).as_deref(),
        Some("m1")
    );
    assert_eq!(
        match_user_message(&items, "i3", &native).as_deref(),
        Some("m3")
    );
    assert_eq!(
        match_user_message(&items, "i2", &native).as_deref(),
        Some("m2")
    );
    assert_eq!(match_user_message(&items, "nope", &native), None);
    // a prompt OpenCode never got (e.g. it was reverted and committed) has no match
    let short = pairs(&[("m1", "fix it")]);
    assert_eq!(match_user_message(&items, "i2", &short), None);
}

#[test]
fn given_the_undo_option_should_say_exactly_what_opencode_restores() {
    let option = undo_option();
    assert_eq!(option.id, UNDO_OPTION);
    assert!(option.restores_files && option.rewinds_conversation);
    assert_eq!(option.label, "Undo from here");
    assert_eq!(
        option.description,
        "Removes this message and everything after it from the OpenCode session, and puts back \
         the files OpenCode's own edits changed since then. Changes made outside OpenCode are \
         not touched. You can redo until you send the next message."
    );
    assert!(
        option
            .description
            .contains("Changes made outside OpenCode are not touched.")
    );
}

#[test]
fn given_stats_should_map_them_to_the_contract() {
    let stats = Stats::parse(&response(REVERT, "GET", "/session/stats", 0)).unwrap();
    let mapped = to_session_stats(&stats);
    assert_eq!(mapped.sessions, Some(stats.sessions));
    assert_eq!(mapped.messages, Some(stats.prompts));
    assert_eq!(mapped.days, Some(stats.active_days));
    assert_eq!(
        mapped.tokens.as_ref().unwrap().output_tokens,
        stats.tokens.output
    );
    assert_eq!(mapped.cost.as_ref().unwrap().currency, "USD");
    assert_eq!(mapped.models.len(), 2);
    let tools = &mapped.tools[0];
    assert_eq!(tools.name, "all tools");
    assert_eq!(tools.failures, Some(stats.tools.as_ref().unwrap().failed));
    assert!(mapped.period.unwrap().contains(" to "));
}

#[test]
fn given_saved_permissions_should_map_them_as_allow_rules() {
    let saved =
        SavedPermission::parse_list(&response(PERMS_MCP, "GET", "/api/permission/saved", 0));
    let rules = to_saved_permissions(&saved);
    assert_eq!(
        rules,
        [contract::SavedPermission {
            id: saved[0].id.clone(),
            permission: "shell".into(),
            pattern: "echo *".into(),
            action: contract::PermissionAction::Allow,
        }]
    );
}

#[test]
fn given_mcp_servers_should_map_their_status() {
    let servers = McpServer::parse_list(&response(PERMS_MCP, "GET", "/api/mcp", 0));
    assert_eq!(
        to_mcp_servers(&servers),
        [contract::McpServer {
            name: "linear-test".into(),
            status: contract::McpServerStatus::NeedsAuth
        }]
    );
}

#[test]
fn given_a_staged_revert_should_describe_what_came_back() {
    let revert =
        RevertState::parse_response(&response(REVERT, "POST", "/revert/stage", 1)).unwrap();
    assert_eq!(
        revert_notice(&revert, true),
        "Undone in OpenCode. Files restored: b.txt (deleted), c.txt (deleted). Redo brings them back until the next message."
    );
    let none = RevertState {
        message_id: "m".into(),
        files: vec![],
    };
    assert_eq!(
        revert_notice(&none, true),
        "Undone in OpenCode. No file changes to restore. Redo brings them back until the next message."
    );
    assert_eq!(
        revert_notice(&none, false),
        "Redone in OpenCode, up to the next undone message. No file changes to restore."
    );
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

#[test]
fn given_detailed_tool_stats_should_list_each_tool() {
    let body = json!({"data": {"range": {"from": 0, "to": 86_400_000}, "sessions": 1, "subagents": 0,
        "prompts": 2, "steps": 3, "tokens": {"input": 1, "output": 2, "reasoning": 0, "cache": {"read": 0, "write": 0}},
        "cost": 0.5, "tools": {"mode": "detail", "totals": {"calls": 5, "succeeded": 4, "failed": 1, "unfinished": 0},
        "usage": [{"name": "shell", "calls": 3, "succeeded": 2, "failed": 1, "unfinished": 0}, {"name": "read", "calls": 2, "succeeded": 2, "failed": 0, "unfinished": 0}]},
        "activeDays": 1, "streak": 1, "activity": [], "models": []}});
    let mapped = to_session_stats(&Stats::parse(&body).unwrap());
    assert_eq!(mapped.period.as_deref(), Some("1970-01-01 to 1970-01-02"));
    assert_eq!(
        mapped.tools,
        [
            contract::ToolUsage {
                name: "shell".into(),
                calls: 3,
                failures: Some(1)
            },
            contract::ToolUsage {
                name: "read".into(),
                calls: 2,
                failures: Some(0)
            },
        ]
    );
}

#[test]
fn given_a_driver_message_id_should_find_the_user_message_that_started_it() {
    // given: the captured session, oldest first (user, two replies, user, ...)
    let capture =
        include_str!("../tests/fixtures/conversation/live/opencode-server/revert-undo-redo.ndjson");
    let body = response(capture, "GET", "/message", 0);
    let users = user_message_texts(&body);

    // then: a user ID is itself; a reply maps to the prompt before it
    assert_eq!(
        user_message_for(&users, "msg_24eac1ffd001QtaUVbeWoXgos7").as_deref(),
        Some("msg_24eac1ffd001QtaUVbeWoXgos7")
    );
    assert_eq!(
        user_message_for(&users, "msg_24eac5167001VDTQKYdVTDv6TI").as_deref(),
        Some("msg_24eac1ffd001QtaUVbeWoXgos7")
    );
    assert_eq!(
        user_message_for(&users, "msg_24eac83dd001GwYimYUh9Rq40n").as_deref(),
        Some("msg_24eac6487001nlHblTRLQsTTab")
    );
    // a fork's suffixed copy, and an ID older than every prompt
    assert_eq!(
        user_message_for(&users, "msg_24eac6487001nlHblTRLQsTTab_5").as_deref(),
        Some("msg_24eac6487001nlHblTRLQsTTab")
    );
    assert_eq!(user_message_for(&users, "msg_0"), None);
}

#[test]
fn given_a_health_report_without_companions_should_keep_the_old_wire_shape() {
    use crate::protocol::Response;
    // given an older daemon's report
    let old: Response =
        serde_json::from_str(r#"{"type":"agent_health_report","agents":[]}"#).unwrap();

    // then it reads with no companions, and writes back without the field
    let Response::AgentHealthReport { companions, .. } = &old else {
        panic!("{old:?}");
    };
    assert!(companions.is_empty());
    assert_eq!(
        serde_json::to_string(&old).unwrap(),
        r#"{"type":"agent_health_report","agents":[]}"#
    );
}

/// The daemon-level capture of a live MCP OAuth sign-in (OC-K).
const MCP_OAUTH: &str =
    include_str!("../tests/fixtures/conversation/live/opencode-server/mcp-oauth-sign-in.ndjson");

fn oauth_lines() -> Vec<Value> {
    MCP_OAUTH
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn given_the_live_mcp_sign_in_should_go_from_needs_auth_to_connected_through_the_daemon() {
    use crate::conversation::{ActionResult, McpServer, McpServerStatus};
    use crate::protocol::Response;
    let lines = oauth_lines();
    let notes: Vec<&Value> = lines.iter().filter_map(|l| l.get("note")).collect();
    let servers = |note: &Value| -> Vec<McpServer> {
        serde_json::from_value(note["mcp_servers"].clone()).unwrap()
    };

    // given: the re-read shows the server waiting for sign-in
    let before = servers(
        notes
            .iter()
            .find(|n| n.get("mcp_servers").is_some())
            .unwrap(),
    );
    assert_eq!(before[0].name, "oauthdemo");
    assert!(
        matches!(before[0].status, McpServerStatus::NeedsAuth),
        "{before:?}"
    );

    // when: mcp_authenticate answers with the authorization URL (every daemon
    // reply in the capture reads as a protocol Response)
    let replies: Vec<Response> = lines
        .iter()
        .filter(|l| l["dir"] == "in")
        .map(|l| serde_json::from_value(l["ipc"].clone()).unwrap())
        .collect();
    let url = replies
        .iter()
        .find_map(|r| match r {
            Response::ConversationActionResult {
                result: ActionResult::AuthUrl { url },
                ..
            } => Some(url.clone()),
            _ => None,
        })
        .expect("an auth URL");
    assert!(
        url.starts_with("http://127.0.0.1:18765/authorize?"),
        "{url}"
    );
    assert!(url.contains("code_challenge_method=S256"), "{url}");
    // and the browser lands on the sidecar's own loopback callback
    let callback = notes
        .iter()
        .find_map(|n| n.get("authorize_redirects_to_loopback_callback"))
        .and_then(Value::as_str)
        .unwrap();
    assert!(callback.starts_with("http://127.0.0.1:"), "{callback}");

    // then: the authorization server issued a token the MCP server accepted
    let saw: Vec<&str> = notes
        .iter()
        .find_map(|n| n.get("oauth_server_saw"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for step in [
        "POST /mcp 401",
        "POST /register 201",
        "GET /authorize 302",
        "POST /token 200",
        "POST /mcp 200",
    ] {
        assert!(saw.contains(&step), "{step} missing from {saw:?}");
    }

    // and: the re-read shows it connected, with the route's notices
    let after = servers(
        notes
            .iter()
            .rfind(|n| n.get("mcp_servers").is_some())
            .unwrap(),
    );
    assert!(
        matches!(after[0].status, McpServerStatus::Connected),
        "{after:?}"
    );
    let said: Vec<&str> = notes
        .iter()
        .find_map(|n| n.get("notices"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(said[0].starts_with("Signing in to oauthdemo:"), "{said:?}");
    assert!(said.contains(&"Signed in to oauthdemo."), "{said:?}");

    // and: agent_health reported the sidecar on loopback, re-read, no error
    let companions = replies
        .iter()
        .find_map(|r| match r {
            Response::AgentHealthReport { companions, .. } => Some(companions.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(companions.len(), 1);
    assert!(companions[0].running && companions[0].loopback);
    assert!(companions[0].last_refresh_ms.is_some());
    assert_eq!(companions[0].last_error, None);
}

#[test]
fn given_server_events_should_concern_only_their_own_session_or_the_whole_location() {
    let renamed = |id: &str| ServerEvent::Renamed {
        session_id: id.into(),
        title: "t".into(),
    };
    // given events about this session, another session and the location
    assert!(renamed("ses_a").concerns("ses_a"));
    assert!(!renamed("ses_b").concerns("ses_a"));
    assert!(
        !ServerEvent::RevertStaged {
            session_id: "ses_b".into(),
            message_id: "msg_1".into()
        }
        .concerns("ses_a")
    );
    assert!(
        ServerEvent::ExecutionEnded {
            session_id: "ses_a".into()
        }
        .concerns("ses_a")
    );
    assert!(ServerEvent::Connected.concerns("ses_a"));
    assert!(ServerEvent::McpStatusChanged { server: "x".into() }.concerns("ses_a"));
    assert!(ServerEvent::IntegrationUpdated.concerns("ses_a"));
    // execution starts and unknown types never trigger a re-read
    assert!(
        !ServerEvent::ExecutionStarted {
            session_id: "ses_a".into()
        }
        .concerns("ses_a")
    );
    assert!(!ServerEvent::Other("x".into()).concerns("ses_a"));
}

#[test]
fn given_the_daemon_live_run_should_have_passed_every_server_action_through_pu() {
    // given: live_verify.py's evidence (real opencode 2.1.3 + pu-engine + pu CLI,
    // MOCK PROVIDER for the model)
    let capture = include_str!(
        "../tests/fixtures/conversation/live/opencode-server/daemon-live-verify.ndjson"
    );
    let lines: Vec<Value> = capture
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let step = |name: &str| {
        lines
            .iter()
            .find(|l| l["step"].as_str().is_some_and(|s| s.contains(name)))
            .unwrap_or_else(|| panic!("no step {name}"))
    };

    // then: labelled as a mock-provider run on 2.1.3, and every step passed
    assert!(
        lines[0]["note"]
            .as_str()
            .unwrap()
            .starts_with("MOCK PROVIDER")
    );
    assert_eq!(lines[0]["opencode"], "opencode v2.1.3");
    assert!(lines.len() > 15);
    for line in &lines[1..] {
        assert_eq!(line["result"], "PASS", "{line}");
    }
    // undo restores the file and hides the turn; redo brings both back
    assert_eq!(step("undo the last turn")["b.txt"], "one");
    assert_eq!(step("undo the last turn")["prompt_removed"], true);
    assert_eq!(step("redo restores")["b.txt"], "two");
    assert_eq!(step("redo restores")["all_items_back"], true);
    // step 1: OpenCode's own generated title, read back by the sidecar re-read
    assert_eq!(
        lines[1]["step"].as_str().map(|s| s.starts_with("spawn")),
        Some(true)
    );
    assert_eq!(lines[1]["title"], "Live sidecar check");
    // and the undo option as the daemon offered it, with what it leaves alone
    assert_eq!(lines[1]["rewind_options"][0]["id"], "undo");
    assert_eq!(
        lines[1]["rewind_options"][0]["description"],
        undo_option().description.as_str()
    );
    assert_eq!(step("rename")["title"], "Renamed through the daemon");
    // the saved rule is listed, revoked, and asked for again
    let saved = &step("saved_permissions lists")["saved_permissions"]["result"]["rules"];
    assert!(
        saved
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["pattern"] == "echo *")
    );
    assert_eq!(step("without asking")["asked"], 0);
    assert_eq!(step("asks again")["asked"], 1);
    // MCP sign-in completes through the daemon and the server reconnects
    let signed = step("mcp_authenticate");
    assert!(
        signed["mcp_servers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "oauthdemo" && s["status"] == "connected")
    );
    assert!(signed["notice"].as_str().unwrap().starts_with("Signed in"));
    // the sidecar shows in agent health on loopback, and stops with the agent
    let row = &step("agent_health")["companions"][0];
    assert_eq!(
        (row["running"].as_bool(), row["loopback"].as_bool()),
        (Some(true), Some(true))
    );
    assert_eq!(step("killing the agent")["sidecars_left_in_repo"], 0);
}

#[test]
fn given_the_live_detail_stats_frame_should_map_each_tool() {
    // given: the raw `stats?tools=detail` answer from the daemon live run
    let capture = include_str!(
        "../tests/fixtures/conversation/live/opencode-server/daemon-live-verify.ndjson"
    );
    let frame = capture
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find_map(|l| l.get("stats").filter(|s| s.get("data").is_some()).cloned())
        .unwrap();

    // when
    let mapped = to_session_stats(&Stats::parse(&frame).unwrap());

    // then
    let tools: Vec<(&str, u64, Option<u64>)> = mapped
        .tools
        .iter()
        .map(|t| (t.name.as_str(), t.calls, t.failures))
        .collect();
    assert_eq!(tools, [("shell", 3, Some(0)), ("write", 2, Some(0))]);
    assert_eq!(mapped.sessions, Some(1));
}
