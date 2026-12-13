//! Host-only preview text for pending attention requests (the question an agent
//! asked, or the command it wants to run). Previews never enter the wire
//! snapshot: push delivery seals them to each device before they leave the host.
use pu_core::signals::AttentionKind;
use serde_json::Value;
use std::collections::VecDeque;

/// Longest preview kept, in characters. Push alerts show about four lines.
pub(crate) const MAX_PREVIEW_CHARS: usize = 240;
/// Previews kept per launch; older ones are dropped first.
const CAPACITY: usize = 64;
/// How long an unkeyed preview may stand in for the launch's next request of
/// the same kind. Hooks that carry no request id arrive just before the
/// observer reports the request.
const UNKEYED_MS: i64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Captured {
    pub kind: AttentionKind,
    pub request_id: Option<String>,
    pub text: String,
}

/// The preview a native payload carries, if it announces a request.
pub(crate) fn extract(tool: &str, payload: &Value) -> Option<Captured> {
    let hook = payload["hook_event_name"].as_str().unwrap_or("");
    let tool_use = payload["tool_use_id"].as_str().map(str::to_owned);
    let (kind, request_id, text) = match (tool, hook) {
        ("claude", "PreToolUse") if payload["tool_name"] == "AskUserQuestion" => (
            AttentionKind::Question,
            tool_use,
            questions(&payload["tool_input"]["questions"])?,
        ),
        ("claude", "Elicitation") => (
            AttentionKind::Question,
            tool_use,
            first_text(payload, &["/message", "/prompt", "/title"])?,
        ),
        ("claude" | "codex", "PermissionRequest") => {
            (AttentionKind::Permission, tool_use, tool_request(payload)?)
        }
        ("gemini", "Notification") if payload["notification_type"] == "ToolPermission" => {
            let kind = if payload["details"]["type"] == "ask_user" {
                AttentionKind::Question
            } else {
                AttentionKind::Permission
            };
            let text = first_text(
                payload,
                &[
                    "/message",
                    "/details/title",
                    "/details/command",
                    "/details/prompt",
                ],
            )?;
            (kind, tool_use, text)
        }
        ("opencode", _) => {
            let data = &payload["data"];
            match payload["type"].as_str()? {
                "permission.asked" => {
                    let text = first_text(data, &["/title", "/metadata/command", "/message"])
                        .or_else(|| permission_patterns(data))?;
                    (
                        AttentionKind::Permission,
                        data["id"].as_str().map(str::to_owned),
                        text,
                    )
                }
                "form.created" => {
                    let form = &data["form"];
                    let text = first_text(
                        form,
                        &[
                            "/title",
                            "/message",
                            "/fields/0/label",
                            "/fields/0/question",
                        ],
                    )
                    .or_else(|| questions(&form["questions"]))?;
                    (
                        AttentionKind::Question,
                        form["id"].as_str().map(str::to_owned),
                        text,
                    )
                }
                _ => return None,
            }
        }
        ("pi", _) if payload["type"] == "ui_prompt_start" => (
            AttentionKind::Question,
            payload["request_id"].as_str().map(str::to_owned),
            first_text(payload, &["/title", "/message", "/prompt", "/placeholder"])?,
        ),
        _ => return None,
    };
    Some(Captured {
        kind,
        request_id,
        text,
    })
}

/// "Bash: npm test" for a tool permission, from the most telling input field.
fn tool_request(payload: &Value) -> Option<String> {
    let name = payload["tool_name"]
        .as_str()
        .map(clean)
        .filter(|s| !s.is_empty());
    let detail = first_text(
        &payload["tool_input"],
        &[
            "/command",
            "/file_path",
            "/path",
            "/url",
            "/pattern",
            "/description",
            "/prompt",
        ],
    );
    match (name, detail) {
        (Some(name), Some(detail)) => Some(bounded(&format!("{name}: {detail}"))),
        (Some(name), None) => Some(bounded(&name)),
        (None, detail) => detail,
    }
}

fn permission_patterns(data: &Value) -> Option<String> {
    let permission = data["permission"].as_str().map(clean)?;
    let patterns: Vec<String> = data["patterns"]
        .as_array()
        .map(|p| p.iter().filter_map(Value::as_str).map(clean).collect())
        .unwrap_or_default();
    Some(bounded(&if patterns.is_empty() {
        permission
    } else {
        format!("{permission}: {}", patterns.join(", "))
    }))
}

/// The first question, noting how many more follow.
fn questions(list: &Value) -> Option<String> {
    let list = list.as_array()?;
    let first = list.iter().find_map(|q| {
        first_text(q, &["/question", "/header", "/label"])
            .or_else(|| q.as_str().map(clean).filter(|s| !s.is_empty()))
    })?;
    Some(match list.len() {
        0 | 1 => first,
        n => bounded(&format!("{first} (+{} more)", n - 1)),
    })
}

fn first_text(value: &Value, pointers: &[&str]) -> Option<String> {
    pointers.iter().find_map(|p| {
        value
            .pointer(p)
            .and_then(Value::as_str)
            .map(bounded)
            .filter(|s| !s.is_empty())
    })
}

