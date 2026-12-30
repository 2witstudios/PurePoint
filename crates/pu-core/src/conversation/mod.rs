//! PurePoint's conversation interface and the CLI read projection.
//!
//! The protocol drivers and shared conversation contract come from BYO Agent Kit.
//! PurePoint hosts the processes and owns persistence.

#[cfg(test)]
mod claude_live_tests;
pub mod driver;
pub mod input;
#[cfg(test)]
mod replay;

pub use byo_agent_kit::conversation::{AGENTS, AgentInfo, acp, claude, codex, pi};
pub use byo_agent_kit::conversation::{
    Account, ActionReply, ActionResult, ActionToken, Activity, ActivityKind, Attachment,
    BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus, CONVERSATION_SCHEMA_VERSION,
    Capabilities, CodexSandbox, CommandKind, CompactionStats, CompactionTrigger, ContextCategory,
    Conversation, ConversationAction, Cost, Decision, Delivery, DeliveryState, Diagnostic,
    DiagnosticSeverity, Driver, DriverError, DriverKind, Effect, EffortOption, Event, FailureKind,
    FileChange, FileChangeKind, GateAnswer, GatedCall, Goal, GoalState, HookOutcome, HostMcpServer,
    Hunk, Item, ItemBody, ItemStatus, MAX_TRANSCRIPT_ITEMS, McpServer, McpServerStatus, McpServers,
    Mention, ModeOption, ModelOption, ModelUsage, NativeSession, NoticeLevel, OpenOptions,
    OptionKind, PermissionAction, PermissionMode, PlanEntry, PlanStatus, PreparedAttachment,
    Question, QuestionOption, QuestionOutcome, QueueState, QueuedMessage, RATE_LIMIT_WARNING_AT,
    RateLimit, RateLimitStatus, RateLimitWindow, RemoteControl, RequestKind, RequestOption,
    RequestStatus, ReviewTarget, RewindOption, RuntimeRequest, SavedPermission, SendIds, Sender,
    SenderSource, SessionCommand, SessionInfo, SessionInfoUpdate, SessionOrigin, SessionSetting,
    SessionStats, SettingApplies, SettingChoice, SettingKind, Snapshot, SteerOutcome,
    SubagentProgress, Thread, TokenCounts, ToolCategory, ToolGate, ToolUsage, Turn, TurnStatus,
    Usage, UserMessage, WebResult, most_constrained, version_parts,
};

/// The version of each agent that whole chats were last run against. The
/// other known agents have none: their chats follow their documentation. An older install may work; it is not known to.
pub fn tested_version(agent_type: &str) -> Option<&'static str> {
    match agent_type {
        "claude" => Some("2.1.332"),
        "codex" => Some("0.172.0"),
        "opencode" => Some("2.1.3"),
        "pi" => Some("1.1.0"),
        _ => None,
    }
}

/// What the ID of a request begins with that only the person can answer. The
/// daemon makes these itself; no agent's own request is let through as one.
pub const PERSON_ONLY: &str = "person:";

/// Whether only the person can answer the request `id`.
pub fn is_person_only(id: &str) -> bool {
    id.starts_with(PERSON_ONLY)
}

/// What the ID of one begins with that brings a whole plan. The request in the
/// chat only stands in for it, so an app that doesn't know plans can't show
/// the question without its plan: one that does asks for it (`ConversationPlan`).
pub const PERSON_PLAN: &str = "person:plan:";

/// Whether the request `id` stands in for a question with a plan.
pub fn is_person_plan(id: &str) -> bool {
    id.starts_with(PERSON_PLAN)
}

/// What the ID of one begins with that a phone answers with a signature. The
/// request in the chat only says so: a phone that can asks for the question
/// (`ConversationSigned`), and everything else can only refuse it.
pub const PERSON_SIGNED: &str = "person:signed:";

/// Whether the request `id` stands in for a question that a phone signs.
pub fn is_person_signed(id: &str) -> bool {
    id.starts_with(PERSON_SIGNED)
}

/// How an ended question reads in text: "Answered: Which colour? (Blue)",
/// "Declined linear's request: Sign in". `None` for other items.
pub fn question_line(body: &ItemBody) -> Option<String> {
    let ItemBody::Question {
        title,
        server,
        outcome,
        summary,
        ..
    } = body
    else {
        return None;
    };
    let ended = match outcome {
        QuestionOutcome::Answered => "Answered",
        QuestionOutcome::Declined => "Declined",
        QuestionOutcome::Cancelled => "Cancelled",
    };
    let mut text = match server {
        Some(server) => format!("{ended} {server}'s request: {title}"),
        None => format!("{ended}: {title}"),
    };
    if !summary.is_empty() {
        text.push_str(&format!(" ({summary})"));
    }
    Some(text)
}

