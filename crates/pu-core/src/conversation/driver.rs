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

use super::{
    Attachment, Capabilities, Decision, DriverKind, Event, Item, ItemBody, ItemStatus, Mention,
    UserMessage,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GoalCommand {
    Read,
    Set(String),
    Pause,
    Resume,
    Clear,
}

impl GoalCommand {
    pub(super) fn parse(argument: &str) -> Self {
        match argument {
            "" => Self::Read,
            "pause" => Self::Pause,
            "resume" => Self::Resume,
            "clear" => Self::Clear,
            _ => Self::Set(argument.to_owned()),
        }
    }
}

pub(super) fn native_goal(value: &Value) -> Option<super::GoalState> {
    if value.is_null() {
        return Some(super::GoalState::default());
    }
    Some(super::GoalState {
        current: Some(super::Goal {
            objective: value["objective"].as_str()?.to_owned(),
            status: value["status"].as_str()?.to_owned(),
        }),
    })
}

pub(super) fn slash_command(text: &str) -> (Option<&str>, &str) {
    let text = text.trim();
    let Some(command) = text.strip_prefix('/') else {
        return (None, text);
    };
    let (name, arguments) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    ((!name.is_empty()).then_some(name), arguments.trim())
}

pub(super) fn session_commands(commands: &mut Vec<super::SessionCommand>) {
    for (name, description, hint) in [
        ("new", "Start a new session", None),
        ("resume", "Choose an earlier session", Some("[session ID]")),
    ] {
        commands.retain(|command| command.name != name);
        commands.push(super::SessionCommand {
            name: name.into(),
            description: description.into(),
            argument_hint: hint.map(str::to_owned),
            kind: super::CommandKind::Command,
        });
    }
}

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
    /// Use the agent’s native planning mode.
    Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexSandbox {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

impl CodexSandbox {
    pub fn from_flag(value: &str) -> Option<Self> {
        match value {
            "read-only" => Some(Self::ReadOnly),
            "workspace-write" => Some(Self::WorkspaceWrite),
            "danger-full-access" => Some(Self::DangerFullAccess),
            _ => None,
        }
    }

    pub(super) fn thread_value(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }

    pub(super) fn policy_type(self) -> &'static str {
        match self {
            Self::ReadOnly => "readOnly",
            Self::WorkspaceWrite => "workspaceWrite",
            Self::DangerFullAccess => "dangerFullAccess",
        }
    }

    pub(super) fn turn_policy(self) -> Value {
        serde_json::json!({"type": self.policy_type()})
    }
}

#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub cwd: String,
    /// The agent's own session ID to reopen.
    pub resume: Option<String>,
    /// Keep the exact session on a failed reopen until the owner explicitly selects another.
    pub require_exact_resume: bool,
    /// On automatic recovery, initialize but do not create a native session.
    pub restore_only: bool,
    /// Import history when explicitly switching to another native session.
    pub import_history: bool,
    /// Materialize a user-requested empty session so its identity survives restart.
    pub persist_fresh: bool,
    /// A session ID chosen up front, for agents that accept one.
    pub session_id: Option<String>,
    pub permission: PermissionMode,
    pub codex_sandbox: Option<CodexSandbox>,
    pub model: Option<String>,
    /// Unique to this process of the agent. Every ID a driver hands out
    /// carries it, so IDs from one process can never collide with those a
    /// saved conversation already holds from an earlier one.
    pub id_scope: String,
    /// The agent program's version, if the host probed it.
    pub agent_version: Option<String>,
    /// PurePoint-managed workspace guidance. Drivers opt in through native channels.
    pub workspace_instructions: Option<String>,
}

