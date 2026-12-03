//! The canonical conversation model: one shape for every agent the daemon
//! drives over a structured protocol.
//!
//! Everything here is pure. Drivers (`claude`, `codex`, `acp`) turn native
//! protocol frames into [`Event`]s; [`Conversation`] folds events into a
//! [`Snapshot`]. Processes, pipes and files are the engine's job.

pub mod acp;
mod acp_form;
pub mod claude;
pub mod codex;
pub mod driver;
pub mod input;
mod reduce;
#[cfg(test)]
mod replay;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use driver::{
    CodexSandbox, Driver, DriverError, Effect, OpenOptions, PermissionMode, PreparedAttachment,
    SendIds,
};
pub use input::{Attachment, Mention, Sender, SenderSource, UserMessage};
pub use reduce::Conversation;

pub const CONVERSATION_SCHEMA_VERSION: u32 = 1;
/// Maximum number of transcript items retained by the daemon.
pub const MAX_TRANSCRIPT_ITEMS: usize = 5_000;

/// Which protocol the daemon speaks to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    /// Claude Code's `stream-json` input/output with its control channel.
    Claude,
    /// Codex `app-server` JSON-RPC.
    Codex,
    /// Agent Client Protocol: OpenCode, Gemini, Cursor and any other ACP agent.
    Acp,
}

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

/// The first dotted number in a version string, as comparable parts.
pub fn version_parts(text: &str) -> Option<Vec<u64>> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|part| part.contains('.') && part.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(|part| part.split('.').filter_map(|n| n.parse().ok()).collect())
}

impl DriverKind {
    /// The driver an agent type uses by default, if it has one.
    pub fn for_agent(agent_type: &str) -> Option<Self> {
        match agent_type {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "opencode" | "gemini" | "cursor" => Some(Self::Acp),
            _ => None,
        }
    }

    /// Args that put the agent's own command into its structured mode.
    pub fn default_protocol_args(agent_type: &str) -> &'static [&'static str] {
        match agent_type {
            "codex" => &["app-server"],
            "opencode" | "cursor" => &["acp"],
            "gemini" => &["--experimental-acp"],
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Read,
    Search,
    Edit,
    Execute,
    Fetch,
    Think,
    Agent,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Add,
    Modify,
    Delete,
}

/// One file touched by an edit. `diff` holds lines prefixed `+`, `-` or a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
    pub diff: String,
    /// The same change with line numbers, when the agent gave them. Empty
    /// when it did not; `diff` is always there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<Hunk>,
}

/// One contiguous part of a file change, as a unified diff's `@@ -old_start,old_lines
/// +new_start,new_lines @@` header says. `lines` are prefixed `+`, `-` or a
/// space; line numbers start at 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<String>,
}

/// One page a web search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WebResult {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanEntry {
    pub text: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// What an item is. Unknown native tools become `Tool`, never an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemBody {
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        attachments: Option<Vec<Attachment>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        mentions: Option<Vec<Mention>>,
    },
    AssistantMessage {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Command {
        command: String,
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        exit_code: Option<i32>,
    },
    FileChange {
        changes: Vec<FileChange>,
    },
    Tool {
        name: String,
        category: ToolCategory,
        /// Short human label, e.g. the path read or the pattern searched.
        title: String,
        input: String,
        output: String,
    },
    Plan {
        entries: Vec<PlanEntry>,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    WebSearch {
        query: String,
        #[serde(default)]
        results: Vec<WebResult>,
    },
    /// The agent summarized the conversation so far to free its context.
    Compaction {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        summary: Option<String>,
    },
    /// Work handed to another agent. Its own items name this one in
    /// `parent_item_id`.
    Subagent {
        title: String,
        /// Which kind of agent, when the agent says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        agent: Option<String>,
    },
    /// An item type added after this client was built (CONV-006): read so
    /// the rest of the conversation still decodes, and shown as nothing.
    /// Never sent.
    #[serde(other)]
    #[cfg_attr(feature = "ts", ts(skip))]
    Unknown,
}

/// One entry in the conversation. Sent whole; the same `id` replaces the
/// earlier copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Item {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub turn_id: Option<String>,
    pub status: ItemStatus,
    /// The subagent item this one was done under, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub parent_item_id: Option<String>,
    /// When the item was first seen. The reducer stamps it if the driver did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub started_at_ms: Option<i64>,
    /// When the item stopped running. The reducer stamps it if the driver did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub ended_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sender: Option<Sender>,
    #[serde(flatten)]
    pub body: ItemBody,
}

