//! `agent_read`, and what an agent waits on or said last.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use pu_core::conversation::{ItemBody, RuntimeRequest, Snapshot, is_person_only};
use pu_core::protocol::{Request, Response};
use pu_core::read::{ReadRecord, RecordKind, SourceKind};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Found, Outcome, READ_SIZE, Session, clip};
use crate::ops::agent;
use crate::{Daemon, Error};

/// Records asked for at once: the most the daemon gives.
pub(super) const RECORDS: usize = 200;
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
    /// `cursor` of an earlier read of the same agents, for only what is new,
    /// and for the rest where `more` was set.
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

/// Where each agent's reader is, by the agent's address.
type Marks = BTreeMap<String, Mark>;

#[derive(Clone)]
struct Mark {
    /// The daemon's cursor.
    cursor: String,
    /// The message before it, when it was too long for one answer.
    rest: Option<Rest>,
}

/// What is left of a long message.
#[derive(Clone)]
struct Rest {
    /// The message without its text.
    row: Value,
    text: Arc<str>,
    /// Where the unread part starts.
    from: usize,
}

/// Cursors kept.
const KEPT: usize = 1000;
/// The most text of long messages kept for them, in bytes.
const RESTS: usize = 8 * 1024 * 1024;

impl Cursors {
    fn keep(&self, marks: Marks) -> String {
        let name = pu_core::id::message_id().replacen("ms-", "cu-", 1);
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.push_back((name.clone(), marks));
        if kept.len() > KEPT {
            kept.pop_front();
        }
        // Past the limit a cursor goes as a whole: without its rest it would
        // pass over text nobody read. The latest always stays.
        let (mut size, mut older) = (0, false);
        let mut stays: Vec<bool> = Vec::with_capacity(kept.len());
        for (_, marks) in kept.iter().rev() {
            let rests = marks.values().filter_map(|mark| mark.rest.as_ref());
            let held: usize = rests.map(|rest| rest.text.len()).sum();
            size += held;
            stays.push(held == 0 || !older || size <= RESTS);
            older = true;
        }
        kept.retain(|_| stays.pop().unwrap_or(true));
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
                format!(
                    "there is no cursor {name}: it is too old, or this server has restarted since"
                ),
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
        asked.spawn(crate::client::same_call(async move {
            (index, id.clone(), one(&session, &id, &marks, how).await)
        }));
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
            Err(failure) => {
                // It goes on from the same place once it can be read again.
                let of_it = |address: &str| address == id || address.ends_with(&format!(":{id}"));
                if let Some((address, mark)) = marks.iter().find(|(to, _)| of_it(to)) {
                    next.insert(address.clone(), mark.clone());
                }
                json!({"id": id, "error": failure.json()})
            }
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
) -> Result<(String, Mark, Value), Failure> {
    let found = session.find_agent(id, None, false).await?;
    let address = found.address();
    let daemon = found.daemon();
    let mark = marks.get(&address);
    let since = mark.map(|mark| mark.cursor.clone());
    let rest = mark.and_then(|mark| mark.rest.clone());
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
    let mut long = None;
    let (rows, cursor) = if let (Some(rest), Some(cursor)) = (rest, since.clone()) {
        let (row, rest) = rest.next(how.size);
        value["more"] = json!(true);
        long = rest;
        (vec![row], cursor)
    } else if since.is_some() {
        // Forward from the cursor: what doesn't fit comes with the next one.
        let (mut size, mut taken, mut rows) = (0, 0, Vec::new());
        for record in records {
            if shown(&record) {
                let (row, rest) = row(record, how.size);
                size += row.to_string().len();
                if !rows.is_empty() && (size > how.size || rows.len() >= limit) {
                    break;
                }
                rows.push(row);
                long = rest;
            }
            taken += 1;
            if long.is_some() {
                break;
            }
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
            let (row, rest) = row(record, how.size);
            size += row.to_string().len();
            if !rows.is_empty() && (size > how.size || rows.len() >= limit) {
                cut = true;
                break;
            }
            // Only the latest message can be read on: the cursor is after it.
            if rows.is_empty() {
                long = rest;
            }
            rows.push(row);
        }
        rows.reverse();
        if cut {
            value["earlier_left_out"] = json!(true);
        }
        (rows, report.page.next_cursor)
    };
    if long.is_some() {
        value["more"] = json!(true);
    }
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
    let mark = Mark { cursor, rest: long };
    Ok((address, mark, value))
}

fn is_tool(record: &ReadRecord) -> bool {
    matches!(record.kind, RecordKind::ToolCall | RecordKind::ToolResult)
}

impl Rest {
    /// The next part, and what is left after it.
    fn next(mut self, most: usize) -> (Value, Option<Self>) {
        let left = &self.text[self.from..];
        let mut row = self.row.clone();
        row["text"] = json!(clip(left, most));
        row["continued"] = json!(true);
        if left.len() <= most {
            return (row, None);
        }
        self.from += left.floor_char_boundary(most);
        (row, Some(self))
    }
}

/// What is shown of `record`, and the rest of a message too long for `most`.
fn row(record: &ReadRecord, most: usize) -> (Value, Option<Rest>) {
    let (from, most) = match record.kind {
        RecordKind::User => ("user", most),
        RecordKind::Assistant => ("agent", most),
        RecordKind::ToolCall => ("tool_call", TOOL_TEXT),
        RecordKind::ToolResult => ("tool_result", TOOL_TEXT),
        RecordKind::Notice => ("notice", DETAIL),
        RecordKind::Terminal => ("terminal", most),
    };
    let mut row = json!({"from": from});
    if let Some(sender) = &record.sender {
        row["sender"] = json!(sender);
    }
    if let Some(tool) = &record.tool_name {
        row["tool"] = json!(tool);
    }
    if record.is_error == Some(true) {
        row["failed"] = json!(true);
    }
    let message = matches!(record.kind, RecordKind::User | RecordKind::Assistant);
    let rest = (message && record.text.len() > most).then(|| Rest {
        row: row.clone(),
        text: record.text.as_str().into(),
        from: record.text.floor_char_boundary(most),
    });
    row["text"] = json!(clip(&record.text, most));
    (row, rest)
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
        if is_person_only(&request.id) {
            value["only"] = json!("the person can answer this, in PurePoint: no agent can");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn marks(text: Option<usize>) -> Marks {
        let rest = text.map(|size| Rest {
            row: json!({}),
            text: "x".repeat(size).into(),
            from: 0,
        });
        let cursor = "c".to_owned();
        [("ag-one".to_owned(), Mark { cursor, rest })].into()
    }

    /// Without its rest, a cursor would pass over text nobody has read.
    #[test]
    fn given_more_unread_text_than_is_kept_should_drop_whole_cursors() {
        let cursors = Cursors::default();
        let short = cursors.keep(marks(None));
        let first = cursors.keep(marks(Some(RESTS / 2)));
        let second = cursors.keep(marks(Some(RESTS / 2)));
        assert!(cursors.get(&first).is_some());

        let third = cursors.keep(marks(Some(RESTS / 2)));
        assert!(cursors.get(&first).is_none());
        for (name, long) in [(&short, false), (&second, true), (&third, true)] {
            let mark = &cursors.get(name).unwrap()["ag-one"];
            assert_eq!(mark.rest.is_some(), long);
        }

        let huge = cursors.keep(marks(Some(RESTS + 1)));
        assert!(cursors.get(&huge).unwrap()["ag-one"].rest.is_some());
        assert!(cursors.get(&third).is_none() && cursors.get(&short).is_some());
    }
}
