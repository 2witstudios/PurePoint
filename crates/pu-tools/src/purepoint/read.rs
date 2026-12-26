//! `agent_read`, and what an agent waits on or said last.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use pu_core::conversation::{ItemBody, RuntimeRequest, Snapshot};
use pu_core::protocol::{Request, Response};
use pu_core::read::{ReadRecord, RecordKind, SourceKind};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Found, Outcome, READ_SIZE, Session, clip};
use crate::ops::agent;
use crate::{Daemon, Error};

/// Records asked for at once: the most the daemon gives.
const RECORDS: usize = 200;
/// The most shown of one tool call or its result.
const TOOL_TEXT: usize = 600;
/// The most shown of a request's detail.
const DETAIL: usize = 2000;
/// Agents in one call.
const AGENTS: usize = 10;

/// Read agents.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// Agent IDs, up to 10.
    #[schemars(length(min = 1, max = 10))]
    agents: Vec<String>,
    /// `cursor` of an earlier read of the same agents, for only what is new.
    since: Option<String>,
    /// How many of the latest messages of each. Default 10.
    #[schemars(range(min = 1, max = 200))]
    limit: Option<usize>,
    /// Include tool calls and their results, shortened.
    #[serde(default)]
    tool_calls: bool,
}

/// The daemon's cursors, too long for a model to copy, each set under a short
/// name. They end with the server; a reader then starts from the latest.
#[derive(Default)]
pub struct Cursors(Mutex<VecDeque<(String, Marks)>>);

/// Each agent's cursor, by its address.
type Marks = BTreeMap<String, String>;

/// Cursors kept.
const KEPT: usize = 1000;

impl Cursors {
    fn keep(&self, marks: Marks) -> String {
        let name = pu_core::id::message_id().replacen("ms-", "cu-", 1);
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.push_back((name.clone(), marks));
        if kept.len() > KEPT {
            kept.pop_front();
        }
        name
    }

    fn get(&self, name: &str) -> Option<Marks> {
        let kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let found = kept.iter().find(|(kept, _)| kept == name);
        found.map(|(_, marks)| marks.clone())
    }
}

pub async fn read(session: Session, args: Read) -> Outcome {
    if args.agents.is_empty() || args.agents.len() > AGENTS {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            format!("`agents` takes 1 to {AGENTS} IDs"),
            "agent_list shows the IDs.",
        ));
    }
    let marks = match &args.since {
        None => Marks::new(),
        Some(name) => session.shared.cursors.get(name).ok_or_else(|| {
            Failure::new(
                "UNKNOWN_CURSOR",
                format!("there is no cursor {name}: this server gave none, or has restarted"),
                "Call again without `since` for the latest messages.",
            )
        })?,
    };
    let size = READ_SIZE / args.agents.len();
    let mut asked = tokio::task::JoinSet::new();
    for (index, id) in args.agents.iter().cloned().enumerate() {
        let (session, marks) = (session.clone(), marks.clone());
        let how = How {
            limit: args.limit,
            tool_calls: args.tool_calls,
            size,
        };
        asked.spawn(async move { (index, id.clone(), one(&session, &id, &marks, how).await) });
    }
    let mut answers = asked.join_all().await;
    answers.sort_by_key(|(index, ..)| *index);
    if let [(_, _, Err(failure))] = answers.as_slice() {
        return Err(failure.clone());
    }
    let (mut agents, mut next) = (Vec::new(), Marks::new());
    for (_, id, answer) in answers {
        agents.push(match answer {
            Ok((address, mark, value)) => {
                next.insert(address, mark);
                value
            }
            Err(failure) => json!({"id": id, "error": failure.json()}),
        });
    }
    let cursor = session.shared.cursors.keep(next);
    Ok(json!({"agents": agents, "cursor": cursor}))
}

#[derive(Clone, Copy)]
struct How {
    limit: Option<usize>,
    tool_calls: bool,
    size: usize,
}

