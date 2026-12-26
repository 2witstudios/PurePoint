use crate::{client, daemon_ctrl, error::CliError, output};
use pu_core::protocol::Response;
use pu_core::read::{ReadReport, RecordKind, SourceKind};
use pu_tools::ops::agent::{self, Read};
use std::path::Path;

pub async fn run(socket: &Path, read: Read, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let report = agent::read(
        &client::selected(socket),
        &super::agent_project_root(),
        read,
    )
    .await
    .map_err(|error| output::refused(error, json))?;
    output::print_response(&Response::ReadResult(report), json)
}

pub fn format_report(report: &ReadReport) -> String {
    let mut text = if report.source_kind == SourceKind::TerminalText {
        format!(
            "Terminal text — {}\n",
            pu_core::read::clean_text(&report.agent_id)
        )
    } else {
        String::new()
    };
    for record in &report.page.records {
        if report.source_kind == SourceKind::TerminalText {
            text.push_str(&record.text);
            text.push('\n');
            continue;
        }
        let label = match record.kind {
            RecordKind::User => "User",
            RecordKind::Assistant => "Assistant",
            RecordKind::ToolCall => "Tool call",
            RecordKind::ToolResult => "Tool result",
            RecordKind::Notice => "Notice",
            RecordKind::Terminal => "Terminal",
        };
        text.push_str(label);
        if let Some(name) = &record.tool_name {
            text.push_str(": ");
            text.push_str(&pu_core::read::clean_text(name));
        }
        if record.is_error == Some(true) {
            text.push_str(" (error)");
        }
        text.push('\n');
        text.push_str(&record.text);
        text.push_str("\n\n");
    }
    text
}
