//! The driver contract: a pure state machine per agent protocol.
//!
//! A driver never touches a process. The engine spawns the agent with
//! [`Driver::launch_args`], writes every [`Effect::Write`] frame to its stdin
//! as one JSON line, and feeds each stdout line to [`Driver::handle`]. All
//! three supported protocols are newline-delimited JSON, so one host serves
//! every driver and a recorded session replays through a driver in tests
//! with no agent installed.

use std::collections::VecDeque;

use serde_json::Value;

use super::{Capabilities, Decision, DriverKind, Event, Item, ItemBody, ItemStatus};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// Leave approvals to the agent's own configuration.
    #[default]
    AgentDefault,
    /// Ask before edits and commands.
    Ask,
    /// Edit files freely; ask before commands.
    AcceptEdits,
    /// Never ask.
    Auto,
}

#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub cwd: String,
    /// The agent's own session ID to reopen.
    pub resume: Option<String>,
    /// A session ID chosen up front, for agents that accept one.
    pub session_id: Option<String>,
    pub permission: PermissionMode,
    pub model: Option<String>,
    /// Unique to this process of the agent. Every ID a driver hands out
    /// carries it, so IDs from one process can never collide with those a
    /// saved conversation already holds from an earlier one.
    pub id_scope: String,
    /// The agent program's version, if the host probed it.
    pub agent_version: Option<String>,
}

/// IDs the engine assigns to a submitted message and the turn it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendIds {
    pub message_id: String,
    pub turn_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// One frame for the agent's stdin.
    Write(Value),
    Event(Event),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DriverError {
    #[error("no pending request with id {0}")]
    UnknownRequest(String),
    #[error("{0}")]
    InvalidDecision(String),
    #[error("message is empty")]
    EmptyMessage,
}

pub trait Driver: Send {
    fn kind(&self) -> DriverKind;
    fn capabilities(&self) -> Capabilities;
    /// Args appended to the agent's configured command.
    fn launch_args(&self) -> Vec<String>;
    /// Frames to write as soon as the process is up.
    fn start(&mut self) -> Vec<Effect>;
    /// One frame read from the agent.
    fn handle(&mut self, frame: &Value) -> Vec<Effect>;
    /// Submit a message. It is queued if a turn is running or the handshake
    /// has not finished, and sent when the agent is free.
    fn send(&mut self, ids: SendIds, text: &str) -> Result<Vec<Effect>, DriverError>;
    /// Stop the running turn, keeping the session.
    fn interrupt(&mut self) -> Vec<Effect>;
    fn respond(
        &mut self,
        request_id: &str,
        decision: &Decision,
    ) -> Result<Vec<Effect>, DriverError>;
    /// The process exited.
    fn closed(&mut self, exit_code: Option<i32>) -> Vec<Effect>;
    /// True while a turn is running or messages are queued.
    fn busy(&self) -> bool;
    /// The agent refused to open the session, so this driver and its process
    /// can do nothing more. The host starts over with a new one.
    fn broken(&self) -> bool {
        false
    }
}

pub fn open(kind: DriverKind, options: OpenOptions) -> Box<dyn Driver> {
    match kind {
        DriverKind::Claude => Box::new(super::claude::ClaudeDriver::new(options)),
        DriverKind::Codex => Box::new(super::codex::CodexDriver::new(options)),
        DriverKind::Acp => Box::new(super::acp::AcpDriver::new(options)),
    }
}

/// Messages waiting for the agent, and the turn it is on. Every driver sends
/// one message per turn and holds the rest, so behaviour is the same whether
/// or not an agent can take input mid-turn.
#[derive(Debug, Default)]
pub(super) struct Turns {
    waiting: VecDeque<(SendIds, String)>,
    current: Option<String>,
    /// The agent has shown it took the current turn's message.
    acknowledged: bool,
    pub interrupting: bool,
    /// A stop asked for before the agent took the message. Stopping then can
    /// be ignored or strand the session, so it is held until it has.
    pub stop_held: bool,
    unsolicited: u64,
}

