//! Plain-text rendering of a chat agent's conversation.

use pu_core::conversation::{
    Delivery, DeliveryState, FileChangeKind, Item, ItemBody, ItemStatus, NoticeLevel, PlanStatus,
    RuntimeRequest, Snapshot, SteerOutcome, ToolCategory, TurnStatus, is_person_only,
};
use pu_core::read::clean_text;

const MAX_OUTPUT_LINES: usize = 20;
const MAX_DIFF_LINES: usize = 40;

pub fn format_delivery(agent_id: &str, delivery: &Delivery) -> String {
    let state = match delivery.state {
        DeliveryState::Queued => "Queued",
        DeliveryState::Starting => "Awaiting agent acknowledgement",
        DeliveryState::Accepted if delivery.native_inbox_accepted => "Accepted by native inbox",
        DeliveryState::Accepted => "Accepted",
        DeliveryState::Completed => "Completed",
        DeliveryState::Failed => "Failed",
        DeliveryState::Interrupted => "Interrupted",
        DeliveryState::Withdrawn => "Withdrawn",
        DeliveryState::Uncertain => "Delivery unknown",
    };
    let steering = match delivery.steer_outcome {
        Some(SteerOutcome::Pending) => Some("Awaiting steering acknowledgement"),
        Some(SteerOutcome::JoinedRunningTurn) => Some("Joined running turn"),
        Some(SteerOutcome::InterruptedAndSentNext) => Some("Interrupted and sent next"),
        Some(SteerOutcome::QueuedForNextTurn) => Some("Queued for next turn"),
        Some(SteerOutcome::Uncertain) => Some("Steering outcome uncertain"),
        None => None,
    };
    let state_label = match steering {
        Some(label)
            if !delivery.pending() && delivery.steer_outcome != Some(SteerOutcome::Uncertain) =>
        {
            format!("{label} · {state}")
        }
        Some(label) => label.to_owned(),
        None => state.to_owned(),
    };
    let mut line = format!(
        "{state_label} for {agent_id} (request {}, message {}, turn {}",
        delivery.request_id,
        delivery.message_id,
        delivery.effective_turn_id()
    );
    if delivery.accepted_turn_id.is_some() {
        line.push_str(&format!(", reserved turn {}", delivery.turn_id));
    }
    line.push(')');
    if let Some(reason) = delivery
        .error
        .as_deref()
        .or(delivery.stop_reason.as_deref())
    {
        line.push_str(": ");
        line.push_str(&clean_text(reason));
    }
    line
}

fn indent(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    let skipped = lines.len().saturating_sub(max_lines);
    if skipped > 0 {
        out.push_str(&format!("  … {skipped} earlier lines\n"));
    }
    for line in &lines[skipped..] {
        out.push_str("  ");
        out.push_str(&clean_text(line));
        out.push('\n');
    }
    out
}

fn state(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Running => " (running)",
        ItemStatus::Failed => " (failed)",
        ItemStatus::Cancelled => " (cancelled)",
        ItemStatus::Completed => "",
    }
}

/// One item as a short block of text. Reasoning is left out.
pub fn format_item(item: &Item) -> Option<String> {
    let status = state(item.status);
    Some(match &item.body {
        ItemBody::UserMessage { text, .. } => {
            let name = item
                .sender
                .as_ref()
                .and_then(|sender| sender.name.as_deref())
                .unwrap_or("User");
            format!("{}\n{}", clean_text(name), indent(text, usize::MAX))
        }
        ItemBody::AssistantMessage { text } => {
            if text.trim().is_empty() {
                return None;
            }
            format!("Agent{status}\n{}", indent(text, usize::MAX))
        }
        ItemBody::Reasoning { .. } | ItemBody::Unknown => return None,
        ItemBody::Command {
            command,
            output,
            exit_code,
        } => {
            let exit = match exit_code {
                Some(code) if *code != 0 => format!(" (exit {code})"),
                _ => status.to_owned(),
            };
            format!(
                "$ {}{exit}\n{}",
                clean_text(command),
                indent(output, MAX_OUTPUT_LINES)
            )
        }
        ItemBody::FileChange { changes } => changes
            .iter()
            .map(|change| {
                let verb = match change.kind {
                    FileChangeKind::Add => "Created",
                    FileChangeKind::Modify => "Edited",
                    FileChangeKind::Delete => "Deleted",
                };
                let added = change.diff.lines().filter(|l| l.starts_with('+')).count();
                let removed = change.diff.lines().filter(|l| l.starts_with('-')).count();
                format!(
                    "{verb} {} (+{added} -{removed}){status}\n{}",
                    clean_text(&change.path),
                    indent(&change.diff, MAX_DIFF_LINES)
                )
            })
            .collect::<Vec<_>>()
            .join(""),
        ItemBody::Tool {
            name,
            category,
            title,
            ..
        } => {
            let verb = match category {
                ToolCategory::Read => "Read",
                ToolCategory::Search => "Searched",
                ToolCategory::Fetch => "Fetched",
                ToolCategory::Agent => "Delegated",
                _ => "Used",
            };
            let what = if title.is_empty() { name } else { title };
            format!("{verb} {}{status}\n", clean_text(what))
        }
        ItemBody::Plan { entries } => {
            let mut out = String::from("Plan\n");
            for entry in entries {
                let mark = match entry.status {
                    PlanStatus::Completed => "[x]",
                    PlanStatus::InProgress => "[~]",
                    PlanStatus::Pending => "[ ]",
                };
                out.push_str(&format!("  {mark} {}\n", clean_text(&entry.text)));
            }
            out
        }
        ItemBody::Notice { level, text } => {
            let label = match level {
                NoticeLevel::Error => "Error",
                NoticeLevel::Warning => "Warning",
                NoticeLevel::Info => "Note",
            };
            format!("{label}\n{}", indent(text, MAX_OUTPUT_LINES))
        }
        ItemBody::WebSearch { query, results } => {
            let mut out = format!("Searched the web for {}{status}\n", clean_text(query));
            for result in results {
                out.push_str(&format!(
                    "  {} {}\n",
                    clean_text(&result.title),
                    clean_text(&result.url)
                ));
            }
            out
        }
        ItemBody::Compaction { .. } => "Conversation compacted\n".to_owned(),
        ItemBody::Subagent { title, agent, .. } => {
            let who = agent.as_deref().unwrap_or("subagent");
            format!(
                "Delegated to {}: {}{status}\n",
                clean_text(who),
                clean_text(title)
            )
        }
        ItemBody::Hook {
            event,
            name,
            output,
            ..
        } => format!(
            "Hook {} ({}){status}\n{}",
            clean_text(name),
            clean_text(event),
            indent(output, MAX_OUTPUT_LINES)
        ),
        ItemBody::PermissionDenied {
            tool,
            reason,
            input_summary,
        } => {
            let mut out = format!("Denied {}", clean_text(tool));
            if let Some(input) = input_summary {
                out.push_str(&format!(" ({})", clean_text(input)));
            }
            if let Some(reason) = reason {
                out.push_str(&format!(": {}", clean_text(reason)));
            }
            out.push('\n');
            out
        }
        ItemBody::TurnDiff { changes } => {
            let paths: Vec<String> = changes.iter().map(|c| clean_text(&c.path)).collect();
            format!("Turn changes{status}: {}\n", paths.join(", "))
        }
        ItemBody::GeneratedImage {
            path,
            prompt,
            revised_prompt,
            ..
        } => {
            let what = revised_prompt
                .as_deref()
                .or(prompt.as_deref())
                .unwrap_or("");
            let at = path.as_deref().unwrap_or("");
            format!(
                "Generated image {}{status}\n  {}\n",
                clean_text(at),
                clean_text(what)
            )
        }
        ItemBody::PlanProposal { text } => {
            format!("Proposed plan{status}\n{}", indent(text, usize::MAX))
        }
        ItemBody::Question { .. } => {
            pu_core::conversation::question_line(&item.body).unwrap_or_default()
        }
    })
}