/// Control characters removed and whitespace collapsed to single spaces.
fn clean(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Cleaned and cut to [`MAX_PREVIEW_CHARS`], ending in an ellipsis when cut.
pub(crate) fn bounded(text: &str) -> String {
    let cleaned = clean(text);
    if cleaned.chars().count() <= MAX_PREVIEW_CHARS {
        return cleaned;
    }
    let mut cut: String = cleaned.chars().take(MAX_PREVIEW_CHARS - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

struct Entry {
    captured: Captured,
    at_ms: i64,
}

/// Bounded per-launch store of captured previews.
#[derive(Default)]
pub(crate) struct Previews {
    entries: VecDeque<Entry>,
}

impl Previews {
    pub fn insert(&mut self, captured: Captured, now_ms: i64) {
        if let Some(id) = &captured.request_id {
            self.entries
                .retain(|e| e.captured.request_id.as_ref() != Some(id));
        }
        if self.entries.len() >= CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(Entry {
            captured,
            at_ms: now_ms,
        });
    }

    /// The preview for this request: by its id, otherwise the newest recent
    /// unkeyed preview of the same kind.
    pub fn get(&self, request_id: &str, kind: AttentionKind, now_ms: i64) -> Option<String> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.captured.request_id.as_deref() == Some(request_id))
            .or_else(|| {
                self.entries.iter().rev().find(|e| {
                    e.captured.request_id.is_none()
                        && e.captured.kind == kind
                        && (0..UNKEYED_MS).contains(&(now_ms - e.at_ms))
                })
            })
            .map(|e| e.captured.text.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn given_claude_ask_user_question_should_keep_the_first_question_and_count_the_rest() {
        let payload = json!({
            "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_use_id": "toolu_1",
            "tool_input": {"questions": [
                {"question": "Which database\nshould we use?", "header": "DB"},
                {"question": "Deploy now?"}
            ]}
        });
        assert_eq!(
            extract("claude", &payload),
            Some(Captured {
                kind: AttentionKind::Question,
                request_id: Some("toolu_1".into()),
                text: "Which database should we use? (+1 more)".into(),
            })
        );
    }

    #[test]
    fn given_a_permission_request_should_name_the_tool_and_its_command() {
        let payload = json!({
            "hook_event_name": "PermissionRequest", "tool_name": "Bash",
            "tool_input": {"command": "npm\ttest", "description": "Run tests"}
        });
        let captured = extract("claude", &payload).unwrap();
        assert_eq!(captured.kind, AttentionKind::Permission);
        assert_eq!(captured.request_id, None);
        assert_eq!(captured.text, "Bash: npm test");
        assert_eq!(extract("codex", &payload).unwrap().text, "Bash: npm test");
    }

    #[test]
    fn given_opencode_and_pi_requests_should_capture_their_text_and_ids() {
        let permission = json!({"type": "permission.asked",
            "data": {"id": "per_1", "permission": "bash", "patterns": ["git push", "rm -rf build"]}});
        assert_eq!(
            extract("opencode", &permission).unwrap(),
            Captured {
                kind: AttentionKind::Permission,
                request_id: Some("per_1".into()),
                text: "bash: git push, rm -rf build".into(),
            }
        );
        let form = json!({"type": "form.created",
            "data": {"form": {"id": "form_1", "title": "Pick a name"}}});
        assert_eq!(extract("opencode", &form).unwrap().text, "Pick a name");
        let pi = json!({"type": "ui_prompt_start", "kind": "confirm", "request_id": "r1", "title": "Overwrite file?"});
        assert_eq!(
            extract("pi", &pi).unwrap().request_id.as_deref(),
            Some("r1")
        );
    }

    #[test]
    fn given_payloads_without_a_request_should_capture_nothing() {
        for (tool, payload) in [
            ("claude", json!({"hook_event_name": "Stop"})),
            (
                "claude",
                json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"}),
            ),
            (
                "claude",
                json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {}}),
            ),
            ("opencode", json!({"type": "session.execution.started"})),
            ("pi", json!({"type": "ui_prompt_start", "title": "   "})),
        ] {
            assert_eq!(extract(tool, &payload), None, "{payload}");
        }
    }

    #[test]
    fn given_long_text_should_cut_it_at_a_char_boundary_with_an_ellipsis() {
        let text = "é".repeat(500);
        let cut = bounded(&text);
        assert_eq!(cut.chars().count(), MAX_PREVIEW_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(bounded("a\u{0}b\u{1b}[31m  c"), "a b [31m c");
    }

    #[test]
    fn given_keyed_and_unkeyed_previews_should_match_by_id_then_recent_kind() {
        let mut previews = Previews::default();
        let captured = |kind, id: Option<&str>, text: &str| Captured {
            kind,
            request_id: id.map(str::to_owned),
            text: text.into(),
        };
        previews.insert(
            captured(AttentionKind::Question, Some("q1"), "Which one?"),
            0,
        );
        previews.insert(captured(AttentionKind::Permission, None, "Bash: ls"), 1_000);
        assert_eq!(
            previews
                .get("q1", AttentionKind::Question, 50_000)
                .as_deref(),
            Some("Which one?")
        );
        assert_eq!(
            previews
                .get("other", AttentionKind::Permission, 2_000)
                .as_deref(),
            Some("Bash: ls")
        );
        assert_eq!(
            previews.get("other", AttentionKind::Permission, 40_000),
            None
        );
        assert_eq!(previews.get("other", AttentionKind::Question, 2_000), None);
        previews.insert(
            captured(AttentionKind::Question, Some("q1"), "Changed?"),
            3_000,
        );
        assert_eq!(
            previews
                .get("q1", AttentionKind::Question, 3_000)
                .as_deref(),
            Some("Changed?")
        );
        for n in 0..100 {
            previews.insert(
                captured(AttentionKind::Question, Some(&n.to_string()), "x"),
                4_000,
            );
        }
        assert_eq!(previews.entries.len(), CAPACITY);
        assert_eq!(previews.get("q1", AttentionKind::Question, 4_000), None);
    }
}