impl Turns {
    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub fn busy(&self) -> bool {
        self.current.is_some() || !self.waiting.is_empty()
    }

    /// Record a submitted message; returns the event that shows it.
    pub fn submit(&mut self, ids: SendIds, text: &str) -> Result<Effect, DriverError> {
        if text.trim().is_empty() {
            return Err(DriverError::EmptyMessage);
        }
        let item = Item {
            id: ids.message_id.clone(),
            turn_id: Some(ids.turn_id.clone()),
            status: ItemStatus::Completed,
            body: ItemBody::UserMessage {
                text: text.to_owned(),
            },
            parent_item_id: None,
            started_at_ms: None,
            ended_at_ms: None,
        };
        self.waiting.push_back((ids, text.to_owned()));
        Ok(Effect::Event(Event::Item { item }))
    }

    /// The next message to send, if the agent is free.
    pub fn next(&mut self) -> Option<(String, String)> {
        if self.current.is_some() {
            return None;
        }
        let (ids, text) = self.waiting.pop_front()?;
        self.current = Some(ids.turn_id.clone());
        self.acknowledged = false;
        self.interrupting = false;
        self.stop_held = false;
        Some((ids.turn_id, text))
    }

    pub fn acknowledged(&self) -> bool {
        self.acknowledged
    }

    /// Note that the agent took the current turn's message. Returns the
    /// event the first time, and whether a held stop should now be sent.
    pub fn acknowledge(&mut self) -> Option<(Effect, bool)> {
        let turn_id = self.current.clone()?;
        if self.acknowledged {
            return None;
        }
        self.acknowledged = true;
        let stop = std::mem::take(&mut self.stop_held);
        Some((Effect::Event(Event::TurnAcknowledged { turn_id }), stop))
    }

    /// The agent started working with no message from us (a background task
    /// reporting back, for example). Opens a turn so that work is shown as
    /// work. Returns its events, or nothing if a turn is already open.
    pub fn begin_unsolicited(&mut self, scope: &str) -> Vec<Effect> {
        if self.current.is_some() {
            return Vec::new();
        }
        self.unsolicited += 1;
        let turn_id = format!("turn-{scope}-agent-{}", self.unsolicited);
        self.current = Some(turn_id.clone());
        self.acknowledged = true;
        self.interrupting = false;
        self.stop_held = false;
        vec![
            Effect::Event(Event::TurnStarted {
                turn_id: turn_id.clone(),
            }),
            Effect::Event(Event::TurnAcknowledged { turn_id }),
        ]
    }

    /// Take every message still waiting; returns their turn IDs.
    pub fn drain(&mut self) -> Vec<String> {
        self.waiting.drain(..).map(|(ids, _)| ids.turn_id).collect()
    }

    /// End the current turn; returns its ID.
    pub fn finish(&mut self) -> Option<String> {
        self.interrupting = false;
        self.stop_held = false;
        self.current.take()
    }
}

/// An ID for the conversation, from one the agent or this driver made up.
pub(super) fn scoped(scope: &str, id: &str) -> String {
    if scope.is_empty() {
        id.to_owned()
    } else {
        format!("{scope}:{id}")
    }
}

pub(super) fn str_at<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(super) fn pretty(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

/// A plain before/after diff: every old line removed, every new line added.
/// Agents report edits as replaced text, not hunks, so this is all that is
/// known without reading the file.
pub(super) fn replace_diff(old: &str, new: &str) -> String {
    let mut out = String::new();
    for line in old.lines() {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in new.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Text from a content value that is a string, a `{type:"text"}` block or a
/// list of such blocks.
pub(super) fn content_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(content_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => match map.get("type").and_then(Value::as_str) {
            Some("text") => str_at(value, "text").to_owned(),
            Some("content") => map.get("content").map(content_text).unwrap_or_default(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}