/// Project a conversation onto the record shape `pu read` already returns.
pub fn to_read_records(snapshot: &Snapshot) -> Vec<crate::read::ReadRecord> {
    use crate::read::{ReadRecord, RecordKind, clean_text};
    let rec = |id: &str, kind, text: &str| ReadRecord {
        id: id.to_owned(),
        kind,
        text: clean_text(text),
        tool_name: None,
        tool_call_id: None,
        is_error: None,
        sender: None,
    };
    let mut out = Vec::new();
    for item in &snapshot.items {
        let failed = item.status == ItemStatus::Failed;
        let mut tool = |name: &str, input: &str, output: &str| {
            let mut call = rec(&format!("{}:call", item.id), RecordKind::ToolCall, input);
            call.tool_name = Some(name.to_owned());
            call.tool_call_id = Some(item.id.clone());
            out.push(call);
            if item.status != ItemStatus::Running {
                let mut result = rec(
                    &format!("{}:result", item.id),
                    RecordKind::ToolResult,
                    output,
                );
                result.tool_name = Some(name.to_owned());
                result.tool_call_id = Some(item.id.clone());
                result.is_error = Some(failed);
                out.push(result);
            }
        };
        match &item.body {
            ItemBody::UserMessage { text, .. } => {
                let mut record = rec(&item.id, RecordKind::User, text);
                record.sender.clone_from(&item.sender);
                out.push(record);
            }
            ItemBody::AssistantMessage { text } => {
                out.push(rec(&item.id, RecordKind::Assistant, text))
            }
            ItemBody::Reasoning { .. } | ItemBody::Unknown => {}
            ItemBody::Command {
                command, output, ..
            } => tool("command", command, output),
            ItemBody::FileChange { changes } => {
                let paths: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
                let diff: Vec<&str> = changes.iter().map(|c| c.diff.as_str()).collect();
                tool("edit", &paths.join("\n"), &diff.join("\n"));
            }
            ItemBody::Tool {
                name,
                input,
                output,
                ..
            } => tool(name, input, output),
            ItemBody::Plan { entries } => {
                let text: Vec<String> = entries
                    .iter()
                    .map(|e| {
                        let mark = match e.status {
                            PlanStatus::Completed => "[x]",
                            PlanStatus::InProgress => "[~]",
                            PlanStatus::Pending => "[ ]",
                        };
                        format!("{mark} {}", e.text)
                    })
                    .collect();
                out.push(rec(&item.id, RecordKind::Notice, &text.join("\n")));
            }
            ItemBody::Notice { text, .. } => out.push(rec(&item.id, RecordKind::Notice, text)),
            ItemBody::WebSearch { query, results } => {
                let found: Vec<String> = results
                    .iter()
                    .map(|r| format!("{} {}", r.title, r.url))
                    .collect();
                tool("web_search", query, &found.join("\n"));
            }
            ItemBody::Compaction { summary, .. } => out.push(rec(
                &item.id,
                RecordKind::Notice,
                summary.as_deref().unwrap_or("Conversation compacted"),
            )),
            ItemBody::Subagent {
                title,
                agent,
                progress,
                ..
            } => tool(
                agent.as_deref().unwrap_or("subagent"),
                title,
                progress
                    .as_ref()
                    .and_then(|p| p.summary.as_deref())
                    .unwrap_or(""),
            ),
            ItemBody::Hook {
                event,
                name,
                output,
                ..
            } => tool("hook", &format!("{event}: {name}"), output),
            ItemBody::PermissionDenied {
                tool: name,
                reason,
                input_summary,
            } => {
                let mut text = format!("Permission denied: {name}");
                if let Some(input) = input_summary {
                    text.push_str(&format!(" ({input})"));
                }
                if let Some(reason) = reason {
                    text.push_str(&format!(": {reason}"));
                }
                out.push(rec(&item.id, RecordKind::Notice, &text));
            }
            ItemBody::TurnDiff { changes } => {
                let diff: Vec<&str> = changes.iter().map(|c| c.diff.as_str()).collect();
                out.push(rec(&item.id, RecordKind::Notice, &diff.join("\n")));
            }
            // The inline image bytes stay out of the text record.
            ItemBody::GeneratedImage {
                path,
                prompt,
                revised_prompt,
                ..
            } => out.push(rec(
                &item.id,
                RecordKind::Notice,
                &format!(
                    "Generated image{}{}",
                    revised_prompt
                        .as_deref()
                        .or(prompt.as_deref())
                        .map(|p| format!(": {p}"))
                        .unwrap_or_default(),
                    path.as_deref()
                        .map(|p| format!(" ({p})"))
                        .unwrap_or_default()
                ),
            )),
            ItemBody::PlanProposal { text } => out.push(rec(&item.id, RecordKind::Assistant, text)),
            ItemBody::Question { .. } => {
                let text = question_line(&item.body).unwrap_or_default();
                out.push(rec(&item.id, RecordKind::Notice, &text));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_opencode_should_report_the_version_its_chat_was_last_captured_with() {
        // The OpenCode ACP captures under tests/fixtures/conversation/live
        // (opencode-question onwards) are of 2.1.3.
        assert_eq!(tested_version("opencode"), Some("2.1.3"));
    }

    #[test]
    fn given_the_newer_item_bodies_should_project_onto_read_records() {
        // given
        use crate::read::RecordKind;
        let mut c = Conversation::new(
            "ag-1",
            Thread {
                agent_version: None,
                driver: DriverKind::Claude,
                native_session_id: None,
                model: None,
            },
            Capabilities::default(),
        );
        for (id, body) in [
            (
                "w",
                ItemBody::WebSearch {
                    query: "rust serde".into(),
                    results: vec![WebResult {
                        title: "Serde".into(),
                        url: "https://serde.rs".into(),
                        snippet: None,
                    }],
                },
            ),
            (
                "c",
                ItemBody::Compaction {
                    summary: None,
                    stats: None,
                },
            ),
            (
                "s",
                ItemBody::Subagent {
                    title: "Explore the parser".into(),
                    agent: Some("Explore".into()),
                    progress: None,
                    duration_ms: None,
                },
            ),
        ] {
            c.apply(
                &Event::Item {
                    item: Item::new(id, None, ItemStatus::Completed, body),
                },
                1,
            );
        }

        // when
        let records = to_read_records(c.snapshot());

        // then
        let summary: Vec<(RecordKind, &str)> =
            records.iter().map(|r| (r.kind, r.text.as_str())).collect();
        assert_eq!(
            summary,
            [
                (RecordKind::ToolCall, "rust serde"),
                (RecordKind::ToolResult, "Serde https://serde.rs"),
                (RecordKind::Notice, "Conversation compacted"),
                (RecordKind::ToolCall, "Explore the parser"),
                (RecordKind::ToolResult, ""),
            ]
        );
        assert_eq!(records[3].tool_name.as_deref(), Some("Explore"));
    }

    #[test]
    fn given_the_cli_parity_item_bodies_should_project_onto_read_records() {
        use crate::read::RecordKind;
        let mut c = Conversation::new(
            "ag-1",
            Thread {
                agent_version: None,
                driver: DriverKind::Codex,
                native_session_id: None,
                model: None,
            },
            Capabilities::default(),
        );
        for (id, body) in [
            (
                "h",
                ItemBody::Hook {
                    event: "PreToolUse".into(),
                    name: "lint".into(),
                    output: "ok".into(),
                    exit_code: Some(0),
                    outcome: Some(HookOutcome::Success),
                },
            ),
            (
                "p",
                ItemBody::PermissionDenied {
                    tool: "Bash".into(),
                    reason: Some("denied by rule".into()),
                    input_summary: Some("rm -rf /".into()),
                },
            ),
            (
                "g",
                ItemBody::GeneratedImage {
                    path: Some("/tmp/a.png".into()),
                    prompt: Some("a cat".into()),
                    revised_prompt: None,
                    data_base64: Some("iVBORw0KGgo=".into()),
                },
            ),
            (
                "pp",
                ItemBody::PlanProposal {
                    text: "1. do it".into(),
                },
            ),
            (
                "question:r1",
                ItemBody::Question {
                    title: "Which colour?".into(),
                    server: None,
                    page: false,
                    outcome: QuestionOutcome::Answered,
                    summary: "Blue".into(),
                },
            ),
            (
                "question:r2",
                ItemBody::Question {
                    title: "Sign in".into(),
                    server: Some("linear".into()),
                    page: true,
                    outcome: QuestionOutcome::Declined,
                    summary: String::new(),
                },
            ),
        ] {
            c.apply(
                &Event::Item {
                    item: Item::new(id, None, ItemStatus::Completed, body),
                },
                1,
            );
        }

        let records = to_read_records(c.snapshot());

        let summary: Vec<(RecordKind, &str)> =
            records.iter().map(|r| (r.kind, r.text.as_str())).collect();
        assert_eq!(
            summary,
            [
                (RecordKind::ToolCall, "PreToolUse: lint"),
                (RecordKind::ToolResult, "ok"),
                (
                    RecordKind::Notice,
                    "Permission denied: Bash (rm -rf /): denied by rule"
                ),
                (RecordKind::Notice, "Generated image: a cat (/tmp/a.png)"),
                (RecordKind::Assistant, "1. do it"),
                (RecordKind::Notice, "Answered: Which colour? (Blue)"),
                (RecordKind::Notice, "Declined linear's request: Sign in"),
            ]
        );
    }
}