/// A pending request with the command that answers it.
pub fn format_request(agent_id: &str, request: &RuntimeRequest) -> String {
    let mut out = format!(
        "Waiting on you: {}  [{}]\n",
        clean_text(&request.title),
        request.id
    );
    if let Some(reason) = request.reason.as_deref().filter(|r| !r.is_empty()) {
        out.push_str(&format!("  why: {}\n", clean_text(reason)));
    }
    if !request.detail.is_empty() {
        out.push_str(&indent(&request.detail, MAX_OUTPUT_LINES));
    }
    for question in &request.questions {
        out.push_str(&format!("  {}\n", clean_text(&question.question)));
        for option in &question.options {
            let description = if option.description.is_empty() {
                String::new()
            } else {
                format!(": {}", clean_text(&option.description))
            };
            out.push_str(&format!(
                "    - {}{description}\n",
                clean_text(&option.label)
            ));
        }
    }
    if request.questions.is_empty() {
        let options: Vec<String> = request
            .options
            .iter()
            .map(|o| format!("{} ({})", o.id, clean_text(&o.label)))
            .collect();
        out.push_str(&format!("  options: {}\n", options.join(", ")));
        out.push_str(&match is_person_only(&request.id) {
            true => "  answer it in the PurePoint app: only a person can\n".into(),
            false => format!("  answer with: pu approve {agent_id}  or  pu deny {agent_id}\n"),
        });
    } else {
        out.push_str(&format!(
            "  answer with: pu answer {agent_id} \"<choice or text>\"\n"
        ));
    }
    out
}

pub fn turn_line(snapshot: &Snapshot) -> String {
    match &snapshot.turn {
        None => "No turn has run yet.".into(),
        Some(turn) => match turn.status {
            TurnStatus::Running if !turn.acknowledged => "Starting…".into(),
            TurnStatus::Running => "Working…".into(),
            TurnStatus::Completed => "Turn finished.".into(),
            TurnStatus::Interrupted => "Turn stopped.".into(),
            TurnStatus::Failed => {
                let why = match turn.failure {
                    Some(pu_core::conversation::FailureKind::UsageLimit) => "Usage limit reached. ",
                    Some(pu_core::conversation::FailureKind::Auth) => {
                        "The agent is not signed in. "
                    }
                    _ => "",
                };
                format!(
                    "Turn failed: {why}{}",
                    clean_text(turn.error.as_deref().unwrap_or("no reason given"))
                )
            }
        },
    }
}

pub fn print_snapshot(snapshot: &Snapshot) {
    for item in &snapshot.items {
        if let Some(text) = format_item(item) {
            println!("{text}");
        }
    }
    for request in &snapshot.requests {
        println!("{}", format_request(&snapshot.agent_id, request));
    }
    println!("{}", turn_line(snapshot));
}

#[cfg(test)]
mod tests {
    use pu_core::conversation::QuestionOutcome;

    use super::*;

    #[test]
    fn given_an_ended_question_should_show_how_it_ended() {
        let item = Item::new(
            "question:r1",
            None,
            ItemStatus::Completed,
            ItemBody::Question {
                title: "Where should I deploy?".into(),
                server: Some("deploy".into()),
                page: false,
                outcome: QuestionOutcome::Answered,
                summary: "staging".into(),
            },
        );
        assert_eq!(
            format_item(&item).as_deref(),
            Some("Answered deploy's request: Where should I deploy? (staging)")
        );
    }
}