impl Item {
    /// An item with no parent and no times yet.
    pub fn new(
        id: impl Into<String>,
        turn_id: Option<String>,
        status: ItemStatus,
        body: ItemBody,
    ) -> Self {
        Self {
            id: id.into(),
            turn_id,
            status,
            sender: None,
            parent_item_id: None,
            started_at_ms: None,
            ended_at_ms: None,
            body,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Command,
    FileChange,
    Tool,
    Question,
    Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum OptionKind {
    AllowOnce,
    AllowSession,
    AllowAlways,
    Deny,
    Cancel,
    Other,
}

/// A choice the agent offers. `id` is the agent's own option ID where it has
/// one, and is what a [`Decision`] sends back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RequestOption {
    pub id: String,
    pub label: String,
    pub kind: OptionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Question {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub allow_custom: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Pending,
    Resolved,
    Cancelled,
}

/// Something the agent is waiting on a person for: an approval or a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RuntimeRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub turn_id: Option<String>,
    /// The tool item this request is about, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub item_id: Option<String>,
    pub kind: RequestKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<RequestOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    pub status: RequestStatus,
}

/// A person's answer to a [`RuntimeRequest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Decision {
    /// One of the request's option IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub option_id: Option<String>,
    /// Question ID to chosen labels (or typed text).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, Vec<String>>,
    /// Free text, such as the reason for a denial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
    Interrupted,
}

/// Why a turn failed, when the agent said enough to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The account's plan or rate limit is used up.
    UsageLimit,
    /// The agent is not signed in, or its sign-in was refused.
    Auth,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Turn {
    pub id: String,
    pub status: TurnStatus,
    /// False from the moment a message is submitted until the agent shows
    /// it has taken it. Until then the turn is starting, not working.
    #[serde(default = "crate::serde_defaults::default_true")]
    pub acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub failure: Option<FailureKind>,
    /// When a usage limit resets, if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub retry_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub stop_reason: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub ended_at_ms: Option<i64>,
    /// What this turn used, when the agent said at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub usage: Option<Usage>,
}

/// Facts about the agent's own session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Thread {
    pub driver: DriverKind,
    /// The agent's own session or thread ID: the resume key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub native_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub model: Option<String>,
    /// The agent program's version, as it reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agent_version: Option<String>,
}

/// What this agent supports. Clients show only what is true here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Capabilities {
    /// Reply text arrives as it is written.
    #[serde(default)]
    pub streaming: bool,
    /// A running turn can be stopped without ending the session.
    #[serde(default)]
    pub interrupt: bool,
    /// Approval requests can be answered.
    #[serde(default)]
    pub approvals: bool,
    /// Multiple-choice questions can be answered.
    #[serde(default)]
    pub questions: bool,
    /// The session can be reopened after the process exits.
    #[serde(default)]
    pub resume: bool,
    /// The model can be changed during the session.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub set_model: bool,
    /// The mode (such as the permission mode) can be changed during the session.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub set_mode: bool,
    /// Images can be sent with a message.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub attachments: bool,
    /// A queued message can be sent into the running turn.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub steer: bool,
    /// Ordinary input can join the current turn without interrupting tools.
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub native_follow_up: bool,
    /// The conversation can be compacted on request.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub compact: bool,
    /// The agent reports what the session cost.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub cost: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    Command,
    Skill,
    Agent,
}

/// Something the person can invoke with `/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionCommand {
    /// Without the leading `/`.
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// What to type after the name, e.g. `<file>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub argument_hint: Option<String>,
    pub kind: CommandKind,
}

/// A model the agent offers. `id` is what a model change sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModelOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub description: Option<String>,
}

/// A mode the agent offers, such as a permission mode. `id` is what a mode change sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModeOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub description: Option<String>,
}