/// IDs the engine assigns to a submitted message and the turn it starts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SendIds {
    pub message_id: String,
    pub turn_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSession {
    pub id: String,
    pub cwd: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalSource {
    ClaudeTranscript,
    OpenCodePlugin,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// One frame for the agent's stdin.
    Write(Value),
    Event(Box<Event>),
    /// The provider owns this input and has supplied no receiving turn.
    NativeInboxAccepted {
        message_id: String,
    },
    /// A native command reached its own completion boundary without a prompt turn.
    ControlComplete {
        message_id: String,
        error: Option<String>,
    },
    NativeSessions {
        request_id: String,
        result: Result<Vec<NativeSession>, String>,
    },
    NativeHistory {
        items: Vec<Item>,
        limited: bool,
    },
    NativeGoalRead {
        source: GoalSource,
        turn_id: String,
    },
    /// Native disposition of a steer whose fallback queue is owned by the host.
    Steer {
        message_id: String,
        outcome: super::SteerOutcome,
        fallback: bool,
    },
}

impl Effect {
    pub fn event(event: Event) -> Self {
        Self::Event(Box::new(event))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DriverError {
    #[error("no pending request with id {0}")]
    UnknownRequest(String),
    #[error("{0}")]
    InvalidDecision(String),
    #[error("message is empty")]
    EmptyMessage,
    /// The agent has no such control (CONV-005: reported, never emulated).
    #[error("this agent does not support {0}")]
    Unsupported(&'static str),
    /// No message with this ID is waiting in the driver.
    #[error("no queued message with id {0}")]
    UnknownQueued(String),
    #[error("delivery of queued message {0} is in flight")]
    QueuedInFlight(String),
}

/// Host-owned attachment content, in the same order as the message metadata.
#[derive(Debug, Clone)]
pub enum PreparedAttachment {
    Bytes(std::sync::Arc<[u8]>),
    PrivatePath(String),
}

pub trait Driver: Send {
    fn kind(&self) -> DriverKind;

    fn can_mutate_active_goal(&self, _message: &UserMessage) -> bool {
        false
    }

    fn mutate_active_goal(
        &mut self,
        _ids: SendIds,
        _message: &UserMessage,
    ) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("changing an active goal"))
    }
    fn capabilities(&self) -> Capabilities;
    /// Args appended to the agent's configured command.
    fn launch_args(&self) -> Vec<String>;
    /// Frames to write as soon as the process is up.
    fn start(&mut self) -> Vec<Effect>;
    /// Explicit chat input can create a session if automatic recovery deferred it.
    fn activate(&mut self) -> Vec<Effect> {
        Vec::new()
    }
    /// Discard a never-used native session, where the agent supports it.
    fn discard_unused_session(&mut self) -> Option<serde_json::Value> {
        None
    }
    /// True while waiting on the agent's initial protocol handshake.
    fn starting(&self) -> bool {
        false
    }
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
    /// The current process confirmed a native session independently of a turn.
    fn session_opened(&self) -> bool {
        false
    }
    fn list_sessions(&mut self, _request_id: String) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("listing native sessions"))
    }
    /// Native working directory confirmed by the open response, when supplied.
    fn native_cwd(&self) -> Option<&str> {
        None
    }
    fn goal_source(&self) -> Option<GoalSource> {
        None
    }

    // Conversation controls (protocol 17). Each defaults to "unsupported";
    // a driver overrides only what its agent was proven to take, and reports
    // the matching capability.

    /// Submit a message with attachments and mentions. Without either it is
    /// [`send`](Self::send); a driver that takes them overrides this.
    fn send_message(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
    ) -> Result<Vec<Effect>, DriverError> {
        if !message.attachments.is_empty() {
            return Err(DriverError::Unsupported("attachments"));
        }
        if !message.mentions.is_empty() {
            return Err(DriverError::Unsupported("mentions"));
        }
        self.send(ids, &message.text)
    }
    /// Submit a message with attachment content prepared by the host.
    fn send_prepared(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Vec<Effect>, DriverError> {
        if !attachments.is_empty() {
            return Err(DriverError::Unsupported("attachments"));
        }
        self.send_message(ids, message)
    }

    /// Change the model (`Capabilities::set_model`).
    fn set_model(&mut self, _model: &str) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("changing the model"))
    }
    /// The host has already validated this selection against its saved model list.
    fn set_listed_model(&mut self, model: &str) -> Result<Vec<Effect>, DriverError> {
        self.set_model(model)
    }
    /// Change the mode (`Capabilities::set_mode`).
    fn set_mode(&mut self, _mode: &str) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("changing the mode"))
    }
    /// Hand a message the driver holds (its message ID) to the agent now,
    /// into or ahead of the running turn (`Capabilities::steer`).
    fn send_now(&mut self, _queued_id: &str) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("sending a queued message now"))
    }
    /// Whether this message can join the active turn without cancelling work.
    fn can_follow_up(&self, _message: &UserMessage) -> bool {
        false
    }
    /// Send follow-up input through a transport that leaves current tools running.
    fn follow_up_prepared(
        &mut self,
        _ids: SendIds,
        _message: &UserMessage,
        _attachments: &[PreparedAttachment],
    ) -> Result<Option<Vec<Effect>>, DriverError> {
        Ok(None)
    }
    /// The provider owns this input and is waiting for a delivery boundary.
    fn follow_up_queued(&self, _message_id: &str) -> bool {
        false
    }
    /// Try joining or interrupting an acknowledged turn. An absent result
    /// leaves the original message in the host's FIFO.
    fn can_steer(&self, _message: &UserMessage) -> bool {
        false
    }
    fn steer_prepared(
        &mut self,
        _ids: SendIds,
        _message: &UserMessage,
        _attachments: &[PreparedAttachment],
    ) -> Result<Option<Vec<Effect>>, DriverError> {
        Ok(None)
    }
    /// Release a timed-out RPC without resending its input.
    fn abandon_steer(&mut self, _message_id: &str) {}
    /// Drop a message the driver holds or has handed to the agent's own queue.
    fn cancel_queued(&mut self, _queued_id: &str) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("removing a queued message"))
    }
    /// Compact the conversation (`Capabilities::compact`).
    fn compact(&mut self) -> Result<Vec<Effect>, DriverError> {
        Err(DriverError::Unsupported("compacting"))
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
        self.submit_parts(ids, text, None, None)
    }

    pub fn submit_message(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
    ) -> Result<Effect, DriverError> {
        self.submit_parts(
            ids,
            &message.text,
            (!message.attachments.is_empty()).then(|| message.attachments.clone()),
            (!message.mentions.is_empty()).then(|| message.mentions.clone()),
        )
    }

    fn submit_parts(
        &mut self,
        ids: SendIds,
        text: &str,
        attachments: Option<Vec<Attachment>>,
        mentions: Option<Vec<Mention>>,
    ) -> Result<Effect, DriverError> {
        if text.trim().is_empty() && attachments.is_none() && mentions.is_none() {
            return Err(DriverError::EmptyMessage);
        }
        let item = Item {
            id: ids.message_id.clone(),
            turn_id: Some(ids.turn_id.clone()),
            status: ItemStatus::Completed,
            body: ItemBody::UserMessage {
                text: text.to_owned(),
                attachments,
                mentions,
            },
            parent_item_id: None,
            sender: None,
            started_at_ms: None,
            ended_at_ms: None,
        };
        self.waiting.push_back((ids, text.to_owned()));
        Ok(Effect::event(Event::Item { item }))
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
        Some((Effect::event(Event::TurnAcknowledged { turn_id }), stop))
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
            Effect::event(Event::TurnStarted {
                started_at_ms: None,
                turn_id: turn_id.clone(),
            }),
            Effect::event(Event::TurnAcknowledged { turn_id }),
        ]
    }

    /// Take back a message still waiting, by its message ID, so a driver can
    /// send it now or drop it.
    #[allow(dead_code)] // for drivers' `send_now` and `cancel_queued`
    pub fn withdraw(&mut self, message_id: &str) -> Option<(SendIds, String)> {
        let at = self
            .waiting
            .iter()
            .position(|(ids, _)| ids.message_id == message_id)?;
        self.waiting.remove(at)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A driver with only the required methods, to see the defaults.
    struct Bare {
        sent: Vec<String>,
    }

    impl Driver for Bare {
        fn kind(&self) -> DriverKind {
            DriverKind::Acp
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn launch_args(&self) -> Vec<String> {
            Vec::new()
        }
        fn start(&mut self) -> Vec<Effect> {
            Vec::new()
        }
        fn handle(&mut self, _frame: &Value) -> Vec<Effect> {
            Vec::new()
        }
        fn send(&mut self, _ids: SendIds, text: &str) -> Result<Vec<Effect>, DriverError> {
            self.sent.push(text.to_owned());
            Ok(Vec::new())
        }
        fn interrupt(&mut self) -> Vec<Effect> {
            Vec::new()
        }
        fn respond(&mut self, id: &str, _d: &Decision) -> Result<Vec<Effect>, DriverError> {
            Err(DriverError::UnknownRequest(id.into()))
        }
        fn closed(&mut self, _exit_code: Option<i32>) -> Vec<Effect> {
            Vec::new()
        }
        fn busy(&self) -> bool {
            false
        }
    }

    fn ids() -> SendIds {
        SendIds {
            message_id: "m1".into(),
            turn_id: "t1".into(),
        }
    }

    #[test]
    fn given_claude_plan_mode_should_request_native_plan_permissions() {
        let mut driver = open(
            DriverKind::Claude,
            OpenOptions {
                permission: PermissionMode::Plan,
                ..Default::default()
            },
        );
        assert!(
            driver
                .launch_args()
                .windows(2)
                .any(|pair| pair == ["--permission-mode", "plan"])
        );
        assert!(driver.start().iter().any(|effect| matches!(effect, Effect::Write(frame)
            if frame["request"] == serde_json::json!({"subtype":"set_permission_mode", "mode":"plan"}))));
    }

    #[test]
    fn given_codex_plan_mode_should_start_a_read_only_plan_turn() {
        use serde_json::json;

        let mut driver = open(
            DriverKind::Codex,
            OpenOptions {
                permission: PermissionMode::Plan,
                ..Default::default()
            },
        );
        driver.start();
        driver.handle(&json!({"id":1, "result":{}}));
        // A server that declines the baseline probe must still open Plan read-only.
        let open_thread = driver.handle(&json!({"id":2, "error":{"message":"probe unavailable"}}));
        assert!(
            open_thread
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["method"] == "thread/start" && frame["params"]["sandbox"] == "read-only"))
        );
        driver
            .handle(&json!({"id":3, "result":{"thread":{"id":"abc"}, "model":"configured-model"}}));

        let effects = driver.send(ids(), "plan the change").unwrap();
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["method"] == "turn/start"
                && frame["params"]["sandboxPolicy"] == json!({"type":"readOnly"})
                && frame["params"]["collaborationMode"]
                    == json!({"mode":"plan","settings":{"model":"configured-model","reasoning_effort":null}})))
        );
    }

    #[test]
    fn given_acp_plan_mode_should_confirm_it_before_forwarding_the_prompt() {
        use serde_json::json;

        let mut driver = open(
            DriverKind::Acp,
            OpenOptions {
                permission: PermissionMode::Plan,
                ..Default::default()
            },
        );
        driver.start();
        driver.send(ids(), "plan the change").unwrap();
        driver.handle(&json!({"id":1, "result":{"protocolVersion":1}}));
        let effects = driver.handle(&json!({"id":2, "result":{
            "sessionId":"abc", "configOptions":[{"id":"mode", "category":"mode"}]
        }}));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["method"] == "session/set_config_option"
                && frame["params"] == json!({"sessionId":"abc","configId":"mode","value":"plan"})))
        );
        assert!(!effects.iter().any(
            |effect| matches!(effect, Effect::Write(frame) if frame["method"] == "session/prompt")
        ));

        let effects = driver.handle(&json!({"id":3, "result":{
            "configOptions":[{"id":"mode","category":"mode","currentValue":"plan"}]
        }}));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["method"] == "session/prompt"))
        );
    }

    #[test]
    fn given_a_driver_without_controls_should_report_each_as_unsupported() {
        // given
        let mut driver = Bare { sent: Vec::new() };

        // then
        assert!(matches!(
            driver.set_model("m"),
            Err(DriverError::Unsupported(_))
        ));
        assert!(matches!(
            driver.set_mode("ask"),
            Err(DriverError::Unsupported(_))
        ));
        assert!(matches!(
            driver.send_now("q1"),
            Err(DriverError::Unsupported(_))
        ));
        assert!(matches!(
            driver.cancel_queued("q1"),
            Err(DriverError::Unsupported(_))
        ));
        assert!(matches!(driver.compact(), Err(DriverError::Unsupported(_))));
    }

    #[test]
    fn given_a_text_only_message_should_send_it_as_plain_text_by_default() {
        // given
        let mut driver = Bare { sent: Vec::new() };
        let message = UserMessage {
            text: "hello".into(),
            ..Default::default()
        };

        // when
        driver.send_message(ids(), &message).unwrap();

        // then
        assert_eq!(driver.sent, ["hello"]);
    }

    #[test]
    fn given_an_attachment_for_a_driver_that_takes_none_should_refuse_it_and_send_nothing() {
        // given
        let mut driver = Bare { sent: Vec::new() };
        let message = UserMessage {
            text: "look".into(),
            attachments: vec![super::super::Attachment {
                path: "/tmp/a.png".into(),
                mime: "image/png".into(),
            }],
            ..Default::default()
        };

        // when
        let result = driver.send_message(ids(), &message);

        // then
        assert_eq!(result, Err(DriverError::Unsupported("attachments")));
        assert!(driver.sent.is_empty());
    }

    #[test]
    fn given_waiting_messages_should_withdraw_one_by_message_id_and_keep_the_rest_in_order() {
        // given
        let mut turns = Turns::default();
        for n in 1..=3 {
            let ids = SendIds {
                message_id: format!("m{n}"),
                turn_id: format!("t{n}"),
            };
            turns.submit(ids, &format!("text {n}")).unwrap();
        }

        // when
        let taken = turns.withdraw("m2");
        let missing = turns.withdraw("m9");

        // then
        assert_eq!(
            taken.map(|(ids, text)| (ids.turn_id, text)),
            Some(("t2".into(), "text 2".into()))
        );
        assert!(missing.is_none());
        assert_eq!(turns.next().map(|(turn, _)| turn), Some("t1".into()));
        assert_eq!(turns.finish(), Some("t1".into()));
        assert_eq!(turns.next().map(|(turn, _)| turn), Some("t3".into()));
    }
}
