//! PurePoint's conversation interface and the CLI read projection.
//!
//! ACP and the shared conversation contract come from the pinned adapter.
//! PurePoint hosts the processes and owns persistence.

pub mod claude;
pub mod codex;
pub mod driver;
pub mod input;
#[cfg(test)]
mod replay;

pub use byo_agent_kit::conversation::acp;
pub use byo_agent_kit::conversation::{
    Account, Attachment, CONVERSATION_SCHEMA_VERSION, Capabilities, CodexSandbox, CommandKind,
    Conversation, Cost, Decision, Delivery, DeliveryState, Driver, DriverError, DriverKind, Effect,
    Event, FailureKind, FileChange, FileChangeKind, Goal, GoalState, Hunk, Item, ItemBody,
    ItemStatus, MAX_TRANSCRIPT_ITEMS, McpServer, McpServerStatus, Mention, ModeOption, ModelOption,
    NoticeLevel, OpenOptions, OptionKind, PermissionMode, PlanEntry, PlanStatus,
    PreparedAttachment, Question, QuestionOption, QueueState, QueuedMessage, RateLimit,
    RateLimitStatus, RequestKind, RequestOption, RequestStatus, RuntimeRequest, SendIds, Sender,
    SenderSource, SessionCommand, SessionInfo, SessionInfoUpdate, Snapshot, SteerOutcome, Thread,
    TokenCounts, ToolCategory, Turn, TurnStatus, Usage, UserMessage, WebResult, version_parts,
};

/// The version of each built-in agent that its chat mode was last run
/// against. An older install may work; it is not known to.
pub fn tested_version(agent_type: &str) -> Option<&'static str> {
    match agent_type {
        "claude" => Some("2.1.332"),
        "codex" => Some("0.172.0"),
        "opencode" => Some("1.19.6"),
        _ => None,
    }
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
            ItemBody::Compaction { summary } => out.push(rec(
                &item.id,
                RecordKind::Notice,
                summary.as_deref().unwrap_or("Conversation compacted"),
            )),
            ItemBody::Subagent { title, agent } => {
                tool(agent.as_deref().unwrap_or("subagent"), title, "")
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    }],
                },
            ),
            ("c", ItemBody::Compaction { summary: None }),
            (
                "s",
                ItemBody::Subagent {
                    title: "Explore the parser".into(),
                    agent: Some("Explore".into()),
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
}