/// Tokens one span of work used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TokenCounts {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub input_tokens: u64,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub output_tokens: u64,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub cache_read_tokens: u64,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub cache_write_tokens: u64,
    /// Output spent on reasoning, when the agent counts it apart (Codex).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub reasoning_tokens: u64,
}

/// An amount of money in the agent's own currency, such as `USD`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Cost {
    pub amount: f64,
    pub currency: String,
}

/// Tokens used, how full the context is, and what it cost.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Usage {
    /// Everything so far in the session (Claude's `result`, Codex `total`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub total: Option<TokenCounts>,
    /// The most recent model call or turn (Codex `last`, Claude per message).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub last: Option<TokenCounts>,
    /// Tokens now in the context.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub context_used: u64,
    /// The context's size, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub context_window: Option<u64>,
    /// What the session has cost so far, only when the agent reports cost
    /// (`Capabilities::cost`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cost: Option<Cost>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RateLimitStatus {
    Ok,
    /// Close to the limit.
    Warning,
    /// At the limit: turns are refused until it resets.
    Limited,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RateLimit {
    pub status: RateLimitStatus,
    /// How much of the limit is used, from 0 to 1, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub utilization: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub resets_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum McpServerStatus {
    Connected,
    Failed,
    Pending,
    Disabled,
    /// Waiting for the person to sign the server in.
    NeedsAuth,
    /// Any status this build does not know.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct McpServer {
    pub name: String,
    pub status: McpServerStatus,
}

/// The account the agent is signed into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Account {
    /// What to show for it, such as an email address.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub plan: Option<String>,
}

/// Provider-reported state, scoped to the current native session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Goal {
    pub objective: String,
    pub status: String,
}

/// An empty current goal means the provider confirmed that it has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GoalState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub current: Option<Goal>,
}

/// What the agent has said about its session: title, what can be invoked,
/// models, modes, usage and account. Every field is empty until it says.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub goal: Option<GoalState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<SessionCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub current_model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<ModeOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub current_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rate_limit: Option<RateLimit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub account: Option<Account>,
}

impl SessionInfo {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A change to [`SessionInfo`]: fields left out keep their old value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionInfoUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub goal: Option<GoalState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub commands: Option<Vec<SessionCommand>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub models: Option<Vec<ModelOption>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub current_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub modes: Option<Vec<ModeOption>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub current_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rate_limit: Option<RateLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub mcp_servers: Option<Vec<McpServer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub account: Option<Account>,
}

impl SessionInfo {
    /// Apply an update field by field. Returns whether anything changed.
    pub fn merge(&mut self, update: &SessionInfoUpdate) -> bool {
        let before = self.clone();
        fn set<T: Clone>(field: &mut T, value: &Option<T>) {
            if let Some(value) = value {
                *field = value.clone();
            }
        }
        fn set_some<T: Clone>(field: &mut Option<T>, value: &Option<T>) {
            if value.is_some() {
                field.clone_from(value);
            }
        }
        set_some(&mut self.title, &update.title);
        set(&mut self.commands, &update.commands);
        set(&mut self.models, &update.models);
        set_some(&mut self.current_model, &update.current_model);
        set(&mut self.modes, &update.modes);
        set_some(&mut self.current_mode, &update.current_mode);
        set_some(&mut self.usage, &update.usage);
        set_some(&mut self.rate_limit, &update.rate_limit);
        set(&mut self.mcp_servers, &update.mcp_servers);
        set_some(&mut self.account, &update.account);
        set_some(&mut self.goal, &update.goal);
        *self != before
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum QueueState {
    /// The daemon still holds it: removing it just drops it.
    #[default]
    Held,
    /// Given to the agent, which queued it itself (Claude): removing it asks
    /// the agent to cancel it.
    HandedOver,
}

/// A message the person sent while a turn was running, waiting its turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct QueuedMessage {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub state: QueueState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sender: Option<Sender>,
}

/// A retained receipt for one submitted message, even after newer turns run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Delivery {
    pub request_id: String,
    pub message_id: String,
    /// The turn reserved when the message was queued. This ID is never reassigned.
    pub turn_id: String,
    /// Set if native steering admits the message to an already running turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub accepted_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub steer_outcome: Option<SteerOutcome>,
    /// The provider accepted the input into its inbox without identifying a receiving turn.
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub native_inbox_accepted: bool,
    pub state: DeliveryState,
    #[serde(default)]
    pub acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub stop_reason: Option<String>,
}