/// One agent: its address, the cursor after what was read, and what it said.
async fn one(
    session: &Session,
    id: &str,
    marks: &Marks,
    how: How,
) -> Result<(String, String, Value), Failure> {
    let found = session.find_agent(id, None, false).await?;
    let address = found.address();
    let daemon = found.daemon();
    let since = marks.get(&address).cloned();
    let ask = |limit: usize| {
        let read = agent::Read {
            agent_id: found.id.clone(),
            limit,
            since: since.clone(),
            session_id: None,
        };
        agent::read(&daemon, "", read)
    };
    let (report, chat) = tokio::join!(ask(RECORDS), snapshot(&daemon, &found.id, 1));
    let report = report?;
    let chat = chat?;
    let terminal = report.source_kind == SourceKind::TerminalText;
    let limit = how.limit.unwrap_or(if terminal { 100 } else { 10 });
    let records = &report.page.records;
    let shown = |record: &&ReadRecord| how.tool_calls || !is_tool(record);

    let mut value = json!({"id": address});
    if let Some(chat) = &chat {
        value["state"] = json!(state(chat));
        if !chat.requests.is_empty() {
            value["waiting_on"] = waiting_on(&chat.requests);
        }
    }
    let (rows, cursor) = if since.is_some() {
        // Forward from the cursor: what doesn't fit comes with the next one.
        let (mut size, mut taken, mut rows) = (0, 0, Vec::new());
        for record in records {
            if shown(&record) {
                let row = row(record, how.size);
                size += row.to_string().len();
                if !rows.is_empty() && (size > how.size || rows.len() >= limit) {
                    break;
                }
                rows.push(row);
            }
            taken += 1;
        }
        if taken < records.len() {
            value["more"] = json!(true);
            (rows, ask(taken).await?.page.next_cursor)
        } else {
            if report.page.has_more {
                value["more"] = json!(true);
            }
            (rows, report.page.next_cursor)
        }
    } else {
        // Back from the latest.
        let (mut size, mut rows, mut cut) = (0, Vec::new(), report.page.has_older);
        for record in records.iter().rev().filter(shown) {
            let row = row(record, how.size);
            size += row.to_string().len();
            if !rows.is_empty() && (size > how.size || rows.len() >= limit) {
                cut = true;
                break;
            }
            rows.push(row);
        }
        rows.reverse();
        if cut {
            value["earlier_left_out"] = json!(true);
        }
        (rows, report.page.next_cursor)
    };
    if terminal {
        let lines: Vec<&str> = rows.iter().filter_map(|row| row["text"].as_str()).collect();
        value["terminal"] = json!(lines.join("\n"));
    } else {
        value["messages"] = json!(rows);
        let left_out = records.iter().filter(|record| is_tool(record)).count();
        if !how.tool_calls && left_out > 0 {
            value["tool_calls_left_out"] = json!(left_out);
        }
    }
    Ok((address, cursor, value))
}

fn is_tool(record: &ReadRecord) -> bool {
    matches!(record.kind, RecordKind::ToolCall | RecordKind::ToolResult)
}

fn row(record: &ReadRecord, most: usize) -> Value {
    let (from, most) = match record.kind {
        RecordKind::User => ("user", most),
        RecordKind::Assistant => ("agent", most),
        RecordKind::ToolCall => ("tool_call", TOOL_TEXT),
        RecordKind::ToolResult => ("tool_result", TOOL_TEXT),
        RecordKind::Notice => ("notice", DETAIL),
        RecordKind::Terminal => ("terminal", most),
    };
    let mut row = json!({"from": from, "text": clip(&record.text, most)});
    if let Some(sender) = &record.sender {
        row["sender"] = json!(sender);
    }
    if let Some(tool) = &record.tool_name {
        row["tool"] = json!(tool);
    }
    if record.is_error == Some(true) {
        row["failed"] = json!(true);
    }
    row
}

/// A chat with its newest `limit` items, or `None` for a terminal.
pub async fn snapshot(
    daemon: &Daemon,
    agent_id: &str,
    limit: usize,
) -> Result<Option<Snapshot>, Error> {
    let request = Request::ConversationGet {
        agent_id: agent_id.into(),
        limit: Some(limit),
        before_item_id: None,
        queue_preview: true,
    };
    match daemon.ask(&request).await {
        Ok(Response::Conversation { snapshot, .. }) => Ok(Some(*snapshot)),
        Ok(other) => Err(agent::unexpected("a chat's state", &other)),
        Err(Error::DaemonError { code, .. }) if code == "NOT_A_CHAT" => Ok(None),
        Err(error) => Err(error),
    }
}

fn state(chat: &Snapshot) -> &'static str {
    if !chat.requests.is_empty() {
        "needs_input"
    } else if chat.is_running() {
        let taken = chat.turn.as_ref().is_none_or(|turn| turn.acknowledged);
        if taken { "working" } else { "starting" }
    } else {
        "idle"
    }
}

/// The questions and approvals an agent waits on.
pub fn waiting_on(requests: &[RuntimeRequest]) -> Value {
    let one = |request: &RuntimeRequest| {
        let mut value = json!({
            "request": request.id,
            "kind": request.kind,
            "title": request.title,
        });
        if !request.detail.is_empty() {
            value["detail"] = json!(clip(&request.detail, DETAIL));
        }
        if let Some(reason) = &request.reason {
            value["reason"] = json!(clip(reason, DETAIL));
        }
        if !request.options.is_empty() {
            let labels: Vec<_> = request.options.iter().map(|option| &option.label).collect();
            value["options"] = json!(labels);
        }
        if !request.questions.is_empty() {
            value["questions"] = json!(request.questions);
        }
        value
    };
    requests.iter().map(one).collect()
}

/// What the chat said last, in `turn` when one is given.
pub fn last_words(chat: &Snapshot, turn: Option<&str>, most: usize) -> Option<String> {
    let in_turn = |turn_id: Option<&str>| turn.is_none() || turn_id == turn;
    chat.items.iter().rev().find_map(|item| match &item.body {
        // A subagent's words are not the agent's.
        ItemBody::AssistantMessage { text }
            if item.parent_item_id.is_none() && in_turn(item.turn_id.as_deref()) =>
        {
            Some(clip(text, most))
        }
        _ => None,
    })
}

impl Found {
    /// What the agent said last, for a caller that waited for it.
    pub async fn last_words(&self, turn: Option<&str>, most: usize) -> Option<String> {
        let chat = snapshot(&self.daemon(), &self.id, RECORDS).await.ok()??;
        last_words(&chat, turn, most)
    }
}