/// Evidence for follow-up or explicit steering, independent of the turn result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SteerOutcome {
    Pending,
    JoinedRunningTurn,
    InterruptedAndSentNext,
    QueuedForNextTurn,
    Uncertain,
}

impl Delivery {
    pub fn pending(&self) -> bool {
        !self.native_inbox_accepted && self.state.pending()
    }

    pub fn effective_turn_id(&self) -> &str {
        self.accepted_turn_id.as_deref().unwrap_or(&self.turn_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Queued,
    Starting,
    Accepted,
    Completed,
    Failed,
    Interrupted,
    Uncertain,
    Withdrawn,
}

impl DeliveryState {
    pub fn pending(self) -> bool {
        matches!(self, Self::Queued | Self::Starting | Self::Accepted)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Snapshot {
    pub schema_version: u32,
    pub agent_id: String,
    /// Increases by one with every change; clients use it to detect gaps.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub revision: u64,
    pub thread: Thread,
    pub capabilities: Capabilities,
    /// The current turn, or the last one that ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub turn: Option<Turn>,
    pub items: Vec<Item>,
    /// Requests still waiting for an answer.
    pub requests: Vec<RuntimeRequest>,
    #[serde(default, skip_serializing_if = "SessionInfo::is_empty")]
    pub session: SessionInfo,
    /// Messages waiting for the running turn to end, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<QueuedMessage>,
    /// Total number of queued messages when returning a bounded queue preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub queued_total: Option<usize>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<std::collections::BTreeMap<String, Delivery>>", optional)
    )]
    pub deliveries: std::collections::BTreeMap<String, Delivery>,
    /// Older items left out because the client asked for the newest only.
    #[serde(default, skip_serializing_if = "crate::conversation::is_zero")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub omitted_items: u64,
}

pub(crate) fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Snapshot {
    /// Remove the oldest items beyond this limit and return the number removed.
    pub fn retain_latest_items(&mut self, limit: usize) -> usize {
        let removed = self.items.len().saturating_sub(limit);
        self.items.drain(..removed);
        removed
    }

    /// The same conversation with only its newest `limit` items.
    pub fn tail(mut self, limit: usize) -> Self {
        self.omitted_items += self.retain_latest_items(limit) as u64;
        self
    }

    pub fn is_running(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|t| t.status == TurnStatus::Running)
    }
}

/// One change to a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Thread {
        thread: Thread,
    },
    TurnStarted {
        turn_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
        started_at_ms: Option<i64>,
    },
    /// The agent has taken the turn's message: it is now working on it.
    TurnAcknowledged {
        turn_id: String,
    },
    TurnEnded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        stop_reason: Option<String>,
        turn_id: String,
        status: TurnStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
        ended_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        failure: Option<FailureKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
        retry_at_ms: Option<i64>,
        /// What the turn used, when the agent said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        usage: Option<Usage>,
    },
    /// What the agent supports, once it has said (some only say after a handshake).
    Capabilities {
        capabilities: Capabilities,
    },
    /// Insert the item, or replace the one with the same ID.
    Item {
        item: Item,
    },
    /// Append to an item's text (message, reasoning) or output (command, tool).
    TextDelta {
        item_id: String,
        text: String,
    },
    /// Insert or replace a request. One that is no longer pending is removed.
    Request {
        request: RuntimeRequest,
    },
    /// Merge into the session info: fields left out keep their old value.
    SessionInfo {
        session: Box<SessionInfoUpdate>,
    },
    /// Add a message to the end of the queue, or replace the one with its ID.
    Queued {
        message: QueuedMessage,
    },
    /// The queued message left the queue: sent, steered in or withdrawn.
    Unqueued {
        id: String,
    },
    Delivery {
        delivery: Box<Delivery>,
    },
    /// Internal signal to replace the transcript with a fresh snapshot.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    SnapshotChanged,
    /// An event type added after this client was built (CONV-006): read so
    /// the rest of the stream still decodes, and ignored. Never sent.
    #[serde(other)]
    #[cfg_attr(feature = "ts", ts(skip))]
    Unknown,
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
