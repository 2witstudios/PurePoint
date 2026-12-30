//! Hosts agents the daemon drives over a structured protocol instead of a
//! terminal.
//!
//! One [`ChatSession`] per chat agent. It owns the conversation state, starts
//! the agent's process with piped stdio, writes the driver's frames
//! to its stdin and feeds each stdout line back to the driver. The process is
//! disposable: it is stopped when idle and reopened from the agent's own
//! session ID on the next message.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use pu_core::conversation::{
    ActionReply, ActionToken, Capabilities, ConversationAction, SessionOrigin,
};
use pu_core::conversation::{
    CodexSandbox, Conversation, Decision, Delivery, DeliveryState, Driver, DriverError, DriverKind,
    Effect, Event, ItemBody, ItemStatus, NoticeLevel, OpenOptions, PermissionMode, QueueState,
    QueuedMessage, RequestStatus, RuntimeRequest, SendIds, SenderSource, Snapshot, SteerOutcome,
    Thread, TurnStatus, UserMessage, driver,
};
#[cfg(all(test, unix))]
use pu_core::{canon::CanonicalPath, conversation::PreparedAttachment};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot, watch};

use crate::chat_revision::RevisionWindow;

#[path = "chat_person.rs"]
pub(crate) mod person;
#[path = "chat_sessions.rs"]
mod sessions;
#[path = "chat_signed.rs"]
pub(crate) mod signed;
#[cfg(all(test, unix))]
pub(crate) use sessions::tests::CODEX as FAKE_CODEX;
#[path = "chat_store.rs"]
pub(crate) mod disk;
#[path = "chat_transfer.rs"]
mod transfer;
pub(crate) use transfer::{Ask, TransferError};

/// How long a process with nothing to do is kept before it is stopped, for
/// launches that ask to be stopped when idle (`Launch::idle_stop`).
#[cfg(test)]
pub(crate) const IDLE_STOP: Duration = Duration::from_secs(15 * 60);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const WAIT_FOR_BACKGROUND_START: Duration = Duration::from_secs(20);
const EMPTY_SESSION_DELETE_TIMEOUT: Duration = Duration::from_millis(400);
const STOP_GRACE: Duration = Duration::from_secs(3);
const STDERR_TAIL_LINES: usize = 20;
/// A single frame larger than this is skipped.
const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(150);
/// How long after a failed save it is tried again, if nothing changed since.
#[cfg(not(test))]
const SAVE_RETRY: Duration = Duration::from_secs(5);
#[cfg(test)]
const SAVE_RETRY: Duration = Duration::from_millis(300);
/// How long retiring a chat waits for its last save. A writer still running
/// then is handed to the engine as a [`LateWriter`].
#[cfg(not(test))]
const RETIRE_LIMIT: Duration = Duration::from_secs(10);
#[cfg(test)]
pub(crate) const RETIRE_LIMIT: Duration = Duration::from_millis(500);
/// What a daemon shutting down keeps back from stopping a chat agent, so its
/// conversation can still be saved: the save debounce, then the write.
pub(crate) const FLUSH_RESERVE: Duration = Duration::from_millis(400);
/// How long a stop waits for the agent to end the turn before the process is stopped.
#[cfg(not(test))]
const STOP_PATIENCE: Duration = Duration::from_secs(10);
/// Short in tests, which use an agent that never answers a stop.
#[cfg(test)]
const STOP_PATIENCE: Duration = Duration::from_millis(150);
/// How many recent changes are kept for clients that poll.
const RECENT_UPDATES: usize = 2048;
/// The frame log starts a new file past this size, keeping one older one.
const MAX_FRAME_LOG_BYTES: u64 = 8 * 1024 * 1024;
/// How long to keep reading stdout after the agent has exited.
const EXIT_DRAIN: Duration = Duration::from_millis(200);
/// How many sent messages are remembered whole (attachments included) for retry.
const REMEMBERED_SENDS: usize = 16;
/// What a queued compaction shows as in `queued`.
const COMPACT_TEXT: &str = "/compact";
/// How long an action waits for the agent's answer before reporting it never came.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Everything needed to start the agent's process.
#[derive(Debug, Clone)]
pub struct Launch {
    pub kind: DriverKind,
    /// The known agent (`AGENTS`) whose own program this is, if it is one.
    pub known_agent: Option<String>,
    pub command: String,
    pub project_program: bool,
    /// Args before the driver's own.
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub permission: PermissionMode,
    pub codex_sandbox: Option<CodexSandbox>,
    pub model: Option<String>,
    /// Remote Control asked for in the launch flags (Claude).
    pub remote_control: Option<pu_core::conversation::RemoteControl>,
    /// Allow Claude's safety-check asks while its current mode is bypass
    /// permissions (a Claude chat launched with bypass permissions).
    pub allow_safety_checks: bool,
    /// Shown once in the conversation: launch flags chat mode cannot
    /// honour, and why.
    pub launch_notes: Vec<String>,
    /// A session ID chosen at spawn, for agents that accept one.
    pub session_id: Option<String>,
    /// Set when this chat was made to open an existing native session or a
    /// fork of one (`open_session`, `fork`).
    pub origin: Option<pu_core::conversation::SessionOrigin>,
    /// Capabilities the host serves for this agent type (its action routes).
    pub host_capabilities: Capabilities,
    /// The agent program's version, if it was probed.
    pub version: Option<String>,
    /// Shown once in the conversation: the installed agent is older than
    /// the one this chat mode was tested with.
    pub version_note: Option<String>,
    pub(crate) workspace_context: Option<crate::engine::workspace_context::WorkspaceContext>,
    /// PurePoint's own tools, given to each process the chat starts.
    pub tools: Option<crate::agent_tools::AgentTools>,
    /// Stop the process after this long with nothing to do. `None` keeps it
    /// running between turns for as long as the agent is in play, so what
    /// the agent left running (background shell commands, watches, session
    /// jobs) keeps running too. Even when set, a process that still has
    /// processes of its own running is never stopped for being idle.
    pub idle_stop: Option<Duration>,
    /// macOS: the host process starts responsible for itself (C14 Rev
    /// 2.2.6), as [`crate::run_responsibility::disclaims`] decides for who
    /// the chat was launched for.
    pub disclaim: bool,
    /// [`pu_core::types::AgentEntry::started_by`] of the chat's agent.
    pub started_by: Vec<String>,
    /// What the agent's role lets it do.
    pub access: Arc<pu_core::roles::Access>,
}

/// One change, with the revision the conversation reached by applying it.
#[derive(Debug, Clone)]
pub struct Update {
    pub revision: u64,
    pub event: Event,
}

/// The start of the request ID of every message a trigger sends.
pub(crate) const TRIGGER_REQUEST: &str = "trigger:";

/// Where a chat keeps the ID of the turn that came with the session it was
/// last switched to.
const SESSION_TURN: &str = "triggers.session_turn";

/// What a chat's triggers need to know about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TriggerView {
    native_session: Option<String>,
    /// The running turn, or the last one.
    pub turn: Option<TriggerTurn>,
    pub running: bool,
    /// A person's answer or a queued message comes before any trigger, and
    /// so does a trigger's message whose turn has yet to start.
    pub waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TriggerTurn {
    pub id: String,
    pub status: TurnStatus,
    pub error: Option<String>,
    /// The chat was switched to the session it ended in.
    pub came_with_session: bool,
    /// A trigger's message started it.
    pub by_trigger: bool,
}

impl TriggerView {
    fn of(inner: &Inner) -> Self {
        let snapshot = inner.conversation.snapshot();
        let came_with_session = inner.host_state.get(SESSION_TURN);
        Self {
            native_session: snapshot.thread.native_session_id.clone(),
            turn: snapshot.turn.as_ref().map(|turn| TriggerTurn {
                id: turn.id.clone(),
                status: turn.status,
                error: turn.error.clone(),
                came_with_session: came_with_session
                    .is_some_and(|id| id.as_str() == Some(&turn.id)),
                by_trigger: snapshot.deliveries.iter().any(|(request, delivery)| {
                    request.starts_with(TRIGGER_REQUEST) && delivery.effective_turn_id() == turn.id
                }),
            }),
            running: snapshot.is_running(),
            waiting: !snapshot.requests.is_empty()
                || !inner.queue.is_empty()
                || snapshot.deliveries.iter().any(|(request, delivery)| {
                    request.starts_with(TRIGGER_REQUEST) && delivery.pending()
                }),
        }
    }

    /// The last turn that ended, or nothing: a running one is still to come.
    pub fn ended_turn(&self) -> String {
        match &self.turn {
            Some(turn) if !self.running => turn.id.clone(),
            _ => String::new(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SubmitMode<'a> {
    Fifo,
    /// Only while the chat is still as `idle` says.
    Trigger {
        idle: &'a TriggerView,
    },
    FollowUp {
        expected_turn: Option<&'a str>,
    },
    Steer {
        expected_turn: Option<&'a str>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("the agent left the observed idle state")]
    TriggerNotIdle,
    #[error("could not start the agent: {0}")]
    Spawn(String),
    /// The host process could not become a run (C12, C14).
    #[error("could not start the agent: {message}")]
    Run { code: String, message: String },
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error("no turn is running")]
    NotRunning,
    #[error("the agent is no longer reading its input, so the answer could not be delivered")]
    NotDelivered,
    /// The agent does not report the capability this needs.
    #[error("this agent does not support {0}")]
    Unsupported(&'static str),
    /// The message is no longer queued: it was removed or has started.
    #[error("no queued message with id {0}")]
    NotQueued(String),
    #[error("no saved attachment at index {1} on conversation item {0}")]
    AttachmentNotFound(String, usize),
    #[error("{0}")]
    InvalidState(String),
    #[error("this request ID already belongs to a different chat payload")]
    RequestConflict,
    #[error("chat delivery could not be saved: {0}")]
    SaveDelivery(String),
    /// The agent, or the host route serving the action, reported a failure.
    #[error("{0}")]
    ActionFailed(String),
    #[error("the agent did not answer {0} within {1} seconds")]
    Timeout(&'static str, u64),
}

/// Work the daemon holds before dispatch, including the next turn's input.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct QueuedEntry {
    ids: SendIds,
    work: Work,
    /// Shown in the snapshot's `queued` list.
    #[serde(skip)]
    shown: bool,
    #[serde(skip)]
    prepared: Option<Vec<Arc<[u8]>>>,
    /// A live turn is eligible only in the process generation where it was observed.
    #[serde(skip)]
    follow_up_turn: Option<String>,
    /// A plain send: it can join the turn an earlier plain send starts.
    /// Everything else (`--queue`, a trigger, a command) has its own turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    joins: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Work {
    Message(UserMessage),
    Compact,
}

impl QueuedEntry {
    fn new(work: Work) -> Self {
        Self {
            ids: SendIds {
                message_id: format!("user-{}", pu_core::id::session_id()),
                turn_id: format!("turn-{}", pu_core::id::session_id()),
            },
            work,
            shown: false,
            prepared: None,
            follow_up_turn: None,
            joins: false,
            request_id: None,
        }
    }

    fn is_a_triggers(&self) -> bool {
        matches!(&self.work, Work::Message(UserMessage { sender: Some(sender), .. })
            if sender.source == SenderSource::Trigger)
    }

    fn text(&self) -> &str {
        match &self.work {
            Work::Message(message) => &message.text,
            Work::Compact => COMPACT_TEXT,
        }
    }

    fn shown_as(&self, state: QueueState) -> QueuedMessage {
        QueuedMessage {
            id: self.ids.message_id.clone(),
            text: self.text().to_owned(),
            state,
            sender: match &self.work {
                Work::Message(message) => message.sender.clone(),
                Work::Compact => None,
            },
        }
    }
}

/// How a process opens the agent's session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenPlan {
    /// Reopen the session the conversation already has.
    Resume,
    /// Start a session. `new_id` drops the ID chosen at spawn, because the
    /// agent could not reopen the session that ID named.
    Fresh { new_id: bool },
}

struct Process {
    driver: Box<dyn Driver>,
    /// Frames for the agent's stdin. A writer task owns the pipe, so a
    /// hung agent can never block the session behind a full pipe.
    stdin: mpsc::UnboundedSender<StdinFrame>,
    /// The task writing those frames; aborted when what it holds must never arrive.
    writer: tokio::task::JoinHandle<()>,
    pid: u32,
    /// Prefix for every ID made up while this process runs.
    scope: String,
    plan: OpenPlan,
    start: Start,
    /// The agent produced content.
    opened: bool,
    /// No person has asked this process to send a turn or change its settings.
    background: bool,
    stopping: bool,
    initialized: watch::Sender<bool>,
    prompted: bool,
    /// The mode it was asked to start in, until it reports that mode. What it
    /// reports before then is its own default, not what the person chose, so
    /// the recovery record keeps this one.
    wanted_mode: Option<String>,
    /// It was started to ask first, or not to open at all.
    must_ask: bool,
    /// Why it has no PurePoint tools, until the person has been told.
    tools_note: Option<String>,
    /// The messages Claude said it queued, and whether that is all it ever
    /// said of them ([`Self::note_queued`]).
    only_queued: BTreeMap<String, bool>,
    /// What keeps everything the agent starts tied to it (see [`Containment`]).
    _containment: Containment,
}

impl Process {
    /// Note what a line of Claude's says of the messages in its queue. Any
    /// other mention of one than that it is queued may mean that it began.
    fn note_queued(&mut self, frame: &serde_json::Value, line: &[u8]) {
        if frame["type"] == "command_lifecycle" && frame["state"] == "queued" {
            if let Some(id) = frame["command_uuid"].as_str() {
                self.only_queued.entry(id.to_owned()).or_insert(true);
            }
            return;
        }
        self.note_named(line);
    }

    /// Whichever queued message this line names may have begun.
    fn note_named(&mut self, line: &[u8]) {
        let mut unbegun = (self.only_queued.iter_mut())
            .filter(|(_, only)| **only)
            .peekable();
        if unbegun.peek().is_none() {
            return;
        }
        let line = String::from_utf8_lossy(line);
        for (id, only) in unbegun {
            *only = !line.contains(id.as_str());
        }
    }

    /// Whether Claude, which is being stopped, says here that it drops a
    /// message it never began. Nobody took that back: it is the daemon's again.
    fn drops_unbegun(&self, frame: &serde_json::Value) -> bool {
        self.stopping
            && frame["type"] == "command_lifecycle"
            && matches!(frame["state"].as_str(), Some("discarded" | "cancelled"))
            && (frame["command_uuid"].as_str()).is_some_and(|id| self.never_began(id))
    }

    /// Whether Claude queued this message and, for all it said, never began it.
    fn never_began(&self, message_id: &str) -> bool {
        self.only_queued.get(message_id) == Some(&true)
    }
}

/// A turn that Claude says was cut off, by a steer or otherwise, didn't fail.
/// Its driver tells that only from an interrupt of its own.
fn cut_off_is_no_failure(frame: &serde_json::Value, effects: &mut [Effect]) {
    let reason = frame["terminal_reason"].as_str().unwrap_or_default();
    if frame["type"] != "result" || !reason.starts_with("aborted") {
        return;
    }
    for effect in effects {
        if let Effect::Event(event) = effect
            && let Event::TurnEnded {
                status,
                error,
                failure,
                retry_at_ms,
                ..
            } = event.as_mut()
            && *status == TurnStatus::Failed
        {
            *status = TurnStatus::Interrupted;
            (*error, *failure, *retry_at_ms) = (None, None, None);
        }
    }
}

/// Why this chat has no PurePoint tools.
fn tools_notice(text: String) -> Effect {
    Effect::event(Event::Item {
        item: notice("tools-note".into(), text),
    })
}

/// Something the person should know about this chat, once per `id`.
fn notice(id: String, text: String) -> pu_core::conversation::Item {
    pu_core::conversation::Item {
        id,
        turn_id: None,
        status: ItemStatus::Completed,
        body: ItemBody::Notice {
            level: NoticeLevel::Warning,
            text,
        },
        sender: None,
        parent_item_id: None,
        started_at_ms: None,
        ended_at_ms: None,
    }
}

/// How to stop the running process, kept outside the session lock so a stop
/// never waits behind anything else.
/// How `supervise` reports the end of a host process: `done` for the
/// session, and the exit for the process's run (C12). A run whose sender is
/// dropped without an exit is recorded as exited with no code.
struct Done {
    done: watch::Sender<bool>,
    exit: watch::Sender<Option<i32>>,
    shutdown_killed: Option<Arc<StdMutex<std::collections::HashSet<u32>>>>,
    /// The file that names this process's MCP servers, for as long as it runs.
    _servers: Option<crate::agent_tools::ServersFile>,
}

impl Done {
    fn send(&self, value: bool) -> Result<(), watch::error::SendError<bool>> {
        self.done.send(value)
    }

    /// Record how the process ended; one the daemon stopped on its way down
    /// is `interrupted`.
    fn exited(&self, pid: u32, code: Option<i32>, shutting_down: bool) {
        if shutting_down && let Some(killed) = &self.shutdown_killed {
            killed.lock().unwrap_or_else(|e| e.into_inner()).insert(pid);
        }
        // With no code (killed by a signal) nothing is sent: the run is
        // recorded with no code once `Done` is dropped.
        if let Some(code) = code {
            let _ = self.exit.send(Some(code));
        }
    }
}

struct Control {
    /// The process generation this controls.
    generation: u64,
    stop: Option<oneshot::Sender<()>>,
    done: watch::Receiver<bool>,
}

struct Inner {
    conversation: Conversation,
    revision_window: Option<RevisionWindow>,
    process: Option<Process>,
    generation: u64,
    allow_background_start: bool,
    shutting_down: bool,
    recovery: Option<Recovery>,
    last_activity: Instant,
    /// Set when the last process could not open the session, so the next
    /// one tries the other way instead of failing the same way forever.
    next_open: Option<OpenPlan>,
    /// The most recent changes, so a client that polls can be sent only
    /// what it has not seen.
    recent: VecDeque<Update>,
    /// What changed, for the transfers sending this conversation now.
    changes: transfer::Changes,
    /// FIFO dispatch input. Only work waiting behind earlier work is mirrored
    /// in the snapshot's `queued` list.
    queue: VecDeque<QueuedEntry>,
    /// The last turn a plain send started, until the agent refuses input to
    /// it. While it runs, the plain sends held behind it can join it.
    open_turn: Option<String>,
    dispatch_queue: bool,
    /// The newest messages sent, by turn ID, for retry.
    sent: VecDeque<(String, UserMessage)>,
    fingerprints: BTreeMap<String, String>,
    explicit_selection: bool,
    session_switch: Option<SessionSwitch>,
    history: BTreeMap<String, Snapshot>,
    session_picker: Option<sessions::SessionPicker>,
    /// What only the person can answer, for as long as it is open.
    person_questions: Vec<person::Asked>,
    /// The same, of what a phone answers with a signature.
    signed_questions: Vec<signed::Asked>,
    /// What wasn't allowed since the person last wrote here.
    person_refused: person::Refused,
    native_list: Option<sessions::SessionListReply>,
    /// Actions handed to the driver and not yet answered, by token. Dropped
    /// when the process stops, which tells each waiter it never will be.
    pending_actions: BTreeMap<ActionToken, oneshot::Sender<Result<ActionReply, String>>>,
    next_action: u64,
    /// Capabilities the host serves itself (an action route), on top of the driver's.
    extra_capabilities: Capabilities,
    /// State a host route keeps with the conversation, by key.
    host_state: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionTarget {
    Fresh,
    Resume(String),
}

struct SessionSwitch {
    target: SessionTarget,
    archived: Option<Snapshot>,
    ids: SendIds,
    staged: Vec<Effect>,
    completed: oneshot::Sender<Result<(), ChatError>>,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

/// The few facts status reports need, readable without awaiting.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub running: bool,
    /// The agent has shown it took the running turn's message.
    pub acknowledged: bool,
    pub turn_id: Option<String>,
    /// How the last turn ended, when none is running.
    pub outcome: Option<pu_core::conversation::TurnStatus>,
    /// Pending requests: ID and whether each is a question.
    pub requests: Vec<(String, bool)>,
    /// Pending requests' text (ID, question or request title), for push
    /// previews. Host-only.
    pub previews: Vec<(String, String)>,
    pub native_session_id: Option<String>,
    pub revision: u64,
}

impl Summary {
    fn of(snapshot: &Snapshot) -> Self {
        let turn = snapshot.turn.as_ref();
        Self {
            running: snapshot.is_running(),
            acknowledged: turn.is_some_and(|t| t.acknowledged),
            turn_id: turn.map(|t| t.id.clone()),
            outcome: turn
                .map(|t| t.status)
                .filter(|s| *s != pu_core::conversation::TurnStatus::Running),
            requests: snapshot
                .requests
                .iter()
                .map(|r| {
                    (
                        r.id.clone(),
                        r.kind == pu_core::conversation::RequestKind::Question,
                    )
                })
                .collect(),
            previews: snapshot
                .requests
                .iter()
                .filter_map(|r| {
                    let text = r
                        .questions
                        .first()
                        .map(|q| q.question.as_str())
                        .filter(|q| !q.trim().is_empty())
                        .unwrap_or(r.title.as_str());
                    let text = crate::signals::preview_text(text);
                    (!text.is_empty()).then(|| (r.id.clone(), text))
                })
                .collect(),
            native_session_id: snapshot.thread.native_session_id.clone(),
            revision: snapshot.revision,
        }
    }
}

/// Where a conversation is saved. One writer task takes the newest snapshot,
/// so saves never land out of order, and it alone touches the file.
#[derive(Debug, Clone, Copy, Default)]
struct Saved {
    /// The revision of the last snapshot written to disk.
    revision: u64,
    /// The newest revision whose write failed, if it is newer than `revision`.
    failed: Option<u64>,
}

/// Daemon-only input kept alongside the public snapshot.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct StoredConversation {
    #[serde(flatten)]
    pub(crate) snapshot: Snapshot,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pending_input: VecDeque<QueuedEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fingerprints: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    explicit_selection: bool,
    /// State a host route keeps with the conversation, by key (such as the
    /// OpenCode route's undone items, for redo).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) host_state: BTreeMap<String, serde_json::Value>,
}

impl StoredConversation {
    pub(crate) fn decode(bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes).or_else(|original| {
            // Early protocol-17 candidates persisted the inbox receipt as two enum
            // variants. Normalize only that exact pair before restoring the chat.
            let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
            let Some(deliveries) = value
                .get_mut("deliveries")
                .and_then(serde_json::Value::as_object_mut)
            else {
                return Err(original);
            };
            let mut migrated = false;
            for receipt in deliveries.values_mut() {
                if receipt["state"] == "handed_off"
                    && receipt["steer_outcome"] == "accepted_by_agent"
                {
                    receipt["state"] = "accepted".into();
                    receipt["native_inbox_accepted"] = true.into();
                    receipt
                        .as_object_mut()
                        .expect("receipt object")
                        .remove("steer_outcome");
                    migrated = true;
                }
            }
            if migrated {
                serde_json::from_value(value)
            } else {
                Err(original)
            }
        })
    }

    pub(crate) fn has_held_message(&self) -> bool {
        self.held().next().is_some()
            || self
                .unlisted_input()
                .any(|(_, receipt)| receipt.state == DeliveryState::Queued)
    }

    /// The listed messages still to be sent. One already dispatched may have
    /// arrived, so loading the chat takes it off the list.
    fn held(&self) -> impl Iterator<Item = &QueuedMessage> {
        let dispatched = |id: &str| {
            let mut receipts = self.snapshot.deliveries.values();
            receipts.any(|it| it.message_id == id && it.state != DeliveryState::Queued)
        };
        let listed = self.snapshot.queued.iter();
        listed.filter(move |row| row.state == QueueState::Held && !dispatched(&row.id))
    }

    /// Take out every message still waiting to be sent, leaving its text in the
    /// chat with `reason`. False when none is waiting.
    pub(crate) fn keep_unsent(&mut self, reason: &str) -> bool {
        let first = self
            .unlisted_input()
            .filter(|(_, receipt)| receipt.state == DeliveryState::Queued)
            .map(|(entry, _)| (entry.ids.message_id.clone(), entry.text().to_owned()));
        let listed = self.held().map(|row| (row.id.clone(), row.text.clone()));
        let waiting: Vec<_> = first.chain(listed).collect();
        if waiting.is_empty() {
            return false;
        }
        for (id, text) in &waiting {
            self.snapshot.items.push(unsent_item(id, text, reason));
            let receipts = self.snapshot.deliveries.values_mut();
            for receipt in receipts.filter(|receipt| receipt.message_id == *id) {
                receipt.state = DeliveryState::Withdrawn;
            }
        }
        let is_waiting = |id: &String| waiting.iter().any(|(waiting, _)| waiting == id);
        self.snapshot
            .queued
            .retain(|message| !is_waiting(&message.id));
        self.pending_input
            .retain(|entry| !is_waiting(&entry.ids.message_id));
        self.snapshot.revision += 1;
        true
    }

    /// The first input can be saved before dispatch without a public queue row.
    /// Its receipt distinguishes work still safe to send from an uncertain write.
    fn unlisted_input(&self) -> impl Iterator<Item = (&QueuedEntry, &Delivery)> {
        self.pending_input.iter().filter_map(|entry| {
            let receipt = self.snapshot.deliveries.get(entry.request_id.as_ref()?)?;
            (receipt.message_id == entry.ids.message_id
                && !self
                    .snapshot
                    .queued
                    .iter()
                    .any(|row| row.id == receipt.message_id))
            .then_some((entry, receipt))
        })
    }

    #[cfg(test)]
    fn clone_for_test(&self) -> Self {
        serde_json::from_value(serde_json::to_value(self).unwrap()).unwrap()
    }

    fn capture(inner: &Inner) -> Self {
        Self {
            snapshot: inner.conversation.snapshot().clone(),
            pending_input: inner.queue.clone(),
            fingerprints: inner.fingerprints.clone(),
            explicit_selection: inner.explicit_selection,
            host_state: inner.host_state.clone(),
        }
    }
}

impl From<Snapshot> for StoredConversation {
    fn from(snapshot: Snapshot) -> Self {
        Self {
            snapshot,
            pending_input: VecDeque::new(),
            fingerprints: BTreeMap::new(),
            explicit_selection: false,
            host_state: BTreeMap::new(),
        }
    }
}

fn unsent_item(message_id: &str, text: &str, reason: &str) -> pu_core::conversation::Item {
    pu_core::conversation::Item::new(
        format!("unsent:{message_id}"),
        None,
        ItemStatus::Completed,
        ItemBody::Notice {
            level: NoticeLevel::Warning,
            text: format!("Not sent: \u{201c}{text}\u{201d}. {reason}"),
        },
    )
}

/// Why a trigger's message waits in [`ChatSession::holds_for_changed_program`].
pub(crate) const PROGRAM_CHANGED: &str = "A trigger is waiting because the project changed the program that runs this agent. Send a message to start the new one.";

/// Private daemon state, separate from the debounced conversation snapshot.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Recovery {
    launch: [u8; 32],
    #[serde(default = "running_by_default")]
    running: bool,
    native: Option<String>,
    acknowledged: bool,
    prompted: bool,
    model: Option<String>,
    mode: Option<String>,
}

fn running_by_default() -> bool {
    true
}

impl Recovery {
    pub(crate) fn is_running(path: &Path) -> bool {
        Self::read(path).is_some_and(|record| record.running)
    }

    fn for_launch(launch: &Launch) -> Option<Self> {
        let mut program_files = Vec::new();
        if launch.project_program {
            let cwd = Path::new(&launch.cwd);
            let path = launch
                .env
                .iter()
                .rev()
                .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
                .map(|(_, value)| value.as_str());
            let executable = which::which_in(&launch.command, path, cwd).ok()?;
            program_files.push(file_identity(&executable)?);
            // Interpreters such as `sh ./agent.sh` are common custom launches.
            program_files.extend(
                launch
                    .args
                    .iter()
                    .map(|arg| cwd.join(arg))
                    .filter(|path| path.is_file())
                    .map(|path| file_identity(&path))
                    .collect::<Option<Vec<_>>>()?,
            );
        }
        let bytes = serde_json::to_vec(&(
            launch.kind,
            &launch.cwd,
            &launch.command,
            &launch.args,
            launch.project_program,
            program_files,
        ))
        .ok()?;
        Some(Self {
            launch: Sha256::digest(bytes).into(),
            running: true,
            native: None,
            acknowledged: false,
            prompted: false,
            model: None,
            mode: None,
        })
    }

    fn read(path: &Path) -> Option<Self> {
        let file = pu_core::private_fs::open_private_no_follow(path).ok()?;
        pu_core::private_fs::check_private_file(&file, path).ok()?;
        serde_json::from_reader(file).ok()
    }
}

fn file_identity(path: &Path) -> Option<(PathBuf, [u8; 32])> {
    use std::io::{BufRead, BufReader};

    let path = pu_core::canon::canonicalize(path).ok()?;
    let file = pu_core::private_fs::open_no_follow(&path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut digest = Sha256::new();
    loop {
        let bytes = reader.fill_buf().ok()?;
        if bytes.is_empty() {
            return Some((path, digest.finalize().into()));
        }
        digest.update(bytes);
        let consumed = bytes.len();
        reader.consume(consumed);
    }
}

/// Put the extension that makes pi ask before it runs a tool where pi can
/// load it: `~/.pu/pi`, by the home the agent gets. Written on every start:
/// it belongs to this daemon's version.
fn write_pi_approvals(env: &[(String, String)]) -> std::io::Result<PathBuf> {
    let home = pu_core::paths::home_from(|key| {
        env.iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into())
    });
    let dir = match home {
        Some(home) => home.join(".pu"),
        None => pu_core::paths::global_pu_dir()?,
    }
    .join("pi");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("approvals.ts");
    pu_core::private_fs::write_private_file(
        &path,
        pu_core::conversation::pi::APPROVAL_EXTENSION.as_bytes(),
    )?;
    Ok(path)
}

impl Launch {
    pub(crate) fn may_restore(&self, path: &Path, intent: Restore) -> bool {
        self.can_restore(
            Recovery::read(path).as_ref(),
            Recovery::for_launch(self).as_ref(),
            path.exists(),
            intent,
        )
    }

    fn can_restore(
        &self,
        stored: Option<&Recovery>,
        current: Option<&Recovery>,
        has_record: bool,
        intent: Restore,
    ) -> bool {
        match stored {
            Some(stored) => {
                current.is_some_and(|record| record.launch == stored.launch)
                    && (stored.running || intent == Restore::Queued)
            }
            // Older daemons saved queues without recording launch identity.
            None => intent == Restore::Queued && !self.project_program && !has_record,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Restore {
    Running,
    Queued,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Explicit,
    Early,
    Restore(Restore),
    Switch,
    List,
}

struct Store {
    recovery_path: PathBuf,
    history_path: PathBuf,
    latest: watch::Sender<Option<Arc<StoredConversation>>>,
    /// What reached disk, and the last revision that failed to.
    saved: watch::Receiver<Saved>,
    /// Every frame to and from the agent, minus text deltas.
    frames: StdMutex<FrameLog>,
    /// The agent was killed: the file is deleted and never written again.
    forgotten: Arc<AtomicBool>,
    /// Tells the writer to make its last save and end.
    retiring: Arc<tokio::sync::Notify>,
    /// Closes when the writer has ended: its sender goes with the task.
    ended: watch::Receiver<()>,
    /// How long each save waits before it writes, in tests, as a hung disk.
    #[cfg(test)]
    slow: Arc<std::sync::atomic::AtomicU64>,
}

impl Store {
    /// The writer, to wait for: while it runs, nothing may read or write the
    /// chat's files anew.
    fn writer(&self) -> LateWriter {
        LateWriter {
            ended: self.ended.clone(),
            forgotten: self.forgotten.clone(),
        }
    }

    /// End the writer, after a last save at once if one is owed (a change not
    /// written yet, or a save that failed), and wait for it, at most
    /// [`RETIRE_LIMIT`]. Whether it has ended: else (a disk that hangs) it
    /// still runs, and [`Self::writer`] is what to wait for.
    async fn close(&self, agent_id: &str) -> bool {
        self.retiring.notify_one();
        if self.writer().wait(RETIRE_LIMIT).await {
            return true;
        }
        tracing::warn!(agent = %agent_id, "a chat's last save did not finish in time: it can't be opened anew until it has");
        false
    }
}

/// The writer of a chat, to wait for once the chat is retired.
#[derive(Clone)]
pub(crate) struct LateWriter {
    ended: watch::Receiver<()>,
    forgotten: Arc<AtomicBool>,
}

impl LateWriter {
    /// Wait, at most `within`, for the writer to end. Whether it has.
    pub(crate) async fn wait(&self, within: Duration) -> bool {
        tokio::time::timeout(within, self.ended()).await.is_ok()
    }

    /// Resolves once the writer has ended.
    pub(crate) async fn ended(&self) {
        // Its sender closes as the writer ends.
        let mut ended = self.ended.clone();
        while ended.changed().await.is_ok() {}
    }

    /// Whether `other` is the same chat's writer.
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.ended.same_channel(&other.ended)
    }

    /// The agent was killed: the writer removes both files when it gets there.
    pub(crate) fn forget(&self) {
        self.forgotten.store(true, Ordering::SeqCst);
    }
}

/// Where the writer saves, and what it says of it.
struct Saver {
    path: PathBuf,
    gone: Arc<AtomicBool>,
    saved: watch::Sender<Saved>,
    #[cfg(test)]
    slow: Arc<std::sync::atomic::AtomicU64>,
}

impl Saver {
    /// Save `snapshot` with `writer`, off the runtime. Whether it is saved or
    /// owed no more. A writer lost to a panic starts over with a whole file.
    async fn save(
        &self,
        writer: &mut Option<disk::Writer>,
        snapshot: Option<Arc<StoredConversation>>,
    ) -> bool {
        let mut taken = writer
            .take()
            .unwrap_or_else(|| disk::Writer::new(self.path.clone()));
        let path = self.path.clone();
        let gone = self.gone.clone();
        let saved_tx = self.saved.clone();
        #[cfg(test)]
        let slow = self.slow.load(Ordering::SeqCst);
        let done = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            std::thread::sleep(Duration::from_millis(slow));
            // Before anything else: a chat killed before its first save has
            // its files removed too.
            if gone.load(Ordering::SeqCst) {
                let _ = disk::remove(&path);
                // Nothing is kept for a killed agent: no save is owed.
                if let Some(snapshot) = &snapshot {
                    let revision = snapshot.snapshot.revision;
                    saved_tx.send_modify(|s| {
                        *s = Saved {
                            revision,
                            failed: None,
                        }
                    });
                }
                return (taken, true);
            }
            let Some(snapshot) = snapshot else {
                return (taken, true);
            };
            let revision = snapshot.snapshot.revision;
            let written = taken.save(&snapshot);
            // Forgotten while this write was in flight.
            if gone.load(Ordering::SeqCst) {
                let _ = disk::remove(&path);
            }
            match written {
                Ok(_) => {
                    saved_tx.send_modify(|s| {
                        *s = Saved {
                            revision,
                            failed: None,
                        }
                    });
                    (taken, true)
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(), "conversation could not be saved: {e}");
                    saved_tx.send_modify(|s| s.failed = Some(revision));
                    (taken, gone.load(Ordering::SeqCst))
                }
            }
        })
        .await;
        done.map(|(taken, ok)| {
            *writer = Some(taken);
            ok
        })
        .unwrap_or(false)
    }
}

pub struct ChatSession {
    pub agent_id: String,
    pub project_root: String,
    summary: StdMutex<Summary>,
    /// Open questions that the person had a notification for before: which.
    asked_again: StdMutex<HashMap<String, String>>,
    launch: Launch,
    store: Option<Store>,
    control: StdMutex<Option<Control>>,
    inner: Mutex<Inner>,
    updates: broadcast::Sender<Update>,
    /// Called when the turn state or pending requests change.
    on_change: Notify,
    pub(crate) trigger_changes: std::sync::OnceLock<tokio::sync::mpsc::Sender<()>>,
    /// Held while a trigger's message is handed over, and by what must not
    /// come in between: the person's edits and Stop.
    pub(crate) trigger_send: Mutex<()>,
    /// Stop was pressed, but the pause it means could not be saved yet.
    pub(crate) stop_unsaved: AtomicBool,
    /// Since when a loop of its is stuck, and why: it asks for the person like
    /// a question does. With the revision of the triggers that said so.
    stuck: StdMutex<(u64, Option<(i64, String)>)>,
    /// Where a chat nobody named reports what it could be called.
    pub(crate) name_hints: std::sync::OnceLock<mpsc::UnboundedSender<crate::naming::Hint>>,
    pub(crate) signal_launch_id: String,
    /// Makes each host process a durable run (C12, C14), when the daemon
    /// keeps state. Set once by the engine when it opens the chat.
    pub(crate) runs: std::sync::OnceLock<crate::engine::RunLauncher>,
}

impl ChatSession {
    pub fn new(
        agent_id: &str,
        project_root: &str,
        launch: Launch,
        stored: Option<Snapshot>,
        store: Option<PathBuf>,
        on_change: Notify,
    ) -> Arc<Self> {
        Self::from_store(
            agent_id,
            project_root,
            launch,
            stored.map(Into::into),
            store,
            on_change,
            None,
        )
    }

    pub(crate) fn from_store(
        agent_id: &str,
        project_root: &str,
        launch: Launch,
        stored: Option<StoredConversation>,
        store: Option<PathBuf>,
        on_change: Notify,
        revision_window: Option<RevisionWindow>,
    ) -> Arc<Self> {
        let host_capabilities = launch.host_capabilities;
        let capabilities = driver::open(launch.kind, OpenOptions::default())
            .capabilities()
            .union(host_capabilities);
        let mut saved_revision = 0;
        let mut restore_changed = false;
        let mut queue = VecDeque::new();
        let had_snapshot = stored.is_some();
        let mut fingerprints = BTreeMap::new();
        let mut explicit_selection = false;
        let mut host_state = BTreeMap::new();
        let mut conversation = match stored {
            Some(stored) => {
                let mut restored = stored.snapshot.clone();
                for (entry, receipt) in stored.unlisted_input() {
                    if receipt.state == DeliveryState::Queued {
                        // A quiet first dispatch was admitted ahead of the public queue.
                        queue.push_back(entry.clone());
                    } else if receipt.state == DeliveryState::Starting
                        && !restored
                            .items
                            .iter()
                            .any(|item| item.id == receipt.message_id)
                        && let Work::Message(message) = &entry.work
                    {
                        // Keep an uncertain dispatch identifiable in the transcript,
                        // just as for a dispatch that had a public queue row.
                        let mut item = pu_core::conversation::Item::new(
                            &receipt.message_id,
                            Some(receipt.turn_id.clone()),
                            ItemStatus::Completed,
                            ItemBody::UserMessage {
                                text: message.text.clone(),
                                attachments: (!message.attachments.is_empty())
                                    .then(|| message.attachments.clone()),
                                mentions: (!message.mentions.is_empty())
                                    .then(|| message.mentions.clone()),
                                rewind: None,
                                review: None,
                            },
                        );
                        item.sender.clone_from(&message.sender);
                        restored.items.push(item);
                    }
                }
                let StoredConversation {
                    snapshot,
                    pending_input,
                    fingerprints: stored_fingerprints,
                    explicit_selection: selected,
                    host_state: stored_host_state,
                } = stored;
                fingerprints = stored_fingerprints;
                explicit_selection = selected;
                host_state = stored_host_state;
                let mut conversation = Conversation::from_snapshot(restored);
                let mut restored_capabilities = conversation.snapshot().capabilities;
                restored_capabilities.native_follow_up = capabilities.native_follow_up;
                if launch.kind == DriverKind::Claude {
                    restored_capabilities.steer = capabilities.steer;
                }
                conversation.set_capabilities(restored_capabilities.union(host_capabilities));
                // Messages the daemon held wait again; any the agent's own
                // queue held went with its process.
                let previously_dispatched: std::collections::HashSet<_> = conversation
                    .snapshot()
                    .deliveries
                    .values()
                    .filter(|delivery| delivery.state != DeliveryState::Queued)
                    .map(|delivery| delivery.message_id.clone())
                    .collect();
                conversation.retain_queued(|q| {
                    q.state == QueueState::Held && !previously_dispatched.contains(&q.id)
                });
                for held in &conversation.snapshot().queued {
                    let mut entry = pending_input
                        .iter()
                        .find(|entry| entry.ids.message_id == held.id)
                        .cloned()
                        .unwrap_or_else(|| {
                            QueuedEntry::new(Work::Message(UserMessage {
                                text: held.text.clone(),
                                ..Default::default()
                            }))
                        });
                    entry.ids.message_id = held.id.clone();
                    entry.shown = true;
                    queue.push_back(entry);
                }
                saved_revision = snapshot.revision;
                restore_changed = *conversation.snapshot() != snapshot;
                if restore_changed {
                    // No historical delta describes this reset. Polls at
                    // the saved revision must receive the new snapshot.
                    conversation.advance_revision();
                }
                conversation
            }
            None => Conversation::new(
                agent_id,
                Thread {
                    agent_version: Default::default(),
                    driver: launch.kind,
                    native_session_id: None,
                    model: launch.model.clone(),
                },
                capabilities,
            ),
        };
        if let Some(window) = &revision_window {
            conversation.set_revision_floor(window.first);
            restore_changed |= had_snapshot;
        }
        let (updates, _) = broadcast::channel(1024);
        let store = store.map(|path| {
            let initial = restore_changed.then(|| {
                Arc::new(StoredConversation {
                    snapshot: conversation.snapshot().clone(),
                    pending_input: queue.clone(),
                    fingerprints: fingerprints.clone(),
                    explicit_selection,
                    host_state: host_state.clone(),
                })
            });
            let (latest, mut rx) = watch::channel(initial);
            if restore_changed {
                rx.mark_changed();
            }
            let (saved_tx, saved) = watch::channel(Saved {
                revision: saved_revision,
                failed: None,
            });
            let frames = StdMutex::new(FrameLog::new(path.with_extension("frames.ndjson")));
            let recovery_path = path.with_extension("running.json");
            let history_path = path.with_extension("sessions");
            let forgotten = Arc::new(AtomicBool::new(false));
            let gone = forgotten.clone();
            let retiring = Arc::new(tokio::sync::Notify::new());
            #[cfg(test)]
            let slow = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let saver = Saver {
                path,
                gone,
                saved: saved_tx,
                #[cfg(test)]
                slow: slow.clone(),
            };
            let ending = retiring.clone();
            // Closes when the writer has ended, also with a panic.
            let (ended_tx, ended) = watch::channel(());
            tokio::spawn(async move {
                let _ended = ended_tx;
                let mut writer = None;
                let mut failed = false;
                loop {
                    // A save is owed from the change `changed` saw until one
                    // is made: it marks the change seen.
                    let mut owed = failed;
                    // A change, a failed save due again, or the chat's end.
                    let ended = tokio::select! {
                        biased;
                        () = ending.notified() => true,
                        changed = rx.changed() => {
                            owed |= changed.is_ok();
                            changed.is_err()
                        }
                        () = tokio::time::sleep(SAVE_RETRY), if failed => false,
                    };
                    // Let a burst of changes settle into one write.
                    let ended = ended
                        || tokio::select! {
                            biased;
                            () = ending.notified() => true,
                            () = tokio::time::sleep(SAVE_DEBOUNCE) => false,
                        };
                    if ended {
                        // The last save, at once: one later could land on the
                        // files of the chat opened anew.
                        if owed || rx.has_changed().unwrap_or(false) {
                            let snapshot = rx.borrow_and_update().clone();
                            saver.save(&mut writer, snapshot).await;
                        }
                        break;
                    }
                    let snapshot = rx.borrow_and_update().clone();
                    failed = !saver.save(&mut writer, snapshot).await;
                }
            });
            Store {
                recovery_path,
                history_path,
                latest,
                forgotten,
                saved,
                frames,
                retiring,
                ended,
                #[cfg(test)]
                slow,
            }
        });
        Arc::new(Self {
            agent_id: agent_id.to_owned(),
            project_root: project_root.to_owned(),
            summary: StdMutex::new(Summary::of(conversation.snapshot())),
            asked_again: StdMutex::default(),
            launch,
            store,
            control: StdMutex::new(None),
            inner: Mutex::new(Inner {
                conversation,
                revision_window,
                process: None,
                generation: 0,
                allow_background_start: true,
                shutting_down: false,
                recovery: None,
                last_activity: Instant::now(),
                next_open: None,
                recent: VecDeque::new(),
                changes: transfer::Changes::default(),
                queue,
                open_turn: None,
                dispatch_queue: false,
                sent: VecDeque::new(),
                fingerprints,
                explicit_selection,
                session_switch: None,
                history: BTreeMap::new(),
                session_picker: None,
                person_questions: Vec::new(),
                signed_questions: Vec::new(),
                person_refused: person::Refused::default(),
                native_list: None,
                pending_actions: BTreeMap::new(),
                next_action: 0,
                extra_capabilities: host_capabilities,
                host_state,
            }),
            updates,
            on_change,
            trigger_changes: std::sync::OnceLock::new(),
            trigger_send: Mutex::default(),
            stop_unsaved: AtomicBool::default(),
            stuck: StdMutex::default(),
            name_hints: std::sync::OnceLock::new(),
            signal_launch_id: pu_core::id::session_id(),
            runs: std::sync::OnceLock::new(),
        })
    }

    /// Say what this chat could be called. Nothing listens once its name is
    /// final.
    pub(crate) fn hint_name(&self, hint: crate::naming::Hint) {
        if let Some(hints) = self.name_hints.get() {
            let _ = hints.send(hint);
        }
    }

    /// What the agent's role lets it do.
    pub(crate) fn access(&self) -> Arc<pu_core::roles::Access> {
        Arc::clone(&self.launch.access)
    }

    /// Who its processes act for.
    fn subject(&self) -> crate::callers::Subject {
        crate::callers::Subject {
            agent_id: self.agent_id.clone(),
            project_root: self.project_root.clone(),
            terminal: false,
            started_by: self.launch.started_by.clone(),
            access: Arc::clone(&self.launch.access),
        }
    }

    /// Its agent has a new name: tell the clients, then the agent's own note,
    /// whose fsync must not delay them.
    pub(crate) async fn renamed(&self) {
        (self.on_change)();
        if let Some(context) = &self.launch.workspace_context {
            context.refresh().await;
        }
    }

    /// The protocol family, for status evidence.
    pub fn tool(&self) -> &'static str {
        match self.launch.kind {
            DriverKind::Claude => "claude",
            DriverKind::Codex => "codex",
            DriverKind::Acp => "acp",
            DriverKind::Pi => "pi",
        }
    }

    pub fn summary(&self) -> Summary {
        self.summary.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub async fn snapshot(&self) -> Snapshot {
        self.inner.lock().await.conversation.snapshot().clone()
    }

    /// The changes after `revision`, or `None` when they are no longer held
    /// and the caller needs a whole snapshot.
    /// A queue mutation also requires a snapshot when returning a bounded
    /// preview. The snapshot refills rows and pairs them with the exact total.
    /// No more than `most` bytes of them, but always one: the caller asks
    /// again from the last one's revision.
    pub(crate) async fn updates_since(
        &self,
        revision: u64,
        queue_preview: bool,
        most: usize,
    ) -> Option<Vec<Update>> {
        let inner = self.inner.lock().await;
        let current = inner.conversation.snapshot().revision;
        if revision == current {
            return Some(Vec::new());
        }
        let oldest = inner.recent.front()?.revision;
        if revision > current || revision + 1 < oldest {
            return None;
        }
        let updates = inner.recent.iter().filter(|u| u.revision > revision);
        if updates
            .clone()
            .any(|update| matches!(update.event, Event::SnapshotChanged))
            || queue_preview
                && updates.clone().any(|update| {
                    matches!(update.event, Event::Queued { .. } | Event::Unqueued { .. })
                })
        {
            return None;
        }
        let len = |update: &Update| pu_core::protocol::json_len(&update.event);
        // One that is too long on its own goes with the conversation.
        if updates
            .clone()
            .next()
            .is_some_and(|first| len(first) > most)
        {
            return None;
        }
        let mut bytes = 0;
        let updates = updates.take_while(|update| {
            bytes += len(update);
            bytes <= most
        });
        Some(updates.cloned().collect())
    }

    /// Resolves once a snapshot at or past `revision` is on disk.
    /// Resolves once `revision` is on disk, or with an error once a write of
    /// it (or a later revision) has failed.
    pub async fn saved(&self, revision: u64) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let mut saved = store.saved.clone();
        let state = *saved
            .wait_for(|s| s.revision >= revision || s.failed.is_some_and(|f| f >= revision))
            .await
            .map_err(|_| "the conversation store has stopped".to_string())?;
        if state.revision >= revision {
            Ok(())
        } else {
            Err(format!(
                "revision {revision} of the conversation could not be saved"
            ))
        }
    }

    /// Wait, at most `within`, until the current conversation is on disk. For
    /// a daemon shutting down: saves are debounced, and exiting first loses the last.
    pub async fn flush(&self, within: Duration) {
        let revision = {
            let inner = self.inner.lock().await;
            let snapshot = inner.conversation.snapshot();
            // Streamed text alone queues no save: queue what there is now.
            if let Some(store) = &self.store
                && !store.forgotten.load(Ordering::SeqCst)
            {
                let _ = store
                    .latest
                    .send(Some(Arc::new(StoredConversation::capture(&inner))));
            }
            snapshot.revision
        };
        match tokio::time::timeout(within, self.saved(revision)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(agent = %self.agent_id, "{e}"),
            Err(_) => {
                tracing::warn!(agent = %self.agent_id, "conversation save still pending at shutdown")
            }
        }
    }

    /// Resolves once no process is running for this agent.
    pub async fn exited(&self) {
        let done = self
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|c| c.done.clone());
        if let Some(mut done) = done {
            let _ = done.wait_for(|d| *d).await;
        }
    }

    pub(crate) async fn trigger_receipt(
        &self,
        request_id: &str,
    ) -> Result<Option<Delivery>, ChatError> {
        let mut inner = self.inner.lock().await;
        let receipt = inner
            .conversation
            .snapshot()
            .deliveries
            .get(request_id)
            .cloned();
        if receipt.as_ref().is_some_and(|receipt| !receipt.pending()) {
            // A settled receipt must survive a crash before the manifest advances.
            self.persist_delivery(&mut inner).await?;
        }
        Ok(receipt)
    }

    pub(crate) fn stuck(&self) -> Option<(i64, String)> {
        let known = self.stuck.lock().unwrap_or_else(|e| e.into_inner());
        known.1.clone()
    }

    /// What the triggers at `revision` say of [`stuck`](Self::stuck). True when
    /// that is news. Triggers read before a change that is already known say
    /// nothing: a loop that was removed would ask for the person for good.
    pub(crate) fn set_stuck(&self, revision: u64, stuck: Option<(i64, String)>) -> bool {
        let mut known = self.stuck.lock().unwrap_or_else(|e| e.into_inner());
        if revision < known.0 {
            return false;
        }
        let news = known.1 != stuck;
        *known = (revision, stuck);
        news
    }

    pub(crate) async fn trigger_view(&self) -> TriggerView {
        TriggerView::of(&*self.inner.lock().await)
    }

    /// The ID of the last message a person sent: not an agent, nor a trigger.
    /// Another computer doesn't say which of them it sends for.
    pub(crate) async fn last_from_person(&self) -> Option<String> {
        person::last_from(&*self.inner.lock().await)
    }

    /// The current state and every change after it, with no gap between.
    pub async fn subscribe(&self) -> (Snapshot, broadcast::Receiver<Update>) {
        let inner = self.inner.lock().await;
        (
            inner.conversation.snapshot().clone(),
            self.updates.subscribe(),
        )
    }

    pub async fn pid(&self) -> Option<u32> {
        self.inner.lock().await.process.as_ref().map(|p| p.pid)
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn age_past_idle_deadline(&self) {
        let after = self.launch.idle_stop.unwrap_or(IDLE_STOP);
        self.inner.lock().await.last_activity = Instant::now() - after;
    }

    /// Submit a message, starting the agent's process if it is not running.
    /// Returns the ID of the turn the message will run in.
    pub async fn send(self: &Arc<Self>, text: &str) -> Result<String, ChatError> {
        self.send_message(UserMessage {
            text: text.to_owned(),
            ..Default::default()
        })
        .await
    }

    /// Submit a message with its attachments and mentions. It goes to the
    /// agent now if the agent is free, and otherwise waits in `queued` until
    /// the running turn ends (CONV-007).
    pub async fn send_message(self: &Arc<Self>, message: UserMessage) -> Result<String, ChatError> {
        Ok(self.submit_message(message).await?.turn_id)
    }

    pub(crate) async fn submit_message(
        self: &Arc<Self>,
        message: UserMessage,
    ) -> Result<SendIds, ChatError> {
        self.submit_message_bound(message, None).await
    }

    pub(crate) async fn submit_message_bound(
        self: &Arc<Self>,
        mut message: UserMessage,
        expected_session: Option<&str>,
    ) -> Result<SendIds, ChatError> {
        if message.text.trim().is_empty()
            && message.attachments.is_empty()
            && message.mentions.is_empty()
        {
            return Err(DriverError::EmptyMessage.into());
        }
        self.wait_for_background_start().await;
        let mut inner = self.inner.lock().await;
        Self::check_expected_session(&inner, expected_session)?;
        if inner.session_switch.is_some() {
            return Err(sessions::switch_in_progress());
        }
        if inner.session_picker.is_some() || inner.native_list.is_some() {
            return Err(sessions::picker_in_progress());
        }
        if let Some(command) = sessions::session_command(&message)? {
            let ids = QueuedEntry::new(Work::Message(message)).ids;
            let completion = self
                .begin_session_command(&mut inner, command, ids.clone())
                .await?;
            drop(inner);
            completion.await.map_err(|_| ChatError::NotDelivered)??;
            return Ok(ids);
        }
        if !message.attachments.is_empty()
            && !inner.conversation.snapshot().capabilities.attachments
        {
            return Err(ChatError::Unsupported("attachments"));
        }
        let prepared = self.prepare_attachments(&mut message)?;
        let mut entry = QueuedEntry::new(Work::Message(message));
        entry.prepared = Some(prepared);
        let ids = entry.ids.clone();
        let text = entry.text().to_owned();
        self.enqueue(&mut inner, entry).await?;
        self.hint_name(crate::naming::Hint::Message(text));
        Ok(ids)
    }

    /// A first message can reuse a successful warm launch or try its own
    /// launch if the warm attempt exits, including on handshake timeout.
    async fn wait_for_background_start(&self) {
        let start = self
            .inner
            .lock()
            .await
            .process
            .as_ref()
            .filter(|process| process.background && !*process.initialized.borrow())
            .map(|process| process.initialized.subscribe());
        if let Some(mut start) = start {
            let _ = tokio::time::timeout(WAIT_FOR_BACKGROUND_START, start.wait_for(|ready| *ready))
                .await;
        }
    }

    /// Record the input before it can reach a native process. Duplicate
    /// requests share the same session lock and never re-enter the queue.
    pub(crate) async fn submit_tracked(
        self: &Arc<Self>,
        request_id: &str,
        fingerprint: String,
        message: UserMessage,
        mode: SubmitMode<'_>,
    ) -> Result<Delivery, ChatError> {
        self.submit_tracked_bound(request_id, fingerprint, message, mode, None)
            .await
    }

    pub(crate) async fn submit_tracked_bound(
        self: &Arc<Self>,
        request_id: &str,
        fingerprint: String,
        mut message: UserMessage,
        mode: SubmitMode<'_>,
        expected_session: Option<&str>,
    ) -> Result<Delivery, ChatError> {
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._:".contains(&byte))
        {
            return Err(ChatError::InvalidState(
                "request ID must be 1 to 128 ASCII letters, digits, or -._:".into(),
            ));
        }
        self.wait_for_background_start().await;
        let mut inner = self.inner.lock().await;
        if let Some(delivery) = inner
            .conversation
            .snapshot()
            .deliveries
            .get(request_id)
            .cloned()
        {
            if inner.fingerprints.get(request_id) != Some(&fingerprint) {
                return Err(ChatError::RequestConflict);
            }
            self.persist_delivery(&mut inner).await?;
            return Ok(delivery);
        }
        Self::check_expected_session(&inner, expected_session)?;
        if inner.session_switch.is_some() {
            return Err(sessions::switch_in_progress());
        }
        if inner.session_picker.is_some() || inner.native_list.is_some() {
            return Err(sessions::picker_in_progress());
        }
        if let Some(command) = sessions::session_command(&message)? {
            if matches!(mode, SubmitMode::Steer { .. } | SubmitMode::Trigger { .. }) {
                return Err(ChatError::InvalidState(
                    "Session controls require an ordinary send.".into(),
                ));
            }
            self.check_session_switch(&inner)?;
            let ids = QueuedEntry::new(Work::Message(message)).ids;
            let delivery = Delivery {
                request_id: request_id.to_owned(),
                message_id: ids.message_id.clone(),
                turn_id: ids.turn_id.clone(),
                accepted_turn_id: None,
                steer_outcome: None,
                native_inbox_accepted: false,
                state: DeliveryState::Starting,
                acknowledged: false,
                error: None,
                stop_reason: None,
            };
            inner
                .fingerprints
                .insert(request_id.to_owned(), fingerprint);
            self.run(&mut inner, vec![Self::delivery_event(delivery)]);
            let message_id = ids.message_id.clone();
            if let Err(error) = self.persist_delivery(&mut inner).await {
                self.run(
                    &mut inner,
                    vec![Effect::ControlComplete {
                        message_id,
                        error: Some(error.to_string()),
                    }],
                );
                return Err(error);
            }
            match self.begin_session_command(&mut inner, command, ids).await {
                Ok(completion) => {
                    drop(inner);
                    let _ = completion.await;
                    inner = self.inner.lock().await;
                }
                Err(error) => {
                    self.run(
                        &mut inner,
                        vec![Effect::ControlComplete {
                            message_id,
                            error: Some(error.to_string()),
                        }],
                    );
                }
            }
            self.persist_delivery(&mut inner).await?;
            return Ok(inner.conversation.snapshot().deliveries[request_id].clone());
        }
        if let SubmitMode::Trigger { idle } = mode
            && (idle.running || idle.waiting || TriggerView::of(&inner) != *idle)
        {
            return Err(ChatError::TriggerNotIdle);
        }
        if message.text.trim().is_empty()
            && message.attachments.is_empty()
            && message.mentions.is_empty()
        {
            return Err(DriverError::EmptyMessage.into());
        }
        if !message.attachments.is_empty()
            && !inner.conversation.snapshot().capabilities.attachments
        {
            return Err(ChatError::Unsupported("attachments"));
        }
        let prepared = self.prepare_attachments(&mut message)?;
        let mut entry = QueuedEntry::new(Work::Message(message));
        entry.prepared = Some(prepared);
        entry.request_id = Some(request_id.to_owned());
        // Decide admission under the same lock as the pump. The durable
        // pre-dispatch receipt is held even for the first input, which can
        // go straight to the driver while its handshake is still in flight.
        let backlogged = !inner.queue.is_empty() || Self::busy(&inner);
        entry.shown = backlogged;
        entry.joins = matches!(mode, SubmitMode::FollowUp { .. })
            && !entry.text().trim_start().starts_with(['/', '!']);
        let steer_outcome = match mode {
            SubmitMode::Fifo | SubmitMode::Trigger { .. } => None,
            SubmitMode::Steer { .. } => backlogged.then_some(SteerOutcome::Pending),
            SubmitMode::FollowUp { expected_turn } => {
                let snapshot = inner.conversation.snapshot();
                let active_turn = snapshot
                    .turn
                    .as_ref()
                    .filter(|turn| turn.status == TurnStatus::Running)
                    .map(|turn| turn.id.as_str());
                let target = expected_turn.or(active_turn);
                if let Some(turn) = target.filter(|turn| {
                    snapshot.capabilities.native_follow_up
                        && Some(*turn) == active_turn
                        && entry.joins
                        && inner
                            .queue
                            .iter()
                            .all(|queued| queued.follow_up_turn.as_deref() == Some(*turn))
                }) {
                    entry.follow_up_turn = Some(turn.to_owned());
                    Some(SteerOutcome::Pending)
                } else {
                    backlogged.then_some(SteerOutcome::QueuedForNextTurn)
                }
            }
        };
        let delivery = Delivery {
            request_id: request_id.to_owned(),
            message_id: entry.ids.message_id.clone(),
            turn_id: entry.ids.turn_id.clone(),
            accepted_turn_id: None,
            native_inbox_accepted: false,
            steer_outcome,
            state: DeliveryState::Queued,
            acknowledged: false,
            error: None,
            stop_reason: None,
        };
        let queued = entry.shown.then(|| {
            Effect::event(Event::Queued {
                message: entry.shown_as(QueueState::Held),
            })
        });
        inner
            .fingerprints
            .insert(request_id.to_owned(), fingerprint);
        let text = entry.text().to_owned();
        inner.queue.push_back(entry);
        self.run(
            &mut inner,
            queued
                .into_iter()
                .chain([Self::delivery_event(delivery)])
                .collect(),
        );
        if let Err(error) = self.persist_delivery(&mut inner).await {
            self.fail_submission(&mut inner, request_id, &error.to_string());
            return Err(error);
        }
        let dispatched = match mode {
            SubmitMode::Steer { expected_turn } if backlogged => {
                self.try_steer(&mut inner, request_id, expected_turn).await
            }
            _ => self.pump(&mut inner).await,
        };
        if let Err(error) = dispatched {
            self.fail_submission(&mut inner, request_id, &error.to_string());
            self.persist_delivery(&mut inner).await?;
        }
        let delivery = inner.conversation.snapshot().deliveries[request_id].clone();
        if delivery.state != DeliveryState::Failed {
            self.hint_name(crate::naming::Hint::Message(text));
        }
        if !delivery.pending() || delivery.steer_outcome.is_some() {
            self.persist_delivery(&mut inner).await?;
        }
        Ok(delivery)
    }

    /// Whether a steer cuts off the agent's turn, where a follow-up would get
    /// into it too.
    pub(crate) fn steer_cuts_off(&self) -> bool {
        self.launch.kind == DriverKind::Claude
    }

    pub(crate) async fn delivery(
        &self,
        request_id: Option<&str>,
        turn_id: Option<&str>,
    ) -> Result<Option<(Delivery, Vec<RuntimeRequest>)>, ChatError> {
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        let delivery = match (request_id, turn_id) {
            (Some(id), None) => snapshot.deliveries.get(id),
            (None, Some(id)) => snapshot
                .deliveries
                .values()
                .find(|delivery| delivery.turn_id == id),
            _ => {
                return Err(ChatError::InvalidState(
                    "choose one request ID or turn ID".into(),
                ));
            }
        };
        let Some(delivery) = delivery.cloned() else {
            return Ok(None);
        };
        let requests = if delivery.acknowledged && delivery.pending() {
            snapshot
                .requests
                .iter()
                .filter(|request| request.turn_id.as_deref() == Some(delivery.effective_turn_id()))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        if !delivery.pending() || delivery.steer_outcome.is_some() {
            self.persist_delivery(&mut inner).await?;
        }
        Ok(Some((delivery, requests)))
    }

    async fn persist_delivery(&self, inner: &mut Inner) -> Result<(), ChatError> {
        let revision = inner.conversation.snapshot().revision;
        if let Some(store) = &self.store
            && store.saved.borrow().revision < revision
        {
            store
                .latest
                .send_replace(Some(Arc::new(StoredConversation::capture(inner))));
        }
        self.saved(revision).await.map_err(ChatError::SaveDelivery)
    }

    fn delivery_event(delivery: Delivery) -> Effect {
        Effect::event(Event::Delivery {
            delivery: Box::new(delivery),
        })
    }

    fn fail_submission(&self, inner: &mut Inner, request_id: &str, error: &str) {
        let Some(at) = inner
            .queue
            .iter()
            .position(|entry| entry.request_id.as_deref() == Some(request_id))
        else {
            return;
        };
        let entry = inner.queue.remove(at).expect("found above");
        let effect =
            Self::change_delivery(inner, &entry, DeliveryState::Failed, Some(error.into()));
        let unqueued = entry.shown.then(|| {
            Effect::event(Event::Unqueued {
                id: entry.ids.message_id.clone(),
            })
        });
        self.run(
            inner,
            unqueued
                .into_iter()
                .chain([Self::unsent_notice(&entry, error)])
                .chain(effect)
                .collect(),
        );
    }

    fn change_delivery(
        inner: &Inner,
        entry: &QueuedEntry,
        state: DeliveryState,
        error: Option<String>,
    ) -> Option<Effect> {
        let mut delivery = inner
            .conversation
            .snapshot()
            .deliveries
            .get(entry.request_id.as_ref()?)?
            .clone();
        delivery.state = state;
        delivery.error = error;
        if !state.pending() && delivery.steer_outcome == Some(SteerOutcome::Pending) {
            delivery.steer_outcome = None;
        }
        Some(Self::delivery_event(delivery))
    }

    /// A crash after this commit and before an acknowledgement leaves an
    /// uncertain receipt. A restored process must never take that input again.
    async fn mark_dispatch(
        &self,
        inner: &mut Inner,
        request_id: Option<&str>,
    ) -> Result<(), ChatError> {
        if let Some(mut delivery) = request_id
            .and_then(|id| inner.conversation.snapshot().deliveries.get(id))
            .cloned()
        {
            delivery.state = DeliveryState::Starting;
            delivery.error = None;
            self.run(inner, vec![Self::delivery_event(delivery)]);
            self.persist_delivery(inner).await?;
        }
        Ok(())
    }

    /// Change the model through the agent's own control (CONV-029). Codex
    /// reports the next-turn selection. Other drivers report confirmation.
    pub async fn set_model(self: &Arc<Self>, model: &str) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        if !snapshot.capabilities.set_model {
            return Err(ChatError::Unsupported("changing the model"));
        }
        let models = &snapshot.session.models;
        if !models.iter().any(|m| m.id == model) {
            return Err(ChatError::InvalidState(format!(
                "{model} is not one of the agent's models"
            )));
        }
        self.ensure_process(&mut inner, Start::Explicit).await?;
        let process = inner.process.as_mut().expect("ensured above");
        let effects = process.driver.set_listed_model(model)?;
        self.run(&mut inner, effects);
        Ok(())
    }

    /// Change the mode through the agent's own control (CONV-029).
    pub async fn set_mode(self: &Arc<Self>, mode: &str) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        if !snapshot.capabilities.set_mode {
            return Err(ChatError::Unsupported("changing the mode"));
        }
        let modes = &snapshot.session.modes;
        if !modes.iter().any(|m| m.id == mode) {
            return Err(ChatError::InvalidState(format!(
                "{mode} is not one of the agent's modes"
            )));
        }
        self.ensure_process(&mut inner, Start::Explicit).await?;
        let process = inner.process.as_mut().expect("ensured above");
        process.wanted_mode = None;
        let effects = process.driver.set_mode(mode)?;
        self.run(&mut inner, effects);
        Ok(())
    }

    /// Change the reasoning effort through the agent's own control (CONV-054).
    pub async fn set_effort(self: &Arc<Self>, effort: &str) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        if !snapshot.capabilities.set_effort {
            return Err(ChatError::Unsupported("changing the effort"));
        }
        let efforts = &snapshot.session.efforts;
        if !efforts.iter().any(|e| e.id == effort) {
            return Err(ChatError::InvalidState(format!(
                "{effort} is not one of the agent's efforts"
            )));
        }
        self.ensure_process(&mut inner, Start::Explicit).await?;
        let process = inner.process.as_mut().expect("ensured above");
        let effects = process.driver.set_effort(effort)?;
        self.run(&mut inner, effects);
        Ok(())
    }

    /// Change one of the session's settings (`SessionInfo::settings`).
    pub async fn set_setting(self: &Arc<Self>, id: &str, value: &str) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        let settings = &inner.conversation.snapshot().session.settings;
        if settings.is_empty() {
            return Err(ChatError::Unsupported("changing settings"));
        }
        let Some(setting) = settings.iter().find(|s| s.id == id) else {
            return Err(ChatError::InvalidState(format!(
                "{id} is not one of the agent's settings"
            )));
        };
        if !setting.accepts(value) {
            return Err(ChatError::InvalidState(format!(
                "{value} is not a value {} takes",
                setting.label
            )));
        }
        self.ensure_process(&mut inner, Start::Explicit).await?;
        let process = inner.process.as_mut().expect("ensured above");
        let effects = process.driver.set_setting(id, value)?;
        self.run(&mut inner, effects);
        Ok(())
    }

    /// Capabilities the host serves itself (an engine-side action route),
    /// shown on top of whatever the driver reports from now on.
    pub async fn extend_capabilities(&self, extra: Capabilities) {
        let mut inner = self.inner.lock().await;
        inner.extra_capabilities = inner.extra_capabilities.union(extra);
        let capabilities = inner.conversation.snapshot().capabilities;
        self.run(
            &mut inner,
            vec![Effect::event(Event::Capabilities { capabilities })],
        );
    }

    /// The agent's own ID anchoring a transcript item ([`Driver::native_id`]),
    /// for an action route that acts through the agent's own API. Its meaning
    /// is per agent (OpenCode: an assistant message ID). `None` when no
    /// process runs or the driver keeps no link.
    pub async fn native_item_id(&self, item_id: &str) -> Option<String> {
        let inner = self.inner.lock().await;
        inner.process.as_ref()?.driver.native_id(item_id)
    }

    /// How the agent was launched (a host route starts companions the same way).
    pub fn launch(&self) -> &Launch {
        &self.launch
    }

    /// Events the host learned outside the driver (such as the OpenCode
    /// server connection's session info), applied as if the driver had sent
    /// them.
    pub async fn apply_host_events(&self, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().await;
        self.run(&mut inner, events.into_iter().map(Effect::event).collect());
    }

    /// Apply the events `make` derives from the conversation as it is at
    /// that moment, under the chat's lock, so they cannot undo a change made
    /// after the caller last looked (a prompt an undo just removed).
    pub async fn apply_host_events_from(&self, make: impl FnOnce(&Snapshot) -> Vec<Event>) {
        let mut inner = self.inner.lock().await;
        let events = make(inner.conversation.snapshot());
        if events.is_empty() {
            return;
        }
        self.run(&mut inner, events.into_iter().map(Effect::event).collect());
    }

    /// The state a host route keeps with this conversation at `key`.
    pub async fn host_state(&self, key: &str) -> Option<serde_json::Value> {
        self.inner.lock().await.host_state.get(key).cloned()
    }

    /// Apply `events` as [`Self::apply_host_events`] does and set the host
    /// state at `key` (`None` drops it). Both are saved in the same write,
    /// so a reopened chat never has one without the other.
    pub async fn apply_host_change(
        &self,
        events: Vec<Event>,
        key: &str,
        value: Option<serde_json::Value>,
    ) {
        let mut inner = self.inner.lock().await;
        let changed = match value {
            Some(value) => inner.host_state.insert(key.to_owned(), value.clone()) != Some(value),
            None => inner.host_state.remove(key).is_some(),
        };
        if !events.is_empty() {
            self.run(&mut inner, events.into_iter().map(Effect::event).collect());
        }
        // `run` saves only for events that need it; the state always does.
        if changed
            && let Some(store) = &self.store
            && !store.forgotten.load(Ordering::SeqCst)
        {
            let _ = store
                .latest
                .send(Some(Arc::new(StoredConversation::capture(&inner))));
        }
    }

    /// Hand an action to the driver and wait, at most `within`, for its
    /// answer. The caller has checked the capability. Never hangs: a stopped
    /// process or a silent agent is reported as an error.
    pub async fn action(
        self: &Arc<Self>,
        action: &ConversationAction,
        within: Duration,
    ) -> Result<ActionReply, ChatError> {
        let (token, answer) = {
            let mut inner = self.inner.lock().await;
            self.ensure_process(&mut inner, Start::Explicit).await?;
            inner.next_action += 1;
            let token = ActionToken(inner.next_action);
            let (tx, rx) = oneshot::channel();
            inner.pending_actions.insert(token, tx);
            let process = inner.process.as_mut().expect("ensured above");
            match process.driver.action(token, action) {
                Ok(effects) => {
                    self.run(&mut inner, effects);
                }
                Err(error) => {
                    inner.pending_actions.remove(&token);
                    return Err(error.into());
                }
            }
            (token, rx)
        };
        match tokio::time::timeout(within, answer).await {
            Ok(Ok(Ok(reply))) => Ok(reply),
            Ok(Ok(Err(message))) => Err(ChatError::ActionFailed(message)),
            Ok(Err(_)) => Err(ChatError::ActionFailed(format!(
                "the agent stopped before answering {}",
                action.name()
            ))),
            Err(_) => {
                self.inner.lock().await.pending_actions.remove(&token);
                Err(ChatError::Timeout(action.name(), within.as_secs()))
            }
        }
    }

    /// The working directory and native session this chat runs in, for
    /// host routes and spawning a sibling.
    pub async fn native_session_id(&self) -> Option<String> {
        self.inner
            .lock()
            .await
            .conversation
            .snapshot()
            .thread
            .native_session_id
            .clone()
            .or_else(|| match &self.launch.origin {
                Some(SessionOrigin::Open { session_id }) => Some(session_id.clone()),
                _ => None,
            })
    }

    /// The model of the session open in the agent's process, or `None` while
    /// none is: a saved session's ID says nothing about this process.
    pub(crate) async fn open_model(&self) -> Option<Option<String>> {
        let inner = self.inner.lock().await;
        let process = inner.process.as_ref()?;
        // One that only lists sessions is ready without opening any.
        if process.start == Start::List || !*process.initialized.borrow() {
            return None;
        }
        let snapshot = inner.conversation.snapshot();
        snapshot.thread.native_session_id.as_ref()?;
        Some(snapshot.session.current_model.clone())
    }

    /// Hand a queued message to the agent now (CONV-028): into the running
    /// turn where the agent takes it, as the next turn where there is none.
    pub async fn steer(self: &Arc<Self>, queued_id: &str) -> Result<(), ChatError> {
        self.steer_queued(queued_id, false, None).await.map(|_| ())
    }

    pub(crate) async fn steer_queued(
        self: &Arc<Self>,
        queued_id: &str,
        tracked: bool,
        expected_turn: Option<&str>,
    ) -> Result<Delivery, ChatError> {
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        if !tracked && !snapshot.capabilities.steer {
            return Err(ChatError::Unsupported("sending a queued message now"));
        }
        if tracked
            && let Some(mut delivery) = snapshot
                .deliveries
                .values()
                .find(|delivery| {
                    delivery.message_id == queued_id
                        && (delivery.steer_outcome.is_some()
                            || delivery.state != DeliveryState::Queued)
                })
                .cloned()
        {
            if delivery.steer_outcome.is_none()
                && !delivery.native_inbox_accepted
                && matches!(
                    delivery.state,
                    DeliveryState::Starting | DeliveryState::Accepted | DeliveryState::Completed
                )
            {
                delivery.steer_outcome = Some(SteerOutcome::QueuedForNextTurn);
                self.run(&mut inner, vec![Self::delivery_event(delivery.clone())]);
            }
            self.persist_delivery(&mut inner).await?;
            return Ok(delivery);
        }
        let Some(entry) = inner
            .queue
            .iter_mut()
            .find(|entry| entry.shown && entry.ids.message_id == queued_id)
        else {
            return Err(ChatError::NotQueued(queued_id.to_owned()));
        };
        if !matches!(entry.work, Work::Message(_)) {
            return Err(ChatError::InvalidState(
                "a compaction waits for the running turn".into(),
            ));
        }
        let request_id = entry
            .request_id
            .get_or_insert_with(|| format!("steer-{}", pu_core::id::session_id()))
            .clone();
        let turn_id = entry.ids.turn_id.clone();
        let mut delivery = inner
            .conversation
            .snapshot()
            .deliveries
            .get(&request_id)
            .cloned()
            .unwrap_or_else(|| Delivery {
                request_id: request_id.clone(),
                message_id: queued_id.to_owned(),
                turn_id,
                accepted_turn_id: None,
                native_inbox_accepted: false,
                steer_outcome: None,
                state: DeliveryState::Queued,
                acknowledged: false,
                error: None,
                stop_reason: None,
            });
        if delivery.state != DeliveryState::Queued {
            return Ok(delivery);
        }
        delivery.steer_outcome = Some(SteerOutcome::Pending);
        self.run(&mut inner, vec![Self::delivery_event(delivery)]);
        if let Err(error) = self.try_steer(&mut inner, &request_id, expected_turn).await {
            self.fail_submission(&mut inner, &request_id, &error.to_string());
            return Err(error);
        }
        self.persist_delivery(&mut inner).await?;
        Ok(inner.conversation.snapshot().deliveries[&request_id].clone())
    }

    /// Keep the entry in its original position until native evidence settles
    /// the attempt. A confirmed refusal can then restore the held row in place.
    async fn try_steer(
        self: &Arc<Self>,
        inner: &mut Inner,
        request_id: &str,
        expected_turn: Option<&str>,
    ) -> Result<(), ChatError> {
        let entry = inner
            .queue
            .iter()
            .find(|entry| entry.request_id.as_deref() == Some(request_id))
            .expect("steering a held message")
            .clone();
        let Work::Message(message) = &entry.work else {
            unreachable!("only messages can be steered");
        };
        inner.dispatch_queue = true;
        if Self::matches_running_turn(inner, expected_turn)
            && inner.process.as_ref().is_some_and(|process| {
                !process.stopping && !process.driver.broken() && process.driver.can_steer(message)
            })
            && self.dispatch_steer(inner, &entry, false).await?
        {
            return Ok(());
        }
        self.defer_follow_up(inner, &entry.ids.message_id);
        self.persist_delivery(inner).await?;
        self.pump(inner).await
    }

    fn matches_running_turn(inner: &Inner, expected_turn: Option<&str>) -> bool {
        expected_turn.is_none_or(|expected| {
            inner
                .conversation
                .snapshot()
                .turn
                .as_ref()
                .is_some_and(|turn| turn.id == expected && turn.status == TurnStatus::Running)
        })
    }

    async fn dispatch_steer(
        self: &Arc<Self>,
        inner: &mut Inner,
        entry: &QueuedEntry,
        automatic: bool,
    ) -> Result<bool, ChatError> {
        let Work::Message(mut message) = entry.work.clone() else {
            unreachable!("only messages can be steered");
        };
        let prepared = match &entry.prepared {
            Some(prepared) => prepared.clone(),
            None => self.prepare_attachments(&mut message)?,
        };
        let prepared = crate::chat_attachments::cache_for_delivery(
            self.launch.kind,
            &self.agent_id,
            &entry.ids.message_id,
            &message,
            prepared,
        )?;
        self.mark_dispatch(inner, entry.request_id.as_deref())
            .await?;
        let process = inner.process.as_mut().expect("checked before dispatch");
        let effects = if automatic {
            process
                .driver
                .follow_up_prepared(entry.ids.clone(), &message, &prepared)?
        } else {
            process
                .driver
                .steer_prepared(entry.ids.clone(), &message, &prepared)?
        };
        let Some(effects) = effects else {
            return Ok(false);
        };
        process.background = false;
        Self::remember(inner, &entry.ids.turn_id, message);
        let handed = Effect::event(Event::Queued {
            message: entry.shown_as(QueueState::HandedOver),
        });
        self.run(inner, std::iter::once(handed).chain(effects).collect());
        self.expire_steer(
            inner.generation,
            entry.request_id.clone().expect("tracked steer"),
        );
        Ok(true)
    }

    fn defer_follow_up(&self, inner: &mut Inner, message_id: &str) {
        let effects = Self::steer_effects(inner, message_id, SteerOutcome::QueuedForNextTurn, true);
        self.run(inner, effects);
    }

    /// Offer the running turn the next waiting input it can take. Only advance
    /// past input already acknowledged by the native queue. An outstanding
    /// human response holds every unsent follow-up.
    async fn hand_over_follow_up(self: &Arc<Self>, inner: &mut Inner) {
        let entry = loop {
            let Some(process) = inner
                .process
                .as_ref()
                .filter(|p| !p.stopping && !p.driver.broken())
            else {
                return;
            };
            // A native queue receipt lets the next eligible input follow. An
            // unresolved write or any held next-turn input blocks later entries.
            let Some(entry) = inner.queue.iter().find(|entry| {
                entry.follow_up_turn.is_none()
                    || !process.driver.follow_up_queued(&entry.ids.message_id)
            }) else {
                return;
            };
            if Self::handed_over(inner, &entry.ids.message_id) {
                return;
            }
            // A held plain send joins the turn an earlier one started.
            let turn = match &entry.follow_up_turn {
                None if entry.joins => inner.open_turn.as_deref(),
                turn => turn.as_deref(),
            };
            let Some(turn) = turn else {
                return;
            };
            if !Self::matches_running_turn(inner, Some(turn)) {
                if entry.follow_up_turn.is_none() {
                    return;
                }
                // Offered to a turn that is over: held again, and then free
                // to join the one running now.
                let id = entry.ids.message_id.clone();
                self.defer_follow_up(inner, &id);
                if let Some(entry) = inner.queue.iter_mut().find(|q| q.ids.message_id == id) {
                    entry.follow_up_turn = None;
                }
                continue;
            }
            let Work::Message(message) = &entry.work else {
                return;
            };
            if inner
                .conversation
                .snapshot()
                .requests
                .iter()
                .any(|request| request.status == RequestStatus::Pending)
                || !process.driver.can_follow_up(message)
            {
                return;
            }
            let turn = turn.to_owned();
            break QueuedEntry {
                follow_up_turn: Some(turn),
                ..entry.clone()
            };
        };
        self.offer_held(inner, &entry);
        match self.dispatch_steer(inner, &entry, true).await {
            Ok(true) => {}
            Ok(false) => self.defer_follow_up(inner, &entry.ids.message_id),
            Err(error) => {
                self.fail_submission(
                    inner,
                    entry.request_id.as_deref().expect("tracked follow-up"),
                    &error.to_string(),
                );
            }
        }
    }

    /// Record the turn a held send is offered to, and that its receipt is open
    /// again. One admitted for that turn already says so.
    fn offer_held(&self, inner: &mut Inner, offered: &QueuedEntry) {
        if let Some(entry) = inner
            .queue
            .iter_mut()
            .find(|entry| entry.ids.message_id == offered.ids.message_id)
        {
            entry.follow_up_turn.clone_from(&offered.follow_up_turn);
        }
        if let Some(mut delivery) = offered
            .request_id
            .as_ref()
            .and_then(|id| inner.conversation.snapshot().deliveries.get(id))
            .filter(|delivery| delivery.steer_outcome != Some(SteerOutcome::Pending))
            .cloned()
        {
            delivery.steer_outcome = Some(SteerOutcome::Pending);
            self.run(inner, vec![Self::delivery_event(delivery)]);
        }
    }

    fn expire_steer(self: &Arc<Self>, generation: u64, request_id: String) {
        let chat = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                let Some(chat) = chat.upgrade() else { return };
                if !chat.resolve_expired_steer(generation, &request_id).await {
                    return;
                }
            }
        });
    }

    async fn resolve_expired_steer(self: &Arc<Self>, generation: u64, request_id: &str) -> bool {
        let mut inner = self.inner.lock().await;
        if inner.generation != generation {
            return false;
        }
        let Some(delivery) = inner
            .conversation
            .snapshot()
            .deliveries
            .get(request_id)
            .filter(|delivery| {
                delivery.state == DeliveryState::Starting
                    && delivery.steer_outcome == Some(SteerOutcome::Pending)
            })
        else {
            return false;
        };
        let message_id = delivery.message_id.clone();
        let claude = self.launch.kind == DriverKind::Claude;
        let claude_follow_up = claude
            && inner
                .queue
                .iter()
                .any(|entry| entry.ids.message_id == message_id && entry.follow_up_turn.is_some());
        let queued = claude
            && (inner.process.as_ref())
                .is_some_and(|process| process.driver.follow_up_queued(&message_id));
        // Claude has it, and takes it once the running tool call ends, however
        // long that takes. Stopping the process would end that call.
        if queued
            && (inner.conversation.snapshot().is_running()
                || inner.last_activity.elapsed() < Duration::from_secs(10))
        {
            return true;
        }
        // The end of the process settles a steer that Claude queued.
        if !queued || claude_follow_up {
            let effects =
                Self::steer_effects(&mut inner, &message_id, SteerOutcome::Uncertain, false);
            self.run(&mut inner, effects);
        }

        if claude_follow_up {
            // The native queue may still own the input. Keep it in the driver
            // until a lifecycle frame or process exit settles that ownership.
            return false;
        }
        if claude {
            // Claude could still be holding the prompt. Reopen its session
            // before giving it any other queued work.
            tracing::warn!(
                agent = %self.agent_id,
                request = request_id,
                queued,
                "stopping the chat agent's process: it didn't begin a steered message"
            );
            if let Some(process) = inner.process.as_mut() {
                process.stopping = true;
            }
            let stopped = self.request_process_stop(Some(generation));
            drop(inner);
            if let Some(mut done) = stopped
                && matches!(
                    tokio::time::timeout(STOP_GRACE * 3, done.wait_for(|d| *d)).await,
                    Ok(Ok(_))
                )
            {
                let mut inner = self.inner.lock().await;
                if inner.generation == generation
                    && inner.dispatch_queue
                    && !inner.shutting_down
                    && let Err(error) = self.pump(&mut inner).await
                {
                    self.fail_queue(&mut inner, &error.to_string());
                }
            }
        } else {
            if let Some(process) = inner.process.as_mut() {
                process.driver.abandon_steer(&message_id);
            }
            let _ = self.hand_over(&mut inner, None).await;
        }
        false
    }

    fn steer_effects(
        inner: &mut Inner,
        message_id: &str,
        outcome: SteerOutcome,
        fallback: bool,
    ) -> Vec<Effect> {
        let Some(mut delivery) = inner
            .conversation
            .snapshot()
            .deliveries
            .values()
            .find(|delivery| {
                delivery.message_id == message_id
                    && delivery.steer_outcome == Some(SteerOutcome::Pending)
            })
            .cloned()
        else {
            return Vec::new();
        };
        delivery.steer_outcome = Some(outcome);
        let mut effects = Vec::new();
        if fallback {
            delivery.state = DeliveryState::Queued;
            if let Some(entry) = inner
                .queue
                .iter_mut()
                .find(|entry| entry.ids.message_id == message_id)
            {
                // Refused by the turn it was offered to: that turn takes no
                // more, or it would be offered there again and again.
                let refused = entry.follow_up_turn.take();
                if refused.is_some() && refused == inner.open_turn {
                    inner.open_turn = None;
                }
                effects.push(Effect::event(Event::Queued {
                    message: entry.shown_as(QueueState::Held),
                }));
            }
        } else {
            let entry = inner
                .queue
                .iter()
                .position(|entry| entry.ids.message_id == message_id)
                .and_then(|at| inner.queue.remove(at));
            if outcome == SteerOutcome::Uncertain {
                if let Some(turn) = entry
                    .as_ref()
                    .and_then(|entry| entry.follow_up_turn.as_ref())
                {
                    if inner.open_turn.as_ref() == Some(turn) {
                        inner.open_turn = None;
                    }
                    for waiting in &mut inner.queue {
                        if waiting.follow_up_turn.as_ref() == Some(turn)
                            && !inner
                                .conversation
                                .snapshot()
                                .deliveries
                                .values()
                                .any(|delivery| {
                                    delivery.message_id == waiting.ids.message_id
                                        && delivery.state == DeliveryState::Starting
                                })
                        {
                            waiting.follow_up_turn = None;
                        }
                    }
                }
                delivery.state = DeliveryState::Uncertain;
                delivery.error =
                    Some("The agent did not confirm the result of the steering request.".into());
                effects.push(Effect::event(Event::Unqueued {
                    id: message_id.to_owned(),
                }));
                if let Some(entry) = entry {
                    let preview: String = entry.text().chars().take(160).collect();
                    effects.push(Effect::event(Event::Item {
                        item: pu_core::conversation::Item::new(
                            format!("steer-uncertain:{message_id}"),
                            None,
                            ItemStatus::Completed,
                            ItemBody::Notice {
                                level: NoticeLevel::Warning,
                                text: format!("Steering outcome uncertain for “{preview}”"),
                            },
                        ),
                    }));
                }
            }
        }
        effects.push(Self::delivery_event(delivery));
        effects
    }

    /// Remove a queued message so it is never sent (CONV-028).
    pub async fn unqueue(&self, queued_id: &str) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        if let Some(at) = inner.queue.iter().position(|q| {
            q.shown && q.ids.message_id == queued_id && !Self::handed_over(&inner, queued_id)
        }) {
            let entry = inner.queue.remove(at).expect("found above");
            let effects = std::iter::once(Effect::event(Event::Unqueued {
                id: entry.ids.message_id.clone(),
            }))
            .chain(Self::change_delivery(
                &inner,
                &entry,
                DeliveryState::Withdrawn,
                None,
            ))
            .collect();
            self.run(&mut inner, effects);
            if entry.request_id.is_some() {
                self.persist_delivery(&mut inner).await?;
            }
            return Ok(());
        }
        if Self::handed_over(&inner, queued_id)
            && let Some(process) = inner.process.as_mut()
        {
            let mut effects = process.driver.cancel_queued(queued_id)?;
            // Not to be held again, however the process ends.
            process.only_queued.insert(queued_id.to_owned(), false);
            let withdrawn = effects.iter().any(|effect| matches!(effect,
                Effect::Event(event) if matches!(event.as_ref(), Event::Unqueued { id } if id == queued_id)
            ));
            let delivery = withdrawn
                .then(|| {
                    inner
                        .conversation
                        .snapshot()
                        .deliveries
                        .values()
                        .find(|delivery| {
                            delivery.message_id == queued_id
                                && delivery.state == DeliveryState::Starting
                        })
                        .cloned()
                })
                .flatten();
            let tracked = delivery.is_some();
            if let Some(mut delivery) = delivery {
                delivery.state = DeliveryState::Withdrawn;
                effects.push(Self::delivery_event(delivery));
            }
            self.run(&mut inner, effects);
            if tracked {
                self.persist_delivery(&mut inner).await?;
            }
            return Ok(());
        }
        Err(ChatError::NotQueued(queued_id.to_owned()))
    }

    /// Compact the conversation as a turn of its own, after any running one.
    /// Returns the ID of the turn it runs in, when the agent has started it.
    pub async fn compact(self: &Arc<Self>) -> Result<String, ChatError> {
        let mut inner = self.inner.lock().await;
        if !inner.conversation.snapshot().capabilities.compact {
            return Err(ChatError::Unsupported("compacting"));
        }
        let entry = QueuedEntry::new(Work::Compact);
        let id = entry.ids.message_id.clone();
        let fallback = entry.ids.turn_id.clone();
        self.enqueue(&mut inner, entry).await?;
        let waiting = inner.queue.iter().any(|q| q.ids.message_id == id);
        Ok(match inner.conversation.snapshot().turn.as_ref() {
            Some(turn) if !waiting && turn.status == TurnStatus::Running => turn.id.clone(),
            _ => fallback,
        })
    }

    /// Send the last turn's message again, when that turn failed or was
    /// stopped (CONV-032).
    pub async fn retry(self: &Arc<Self>) -> Result<String, ChatError> {
        let mut inner = self.inner.lock().await;
        let mut message = Self::to_retry(&inner)?;
        let prepared = self.prepare_attachments(&mut message)?;
        let mut entry = QueuedEntry::new(Work::Message(message));
        entry.prepared = Some(prepared);
        let turn_id = entry.ids.turn_id.clone();
        self.enqueue(&mut inner, entry).await?;
        Ok(turn_id)
    }

    /// The message [`retry`](Self::retry) would send again.
    pub(crate) async fn message_to_retry(&self) -> Result<UserMessage, ChatError> {
        Self::to_retry(&*self.inner.lock().await)
    }

    fn to_retry(inner: &Inner) -> Result<UserMessage, ChatError> {
        let snapshot = inner.conversation.snapshot();
        let Some(turn) = snapshot.turn.as_ref() else {
            return Err(ChatError::InvalidState("there is no turn to retry".into()));
        };
        if !matches!(turn.status, TurnStatus::Failed | TurnStatus::Interrupted) {
            return Err(ChatError::InvalidState(
                "only a failed or stopped turn can be retried".into(),
            ));
        }
        let remembered = inner
            .sent
            .iter()
            .rev()
            .find(|(turn_id, _)| *turn_id == turn.id)
            .map(|(_, message)| message.clone());
        let message = remembered.or_else(|| {
            snapshot.items.iter().find_map(|item| match &item.body {
                ItemBody::UserMessage {
                    text,
                    attachments,
                    mentions,
                    ..
                } if item.turn_id.as_deref() == Some(&turn.id) => Some(UserMessage {
                    text: text.clone(),
                    attachments: attachments.clone().unwrap_or_default(),
                    mentions: mentions.clone().unwrap_or_default(),
                    sender: item.sender.clone(),
                }),
                _ => None,
            })
        });
        let Some(message) = message else {
            return Err(ChatError::InvalidState(
                "the last turn has no message to send again".into(),
            ));
        };
        if !message.attachments.is_empty() && !snapshot.capabilities.attachments {
            return Err(ChatError::Unsupported("attachments"));
        }
        Ok(message)
    }

    /// Send what was waiting: behind a turn, after its forced interrupt, or
    /// in a suspended chat.
    pub(crate) async fn resume_queue(self: &Arc<Self>) {
        let mut inner = self.inner.lock().await;
        if let Err(e) = self.pump(&mut inner).await {
            Self::fail_queue(self, &mut inner, &e.to_string());
        }
    }

    /// True while a turn runs or the driver holds a message.
    fn busy(inner: &Inner) -> bool {
        inner.conversation.snapshot().is_running()
            || inner
                .process
                .as_ref()
                .is_some_and(|p| p.stopping || p.driver.busy())
    }

    fn handed_over(inner: &Inner, queued_id: &str) -> bool {
        inner
            .conversation
            .snapshot()
            .queued
            .iter()
            .any(|q| q.id == queued_id && q.state == QueueState::HandedOver)
    }

    fn prepare_attachments(&self, message: &mut UserMessage) -> Result<Vec<Arc<[u8]>>, ChatError> {
        crate::chat_attachments::prepare(
            Path::new(&self.project_root),
            Path::new(&self.launch.cwd),
            message,
        )
    }

    /// Where this agent saves the images it generates. Codex writes
    /// `$CODEX_HOME/generated_images/<thread>/<call>.<png|gif>` (CODEX_HOME
    /// defaults to `~/.codex`), or `<cwd>/generated_images/` when it has no
    /// home to save in. Other agents name no directory, so none is read.
    fn generated_image_roots(&self) -> Vec<PathBuf> {
        if self.launch.kind != DriverKind::Codex {
            return Vec::new();
        }
        let env = |key: &str| {
            self.launch
                .env
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var(key).ok())
                .filter(|value| !value.is_empty())
        };
        let home = env("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|home| Path::new(&home).join(".codex")));
        home.into_iter()
            .chain([PathBuf::from(&self.launch.cwd)])
            .map(|root| root.join("generated_images"))
            .collect()
    }

    /// Keep each image the agent sent inline (`data_base64`) as a private
    /// copy and take the base64 out, so no snapshot, event or saved
    /// conversation carries it. One that cannot be kept is shown without
    /// its image.
    fn keep_inline_images(&self, effects: &mut [Effect]) {
        let mut keep = |item: &mut pu_core::conversation::Item| {
            if let ItemBody::GeneratedImage { data_base64, .. } = &mut item.body
                && let Some(data) = data_base64.take()
                && let Err(error) =
                    crate::chat_attachments::keep_inline_generated(&self.agent_id, &item.id, &data)
            {
                tracing::warn!(agent = %self.agent_id, item = %item.id, %error, "could not keep a generated image");
            }
        };
        for effect in effects {
            match effect {
                Effect::Event(event) => {
                    if let Event::Item { item } = event.as_mut() {
                        keep(item);
                    }
                }
                Effect::NativeHistory { items, .. } => items.iter_mut().for_each(&mut keep),
                _ => {}
            }
        }
    }

    pub async fn read_attachment(
        &self,
        item_id: &str,
        index: usize,
        offset: u64,
    ) -> Result<(Vec<u8>, bool), ChatError> {
        let generated = {
            let inner = self.inner.lock().await;
            inner
                .conversation
                .snapshot()
                .items
                .iter()
                .find(|item| item.id == item_id)
                .and_then(|item| match &item.body {
                    ItemBody::GeneratedImage { path, .. } if index == 0 => Some(path.clone()),
                    _ => None,
                })
        };
        if let Some(None) = generated {
            // Sent inline: the private copy kept when it arrived.
            let agent_id = self.agent_id.clone();
            let item_id = item_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                crate::chat_attachments::read_inline_generated(&agent_id, &item_id, offset)
            })
            .await
            .map_err(|error| ChatError::InvalidState(error.to_string()))?;
        }
        if let Some(Some(path)) = generated {
            let agent_id = self.agent_id.clone();
            let item_id = item_id.to_owned();
            let roots = self.generated_image_roots();
            return tokio::task::spawn_blocking(move || {
                crate::chat_attachments::read_generated(&roots, &agent_id, &item_id, &path, offset)
            })
            .await
            .map_err(|error| ChatError::InvalidState(error.to_string()))?;
        }
        let attachment = {
            let inner = self.inner.lock().await;
            inner
                .conversation
                .snapshot()
                .items
                .iter()
                .find(|item| item.id == item_id)
                .and_then(|item| match &item.body {
                    ItemBody::UserMessage {
                        attachments: Some(parts),
                        ..
                    } => parts.get(index).cloned(),
                    _ => None,
                })
        }
        .ok_or_else(|| ChatError::AttachmentNotFound(item_id.to_owned(), index))?;
        let agent_id = self.agent_id.clone();
        let item_id = item_id.to_owned();
        let project_root = PathBuf::from(&self.project_root);
        tokio::task::spawn_blocking(move || {
            crate::chat_attachments::read_cached(
                &project_root,
                &agent_id,
                &item_id,
                index,
                &attachment,
                offset,
            )
        })
        .await
        .map_err(|error| ChatError::InvalidState(error.to_string()))?
    }

    fn attach_message_parts(effects: &mut [Effect], message_id: &str, message: &UserMessage) {
        for effect in effects {
            if let Effect::Event(event) = effect
                && let Event::Item { item } = event.as_mut()
                && item.id == message_id
                && let ItemBody::UserMessage {
                    text,
                    attachments,
                    mentions,
                    ..
                } = &mut item.body
            {
                text.clone_from(&message.text);
                *attachments =
                    (!message.attachments.is_empty()).then(|| message.attachments.clone());
                *mentions = (!message.mentions.is_empty()).then(|| message.mentions.clone());
                item.sender.clone_from(&message.sender);
            }
        }
    }

    fn remember(inner: &mut Inner, turn_id: &str, message: UserMessage) {
        if inner.sent.len() == REMEMBERED_SENDS {
            inner.sent.pop_front();
        }
        inner.sent.push_back((turn_id.to_owned(), message));
    }

    /// Add work behind anything already waiting and send what can go now.
    /// What cannot go yet is shown in `queued`. If the agent cannot be
    /// started or refuses this work, it is not kept.
    async fn enqueue(
        self: &Arc<Self>,
        inner: &mut Inner,
        entry: QueuedEntry,
    ) -> Result<(), ChatError> {
        if inner.session_switch.is_some() {
            return Err(sessions::switch_in_progress());
        }
        let id = entry.ids.message_id.clone();
        inner.queue.push_back(entry);
        let pumped = match self.pump_to(inner, Some(&id)).await {
            Ok(()) => Ok(()),
            Err(e) => {
                if let Some(at) = inner.queue.iter().position(|q| q.ids.message_id == id) {
                    inner.queue.remove(at);
                }
                Err(e)
            }
        };
        pumped?;
        if let Some(entry) = inner.queue.iter_mut().find(|q| q.ids.message_id == id) {
            entry.shown = true;
            let message = entry.shown_as(QueueState::Held);
            self.run(inner, vec![Effect::event(Event::Queued { message })]);
        }
        Ok(())
    }

    /// Start the agent if work is waiting, and hand it what can go now.
    async fn pump(self: &Arc<Self>, inner: &mut Inner) -> Result<(), ChatError> {
        self.pump_to(inner, None).await
    }

    async fn pump_to(
        self: &Arc<Self>,
        inner: &mut Inner,
        mine: Option<&str>,
    ) -> Result<(), ChatError> {
        inner.dispatch_queue = true;
        if inner.queue.is_empty() {
            return Ok(());
        }
        if Self::busy(inner) {
            if let Some(process) = inner.process.as_mut() {
                process.background = false;
            }
            self.hand_over_active_goal(inner, mine).await?;
            self.hand_over_follow_up(inner).await;
            return Ok(());
        }
        self.ensure_process(inner, Start::Explicit).await?;
        self.hand_over(inner, mine).await
    }

    async fn hand_over_active_goal(
        &self,
        inner: &mut Inner,
        mine: Option<&str>,
    ) -> Result<(), ChatError> {
        let Some(process) = inner
            .process
            .as_ref()
            .filter(|process| !process.stopping && !process.driver.broken())
        else {
            return Ok(());
        };
        let Some(index) = inner.queue.iter().position(|entry| {
            !Self::handed_over(inner, &entry.ids.message_id)
                && matches!(&entry.work, Work::Message(message)
                    if process.driver.can_mutate_active_goal(message))
        }) else {
            return Ok(());
        };
        let entry = inner.queue.remove(index).expect("found above");
        let Work::Message(message) = &entry.work else {
            unreachable!("checked above")
        };
        let sent = self
            .mark_dispatch(inner, entry.request_id.as_deref())
            .await
            .and_then(|()| {
                inner
                    .process
                    .as_mut()
                    .expect("checked above")
                    .driver
                    .mutate_active_goal(entry.ids.clone(), message)
                    .map_err(ChatError::from)
            });
        let mut effects = Vec::new();
        if entry.shown {
            effects.push(Effect::event(Event::Unqueued {
                id: entry.ids.message_id.clone(),
            }));
        }
        match sent {
            Ok(sent) => effects.extend(sent),
            Err(error) if mine == Some(entry.ids.message_id.as_str()) => {
                self.run(inner, effects);
                return Err(error);
            }
            Err(error) => {
                effects.extend(Self::change_delivery(
                    inner,
                    &entry,
                    DeliveryState::Failed,
                    Some(error.to_string()),
                ));
                effects.push(Self::unsent_notice(&entry, &error.to_string()));
            }
        }
        self.run(inner, effects);
        Ok(())
    }

    /// Hand waiting work to a running agent, one turn at a time. Work that
    /// fails is shown as not sent, except `mine`, whose error is returned.
    async fn hand_over(&self, inner: &mut Inner, mine: Option<&str>) -> Result<(), ChatError> {
        while inner.process.as_ref().is_some_and(|p| !p.driver.broken()) && !Self::busy(inner) {
            let Some(entry) = inner.queue.front() else {
                break;
            };
            let request_id = entry.request_id.clone();
            if let Some(mut delivery) = request_id
                .as_ref()
                .and_then(|id| inner.conversation.snapshot().deliveries.get(id))
                .filter(|delivery| delivery.steer_outcome == Some(SteerOutcome::Pending))
                .cloned()
            {
                delivery.steer_outcome = Some(SteerOutcome::QueuedForNextTurn);
                self.run(inner, vec![Self::delivery_event(delivery)]);
            }
            // Keep the payload in the checkpoint taken at the dispatch boundary.
            let dispatch = self.mark_dispatch(inner, request_id.as_deref()).await;
            let mut entry = inner.queue.pop_front().expect("checked above");
            let process = inner.process.as_mut().expect("checked above");
            let sent = dispatch.and_then(|()| match &mut entry.work {
                Work::Message(message) => entry
                    .prepared
                    .take()
                    .map_or_else(|| self.prepare_attachments(message), Ok)
                    .and_then(|prepared| {
                        crate::chat_attachments::cache_for_delivery(
                            self.launch.kind,
                            &self.agent_id,
                            &entry.ids.message_id,
                            message,
                            prepared,
                        )
                    })
                    .and_then(|prepared| {
                        process
                            .driver
                            .send_prepared(entry.ids.clone(), message, &prepared)
                            .map_err(ChatError::from)
                    }),
                Work::Compact => process.driver.compact().map_err(ChatError::from),
            });
            let mut effects = Vec::new();
            if entry.shown {
                effects.push(Effect::event(Event::Unqueued {
                    id: entry.ids.message_id.clone(),
                }));
            }
            match sent {
                Ok(more) => {
                    if entry.joins {
                        inner.open_turn = Some(entry.ids.turn_id.clone());
                    }
                    effects.extend(more);
                    if let Work::Message(message) = entry.work {
                        Self::attach_message_parts(&mut effects, &entry.ids.message_id, &message);
                        Self::remember(inner, &entry.ids.turn_id, message);
                    }
                    self.resolve_native_goal_reads(inner, &mut effects).await;
                    self.run(inner, effects);
                }
                Err(e) if mine == Some(entry.ids.message_id.as_str()) => {
                    self.run(inner, effects);
                    return Err(e);
                }
                Err(e) => {
                    effects.extend(Self::change_delivery(
                        inner,
                        &entry,
                        DeliveryState::Failed,
                        Some(e.to_string()),
                    ));
                    effects.push(Self::unsent_notice(&entry, &e.to_string()));
                    self.run(inner, effects);
                }
            }
        }
        Ok(())
    }

    fn unsent_notice(entry: &QueuedEntry, reason: &str) -> Effect {
        Effect::event(Event::Item {
            item: unsent_item(&entry.ids.message_id, entry.text(), reason),
        })
    }

    /// Drop everything waiting, saying why each was not sent.
    fn fail_queue(&self, inner: &mut Inner, reason: &str) {
        let mut effects = Vec::new();
        for entry in std::mem::take(&mut inner.queue) {
            if entry.shown {
                effects.push(Effect::event(Event::Unqueued {
                    id: entry.ids.message_id.clone(),
                }));
            }
            effects.extend(Self::change_delivery(
                inner,
                &entry,
                DeliveryState::Failed,
                Some(reason.into()),
            ));
            effects.push(Self::unsent_notice(&entry, reason));
        }
        if !effects.is_empty() {
            self.run(inner, effects);
        }
    }

    pub async fn interrupt(self: &Arc<Self>) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        if !inner.conversation.snapshot().is_running() {
            return Err(ChatError::NotRunning);
        }
        let Some(process) = inner.process.as_mut() else {
            return Err(ChatError::NotRunning);
        };
        let effects = process.driver.interrupt();
        if self.run(&mut inner, effects) && inner.dispatch_queue {
            self.hand_over(&mut inner, None).await?;
        }
        // A stop is a promise. If the agent has not ended the turn by itself
        // (it never took the message, or it ignores the request), end it by
        // stopping the process; the session reopens on the next message.
        let turn = inner
            .conversation
            .snapshot()
            .turn
            .as_ref()
            .map(|t| t.id.clone());
        let session = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(STOP_PATIENCE).await;
            let still = {
                let inner = session.inner.lock().await;
                let snapshot = inner.conversation.snapshot();
                snapshot.is_running() && snapshot.turn.as_ref().map(|t| t.id.clone()) == turn
            };
            if still {
                session.stop().await;
                // The turn is over: what was queued behind it goes now.
                session.resume_queue().await;
            }
        });
        Ok(())
    }

    /// Whether whoever has `access` may answer with `decision`. An answer
    /// that is remembered also sets the chat up for later.
    pub(crate) async fn may_answer(
        &self,
        access: &pu_core::roles::Access,
        request_id: &str,
        decision: &Decision,
    ) -> bool {
        use pu_core::conversation::OptionKind as Kind;
        use pu_core::protocol::Permission;
        if access.allows(Permission::Configure) {
            return true;
        }
        let Some(chosen) = &decision.option_id else {
            return true;
        };
        let snapshot = self.snapshot().await;
        let request = snapshot.requests.iter().find(|r| r.id == request_id);
        let Some(request) = request else {
            // Refused as unknown where it is answered.
            return true;
        };
        let once = [Kind::AllowOnce, Kind::Deny, Kind::Cancel];
        let option = request.options.iter().find(|option| option.id == *chosen);
        option.is_some_and(|option| once.contains(&option.kind))
    }

    pub async fn respond(
        self: &Arc<Self>,
        request_id: &str,
        decision: &Decision,
    ) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        if pu_core::conversation::is_person_signed(request_id) {
            return self.refuse_signed(&mut inner, request_id, decision);
        }
        if pu_core::conversation::is_person_only(request_id) {
            return self.answer_question(&mut inner, request_id, decision);
        }
        if inner
            .session_picker
            .as_ref()
            .is_some_and(|picker| picker.request.id == request_id)
        {
            let result = self.choose_session(&mut inner, decision).await?;
            drop(inner);
            if let Some(result) = result {
                result.await.map_err(|_| ChatError::NotDelivered)??;
            }
            return Ok(());
        }
        let generation = inner.generation;
        let pending = inner
            .conversation
            .snapshot()
            .requests
            .iter()
            .find(|r| r.id == request_id)
            .cloned();
        let Some(process) = inner.process.as_mut() else {
            return Err(DriverError::UnknownRequest(request_id.to_owned()).into());
        };
        if process.stdin.is_closed() {
            drop(inner);
            return self
                .undeliverable(request_id, pending, generation, Vec::new(), Vec::new())
                .await;
        }
        // Write the answer first; say it was answered only once it was.
        let (writes, events): (Vec<Effect>, Vec<Effect>) = process
            .driver
            .respond(request_id, decision)?
            .into_iter()
            .partition(|effect| matches!(effect, Effect::Write(_)));
        let mut receipts = Vec::new();
        self.run_with(&mut inner, writes, Some(&mut receipts));
        drop(inner);
        // Only a write the agent's stdin took counts. One still waiting
        // behind a full pipe is not known to arrive, and could arrive late.
        let mut delivered = true;
        let mut undecided = Vec::new();
        for mut receipt in receipts {
            match tokio::time::timeout(STOP_GRACE, &mut receipt).await {
                Ok(Ok(true)) => {}
                Ok(_) => delivered = false,
                Err(_) => {
                    delivered = false;
                    undecided.push(receipt);
                }
            }
        }
        if delivered {
            let mut inner = self.inner.lock().await;
            self.run(&mut inner, events);
            if generation == inner.generation && inner.dispatch_queue {
                self.hand_over_follow_up(&mut inner).await;
            }
            return Ok(());
        }
        self.undeliverable(request_id, pending, generation, undecided, events)
            .await
    }

    /// An answer the agent cannot be known to have received. The request is
    /// shown cancelled, and the process is stopped: its turn ends, nothing it
    /// was sent can arrive late, and the next message reopens the session, also
    /// one that is held already.
    ///
    /// Only for the process the answer was written to: if it has already
    /// gone and another has started, the new one is left alone.
    ///
    /// `undecided` are receipts for writes that timed out; `events` are the
    /// driver's, applied after all if those writes finished as the writer
    /// was being stopped.
    async fn undeliverable(
        &self,
        request_id: &str,
        pending: Option<pu_core::conversation::RuntimeRequest>,
        generation: u64,
        mut undecided: Vec<oneshot::Receiver<bool>>,
        events: Vec<Effect>,
    ) -> Result<(), ChatError> {
        let (given, stopped) = {
            let mut inner = self.inner.lock().await;
            let gone = inner.generation != generation || inner.process.is_none();
            if gone {
                // Its process has already gone, and with it the writer; any
                // replacement is left alone. What remains is whether the
                // answer got through before it went.
                drop(inner);
                let mut given = !undecided.is_empty();
                for receipt in undecided {
                    given &= matches!(
                        tokio::time::timeout(STOP_GRACE, receipt).await,
                        Ok(Ok(true))
                    );
                }
                return if given {
                    Ok(())
                } else {
                    Err(ChatError::NotDelivered)
                };
            }
            let Some(process) = inner.process.as_mut() else {
                return Err(ChatError::NotDelivered);
            };
            // Whatever is still queued for it never goes. Aborting only asks:
            // wait until the writer has stopped, so no write can finish after
            // the answer is reported as not given.
            process.writer.abort();
            let _ = (&mut process.writer).await;
            // Closed input makes many an agent leave by itself. It gets no more,
            // and a queued message that it drops from here on is held again.
            process.stopping = true;
            // Asked for in the same lock, the stop is known by the time
            // [`Self::supervise`] looks why it left: what waits is sent on.
            let stopped = self.request_process_stop(Some(generation));
            // A write that finished just before the writer stopped did reach
            // the agent: the answer was given after all. Either way the writer
            // is gone, so this process can take nothing more and is stopped.
            let given = !undecided.is_empty()
                && undecided
                    .iter_mut()
                    .all(|receipt| matches!(receipt.try_recv(), Ok(true)));
            let mut effects = Vec::new();
            let text = if given {
                effects.extend(events);
                "The agent took too long to read your answer. It got it, but was \
                 stopped. It carries on with the messages that wait, or with your next one."
            } else {
                if let Some(mut request) = pending {
                    request.status = pu_core::conversation::RequestStatus::Cancelled;
                    effects.push(Effect::event(Event::Request { request }));
                }
                "The agent stopped reading its input, so your answer could not reach it. \
                 It was stopped. It carries on with the messages that wait, or with your next one."
            };
            effects.push(Effect::event(Event::Item {
                item: pu_core::conversation::Item {
                    id: format!("undelivered:{request_id}"),
                    turn_id: inner
                        .conversation
                        .snapshot()
                        .turn
                        .as_ref()
                        .map(|t| t.id.clone()),
                    status: ItemStatus::Completed,
                    body: ItemBody::Notice {
                        level: NoticeLevel::Warning,
                        text: text.into(),
                    },
                    parent_item_id: None,
                    sender: None,
                    started_at_ms: None,
                    ended_at_ms: None,
                },
            }));
            self.run(&mut inner, effects);
            (given, stopped)
        };
        if let Some(done) = stopped {
            Self::stop_done(done).await;
        }
        if given {
            Ok(())
        } else {
            Err(ChatError::NotDelivered)
        }
    }

    /// Stop the agent's process and wait for it to go. The conversation and
    /// its resume key are kept.
    pub async fn stop(&self) {
        self.stop_process(false).await;
    }

    pub(crate) async fn has_live_process(&self) -> bool {
        self.inner.lock().await.process.is_some()
    }

    /// Make every save of this chat wait `ms` before it writes, as a disk
    /// that hangs. For the engine's tests, which are built on Unix alone.
    #[cfg(all(test, unix))]
    pub(crate) fn slow_saves(&self, ms: u64) {
        if let Some(store) = &self.store {
            store.slow.store(ms, Ordering::SeqCst);
        }
    }

    /// Invalidate older holders of this session after its project is removed,
    /// without discarding the saved conversation or native resume key. Its
    /// writer ends too (see [`Store::close`]), so that a chat opened anew
    /// reads and writes its files alone: whether it has, within the limit.
    pub(crate) async fn retire(&self) -> bool {
        self.inner.lock().await.shutting_down = true;
        self.stop().await;
        match &self.store {
            Some(store) => store.close(&self.agent_id).await,
            None => true,
        }
    }

    /// This chat's writer, to wait for once the chat is retired. None without
    /// a store.
    pub(crate) fn writer(&self) -> Option<LateWriter> {
        self.store.as_ref().map(Store::writer)
    }

    pub(crate) async fn stop_for_shutdown(&self) {
        self.stop_process(true).await;
    }

    async fn stop_process(&self, shutdown: bool) {
        let mut inner = self.inner.lock().await;
        inner.allow_background_start = false;
        inner.dispatch_queue = false;
        inner.shutting_down |= shutdown;
        let switching = inner.session_switch.is_some();
        if switching {
            // A candidate may already have read a frame. Retire its
            // generation before releasing the lock or waiting for its exit.
            inner.generation += 1;
            inner.process.take();
            self.fail_switch(
                &mut inner,
                ChatError::InvalidState("The chat stopped while switching sessions.".into()),
            );
        }
        if !shutdown {
            self.record_stopped(&mut inner);
        }
        let stopped = self.request_process_stop((!switching).then_some(inner.generation));
        drop(inner);
        if let Some(mut stopped) = stopped {
            let _ = tokio::time::timeout(STOP_GRACE * 3, stopped.wait_for(|done| *done)).await;
        }
    }

    pub(crate) async fn start_early(self: &Arc<Self>) {
        let _ = self.start_background(Start::Early).await;
    }

    /// Whether a trigger's message has to wait, because sending it would start
    /// a program the project has changed since the person approved it. Only the
    /// person may start that one. The chat says so once per wait.
    pub(crate) async fn holds_for_changed_program(&self) -> bool {
        self.waits_for_the_person(&mut *self.inner.lock().await)
    }

    fn waits_for_the_person(&self, inner: &mut Inner) -> bool {
        if !self.launch.project_program || inner.process.is_some() {
            return false;
        }
        let recorded = self
            .store
            .as_ref()
            .and_then(|store| Recovery::read(&store.recovery_path));
        let changed = recorded.is_some_and(|recorded| {
            Recovery::for_launch(&self.launch)
                .is_none_or(|current| current.launch != recorded.launch)
        });
        // A message ends the wait, so one said since the last still stands.
        let items = &inner.conversation.snapshot().items;
        let said = items
            .iter()
            .rev()
            .take_while(|item| !matches!(item.body, ItemBody::UserMessage { .. }))
            .any(|item| matches!(&item.body, ItemBody::Notice { text, .. } if text == PROGRAM_CHANGED));
        if changed && !said {
            let item = pu_core::conversation::Item::new(
                format!("program-changed:{}", pu_core::id::session_id()),
                None,
                ItemStatus::Completed,
                ItemBody::Notice {
                    level: NoticeLevel::Warning,
                    text: PROGRAM_CHANGED.into(),
                },
            );
            self.run(inner, vec![Effect::event(Event::Item { item })]);
        }
        changed
    }

    pub(crate) async fn restore_process(self: &Arc<Self>, intent: Restore) {
        let started = self.start_background(Start::Restore(intent)).await;
        if intent == Restore::Queued
            && let Some((generation, mut ready)) = started
        {
            let session = self.clone();
            tokio::spawn(async move {
                // Keep the messages in the host queue until the session opens.
                // A failed restore leaves the work held for the next attempt.
                if ready.wait_for(|ready| *ready).await.is_err() {
                    return;
                }
                let mut inner = session.inner.lock().await;
                if inner.generation == generation
                    && !inner.shutting_down
                    && inner.process.is_some()
                    && inner.recovery.as_ref().is_none_or(|record| record.running)
                    && !session
                        .store
                        .as_ref()
                        .is_some_and(|store| store.forgotten.load(Ordering::SeqCst))
                    && let Err(error) = session.pump(&mut inner).await
                {
                    tracing::debug!(agent = %session.agent_id, %error, "could not resume chat queue");
                }
            });
        }
    }

    async fn start_background(
        self: &Arc<Self>,
        start: Start,
    ) -> Option<(u64, watch::Receiver<bool>)> {
        let mut inner = self.inner.lock().await;
        if !std::mem::take(&mut inner.allow_background_start) {
            return None;
        }
        if let Err(error) = self.ensure_process(&mut inner, start).await {
            tracing::debug!(agent = %self.agent_id, %error, "chat agent did not open");
            return None;
        }
        inner
            .process
            .as_ref()
            .map(|process| (inner.generation, process.initialized.subscribe()))
    }

    fn write_recovery(&self, inner: &Inner) {
        if let (Some(store), Some(recovery)) = (&self.store, &inner.recovery)
            && !store.forgotten.load(Ordering::SeqCst)
            && let Err(error) =
                std::fs::create_dir_all(store.recovery_path.parent().expect("store directory"))
                    .and_then(|()| serde_json::to_vec(recovery).map_err(std::io::Error::other))
                    .and_then(|bytes| {
                        pu_core::private_fs::write_private_file(&store.recovery_path, &bytes)
                    })
        {
            tracing::warn!(agent = %self.agent_id, %error, "could not record running chat");
        }
    }

    fn record_stopped(&self, inner: &mut Inner) {
        // Each waiter learns at once that its answer will not come.
        inner.pending_actions.clear();
        if let Some(record) = inner.recovery.as_mut()
            && std::mem::replace(&mut record.running, false)
        {
            self.write_recovery(inner);
        }
    }

    /// Wait until a process that was asked to stop has gone.
    async fn stop_done(mut done: watch::Receiver<bool>) {
        let _ = tokio::time::timeout(STOP_GRACE * 3, done.wait_for(|d| *d)).await;
    }

    fn request_process_stop(&self, generation: Option<u64>) -> Option<watch::Receiver<bool>> {
        let mut control = self.control.lock().unwrap_or_else(|e| e.into_inner());
        let control = control
            .as_mut()
            .filter(|c| generation.is_none_or(|g| g == c.generation))?;
        if let Some(stop) = control.stop.take() {
            let _ = stop.send(());
        }
        Some(control.done.clone())
    }

    /// The agent was killed: delete its saved conversation for good.
    pub fn forget(&self) {
        crate::chat_attachments::remove_agent_cache(&self.agent_id);
        if let Some(store) = &self.store {
            store.forgotten.store(true, Ordering::SeqCst);
            let _ = std::fs::remove_file(&store.recovery_path);
            let _ = std::fs::remove_dir_all(&store.history_path);
            if let Ok(mut frames) = store.frames.lock() {
                frames.remove();
            }
            // Wake the writer, which deletes the file.
            store.latest.send_modify(|_| {});
        }
    }

    async fn ensure_process(
        self: &Arc<Self>,
        inner: &mut Inner,
        start: Start,
    ) -> Result<(), ChatError> {
        if inner.shutting_down
            || self
                .store
                .as_ref()
                .is_some_and(|store| store.forgotten.load(Ordering::SeqCst))
        {
            return Err(ChatError::InvalidState("the chat is closing".into()));
        }
        if inner.session_switch.is_some() && start != Start::Switch {
            return Err(sessions::switch_in_progress());
        }
        if start == Start::Explicit {
            inner.allow_background_start = false;
        }
        if let Some(process) = inner.process.as_mut() {
            if start == Start::Explicit {
                let was_background = std::mem::take(&mut process.background);
                let mut effects = process.driver.activate();
                let tools_note = process.tools_note.take();
                if was_background {
                    let mode = inner
                        .conversation
                        .snapshot()
                        .session
                        .current_mode
                        .as_deref();
                    effects.extend(self.start_notes(mode, tools_note));
                } else {
                    // A session the person switched to says it once used.
                    effects.extend(tools_note.map(tools_notice));
                }
                if !effects.is_empty() {
                    self.run(inner, effects);
                }
            }
            return Ok(());
        }
        let recovery_store = self.store.as_ref();
        let current_launch = recovery_store.and_then(|_| Recovery::for_launch(&self.launch));
        let recorded = recovery_store.and_then(|store| Recovery::read(&store.recovery_path));
        let restoring = matches!(start, Start::Restore(_));
        if let Start::Restore(intent) = start {
            let intent = if inner.queue.is_empty() {
                Restore::Running
            } else {
                intent
            };
            if !self.launch.can_restore(
                recorded.as_ref(),
                current_launch.as_ref(),
                self.store
                    .as_ref()
                    .is_some_and(|store| store.recovery_path.exists()),
                intent,
            ) {
                return Ok(());
            }
        }
        let snapshot = inner.conversation.snapshot();
        let recovering = recorded.filter(|record| {
            current_launch
                .as_ref()
                .is_some_and(|current| record.launch == current.launch)
                && (!inner.explicit_selection || record.native == snapshot.thread.native_session_id)
        });
        let native = recovering
            .as_ref()
            .and_then(|record| record.native.clone())
            .or_else(|| snapshot.thread.native_session_id.clone())
            .or_else(|| self.launch.session_id.clone());
        // A session exists on the agent's side once the agent has said or
        // done something in it; a turn that failed before that left nothing.
        let agent_spoke = snapshot.items.iter().any(|item| {
            !matches!(
                item.body,
                ItemBody::UserMessage { .. } | ItemBody::Notice { .. }
            )
        });
        // Kept until a process starts: a start that fails must not lose it.
        let known_history =
            agent_spoke || snapshot.turn.as_ref().is_some_and(|turn| turn.acknowledged);
        // A chat made by `fork` copies its source until it has history of
        // its own; one made by `open_session` always resumes what it opened.
        let origin = self.launch.origin.as_ref();
        let fork_pending = matches!(origin, Some(SessionOrigin::Fork { .. })) && !known_history;
        let native = if fork_pending {
            origin.map(|origin| origin.session_id().to_owned())
        } else {
            native.or_else(|| origin.map(|origin| origin.session_id().to_owned()))
        };
        let opened_existing = matches!(origin, Some(SessionOrigin::Open { .. })) || fork_pending;
        let native_ready = native.is_some()
            && (opened_existing
                || match self.launch.kind {
                    DriverKind::Claude | DriverKind::Codex => {
                        // The committed explicit Codex selection already proved
                        // the thread is durable, even if writing its sidecar was interrupted.
                        (self.launch.kind == DriverKind::Codex && inner.explicit_selection)
                            || recovering
                                .as_ref()
                                .map_or(known_history, |record| record.acknowledged)
                    }
                    DriverKind::Acp => snapshot.capabilities.resume || agent_spoke || restoring,
                    // pi writes a session with its first reply, not before.
                    DriverKind::Pi => agent_spoke,
                });
        let selected = if start == Start::Switch {
            inner.session_switch.as_ref().map(|switch| &switch.target)
        } else {
            None
        };
        let plan = match selected {
            Some(SessionTarget::Fresh) => OpenPlan::Fresh { new_id: true },
            Some(SessionTarget::Resume(_)) => OpenPlan::Resume,
            None => inner.next_open.unwrap_or(if native_ready {
                OpenPlan::Resume
            } else {
                OpenPlan::Fresh { new_id: false }
            }),
        };
        let (resume, session_id) = if start == Start::List {
            (None, None)
        } else {
            match plan {
                OpenPlan::Resume => (
                    match selected {
                        Some(SessionTarget::Resume(id)) => Some(id.clone()),
                        _ => native.clone(),
                    },
                    None,
                ),
                // pi has an ID for a session before it saves it. Asking for
                // that ID again opens it, saved or not.
                OpenPlan::Fresh { new_id: false } if self.launch.kind == DriverKind::Pi => {
                    (None, native)
                }
                OpenPlan::Fresh { new_id: false } => {
                    (None, self.launch.session_id.as_ref().and(native))
                }
                OpenPlan::Fresh { new_id: true } => (
                    None,
                    (self.launch.kind == DriverKind::Claude).then(pu_core::id::session_id),
                ),
            }
        };
        // A session switch (`/new`, `/resume`) leaves the fork behind.
        let fork = (fork_pending && selected.is_none() && plan == OpenPlan::Resume)
            .then(|| origin.cloned())
            .flatten();
        // Claude replays nothing of a session it resumes; the other
        // drivers send the history as `NativeHistory` (see `run_with`). So
        // for a fork's copy or an opened session, the host reads it.
        let claude_history_from = (self.launch.kind == DriverKind::Claude)
            .then(|| match (&fork, origin) {
                (
                    Some(SessionOrigin::Fork {
                        session_id,
                        native_at,
                    }),
                    _,
                ) => Some((session_id.clone(), native_at.clone())),
                (None, Some(SessionOrigin::Open { session_id }))
                    if selected.is_none() && plan == OpenPlan::Resume =>
                {
                    Some((session_id.clone(), None))
                }
                _ => None,
            })
            .flatten();
        let opening_native = resume.clone().or_else(|| session_id.clone());
        let resuming = resume.is_some();
        let (model, mode) = if matches!(selected, Some(SessionTarget::Resume(_))) {
            let session = inner
                .session_switch
                .as_ref()
                .and_then(|switch| switch.archived.as_ref())
                .map(|snapshot| &snapshot.session);
            (
                session
                    .and_then(|session| session.current_model.clone())
                    .or_else(|| self.launch.model.clone()),
                self.resumed_mode(
                    session.and_then(|session| session.current_mode.clone()),
                    recovering
                        .as_ref()
                        .and_then(|record| record.mode.clone())
                        .or_else(|| snapshot.session.current_mode.clone()),
                ),
            )
        } else {
            (
                recovering
                    .as_ref()
                    .and_then(|record| record.model.clone())
                    .or_else(|| snapshot.session.current_model.clone())
                    .or_else(|| self.launch.model.clone()),
                recovering
                    .as_ref()
                    .and_then(|record| record.mode.clone())
                    .or_else(|| snapshot.session.current_mode.clone()),
            )
        };
        // A confined chat has no other mode than the one it opens in.
        let mode = mode.filter(|_| !self.launch.access.is_confined());
        let background = matches!(start, Start::Early | Start::Restore(_));
        // A chat that asked must be asking again before it is sent anything,
        // or not open.
        let must_ask =
            self.launch.permission == PermissionMode::AgentDefault && self.asks_in(mode.as_deref());
        let scope = process_scope();
        // Each host process is a run: capacity, the guardian, `PU_RUN_ID` and,
        // on Linux with a delegated cgroup, the run's leaf (C12, C14).
        let run = match self.runs.get() {
            Some(launcher) => Some((
                launcher
                    .accept(self.subject(), "chat", None)
                    .await
                    .map_err(run_refused)?,
                launcher.shutdown_killed(),
            )),
            None => None,
        };
        // A chat never fails to open over its tools: it says it has none.
        let mut tools_note = None;
        let given = match &self.launch.tools {
            Some(tools) => {
                let version = self.launch.version.as_deref();
                let context = self.launch.workspace_context.as_ref();
                let project = context.map_or(self.project_root.as_str(), |c| c.tools_project());
                let credential = run.as_ref().and_then(|(run, _)| run.credential());
                let given = tools.give(
                    self.launch.kind,
                    version,
                    &self.agent_id,
                    project,
                    credential,
                );
                given.await.unwrap_or_else(|reason| {
                    tracing::warn!(agent = %self.agent_id, %reason, "a chat has no PurePoint tools");
                    tools_note = Some(format!("This chat has no PurePoint tools: {reason}"));
                    None
                })
            }
            None => None,
        };
        let has_tools = given.is_some();
        if let Some((run, _)) = run.as_ref().filter(|_| !has_tools) {
            run.without_tools();
        }
        let crate::agent_tools::Given {
            servers: mcp_servers,
            file: servers_file,
        } = given.unwrap_or_default();
        let workspace_note = match &self.launch.workspace_context {
            Some(context) => {
                context.set_tools(has_tools);
                context.refresh().await
            }
            None => None,
        };
        let claude_flags = if self.launch.kind == DriverKind::Claude {
            self.launch
                .workspace_context
                .as_ref()
                .filter(|_| workspace_note.is_some())
                .map(|context| {
                    context.claude_args(
                        &self.launch.args,
                        resume.as_ref().and(self.launch.version.as_deref()),
                    )
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let approval_extension = if self.launch.kind == DriverKind::Pi {
            let env = self.launch.env.clone();
            let path = tokio::task::spawn_blocking(move || write_pi_approvals(&env))
                .await
                .map_err(std::io::Error::other)
                .flatten()
                .map_err(|e| {
                    ChatError::Spawn(format!("could not write pi's approval extension: {e}"))
                })?;
            Some(path.to_string_lossy().into_owned())
        } else {
            None
        };
        let mut driver = driver::open(
            self.launch.kind,
            OpenOptions {
                agent: self.launch.known_agent.clone(),
                cwd: self.launch.cwd.clone(),
                // pi's flag takes the note's file, as Claude's does: a
                // Windows command line cannot carry its line breaks.
                workspace_instructions: match &self.launch.workspace_context {
                    Some(context) if self.launch.kind == DriverKind::Pi => {
                        workspace_note.map(|_| context.path().display().to_string())
                    }
                    _ => workspace_note,
                },
                session_id,
                resume,
                require_exact_resume: false,
                permission: if must_ask {
                    PermissionMode::Ask
                } else {
                    self.launch.permission
                },
                codex_sandbox: self.launch.codex_sandbox,
                model,
                id_scope: scope.clone(),
                agent_version: self.launch.version.clone(),
                restore_only: restoring || start == Start::List,
                // The others return a session's history as they open it; pi
                // is asked.
                import_history: resuming
                    && (start == Start::Switch
                        || (self.launch.kind == DriverKind::Pi
                            && matches!(origin, Some(SessionOrigin::Open { .. }))
                            && snapshot.items.is_empty())),
                persist_fresh: start == Start::Switch && !resuming,
                fork,
                remote_control: self.launch.remote_control.clone(),
                allow_safety_checks: self.launch.allow_safety_checks,
                auth_method: None,
                approval_extension,
                ephemeral: false,
                mcp_servers,
                tool_gate: self.launch.access.is_confined().then(|| {
                    crate::roles::gate(Arc::clone(&self.launch.access), Path::new(&self.launch.cwd))
                }),
            },
        );
        let mut args = self.launch.args.clone();
        args.extend(claude_flags);
        args.extend(driver.launch_args());

        let env = self.launch.env.as_slice();
        let mut command = agent_command(
            &self.launch.command,
            &args,
            env,
            Path::new(&self.launch.cwd),
            self.launch.disclaim,
        )
        .map_err(|e| ChatError::Spawn(format!("{}: {e}", self.launch.command)))?;
        command
            .current_dir(&self.launch.cwd)
            .env_clear()
            .envs(env.iter().cloned())
            .kill_on_drop(true);
        for key in &self.launch.env_remove {
            command.env_remove(key);
        }
        if let Some((run, _)) = &run {
            command.env(crate::engine_state::RUN_ID_ENV, run.run_id());
            #[cfg(target_os = "linux")]
            if let Some(procs) = run.cgroup_procs() {
                join_cgroup_before_exec(&mut command, procs);
            }
            run.starting().await.map_err(run_refused)?;
        }
        let (mut child, containment) = spawn_contained(&mut command, [AgentStream::Piped; 3])
            .map_err(|e| ChatError::Spawn(format!("{}: {e}", self.launch.command)))?;
        if start == Start::Explicit {
            inner.next_open = None;
        }
        if !matches!(start, Start::Switch | Start::List) {
            inner.recovery = recovering.or(current_launch).map(|mut record| {
                record.running = true;
                record.native = opening_native;
                record.acknowledged = resuming;
                record.prompted = resuming && (record.prompted || known_history);
                record.mode = record.mode.or_else(|| mode.clone());
                record
            });
            self.write_recovery(inner);
        }
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let pid = child.id().unwrap_or(0);
        let (exit_tx, exit_rx) = watch::channel(None);
        let shutdown_killed = match run {
            Some((run, shutdown_killed)) => {
                if let Err(error) = run
                    .running(pid, exit_rx, Arc::clone(&shutdown_killed))
                    .await
                {
                    // Untracked, the host must not run on: it is killed and
                    // its run recorded failed (P0 gate A3).
                    let _ = child.start_kill();
                    let message = match error {
                        pu_core::protocol::Response::Error { message, .. } => message,
                        other => format!("{other:?}"),
                    };
                    return Err(ChatError::Run {
                        code: "STATE_ERROR".into(),
                        message,
                    });
                }
                Some(shutdown_killed)
            }
            None => None,
        };

        let (stop_tx, stop_rx) = oneshot::channel();
        let (done_tx, done_rx) = watch::channel(false);
        let done_tx = Done {
            done: done_tx,
            exit: exit_tx,
            shutdown_killed,
            _servers: servers_file,
        };
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel();
        let writer = tokio::spawn(write_stdin(stdin, stdin_rx, self.agent_id.clone(), pid));
        inner.generation += 1;
        inner.last_activity = Instant::now();
        let generation = inner.generation;
        *self.control.lock().unwrap_or_else(|e| e.into_inner()) = Some(Control {
            generation,
            stop: Some(stop_tx),
            done: done_rx,
        });
        let mut effects = driver.start();
        if self.launch.kind == DriverKind::Claude {
            let mut capabilities = inner.conversation.snapshot().capabilities;
            capabilities.steer = driver.capabilities().steer;
            capabilities.native_follow_up = driver.capabilities().native_follow_up;
            capabilities.set_mode = driver.capabilities().set_mode;
            effects.push(Effect::event(Event::Capabilities { capabilities }));
        }
        if restoring {
            if let Some(recovery) = &inner.recovery
                && (recovery.model.is_some() || recovery.mode.is_some())
            {
                effects.push(Effect::event(Event::SessionInfo {
                    session: Box::new(pu_core::conversation::SessionInfoUpdate {
                        current_model: recovery.model.clone(),
                        current_mode: recovery.mode.clone(),
                        ..Default::default()
                    }),
                }));
            }
            effects.retain(|effect| {
                !matches!(effect, Effect::Event(event) if matches!(
                    event.as_ref(), Event::Thread { thread } if thread.native_session_id.is_none()
                ))
            });
        }
        let mut wanted_mode = mode.clone();
        if start != Start::List
            && let Some(mode) = &mode
            && let Ok(more) = driver.set_mode(mode)
        {
            // Codex confirms it at once: what it reports from here on counts.
            if more.iter().any(|effect| {
                matches!(effect, Effect::Event(event) if matches!(event.as_ref(),
                    Event::SessionInfo { session } if session.current_mode.as_ref() == Some(mode)))
            }) {
                wanted_mode = None;
            }
            effects.extend(more);
        }
        if start == Start::Explicit {
            effects.extend(self.start_notes(mode.as_deref(), tools_note.take()));
        }
        inner.process = Some(Process {
            driver,
            stdin: stdin_tx,
            writer,
            pid,
            scope,
            plan,
            start,
            opened: false,
            background,
            stopping: false,
            initialized: watch::Sender::new(false),
            prompted: start != Start::Switch
                && inner
                    .recovery
                    .as_ref()
                    .is_some_and(|record| record.prompted),
            wanted_mode: mode,
            must_ask,
            tools_note,
            only_queued: BTreeMap::new(),
            _containment: containment,
        });
        if start == Start::List {
            effects.retain(|effect| matches!(effect, Effect::Write(_)));
            self.run(inner, effects);
        } else if let Some(switch) = inner.session_switch.as_mut() {
            let (writes, staged) = effects
                .into_iter()
                .partition(|effect| matches!(effect, Effect::Write(_)));
            switch.staged = staged;
            self.run(inner, writes);
        } else {
            if let Some((session_id, native_at)) = claude_history_from
                && inner.conversation.snapshot().items.is_empty()
            {
                let (cwd, env) = (self.launch.cwd.clone(), self.launch.env.clone());
                let read = tokio::task::spawn_blocking(move || {
                    sessions::claude_resumed_history(&session_id, native_at.as_deref(), &cwd, &env)
                })
                .await;
                match read {
                    Ok(Ok(items)) => effects.insert(
                        0,
                        Effect::NativeHistory {
                            items,
                            limited: false,
                        },
                    ),
                    Ok(Err(error)) => {
                        tracing::warn!(agent = %self.agent_id, %error, "could not read the resumed Claude history")
                    }
                    Err(error) => {
                        tracing::warn!(agent = %self.agent_id, %error, "could not read the resumed Claude history")
                    }
                }
            }
            self.run(inner, effects);
        }
        // A restored chat shows its saved mode at once. That was not the agent.
        if let Some(process) = inner.process.as_mut() {
            process.wanted_mode = wanted_mode;
        }

        let lines = Arc::new(StdMutex::new(VecDeque::new()));
        let stderr = StderrTail {
            reader: tokio::spawn(collect_stderr(stderr, lines.clone())),
            lines,
        };
        tokio::spawn(self.clone().supervise(
            generation,
            child,
            BufReader::new(stdout),
            stop_rx,
            done_tx,
            stderr,
        ));
        Ok(())
    }

    /// The mode for a session this chat switches to: the one that session was
    /// left in here, else the chat's own. A chat that asks keeps asking.
    fn resumed_mode(&self, saved: Option<String>, chat: Option<String>) -> Option<String> {
        const PI: [&str; 3] = ["ask", "accept_edits", "auto"];
        let strictness = |mode: &Option<String>| {
            PI.iter()
                .position(|known| mode.as_deref() == Some(*known))
                .unwrap_or(PI.len())
        };
        let keeps = if self.launch.kind == DriverKind::Pi {
            strictness(&chat) < strictness(&saved)
        } else {
            self.asks_in(chat.as_deref())
        };
        if keeps { chat } else { saved.or(chat) }
    }

    /// Whether `mode` is the one in which this known agent asks first.
    fn asks_in(&self, mode: Option<&str>) -> bool {
        let known = self.launch.known_agent.as_deref();
        mode.is_some()
            && pu_core::conversation::AGENTS
                .iter()
                .any(|agent| Some(agent.id) == known && agent.ask_mode == mode)
    }

    /// Set the mode of a chat that has not started yet.
    pub(crate) async fn start_in_mode(&self, mode: String) {
        let mut inner = self.inner.lock().await;
        self.run(
            &mut inner,
            vec![Effect::event(Event::SessionInfo {
                session: Box::new(pu_core::conversation::SessionInfoUpdate {
                    current_mode: Some(mode),
                    ..Default::default()
                }),
            })],
        );
    }

    /// What a start shows once: the version note and the launch flags chat
    /// mode cannot honour. Fixed IDs, so restarts do not repeat them.
    fn start_notes(&self, mode: Option<&str>, tools: Option<String>) -> Vec<Effect> {
        let asks = matches!(mode, Some("ask" | "accept_edits"));
        let flags = self
            .launch
            .launch_notes
            .iter()
            .enumerate()
            .filter(|(_, note)| !(asks && *note == PI_DOES_NOT_ASK))
            .map(|(at, note)| {
                Effect::event(Event::Item {
                    item: notice(format!("launch-note-{at}"), note.clone()),
                })
            });
        self.version_note()
            .into_iter()
            .chain(flags)
            .chain(tools.map(tools_notice))
            .collect()
    }

    fn version_note(&self) -> Option<Effect> {
        let text = self.launch.version_note.clone()?;
        // One fixed ID: shown once, however often the process restarts.
        Some(Effect::event(Event::Item {
            item: notice("version-note".into(), text),
        }))
    }

    /// Queue frames for the agent, apply events, publish what changed.
    /// Never waits: the caller holds the session lock.
    fn correlate_delivery(inner: &Inner, event: &Event) -> Vec<Effect> {
        if !matches!(event, Event::Item { item } if matches!(item.body, ItemBody::UserMessage { .. }))
            && !matches!(
                event,
                Event::TurnAcknowledged { .. } | Event::TurnEnded { .. }
            )
        {
            return Vec::new();
        }
        let snapshot = inner.conversation.snapshot();
        let mut updates = Vec::new();
        for delivery in snapshot.deliveries.values() {
            if !delivery.pending() || delivery.state == DeliveryState::Queued {
                continue;
            }
            let mut next = delivery.clone();
            match event {
                Event::Item { item } if item.id == next.message_id => {
                    if item.status == ItemStatus::Cancelled {
                        next.state = DeliveryState::Withdrawn;
                        if next.steer_outcome == Some(SteerOutcome::Pending) {
                            next.steer_outcome = None;
                        }
                    } else if let Some(turn_id) = &item.turn_id {
                        let steered = next.turn_id != *turn_id;
                        next.accepted_turn_id = steered.then(|| turn_id.clone());
                        if steered
                            && let Some(turn) =
                                snapshot.turn.as_ref().filter(|turn| turn.id == *turn_id)
                        {
                            // Codex can acknowledge a steer just after the receiving
                            // turn ended. The driver's pending steer holds the next turn.
                            next.acknowledged = true;
                            if next.steer_outcome == Some(SteerOutcome::Pending) {
                                next.steer_outcome = Some(SteerOutcome::JoinedRunningTurn);
                            }
                            next.state = match turn.status {
                                TurnStatus::Running => DeliveryState::Accepted,
                                TurnStatus::Completed => DeliveryState::Completed,
                                TurnStatus::Failed => DeliveryState::Failed,
                                TurnStatus::Interrupted => DeliveryState::Interrupted,
                            };
                            next.error.clone_from(&turn.error);
                            next.stop_reason.clone_from(&turn.stop_reason);
                        }
                    }
                }
                Event::TurnAcknowledged { turn_id } if turn_id == next.effective_turn_id() => {
                    next.state = DeliveryState::Accepted;
                    next.acknowledged = true;
                }
                Event::TurnEnded {
                    turn_id,
                    status,
                    error,
                    stop_reason,
                    ..
                } if turn_id == next.effective_turn_id() => {
                    next.state = match status {
                        TurnStatus::Completed => {
                            next.acknowledged = true;
                            DeliveryState::Completed
                        }
                        TurnStatus::Failed => DeliveryState::Failed,
                        TurnStatus::Interrupted => DeliveryState::Interrupted,
                        TurnStatus::Running => continue,
                    };
                    next.error.clone_from(error);
                    next.stop_reason.clone_from(stop_reason);
                    next.acknowledged |= stop_reason.is_some();
                }
                _ => continue,
            }
            if next != *delivery {
                updates.push(Self::delivery_event(next));
            }
        }
        updates
    }

    fn run(&self, inner: &mut Inner, effects: Vec<Effect>) -> bool {
        self.run_with(inner, effects, None)
    }

    /// [`run`](Self::run), collecting a receipt for each frame written, which
    /// says whether it reached the agent's stdin.
    fn run_with(
        &self,
        inner: &mut Inner,
        effects: Vec<Effect>,
        mut receipts: Option<&mut Vec<oneshot::Receiver<bool>>>,
    ) -> bool {
        let mut trigger_changed = false;
        let mut persist = false;
        let mut notify = false;
        let mut ended = false;
        let mut effects = VecDeque::from(effects);
        while let Some(effect) = effects.pop_front() {
            match effect {
                // A chat made by `fork` starts on a copy of its source, and
                // one made by `open_session` on the session it opened: show
                // the history its driver read, once, while the transcript is
                // still empty. Elsewhere history is a session switch's
                // (`chat_sessions`), which merges it with what is saved.
                Effect::NativeHistory { items, .. }
                    if matches!(
                        self.launch.origin,
                        Some(SessionOrigin::Fork { .. } | SessionOrigin::Open { .. })
                    ) && inner.conversation.snapshot().items.is_empty() =>
                {
                    for item in items.into_iter().rev() {
                        effects.push_front(Effect::event(Event::Item { item }));
                    }
                }
                Effect::NativeHistory { .. } => {}
                Effect::NativeGoalRead { .. } => {}
                Effect::NativeSessions { request_id, result } => {
                    if let Some(pending) = inner.native_list.as_mut()
                        && pending.request_id == request_id
                        && pending.generation == inner.generation
                        && let Some(response) = pending.response.take()
                    {
                        let _ = response.send(result);
                    }
                }
                Effect::ControlComplete { message_id, error } => {
                    if let Some(mut delivery) = inner
                        .conversation
                        .snapshot()
                        .deliveries
                        .values()
                        .find(|delivery| delivery.message_id == message_id && delivery.pending())
                        .cloned()
                    {
                        delivery.state = if error.is_some() {
                            DeliveryState::Failed
                        } else {
                            DeliveryState::Completed
                        };
                        delivery.acknowledged = error.is_none();
                        delivery.error = error;
                        effects.push_front(Self::delivery_event(delivery));
                    }
                }
                Effect::NativeInboxAccepted { message_id } => {
                    inner
                        .queue
                        .retain(|entry| entry.ids.message_id != message_id);
                    if let Some(mut delivery) = inner
                        .conversation
                        .snapshot()
                        .deliveries
                        .values()
                        .find(|receipt| {
                            receipt.message_id == message_id
                                && receipt.steer_outcome == Some(SteerOutcome::Pending)
                        })
                        .cloned()
                    {
                        delivery.state = DeliveryState::Accepted;
                        delivery.acknowledged = true;
                        delivery.steer_outcome = None;
                        delivery.native_inbox_accepted = true;
                        effects.push_front(Self::delivery_event(delivery));
                    }
                }
                Effect::ActionResult { token, result } => {
                    match inner.pending_actions.remove(&token) {
                        Some(waiter) => {
                            let _ = waiter.send(result);
                        }
                        None => tracing::debug!(
                            agent = %self.agent_id,
                            token = token.0,
                            "answer to an action no one is waiting for"
                        ),
                    }
                }
                Effect::Steer {
                    message_id,
                    outcome,
                    fallback,
                } => {
                    let updates = Self::steer_effects(inner, &message_id, outcome, fallback);
                    for update in updates.into_iter().rev() {
                        effects.push_front(update);
                    }
                }
                Effect::Write(frame) => {
                    let Some(process) = inner.process.as_mut() else {
                        continue;
                    };
                    let is_prompt = frame["type"] == "user"
                        || matches!(
                            frame["method"].as_str(),
                            Some("session/prompt" | "turn/start" | "review/start")
                        );
                    if is_prompt && !process.prompted {
                        process.prompted = true;
                        if let Some(recovery) = inner.recovery.as_mut() {
                            recovery.prompted = true;
                            self.write_recovery(inner);
                        }
                    }
                    let process = inner.process.as_mut().expect("checked above");
                    self.log_frame("out", &frame);
                    let mut bytes = frame.to_string().into_bytes();
                    bytes.push(b'\n');
                    let written = receipts.as_deref_mut().map(|receipts| {
                        let (tx, rx) = oneshot::channel();
                        receipts.push(rx);
                        tx
                    });
                    let _ = process.stdin.send(StdinFrame { bytes, written });
                }
                Effect::Event(event) => {
                    let next_window = if let Some(window) = &inner.revision_window
                        && inner.conversation.snapshot().revision == window.last
                    {
                        match window.next() {
                            Ok(next) => Some(next),
                            Err(error) => {
                                // Keep the last published snapshot intact when a new
                                // range cannot be recorded durably.
                                tracing::error!(agent = %self.agent_id, %error, "could not extend chat revision range");
                                break;
                            }
                        }
                    } else {
                        None
                    };
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let mut event = *event;
                    if let Event::Request { request } = &event
                        && !person::may_show(inner, request)
                    {
                        tracing::warn!(agent = %self.agent_id, "an agent's request that looks like one for the person was left out");
                        continue;
                    }
                    if let Event::Queued { message } = &mut event
                        && let Some(earlier) = inner
                            .conversation
                            .snapshot()
                            .queued
                            .iter()
                            .find(|earlier| earlier.id == message.id)
                    {
                        message.text.clone_from(&earlier.text);
                        message.sender.clone_from(&earlier.sender);
                    }
                    let mut event = inner.conversation.stamp(event, now_ms);
                    if let Event::Capabilities { capabilities } = &mut event {
                        *capabilities = capabilities.union(inner.extra_capabilities);
                    }
                    // The agent started a turn with a plain send it had
                    // queued itself (its receipt settles after this event).
                    if let Event::TurnStarted { turn_id, .. } = &event
                        && inner
                            .queue
                            .iter()
                            .any(|entry| entry.joins && entry.ids.turn_id == *turn_id)
                    {
                        inner.open_turn = Some(turn_id.clone());
                    }
                    if let Event::Unqueued { id } = &event
                        && Self::handed_over(inner, id)
                    {
                        inner.queue.retain(|entry| entry.ids.message_id != *id);
                    }
                    let items = &inner.conversation.snapshot().items;
                    let also = inner.changes.before(&event, items);
                    if !inner.conversation.apply(&event, now_ms) {
                        continue;
                    }
                    if let Some(next) = next_window {
                        if inner.conversation.snapshot().revision < next.first {
                            inner.recent.clear();
                            inner.conversation.set_revision_floor(next.first);
                        }
                        inner.revision_window = Some(next);
                    }
                    if let Some(recovery) = inner.recovery.as_mut() {
                        let changed = match &event {
                            Event::Thread { thread }
                                if thread.native_session_id != recovery.native =>
                            {
                                if recovery.native.is_some() {
                                    recovery.acknowledged = false;
                                    recovery.prompted = false;
                                }
                                recovery.native.clone_from(&thread.native_session_id);
                                true
                            }
                            Event::TurnAcknowledged { .. } if !recovery.acknowledged => {
                                recovery.acknowledged = true;
                                true
                            }
                            Event::SessionInfo { session } => {
                                let background =
                                    inner.process.as_ref().is_some_and(|p| p.background);
                                // Defaults reported while reopening can arrive before
                                // the confirmations for the saved selections.
                                let mut changed = false;
                                if session.current_model.is_some()
                                    && recovery.model != session.current_model
                                    && (!background || recovery.model.is_none())
                                {
                                    recovery.model.clone_from(&session.current_model);
                                    changed = true;
                                }
                                let wanted = inner.process.as_mut().map(|p| &mut p.wanted_mode);
                                let default = wanted.is_some_and(|wanted| {
                                    if *wanted == session.current_mode {
                                        *wanted = None;
                                    }
                                    wanted.is_some()
                                });
                                if session.current_mode.is_some()
                                    && !default
                                    && recovery.mode != session.current_mode
                                    && (!background || recovery.mode.is_none())
                                {
                                    recovery.mode.clone_from(&session.current_mode);
                                    changed = true;
                                }
                                changed
                            }
                            _ => false,
                        };
                        if changed {
                            self.write_recovery(inner);
                        }
                    }
                    if let Event::SessionInfo { session } = &event
                        && let Some(title) = &session.title
                    {
                        self.hint_name(crate::naming::Hint::SessionTitle(title.clone()));
                    }
                    ended |= matches!(event, Event::TurnEnded { .. });
                    for delivery in Self::correlate_delivery(inner, &event) {
                        effects.push_front(delivery);
                    }
                    if matches!(
                        &event,
                        Event::TurnStarted { .. }
                            | Event::TurnEnded { .. }
                            | Event::Delivery { .. }
                            | Event::Request { .. }
                            | Event::Queued { .. }
                            | Event::Unqueued { .. }
                    ) && inner.process.as_ref().is_none_or(|p| !p.background)
                    {
                        trigger_changed = true;
                    }
                    match &event {
                        Event::TextDelta { .. } => {}
                        Event::Item { item } => persist |= item.status != ItemStatus::Running,
                        _ => {
                            persist = true;
                            notify = true;
                        }
                    }
                    let update = Update {
                        revision: inner.conversation.snapshot().revision,
                        event,
                    };
                    inner.changes.applied(&update.event, update.revision, also);
                    if inner.recent.len() == RECENT_UPDATES {
                        inner.recent.pop_front();
                    }
                    inner.recent.push_back(update.clone());
                    let _ = self.updates.send(update);
                }
            }
        }
        inner.last_activity = Instant::now();
        if let Ok(mut summary) = self.summary.lock() {
            *summary = Summary::of(inner.conversation.snapshot());
        }
        if persist
            && let Some(store) = &self.store
            && !store.forgotten.load(Ordering::SeqCst)
        {
            let _ = store
                .latest
                .send(Some(Arc::new(StoredConversation::capture(inner))));
        }
        if notify {
            (self.on_change)();
        }
        if trigger_changed && let Some(changes) = self.trigger_changes.get() {
            let _ = changes.try_send(());
        }
        self.withdraw_unseen(inner);
        ended
    }

    /// Feed one stdout line to the driver. Returns false when this process
    /// can do nothing more.
    async fn handle_line(
        self: &Arc<Self>,
        generation: u64,
        line: &[u8],
        failed_open: &mut bool,
        can_dispatch: bool,
    ) -> bool {
        let Ok(frame) = serde_json::from_slice::<serde_json::Value>(line) else {
            let mut inner = self.inner.lock().await;
            if inner.generation == generation
                && let Some(process) = inner.process.as_mut()
            {
                process.note_named(line);
            }
            return true;
        };
        self.log_frame("in", &frame);
        let mut inner = self.inner.lock().await;
        if inner.generation != generation {
            return false;
        }
        let switching = inner.session_switch.is_some();
        let Some(process) = inner.process.as_mut() else {
            return false;
        };
        if process.drops_unbegun(&frame) {
            return true;
        }
        let mut effects = process.driver.handle(&frame);
        if self.launch.kind == DriverKind::Claude {
            process.note_queued(&frame, line);
            cut_off_is_no_failure(&frame, &mut effects);
        }
        self.keep_inline_images(&mut effects);
        if process.start == Start::List {
            let ready = !process.driver.starting();
            let broken = process.driver.broken();
            if ready && !broken {
                process.initialized.send_replace(true);
            }
            effects.retain(|effect| {
                matches!(effect, Effect::Write(_) | Effect::NativeSessions { .. })
            });
            self.run(&mut inner, effects);
            *failed_open = broken;
            return !broken;
        }
        if switching {
            let running = self.handle_switch_line(&mut inner, effects).await;
            *failed_open = !running;
            return running;
        }
        // The first message tries again, and says so then. One that cannot
        // ask is told at once.
        if process.background && !process.must_ask && process.driver.broken() {
            effects.retain(|effect| !matches!(effect, Effect::Event(event) if matches!(
                event.as_ref(), Event::Item { item } if matches!(item.body, ItemBody::Notice { .. })
            )));
        }
        let goal_source = process.driver.goal_source().filter(|source| match source {
            driver::GoalSource::ClaudeTranscript => {
                matches!(frame["type"].as_str(), Some("result" | "control_response"))
                    || frame["message"]["model"] == "<synthetic>"
                    || effects.iter().any(|effect| matches!(effect, Effect::Event(event)
                        if matches!(event.as_ref(), Event::Thread { thread } if thread.native_session_id.is_some())))
            }
            driver::GoalSource::OpenCodePlugin => {
                frame["result"]["stopReason"].is_string()
                    || (frame.get("id").is_some() && frame["error"].is_object())
                    || frame["params"]["update"]["sessionUpdate"] == "available_commands_update"
            }
        });
        let process = inner.process.as_mut().expect("process checked above");
        process.opened |= effects.iter().any(|effect| {
            let Effect::Event(event) = effect else {
                return false;
            };
            match event.as_ref() {
                Event::TextDelta { .. } => true,
                // Notices report driver problems before the agent has opened the session.
                Event::Item { item } => !matches!(
                    item.body,
                    ItemBody::Notice { .. } | ItemBody::UserMessage { .. }
                ),
                _ => false,
            }
        });
        let broken = process.driver.broken();
        if !broken && !process.driver.starting() {
            process
                .initialized
                .send_if_modified(|ready| !std::mem::replace(ready, true));
        }
        self.resolve_native_goal_reads(&mut inner, &mut effects)
            .await;
        let ended = self.run(&mut inner, effects);
        if let Some(source) = goal_source {
            let (effects, _) = self.read_goal_effects(&mut inner, source, None).await;
            if !effects.is_empty() {
                self.run(&mut inner, effects);
            }
        }
        if broken {
            // The agent refused to open the session.
            *failed_open = true;
            return false;
        }
        if can_dispatch && inner.dispatch_queue && !inner.queue.is_empty() {
            if ended || !Self::busy(&inner) {
                let _ = self.hand_over(&mut inner, None).await;
            } else {
                let _ = self.hand_over_active_goal(&mut inner, None).await;
                self.hand_over_follow_up(&mut inner).await;
            }
        }
        true
    }

    fn discard_empty_session(
        &self,
        inner: &mut Inner,
        generation: u64,
    ) -> Option<serde_json::Value> {
        if inner.explicit_selection
            || inner.generation != generation
            || inner.conversation.snapshot().turn.is_some()
            || Self::busy(inner)
            || inner
                .recovery
                .as_ref()
                .is_some_and(|record| record.prompted)
        {
            return None;
        }
        let process = inner.process.as_mut().filter(|process| !process.prompted)?;
        let frame = process.driver.discard_unused_session()?;
        let id = frame["id"].clone();
        self.run(inner, vec![Effect::Write(frame)]);
        Some(id)
    }

    /// Read what the agent still writes. `true` once that is all of it, and
    /// none of it was lost.
    async fn read_rest(
        self: &Arc<Self>,
        generation: u64,
        stdout: &mut BufReader<AgentStdout>,
        line: &mut IncomingLine,
        failed_open: &mut bool,
    ) -> bool {
        while read_line(stdout, line).await {
            if !self
                .handle_line(generation, &line.bytes, failed_open, false)
                .await
            {
                return false;
            }
        }
        !line.lost
    }

    /// Whether Claude, which is being stopped, has queued messages that it
    /// hasn't begun. It gets no more, and a turn that ends from here on was
    /// stopped.
    async fn has_unbegun(&self, generation: u64) -> bool {
        let mut inner = self.inner.lock().await;
        if inner.generation != generation {
            return false;
        }
        let Some(process) = inner.process.as_mut() else {
            return false;
        };
        let unbegun = process.only_queued.values().any(|only| *only);
        if unbegun {
            process.stopping = true;
            process.driver.interrupt();
        }
        unbegun
    }

    async fn supervise(
        self: Arc<Self>,
        generation: u64,
        mut child: AgentChild,
        mut stdout: BufReader<AgentStdout>,
        mut stop: oneshot::Receiver<()>,
        done: Done,
        mut stderr: StderrTail,
    ) {
        // Read before anything waits on the child: once it is reaped
        // `Child::id()` is `None`, and its process group may still need a signal.
        let pid = child.id().unwrap_or(0);
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        let mut goal_poll = tokio::time::interval(Duration::from_secs(3));
        let mut stopped = false;
        let mut failed_open = false;
        let mut exit: Option<Option<i32>> = None;
        // Everything it wrote was read, up to the end of its output.
        let mut read_all = false;
        let mut line = IncomingLine::default();
        let startup_deadline = tokio::time::sleep(STARTUP_TIMEOUT);
        tokio::pin!(startup_deadline);
        let mut check_startup = true;
        loop {
            tokio::select! {
                read = read_line(&mut stdout, &mut line) => {
                    if !read {
                        read_all = !line.lost;
                        break;
                    }
                    if !self.handle_line(generation, &line.bytes, &mut failed_open, true).await {
                        break;
                    }
                }
                // Watched separately from stdout: a descendant that inherited
                // the pipe can hold it open long after the agent is gone.
                status = child.wait() => {
                    exit = Some(status.ok().and_then(|s| s.code()));
                    // Take what the agent wrote before it exited, within one
                    // deadline: a command it left holding the pipe may never stop.
                    let reading =
                        self.read_rest(generation, &mut stdout, &mut line, &mut failed_open);
                    read_all = tokio::time::timeout(EXIT_DRAIN, reading).await == Ok(true);
                    break;
                }
                _ = &mut stop => {
                    stopped = true;
                    if self.store.as_ref().is_some_and(|store| store.forgotten.load(Ordering::SeqCst)) {
                        let discard = {
                            let mut inner = self.inner.lock().await;
                            self.discard_empty_session(&mut inner, generation)
                        };
                        if let Some(id) = discard {
                            wait_for_delete(&mut stdout, &mut line, id, EMPTY_SESSION_DELETE_TIMEOUT).await;
                        }
                    }
                    break;
                }
                _ = &mut startup_deadline, if check_startup => {
                    check_startup = false;
                    let mut inner = self.inner.lock().await;
                    if inner.generation == generation && inner.session_switch.is_some() {
                        break;
                    }
                    let fresh_background_start = inner.process.as_ref().is_some_and(|p| {
                        p.start == Start::Early && p.background
                            && p.plan != OpenPlan::Resume && p.driver.starting()
                    });
                    if fresh_background_start {
                        tracing::debug!(agent = %self.agent_id, "chat agent initialization timed out");
                        // Release the session before waiting for exit. The
                        // first send must not be handed to a dying process.
                        self.record_stopped(&mut inner);
                        let process = inner.process.take();
                        drop(inner);
                        terminate(&mut child, pid).await;
                        drop(process);
                        let _ = done.send(true);
                        return;
                    }
                }
                _ = goal_poll.tick(), if self.launch.kind == DriverKind::Acp => {
                    let mut inner = self.inner.lock().await;
                    if inner.generation == generation
                        && inner.process.as_ref().and_then(|process| process.driver.goal_source())
                            == Some(driver::GoalSource::OpenCodePlugin)
                        && inner.conversation.snapshot().session.goal.as_ref()
                            .is_some_and(|goal| goal.current.is_some())
                    {
                        let (effects, _) = self.read_goal_effects(&mut inner, driver::GoalSource::OpenCodePlugin, None).await;
                        if !effects.is_empty() {
                            self.run(&mut inner, effects);
                        }
                    }
                }
                _ = tick.tick() => {
                    let mut inner = self.inner.lock().await;
                    let idle = inner.generation == generation
                        && inner.process.as_ref().is_some_and(|p| {
                            !p.driver.busy()
                                && (p.driver.capabilities().resume || inner.conversation.snapshot().turn.is_none())
                        })
                        && inner.conversation.snapshot().requests.is_empty()
                        && inner.queue.is_empty()
                        && self.launch.idle_stop.is_some_and(|after| inner.last_activity.elapsed() >= after);
                    // Stopping the process ends everything it started: an
                    // agent with background work keeps its process. Checked
                    // again after another idle period.
                    let idle = idle && if has_running_descendants(pid) {
                        tracing::info!(agent = %self.agent_id, pid, "idle chat agent kept running: it has background processes");
                        inner.last_activity = Instant::now();
                        false
                    } else {
                        true
                    };
                    if idle {
                        tracing::info!(agent = %self.agent_id, pid, "stopping idle chat agent process");
                        // Taken under the same lock that decided, so a message
                        // sent from here on starts a new process instead of
                        // being written to this one as it dies.
                        let discard = self.discard_empty_session(&mut inner, generation);
                        if let Some(id) = discard
                            && wait_for_delete(&mut stdout, &mut line, id, EMPTY_SESSION_DELETE_TIMEOUT).await
                        {
                            let mut thread = inner.conversation.snapshot().thread.clone();
                            thread.native_session_id = None;
                            self.run(&mut inner, vec![Effect::event(Event::Thread { thread })]);
                        }
                        self.record_stopped(&mut inner);
                        let mut process = inner.process.take();
                        if self.launch.kind == DriverKind::Claude
                            && let Some(process) = process.as_mut()
                        {
                            let effects = process.driver.closed(None);
                            self.run(&mut inner, effects);
                        }
                        drop(inner);
                        terminate(&mut child, pid).await;
                        drop(process);
                        let _ = done.send(true);
                        return;
                    }
                }
            }
        }
        let code = match exit {
            Some(code) => code,
            None => {
                if stopped && self.has_unbegun(generation).await {
                    // It may still begin one of them as it is stopped. So it
                    // is read while it exits, which also keeps it from
                    // waiting on a full pipe.
                    let reading =
                        self.read_rest(generation, &mut stdout, &mut line, &mut failed_open);
                    tokio::pin!(reading);
                    read_all = tokio::select! {
                        read = &mut reading => {
                            terminate(&mut child, pid).await;
                            read
                        }
                        () = terminate(&mut child, pid) => {
                            tokio::time::timeout(EXIT_DRAIN, reading).await == Ok(true)
                        }
                    };
                } else if stopped || failed_open {
                    terminate(&mut child, pid).await;
                }
                match tokio::time::timeout(STOP_GRACE, child.wait()).await {
                    Ok(status) => status.ok().and_then(|s| s.code()),
                    Err(_) => {
                        terminate(&mut child, pid).await;
                        child.wait().await.ok().and_then(|s| s.code())
                    }
                }
            }
        };
        // The agent is gone, whether its exit or the end of its output was
        // seen first: nothing it started may keep running in the workspace.
        kill_group(pid);
        let shutting_down = self.inner.lock().await.shutting_down;
        done.exited(pid, code, shutting_down);
        // What the agent wrote just before it exited may not be read yet.
        // Bounded: a command it left behind can hold stderr open.
        let _ = tokio::time::timeout(EXIT_DRAIN, &mut stderr.reader).await;

        let mut inner = self.inner.lock().await;
        // Its exit can be seen before the stop that was asked for meanwhile.
        stopped = stopped || stop.try_recv().is_ok();
        if inner.generation == generation
            && let Some(mut process) = inner.process.take()
        {
            inner.pending_actions.clear();
            if process.start == Start::List {
                let _ = done.send(true);
                return;
            }
            if inner.session_switch.is_some() {
                self.fail_switch(
                    &mut inner,
                    ChatError::InvalidState(
                        "The provider could not open the requested session.".into(),
                    ),
                );
                let _ = done.send(true);
                return;
            }
            if !(stopped && inner.shutting_down) {
                self.record_stopped(&mut inner);
            }
            let was_running = inner.conversation.snapshot().is_running();
            let tail: Vec<String> = stderr
                .lines
                .lock()
                .map(|t| t.iter().cloned().collect())
                .unwrap_or_default();
            // The session could not be opened this way: try the other way
            // next time, so one bad session ID cannot fail every message.
            let unopened = process.start == Start::Explicit
                && !stopped
                && !process.opened
                && (failed_open || (!*process.initialized.borrow() && code != Some(0)));
            let mut retry_notice = None;
            if unopened {
                // Only the agent saying the ID is taken means the session
                // exists; any other failure (not signed in, a bad flag) would
                // fail a resume too.
                let id_taken = tail.iter().any(|l| l.contains("already in use"));
                // pi leaves at once when nobody is signed in. The session is
                // still there for after they are.
                let signed_out = self.launch.kind == DriverKind::Pi
                    && tail.iter().any(|line| line.contains("/login"));
                inner.next_open = match process.plan {
                    OpenPlan::Resume if signed_out => None,
                    OpenPlan::Resume => {
                        retry_notice = Some(
                            "The earlier session could not be reopened. Your next message starts a new one.",
                        );
                        Some(OpenPlan::Fresh { new_id: true })
                    }
                    OpenPlan::Fresh { new_id: false } if id_taken => Some(OpenPlan::Resume),
                    OpenPlan::Fresh { .. } => None,
                };
            }
            let pending_steers: Vec<_> = inner
                .conversation
                .snapshot()
                .deliveries
                .values()
                .filter(|delivery| {
                    delivery.state == DeliveryState::Starting
                        && delivery.steer_outcome == Some(SteerOutcome::Pending)
                })
                .map(|delivery| delivery.message_id.clone())
                .collect();
            for message_id in pending_steers {
                // Claude queued it and is gone without having begun it: it is
                // the daemon's again, in its place. Of any other, nobody knows.
                let unbegun = read_all && process.never_began(&message_id);
                let outcome = if unbegun {
                    tracing::info!(agent = %self.agent_id, message = %message_id, "the chat agent ended before it began a message it had queued: held again");
                    SteerOutcome::QueuedForNextTurn
                } else {
                    SteerOutcome::Uncertain
                };
                let effects = Self::steer_effects(&mut inner, &message_id, outcome, unbegun);
                self.run(&mut inner, effects);
            }
            let uncertain = inner
                .conversation
                .snapshot()
                .deliveries
                .values()
                .filter(|delivery| delivery.state == DeliveryState::Starting)
                .map(|delivery| {
                    let mut delivery = delivery.clone();
                    delivery.state = DeliveryState::Uncertain;
                    delivery.error =
                        Some("The agent stopped before it acknowledged the message.".into());
                    Self::delivery_event(delivery)
                })
                .collect::<Vec<_>>();
            process.driver.stderr(&tail.join("\n"));
            let mut effects = if stopped {
                process.driver.interrupt();
                process.driver.closed(None)
            } else {
                process.driver.closed(code)
            };
            // An unexpected exit usually explains itself on stderr: a missing
            // login, an unknown flag, a version that lacks this mode.
            if !process.background
                && !stopped
                && (was_running || code != Some(0))
                && !tail.is_empty()
            {
                effects.push(Effect::event(Event::Item {
                    item: pu_core::conversation::Item {
                        id: format!("{}:stderr", process.scope),
                        turn_id: None,
                        status: ItemStatus::Completed,
                        body: ItemBody::Notice {
                            level: NoticeLevel::Error,
                            text: tail.join("\n"),
                        },
                        parent_item_id: None,
                        sender: None,
                        started_at_ms: None,
                        ended_at_ms: None,
                    },
                }));
            }
            if !process.background
                && let Some(text) = retry_notice
            {
                effects.push(Effect::event(Event::Item {
                    item: pu_core::conversation::Item {
                        id: format!("{}:reopen", process.scope),
                        turn_id: None,
                        status: ItemStatus::Completed,
                        body: ItemBody::Notice {
                            level: NoticeLevel::Warning,
                            text: text.into(),
                        },
                        parent_item_id: None,
                        sender: None,
                        started_at_ms: None,
                        ended_at_ms: None,
                    },
                }));
            }
            self.run(&mut inner, uncertain.into_iter().chain(effects).collect());
            if !inner.queue.is_empty() {
                // Stopped on purpose, what waits is kept: a stop of the turn
                // sends it to a new process, a shutdown saves it.
                if !stopped && !process.background {
                    self.fail_queue(&mut inner, "The agent exited before it could be sent.");
                }
            }
            (self.on_change)();
        }
        drop(inner);
        let _ = done.send(true);
        if stopped {
            self.send_what_came_during_a_stop().await;
        }
    }

    /// A message sent while the process was being stopped is held, as that
    /// can't take it. Whoever stopped it need not wait for its end, so it is
    /// sent on from here, with what already waited. An ordinary stop alone
    /// sends nothing: that waits for the next message. One because an answer
    /// couldn't reach the agent ([`Self::undeliverable`]) does send it.
    ///
    /// Boxed, as it starts the next process, which ends here again.
    fn send_what_came_during_a_stop(
        self: &Arc<Self>,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        let session = Arc::clone(self);
        Box::pin(async move {
            let mut inner = session.inner.lock().await;
            if !inner.dispatch_queue
                || inner.queue.is_empty()
                || inner.shutting_down
                || inner.process.is_some()
                || inner.session_switch.is_some()
            {
                return;
            }
            // A trigger's starts no program that the project changed.
            if inner.queue.iter().all(QueuedEntry::is_a_triggers)
                && session.waits_for_the_person(&mut inner)
            {
                return;
            }
            if let Err(error) = session.pump(&mut inner).await {
                session.fail_queue(&mut inner, &error.to_string());
            }
        })
    }
}

/// Give an agent that supports deleting empty sessions a chance to commit it.
pub(crate) async fn wait_for_delete(
    stdout: &mut BufReader<AgentStdout>,
    line: &mut IncomingLine,
    id: serde_json::Value,
    within: Duration,
) -> bool {
    tokio::time::timeout(within, async {
        while read_line(stdout, line).await {
            if let Ok(frame) = serde_json::from_slice::<serde_json::Value>(&line.bytes)
                && frame["id"] == id
            {
                return frame.get("result").is_some();
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

/// Owns the agent's stdin. Ends when the session drops its sender or the
/// agent stops reading.
/// One line for the agent's stdin, and where to say whether it was written.
struct StdinFrame {
    bytes: Vec<u8>,
    written: Option<oneshot::Sender<bool>>,
}

async fn write_stdin(
    mut stdin: AgentStdin,
    mut frames: mpsc::UnboundedReceiver<StdinFrame>,
    agent_id: String,
    pid: u32,
) {
    while let Some(frame) = frames.recv().await {
        let wrote = match stdin.write_all(&frame.bytes).await {
            Ok(()) => stdin.flush().await,
            Err(error) => Err(error),
        };
        if let Some(written) = frame.written {
            let _ = written.send(wrote.is_ok());
        }
        if let Err(error) = wrote {
            // Frames still queued are dropped, and their receipts with them.
            tracing::warn!(agent = %agent_id, pid, %error, "a message did not reach the agent's process");
            break;
        }
    }
}

#[derive(Default)]
pub(crate) struct IncomingLine {
    pub(crate) bytes: Vec<u8>,
    oversized: bool,
    complete: bool,
    /// Some of the output never came as a whole line: one was past the cap,
    /// or the output ended or broke off in the middle of one.
    lost: bool,
}

/// Read one line without its newline, dropping lines past the cap. Retain
/// framing state when the supervisor selects a different ready branch.
pub(crate) async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut IncomingLine,
) -> bool {
    if line.complete {
        line.bytes.clear();
        line.complete = false;
    }
    loop {
        let chunk = match reader.fill_buf().await {
            Ok(chunk) if !chunk.is_empty() => chunk,
            ended => {
                line.lost |= ended.is_err() || line.oversized || !line.bytes.is_empty();
                line.complete = !line.bytes.is_empty() && !line.oversized;
                return line.complete;
            }
        };
        let (take, found) = match chunk.iter().position(|b| *b == b'\n') {
            Some(at) => (at + 1, true),
            None => (chunk.len(), false),
        };
        if !line.oversized {
            line.bytes
                .extend_from_slice(&chunk[..take - usize::from(found)]);
            if line.bytes.len() > MAX_FRAME_BYTES {
                line.oversized = true;
                line.lost = true;
                line.bytes.clear();
            }
        }
        reader.consume(take);
        if found {
            if line.oversized {
                // Skip it and read the next line.
                line.oversized = false;
                continue;
            }
            line.complete = true;
            return true;
        }
    }
}

/// The last lines the agent wrote to stderr, and the task reading them.
struct StderrTail {
    lines: Arc<StdMutex<VecDeque<String>>>,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for StderrTail {
    /// A command the agent left behind can hold stderr open forever; the
    /// reader must not outlive the supervisor that owns it.
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn collect_stderr(stderr: AgentStderr, tail: Arc<StdMutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(stderr);
    let mut line = IncomingLine::default();
    // Keep draining whatever arrives: a full stderr pipe would block the agent.
    while read_line(&mut reader, &mut line).await {
        let text = pu_core::read::clean_text(&String::from_utf8_lossy(&line.bytes));
        if text.trim().is_empty() {
            continue;
        }
        if let Ok(mut tail) = tail.lock() {
            if tail.len() == STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(text);
        }
    }
}

/// Unique to one process of an agent, so nothing it names can collide with
/// what an earlier process left in the saved conversation: all 128 bits of a
/// UUID, since a shortened one can repeat across a long conversation.
fn process_scope() -> String {
    pu_core::id::session_id().replace('-', "")
}

/// Whether the agent's process has any process of its own still running: a
/// background shell command, a watch, a server it started. A child that has
/// exited but not been collected yet (a zombie) runs nothing and does not
/// count. When the process table cannot be read the answer is yes, so
/// nothing is stopped on a guess.
fn has_running_descendants(pid: u32) -> bool {
    let Ok(root) = i32::try_from(pid) else {
        return true;
    };
    let Some(tree) = crate::os::proc_process_tree() else {
        return true;
    };
    tree.get(&root)
        .is_some_and(|children| children.iter().any(|child| !crate::os::is_zombie(*child)))
}

/// Signal the agent's process group without waiting, for an agent that has
/// already exited but may have left descendants.
pub(crate) fn kill_group(pid: u32) {
    #[cfg(unix)]
    if let Some(group) = group_id(pid) {
        use nix::sys::signal::{Signal, killpg};
        let _ = killpg(group, Signal::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// The agent's process group: it was started as its group's leader, so the
/// group ID is its PID. `None` for a PID that could not be read at spawn.
#[cfg(unix)]
fn group_id(pid: u32) -> Option<nix::unistd::Pid> {
    i32::try_from(pid)
        .ok()
        .filter(|pid| *pid > 0)
        .map(nix::unistd::Pid::from_raw)
}

/// Ask the agent's whole process group to exit, then force it.
pub(crate) async fn terminate(child: &mut AgentChild, pid: u32) {
    #[cfg(unix)]
    if let Some(group) = group_id(pid) {
        use nix::sys::signal::{Signal, killpg};
        let _ = killpg(group, Signal::SIGTERM);
        if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_ok() {
            return;
        }
        let _ = killpg(group, Signal::SIGKILL);
    }
    // Windows has no process group to signal, and most agent CLIs there are
    // a `.cmd` shim over a node process: end the root and its descendants.
    #[cfg(windows)]
    if child.id().is_some() {
        let _ =
            tokio::task::spawn_blocking(move || crate::pty_manager::stop_process_tree(pid)).await;
    }
    let _ = child.start_kill();
}

/// End a process started with [`spawn_contained`] and all it started, also
/// what outlives it and ignores being asked.
pub(crate) async fn end_with_descendants(child: &mut AgentChild, pid: u32) {
    terminate(child, pid).await;
    kill_group(pid);
    #[cfg(unix)]
    if let Some(group) = group_id(pid) {
        use nix::sys::signal::{Signal, killpg};
        // While any of them lives, no other group can have this ID.
        let until = tokio::time::Instant::now() + STOP_GRACE;
        while killpg(group, None).is_ok() {
            if tokio::time::Instant::now() >= until {
                let _ = killpg(group, Signal::SIGKILL);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// On Unix the agent leads its own process group, which is signalled as a
/// whole. Windows does not end a process's children with it, so there the
/// agent runs in a kill-on-close job: closing the handle, when the process is
/// let go, ends everything it started.
#[cfg(unix)]
pub(crate) type Containment = ();
#[cfg(windows)]
pub(crate) type Containment = std::os::windows::io::OwnedHandle;

/// An agent process and its standard streams: tokio's on Unix; on Windows
/// the engine's own, started into its job (MESH-ISSUE.60).
#[cfg(unix)]
pub(crate) type AgentChild = tokio::process::Child;
#[cfg(unix)]
pub(crate) type AgentStdin = tokio::process::ChildStdin;
#[cfg(unix)]
pub(crate) type AgentStdout = tokio::process::ChildStdout;
#[cfg(unix)]
pub(crate) type AgentStderr = tokio::process::ChildStderr;
#[cfg(windows)]
pub(crate) type AgentChild = crate::win_proc::contained::ContainedChild;
#[cfg(windows)]
pub(crate) type AgentStdin = tokio::fs::File;
#[cfg(windows)]
pub(crate) type AgentStdout = tokio::fs::File;
#[cfg(windows)]
pub(crate) type AgentStderr = tokio::fs::File;

/// Where one of an agent's standard streams goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentStream {
    Piped,
    Null,
}

impl AgentStream {
    #[cfg(unix)]
    fn stdio(self) -> Stdio {
        match self {
            Self::Piped => Stdio::piped(),
            Self::Null => Stdio::null(),
        }
    }
}

/// A run refused or not recorded becomes the chat's start error, keeping its
/// code (`CAPACITY`, `GUARDIAN_DOWN`, ...).
fn run_refused(response: pu_core::protocol::Response) -> ChatError {
    match response {
        pu_core::protocol::Response::Error {
            code,
            message,
            detail: _,
        } => ChatError::Run { code, message },
        other => ChatError::Spawn(format!("{other:?}")),
    }
}

/// The host process joins its run's cgroup leaf between fork and exec (C14).
#[cfg(target_os = "linux")]
fn join_cgroup_before_exec(command: &mut Command, procs: Arc<std::fs::File>) {
    use std::os::fd::AsRawFd as _;
    // SAFETY: the closure only calls write(2), which is async-signal-safe,
    // on a descriptor `procs` keeps open; "0" moves the writer itself.
    unsafe {
        command.pre_exec(move || {
            if libc::write(procs.as_raw_fd(), b"0".as_ptr().cast(), 1) == 1 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
}

/// Start the agent so that nothing it starts can escape [`Containment`]. On
/// Windows it starts suspended and runs only once it is in its job; if it
/// cannot be put there it is not run at all.
#[cfg(unix)]
pub(crate) fn spawn_contained(
    command: &mut Command,
    stdio: [AgentStream; 3],
) -> std::io::Result<(AgentChild, Containment)> {
    let [stdin, stdout, stderr] = stdio.map(AgentStream::stdio);
    command.stdin(stdin).stdout(stdout).stderr(stderr);
    // Its own session and process group, like a PTY agent: a run never
    // shares the daemon's, and the sweep refuses any process that does.
    // SAFETY: setsid(2) and `lower_priority` are async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            crate::os::lower_priority();
            Ok(())
        });
    }
    Ok((command.spawn()?, ()))
}

/// `command` must come from [`agent_command`] (one raw argument: the rest of
/// the command line) and have its environment cleared and set in full: the
/// process is created from those parts, with the policy that keeps packaged
/// apps in its job (MESH-ISSUE.60), which `Command` cannot set. It is ended
/// when dropped, whatever `kill_on_drop` says.
#[cfg(windows)]
pub(crate) fn spawn_contained(
    command: &mut Command,
    stdio: [AgentStream; 3],
) -> std::io::Result<(AgentChild, Containment)> {
    use crate::win_proc::contained::{Launch, Stream, spawn_into_job};
    let command = command.as_std();
    let rest = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    let env = command
        .get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    let program = Path::new(command.get_program());
    spawn_into_job(Launch {
        program,
        rest: &rest,
        env,
        cwd: command.get_current_dir(),
        stdio: stdio.map(|stream| match stream {
            AgentStream::Piped => Stream::Piped,
            AgentStream::Null => Stream::Null,
        }),
    })
    .map_err(|e| {
        std::io::Error::other(format!(
            "the agent could not be kept from leaving processes behind: {e}"
        ))
    })
}

#[cfg(unix)]
pub(crate) fn agent_command(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    disclaim: bool,
) -> std::io::Result<Command> {
    let program = unix_agent_program(command, env, cwd)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "program not found"))?;
    // macOS: start through the daemon's trampoline, which becomes the program
    // in place, responsible for itself (C14 Rev 2.2.6).
    // A launch that must disclaim fails rather than start attributed to
    // the daemon, as the PTY path does.
    #[cfg(target_os = "macos")]
    if disclaim {
        let trampoline = crate::guardian::responsibility::trampoline().ok_or_else(|| {
            std::io::Error::other(
                "this macOS refused a spawn that disclaims responsibility, so the run was not \
                 started (set macosResponsibility: off to run it attributed to the daemon)",
            )
        })?;
        let mut cmd = Command::from(pu_core::process::command(trampoline));
        cmd.args(["responsible-exec", "--"]).arg(program).args(args);
        return Ok(cmd);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = disclaim;
    let mut cmd = Command::from(pu_core::process::command(program));
    cmd.args(args);
    Ok(cmd)
}

#[cfg(unix)]
pub(crate) fn unix_agent_program(
    command: &str,
    env: &[(String, String)],
    cwd: &Path,
) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let executable = |file: &Path| {
        file.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        let path = cwd.join(command);
        return executable(&path).then_some(path);
    }
    let path = env
        .iter()
        .find(|(key, _)| key == "PATH")
        .map(|(_, value)| std::ffi::OsString::from(value))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(command))
        .find(|file| executable(file))
}

/// On Windows an npm `.cmd` shim is run through `cmd.exe`, which parses its
/// command line by its own rules, so the line is built exactly as the PTY host
/// builds it (`/d /v:off /s /c` with cmd quoting, or the shim's target run
/// directly) and passed as is.
#[cfg(windows)]
pub(crate) fn agent_command(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    _disclaim: bool,
) -> std::io::Result<Command> {
    let (program, rest) = crate::pty_manager::windows_launch(command, args, env, cwd)?;
    let mut cmd = Command::from(pu_core::process::command(program));
    if !rest.is_empty() {
        cmd.raw_arg(rest);
    }
    Ok(cmd)
}

/// True for the frames that carry one piece of streamed text. They are most
/// of a session's volume and add nothing the finished item does not hold.
fn is_text_delta(frame: &serde_json::Value) -> bool {
    let method = frame["method"].as_str().unwrap_or("");
    frame["event"]["type"] == "content_block_delta"
        || method.ends_with("/delta")
        || method.ends_with("Delta")
        || frame["params"]["update"]["sessionUpdate"]
            .as_str()
            .is_some_and(|kind| kind.ends_with("_chunk"))
}

/// The record of what was said to and by an agent, kept beside its saved
/// conversation. When a chat misbehaves this is the evidence, and a
/// recording of a real session is what the drivers' replay tests run on.
/// Open a file only its owner can read, for appending. A file that already
/// exists with wider access is refused: what is written here includes the
/// person's prompts and the agent's tool output.
fn open_private_append(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::io::Seek;
    let mut file = pu_core::private_fs::open_private_file(path)?;
    pu_core::private_fs::check_private_file(&file, path)?;
    file.seek(std::io::SeekFrom::End(0))?;
    Ok(file)
}

/// Append one whole line. Frames are captured from the reader and from the
/// session at once, so appends take turns: each finds the end and writes its
/// line in one piece before the next starts.
fn append_private_line(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    static APPENDS: StdMutex<()> = StdMutex::new(());
    let _turn = APPENDS.lock().unwrap_or_else(|e| e.into_inner());
    let mut record = String::with_capacity(line.len() + 1);
    record.push_str(line);
    record.push('\n');
    open_private_append(path)?.write_all(record.as_bytes())
}

struct FrameLog {
    path: PathBuf,
    file: Option<std::fs::File>,
    bytes: u64,
    removed: bool,
}

impl FrameLog {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            bytes: 0,
            removed: false,
        }
    }

    fn write(&mut self, line: &str) {
        use std::io::{Seek, Write};
        if self.removed {
            return;
        }
        if self.bytes > MAX_FRAME_LOG_BYTES {
            self.file = None;
            let _ = std::fs::rename(&self.path, self.path.with_extension("1.ndjson"));
            self.bytes = 0;
        }
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(file) = open_private_append(&self.path) {
                self.bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
                self.file = Some(file);
            }
        }
        if let Some(file) = self.file.as_mut() {
            let _ = file.seek(std::io::SeekFrom::End(0));
            if writeln!(file, "{line}").is_ok() {
                self.bytes += line.len() as u64 + 1;
            }
        }
    }

    fn remove(&mut self) {
        self.removed = true;
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("1.ndjson"));
    }
}

impl ChatSession {
    /// Record one frame. With `PU_CONVERSATION_LOG_DIR` set, every frame
    /// (text deltas included, so the capture replays exactly) is also
    /// appended to `<dir>/<agent>.ndjson`.
    fn log_frame(&self, direction: &str, frame: &serde_json::Value) {
        let line = serde_json::json!({"dir": direction, "frame": frame}).to_string();
        if let Some(dir) = std::env::var_os("PU_CONVERSATION_LOG_DIR") {
            let path = PathBuf::from(dir).join(format!("{}.ndjson", self.agent_id));
            if let Err(e) = append_private_line(&path, &line) {
                tracing::warn!(path = %path.display(), "conversation capture not written: {e}");
            }
        }
        if !is_text_delta(frame)
            && let Some(store) = &self.store
            && let Ok(mut frames) = store.frames.lock()
        {
            frames.write(&line);
        }
    }
}

/// Shown in a pi chat that starts without asking.
pub(crate) const PI_DOES_NOT_ASK: &str = "pi edits files and runs commands without asking. To approve them first, switch this chat's mode to Ask or Accept edits.";

/// A stand-in pi: a shell script that announces the approval extension when
/// it is given one, answers what the driver asks of a session, and replies to
/// every prompt with "hi there". `$PI_ARGS` receives its arguments.
#[cfg(all(test, unix))]
pub(crate) const FAKE_PI: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo 1.1.0; exit 0; fi
printf '%s\n' "$*" >> "$PI_ARGS"
case "$*" in *"--extension "*)
  echo '{"type":"extension_ui_request","id":"x","method":"setStatus","statusKey":"byo-agent-kit/approvals","statusText":"1"}' ;;
esac
count=0
if [ -e "$PI_ARGS.signed-out" ]; then
  echo 'No models available. Use /login to log into a provider' >&2; exit 1
fi
session=s1
case "$*" in *"--session s1"*) count=2 ;; esac
case "$*" in *"--session-id "*) session="$*"; session=${session##*--session-id }; session=${session%% *} ;; esac
reply() { echo "{\"type\":\"response\",\"id\":\"$id\",\"success\":true,\"data\":$1}"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":"\(byo-[0-9]*\)".*/\1/')
  case "$line" in
    *'"type":"get_state"'*)
      reply "{\"sessionId\":\"$session\",\"messageCount\":$count,\"thinkingLevel\":\"low\",\"autoCompactionEnabled\":true,\"model\":{\"provider\":\"p\",\"id\":\"one\",\"contextWindow\":1000}}" ;;
    *'"type":"get_available_models"'*) reply '{"models":[{"provider":"p","id":"one","name":"One"}]}' ;;
    *'"type":"get_available_thinking_levels"'*) reply '{"levels":["off","low"]}' ;;
    *'"type":"get_commands"'*) reply '{"commands":[]}' ;;
    *'"type":"get_entries"'*)
      if [ $count = 0 ]; then reply '{"entries":[],"leafId":null}'
      else reply '{"entries":[{"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"hello"}},{"type":"message","id":"a1","parentId":"u1","message":{"role":"assistant","content":[{"type":"text","text":"hi there"}]}}],"leafId":"a1"}'; fi ;;
    *'"type":"prompt"'*)
      count=2
      reply '{"disposition":"started"}'
      echo '{"type":"agent_start"}'
      echo '{"type":"message_start","message":{"role":"assistant","content":[]}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"hi there"}}'
      echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi there"}],"stopReason":"stop"}}'
      echo '{"type":"agent_end","messages":[]}'
      echo '{"type":"agent_settled","aborted":false}' ;;
    *) reply '{}' ;;
  esac
done
"#;

/// A stand-in ACP agent: a shell script that answers the handshake, asks
/// permission for a command, and replies once it is allowed.
#[cfg(all(test, unix))]
pub(crate) const FAKE_ACP: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
    *'"session/new"'*|*'"session/load"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_fake"}}' ;;
    *'"session/prompt"'*)
      case "$line" in *sleep*) sleep 30 ;; esac
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}}}'
      echo '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"ses_fake","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}' ;;
    *'"perm-1"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"a.txt"}}]}}}'
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"all done"}}}}'
      echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;

/// A stand-in ACP agent that answers any number of prompts with their own
/// IDs: "slow" takes a second, "fail" fails, anything else replies "ok".
#[cfg(all(test, unix))]
pub(crate) const FAKE_ACP_TURNS: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"session/new"'*|*'"session/load"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_turns\"}}" ;;
    *'"session/prompt"'*)
      case "$line" in *slow*) sleep 1 ;; esac
      case "$line" in
        *fail*)
          echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32603,\"message\":\"boom\"}}" ;;
        *)
          echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_turns","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}'
          echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
      esac ;;
  esac
done
"#;

/// A stand-in ACP agent that offers two models, opens on `a/one`, and
/// confirms whichever model it is set to.
#[cfg(all(test, unix))]
pub(crate) const FAKE_ACP_MODEL: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  models='[{"value":"a/one","name":"A one"},{"value":"b/two","name":"B two"}]'
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"session/new"'*|*'"session/load"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_model\",\"configOptions\":[{\"id\":\"model\",\"name\":\"Model\",\"category\":\"model\",\"type\":\"select\",\"currentValue\":\"a/one\",\"options\":$models}]}}" ;;
    *'"session/set_config_option"'*)
      value=$(printf '%s\n' "$line" | sed -n 's/.*"value":"\([^"]*\)".*/\1/p')
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"configOptions\":[{\"id\":\"model\",\"name\":\"Model\",\"category\":\"model\",\"type\":\"select\",\"currentValue\":\"$value\",\"options\":$models}]}}" ;;
  esac
done
"#;

#[cfg(test)]
pub(crate) fn fake_launch(dir: &std::path::Path, script: &str) -> Launch {
    Launch {
        started_by: Vec::new(),
        access: Arc::default(),
        version: Default::default(),
        version_note: Default::default(),
        remote_control: None,
        allow_safety_checks: false,
        launch_notes: Vec::new(),
        kind: DriverKind::Acp,
        command: "sh".into(),
        project_program: false,
        known_agent: None,
        args: vec!["-c".into(), script.into()],
        cwd: dir.display().to_string(),
        env: std::env::vars().collect(),
        env_remove: vec![],
        workspace_context: None,
        tools: None,
        permission: PermissionMode::AgentDefault,
        codex_sandbox: None,
        model: None,
        session_id: None,
        origin: None,
        host_capabilities: Capabilities::default(),
        idle_stop: Some(IDLE_STOP),
        disclaim: false,
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use pu_core::conversation::{Item, RequestStatus, TurnStatus};

    #[test]
    fn given_a_resumed_session_should_never_be_looser_than_the_chat() {
        for (kind, known, saved, chat, expected) in [
            (DriverKind::Pi, "pi", None, "ask", "ask"),
            (DriverKind::Pi, "pi", Some("auto"), "ask", "ask"),
            (
                DriverKind::Pi,
                "pi",
                Some("auto"),
                "accept_edits",
                "accept_edits",
            ),
            (DriverKind::Pi, "pi", Some("ask"), "auto", "ask"),
            (DriverKind::Acp, "goose", Some("auto"), "approve", "approve"),
            (DriverKind::Acp, "opencode", Some("plan"), "build", "plan"),
        ] {
            let mut launch = fake_launch(std::path::Path::new("/"), "");
            launch.kind = kind;
            launch.known_agent = Some(known.into());
            let session = ChatSession::new("ag", "/", launch, None, None, Arc::new(|| {}));
            let mode = session.resumed_mode(saved.map(str::to_owned), Some(chat.into()));
            assert_eq!(mode.as_deref(), Some(expected), "{known} {saved:?} {chat}");
        }
    }

    #[tokio::test]
    async fn given_a_cancelled_frame_read_should_preserve_the_partial_line() {
        let (mut sender, receiver) = tokio::io::duplex(64);
        let mut reader = BufReader::new(receiver);
        let mut line = IncomingLine::default();
        sender.write_all(br#"{"id":1,"res"#).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), read_line(&mut reader, &mut line))
                .await
                .is_err()
        );
        assert_eq!(line.bytes, br#"{"id":1,"res"#);
        sender.write_all(b"ult\":{}}\n").await.unwrap();
        assert!(read_line(&mut reader, &mut line).await);
        assert_eq!(line.bytes, br#"{"id":1,"result":{}}"#);

        let mut oversized = IncomingLine {
            oversized: true,
            ..IncomingLine::default()
        };
        sender.write_all(b"oversized suffix").await.unwrap();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(20),
                read_line(&mut reader, &mut oversized)
            )
            .await
            .is_err()
        );
        sender.write_all(b" still oversized\n{}\n").await.unwrap();
        assert!(read_line(&mut reader, &mut oversized).await);
        assert_eq!(oversized.bytes, b"{}");
    }

    #[tokio::test]
    async fn given_a_negotiated_goal_should_clear_during_an_active_prompt_without_draining_fifo() {
        let fixture = FAKE_ACP
            .replace(
                r#""agentCapabilities":{"loadSession":true}"#,
                r#""agentCapabilities":{"loadSession":true},"_meta":{"goal":{"version":1,"controlMethod":"_session/goal","actions":["clear"]}}"#,
            )
            .replace(
                r#"    *'"perm-1"'*)"#,
                r#"    *'"_session/goal"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"session_info_update","_meta":{"goal":null}}}}'
      echo '{"jsonrpc":"2.0","id":4,"result":{}}' ;;
    *'"perm-1"'*)"#,
            );
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), &fixture);
        let (_, mut updates) = chat.subscribe().await;
        let running = submit(&chat, "prompt", "Original prompt").await.unwrap();
        until(&mut updates, |event| matches!(event, Event::Request { .. })).await;
        let waiting = submit(&chat, "next", "Wait for the prompt").await.unwrap();
        assert_eq!(waiting.state, DeliveryState::Queued);
        let clear = submit(&chat, "clear", "/goal clear").await.unwrap();
        assert_eq!(clear.state, DeliveryState::Starting);
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
                if delivery.request_id == "clear" && delivery.state == DeliveryState::Completed)
        })
        .await;
        let state = chat.snapshot().await;
        let prompt = state.turn.unwrap();
        assert_eq!(prompt.id, running.turn_id);
        assert_eq!(prompt.status, TurnStatus::Running);
        assert_eq!(state.queued.len(), 1);
        assert_eq!(state.queued[0].id, waiting.message_id);
        assert_eq!(state.requests.len(), 1);
        assert!(state.items.iter().any(
            |item| matches!(&item.body, ItemBody::Notice { text, .. } if text == "Goal cleared.")
        ));
        assert_eq!(
            outgoing_frames(dir.path())
                .iter()
                .filter(|frame| frame["method"] == "session/prompt")
                .count(),
            1
        );
        chat.stop().await;
    }

    /// Whether `pid` is still running. A zombie answers `kill(pid, 0)` until
    /// its new parent reaps it, which in a container may be never, but it
    /// runs nothing: on Linux read its state instead.
    #[cfg(unix)]
    fn running(pid: nix::unistd::Pid) -> bool {
        #[cfg(target_os = "linux")]
        {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| {
                    let state = stat.rsplit_once(") ")?.1.chars().next()?;
                    Some(!matches!(state, 'Z' | 'X'))
                })
                .unwrap_or(false)
        }
        #[cfg(not(target_os = "linux"))]
        {
            nix::sys::signal::kill(pid, None).is_ok()
        }
    }

    fn history_item(id: &str, body: ItemBody) -> Item {
        Item::new(id, Some("turn-1".into()), ItemStatus::Completed, body)
    }

    #[tokio::test]
    async fn given_a_fork_or_an_opened_session_should_show_the_history_the_driver_reads() {
        // given: a chat made by `fork` or `open_session`, whose driver read
        // the session's history on resume
        let origins = [
            SessionOrigin::Fork {
                session_id: "source".into(),
                native_at: None,
            },
            SessionOrigin::Open {
                session_id: "opened".into(),
            },
        ];
        for (kind, origin) in [DriverKind::Codex, DriverKind::Acp]
            .into_iter()
            .flat_map(|kind| origins.clone().map(|origin| (kind, origin)))
        {
            let dir = tempfile::tempdir().unwrap();
            let mut launch = fake_launch(dir.path(), "true");
            launch.kind = kind;
            launch.origin = Some(origin.clone());
            let chat = ChatSession::new("ag-fork", "/project", launch, None, None, Arc::new(|| {}));
            let history = vec![
                history_item(
                    "u1",
                    ItemBody::UserMessage {
                        text: "Say hi".into(),
                        attachments: None,
                        mentions: None,
                        rewind: None,
                        review: None,
                    },
                ),
                history_item("a1", ItemBody::AssistantMessage { text: "hi".into() }),
            ];

            // when
            let mut inner = chat.inner.lock().await;
            chat.run(
                &mut inner,
                vec![Effect::NativeHistory {
                    items: history.clone(),
                    limited: false,
                }],
            );

            // then: the copy shows what it holds
            let ids: Vec<_> = inner
                .conversation
                .snapshot()
                .items
                .iter()
                .map(|item| item.id.clone())
                .collect();
            assert_eq!(ids, ["u1", "a1"], "{kind:?} {origin:?}");

            // and history read again later never duplicates the transcript
            chat.run(
                &mut inner,
                vec![Effect::NativeHistory {
                    items: history,
                    limited: false,
                }],
            );
            assert_eq!(
                inner.conversation.snapshot().items.len(),
                2,
                "{kind:?} {origin:?}"
            );
        }
    }

    #[tokio::test]
    async fn given_a_claude_fork_should_show_the_source_history_claude_does_not_replay() {
        // given: a Claude session on disk, and a chat forked from it
        let texts = claude_chat_texts(|source| SessionOrigin::Fork {
            session_id: source.into(),
            native_at: None,
        })
        .await;

        // then: the copy shows the conversation it continues
        assert_eq!(texts, ["Say hi", "hi"]);
    }

    #[tokio::test]
    async fn given_an_opened_claude_session_should_show_its_history_claude_does_not_replay() {
        // given: a Claude session on disk, and a chat made by `open_session`
        let texts = claude_chat_texts(|source| SessionOrigin::Open {
            session_id: source.into(),
        })
        .await;

        // then: the chat shows the conversation it resumes
        assert_eq!(texts, ["Say hi", "hi"]);
    }

    /// What a Claude chat made with `origin` shows once started, over a
    /// session on disk that said "Say hi" / "hi".
    async fn claude_chat_texts(origin: impl Fn(&str) -> SessionOrigin) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        let cwd = dir.path().display().to_string();
        let folder: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let projects = config.path().join("projects").join(folder);
        std::fs::create_dir_all(&projects).unwrap();
        let source = "11111111-1111-4111-8111-111111111111";
        let lines = [
            serde_json::json!({"type": "user", "uuid": "u1", "parentUuid": null, "cwd": cwd,
                "sessionId": source, "message": {"role": "user", "content": "Say hi"}}),
            serde_json::json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1", "cwd": cwd,
                "sessionId": source, "message": {"role": "assistant",
                "content": [{"type": "text", "text": "hi"}]}}),
        ]
        .map(|line| line.to_string());
        std::fs::write(
            projects.join(format!("{source}.jsonl")),
            lines.join("\n") + "\n",
        )
        .unwrap();
        let script = r#"
while IFS= read -r frame; do
  case "$frame" in
    *'"initialize"'*)
      echo '{"type":"control_response","response":{"request_id":"pu-init","subtype":"success","response":{"models":[{"value":"chosen"}],"current_permission_mode":"default"}}}' ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Claude;
        launch.env.retain(|(key, _)| key != "CLAUDE_CONFIG_DIR");
        launch.env.push((
            "CLAUDE_CONFIG_DIR".into(),
            config.path().display().to_string(),
        ));
        launch.origin = Some(origin(source));
        let chat = ChatSession::new(
            "ag-claude-fork",
            "/project",
            launch,
            None,
            None,
            Arc::new(|| {}),
        );

        // when
        chat.start_early().await;

        let texts: Vec<_> = chat
            .snapshot()
            .await
            .items
            .into_iter()
            .filter_map(|item| match item.body {
                ItemBody::UserMessage { text, .. } | ItemBody::AssistantMessage { text } => {
                    Some(text)
                }
                _ => None,
            })
            .collect();
        chat.stop().await;
        texts
    }

    #[tokio::test]
    async fn given_a_chat_that_is_not_a_fork_should_leave_native_history_to_session_switches() {
        let dir = tempfile::tempdir().unwrap();
        let mut launch = fake_launch(dir.path(), "true");
        launch.kind = DriverKind::Codex;
        let chat = ChatSession::new("ag-plain", "/project", launch, None, None, Arc::new(|| {}));
        let mut inner = chat.inner.lock().await;
        chat.run(
            &mut inner,
            vec![Effect::NativeHistory {
                items: vec![history_item(
                    "a1",
                    ItemBody::AssistantMessage { text: "hi".into() },
                )],
                limited: false,
            }],
        );
        assert!(inner.conversation.snapshot().items.is_empty());
    }

    #[tokio::test]
    async fn given_a_codex_chat_should_read_generated_images_only_from_codex_home_and_the_workspace()
     {
        // given
        let dir = tempfile::tempdir().unwrap();
        let mut launch = fake_launch(dir.path(), "true");
        launch.kind = DriverKind::Codex;
        launch.cwd = "/work".into();
        launch.env = vec![
            ("HOME".into(), "/home/user".into()),
            ("CODEX_HOME".into(), "/srv/codex".into()),
        ];
        let codex = ChatSession::new(
            "ag-1",
            "/project",
            launch.clone(),
            None,
            None,
            Arc::new(|| {}),
        );
        launch.env.retain(|(key, _)| key != "CODEX_HOME");
        let default_home = ChatSession::new(
            "ag-2",
            "/project",
            launch.clone(),
            None,
            None,
            Arc::new(|| {}),
        );
        launch.kind = DriverKind::Claude;
        let claude = ChatSession::new("ag-3", "/project", launch, None, None, Arc::new(|| {}));

        // then
        assert_eq!(
            codex.generated_image_roots(),
            [
                PathBuf::from("/srv/codex/generated_images"),
                PathBuf::from("/work/generated_images"),
            ]
        );
        assert_eq!(
            default_home.generated_image_roots()[0],
            PathBuf::from("/home/user/.codex/generated_images")
        );
        assert!(claude.generated_image_roots().is_empty());
    }

    pub(super) fn session(dir: &Path, script: &str) -> Arc<ChatSession> {
        ChatSession::new(
            "ag-test",
            "/project",
            fake_launch(dir, script),
            None,
            Some(dir.join("conversation.json")),
            Arc::new(|| {}),
        )
    }

    #[test]
    fn given_a_changed_project_script_with_the_same_metadata_should_decline_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("agent.sh");
        std::fs::write(&script, b"exit 0\n").unwrap();
        let mut launch = fake_launch(dir.path(), "");
        launch.command = "/bin/sh".into();
        launch.args = vec!["agent.sh".into()];
        launch.project_program = true;
        let record = dir.path().join("conversation.running.json");
        let recovery = Recovery::for_launch(&launch).unwrap();
        pu_core::private_fs::write_private_file(&record, &serde_json::to_vec(&recovery).unwrap())
            .unwrap();
        assert!(launch.may_restore(&record, Restore::Queued));

        let modified = script.metadata().unwrap().modified().unwrap();
        std::fs::write(&script, b"exit 1\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&script)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(script.metadata().unwrap().modified().unwrap(), modified);
        assert!(!launch.may_restore(&record, Restore::Queued));
    }

    fn reopen_test_launch(dir: &Path) -> Launch {
        fake_launch(
            dir,
            &FAKE_ACP_TURNS.replace(
                r#"*'"session/new"'*|*'"session/load"'*)"#,
                r#"*'"session/load"'*)
      touch loading
      if [ -f refuse ]; then rm refuse; exit 17; fi
      while [ -f hold ]; do sleep 0.02; done
      echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_turns"}}' ;;
    *'"session/new"'*)"#,
            ),
        )
    }

    async fn saved_warm_acp(dir: &Path, launch: Launch) -> Arc<ChatSession> {
        let path = dir.join("conversation.json");
        let make = |stored| {
            ChatSession::from_store(
                "ag-reopen",
                "/project",
                launch.clone(),
                stored,
                Some(path.clone()),
                Arc::new(|| {}),
                None,
            )
        };
        let chat = make(None);
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        until(&mut updates, |event| {
            matches!(event, Event::Thread { thread }
            if thread.native_session_id.is_some())
        })
        .await;
        chat.stop_for_shutdown().await;
        chat.flush(Duration::from_secs(2)).await;
        make(Some(
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap(),
        ))
    }

    #[tokio::test]
    async fn given_a_slow_reopen_should_accept_the_first_message_on_the_same_session() {
        let dir = tempfile::tempdir().unwrap();
        let chat = saved_warm_acp(dir.path(), reopen_test_launch(dir.path())).await;
        let hold = dir.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        chat.restore_process(Restore::Running).await;
        let pid = chat.pid().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !dir.path().join("loading").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let (_, mut updates) = chat.subscribe().await;
        let send = tokio::spawn({
            let chat = chat.clone();
            async move { chat.send("stay in this session").await.unwrap() }
        });
        tokio::task::yield_now().await;
        tokio::time::pause();
        tokio::time::advance(STARTUP_TIMEOUT * 2).await;
        send.await.unwrap();
        tokio::time::resume();
        assert_eq!(chat.pid().await, Some(pid));
        std::fs::remove_file(hold).unwrap();
        until(&mut updates, turns_ended(1)).await;
        let frames = outgoing_frames(dir.path());
        assert_eq!(
            frames
                .iter()
                .filter(|f| f["method"] == "session/new")
                .count(),
            1
        );
        assert_eq!(
            frames
                .iter()
                .filter(|f| f["method"] == "session/prompt")
                .count(),
            1
        );
        assert_eq!(
            chat.snapshot().await.thread.native_session_id.as_deref(),
            Some("ses_turns")
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_failed_background_restore_should_reopen_the_same_session_on_the_next_send() {
        let dir = tempfile::tempdir().unwrap();
        let chat = saved_warm_acp(dir.path(), reopen_test_launch(dir.path())).await;
        std::fs::write(dir.path().join("refuse"), "").unwrap();
        chat.restore_process(Restore::Running).await;
        tokio::time::timeout(Duration::from_secs(5), chat.exited())
            .await
            .unwrap();
        assert!(chat.snapshot().await.items.is_empty());
        let (_, mut updates) = chat.subscribe().await;
        chat.send("retry the same session").await.unwrap();
        until(&mut updates, turns_ended(1)).await;
        let frames = outgoing_frames(dir.path());
        let loads: Vec<_> = frames
            .iter()
            .filter(|f| f["method"] == "session/load")
            .collect();
        assert_eq!(loads.len(), 2);
        assert!(
            loads
                .iter()
                .all(|f| f["params"]["sessionId"] == "ses_turns")
        );
        assert_eq!(
            frames
                .iter()
                .filter(|f| f["method"] == "session/new")
                .count(),
            1
        );
        chat.stop().await;
    }

    /// A fake `claude -p` stream-json driver whose first turn leaves a
    /// command running in the background, as Claude Code's
    /// `run_in_background` does, and writes its PID to `bg.pid`.
    #[cfg(unix)]
    const CLAUDE_WITH_BACKGROUND_TASK: &str = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"current_permission_mode":"default"}}}\n' "$id" ;;
    *'"type":"user"'*)
      if [ ! -f bg.pid ]; then
        sleep 300 >/dev/null 2>&1 &
        echo $! > bg.pid
      fi
      echo '{"type":"result","subtype":"success","is_error":false}' ;;
  esac
done
"#;

    /// Whether `pid` still runs. A killed child the fake agent's shell has
    /// not collected yet stays a zombie (dash, `/bin/sh` on Linux, does not
    /// collect while it waits in `read`), which `kill(pid, 0)` still finds.
    #[cfg(unix)]
    fn alive(pid: i32) -> bool {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
            && !crate::os::is_zombie(pid)
    }

    #[cfg(unix)]
    fn background_pid(dir: &Path) -> i32 {
        std::fs::read_to_string(dir.join("bg.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[cfg(unix)]
    async fn chat_turn(chat: &Arc<ChatSession>, updates: &mut broadcast::Receiver<Update>) {
        chat.send("go").await.unwrap();
        until(updates, |event| matches!(event, Event::TurnEnded { .. })).await;
    }

    /// Let the idle supervisor (a 60 s tick) look at a chat that has been
    /// idle past its deadline.
    #[cfg(unix)]
    async fn run_idle_supervisor(chat: &ChatSession) {
        chat.age_past_idle_deadline().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
    }

    /// A fake ACP agent (OpenCode and other ACP agents) whose first prompt
    /// leaves a command running in the background and writes its PID to
    /// `bg.pid`.
    #[cfg(unix)]
    const ACP_WITH_BACKGROUND_TASK: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"session/new"'*|*'"session/load"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_bg\"}}" ;;
    *'"session/prompt"'*)
      if [ ! -f bg.pid ]; then
        sleep 300 >/dev/null 2>&1 &
        echo $! > bg.pid
      fi
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

    /// Two turns on a chat at the default launch (no idle stop), with an
    /// idle period past the old 15-minute deadline between them: the same
    /// process runs both, and what the first turn left running survives.
    #[cfg(unix)]
    async fn assert_keeps_background_work_across_turns(kind: DriverKind, script: &str) {
        // given: a chat whose first turn leaves a background command running
        let dir = tempfile::tempdir().unwrap();
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = kind;
        launch.idle_stop = None;
        let chat = ChatSession::new(
            "ag-keep-bg",
            &dir.path().display().to_string(),
            launch,
            None,
            None,
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat_turn(&chat, &mut updates).await;
        let first = chat.pid().await.expect("the agent is running");
        let background = background_pid(dir.path());

        // when: it sits idle past the old deadline, then gets a second turn
        run_idle_supervisor(&chat).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        chat_turn(&chat, &mut updates).await;

        // then: the same process ran both turns and its background
        // command is still running
        assert_eq!(
            chat.pid().await,
            Some(first),
            "{kind:?}: the agent process was restarted"
        );
        assert!(
            alive(background),
            "{kind:?}: the background command was killed"
        );
        chat.stop().await;
        assert!(
            tokio::time::timeout(Duration::from_secs(5), async {
                while alive(background) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .is_ok(),
            "{kind:?}: stopping the agent ends what it started"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_claude_chat_with_a_background_task_should_keep_its_process_across_turns() {
        assert_keeps_background_work_across_turns(DriverKind::Claude, CLAUDE_WITH_BACKGROUND_TASK)
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_acp_chat_with_a_background_task_should_keep_its_process_across_turns() {
        assert_keeps_background_work_across_turns(DriverKind::Acp, ACP_WITH_BACKGROUND_TASK).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_idle_stop_should_not_stop_a_claude_process_with_background_work() {
        // given: a Claude chat configured to stop when idle, whose first
        // turn leaves a background command running
        let dir = tempfile::tempdir().unwrap();
        let mut launch = fake_launch(dir.path(), CLAUDE_WITH_BACKGROUND_TASK);
        launch.kind = DriverKind::Claude;
        launch.idle_stop = Some(IDLE_STOP);
        let chat = ChatSession::new(
            "ag-claude-bg-idle",
            &dir.path().display().to_string(),
            launch,
            None,
            None,
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat_turn(&chat, &mut updates).await;
        let first = chat.pid().await.expect("the agent is running");
        let background = background_pid(dir.path());

        // when: the idle supervisor runs past the deadline
        run_idle_supervisor(&chat).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while chat.inner.lock().await.last_activity.elapsed() >= IDLE_STOP {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the idle supervisor looked at the agent");

        // then: the process and its background command survive, and the
        // next turn runs on the same process
        assert!(alive(background), "the background command was killed");
        chat_turn(&chat, &mut updates).await;
        assert_eq!(
            chat.pid().await,
            Some(first),
            "the agent process was restarted"
        );

        // and when the background work is done, an idle agent is stopped
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(background),
            nix::sys::signal::Signal::SIGKILL,
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while alive(background) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the background command ended");
        run_idle_supervisor(&chat).await;
        tokio::time::timeout(Duration::from_secs(5), chat.exited())
            .await
            .expect("an idle agent with nothing running is stopped");
        assert_eq!(chat.pid().await, None);
    }

    #[tokio::test]
    async fn given_claude_idles_out_should_clear_steer_and_keep_saved_controls() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  case "$frame" in
    *'"initialize"'*)
      echo '{"type":"control_response","response":{"request_id":"pu-init","subtype":"success","response":{"models":[{"value":"chosen"}],"current_permission_mode":"default"}}}'
      if [ ! -f advertised ]; then
        touch advertised
        echo '{"type":"system","subtype":"init","capabilities":["interrupt_send_now_v1","interrupt_cancel_queued_v1"]}'
      fi ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Claude;
        let chat = ChatSession::new(
            "ag-claude-idle",
            "/project",
            launch,
            None,
            None,
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        until(
            &mut updates,
            |event| matches!(event, Event::Capabilities { capabilities } if capabilities.steer),
        )
        .await;
        chat.inner.lock().await.last_activity -= IDLE_STOP;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        chat.exited().await;
        tokio::time::resume();
        let idle = chat.snapshot().await;
        assert!(!idle.capabilities.steer);
        assert!(
            idle.capabilities.set_model
                && idle.capabilities.set_mode
                && idle.capabilities.attachments
        );
        assert_eq!(idle.session.models[0].id, "chosen");
        chat.set_model("chosen").await.unwrap();
        assert!(!chat.snapshot().await.capabilities.steer);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_timed_out_background_start_should_retry_the_first_message_on_a_new_process() {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "if [ ! -f attempted ]; then touch attempted; exec sleep 300; fi\n{}",
            FAKE_ACP_TURNS,
        );
        let chat = session(dir.path(), &script);
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        let first = chat.pid().await.unwrap();
        let mut first_exit = chat.control.lock().unwrap().as_ref().unwrap().done.clone();

        tokio::time::timeout(Duration::from_secs(5), async {
            while !dir.path().join("attempted").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::pause();
        let send = tokio::spawn({
            let chat = chat.clone();
            async move { chat.send("first message").await.unwrap() }
        });
        tokio::time::advance(STARTUP_TIMEOUT + Duration::from_secs(1)).await;
        first_exit.wait_for(|exited| *exited).await.unwrap();
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(5), send)
            .await
            .unwrap()
            .unwrap();
        until(&mut updates, |event| {
            matches!(
                event,
                Event::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                }
            )
        })
        .await;
        assert_ne!(chat.pid().await, Some(first));
        assert_eq!(
            outgoing_frames(dir.path())
                .iter()
                .filter(|frame| frame["method"] == "session/prompt")
                .count(),
            1
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_stop_before_background_start_should_leave_the_process_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        chat.stop().await;
        chat.start_early().await;
        assert!(chat.pid().await.is_none());
        assert!(!Recovery::is_running(
            &dir.path().join("conversation.running.json")
        ));
    }

    #[tokio::test]
    async fn given_early_acp_choices_and_an_idle_stop_should_apply_them_to_the_first_image_prompt()
    {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$frame" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":true},"sessionCapabilities":{"delete":{}}}}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test","models":{"currentModelId":"base","availableModels":[{"modelId":"base"},{"modelId":"chosen"}]},"modes":{"currentModeId":"build","availableModes":[{"id":"build"},{"id":"plan"}]}}}' ;;
    *'"session/set_model"'*|*'"session/set_mode"'*|*'"session/delete"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"session/prompt"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#;
        let chat = ChatSession::new(
            "ag-acp-choice",
            &dir.path().display().to_string(),
            fake_launch(dir.path(), script),
            None,
            Some(dir.path().join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        until(
            &mut updates,
            |event| matches!(event, Event::Capabilities { capabilities } if capabilities.set_mode),
        )
        .await;
        assert!(!chat.snapshot().await.capabilities.resume);

        {
            let mut inner = chat.inner.lock().await;
            inner.last_activity -= IDLE_STOP;
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(5), chat.exited())
            .await
            .unwrap();
        assert!(
            chat.pid().await.is_none(),
            "an unused non-reloadable ACP process idles out"
        );
        assert!(!Recovery::is_running(
            &dir.path().join("conversation.running.json")
        ));
        let saved = chat.snapshot().await;
        assert!(
            saved.capabilities.attachments
                && saved.capabilities.set_model
                && saved.capabilities.set_mode
        );
        assert_eq!(saved.session.models.len(), 2);
        assert!(saved.turn.is_none());

        chat.set_model("chosen").await.unwrap();
        chat.set_mode("plan").await.unwrap();
        chat.send_message(test_image(dir.path())).await.unwrap();
        until(&mut updates, |event| {
            matches!(
                event,
                Event::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                }
            )
        })
        .await;
        let frames = outgoing_frames(dir.path());
        assert!(frames.iter().any(|f| f["method"] == "session/delete"));
        let prompt = frames
            .iter()
            .position(|f| f["method"] == "session/prompt")
            .unwrap();
        assert!(
            frames[..prompt]
                .iter()
                .any(|f| f["params"]["modelId"] == "chosen")
        );
        assert!(
            frames[..prompt]
                .iter()
                .any(|f| f["params"]["modeId"] == "plan")
        );
        assert_eq!(frames[prompt]["params"]["prompt"][0]["type"], "image");
        assert_eq!(
            chat.snapshot().await.session.current_model.as_deref(),
            Some("chosen")
        );
        chat.stop().await;
    }

    fn test_image(dir: &Path) -> UserMessage {
        std::fs::write(dir.join("test.png"), b"image bytes").unwrap();
        UserMessage {
            attachments: vec![pu_core::conversation::Attachment {
                path: "test.png".into(),
                mime: "image/png".into(),
            }],
            ..Default::default()
        }
    }

    fn outgoing_frames(dir: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(dir.join("conversation.frames.ndjson"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|line| line["dir"] == "out")
            .map(|mut line| line["frame"].take())
            .collect()
    }

    #[tokio::test]
    async fn given_early_codex_choices_should_report_them_and_send_them_with_the_first_image_after_restart()
     {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -En 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$frame" in
    *'"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"thread/start"'*)
      case "$frame" in *'"model":"chosen"'*) model=chosen ;; *) model=base ;; esac
      printf '{"id":%s,"result":{"thread":{"id":"new-thread"},"approvalPolicy":"untrusted","model":"%s"}}\n' "$id" "$model" ;;
    *'"model/list"'*)
      printf '{"id":%s,"result":{"data":[{"id":"base","inputModalities":["image"]},{"id":"chosen","inputModalities":["image"]}]}}\n' "$id" ;;
    *'"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn"}}}\n' "$id"
      echo '{"method":"turn/completed","params":{"threadId":"new-thread","turn":{"id":"turn","status":"completed"}}}' ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Codex;
        let store = dir.path().join("conversation.json");
        let make = |stored| {
            ChatSession::from_store(
                "ag-codex-choice",
                &dir.path().display().to_string(),
                launch.clone(),
                stored,
                Some(store.clone()),
                Arc::new(|| {}),
                None,
            )
        };
        let chat = make(None);
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        until(
            &mut updates,
            |event| matches!(event, Event::SessionInfo { session } if session.models.is_some()),
        )
        .await;
        chat.set_model("chosen").await.unwrap();
        chat.set_mode("auto").await.unwrap();
        let selected = chat.snapshot().await;
        assert_eq!(selected.session.current_model.as_deref(), Some("chosen"));
        assert_eq!(selected.session.current_mode.as_deref(), Some("auto"));
        assert!(selected.turn.is_none());
        chat.stop_for_shutdown().await;
        chat.flush(Duration::from_secs(2)).await;

        let restored = make(Some(
            serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap(),
        ));
        restored.restore_process(Restore::Running).await;
        assert!(restored.pid().await.is_some());
        // Only the original process opened a thread. An unused Codex thread
        // has no native history to reopen.
        let before = outgoing_frames(dir.path());
        assert_eq!(
            before
                .iter()
                .filter(|f| f["method"] == "thread/start")
                .count(),
            1
        );
        assert!(!before.iter().any(|f| f["method"] == "turn/start"));
        let (_, mut updates) = restored.subscribe().await;
        restored.send_message(test_image(dir.path())).await.unwrap();
        until(&mut updates, |event| {
            matches!(
                event,
                Event::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                }
            )
        })
        .await;
        let frames = outgoing_frames(dir.path());
        let turn = frames.iter().find(|f| f["method"] == "turn/start").unwrap();
        let thread = frames
            .iter()
            .rev()
            .find(|f| f["method"] == "thread/start")
            .unwrap();
        assert_eq!(thread["params"]["model"], "chosen");
        assert_eq!(
            restored.snapshot().await.session.current_model.as_deref(),
            Some("chosen")
        );
        assert_eq!(turn["params"]["approvalPolicy"], "never");
        assert_eq!(turn["params"]["input"][0]["type"], "localImage");
        restored.stop().await;
        restored.forget();
    }

    #[tokio::test]
    async fn given_an_effort_or_setting_change_should_refuse_what_the_agent_does_not_offer_and_send_the_choice_with_the_next_turn()
     {
        // given: a Codex model offering low and high effort
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -En 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$frame" in
    *'"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"t"},"approvalPolicy":"on-request","model":"base","reasoningEffort":"low"}}\n' "$id" ;;
    *'"model/list"'*)
      printf '{"id":%s,"result":{"data":[{"id":"base","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}],"defaultReasoningEffort":"low"}]}}\n' "$id" ;;
    *'"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn"}}}\n' "$id"
      echo '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"completed"}}}' ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Codex;
        let chat = ChatSession::new(
            "ag-codex-effort",
            &dir.path().display().to_string(),
            launch,
            None,
            Some(dir.path().join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        until(
            &mut updates,
            |event| matches!(event, Event::SessionInfo { session } if session.efforts.is_some()),
        )
        .await;
        assert!(chat.snapshot().await.capabilities.set_effort);

        // when
        let unknown_effort = chat.set_effort("extreme").await.unwrap_err();
        let unknown_setting = chat.set_setting("color", "red").await.unwrap_err();
        let bad_value = chat
            .set_setting("reasoning_summary", "verbose")
            .await
            .unwrap_err();
        chat.set_effort("high").await.unwrap();
        chat.set_setting("reasoning_summary", "concise")
            .await
            .unwrap();

        // then: refusals never reach Codex; accepted choices show at once
        assert!(
            matches!(unknown_effort, ChatError::InvalidState(_)),
            "{unknown_effort:?}"
        );
        assert!(
            matches!(unknown_setting, ChatError::InvalidState(_)),
            "{unknown_setting:?}"
        );
        assert!(
            matches!(bad_value, ChatError::InvalidState(_)),
            "{bad_value:?}"
        );
        let chosen = chat.snapshot().await;
        assert_eq!(chosen.session.current_effort.as_deref(), Some("high"));
        let summary = chosen
            .session
            .settings
            .iter()
            .find(|s| s.id == "reasoning_summary")
            .unwrap();
        assert_eq!(summary.current.as_deref(), Some("concise"));
        // ...and wait for the next turn: nothing was sent to Codex yet
        assert!(
            !outgoing_frames(dir.path())
                .iter()
                .any(|f| f["method"] == "turn/start")
        );

        // when: the next message starts a turn
        chat.send_message(UserMessage {
            text: "go".into(),
            ..Default::default()
        })
        .await
        .unwrap();
        until(&mut updates, |event| {
            matches!(
                event,
                Event::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                }
            )
        })
        .await;

        // then: that turn carries both choices
        let frames = outgoing_frames(dir.path());
        let turn = frames.iter().find(|f| f["method"] == "turn/start").unwrap();
        assert_eq!(turn["params"]["effort"], "high");
        assert_eq!(turn["params"]["summary"], "concise");
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_claude_launch_flags_print_mode_ignores_should_turn_on_remote_control_and_warn_once()
     {
        // given: launchArgs `--chrome --rc`, read into the launch
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"current_permission_mode":"bypassPermissions"}}}\n' "$id" ;;
    *'"remote_control"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"session_url":"https://claude.ai/code/session_01Demo","connect_url":"https://claude.ai/code?environment=env_secret","environment_id":"env_secret"}}}\n' "$id"
      echo '{"type":"system","subtype":"bridge_state","state":"connected","bridge_epoch":1,"uuid":"b-1","session_id":"s-1"}' ;;
    *'"type":"user"'*) echo '{"type":"result","subtype":"success","is_error":false}' ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Claude;
        launch.permission = PermissionMode::Auto;
        launch.remote_control = Some(pu_core::conversation::RemoteControl { name: None });
        launch.launch_notes = vec!["Claude Code ignores --chrome in chat mode.".into()];
        let chat = ChatSession::new(
            "ag-claude-flags",
            &dir.path().display().to_string(),
            launch,
            None,
            Some(dir.path().join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;

        // when: it starts, twice
        for _ in 0..2 {
            chat.send("hi").await.unwrap();
            until(&mut updates, |event| {
                matches!(event, Event::TurnEnded { .. })
            })
            .await;
            chat.stop().await;
        }

        // then: Claude was asked for Remote Control each time, and the
        // chat shows its link each time but the --chrome warning once
        let asked = outgoing_frames(dir.path())
            .into_iter()
            .filter(|f| f["request"]["subtype"] == "remote_control")
            .collect::<Vec<_>>();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0]["request"]["enabled"], true);
        let snapshot = chat.snapshot().await;
        let notices: Vec<(NoticeLevel, String)> = snapshot
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { level, text } => Some((*level, text.clone())),
                _ => None,
            })
            .collect();
        let on = (
            NoticeLevel::Info,
            "Remote Control is on: https://claude.ai/code/session_01Demo".to_owned(),
        );
        let chrome = (
            NoticeLevel::Warning,
            "Claude Code ignores --chrome in chat mode.".to_owned(),
        );
        assert_eq!(notices, [chrome, on.clone(), on]);
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("env_secret")
        );
    }

    #[tokio::test]
    async fn given_early_claude_choices_should_reuse_the_blank_id_and_deliver_the_first_image_after_restart()
     {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
printf '%s\n' "$@" > launch.args
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"models":[{"value":"base"},{"value":"chosen"}],"current_permission_mode":"default"}}}\n' "$id" ;;
    *'"set_model"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"model":"chosen"}}}\n' "$id" ;;
    *'"set_permission_mode"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"mode":"acceptEdits"}}}\n' "$id" ;;
    *'"type":"user"'*) echo '{"type":"result","subtype":"success","is_error":false}' ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Claude;
        launch.session_id = Some("blank-claude".into());
        let store = dir.path().join("conversation.json");
        let make = |stored| {
            ChatSession::from_store(
                "ag-claude-choice",
                &dir.path().display().to_string(),
                launch.clone(),
                stored,
                Some(store.clone()),
                Arc::new(|| {}),
                None,
            )
        };
        let chat = make(None);
        let (_, mut updates) = chat.subscribe().await;
        chat.start_early().await;
        until(
            &mut updates,
            |event| matches!(event, Event::SessionInfo { session } if session.models.is_some()),
        )
        .await;
        assert!(chat.snapshot().await.session.current_model.is_none());
        chat.set_model("chosen").await.unwrap();
        chat.set_mode("acceptEdits").await.unwrap();
        until(&mut updates, |event| matches!(event, Event::SessionInfo { session } if session.current_mode.as_deref() == Some("acceptEdits"))).await;
        assert_eq!(
            chat.snapshot().await.session.current_model.as_deref(),
            Some("chosen")
        );
        chat.stop_for_shutdown().await;
        chat.flush(Duration::from_secs(2)).await;

        let restored = make(Some(
            serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap(),
        ));
        let (_, mut updates) = restored.subscribe().await;
        restored.restore_process(Restore::Running).await;
        until(&mut updates, |event| matches!(event, Event::SessionInfo { session } if session.current_mode.as_deref() == Some("default"))).await;
        let args = std::fs::read_to_string(dir.path().join("launch.args")).unwrap();
        assert!(args.contains("--session-id\nblank-claude\n"));
        assert!(args.contains("--model\nchosen\n"));
        let before = outgoing_frames(dir.path());
        assert!(!before.iter().any(|f| f["type"] == "user"));

        restored.send_message(test_image(dir.path())).await.unwrap();
        until(&mut updates, |event| {
            matches!(
                event,
                Event::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                }
            )
        })
        .await;
        let frames = outgoing_frames(dir.path());
        let prompt = frames.iter().position(|f| f["type"] == "user").unwrap();
        assert_eq!(frames[prompt]["message"]["content"][0]["type"], "image");
        assert!(
            frames[..prompt]
                .iter()
                .any(|f| f["request"]["mode"] == "acceptEdits")
        );
        restored.stop().await;
    }

    /// Goose, as an ACP agent that opens in `auto`. It refuses another mode
    /// once `refuse` exists.
    const GOOSE: &str = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  modes='"modes":{"currentModeId":"auto","availableModes":[{"id":"auto"},{"id":"approve"}]}'
  case "$frame" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{},"list":{}}}}}\n' "$id" ;;
    *'"session/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessions":[{"sessionId":"other","cwd":"%s"}]}}\n' "$id" "$(pwd -P)" ;;
    *'"session/new"'*|*'"session/fork"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"copy",%s}}\n' "$id" "$modes" ;;
    *'"session/load"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{%s}}\n' "$id" "$modes" ;;
    *'"session/set_mode"'*)
      if [ -e refuse ]; then printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"no such mode"}}\n' "$id"
      else printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"; fi ;;
    *'"session/prompt"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#;

    /// Claude, launched to skip permissions.
    const BYPASSING_CLAUDE: &str = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"models":[{"value":"base"}],"current_permission_mode":"bypassPermissions"}}}\n' "$id" ;;
    *'"set_permission_mode"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"mode":"default"}}}\n' "$id" ;;
  esac
done
"#;

    fn saved_mode(dir: &Path) -> Option<String> {
        Recovery::read(&dir.join("conversation.running.json"))
            .unwrap()
            .mode
    }

    fn goose(dir: &Path) -> Launch {
        let mut launch = fake_launch(dir, GOOSE);
        launch.known_agent = Some("goose".into());
        launch
    }

    fn stored_chat(
        dir: &Path,
        launch: &Launch,
        stored: Option<StoredConversation>,
    ) -> Arc<ChatSession> {
        ChatSession::from_store(
            "ag-mode",
            &dir.display().to_string(),
            launch.clone(),
            stored,
            Some(dir.join("conversation.json")),
            Arc::new(|| {}),
            None,
        )
    }

    #[tokio::test]
    async fn given_a_session_list_nobody_waits_for_any_more_should_let_the_chat_send_again() {
        let dir = tempfile::tempdir().unwrap();
        // Slow to start, as a cold agent is
        let launch = fake_launch(dir.path(), &format!("sleep 1\n{GOOSE}"));
        let chat = stored_chat(dir.path(), &launch, None);

        let listed =
            tokio::time::timeout(Duration::from_millis(100), chat.list_native_sessions()).await;
        assert!(listed.is_err(), "{listed:?}");

        let deadline = Instant::now() + Duration::from_secs(15);
        while let Err(error) = chat.send("hello").await {
            assert!(Instant::now() < deadline, "still refused: {error}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        chat.stop().await;
    }

    async fn snapshot_when(chat: &Arc<ChatSession>, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let snapshot = chat.snapshot().await;
            if done(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "still {snapshot:#?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Its process has ended, so the next message starts another.
    async fn gone(chat: &Arc<ChatSession>) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while chat.pid().await.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the process ended");
    }

    fn errors(snapshot: &Snapshot) -> usize {
        let error = |item: &&Item| {
            matches!(
                &item.body,
                ItemBody::Notice { level: NoticeLevel::Error, text } if text.contains("approve mode")
            )
        };
        snapshot.items.iter().filter(error).count()
    }

    #[tokio::test]
    async fn given_a_fork_should_keep_the_mode_it_was_made_in_at_every_start() {
        let mut claude = fake_launch(Path::new("/"), BYPASSING_CLAUDE);
        claude.kind = DriverKind::Claude;
        for (base, asking) in [(goose(Path::new("/")), "approve"), (claude, "default")] {
            // given: a fork, started in the background in its source's mode
            let dir = tempfile::tempdir().unwrap();
            let mut launch = base;
            launch.cwd = dir.path().display().to_string();
            launch.origin = Some(SessionOrigin::Fork {
                session_id: "source".into(),
                native_at: None,
            });
            let modes_set = || {
                outgoing_frames(dir.path())
                    .iter()
                    .filter(|f| f["params"]["modeId"] == asking || f["request"]["mode"] == asking)
                    .count()
            };
            let chat = stored_chat(dir.path(), &launch, None);
            chat.start_in_mode(asking.into()).await;
            chat.start_early().await;
            until_true(|| modes_set() == 1).await;
            assert_eq!(saved_mode(dir.path()).as_deref(), Some(asking));
            chat.stop_for_shutdown().await;
            chat.flush(Duration::from_secs(2)).await;

            // when: the daemon starts it again
            let stored = std::fs::read(dir.path().join("conversation.json")).unwrap();
            let restored = stored_chat(
                dir.path(),
                &launch,
                Some(serde_json::from_slice(&stored).unwrap()),
            );
            restored.restore_process(Restore::Running).await;
            assert!(restored.pid().await.is_some(), "{asking}");
            until_true(|| modes_set() == 2).await;

            // then
            assert_eq!(saved_mode(dir.path()).as_deref(), Some(asking));
            snapshot_when(&restored, |s| {
                s.session.current_mode.as_deref() == Some(asking)
            })
            .await;
            restored.stop().await;
        }
    }

    async fn until_true(done: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("it happened");
    }

    #[tokio::test]
    async fn given_a_codex_chat_told_to_plan_first_should_still_plan_after_a_restart() {
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -En 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$frame" in
    *'"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
    *'"thread/start"'*|*'"thread/resume"'*)
      sleep 0.2
      printf '{"id":%s,"result":{"thread":{"id":"t1","turns":[]},"approvalPolicy":"never","model":"base"}}\n' "$id" ;;
    *'"model/list"'*) printf '{"id":%s,"result":{"data":[{"id":"base"}]}}\n' "$id" ;;
    *'"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn"}}}\n' "$id"
      echo '{"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"turn","status":"completed"}}}' ;;
    *'"id":'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;
        for restored in [false, true] {
            // given: a chat left in Auto, opened again by the daemon or by a message
            let dir = tempfile::tempdir().unwrap();
            let mut launch = fake_launch(dir.path(), script);
            launch.kind = DriverKind::Codex;
            let reopen = async |chat: Arc<ChatSession>| {
                chat.stop_for_shutdown().await;
                chat.flush(Duration::from_secs(2)).await;
                let stored = std::fs::read(dir.path().join("conversation.json")).unwrap();
                let stored = serde_json::from_slice(&stored).unwrap();
                stored_chat(dir.path(), &launch, Some(stored))
            };
            let completed = |s: &Snapshot| {
                s.turn
                    .as_ref()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            };
            let chat = stored_chat(dir.path(), &launch, None);
            chat.start_early().await;
            snapshot_when(&chat, |s| !s.session.modes.is_empty()).await;
            chat.set_mode("auto").await.unwrap();
            let chat = reopen(chat).await;
            if restored {
                chat.restore_process(Restore::Running).await;
                assert!(chat.pid().await.is_some());
            }

            // when
            chat.send("/plan look around").await.unwrap();
            snapshot_when(&chat, completed).await;

            // then
            assert_eq!(
                saved_mode(dir.path()).as_deref(),
                Some("plan"),
                "{restored}"
            );
            let chat = reopen(chat).await;
            chat.restore_process(Restore::Running).await;
            assert!(chat.pid().await.is_some());
            let again = chat.snapshot().await;
            assert_eq!(again.session.current_mode.as_deref(), Some("plan"));
            chat.stop().await;
        }
    }

    #[tokio::test]
    async fn given_an_asking_mode_the_agent_refuses_should_send_it_nothing_however_often_it_is_tried()
     {
        // given: a chat that has to ask, opened in the background
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("refuse"), "").unwrap();
        let chat = stored_chat(dir.path(), &goose(dir.path()), None);
        chat.start_in_mode("approve".into()).await;
        chat.start_early().await;

        // then: it says why it did not open
        snapshot_when(&chat, |s| errors(s) == 1).await;

        // when: messages are sent all the same
        for tried in 2..4 {
            gone(&chat).await;
            let _ = chat.send("go").await;
            let refused = snapshot_when(&chat, |s| errors(s) == tried && !s.is_running()).await;
            assert_eq!(refused.session.current_mode.as_deref(), Some("approve"));
        }

        // then
        assert_eq!(saved_mode(dir.path()).as_deref(), Some("approve"));
        let sent = outgoing_frames(dir.path());
        assert!(!sent.iter().any(|f| f["method"] == "session/prompt"));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_resumed_session_that_cannot_ask_should_not_run_the_next_message() {
        // given: a chat that asks
        let dir = tempfile::tempdir().unwrap();
        let chat = stored_chat(dir.path(), &goose(dir.path()), None);
        chat.start_in_mode("approve".into()).await;
        chat.send("first").await.unwrap();
        snapshot_when(&chat, |s| {
            s.turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;

        // when: the session it switches to does not take that mode
        std::fs::write(dir.path().join("refuse"), "").unwrap();
        chat.send("/resume other").await.unwrap();
        snapshot_when(&chat, |s| errors(s) == 1).await;
        gone(&chat).await;
        let _ = chat.send("second").await;
        let refused = snapshot_when(&chat, |s| errors(s) == 2 && !s.is_running()).await;

        // then
        assert_eq!(refused.session.current_mode.as_deref(), Some("approve"));
        assert_eq!(saved_mode(dir.path()).as_deref(), Some("approve"));
        let prompts = outgoing_frames(dir.path())
            .iter()
            .filter(|f| f["method"] == "session/prompt")
            .count();
        assert_eq!(prompts, 1);
        chat.stop().await;
    }

    async fn until(
        updates: &mut broadcast::Receiver<Update>,
        mut done: impl FnMut(&Event) -> bool,
    ) {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let update = updates.recv().await.expect("update stream open");
                if done(&update.event) {
                    return;
                }
            }
        })
        .await
        .expect("expected event arrived");
    }

    fn user_texts(snapshot: &Snapshot) -> Vec<String> {
        snapshot
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn turns_ended(count: usize) -> impl FnMut(&Event) -> bool {
        let mut seen = 0;
        move |e| {
            seen += usize::from(matches!(e, Event::TurnEnded { .. }));
            seen == count
        }
    }

    async fn submit(chat: &Arc<ChatSession>, id: &str, text: &str) -> Result<Delivery, ChatError> {
        let mut message = UserMessage {
            text: text.into(),
            ..Default::default()
        };
        let fingerprint = message.submission_fingerprint(Some("ag-sender"), false);
        message.sender = Some(pu_core::conversation::Sender {
            source: pu_core::conversation::SenderSource::ManagedAgent,
            id: Some("ag-sender".into()),
            name: Some("Sender".into()),
            worktree_id: Some("wt-sender".into()),
            machine: None,
        });
        chat.submit_tracked(id, fingerprint, message, SubmitMode::Fifo)
            .await
    }

    #[tokio::test]
    async fn given_cold_and_warm_idle_sends_should_only_publish_queue_events_for_backlog() {
        let directory = tempfile::tempdir().unwrap();
        let script = FAKE_ACP_TURNS.replace(
            r#"*'"initialize"'*)"#,
            r#"*'"initialize"'*)
      while [ -f hold ]; do sleep 0.02; done"#,
        );
        let hold = directory.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        let chat = session(directory.path(), &script);
        let (initial, mut updates) = chat.subscribe().await;

        let first = submit(&chat, "first", "cold dispatch").await.unwrap();
        assert_eq!(first.state, DeliveryState::Starting);
        let starting = chat.snapshot().await;
        assert!(starting.thread.native_session_id.is_none());
        assert!(starting.queued.is_empty());
        assert!(
            chat.updates_since(initial.revision, true, usize::MAX)
                .await
                .is_some()
        );
        let checkpoint = std::fs::read(directory.path().join("conversation.json")).unwrap();
        let stored = StoredConversation::decode(&checkpoint).unwrap();
        assert!(!stored.has_held_message());
        let restored = ChatSession::from_store(
            "ag-test",
            "/project",
            chat.launch.clone(),
            Some(stored),
            None,
            Arc::new(|| {}),
            None,
        );
        assert_eq!(
            restored.snapshot().await.deliveries["first"].state,
            DeliveryState::Uncertain
        );
        assert_eq!(user_texts(&restored.snapshot().await), ["cold dispatch"]);

        let second = submit(&chat, "second", "waiting behind cold dispatch")
            .await
            .unwrap();
        assert_eq!(second.state, DeliveryState::Queued);
        assert_eq!(chat.snapshot().await.queued[0].id, second.message_id);
        assert!(
            chat.updates_since(initial.revision, true, usize::MAX)
                .await
                .is_none()
        );
        std::fs::remove_file(hold).unwrap();
        until(&mut updates, turns_ended(2)).await;

        let warm = submit(&chat, "warm", "warm dispatch").await.unwrap();
        until(&mut updates, turns_ended(1)).await;
        // The client observed a still-running turn that ended before Send arrived.
        let fallback = submit_follow_up(&chat, "fallback", "stale follow-up", &warm.turn_id).await;
        assert_eq!(fallback.steer_outcome, None);
        until(&mut updates, turns_ended(1)).await;
        let snapshot = chat.snapshot().await;
        assert_eq!(snapshot.deliveries["warm"].state, DeliveryState::Completed);
        assert_eq!(
            snapshot.deliveries["fallback"].state,
            DeliveryState::Completed
        );
        assert!(snapshot.queued.is_empty());
        assert_eq!(
            chat.updates_since(initial.revision, false, usize::MAX)
                .await
                .unwrap()
                .iter()
                .filter_map(|update| match &update.event {
                    Event::Queued { message } => Some(message.id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [second.message_id]
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_restart_before_dispatch_should_recover_first_input_ahead_of_visible_backlog() {
        let directory = tempfile::tempdir().unwrap();
        let launch = fake_launch(directory.path(), FAKE_ACP_TURNS);
        let first = ChatSession::new(
            "ag-test",
            "/project",
            launch.clone(),
            None,
            None,
            Arc::new(|| {}),
        );
        let mut stored: StoredConversation = first.snapshot().await.into();
        let mut input = QueuedEntry::new(Work::Message(UserMessage {
            text: "start this turn".into(),
            ..Default::default()
        }));
        input.request_id = Some("first".into());
        let receipt = Delivery {
            request_id: "first".into(),
            message_id: input.ids.message_id.clone(),
            turn_id: input.ids.turn_id.clone(),
            state: DeliveryState::Queued,
            acknowledged: false,
            accepted_turn_id: None,
            native_inbox_accepted: false,
            steer_outcome: None,
            error: None,
            stop_reason: None,
        };
        stored.pending_input.push_back(input);
        stored
            .snapshot
            .deliveries
            .insert(receipt.request_id.clone(), receipt.clone());
        let mut stored = StoredConversation::decode(&serde_json::to_vec(&stored).unwrap()).unwrap();
        // Startup must discover this input even if there was no backlog and the
        // previous daemon hadn't launched a process yet.
        assert!(stored.has_held_message());
        // In a project that is new to this computer it is only text.
        let mut added = StoredConversation::decode(&serde_json::to_vec(&stored).unwrap()).unwrap();
        assert!(added.keep_unsent("It came along."));
        assert!(!added.has_held_message() && added.pending_input.is_empty());
        assert_eq!(
            added.snapshot.deliveries["first"].state,
            DeliveryState::Withdrawn
        );
        assert!(matches!(
            &added.snapshot.items.last().unwrap().body,
            ItemBody::Notice { text, .. }
                if text == "Not sent: \u{201c}start this turn\u{201d}. It came along."
        ));
        assert!(!added.keep_unsent("It came along."));
        // Nothing else saved with a chat is sent when it loads: not a message
        // the agent's own queue had, nor one already dispatched.
        let row = |state| {
            QueuedEntry::new(Work::Message(UserMessage {
                text: "maybe sent".into(),
                ..Default::default()
            }))
            .shown_as(state)
        };
        let mut sent = StoredConversation::decode(&serde_json::to_vec(&stored).unwrap()).unwrap();
        sent.snapshot.queued = vec![row(QueueState::HandedOver), row(QueueState::Held)];
        let mut dispatched = sent.snapshot.deliveries["first"].clone();
        dispatched.state = DeliveryState::Starting;
        sent.snapshot
            .deliveries
            .insert("first".into(), dispatched.clone());
        dispatched.message_id = sent.snapshot.queued[1].id.clone();
        dispatched.request_id = "second".into();
        sent.snapshot.deliveries.insert("second".into(), dispatched);
        assert!(!sent.has_held_message(), "startup has nothing to send");
        assert!(!sent.keep_unsent("It came along."));
        let loaded = ChatSession::from_store(
            "ag-sent",
            "/project",
            launch.clone(),
            Some(sent),
            None,
            Arc::new(|| {}),
            None,
        );
        assert!(loaded.inner.lock().await.queue.is_empty());
        assert_eq!(
            user_texts(&loaded.snapshot().await),
            ["start this turn", "maybe sent"]
        );
        let waiting = QueuedEntry::new(Work::Message(UserMessage {
            text: "then this".into(),
            ..Default::default()
        }));
        let waiting_id = waiting.ids.message_id.clone();
        stored
            .snapshot
            .queued
            .push(waiting.shown_as(QueueState::Held));
        stored.pending_input.push_back(waiting);
        let chat = ChatSession::from_store(
            "ag-test",
            "/project",
            launch,
            Some(stored),
            Some(directory.path().join("conversation.json")),
            Arc::new(|| {}),
            None,
        );
        let (snapshot, mut updates) = chat.subscribe().await;
        assert_eq!(
            snapshot
                .queued
                .iter()
                .map(|row| &row.id)
                .collect::<Vec<_>>(),
            [&waiting_id]
        );
        assert!(matches!(
            chat.unqueue(&receipt.message_id).await,
            Err(ChatError::NotQueued(_))
        ));
        chat.restore_process(Restore::Queued).await;
        until(&mut updates, turns_ended(2)).await;
        let snapshot = chat.snapshot().await;
        assert_eq!(user_texts(&snapshot), ["start this turn", "then this"]);
        assert_eq!(snapshot.deliveries["first"].state, DeliveryState::Completed);
        assert_eq!(snapshot.deliveries["first"].turn_id, receipt.turn_id);
        assert!(snapshot.queued.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_repeated_client_ids_should_return_one_durable_submission_and_reject_conflicts() {
        let directory = tempfile::tempdir().unwrap();
        let chat = session(directory.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;
        let (first, duplicate) = tokio::join!(
            submit(&chat, "same-request", "slow first"),
            submit(&chat, "same-request", "slow first"),
        );
        let (first, duplicate) = (first.unwrap(), duplicate.unwrap());
        assert_eq!(first.message_id, duplicate.message_id);
        assert_eq!(first.turn_id, duplicate.turn_id);
        assert!(matches!(
            submit(&chat, "same-request", "different payload").await,
            Err(ChatError::RequestConflict)
        ));

        let removed = submit(&chat, "to-remove", "remove").await.unwrap();
        let failing = submit(&chat, "to-fail", "fail").await.unwrap();
        let last = submit(&chat, "to-complete", "finish").await.unwrap();
        assert_eq!(last.state, DeliveryState::Queued);
        chat.unqueue(&removed.message_id).await.unwrap();
        until(&mut updates, |event| matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "to-complete" && delivery.state == DeliveryState::Completed
        )).await;
        let snapshot = chat.snapshot().await;
        assert_eq!(user_texts(&snapshot), ["slow first", "fail", "finish"]);
        assert_eq!(
            snapshot.deliveries["same-request"].state,
            DeliveryState::Completed
        );
        assert_eq!(
            snapshot.deliveries["to-remove"].state,
            DeliveryState::Withdrawn
        );
        assert_eq!(snapshot.deliveries["to-fail"].state, DeliveryState::Failed);
        let (old_receipt, _) = chat
            .delivery(None, Some(&failing.turn_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old_receipt.message_id, failing.message_id);
        assert_eq!(old_receipt.error.as_deref(), Some("boom"));
        assert_eq!(snapshot.turn.unwrap().id, last.turn_id);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_an_approval_should_block_only_the_receipt_whose_turn_requested_it() {
        let directory = tempfile::tempdir().unwrap();
        let chat = session(directory.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        let first = submit(&chat, "first", "request permission").await.unwrap();
        let second = submit(&chat, "second", "wait my turn").await.unwrap();
        until(&mut updates, |event| matches!(event, Event::Request { .. })).await;
        let (held, held_requests) = chat.delivery(Some("second"), None).await.unwrap().unwrap();
        let (accepted, requests) = chat
            .delivery(None, Some(&first.turn_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(held.message_id, second.message_id);
        assert_eq!(held.state, DeliveryState::Queued);
        assert!(held_requests.is_empty());
        assert_eq!(accepted.state, DeliveryState::Accepted);
        assert!(accepted.acknowledged);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].turn_id.as_deref(), Some(first.turn_id.as_str()));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_restart_after_dispatch_should_reconcile_lost_receipt_without_replay() {
        let directory = tempfile::tempdir().unwrap();
        let slow = session(directory.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = slow.subscribe().await;
        let pending = submit(&slow, "lost-reply", "slow in-flight").await.unwrap();
        let held = submit(&slow, "held", "deliver after restart")
            .await
            .unwrap();
        assert_eq!(held.state, DeliveryState::Queued);
        until(&mut updates, |event| {
            matches!(event, Event::TurnStarted { turn_id, .. }
                if *turn_id == pending.turn_id
            )
        })
        .await;
        // Make sure the snapshot models the crash window rather than relying
        // on a graceful process exit or its synthetic TurnEnded.
        let path = directory.path().join("conversation.json");
        let stored: StoredConversation =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored.snapshot.deliveries["lost-reply"].state,
            DeliveryState::Starting
        );
        assert_eq!(
            stored.snapshot.deliveries["held"].state,
            DeliveryState::Queued
        );
        slow.stop().await;
        slow.flush(Duration::from_secs(2)).await;
        let recovered_path = directory.path().join("restored.json");
        let restored = ChatSession::from_store(
            "ag-test",
            "/project",
            slow.launch.clone(),
            Some(stored),
            Some(recovered_path),
            Arc::new(|| {}),
            None,
        );
        let retry = submit(&restored, "lost-reply", "slow in-flight")
            .await
            .unwrap();
        assert_eq!(retry.message_id, pending.message_id);
        assert_eq!(retry.state, DeliveryState::Uncertain);
        let (_, mut updates) = restored.subscribe().await;
        restored.resume_queue().await;
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
                if delivery.request_id == "held" && delivery.state == DeliveryState::Completed
            )
        })
        .await;
        let snapshot = restored.snapshot().await;
        let user = snapshot
            .items
            .iter()
            .find(|item| item.id == held.message_id)
            .unwrap();
        let sender = user.sender.as_ref().unwrap();
        assert_eq!(sender.name.as_deref(), Some("Sender"));
        assert_eq!(sender.worktree_id.as_deref(), Some("wt-sender"));
        assert!(
            pu_core::conversation::to_read_records(&snapshot)
                .iter()
                .any(
                    |record| record.id == held.message_id && record.sender.as_ref() == Some(sender)
                )
        );
        let frames =
            std::fs::read_to_string(directory.path().join("restored.frames.ndjson")).unwrap();
        assert!(frames.contains("deliver after restart"));
        assert!(frames.contains("ag-sender"));
        assert!(!frames.contains("slow in-flight"));
        restored.stop().await;
    }

    #[tokio::test]
    async fn given_agent_exit_without_ack_should_keep_the_receipt_uncertain() {
        let directory = tempfile::tempdir().unwrap();
        let script = FAKE_ACP_TURNS.replace(
            "case \"$line\" in *slow*) sleep 1 ;; esac",
            "case \"$line\" in *leave*) exit 9 ;; esac",
        );
        let chat = session(directory.path(), &script);
        let (_, mut updates) = chat.subscribe().await;
        let original = submit(&chat, "exit", "leave").await.unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
                if delivery.state == DeliveryState::Uncertain
            )
        })
        .await;
        let retry = submit(&chat, "exit", "leave").await.unwrap();
        assert_eq!(retry.message_id, original.message_id);
        assert_eq!(retry.state, DeliveryState::Uncertain);
        assert!(chat.pid().await.is_none());
    }

    #[tokio::test]
    async fn given_messages_sent_while_a_turn_runs_should_queue_them_and_send_each_in_order() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("slow one").await.unwrap();

        // when
        chat.send("two").await.unwrap();
        chat.send("three").await.unwrap();

        // then: both wait, held by the daemon
        let queued = chat.snapshot().await.queued;
        assert_eq!(
            queued
                .iter()
                .map(|q| (q.text.as_str(), q.state))
                .collect::<Vec<_>>(),
            [("two", QueueState::Held), ("three", QueueState::Held)]
        );
        assert_eq!(user_texts(&chat.snapshot().await), ["slow one"]);

        // and each goes as its own turn once the one before it ends
        until(&mut updates, turns_ended(3)).await;
        let done = chat.snapshot().await;
        assert!(done.queued.is_empty());
        assert_eq!(user_texts(&done), ["slow one", "two", "three"]);
        assert_eq!(done.turn.unwrap().status, TurnStatus::Completed);
    }

    #[tokio::test]
    async fn given_an_unqueue_should_remove_the_message_and_never_send_it() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("slow one").await.unwrap();
        chat.send("dropped").await.unwrap();
        chat.send("kept").await.unwrap();
        let dropped = chat.snapshot().await.queued[0].id.clone();

        // when
        chat.unqueue(&dropped).await.unwrap();
        let again = chat.unqueue(&dropped).await;

        // then
        assert!(matches!(again, Err(ChatError::NotQueued(_))), "{again:?}");
        until(&mut updates, turns_ended(2)).await;
        let done = chat.snapshot().await;
        assert_eq!(user_texts(&done), ["slow one", "kept"]);
        assert!(done.queued.is_empty());
    }

    #[tokio::test]
    async fn given_an_unqueue_for_a_message_that_already_started_should_refuse_it() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("slow one").await.unwrap();
        chat.send("next").await.unwrap();
        let id = chat.snapshot().await.queued[0].id.clone();
        until(&mut updates, turns_ended(2)).await;

        // when
        let result = chat.unqueue(&id).await;

        // then
        assert!(matches!(result, Err(ChatError::NotQueued(_))), "{result:?}");
    }

    #[tokio::test]
    async fn given_attachment_paths_should_resolve_project_files_and_reject_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let inside = project.join("inside.png");
        let outside = dir.path().join("outside.png");
        std::fs::write(&inside, b"png").unwrap();
        std::fs::write(&outside, b"png").unwrap();
        let chat = session(&project, FAKE_ACP_TURNS);
        let message = |path: &Path| UserMessage {
            text: "look".into(),
            attachments: vec![pu_core::conversation::Attachment {
                path: path.display().to_string(),
                mime: "image/png".into(),
            }],
            ..Default::default()
        };

        let mut valid = message(Path::new("inside.png"));
        chat.prepare_attachments(&mut valid).unwrap();
        assert_eq!(
            PathBuf::from(&valid.attachments[0].path),
            inside.canonical().unwrap()
        );
        for path in [outside.as_path(), Path::new("missing.png")] {
            assert!(matches!(
                chat.prepare_attachments(&mut message(path)),
                Err(ChatError::InvalidState(_))
            ));
        }
        #[cfg(unix)]
        {
            let link = project.join("link.png");
            std::os::unix::fs::symlink(outside, &link).unwrap();
            assert!(matches!(
                chat.prepare_attachments(&mut message(&link)),
                Err(ChatError::InvalidState(_))
            ));
        }
    }

    #[tokio::test]
    async fn given_an_attachment_replaced_after_validation_should_deliver_the_validated_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let images = project.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("shot.png"), b"approved").unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("shot.png"), b"outside").unwrap();
        let chat = session(&project, "cat >/dev/null");
        let mut message = UserMessage {
            attachments: vec![pu_core::conversation::Attachment {
                path: "images/shot.png".into(),
                mime: "image/png".into(),
            }],
            ..Default::default()
        };
        let prepared = chat.prepare_attachments(&mut message).unwrap();

        std::fs::rename(&images, project.join("original")).unwrap();
        std::os::unix::fs::symlink(outside, images).unwrap();

        let [delivered] = prepared.as_slice() else {
            panic!("ACP must receive prepared bytes");
        };
        assert_eq!(delivered.as_ref(), b"approved");
        let mut driver = driver::open(DriverKind::Acp, OpenOptions::default());
        driver.start();
        driver.handle(&serde_json::json!({
            "id": 1, "result": {"agentCapabilities":{"promptCapabilities":{"image":true}}}
        }));
        let ids = SendIds {
            message_id: "m".into(),
            turn_id: "t".into(),
        };
        driver
            .send_prepared(
                ids,
                &message,
                &[PreparedAttachment::Bytes(delivered.clone())],
            )
            .unwrap();
        let frames = driver.handle(&serde_json::json!({"id": 2, "result": {"sessionId":"s"}}));
        assert!(
            frames
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["params"]["prompt"][0]["data"] == "YXBwcm92ZWQ="))
        );
        assert!(chat.prepare_attachments(&mut message).is_err());
    }

    #[tokio::test]
    async fn given_a_codex_turn_still_starting_should_keep_steered_input_visible_and_cancellable() {
        let dir = tempfile::tempdir().unwrap();
        let mut launch = session(dir.path(), "cat >/dev/null").launch.clone();
        launch.kind = DriverKind::Codex;
        let chat = ChatSession::new("ag-test", "/project", launch, None, None, Arc::new(|| {}));
        chat.send("starting").await.unwrap();
        chat.send("waiting").await.unwrap();
        let id = chat.snapshot().await.queued[0].id.clone();

        chat.steer(&id).await.unwrap();

        assert_eq!(chat.snapshot().await.queued[0].id, id);
        chat.unqueue(&id).await.unwrap();
        assert!(chat.snapshot().await.queued.is_empty());
        assert_eq!(user_texts(&chat.snapshot().await), ["starting"]);
    }

    const STEERING_CODEX: &str = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -En 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$frame" in
    *'"thread/start"'*|*'"thread/resume"'*)
      printf '{"id":%s,"result":{"thread":{"id":"thread"},"model":"test"}}\n' "$id" ;;
    *'"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"native-%s"}}}\n' "$id" "$id"
      printf '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"native-%s"}}}\n' "$id"
      case "$frame" in
        *'"first turn"'*)
          first_id=$id
          if [ -f ask-before-follow-up ]; then
            printf '{"id":99,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"native-%s","itemId":"tool","command":"echo fixture"}}\n' "$id"
          fi ;;

        *) printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"native-%s","status":"completed"}}}\n' "$id" ;;
      esac ;;
    *'"turn/steer"'*)
      touch steer-written
      while [ ! -f release-steer ]; do sleep 0.02; done
      [ ! -f exit-before-steer-reply ] || exit 1
      if [ -f accept-follow-ups ]; then
        case "$frame" in
          *'"last follow-up"'*)
            printf '{"method":"item/completed","params":{"threadId":"thread","turnId":"native-%s","item":{"type":"commandExecution","id":"tool","command":"echo fixture","status":"completed"}}}\n' "$first_id" ;;
        esac
        printf '{"id":%s,"result":{"turnId":"native-%s"}}\n' "$id" "$first_id"
        case "$frame" in
          *'"last follow-up"'*)
            printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"native-%s","status":"completed"}}}\n' "$first_id" ;;
        esac
        continue
      fi
      printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"native-%s","status":"completed"}}}\n' "$first_id"
      printf '{"id":%s,"error":{"message":"stale expectedTurnId"}}\n' "$id" ;;
    *) [ -z "$id" ] || printf '{"id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;

    async fn steering_codex(dir: &Path) -> (Arc<ChatSession>, broadcast::Receiver<Update>) {
        let mut launch = fake_launch(dir, STEERING_CODEX);
        launch.kind = DriverKind::Codex;
        let chat = ChatSession::new(
            "ag-test",
            &dir.display().to_string(),
            launch,
            None,
            Some(dir.join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first turn").await.unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::TurnAcknowledged { .. })
        })
        .await;
        (chat, updates)
    }

    async fn submit_steer(chat: &Arc<ChatSession>, id: &str, text: &str) -> Delivery {
        let message = UserMessage {
            text: text.into(),
            ..Default::default()
        };
        let fingerprint = format!("{}:steer", message.submission_fingerprint(None, false));
        chat.submit_tracked(
            id,
            fingerprint,
            message,
            SubmitMode::Steer {
                expected_turn: None,
            },
        )
        .await
        .unwrap()
    }

    async fn submit_follow_up(
        chat: &Arc<ChatSession>,
        id: &str,
        text: &str,
        turn: &str,
    ) -> Delivery {
        chat.submit_tracked(
            id,
            format!("{text}:follow-up:{turn}"),
            UserMessage {
                text: text.into(),
                ..Default::default()
            },
            SubmitMode::FollowUp {
                expected_turn: Some(turn),
            },
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn given_codex_follow_ups_should_wait_for_permission_and_send_in_fifo_order() {
        // given
        let dir = tempfile::tempdir().unwrap();
        for marker in ["ask-before-follow-up", "accept-follow-ups"] {
            std::fs::write(dir.path().join(marker), "").unwrap();
        }
        let (chat, mut updates) = steering_codex(dir.path()).await;
        until(&mut updates, |event| {
            matches!(event, Event::Request { request } if request.status == RequestStatus::Pending)
        }).await;
        let snapshot = chat.snapshot().await;
        let request = &snapshot.requests[0];
        let turn = snapshot.turn.unwrap().id;

        // when
        let first = chat
            .submit_tracked(
                "f1",
                "ordinary managed send".into(),
                UserMessage {
                    text: "first follow-up".into(),
                    ..Default::default()
                },
                SubmitMode::FollowUp {
                    expected_turn: None,
                },
            )
            .await
            .unwrap();
        let removed = submit_follow_up(&chat, "f2", "remove follow-up", &turn).await;
        let last = submit_follow_up(&chat, "f3", "last follow-up", &turn).await;
        let fifo = submit(&chat, "fifo", "strict next turn").await.unwrap();
        assert_eq!(first.state, DeliveryState::Queued);
        chat.unqueue(&removed.message_id).await.unwrap();
        assert!(
            outgoing_frames(dir.path())
                .iter()
                .all(|frame| frame["method"] != "turn/steer")
        );
        chat.respond(
            &request.id,
            &Decision {
                option_id: Some("accept".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            chat.snapshot().await.deliveries["f1"].state,
            DeliveryState::Starting
        );
        assert_eq!(
            chat.snapshot().await.deliveries["f3"].state,
            DeliveryState::Queued
        );
        std::fs::write(dir.path().join("release-steer"), "").unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "fifo" && delivery.state == DeliveryState::Completed)
        })
        .await;

        // then
        let snapshot = chat.snapshot().await;
        for original in [first, last] {
            let receipt = &snapshot.deliveries[&original.request_id];
            assert_eq!(receipt.message_id, original.message_id);
            assert_eq!(receipt.turn_id, original.turn_id);
            assert_eq!(receipt.accepted_turn_id.as_deref(), Some(turn.as_str()));
            assert_eq!(receipt.steer_outcome, Some(SteerOutcome::JoinedRunningTurn));
            assert_eq!(receipt.state, DeliveryState::Completed);
        }
        assert_eq!(snapshot.deliveries["f2"].state, DeliveryState::Withdrawn);
        assert_eq!(snapshot.deliveries["fifo"].turn_id, fifo.turn_id);
        assert_eq!(
            user_texts(&snapshot),
            [
                "first turn",
                "first follow-up",
                "last follow-up",
                "strict next turn"
            ]
        );
        assert!(
            outgoing_frames(dir.path())
                .iter()
                .all(|frame| frame["method"] != "turn/interrupt")
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_stale_or_unsupported_follow_up_should_keep_the_original_fifo_slot() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (codex, _) = steering_codex(dir.path()).await;
        let acp_dir = tempfile::tempdir().unwrap();
        let acp = session(acp_dir.path(), FAKE_ACP);
        let active = submit(&acp, "acp", "request permission").await.unwrap();

        // when
        let stale = submit_follow_up(&codex, "f", "next please", "old-turn").await;
        let unsupported = submit_follow_up(&acp, "f", "next please", &active.turn_id).await;

        // then
        for (chat, receipt) in [(&codex, stale), (&acp, unsupported)] {
            assert_eq!(receipt.state, DeliveryState::Queued);
            assert_eq!(receipt.steer_outcome, Some(SteerOutcome::QueuedForNextTurn));
            assert_eq!(chat.snapshot().await.queued[0].id, receipt.message_id);
            chat.stop().await;
        }
        assert!(
            outgoing_frames(dir.path())
                .iter()
                .all(|frame| frame["method"] != "turn/steer")
        );
    }

    #[tokio::test]
    async fn given_restart_after_a_follow_up_write_should_replay_only_unhanded_input() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, _) = steering_codex(dir.path()).await;
        let turn = chat.snapshot().await.turn.unwrap().id;
        let sent = submit_follow_up(&chat, "sent", "possibly native", &turn).await;
        let held = submit_follow_up(&chat, "held", "durable follower", &turn).await;
        assert_eq!(sent.state, DeliveryState::Starting);
        assert_eq!(held.state, DeliveryState::Queued);
        let saved =
            serde_json::from_slice(&std::fs::read(dir.path().join("conversation.json")).unwrap())
                .unwrap();
        chat.stop().await;

        // when
        let restored = ChatSession::from_store(
            "ag-test",
            &dir.path().display().to_string(),
            chat.launch.clone(),
            Some(saved),
            Some(dir.path().join("resumed.json")),
            Arc::new(|| {}),
            None,
        );
        let (_, mut updates) = restored.subscribe().await;
        let replay = submit_follow_up(&restored, "sent", "possibly native", &turn).await;
        restored.resume_queue().await;
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "held" && delivery.state == DeliveryState::Completed)
        })
        .await;

        // then
        assert_eq!(replay.message_id, sent.message_id);
        assert_eq!(replay.state, DeliveryState::Uncertain);
        assert_eq!(replay.steer_outcome, Some(SteerOutcome::Uncertain));
        let receipt = &restored.snapshot().await.deliveries["held"];
        assert_eq!(receipt.message_id, held.message_id);
        assert_eq!(receipt.turn_id, held.turn_id);
        assert_eq!(receipt.steer_outcome, Some(SteerOutcome::QueuedForNextTurn));
        let frames = std::fs::read_to_string(dir.path().join("resumed.frames.ndjson")).unwrap();
        assert!(frames.contains("durable follower"));
        assert!(!frames.contains("possibly native"));
        restored.stop().await;
    }

    #[tokio::test]
    async fn given_a_codex_refusal_after_turn_end_should_restore_the_original_fifo_slot() {
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates) = steering_codex(dir.path()).await;
        let older = submit(&chat, "older", "older queued message")
            .await
            .unwrap();
        let steering = submit_steer(&chat, "steer", "steered message").await;
        let newer = submit(&chat, "newer", "newer queued message")
            .await
            .unwrap();
        assert_eq!(steering.steer_outcome, Some(SteerOutcome::Pending));
        std::fs::write(dir.path().join("release-steer"), "").unwrap();
        until(&mut updates, |event| matches!(event, Event::Delivery { delivery }
            if delivery.request_id == newer.request_id && delivery.state == DeliveryState::Completed)).await;
        let snapshot = chat.snapshot().await;
        let receipt = &snapshot.deliveries["steer"];
        assert_eq!(receipt.message_id, steering.message_id);
        assert_eq!(receipt.turn_id, steering.turn_id);
        assert_eq!(receipt.accepted_turn_id, None);
        assert_eq!(receipt.steer_outcome, Some(SteerOutcome::QueuedForNextTurn));
        assert_eq!(receipt.state, DeliveryState::Completed);
        let seen: Vec<_> = snapshot
            .items
            .iter()
            .filter(|item| matches!(item.body, ItemBody::UserMessage { .. }))
            .skip(1)
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(
            seen,
            [older.message_id, steering.message_id, newer.message_id]
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_restart_with_an_unanswered_steer_should_replay_only_held_input() {
        let dir = tempfile::tempdir().unwrap();
        let (chat, _) = steering_codex(dir.path()).await;
        let held = submit(&chat, "held", "held message").await.unwrap();
        let steering = submit_steer(&chat, "steer", "steered message").await;
        let stored: StoredConversation =
            serde_json::from_slice(&std::fs::read(dir.path().join("conversation.json")).unwrap())
                .unwrap();
        assert_eq!(
            stored.snapshot.deliveries["steer"].state,
            DeliveryState::Starting
        );
        chat.stop().await;
        let restored = ChatSession::from_store(
            "ag-test",
            &dir.path().display().to_string(),
            chat.launch.clone(),
            Some(stored),
            Some(dir.path().join("restored.json")),
            Arc::new(|| {}),
            None,
        );
        let (snapshot, mut updates) = restored.subscribe().await;
        assert_eq!(
            snapshot
                .queued
                .iter()
                .map(|item| &item.id)
                .collect::<Vec<_>>(),
            [&held.message_id]
        );
        let repeated = submit_steer(&restored, "steer", "steered message").await;
        assert_eq!(repeated.message_id, steering.message_id);
        assert_eq!(repeated.steer_outcome, Some(SteerOutcome::Uncertain));
        assert_eq!(repeated.state, DeliveryState::Uncertain);
        restored.resume_queue().await;
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "held" && delivery.state == DeliveryState::Completed)
        })
        .await;
        let dispatched =
            std::fs::read_to_string(dir.path().join("restored.frames.ndjson")).unwrap();
        assert!(dispatched.contains("held message"));
        assert!(!dispatched.contains("steered message"));
        restored.stop().await;
    }

    #[tokio::test]
    async fn given_an_acp_steer_should_keep_the_existing_queue_order_and_report_deferral() {
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        submit(&chat, "first", "request permission").await.unwrap();
        let plain = submit(&chat, "plain", "ordinary next").await.unwrap();
        let steering = submit_steer(&chat, "steer", "steer if possible").await;
        assert_eq!(steering.state, DeliveryState::Queued);
        assert_eq!(
            steering.steer_outcome,
            Some(SteerOutcome::QueuedForNextTurn)
        );
        assert_eq!(
            chat.snapshot()
                .await
                .queued
                .iter()
                .map(|item| item.id.clone())
                .collect::<Vec<_>>(),
            [plain.message_id, steering.message_id]
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_stale_composer_turn_should_leave_the_newer_turn_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (chat, _) = steering_codex(dir.path()).await;
        let message = UserMessage {
            text: "for the turn I saw".into(),
            ..Default::default()
        };
        let delivery = chat
            .submit_tracked(
                "from-composer",
                "composer-payload".into(),
                message,
                SubmitMode::Steer {
                    expected_turn: Some("an-older-turn"),
                },
            )
            .await
            .unwrap();
        assert_eq!(delivery.state, DeliveryState::Queued);
        assert_eq!(
            delivery.steer_outcome,
            Some(SteerOutcome::QueuedForNextTurn)
        );
        assert!(
            !outgoing_frames(dir.path())
                .iter()
                .any(|frame| frame["method"] == "turn/steer")
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_codex_exits_before_replying_should_retire_the_input_as_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates) = steering_codex(dir.path()).await;
        let steering = submit_steer(&chat, "steer", "steered message").await;
        std::fs::write(dir.path().join("exit-before-steer-reply"), "").unwrap();
        std::fs::write(dir.path().join("release-steer"), "").unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "steer" && delivery.state == DeliveryState::Uncertain)
        })
        .await;
        let repeated = submit_steer(&chat, "steer", "steered message").await;
        assert_eq!(repeated.message_id, steering.message_id);
        assert_eq!(repeated.steer_outcome, Some(SteerOutcome::Uncertain));
        assert!(chat.snapshot().await.queued.is_empty());
        assert_eq!(
            outgoing_frames(dir.path())
                .iter()
                .filter(|frame| frame["method"] == "turn/steer")
                .count(),
            1
        );
        chat.stop().await;
    }

    const FOLLOW_UP_OPENCODE: &str = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$frame" in
    *'"initialize"'*)
      agent=OpenCode
      [ ! -f adapter-name ] || agent=$(cat adapter-name)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"%s"},"agentCapabilities":{"loadSession":true},"_meta":{"steering":{"supported":true}}}}\n' "$id" "$agent" ;;
    *'"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"ses_opencode"}}\n' "$id" ;;
    *'"session/load"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"_session/steering"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$first"
      while [ ! -f release-inbox-reply ]; do sleep 0.02; done
      result=$(cat release-inbox-reply)
      printf '{"jsonrpc":"2.0","id":%s,%s}\n' "$id" "$result" ;;
    *'"session/prompt"'*'original turn'*)
      first=$id
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_opencode","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}' ;;
    *'"session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#;

    // Protocol 17 receipt enums from the steering reader (34ab27a4).
    // This projection ignores additive fields but rejects unknown enum values.
    #[derive(Debug, serde::Deserialize, PartialEq)]
    #[serde(rename_all = "snake_case")]
    enum LegacyDeliveryState {
        Queued,
        Starting,
        Accepted,
        Completed,
        Failed,
        Interrupted,
        Uncertain,
        Withdrawn,
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum LegacySteerOutcome {
        Pending,
        JoinedRunningTurn,
        InterruptedAndSentNext,
        QueuedForNextTurn,
        Uncertain,
    }

    #[derive(serde::Deserialize)]
    struct LegacyDelivery {
        state: LegacyDeliveryState,
        steer_outcome: Option<LegacySteerOutcome>,
    }

    #[derive(serde::Deserialize)]
    struct LegacySnapshot {
        deliveries: BTreeMap<String, LegacyDelivery>,
    }

    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum LegacyDeliveryEvent {
        Delivery { delivery: LegacyDelivery },
    }

    fn assert_legacy_reader_can_read_handoff(snapshot: &Snapshot, event: &Event) {
        let LegacyDeliveryEvent::Delivery { delivery } =
            serde_json::from_value(serde_json::to_value(event).unwrap()).unwrap();
        let snapshot: LegacySnapshot =
            serde_json::from_value(serde_json::to_value(snapshot).unwrap()).unwrap();
        for receipt in [&delivery, &snapshot.deliveries["follow"]] {
            assert_eq!(receipt.state, LegacyDeliveryState::Accepted);
            assert!(receipt.steer_outcome.is_none());
        }
    }

    #[tokio::test]
    async fn given_opencode_inbox_replies_should_preserve_ownership_and_only_retry_a_known_refusal()
    {
        for (reply, outcome, state, prompt_count) in [
            (
                r#""result":{"outcome":"injected"}"#,
                None,
                DeliveryState::Accepted,
                2,
            ),
            (
                r#""result":{"outcome":"promptRequired","reason":"noRunningTurn"}"#,
                Some(SteerOutcome::QueuedForNextTurn),
                DeliveryState::Completed,
                3,
            ),
            (
                r#""error":{"code":-32000,"message":"unexpected failure"}"#,
                Some(SteerOutcome::Uncertain),
                DeliveryState::Uncertain,
                2,
            ),
        ] {
            // given
            let dir = tempfile::tempdir().unwrap();
            let chat = session(dir.path(), FOLLOW_UP_OPENCODE);
            let (_, mut updates) = chat.subscribe().await;
            let original = submit(&chat, "original", "original turn").await.unwrap();
            until(&mut updates, |event| {
                matches!(event, Event::TurnAcknowledged { .. })
            })
            .await;
            assert!(chat.snapshot().await.capabilities.native_follow_up);

            // when: the original prompt ends while the steering reply is pending.
            let follow_up =
                submit_follow_up(&chat, "follow", "inbox input", &original.turn_id).await;
            assert_eq!(follow_up.state, DeliveryState::Starting);
            until(&mut updates, |event| {
                matches!(event, Event::TurnEnded { .. })
            })
            .await;
            let queued = submit(&chat, "after", "explicit next turn").await.unwrap();
            assert_eq!(queued.state, DeliveryState::Queued);
            std::fs::write(dir.path().join("release-inbox-reply"), reply).unwrap();
            let mut handoff_event = None;
            until(&mut updates, |event| {
                if matches!(event, Event::Delivery { delivery }
                    if delivery.request_id == "follow" && delivery.native_inbox_accepted)
                {
                    handoff_event = Some(event.clone());
                }
                matches!(event, Event::Delivery { delivery }
                if delivery.request_id == "after" && delivery.state == DeliveryState::Completed)
            })
            .await;

            // then
            let snapshot = chat.snapshot().await;
            let receipt = &snapshot.deliveries["follow"];
            assert_eq!(receipt.state, state);
            assert_eq!(receipt.message_id, follow_up.message_id);
            assert_eq!(receipt.turn_id, follow_up.turn_id);
            assert_eq!(receipt.steer_outcome, outcome);
            assert_eq!(receipt.native_inbox_accepted, outcome.is_none());
            assert_eq!(receipt.accepted_turn_id, None);
            let frames = outgoing_frames(dir.path());
            let native: Vec<_> = frames
                .iter()
                .filter(|frame| frame["method"] == "_session/steering")
                .collect();
            assert_eq!(native.len(), 1);
            assert_eq!(native[0]["params"]["sessionId"], "ses_opencode");
            assert_eq!(native[0]["params"]["prompt"][0]["text"], "inbox input");
            let prompts: Vec<_> = frames
                .iter()
                .filter(|frame| frame["method"] == "session/prompt")
                .collect();
            assert_eq!(prompts.len(), prompt_count);
            assert_eq!(
                prompts.last().unwrap()["params"]["prompt"][0]["text"],
                "explicit next turn"
            );
            if outcome.is_none() {
                assert_legacy_reader_can_read_handoff(
                    &snapshot,
                    handoff_event.as_ref().expect("the published handoff event"),
                );
                assert!(receipt.acknowledged);
                let item = snapshot
                    .items
                    .iter()
                    .find(|item| item.id == receipt.message_id)
                    .unwrap();
                assert_eq!(item.turn_id, None);
                let retry = chat
                    .steer_queued(&receipt.message_id, true, None)
                    .await
                    .unwrap();
                assert_eq!(&retry, receipt);

                let mut preview = serde_json::to_value(&snapshot).unwrap();
                let old_receipt = &mut preview["deliveries"]["follow"];
                old_receipt["state"] = "handed_off".into();
                old_receipt["steer_outcome"] = "accepted_by_agent".into();
                old_receipt
                    .as_object_mut()
                    .unwrap()
                    .remove("native_inbox_accepted");
                let saved =
                    StoredConversation::decode(&serde_json::to_vec(&preview).unwrap()).unwrap();
                assert_eq!(&saved.snapshot.deliveries["follow"], receipt);

                let restored = Conversation::from_snapshot(saved.snapshot);
                assert_eq!(
                    restored.snapshot().deliveries["follow"].state,
                    DeliveryState::Accepted
                );
                assert!(restored.snapshot().deliveries["follow"].native_inbox_accepted);
                assert!(!restored.snapshot().deliveries["follow"].pending());
                assert!(restored.snapshot().queued.is_empty());
            }
            chat.stop().await;
        }
    }

    #[tokio::test]
    async fn given_pi_acp_extension_should_preserve_ownership_and_avoid_ambiguous_replay() {
        for (adapter, reply, outcome) in [
            ("openma-pi-acp", r#""result":{"outcome":"injected"}"#, None),
            (
                "pi-acp",
                r#""result":{"outcome":"promptRequired","reason":"turnEnded"}"#,
                Some(SteerOutcome::Uncertain),
            ),
        ] {
            // given
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("adapter-name"), adapter).unwrap();
            let chat = session(dir.path(), FOLLOW_UP_OPENCODE);
            let (_, mut updates) = chat.subscribe().await;
            let active = submit(&chat, "initial", "original turn").await.unwrap();
            until(&mut updates, |event| {
                matches!(event, Event::TurnAcknowledged { .. })
            })
            .await;

            // when
            let sent = submit_follow_up(&chat, "pi", "native Pi input", &active.turn_id).await;
            std::fs::write(dir.path().join("release-inbox-reply"), reply).unwrap();
            until(&mut updates, |event| {
                matches!(event, Event::Delivery { delivery }
                if delivery.request_id == "pi" && delivery.steer_outcome == outcome
                    && delivery.native_inbox_accepted == outcome.is_none())
            })
            .await;

            // then
            let snapshot = chat.snapshot().await;
            let receipt = &snapshot.deliveries["pi"];
            assert_eq!(receipt.message_id, sent.message_id);
            assert_eq!(receipt.accepted_turn_id, None);
            let wire = outgoing_frames(dir.path());
            assert_eq!(
                wire.iter()
                    .filter(|f| f["method"] == "_session/steering")
                    .count(),
                1
            );
            assert_eq!(
                wire.iter()
                    .filter(|f| f["method"] == "session/prompt")
                    .count(),
                1
            );
            chat.stop().await;
        }
    }

    const FOLLOW_UP_CLAUDE: &str = r#"
result='{"type":"result","subtype":"success","stop_reason":"end_turn","queued_turn_count":0}'
while IFS= read -r frame; do
  case "$frame" in
    *'"initialize"'*)
      id=$(printf '%s\n' "$frame" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{}}}\n' "$id" ;;
    *'"priority":"next"'*)
      uuid=$(printf '%s\n' "$frame" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
      case "$frame" in
        *'"first follow-up"'*) first=$uuid ;;
      esac
      printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$uuid"
      case "$frame" in
        *'"last follow-up"'*)
          if [ -f text-only ]; then
            printf '%s\n' "$result"
          else
            printf '%s\n' '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tool","content":"finished normally","is_error":false}]}}'
          fi
          for id in "$first" "$uuid"; do
            printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$id"
          done
          printf '%s\n' "$result" ;;
      esac ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"claude-session","claude_code_version":"2.1.358","capabilities":["msg_lifecycle_v1","interrupt_send_now_v1","interrupt_cancel_queued_v1"]}'
      if [ -f text-only ]; then
        printf '%s\n' '{"type":"system","subtype":"status","status":"requesting"}'
      else
        printf '%s\n' '{"type":"assistant","message":{"id":"response","content":[{"type":"tool_use","id":"tool","name":"Bash","input":{"command":"echo fixture"}}]}}'
      fi ;;
  esac
done
"#;

    #[tokio::test]
    async fn given_claude_native_batch_should_report_the_receiving_turn_and_preserve_each_id() {
        for text_only in [false, true] {
            // given
            let dir = tempfile::tempdir().unwrap();
            if text_only {
                std::fs::write(dir.path().join("text-only"), "").unwrap();
            }
            let mut launch = fake_launch(dir.path(), FOLLOW_UP_CLAUDE);
            launch.kind = DriverKind::Claude;
            let chat = ChatSession::new(
                "ag-test",
                &dir.path().display().to_string(),
                launch,
                None,
                Some(dir.path().join("conversation.json")),
                Arc::new(|| {}),
            );
            let (_, mut updates) = chat.subscribe().await;
            let original = submit(&chat, "first", "original turn").await.unwrap();
            until(&mut updates, |event| {
                matches!(event, Event::TurnAcknowledged { .. })
            })
            .await;

            // when
            let first = submit_follow_up(&chat, "f1", "first follow-up", &original.turn_id).await;
            let last = submit_follow_up(&chat, "f2", "last follow-up", &original.turn_id).await;
            until(&mut updates, |event| {
                matches!(event, Event::Delivery { delivery }
                if delivery.request_id == "f2" && delivery.state == DeliveryState::Completed)
            })
            .await;

            // then
            let snapshot = chat.snapshot().await;
            assert!(snapshot.queued.is_empty());
            let (outcome, receiving_turn) = if text_only {
                (SteerOutcome::QueuedForNextTurn, first.turn_id.as_str())
            } else {
                (SteerOutcome::JoinedRunningTurn, original.turn_id.as_str())
            };
            for delivered in [&first, &last] {
                let receipt = &snapshot.deliveries[&delivered.request_id];
                assert_eq!(receipt.message_id, delivered.message_id);
                assert_eq!(receipt.turn_id, delivered.turn_id);
                assert_eq!(receipt.effective_turn_id(), receiving_turn);
                assert_eq!(receipt.state, DeliveryState::Completed);
                assert_eq!(receipt.steer_outcome, Some(outcome));
            }
            assert_eq!(
                user_texts(&snapshot),
                ["original turn", "first follow-up", "last follow-up"]
            );
            let outgoing = outgoing_frames(dir.path());
            let sent: Vec<_> = outgoing
                .iter()
                .filter(|frame| frame["type"] == "user")
                .collect();
            assert_eq!(sent.len(), 3);
            assert_eq!(sent[1]["uuid"], first.message_id);
            assert_eq!(sent[2]["uuid"], last.message_id);
            assert_eq!(sent[1]["priority"], "next");
            assert_eq!(sent[2]["priority"], "next");
            assert_eq!(snapshot.deliveries["first"].state, DeliveryState::Completed);
            chat.stop().await;
        }
    }

    /// Claude whose turns end by what the messages say: "alone" ends its own
    /// turn, "last" starts everything offered to the turn and ends it, and
    /// the first turn ends when the test makes `go`.
    const HELD_CLAUDE: &str = r#"
caps='"msg_lifecycle_v1","interrupt_send_now_v1","interrupt_cancel_queued_v1"'
version=2.1.358
[ ! -f old-version ] || version=2.1.331
result='{"type":"result","subtype":"success","stop_reason":"end_turn"}'
working='{"type":"system","subtype":"status","status":"requesting"}'
offered=
start_offered() {
  for id in $offered; do
    printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$id"
  done
  offered=
}
while IFS= read -r frame; do
  uuid=${frame#*\"uuid\":\"}; uuid=${uuid%%\"*}
  id=${frame#*\"request_id\":\"}; id=${id%%\"*}
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{}}}\n' "$id" ;;
    *'"subtype":"interrupt"'*)
      if [ ! -f ignore-interrupt ]; then
        printf '%s\n' '{"type":"result","subtype":"error_during_execution","is_error":true}'
        start_offered
        printf '%s\n' "$working" "$result"
      fi ;;
    *'"priority":"next"'*)
      offered="$offered $uuid"
      printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$uuid"
      case "$frame" in
        *last*) start_offered; printf '%s\n' "$result" ;;
      esac ;;
    *'"priority":"now"'*)
      printf '%s\n' "$result"
      printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$uuid"
      printf '%s\n' "$working"; sleep 0.2; printf '%s\n' "$working" "$result" ;;
    *'"type":"user"'*)
      printf '{"type":"system","subtype":"init","session_id":"claude-session","claude_code_version":"%s","capabilities":[%s]}\n' "$version" "$caps"
      case "$frame" in *asks*) ;; *) printf '%s\n' "$working" ;; esac
      case "$frame" in
        *asks*) printf '%s\n' '{"type":"control_request","request_id":"ask","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"tool","input":{"command":"echo fixture"}}}' ;;
        *first*) while [ ! -f go ]; do sleep 0.02; done; printf '%s\n' "$result" ;;
        *alone*|*/compact*) sleep 0.2; printf '%s\n' "$working" "$result" ;;
      esac ;;
  esac
done
"#;

    fn held_claude(dir: &Path) -> Arc<ChatSession> {
        let mut launch = fake_launch(dir, HELD_CLAUDE);
        launch.kind = DriverKind::Claude;
        ChatSession::new(
            "ag-test",
            &dir.display().to_string(),
            launch,
            None,
            Some(dir.join("conversation.json")),
            Arc::new(|| {}),
        )
    }

    /// A plain send the running turn did not take: it names an older one.
    /// Its request ID is its first word.
    async fn submit_held(chat: &Arc<ChatSession>, text: &str) -> Delivery {
        let held = submit_follow_up(
            chat,
            text.trim_start_matches('/').split(' ').next().unwrap(),
            text,
            "an-older-turn",
        )
        .await;
        assert_eq!(held.state, DeliveryState::Queued, "{text}");
        held
    }

    async fn acknowledged(updates: &mut broadcast::Receiver<Update>) {
        until(updates, |event| {
            matches!(event, Event::TurnAcknowledged { .. })
        })
        .await;
    }

    async fn completed(updates: &mut broadcast::Receiver<Update>, id: &str) {
        until(updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == id && delivery.state == DeliveryState::Completed)
        })
        .await;
    }

    /// Every message written to the agent, with "+" on one offered to a
    /// running turn and "!" on one that interrupts it.
    fn written(dir: &Path) -> Vec<String> {
        outgoing_frames(dir)
            .iter()
            .filter(|frame| frame["type"] == "user")
            .map(|frame| {
                let text = frame["message"]["content"][0]["text"].as_str().unwrap();
                match frame["priority"].as_str() {
                    Some("next") => format!("+{text}"),
                    Some("now") => format!("!{text}"),
                    _ => text.to_owned(),
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn given_held_plain_sends_should_go_in_together_and_everything_else_alone_in_order() {
        // given: a trigger's turn, with work of every kind held behind it
        let dir = tempfile::tempdir().unwrap();
        let chat = held_claude(dir.path());
        let (_, mut updates) = chat.subscribe().await;
        let idle = TriggerView::of(&*chat.inner.lock().await);
        let first = UserMessage {
            text: "first".into(),
            ..Default::default()
        };
        chat.submit_tracked(
            "first",
            "first".into(),
            first,
            SubmitMode::Trigger { idle: &idle },
        )
        .await
        .unwrap();
        acknowledged(&mut updates).await;
        let p1 = submit_held(&chat, "p1").await;
        let p2 = submit_held(&chat, "p2 last").await;
        submit(&chat, "q", "q alone").await.unwrap();
        submit_held(&chat, "p3").await;
        submit_held(&chat, "p4").await;
        submit_held(&chat, "p5 last").await;
        submit_held(&chat, "/slash alone").await;
        submit_held(&chat, "p6 alone").await;

        // when
        std::fs::write(dir.path().join("go"), "").unwrap();
        completed(&mut updates, "p6").await;

        // then
        assert_eq!(
            written(dir.path()),
            [
                "first",
                "p1",
                "+p2 last",
                "q alone",
                "p3",
                "+p4",
                "+p5 last",
                "/slash alone",
                "p6 alone"
            ]
        );
        let snapshot = chat.snapshot().await;
        assert!(snapshot.queued.is_empty());
        let receipt = &snapshot.deliveries["p2"];
        assert_eq!(receipt.message_id, p2.message_id);
        assert_eq!(receipt.effective_turn_id(), p1.turn_id);
        assert_eq!(receipt.steer_outcome, Some(SteerOutcome::JoinedRunningTurn));
        assert!(
            snapshot
                .deliveries
                .values()
                .all(|delivery| delivery.state == DeliveryState::Completed)
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_compaction_or_a_steered_turn_should_not_offer_held_sends_to_it() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = held_claude(dir.path());
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        submit_held(&chat, "p1").await;
        submit_held(&chat, "p2 last").await;

        // when: a steer takes the running turn's place
        std::fs::write(dir.path().join("go"), "").unwrap();
        submit_steer(&chat, "steer", "steered").await;
        completed(&mut updates, "p2").await;

        // then
        let order = written(dir.path());
        let at = |text: &str| order.iter().position(|sent| sent == text).unwrap();
        assert_eq!(order.len(), 4, "{order:?}");
        assert_eq!(at("+p2 last"), at("p1") + 1, "{order:?}");

        // when: a plain send is held behind a compaction
        chat.compact().await.unwrap();
        submit_held(&chat, "p3 alone").await;
        completed(&mut updates, "p3").await;

        // then
        assert_eq!(written(dir.path())[4..], ["/compact", "p3 alone"]);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_permission_request_should_hold_the_rest_until_it_is_answered() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = held_claude(dir.path());
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        submit_held(&chat, "p1 asks").await;
        let removed = submit_held(&chat, "p2").await;
        submit_held(&chat, "p3 last").await;
        std::fs::write(dir.path().join("go"), "").unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::Request { request } if request.status == RequestStatus::Pending)
        })
        .await;
        assert_eq!(written(dir.path()), ["first", "p1 asks"]);

        // when: one is cancelled while it waits, then the request is answered
        chat.unqueue(&removed.message_id).await.unwrap();
        let request = chat.snapshot().await.requests[0].id.clone();
        let allow = Decision {
            option_id: Some("allow".into()),
            ..Default::default()
        };
        chat.respond(&request, &allow).await.unwrap();
        completed(&mut updates, "p3").await;

        // then
        assert_eq!(written(dir.path()), ["first", "p1 asks", "+p3 last"]);
        assert_eq!(
            chat.snapshot().await.deliveries["p2"].state,
            DeliveryState::Withdrawn
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_claude_without_follow_up_should_give_each_held_send_its_own_turn() {
        // given
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("old-version"), "").unwrap();
        let chat = held_claude(dir.path());
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        for text in ["p1 alone", "p2 alone", "p3 alone"] {
            submit_held(&chat, text).await;
        }

        // when
        std::fs::write(dir.path().join("go"), "").unwrap();
        completed(&mut updates, "p3").await;

        // then
        assert_eq!(
            written(dir.path()),
            ["first", "p1 alone", "p2 alone", "p3 alone"]
        );
        chat.stop().await;
    }

    /// Two plain sends offered to the turn an earlier one started, with a
    /// `--queue` message behind them.
    async fn offered_to_a_turn(dir: &Path) -> (Arc<ChatSession>, broadcast::Receiver<Update>) {
        let chat = held_claude(dir);
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        for text in ["p1", "p2", "p3"] {
            submit_held(&chat, text).await;
        }
        submit(&chat, "q", "q alone").await.unwrap();
        std::fs::write(dir.join("go"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let inner = chat.inner.lock().await;
                if inner.process.as_ref().is_some_and(|process| {
                    ["p2", "p3"].iter().all(|id| {
                        let delivery = &inner.conversation.snapshot().deliveries[*id];
                        process.driver.follow_up_queued(&delivery.message_id)
                    })
                }) {
                    return;
                }
                drop(inner);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        (chat, updates)
    }

    #[tokio::test]
    async fn given_a_stop_while_held_sends_were_offered_should_run_each_once_in_the_next_turn() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates) = offered_to_a_turn(dir.path()).await;

        // when: Claude ends the turn and starts what it had queued
        chat.interrupt().await.unwrap();
        completed(&mut updates, "q").await;

        // then
        assert_eq!(
            written(dir.path()),
            ["first", "p1", "+p2", "+p3", "q alone"]
        );
        let snapshot = chat.snapshot().await;
        assert_eq!(
            user_texts(&snapshot),
            ["first", "p1", "p2", "p3", "q alone"]
        );
        for id in ["p2", "p3"] {
            let receipt = &snapshot.deliveries[id];
            assert_eq!(receipt.state, DeliveryState::Completed, "{id}");
            assert_eq!(
                receipt.effective_turn_id(),
                snapshot.deliveries["p2"].turn_id
            );
        }
        assert!(snapshot.queued.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_forced_stop_should_send_again_what_claude_queued_and_never_began() {
        // given: a Claude that does not answer a stop, so its process is ended
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ignore-interrupt"), "").unwrap();
        let (chat, mut updates) = offered_to_a_turn(dir.path()).await;

        // when: its two sends go to the next process, ahead of the one behind
        chat.interrupt().await.unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "p2" && delivery.state == DeliveryState::Accepted)
        })
        .await;
        until_true(|| written(dir.path()).len() == 6).await;

        // then
        assert_eq!(
            written(dir.path()),
            ["first", "p1", "+p2", "+p3", "p2", "+p3"]
        );
        let snapshot = chat.snapshot().await;
        assert_eq!(user_texts(&snapshot), ["first", "p1", "p2"]);
        assert_eq!(snapshot.deliveries["q"].state, DeliveryState::Queued);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_restart_with_held_plain_sends_should_still_send_them_together() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = held_claude(dir.path());
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        submit_held(&chat, "p1").await;
        submit_held(&chat, "p2 last").await;
        chat.stop().await;
        let saved = std::fs::read(dir.path().join("conversation.json")).unwrap();
        let next = tempfile::tempdir().unwrap();

        // when
        let restored = ChatSession::from_store(
            "ag-test",
            &dir.path().display().to_string(),
            chat.launch.clone(),
            Some(serde_json::from_slice(&saved).unwrap()),
            Some(next.path().join("conversation.json")),
            Arc::new(|| {}),
            None,
        );
        let (_, mut updates) = restored.subscribe().await;
        restored.resume_queue().await;
        completed(&mut updates, "p2").await;

        // then
        assert_eq!(written(next.path()), ["p1", "+p2 last"]);
        restored.stop().await;
    }

    #[tokio::test]
    async fn given_a_turn_that_refuses_a_held_send_should_not_be_offered_another() {
        // given: a Codex that refuses all input to a running turn, and says
        // more before it ends the turn
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -En 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$frame" in
    *'"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"thread"},"model":"test"}}\n' "$id" ;;
    *'"turn/start"'*)
      turn=$id
      printf '{"id":%s,"result":{"turn":{"id":"native-%s"}}}\n' "$id" "$turn"
      printf '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"native-%s"}}}\n' "$turn"
      case "$frame" in
        *first*) while [ ! -f go ]; do sleep 0.02; done ;;
        *last*) ;;
        *) continue ;;
      esac
      printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"native-%s","status":"completed"}}}\n' "$turn" ;;
    *'"turn/steer"'*)
      printf '{"id":%s,"error":{"message":"this turn takes no input"}}\n' "$id"
      printf '{"method":"item/completed","params":{"threadId":"thread","turnId":"native-%s","item":{"type":"commandExecution","id":"tool-%s","command":"echo fixture","status":"completed"}}}\n' "$turn" "$turn"
      sleep 0.2
      printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"native-%s","status":"completed"}}}\n' "$turn" ;;
    *) [ -z "$id" ] || printf '{"id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Codex;
        let chat = ChatSession::new(
            "ag-test",
            &dir.path().display().to_string(),
            launch,
            None,
            Some(dir.path().join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        for text in ["p1", "p2", "p3 last"] {
            submit_held(&chat, text).await;
        }

        // when
        std::fs::write(dir.path().join("go"), "").unwrap();
        completed(&mut updates, "p3").await;

        // then: each turn was offered the next one once
        let methods: Vec<_> = outgoing_frames(dir.path())
            .iter()
            .filter_map(|frame| frame["method"].as_str().map(str::to_owned))
            .filter(|method| method.starts_with("turn/"))
            .collect();
        assert_eq!(
            methods,
            [
                "turn/start",
                "turn/start",
                "turn/steer",
                "turn/start",
                "turn/steer",
                "turn/start"
            ]
        );
        let snapshot = chat.snapshot().await;
        assert_eq!(user_texts(&snapshot), ["first", "p1", "p2", "p3 last"]);
        assert!(
            snapshot
                .deliveries
                .values()
                .all(|delivery| delivery.state == DeliveryState::Completed)
        );
        chat.stop().await;
    }

    /// Claude that queues a steer while a tool runs, and begins it when the
    /// test makes `tool-ended`. How it takes being stopped is up to `on-stop`.
    const BUSY_CLAUDE: &str = r#"
[ ! -f on-stop ] || . ./on-stop
result='{"type":"result","subtype":"success","stop_reason":"end_turn"}'
while IFS= read -r frame; do
  uuid=${frame#*\"uuid\":\"}; uuid=${uuid%%\"*}
  id=${frame#*\"request_id\":\"}; id=${id%%\"*}
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{}}}\n' "$id" ;;
    *'"priority":"now"'*)
      printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$uuid"
      if [ -f idle ]; then printf '%s\n' "$result"; fi
      while [ ! -f tool-ended ]; do [ ! -f leave ] || exit 9; sleep 0.02; done
      printf '%s\n' '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_tools"}'
      printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$uuid"
      printf '%s\n' '{"type":"system","subtype":"status","status":"requesting"}' "$result" ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"claude-session","claude_code_version":"2.1.358","capabilities":["msg_lifecycle_v1","interrupt_send_now_v1","interrupt_cancel_queued_v1"]}'
      printf '%s\n' '{"type":"assistant","message":{"id":"response","content":[{"type":"tool_use","id":"tool","name":"Bash","input":{"command":"echo fixture"}}]}}'
      case "$frame" in *first*) ;; *) printf '%s\n' "$result" ;; esac ;;
  esac
done
"#;

    /// A chat whose Claude has queued the steer "s1" and is in a tool call.
    async fn steered_in_a_tool(dir: &Path) -> (Arc<ChatSession>, broadcast::Receiver<Update>, u64) {
        let mut launch = fake_launch(dir, BUSY_CLAUDE);
        launch.kind = DriverKind::Claude;
        let chat = ChatSession::new(
            "ag-test",
            &dir.display().to_string(),
            launch,
            None,
            Some(dir.join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first").await.unwrap();
        acknowledged(&mut updates).await;
        let steer = submit_steer(&chat, "s1", "s1").await;
        assert_eq!(steer.steer_outcome, Some(SteerOutcome::Pending));
        let queued = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let inner = chat.inner.lock().await;
                if (inner.process.as_ref()).is_some_and(|p| p.never_began(&steer.message_id)) {
                    return inner.generation;
                }
                drop(inner);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let generation = queued.await.unwrap();
        (chat, updates, generation)
    }

    #[tokio::test]
    async fn given_a_steer_queued_behind_a_long_tool_should_wait_and_stop_nothing() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates, generation) = steered_in_a_tool(dir.path()).await;
        let pid = chat.pid().await;

        // when: its time is up, again and again, with nothing heard for long
        for _ in 0..3 {
            let mut inner = chat.inner.lock().await;
            inner.last_activity = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
            drop(inner);
            assert!(chat.resolve_expired_steer(generation, "s1").await);
        }

        // then
        assert_eq!(chat.pid().await, pid);
        let waiting = chat.snapshot().await;
        assert!(waiting.is_running());
        assert_eq!(waiting.deliveries["s1"].state, DeliveryState::Starting);
        std::fs::write(dir.path().join("tool-ended"), "").unwrap();
        completed(&mut updates, "s1").await;
        assert!(!chat.resolve_expired_steer(generation, "s1").await);
        assert_eq!(written(dir.path()), ["first", "!s1"]);
        // The turn it cut off didn't fail.
        let cut_off = &chat.snapshot().await.deliveries["first"];
        assert_eq!(cut_off.state, DeliveryState::Interrupted);
        assert_eq!(cut_off.error, None);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_second_steer_while_the_first_is_queued_should_run_each_once_in_order() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates, generation) = steered_in_a_tool(dir.path()).await;

        // when
        let second = submit_steer(&chat, "s2", "s2").await;
        assert_eq!(second.state, DeliveryState::Queued);
        assert!(chat.resolve_expired_steer(generation, "s1").await);
        std::fs::write(dir.path().join("tool-ended"), "").unwrap();
        completed(&mut updates, "s2").await;

        // then
        assert_eq!(written(dir.path()), ["first", "!s1", "s2"]);
        let snapshot = chat.snapshot().await;
        assert_eq!(user_texts(&snapshot), ["first", "s1", "s2"]);
        assert_eq!(snapshot.deliveries["s1"].state, DeliveryState::Completed);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_stop_after_claude_queued_a_steer_should_hold_it_again_in_its_place() {
        // given: one behind it
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, _) = steered_in_a_tool(dir.path()).await;
        submit(&chat, "behind", "behind").await.unwrap();

        // when
        chat.stop_for_shutdown().await;
        chat.flush(Duration::from_secs(2)).await;

        // then: it is saved like what was never handed over
        let snapshot = chat.snapshot().await;
        let held: Vec<_> = snapshot
            .queued
            .iter()
            .map(|entry| (entry.text.as_str(), entry.state))
            .collect();
        assert_eq!(
            held,
            [("s1", QueueState::Held), ("behind", QueueState::Held)]
        );
        assert_eq!(snapshot.deliveries["s1"].state, DeliveryState::Queued);
        assert_eq!(
            snapshot.deliveries["first"].state,
            DeliveryState::Interrupted
        );

        // when
        let saved = std::fs::read(dir.path().join("conversation.json")).unwrap();
        let next = tempfile::tempdir().unwrap();
        let restored = ChatSession::from_store(
            "ag-test",
            &dir.path().display().to_string(),
            chat.launch.clone(),
            Some(serde_json::from_slice(&saved).unwrap()),
            Some(next.path().join("conversation.json")),
            Arc::new(|| {}),
            None,
        );
        let (_, mut updates) = restored.subscribe().await;
        restored.resume_queue().await;
        completed(&mut updates, "behind").await;

        // then
        assert_eq!(written(dir.path()), ["first", "!s1"]);
        assert_eq!(written(next.path()), ["s1", "behind"]);
        restored.stop().await;
    }

    /// What Claude writes of the message "s1", as printf's format, only once
    /// it is asked to exit.
    fn says_on_stop(dir: &Path, format: &str) {
        let format = format.replace('"', r#"\""#);
        let trap = format!(r#"trap 'printf "{format}" "$uuid"; exit 0' TERM"#);
        std::fs::write(dir.join("on-stop"), trap).unwrap();
    }

    #[tokio::test]
    async fn given_claude_may_have_begun_a_steer_as_it_is_stopped_should_never_send_it_again() {
        // given: it begins it, and the end can cut off the line that says so
        for said in [
            r#"{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n"#,
            r#"{"type":"command_lifecycle","command_uuid":"%s","state":"star"#,
            r#"{"type":"command_life"#,
            r#"warning: {"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            says_on_stop(dir.path(), said);
            let (chat, mut updates, _) = steered_in_a_tool(dir.path()).await;

            // when
            chat.stop().await;
            std::fs::remove_file(dir.path().join("on-stop")).unwrap();
            submit(&chat, "next", "next").await.unwrap();
            completed(&mut updates, "next").await;

            // then
            assert_eq!(written(dir.path()), ["first", "!s1", "next"], "{said}");
            let snapshot = chat.snapshot().await;
            let steer = &snapshot.deliveries["s1"];
            assert_eq!(steer.state, DeliveryState::Uncertain, "{said}");
            let notice = format!("steer-uncertain:{}", steer.message_id);
            assert!(snapshot.items.iter().any(|item| item.id == notice));
            chat.stop().await;
        }
    }

    #[tokio::test]
    async fn given_claude_drops_a_queued_steer_as_it_is_stopped_should_hold_it_again() {
        for state in ["discarded", "cancelled"] {
            // given
            let dir = tempfile::tempdir().unwrap();
            let said = r#"{"type":"command_lifecycle","command_uuid":"%s","state":"STATE"}\n"#;
            says_on_stop(dir.path(), &said.replace("STATE", state));
            let (chat, _, _) = steered_in_a_tool(dir.path()).await;

            // when
            chat.stop_for_shutdown().await;

            // then
            let snapshot = chat.snapshot().await;
            assert_eq!(snapshot.deliveries["s1"].state, DeliveryState::Queued);
            let queued = &snapshot.queued;
            assert_eq!(queued.len(), 1, "{state}");
            assert_eq!(
                (queued[0].text.as_str(), queued[0].state),
                ("s1", QueueState::Held)
            );
        }
    }

    /// Claude leaves by itself, and says as it goes that it drops the steer,
    /// just as an answer turns out not to have reached it.
    #[tokio::test]
    async fn given_claude_leaves_with_a_queued_steer_as_an_answer_is_lost_should_send_it_again() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let said =
            r#"{\"type\":\"command_lifecycle\",\"command_uuid\":\"%s\",\"state\":\"discarded\"}\n"#;
        let trap = format!(r#"trap 'printf "{said}" "$uuid"; touch left' EXIT"#);
        std::fs::write(dir.path().join("on-stop"), trap).unwrap();
        let (chat, mut updates, generation) = steered_in_a_tool(dir.path()).await;

        // when: the lost answer is settled first, then what Claude said last
        let inner = chat.inner.lock().await;
        let lost = tokio::spawn({
            let chat = Arc::clone(&chat);
            async move {
                chat.undeliverable("perm-1", None, generation, Vec::new(), Vec::new())
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::fs::write(dir.path().join("leave"), "").unwrap();
        until_true(|| dir.path().join("left").exists()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        for file in ["on-stop", "leave"] {
            std::fs::remove_file(dir.path().join(file)).unwrap();
        }
        drop(inner);

        // then
        let lost = lost.await.unwrap();
        assert!(matches!(lost, Err(ChatError::NotDelivered)), "{lost:?}");
        completed(&mut updates, "s1").await;
        assert_eq!(written(dir.path()), ["first", "!s1", "s1"]);
        assert!(chat.snapshot().await.queued.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_queued_steer_that_was_taken_back_should_not_be_sent_again() {
        // given: Claude hasn't answered yet that it dropped it
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates, _) = steered_in_a_tool(dir.path()).await;
        let id = chat.snapshot().await.queued[0].id.clone();
        chat.unqueue(&id).await.unwrap();

        // when
        chat.stop().await;
        submit(&chat, "next", "next").await.unwrap();
        completed(&mut updates, "next").await;

        // then
        assert_eq!(written(dir.path()), ["first", "!s1", "next"]);
        assert!(chat.snapshot().await.queued.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_message_during_a_stop_should_send_it_once_the_process_is_gone() {
        // given: Claude takes a while to exit, and nobody waits for that
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("on-stop"),
            "trap 'touch asked; sleep 0.5; exit 0' TERM",
        )
        .unwrap();
        let (chat, mut updates, _) = steered_in_a_tool(dir.path()).await;
        let stopping = tokio::spawn({
            let chat = Arc::clone(&chat);
            async move { chat.stop().await }
        });
        until_true(|| dir.path().join("asked").exists()).await;
        std::fs::remove_file(dir.path().join("on-stop")).unwrap();

        // when
        let sent = submit(&chat, "next", "next").await.unwrap();
        assert_eq!(sent.state, DeliveryState::Queued);

        // then: what Claude had queued goes first, and each of them once
        completed(&mut updates, "next").await;
        stopping.await.unwrap();
        let written = written(dir.path());
        assert_eq!(written, ["first", "!s1", "s1", "next"]);
        assert!(chat.snapshot().await.queued.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_only_a_triggers_message_after_a_stop_should_not_start_a_changed_program() {
        for (source, starts) in [
            (SenderSource::Trigger, false),
            (SenderSource::ManagedAgent, true),
        ] {
            // given: the project changed the program since it last ran
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("agent.sh");
            std::fs::write(&script, FAKE_ACP).unwrap();
            let mut launch = fake_launch(dir.path(), "");
            launch.command = "/bin/sh".into();
            launch.args = vec![script.display().to_string()];
            launch.project_program = true;
            let chat = ChatSession::new(
                "ag-test",
                "/project",
                launch,
                None,
                Some(dir.path().join("conversation.json")),
                Arc::new(|| {}),
            );
            let (_, mut updates) = chat.subscribe().await;
            chat.send("list the files").await.unwrap();
            until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
            chat.stop().await;
            std::fs::write(&script, format!("# changed\n{FAKE_ACP}")).unwrap();

            // when: a message was taken while it was being stopped
            {
                let mut inner = chat.inner.lock().await;
                inner
                    .queue
                    .push_back(QueuedEntry::new(Work::Message(UserMessage {
                        text: "due".into(),
                        sender: Some(pu_core::conversation::Sender::from_source(source)),
                        ..Default::default()
                    })));
                inner.dispatch_queue = true;
            }
            chat.send_what_came_during_a_stop().await;

            // then
            assert_eq!(chat.pid().await.is_some(), starts, "{source:?}");
            let said = chat.snapshot().await.items.into_iter().any(|item| {
                matches!(item.body, ItemBody::Notice { text, .. } if text == PROGRAM_CHANGED)
            });
            assert_eq!(said, !starts);
            chat.stop().await;
        }
    }

    #[tokio::test]
    async fn given_claude_exits_after_it_queued_a_steer_should_say_that_it_was_not_sent() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, mut updates, _) = steered_in_a_tool(dir.path()).await;

        // when: like all that waits when an agent exits by itself
        std::fs::write(dir.path().join("leave"), "").unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == "s1" && delivery.state == DeliveryState::Failed)
        })
        .await;

        // then
        let snapshot = chat.snapshot().await;
        let error = snapshot.deliveries["s1"].error.as_deref();
        assert_eq!(error, Some("The agent exited before it could be sent."));
        std::fs::remove_file(dir.path().join("leave")).unwrap();
        submit(&chat, "next", "next").await.unwrap();
        completed(&mut updates, "next").await;
        assert_eq!(written(dir.path()), ["first", "!s1", "next"]);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_claude_leaves_a_queued_steer_lying_should_send_it_to_a_new_process() {
        // given: its turn is over, and it doesn't begin the steer
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("idle"), "").unwrap();
        let (chat, mut updates, generation) = steered_in_a_tool(dir.path()).await;
        until_idle(&chat).await;
        assert!(chat.resolve_expired_steer(generation, "s1").await);

        // when
        chat.inner.lock().await.last_activity =
            Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        assert!(!chat.resolve_expired_steer(generation, "s1").await);
        completed(&mut updates, "s1").await;

        // then
        assert_eq!(written(dir.path()), ["first", "!s1", "s1"]);
        assert_eq!(user_texts(&chat.snapshot().await), ["first", "s1"]);
        chat.stop().await;
    }

    /// Until no turn runs, whatever is still queued.
    async fn until_idle(chat: &Arc<ChatSession>) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while chat.snapshot().await.is_running() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn given_claude_loses_a_lifecycle_reply_should_resume_only_held_messages() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r frame; do
  id=$(printf '%s\n' "$frame" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{}}}\n' "$id" ;;
    *'"priority":"now"'*)
      touch handed-without-reply ;;
    *'"type":"user"'*)
      echo '{"type":"system","subtype":"init","session_id":"claude-session","capabilities":["interrupt_send_now_v1","interrupt_cancel_queued_v1"]}'
      echo '{"type":"stream_event","event":{"type":"message_start","message":{"id":"response"}}}'
      case "$frame" in
        *'"first turn"'*) ;;
        *) echo '{"type":"result","subtype":"success","is_error":false}' ;;
      esac ;;
  esac
done
"#;
        let mut launch = fake_launch(dir.path(), script);
        launch.kind = DriverKind::Claude;
        let chat = ChatSession::new(
            "ag-test",
            &dir.path().display().to_string(),
            launch,
            None,
            Some(dir.path().join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        submit(&chat, "first", "first turn").await.unwrap();
        until(&mut updates, |event| {
            matches!(event, Event::TurnAcknowledged { .. })
        })
        .await;
        let held = submit(&chat, "held", "held message").await.unwrap();
        let steering = submit_steer(&chat, "steer", "steered message").await;
        assert_eq!(steering.steer_outcome, Some(SteerOutcome::Pending));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dir.path().join("handed-without-reply").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let generation = chat.inner.lock().await.generation;
        chat.resolve_expired_steer(generation, "steer").await;
        until(&mut updates, |event| {
            matches!(event, Event::Delivery { delivery }
            if delivery.request_id == held.request_id && delivery.state == DeliveryState::Completed)
        })
        .await;
        let snapshot = chat.snapshot().await;
        assert_eq!(
            snapshot.deliveries["steer"].steer_outcome,
            Some(SteerOutcome::Uncertain)
        );
        assert_eq!(snapshot.deliveries["steer"].message_id, steering.message_id);
        assert!(!user_texts(&snapshot).contains(&"steered message".to_owned()));
        let frames = outgoing_frames(dir.path());
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame["priority"] == "now")
                .count(),
            1
        );
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame["type"] == "user")
                .count(),
            3
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_controls_the_agent_does_not_report_should_refuse_them_and_change_nothing() {
        // given: the stand-in ACP agent takes no images and cannot steer
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        chat.send("slow one").await.unwrap();
        chat.send("two").await.unwrap();
        let queued = chat.snapshot().await.queued[0].id.clone();

        // when
        let steer = chat.steer(&queued).await;
        let image = chat
            .send_message(UserMessage {
                text: "look".into(),
                attachments: vec![pu_core::conversation::Attachment {
                    path: "/tmp/shot.png".into(),
                    mime: "image/png".into(),
                }],
                ..Default::default()
            })
            .await;
        let compact = chat.compact().await;

        // then
        assert!(matches!(steer, Err(ChatError::Unsupported(_))), "{steer:?}");
        assert!(matches!(image, Err(ChatError::Unsupported(_))), "{image:?}");
        assert!(
            matches!(compact, Err(ChatError::Unsupported(_))),
            "{compact:?}"
        );
        assert_eq!(chat.snapshot().await.queued.len(), 1);
    }

    #[tokio::test]
    async fn given_a_saved_claude_snapshot_should_require_a_new_handshake_for_steer() {
        let dir = tempfile::tempdir().unwrap();
        let mut launch = session(dir.path(), FAKE_ACP_TURNS).launch.clone();
        launch.kind = DriverKind::Claude;
        let make = |stored| {
            ChatSession::new(
                "ag-test",
                "/project",
                launch.clone(),
                stored,
                None,
                Arc::new(|| {}),
            )
        };
        let mut saved = make(None).snapshot().await;
        saved.capabilities.steer = true;

        let restored = make(Some(saved));

        assert!(!restored.snapshot().await.capabilities.steer);
    }

    #[tokio::test]
    async fn given_a_failed_turn_should_retry_its_message_as_a_new_turn() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("please fail").await.unwrap();
        until(&mut updates, turns_ended(1)).await;
        let failed = chat.snapshot().await.turn.unwrap();
        assert_eq!(failed.status, TurnStatus::Failed);

        // when
        let turn_id = chat.retry().await.unwrap();
        until(&mut updates, turns_ended(1)).await;

        // then: the same message ran again, in a turn of its own
        let done = chat.snapshot().await;
        assert_ne!(turn_id, failed.id);
        assert_eq!(user_texts(&done), ["please fail", "please fail"]);
    }

    #[tokio::test]
    async fn given_a_completed_or_missing_turn_should_refuse_a_retry() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;

        // when
        let before = chat.retry().await;
        chat.send("hello").await.unwrap();
        until(&mut updates, turns_ended(1)).await;
        let after = chat.retry().await;

        // then
        assert!(
            matches!(before, Err(ChatError::InvalidState(_))),
            "{before:?}"
        );
        assert!(
            matches!(after, Err(ChatError::InvalidState(_))),
            "{after:?}"
        );
    }

    #[tokio::test]
    async fn given_a_queued_message_with_parts_should_save_the_complete_input_and_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.json");
        let launch = session(dir.path(), FAKE_ACP_TURNS).launch.clone();
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            launch,
            None,
            Some(path.clone()),
            Arc::new(|| {}),
        );
        let entry = QueuedEntry::new(Work::Message(UserMessage {
            sender: None,
            text: "check this".into(),
            attachments: vec![pu_core::conversation::Attachment {
                path: "/project/screenshot.png".into(),
                mime: "image/png".into(),
            }],
            mentions: vec![pu_core::conversation::Mention {
                path: "src/main.rs".into(),
            }],
        }));
        let ids = entry.ids.clone();
        {
            let mut inner = chat.inner.lock().await;
            let message = entry.shown_as(QueueState::Held);
            inner.queue.push_back(entry);
            chat.run(&mut inner, vec![Effect::event(Event::Queued { message })]);
        }

        chat.flush(Duration::from_secs(2)).await;
        let saved = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let reopened = ChatSession::from_store(
            "ag-test",
            "/project",
            chat.launch.clone(),
            Some(saved),
            None,
            Arc::new(|| {}),
            None,
        );
        let inner = reopened.inner.lock().await;
        let entry = inner.queue.front().expect("the saved message");

        assert_eq!(entry.ids, ids);
        let Work::Message(message) = &entry.work else {
            panic!("expected a message")
        };
        assert_eq!(message.attachments[0].path, "/project/screenshot.png");
        assert_eq!(message.mentions[0].path, "src/main.rs");
    }

    #[tokio::test]
    async fn given_a_saved_queue_should_restore_held_messages_and_send_them_in_order() {
        // given: a conversation saved with two held messages and one the
        // agent's own queue held when its process went
        let dir = tempfile::tempdir().unwrap();
        let first = session(dir.path(), FAKE_ACP_TURNS);
        let mut saved = first.snapshot().await;
        drop(first);
        saved.queued = vec![
            QueuedMessage {
                sender: None,
                id: "q1".into(),
                text: "first".into(),
                state: QueueState::Held,
            },
            QueuedMessage {
                sender: None,
                id: "q2".into(),
                text: "gone".into(),
                state: QueueState::HandedOver,
            },
            QueuedMessage {
                sender: None,
                id: "q3".into(),
                text: "second".into(),
                state: QueueState::Held,
            },
        ];
        let launch = session(dir.path(), FAKE_ACP_TURNS).launch.clone();
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            launch,
            Some(saved),
            None,
            Arc::new(|| {}),
        );
        let (restored, mut updates) = chat.subscribe().await;

        // when
        chat.resume_queue().await;
        until(&mut updates, turns_ended(2)).await;

        // then
        assert_eq!(
            restored
                .queued
                .iter()
                .map(|q| q.id.as_str())
                .collect::<Vec<_>>(),
            ["q1", "q3"]
        );
        let done = chat.snapshot().await;
        assert_eq!(user_texts(&done), ["first", "second"]);
        assert!(done.queued.is_empty());
    }

    #[tokio::test]
    async fn given_an_agent_that_exits_with_messages_queued_should_fail_and_remove_each() {
        // given: an agent that dies on its first prompt
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1}}" ;;
    *'"session/new"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"s\"}}" ;;
    *'"session/prompt"'*) sleep 1; exit 3 ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("doomed").await.unwrap();
        chat.send("waiting").await.unwrap();

        // when
        until(&mut updates, |e| matches!(e, Event::Unqueued { .. })).await;

        // then
        let done = chat.snapshot().await;
        assert!(done.queued.is_empty());
        assert!(done.items.iter().any(|item| matches!(
            &item.body,
            ItemBody::Notice { text, .. } if text.contains("waiting") && text.contains("exited")
        )));
        assert!(!user_texts(&done).contains(&"waiting".to_owned()));
    }

    #[tokio::test]
    async fn given_a_live_agent_should_run_a_turn_through_an_approval_to_completion() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("list the files").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } if request.status == RequestStatus::Pending => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        let decision = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        chat.respond(&request_id, &decision).await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;

        // then
        let s = chat.snapshot().await;
        assert_eq!(s.turn.unwrap().status, TurnStatus::Completed);
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_fake"));
        assert!(matches!(
            &s.items[1].body,
            ItemBody::Command { command, output, .. } if command == "ls" && output == "a.txt"
        ));
        assert!(matches!(
            &s.items[2].body,
            ItemBody::AssistantMessage { text } if text == "all done"
        ));
        assert!(s.requests.is_empty());
    }

    #[tokio::test]
    async fn given_an_answer_delivered_once_should_refuse_a_second_answer_and_send_only_one() {
        // given: the stand-in agent records every answer it reads (VIS-G)
        let dir = tempfile::tempdir().unwrap();
        let answers = dir.path().join("answers");
        let script = FAKE_ACP.replace(
            "    *'\"perm-1\"'*)\n",
            &format!(
                "    *'\"perm-1\"'*)\n      printf '%s\\n' \"$line\" >> '{}'\n",
                answers.display()
            ),
        );
        let chat = session(dir.path(), &script);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } if request.status == RequestStatus::Pending => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        let allow = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        let reject = Decision {
            option_id: Some("no".into()),
            ..Decision::default()
        };

        // when: answered, then answered again (a second client, a retry)
        chat.respond(&request_id, &allow).await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        let again = chat.respond(&request_id, &reject).await;

        // then: the agent read exactly the first answer
        assert!(again.is_err(), "{again:?}");
        let read = std::fs::read_to_string(&answers).unwrap();
        assert_eq!(read.lines().count(), 1, "{read}");
        assert!(read.contains("\"yes\""), "{read}");
        assert!(chat.snapshot().await.requests.is_empty());
    }

    #[tokio::test]
    async fn given_a_finished_turn_should_save_the_conversation_and_reopen_it_from_disk() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        let decision = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        chat.respond(&request_id, &decision).await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        chat.stop().await;

        // when
        let path = dir.path().join("conversation.json");
        let revision = chat.snapshot().await.revision;
        tokio::time::timeout(Duration::from_secs(5), chat.saved(revision))
            .await
            .expect("conversation saved")
            .expect("conversation written");
        let stored: Snapshot =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).expect("a saved snapshot");
        assert!(!stored.is_running() && stored.turn.is_some());
        let reopened = ChatSession::new(
            "ag-test",
            "/project",
            chat.launch.clone(),
            Some(stored),
            None,
            Arc::new(|| {}),
        );

        // then
        let s = reopened.snapshot().await;
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_fake"));
    }

    #[tokio::test]
    async fn given_a_stop_during_a_turn_should_end_the_turn_as_interrupted_and_allow_another() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        chat.send("sleep for a while").await.unwrap();
        assert!(chat.snapshot().await.is_running());

        // when
        chat.stop().await;

        // then
        let s = chat.snapshot().await;
        assert_eq!(s.turn.unwrap().status, TurnStatus::Interrupted);
        assert_eq!(chat.pid().await, None);
    }

    #[tokio::test]
    async fn given_an_agent_that_ignores_a_stop_request_should_still_end_the_turn_as_stopped() {
        // given: an agent that takes the message and then says nothing
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("sleep for a while").await.unwrap();

        // when: the user asks it to stop, the way the Stop button does
        chat.interrupt().await.unwrap();

        // then: the turn ends as stopped without the agent's cooperation
        until(
            &mut updates,
            |e| matches!(e, Event::TurnEnded { status, .. } if *status == TurnStatus::Interrupted),
        )
        .await;
        let s = chat.snapshot().await;
        assert!(!s.is_running());

        // and the conversation still works: the next message starts the agent again
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
    }

    #[tokio::test]
    async fn given_a_command_that_does_not_exist_should_report_it_and_start_no_turn() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let mut launch = session(dir.path(), "").launch.clone();
        launch.command = "pu-no-such-agent-binary".into();
        let chat = ChatSession::new("ag-test", "/project", launch, None, None, Arc::new(|| {}));

        // when
        let result = chat.send("hello").await;

        // then
        assert!(matches!(result, Err(ChatError::Spawn(_))));
        assert!(chat.snapshot().await.items.is_empty());

        let revision = chat.snapshot().await.revision;
        let receipt = submit(&chat, "tracked", "hello again").await.unwrap();
        assert_eq!(receipt.state, DeliveryState::Failed);
        assert!(
            receipt
                .error
                .as_deref()
                .unwrap()
                .contains("could not start")
        );
        let snapshot = chat.snapshot().await;
        assert!(snapshot.turn.is_none());
        assert!(snapshot.queued.is_empty());
        assert!(
            chat.updates_since(revision, true, usize::MAX)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn given_an_agent_that_dies_mid_turn_should_fail_the_turn_with_its_stderr() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*) echo 'not logged in' >&2; exit 3 ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("hello").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        until(
            &mut updates,
            |e| matches!(e, Event::Item { item } if matches!(item.body, ItemBody::Notice { .. })),
        )
        .await;

        // then
        let s = chat.snapshot().await;
        let turn = s.turn.unwrap();
        assert_eq!(turn.status, TurnStatus::Failed);
        assert!(turn.error.unwrap().contains("code 3"));
        assert!(s.items.iter().any(
            |i| matches!(&i.body, ItemBody::Notice { text, .. } if text.contains("not logged in"))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_command_that_keeps_writing_after_the_agent_exits_should_still_be_stopped() {
        // given: the agent leaves behind a command that holds its stdout and
        // writes a line every 50 ms, then exits mid-turn
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("writer.pid");
        let script = format!(
            r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}' ;;
    *'"session/new"'*) echo '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s"}}}}' ;;
    *'"session/prompt"'*) (while :; do echo '{{}}'; sleep 0.05; done) </dev/null & echo $! > '{}'; exit 3 ;;
  esac
done
"#,
            pid_file.display()
        );
        let chat = session(dir.path(), &script);

        // when
        chat.send("hello").await.unwrap();

        // then: the host lets go of the process and stops what it left
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(pid_file.exists() && chat.pid().await.is_none()) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let writer = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|p| p.trim().parse::<i32>().ok())
            .map(nix::unistd::Pid::from_raw);
        let stopped = chat.pid().await.is_none();
        let writer_alive = || writer.is_some_and(running);
        while writer_alive() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let alive = writer_alive();
        if let (true, Some(p)) = (alive, writer) {
            let _ = nix::sys::signal::kill(p, nix::sys::signal::Signal::SIGKILL);
        }
        assert!(stopped, "the host still holds the exited agent");
        assert!(!alive, "the command outlived the agent");
    }

    #[test]
    fn given_a_new_process_should_scope_its_ids_with_a_whole_uuid() {
        // given / when
        let scope = process_scope();

        // then
        assert_eq!(scope.len(), 32, "{scope}");
        assert!(scope.chars().all(|c| c.is_ascii_hexdigit()), "{scope}");
        assert_ne!(scope, process_scope());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_agent_that_exits_and_leaves_a_command_running_should_stop_that_command() {
        // given: an agent that starts a long command, then exits mid-turn
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("descendant.pid");
        let script = format!(
            r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}' ;;
    *'"session/new"'*) echo '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s"}}}}' ;;
    *'"session/prompt"'*) sleep 300 </dev/null >/dev/null 2>&1 & echo $! > '{}'; exit 3 ;;
  esac
done
"#,
            pid_file.display()
        );
        let chat = session(dir.path(), &script);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("hello").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;

        // then
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("the agent started its command")
            .trim()
            .parse()
            .unwrap();
        let pid = nix::unistd::Pid::from_raw(pid);
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let alive = running(pid);
        if alive {
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
        }
        assert!(!alive, "the agent's command outlived the agent");
    }

    #[tokio::test]
    async fn given_a_session_the_agent_cannot_reopen_should_start_a_new_one_on_the_next_message() {
        // given: a saved conversation whose session the agent no longer has
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
    *'"session/load"'*) echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"no such session"}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_new"}}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_new","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello again"}}}}'
      echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;
        let mut earlier = Conversation::new(
            "ag-test",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Acp,
                native_session_id: Some("ses_gone".into()),
                model: None,
            },
            Default::default(),
        );
        earlier.apply(
            &Event::Item {
                item: pu_core::conversation::Item {
                    id: "m0".into(),
                    turn_id: None,
                    status: ItemStatus::Completed,
                    body: ItemBody::AssistantMessage {
                        text: "from before".into(),
                    },
                    parent_item_id: None,
                    sender: None,
                    started_at_ms: None,
                    ended_at_ms: None,
                },
            },
            1,
        );
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            session(dir.path(), script).launch.clone(),
            Some(earlier.snapshot().clone()),
            None,
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;

        // when: the first message meets the refusal, the second is sent after it
        chat.send("are you there").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        tokio::time::timeout(Duration::from_secs(10), chat.exited())
            .await
            .expect("the refused process is stopped");
        chat.send("are you there").await.unwrap();
        until(
            &mut updates,
            |e| matches!(e, Event::TurnEnded { status, .. } if *status == TurnStatus::Completed),
        )
        .await;

        // then
        let s = chat.snapshot().await;
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_new"));
        assert!(s.items.iter().any(
            |i| matches!(&i.body, ItemBody::AssistantMessage { text } if text == "hello again")
        ));
        assert!(s.items.iter().any(|i| matches!(
            &i.body,
            ItemBody::Notice { text, .. } if text.contains("could not be reopened")
        )));
    }
    #[test]
    fn given_frames_captured_at_once_from_many_places_should_keep_every_line_whole() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.ndjson");

        // when: eight writers append at the same time
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    for n in 0..200 {
                        let line =
                            serde_json::json!({"writer": writer, "n": n, "pad": "x".repeat(300)});
                        append_private_line(path, &line.to_string()).unwrap();
                    }
                });
            }
        });

        // then
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1600);
        assert!(
            lines
                .iter()
                .all(|l| serde_json::from_str::<serde_json::Value>(l).is_ok())
        );
    }

    #[cfg(unix)]
    #[test]
    fn given_a_capture_should_be_owner_only_and_refuse_a_file_others_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();

        // given / when: a new capture
        let fresh = dir.path().join("fresh.ndjson");
        append_private_line(&fresh, "one").unwrap();

        // then
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // given: an existing capture others can read
        let open = dir.path().join("open.ndjson");
        std::fs::write(&open, "").unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();

        // when
        let result = append_private_line(&open, "secret");

        // then
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&open).unwrap(), "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_link_at_the_frame_logs_name_should_leave_its_target_and_answer() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "kept").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let log = dir.path().join("conversation.frames.ndjson");
        std::os::unix::fs::symlink(&target, &log).unwrap();
        let chat = session(dir.path(), FAKE_ACP_TURNS);
        let (_, mut updates) = chat.subscribe().await;

        chat.send("hello").await.unwrap();

        until(&mut updates, |event| {
            matches!(
                event,
                Event::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                }
            )
        })
        .await;
        let items = chat.snapshot().await.items;
        assert!(
            items
                .iter()
                .any(|item| matches!(item.body, ItemBody::AssistantMessage { .. })),
            "{items:?}"
        );
        chat.stop().await;
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_conversation_that_cannot_be_written_should_not_report_it_saved() {
        // given: a store in a directory nobody may write to
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            session(dir.path(), FAKE_ACP).launch.clone(),
            None,
            Some(locked.join("conversation.json")),
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        let revision = chat.snapshot().await.revision;

        // when
        let saved = tokio::time::timeout(Duration::from_secs(5), chat.saved(revision)).await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        chat.stop().await;

        // then
        let saved = saved.expect("a failed save is reported, not waited on forever");
        assert!(saved.is_err(), "{saved:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_agent_that_stops_reading_should_refuse_an_answer_it_cannot_deliver() {
        // given: an agent that asks for approval, then closes its input but
        // keeps running
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}'
      exec 0<&-
      sleep 30 ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("hello").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } if request.status == RequestStatus::Pending => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;

        // when
        let decision = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        let result = chat.respond(&request_id, &decision).await;

        // then: refused, and no subscriber was ever told it was answered
        assert!(result.is_err(), "{result:?}");
        let mut told_resolved = false;
        while let Ok(update) = updates.try_recv() {
            if let Event::Request { request } = &update.event {
                told_resolved |=
                    request.id == request_id && request.status == RequestStatus::Resolved;
            }
        }
        assert!(
            !told_resolved,
            "a subscriber saw the undelivered answer as resolved"
        );
        // and the process that stopped listening is let go, ending the turn
        tokio::time::timeout(Duration::from_secs(10), chat.exited())
            .await
            .expect("the process is stopped");
        assert_eq!(chat.pid().await, None);
        assert!(!chat.snapshot().await.is_running());
        let s = chat.snapshot().await;
        assert!(
            !s.requests
                .iter()
                .any(|r| r.id == request_id && r.status == RequestStatus::Resolved),
            "{:?}",
            s.requests
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_stderr_reader_still_waiting_should_stop_when_its_owner_lets_go() {
        // given: a reader that would wait forever, as on a pipe a leftover
        // command holds open
        let (alive, gone) = oneshot::channel::<()>();
        let tail = StderrTail {
            lines: Arc::default(),
            reader: tokio::spawn(async move {
                let _alive = alive;
                std::future::pending::<()>().await;
            }),
        };

        // when
        drop(tail);

        // then
        let stopped = tokio::time::timeout(Duration::from_secs(1), gone).await;
        assert!(stopped.is_ok(), "the reader kept running");
    }

    #[tokio::test]
    async fn given_text_still_streaming_at_shutdown_should_flush_it_to_disk() {
        // given: the last changes are a running message and a text delta,
        // neither of which queues a save on its own
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.json");
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            session(dir.path(), FAKE_ACP).launch.clone(),
            None,
            Some(path.clone()),
            Arc::new(|| {}),
        );
        {
            let mut inner = chat.inner.lock().await;
            chat.run(
                &mut inner,
                vec![
                    Effect::event(Event::Item {
                        item: pu_core::conversation::Item {
                            id: "m1".into(),
                            turn_id: None,
                            status: ItemStatus::Running,
                            body: ItemBody::AssistantMessage {
                                text: "half".into(),
                            },
                            parent_item_id: None,
                            sender: None,
                            started_at_ms: None,
                            ended_at_ms: None,
                        },
                    }),
                    Effect::event(Event::TextDelta {
                        item_id: "m1".into(),
                        text: " a sentence".into(),
                    }),
                ],
            );
        }

        // when
        chat.flush(Duration::from_secs(2)).await;

        // then
        let stored: Snapshot =
            serde_json::from_slice(&std::fs::read(&path).expect("saved")).expect("a snapshot");
        assert!(matches!(
            &stored.items[0].body,
            ItemBody::AssistantMessage { text } if text == "half a sentence"
        ));
    }

    #[tokio::test]
    async fn given_an_undelivered_answer_for_a_process_since_replaced_should_leave_the_new_one_alone()
     {
        // given: a process running a turn, newer than the one an answer was for
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        let current = chat.inner.lock().await.generation;

        // when: the failure for the earlier process is handled
        let result = chat
            .undeliverable("perm-old", None, current - 1, Vec::new(), Vec::new())
            .await;

        // then
        assert!(result.is_err());
        assert!(chat.pid().await.is_some(), "the new process was stopped");
        let s = chat.snapshot().await;
        assert!(s.is_running());
        assert!(!s.items.iter().any(|i| i.id == "undelivered:perm-old"));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_restored_turn_that_was_running_should_save_it_as_interrupted_on_flush() {
        // given: a conversation saved mid-turn
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.json");
        let mut stored = Conversation::new(
            "ag-test",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Acp,
                native_session_id: Some("ses_old".into()),
                model: None,
            },
            Default::default(),
        );
        stored.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t1".into(),
            },
            1,
        );
        assert!(stored.snapshot().is_running());
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            session(dir.path(), FAKE_ACP).launch.clone(),
            Some(stored.snapshot().clone()),
            Some(path.clone()),
            Arc::new(|| {}),
        );

        // when
        chat.flush(Duration::from_secs(2)).await;

        // then
        let saved: Snapshot =
            serde_json::from_slice(&std::fs::read(&path).expect("saved")).expect("a snapshot");
        assert_eq!(saved.turn.unwrap().status, TurnStatus::Interrupted);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_agent_whose_input_stays_full_should_not_report_the_answer_given() {
        // given: an agent that asks for approval and then stops reading,
        // with its input pipe already full
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}'
      sleep 30 ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("hello").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } if request.status == RequestStatus::Pending => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        {
            let inner = chat.inner.lock().await;
            let process = inner.process.as_ref().unwrap();
            let _ = process.stdin.send(StdinFrame {
                bytes: vec![b' '; 1 << 20],
                written: None,
            });
        }

        // when
        let decision = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        let result = chat.respond(&request_id, &decision).await;

        // then: not reported given, never shown resolved, and the stuck process let go
        assert!(matches!(result, Err(ChatError::NotDelivered)), "{result:?}");
        let mut told_resolved = false;
        while let Ok(update) = updates.try_recv() {
            if let Event::Request { request } = &update.event {
                told_resolved |=
                    request.id == request_id && request.status == RequestStatus::Resolved;
            }
        }
        assert!(!told_resolved);
        tokio::time::timeout(Duration::from_secs(15), chat.exited())
            .await
            .expect("the process is stopped");
        assert!(!chat.snapshot().await.is_running());
    }

    #[tokio::test]
    async fn given_an_answer_that_got_through_as_the_writer_stopped_should_be_reported_given() {
        // given: an answer whose write timed out but then finished
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        let generation = chat.inner.lock().await.generation;
        let (written, receipt) = oneshot::channel();
        written.send(true).unwrap();

        // when
        let result = chat
            .undeliverable("perm-1", None, generation, vec![receipt], Vec::new())
            .await;

        // then: given, said so, and the process that can take no more is stopped
        assert!(result.is_ok(), "{result:?}");
        let s = chat.snapshot().await;
        assert!(s.items.iter().any(|i| matches!(
            &i.body,
            ItemBody::Notice { text, .. } if text.contains("It got it")
        )));
        assert_eq!(chat.pid().await, None);
    }

    #[tokio::test]
    async fn given_an_undelivered_answer_with_a_message_waiting_should_say_so_and_send_it() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        chat.send("again").await.unwrap();
        assert_eq!(chat.snapshot().await.queued.len(), 1);
        let generation = chat.inner.lock().await.generation;

        // when
        let result = chat
            .undeliverable("perm-1", None, generation, Vec::new(), Vec::new())
            .await;

        // then
        assert!(matches!(result, Err(ChatError::NotDelivered)), "{result:?}");
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        let s = chat.snapshot().await;
        assert!(s.queued.is_empty());
        let said = |wanted: &str| {
            let is = |body: &ItemBody| match body {
                ItemBody::UserMessage { text, .. } => text == wanted,
                ItemBody::Notice { text, .. } => text.contains(wanted),
                _ => false,
            };
            s.items.iter().filter(|i| is(&i.body)).count()
        };
        assert_eq!(said("again"), 1);
        assert_eq!(said("carries on with the messages that wait"), 1);
        chat.stop().await;
    }

    /// Its input closes before it is stopped, and many an agent leaves by
    /// itself then. What waits is sent on all the same.
    #[tokio::test]
    async fn given_an_agent_that_left_before_its_stop_was_seen_should_send_what_waits() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        chat.send("again").await.unwrap();
        let pid = chat.pid().await.unwrap();

        // when: it is gone, and only then asked to stop, in the same lock
        let mut inner = chat.inner.lock().await;
        let writer = &mut inner.process.as_mut().unwrap().writer;
        writer.abort();
        let _ = writer.await;
        let gone = || unsafe { libc::kill(pid.cast_signed(), 0) } != 0;
        until_true(gone).await;
        // Its exit is noticed, not only over.
        tokio::time::sleep(EXIT_DRAIN * 2).await;
        let done = chat.request_process_stop(None).expect("a process to stop");
        drop(inner);
        ChatSession::stop_done(done).await;

        // then
        until(&mut updates, |e| matches!(e, Event::TurnStarted { .. })).await;
        let s = snapshot_when(&chat, |s| !s.requests.is_empty()).await;
        assert!(s.queued.is_empty());
        assert_eq!(user_texts(&s), ["list the files", "again"]);
        assert!(!s.items.iter().any(|item| matches!(
            &item.body,
            ItemBody::Notice { text, .. } if text.contains("exited before it could be sent")
        )));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_an_answer_that_got_through_before_its_process_went_should_be_reported_given() {
        // given: a live process newer than the one the answer was written to,
        // and a receipt saying that write went through
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::Request { .. })).await;
        let current = chat.inner.lock().await.generation;
        let (written, receipt) = oneshot::channel();
        written.send(true).unwrap();
        let (_, lost) = oneshot::channel::<bool>();

        // when
        let given = chat
            .undeliverable("perm-old", None, current - 1, vec![receipt], Vec::new())
            .await;
        let lost = chat
            .undeliverable("perm-old", None, current - 1, vec![lost], Vec::new())
            .await;

        // then: each settled by its own receipt; the new process untouched
        assert!(given.is_ok(), "{given:?}");
        assert!(matches!(lost, Err(ChatError::NotDelivered)), "{lost:?}");
        assert!(chat.pid().await.is_some());
        assert!(chat.snapshot().await.is_running());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_restored_conversation_should_flush_at_once() {
        // given: a conversation restored from disk, with nothing new to save
        let dir = tempfile::tempdir().unwrap();
        let mut stored = Conversation::new(
            "ag-test",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Acp,
                native_session_id: Some("ses_old".into()),
                model: None,
            },
            Default::default(),
        );
        stored.apply(
            &Event::Item {
                item: pu_core::conversation::Item {
                    id: "m0".into(),
                    turn_id: None,
                    status: ItemStatus::Completed,
                    body: ItemBody::AssistantMessage {
                        text: "from before".into(),
                    },
                    parent_item_id: None,
                    sender: None,
                    started_at_ms: None,
                    ended_at_ms: None,
                },
            },
            1,
        );
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            session(dir.path(), FAKE_ACP).launch.clone(),
            Some(stored.snapshot().clone()),
            Some(dir.path().join("conversation.json")),
            Arc::new(|| {}),
        );

        assert_eq!(chat.snapshot().await.revision, stored.snapshot().revision);

        // when
        let started = Instant::now();
        chat.flush(Duration::from_secs(2)).await;

        // then
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn given_an_agent_that_floods_stderr_then_exits_should_still_show_its_last_words() {
        // given: an agent that writes more to stderr than a pipe holds, says
        // why it is leaving, and exits at once
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*)
      i=0; while [ $i -lt 10000 ]; do echo "noise noise noise $i" >&2; i=$((i+1)); done
      echo 'not logged in' >&2; exit 3 ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("hello").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        tokio::time::timeout(Duration::from_secs(10), chat.exited())
            .await
            .expect("the process is gone");

        // then
        let s = chat.snapshot().await;
        assert!(
            s.items.iter().any(
                |i| matches!(&i.body, ItemBody::Notice { text, .. } if text.contains("not logged in"))
            ),
            "{:?}",
            s.items.iter().map(|i| &i.body).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn given_a_refused_session_and_a_failed_start_should_still_open_a_new_session_next() {
        // given: a saved conversation whose session the agent no longer has
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
    *'"session/load"'*) echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"no such session"}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_new"}}' ;;
    *'"session/prompt"'*) echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;
        let mut earlier = Conversation::new(
            "ag-test",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Acp,
                native_session_id: Some("ses_gone".into()),
                model: None,
            },
            Default::default(),
        );
        earlier.apply(
            &Event::Item {
                item: pu_core::conversation::Item {
                    id: "m0".into(),
                    turn_id: None,
                    status: ItemStatus::Completed,
                    body: ItemBody::AssistantMessage {
                        text: "from before".into(),
                    },
                    parent_item_id: None,
                    sender: None,
                    started_at_ms: None,
                    ended_at_ms: None,
                },
            },
            1,
        );
        let mut launch = session(dir.path(), script).launch.clone();
        launch.cwd = work.display().to_string();
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            launch,
            Some(earlier.snapshot().clone()),
            None,
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;
        chat.send("are you there").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        tokio::time::timeout(Duration::from_secs(10), chat.exited())
            .await
            .expect("the refused process is stopped");

        // when: the next start fails, and the one after succeeds
        let away = dir.path().join("away");
        std::fs::rename(&work, &away).unwrap();
        let _ = chat.send("are you there").await;
        std::fs::rename(&away, &work).unwrap();
        let (_, mut updates) = chat.subscribe().await;
        chat.send("are you there").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;

        // then: it opened a new session rather than retrying the refused one
        let s = chat.snapshot().await;
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_new"));
        assert_eq!(s.turn.unwrap().status, TurnStatus::Completed);
    }

    #[tokio::test]
    async fn given_an_agent_that_never_reads_or_answers_should_still_stop_promptly() {
        // given: an agent that ignores its input entirely
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), "sleep 60");
        let big = "x".repeat(512 * 1024);
        chat.send(&big).await.unwrap();
        chat.send(&big).await.unwrap();

        // when
        let started = Instant::now();
        chat.stop().await;

        // then
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(chat.pid().await, None);
        assert!(!chat.snapshot().await.is_running());
    }

    #[tokio::test]
    async fn given_output_that_is_not_text_should_skip_it_and_keep_reading() {
        // given: a junk line of invalid UTF-8 before the real frames
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) printf '\377\376 not json\n'; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*) echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("hello").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;

        // then
        assert_eq!(
            chat.snapshot().await.turn.unwrap().status,
            TurnStatus::Completed
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// A stand-in ACP agent on Node (present on Windows CI runners). On its
    /// first prompt it starts a long `ping`, writes its pid to `PID_FILE`,
    /// and then exits, or with `STAY=1` keeps running until stopped. Beside
    /// that file it notes when it started and each request it read.
    const NODE_AGENT: &str = r#"
const note = (what) => require('fs').appendFileSync(process.env.PID_FILE + '.log', what + ' ');
note('started');
const rl = require('readline').createInterface({ input: process.stdin });
const out = (o) => process.stdout.write(JSON.stringify(o) + '\n');
rl.on('line', (line) => {
  const m = JSON.parse(line);
  note(m.method);
  if (m.method === 'initialize') out({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } });
  else if (m.method === 'session/new') out({ jsonrpc: '2.0', id: m.id, result: { sessionId: 's' } });
  else if (m.method === 'session/prompt') {
    const child = require('child_process').spawn('ping', ['-n', '120', '127.0.0.1'], { stdio: 'ignore' });
    require('fs').writeFileSync(process.env.PID_FILE, String(child.pid));
    if (process.env.STAY !== '1') process.exit(3);
  }
});
"#;

    fn node_session(dir: &std::path::Path, stay: bool) -> (Arc<ChatSession>, std::path::PathBuf) {
        let pid_file = dir.join("child.pid");
        let mut env: Vec<(String, String)> = std::env::vars().collect();
        env.push(("PID_FILE".into(), pid_file.display().to_string()));
        env.push(("STAY".into(), if stay { "1" } else { "0" }.into()));
        let launch = Launch {
            kind: DriverKind::Acp,
            command: "node".into(),
            project_program: false,
            known_agent: None,
            args: vec!["-e".into(), NODE_AGENT.into()],
            cwd: dir.display().to_string(),
            env,
            env_remove: vec![],
            permission: PermissionMode::AgentDefault,
            codex_sandbox: None,
            model: None,
            session_id: None,
            origin: None,
            host_capabilities: Capabilities::default(),
            version: None,
            version_note: None,
            remote_control: None,
            allow_safety_checks: false,
            launch_notes: Vec::new(),
            disclaim: false,
            workspace_context: None,
            tools: None,
            started_by: Vec::new(),
            access: Arc::default(),
            idle_stop: None,
        };
        let chat = ChatSession::new("ag-win", "/project", launch, None, None, Arc::new(|| {}));
        (chat, pid_file)
    }

    /// How long the stand-in agent may take to its first prompt. An agent runs
    /// below normal priority, so the other tests can hold it up for long.
    const FIRST_PROMPT: Duration = Duration::from_secs(60);

    /// MESH-ISSUE.35: what a stand-in agent that stalled had got to, so a
    /// failure on a CI runner says where it stopped.
    async fn what_the_agent_did(
        chat: &ChatSession,
        pid_file: &std::path::Path,
        started: Instant,
    ) -> String {
        let snapshot = chat.snapshot().await;
        format!(
            "after {:?}; agent pid {:?}; running {}; pid file {}; agent noted {:?}; snapshot {}",
            started.elapsed(),
            chat.pid().await,
            snapshot.is_running(),
            if pid_file.exists() {
                "written"
            } else {
                "missing"
            },
            std::fs::read_to_string(pid_file.with_extension("pid.log")).unwrap_or_default(),
            serde_json::to_string(&snapshot).unwrap_or_default(),
        )
    }

    async fn left_running(pid_file: &std::path::Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid: u32 = loop {
            if let Some(pid) = std::fs::read_to_string(pid_file)
                .ok()
                .and_then(|p| p.trim().parse().ok())
            {
                break pid;
            }
            assert!(
                Instant::now() < deadline,
                "the agent never started its command"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while crate::win_proc::process_start_time(pid).is_some() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        crate::win_proc::process_start_time(pid).is_some()
    }

    #[tokio::test]
    async fn given_a_chat_agent_that_exits_should_end_what_it_left_running() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, pid_file) = node_session(dir.path(), false);

        // when: the agent starts a command and exits on its own
        let (_, mut updates) = chat.subscribe().await;
        let started = Instant::now();
        chat.send("hello").await.unwrap();
        if tokio::time::timeout(FIRST_PROMPT, async {
            loop {
                let update = updates.recv().await.expect("update stream open");
                if matches!(update.event, Event::TurnEnded { .. }) {
                    break;
                }
            }
            chat.exited().await;
        })
        .await
        .is_err()
        {
            panic!(
                "the agent did not end its turn and exit: {}",
                what_the_agent_did(&chat, &pid_file, started).await
            );
        }

        // then
        assert!(
            !left_running(&pid_file).await,
            "a command outlived the agent"
        );
    }

    #[tokio::test]
    async fn given_a_chat_agent_that_is_stopped_should_end_what_it_started() {
        // given: an agent that starts a command and keeps running
        let dir = tempfile::tempdir().unwrap();
        let (chat, pid_file) = node_session(dir.path(), true);
        let started = Instant::now();
        chat.send("hello").await.unwrap();
        let deadline = Instant::now() + FIRST_PROMPT;
        while !pid_file.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            pid_file.exists(),
            "the agent never started its command: {}",
            what_the_agent_did(&chat, &pid_file, started).await
        );

        // when
        chat.stop().await;

        // then
        assert!(
            !left_running(&pid_file).await,
            "a command outlived the stop"
        );
    }

    #[tokio::test]
    async fn given_a_spaced_shim_and_operators_in_arguments_should_reach_the_agent_unchanged() {
        // given: an npm-style shim under a folder with a space
        let dir = tempfile::tempdir().unwrap();
        let npm = dir.path().join("First Last");
        std::fs::create_dir(&npm).unwrap();
        let shim = npm.join("echo args.cmd");
        std::fs::write(&shim, "@echo shim-ran [%1] [%2]\r\n").unwrap();
        let env: Vec<(String, String)> = std::env::vars().collect();
        let args: Vec<String> = vec!["hello world".into(), "a&echo INJECTED".into()];

        // when
        let output = agent_command(&shim.display().to_string(), &args, &env, dir.path(), false)
            .unwrap()
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();

        // then
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains(r#"shim-ran ["hello world"] ["a&echo INJECTED"]"#),
            "{text}"
        );
        assert!(!text.lines().any(|l| l.trim() == "INJECTED"), "{text}");
    }

    #[tokio::test]
    async fn given_a_windows_agent_that_exits_should_end_what_it_started_with_its_job() {
        // given: an agent that starts a long command and exits
        // when: the process is let go
        // then
        if let Err(leak) = leave_a_command_and_let_go().await {
            panic!("{leak}");
        }
    }

    /// The job's active and total process counts.
    fn job_counts(job: &Containment) -> Option<(u32, u32)> {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is sized for the class and outlives the call.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle() as _,
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut _,
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some((info.ActiveProcesses, info.TotalProcesses))
    }

    /// Start an agent that leaves a long command running and exits, let it
    /// go, and say what was left if anything outlives it (MESH-ISSUE.59).
    async fn leave_a_command_and_let_go() -> Result<(), String> {
        use std::os::windows::io::AsRawHandle as _;
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("leaves a child.cmd");
        std::fs::write(
            &shim,
            "@echo off\r\nstart \"\" /b ping -n 60 127.0.0.1 >nul\r\nping -n 3 127.0.0.1 >nul\r\n",
        )
        .unwrap();
        let env: Vec<(String, String)> = std::env::vars().collect();
        let mut command =
            agent_command(&shim.display().to_string(), &[], &env, dir.path(), false).unwrap();
        command.env_clear().envs(env.iter().cloned());
        // The same start the chat host uses: suspended, into its job, then run.
        let spawned = Instant::now();
        let (mut child, job) = spawn_contained(&mut command, [AgentStream::Null; 3]).unwrap();
        let pid = child.id().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut started = Vec::new();
        while started.is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
            started = crate::pty_manager::descendant_probes(pid)
                .into_iter()
                .filter(|p| p.name.eq_ignore_ascii_case("ping.exe"))
                .collect();
        }
        if started.is_empty() {
            return Err("the agent never started its command".into());
        }
        let found = started
            .iter()
            .map(|p| p.is_in_job(Some(job.as_raw_handle())))
            .collect::<Vec<_>>();
        let status = child.wait().await.unwrap();
        let exited = spawned.elapsed();
        let kept = started
            .iter()
            .map(|p| p.is_in_job(Some(job.as_raw_handle())))
            .collect::<Vec<_>>();
        let counts = job_counts(&job);

        drop(job);

        let deadline = Instant::now() + Duration::from_secs(5);
        while started.iter().any(|p| p.is_alive()) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if started.iter().all(|p| !p.is_alive()) {
            return Ok(());
        }
        Err(format!(
            "a command outlived the agent: {:?}; alive {:?}; in its job when found {found:?}, \
             when the agent exited {kept:?}; in any job now {:?}; the job's active and total \
             processes {counts:?}; the agent exited {status:?} after {exited:?}",
            started.iter().map(|p| p.pid).collect::<Vec<_>>(),
            started.iter().map(|p| p.is_alive()).collect::<Vec<_>>(),
            started
                .iter()
                .map(|p| p.is_in_job(None))
                .collect::<Vec<_>>(),
        ))
    }
}

#[cfg(all(test, unix))]
mod action_tests {
    use super::tests::session;
    use super::*;

    /// A driver standing in for an agent: answers `list_sessions` at once,
    /// `stats` only when the test says the agent replied, and nothing else.
    struct ActionDriver {
        held: Arc<StdMutex<Option<ActionToken>>>,
        settings: Arc<StdMutex<Vec<(String, String)>>>,
    }

    impl Driver for ActionDriver {
        fn kind(&self) -> DriverKind {
            DriverKind::Acp
        }
        fn native_id(&self, item_id: &str) -> Option<String> {
            (item_id == "user-1").then(|| "msg_native".to_owned())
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
        fn handle(&mut self, _frame: &serde_json::Value) -> Vec<Effect> {
            Vec::new()
        }
        fn send(&mut self, _ids: SendIds, _text: &str) -> Result<Vec<Effect>, DriverError> {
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
        fn set_setting(&mut self, id: &str, value: &str) -> Result<Vec<Effect>, DriverError> {
            self.settings
                .lock()
                .unwrap()
                .push((id.to_owned(), value.to_owned()));
            Ok(Vec::new())
        }
        fn action(
            &mut self,
            token: ActionToken,
            action: &ConversationAction,
        ) -> Result<Vec<Effect>, DriverError> {
            match action {
                ConversationAction::ListSessions => Ok(vec![Effect::ActionResult {
                    token,
                    result: Ok(ActionReply::Result(
                        pu_core::conversation::ActionResult::Sessions {
                            sessions: Vec::new(),
                        },
                    )),
                }]),
                ConversationAction::Stats | ConversationAction::Share => {
                    *self.held.lock().unwrap() = Some(token);
                    Ok(Vec::new())
                }
                _ => Err(DriverError::Unsupported("this action")),
            }
        }
    }

    /// A session whose process runs the stand-in ACP agent but whose driver
    /// is an [`ActionDriver`].
    async fn action_session(
        dir: &Path,
    ) -> (
        Arc<ChatSession>,
        Arc<StdMutex<Option<ActionToken>>>,
        Arc<StdMutex<Vec<(String, String)>>>,
    ) {
        let chat = session(dir, FAKE_ACP);
        let held = Arc::new(StdMutex::new(None));
        let settings = Arc::new(StdMutex::new(Vec::new()));
        {
            let mut inner = chat.inner.lock().await;
            chat.ensure_process(&mut inner, Start::Explicit)
                .await
                .unwrap();
            inner.process.as_mut().unwrap().driver = Box::new(ActionDriver {
                held: held.clone(),
                settings: settings.clone(),
            });
        }
        (chat, held, settings)
    }

    #[tokio::test]
    async fn given_a_driver_that_answers_at_once_should_return_its_result() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, _) = action_session(dir.path()).await;

        // when
        let reply = chat
            .action(&ConversationAction::ListSessions, Duration::from_secs(5))
            .await
            .unwrap();

        // then
        assert_eq!(
            reply,
            ActionReply::Result(pu_core::conversation::ActionResult::Sessions {
                sessions: Vec::new()
            })
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_running_driver_should_report_its_native_id_for_an_item() {
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, _) = action_session(dir.path()).await;

        assert_eq!(
            chat.native_item_id("user-1").await.as_deref(),
            Some("msg_native")
        );
        assert_eq!(chat.native_item_id("other").await, None);
        chat.stop().await;
        assert_eq!(
            chat.native_item_id("user-1").await,
            None,
            "no process, no link"
        );
    }

    #[tokio::test]
    async fn given_a_driver_that_answers_when_the_agent_replies_should_wait_for_that_answer() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, held, _) = action_session(dir.path()).await;

        // when: the agent's reply arrives after the action was handed over
        let answering = chat.clone();
        let reply = tokio::spawn(async move {
            answering
                .action(&ConversationAction::Stats, Duration::from_secs(5))
                .await
        });
        let token = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(token) = *held.lock().unwrap() {
                    return token;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        {
            let mut inner = chat.inner.lock().await;
            chat.run(
                &mut inner,
                vec![Effect::ActionResult {
                    token,
                    result: Err("stats are off for this account".into()),
                }],
            );
        }

        // then: the agent's own error reaches the caller
        let error = reply.await.unwrap().unwrap_err();
        assert!(
            matches!(&error, ChatError::ActionFailed(m) if m == "stats are off for this account"),
            "{error:?}"
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_an_agent_that_never_answers_should_time_out_and_forget_the_action() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, _) = action_session(dir.path()).await;

        // when
        let error = chat
            .action(&ConversationAction::Share, Duration::from_millis(50))
            .await
            .unwrap_err();

        // then
        assert!(matches!(error, ChatError::Timeout("share", _)), "{error:?}");
        assert!(chat.inner.lock().await.pending_actions.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_the_process_stopping_before_an_answer_should_report_it_at_once() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let (chat, held, _) = action_session(dir.path()).await;
        let waiting = chat.clone();
        let reply = tokio::spawn(async move {
            waiting
                .action(&ConversationAction::Stats, Duration::from_secs(30))
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while held.lock().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        // when
        chat.stop().await;

        // then: well before the 30-second timeout
        let error = tokio::time::timeout(Duration::from_secs(10), reply)
            .await
            .expect("the waiter heard at once")
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(&error, ChatError::ActionFailed(m) if m.contains("stopped")),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn given_a_refused_action_should_say_so_and_hold_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, _) = action_session(dir.path()).await;
        let error = chat
            .action(&ConversationAction::Redo, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(
            matches!(error, ChatError::Driver(DriverError::Unsupported(_))),
            "{error:?}"
        );
        assert!(chat.inner.lock().await.pending_actions.is_empty());
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_setting_should_check_it_before_the_driver_changes_it() {
        // given: the agent offers a fast-mode toggle
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, changed) = action_session(dir.path()).await;
        let none = chat.set_setting("fast_mode", "true").await.unwrap_err();
        {
            let mut inner = chat.inner.lock().await;
            chat.run(
                &mut inner,
                vec![Effect::event(Event::SessionInfo {
                    session: Box::new(pu_core::conversation::SessionInfoUpdate {
                        settings: Some(vec![pu_core::conversation::SessionSetting {
                            id: "fast_mode".into(),
                            label: "Fast mode".into(),
                            description: None,
                            kind: pu_core::conversation::SettingKind::Toggle,
                            choices: Vec::new(),
                            current: Some("false".into()),
                            applies: pu_core::conversation::SettingApplies::Immediately,
                        }]),
                        ..Default::default()
                    }),
                })],
            );
        }

        // when
        let unknown = chat.set_setting("sandbox", "read-only").await.unwrap_err();
        let invalid = chat.set_setting("fast_mode", "maybe").await.unwrap_err();
        chat.set_setting("fast_mode", "true").await.unwrap();

        // then
        assert!(matches!(none, ChatError::Unsupported(_)), "{none:?}");
        assert!(matches!(unknown, ChatError::InvalidState(_)), "{unknown:?}");
        assert!(matches!(invalid, ChatError::InvalidState(_)), "{invalid:?}");
        assert_eq!(
            *changed.lock().unwrap(),
            [("fast_mode".to_owned(), "true".to_owned())]
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_an_agent_without_the_effort_capability_should_refuse_an_effort_it_lists() {
        // given: efforts are listed, but the agent does not take a change
        let dir = tempfile::tempdir().unwrap();
        let (chat, _, _) = action_session(dir.path()).await;
        {
            let mut inner = chat.inner.lock().await;
            chat.run(
                &mut inner,
                vec![Effect::event(Event::SessionInfo {
                    session: Box::new(pu_core::conversation::SessionInfoUpdate {
                        efforts: Some(vec![pu_core::conversation::EffortOption {
                            id: "high".into(),
                            label: "High".into(),
                            description: None,
                        }]),
                        current_effort: Some("high".into()),
                        ..Default::default()
                    }),
                })],
            );
        }

        // when
        let error = chat.set_effort("high").await.unwrap_err();

        // then: refused by the session, before the driver is asked
        assert!(
            matches!(error, ChatError::Unsupported("changing the effort")),
            "{error:?}"
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_host_capabilities_should_keep_them_over_what_the_driver_reports() {
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        chat.extend_capabilities(Capabilities {
            share: true,
            ..Default::default()
        })
        .await;
        {
            let mut inner = chat.inner.lock().await;
            chat.run(
                &mut inner,
                vec![Effect::event(Event::Capabilities {
                    capabilities: Capabilities {
                        streaming: true,
                        ..Default::default()
                    },
                })],
            );
        }
        let caps = chat.snapshot().await.capabilities;
        assert!(caps.share && caps.streaming, "{caps:?}");
    }

    #[tokio::test]
    async fn given_host_state_set_with_host_events_should_be_saved_and_restored_with_them() {
        // given: a host change that removes an item and keeps it aside
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), "");
        chat.apply_host_events(vec![Event::Item {
            item: pu_core::conversation::Item::new(
                "user-1",
                None,
                ItemStatus::Completed,
                ItemBody::AssistantMessage { text: "hi".into() },
            ),
        }])
        .await;
        let kept = serde_json::json!({"session": "ses_1", "items": ["user-1"]});
        chat.apply_host_change(
            vec![Event::ItemsRemoved {
                item_ids: vec!["user-1".into()],
            }],
            "opencode.undone",
            Some(kept.clone()),
        )
        .await;
        assert_eq!(chat.host_state("opencode.undone").await, Some(kept.clone()));
        chat.flush(Duration::from_secs(2)).await;

        // when: the chat is reopened from its store
        let store = dir.path().join("conversation.json");
        let stored = StoredConversation::decode(&std::fs::read(&store).unwrap()).unwrap();
        let reopened = ChatSession::from_store(
            "ag-test",
            "/project",
            fake_launch(dir.path(), ""),
            Some(stored),
            Some(store.clone()),
            Arc::new(|| {}),
            None,
        );

        // then: the removal and the state come back together
        assert!(reopened.snapshot().await.items.is_empty());
        assert_eq!(reopened.host_state("opencode.undone").await, Some(kept));
        assert_eq!(reopened.host_state("other").await, None);

        // when: the state is dropped on its own
        reopened
            .apply_host_change(Vec::new(), "opencode.undone", None)
            .await;

        // then: the store soon no longer holds it (no revision marks a
        // state-only write, so poll the file)
        let mut gone = false;
        for _ in 0..100 {
            let stored = StoredConversation::decode(&std::fs::read(&store).unwrap()).unwrap();
            if stored.host_state.is_empty() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "the dropped state is saved");
        assert_eq!(reopened.host_state("opencode.undone").await, None);
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    /// A chat of `count` items of about a kilobyte, kept at `path`.
    fn opened(path: &Path, count: usize) -> Arc<ChatSession> {
        let conversation = Conversation::new(
            "ag-store",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Claude,
                native_session_id: None,
                model: None,
            },
            Capabilities::default(),
        );
        let mut stored: StoredConversation = conversation.snapshot().clone().into();
        stored.snapshot.items = (0..count)
            .map(|n| notice(format!("item-{n}"), "x".repeat(1000)))
            .collect();
        ChatSession::from_store(
            "ag-store",
            "/project",
            fake_launch(Path::new("/"), ""),
            Some(stored),
            Some(path.to_owned()),
            Arc::new(|| {}),
            None,
        )
    }

    /// Wait, at most `within`, until what is saved at `path` says `done`.
    async fn on_disk(
        path: &Path,
        within: Duration,
        done: impl Fn(Option<&StoredConversation>) -> bool,
    ) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if done(disk::read(path).ok().flatten().as_ref()) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    fn says(key: &str, value: i64) -> impl Fn(Option<&StoredConversation>) -> bool {
        move |stored| stored.is_some_and(|it| it.host_state.get(key) == Some(&value.into()))
    }

    /// How long one write the disk refuses may take beyond the first try: on
    /// Windows `fs_retry` tries it again for its budget before it gives up.
    #[cfg(windows)]
    const REFUSED_WRITE: Duration =
        pu_core::fs_retry::BUDGET.saturating_add(Duration::from_secs(1));
    #[cfg(not(windows))]
    const REFUSED_WRITE: Duration = Duration::ZERO;

    /// A save that failed is tried again by itself, with nothing changed
    /// since: for a large chat its changes file, for a small one its file.
    #[tokio::test]
    async fn given_a_failed_save_should_try_it_again_without_a_further_change() {
        for count in [400, 10] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ag.json");
            let chat = opened(&path, count);
            chat.apply_host_change(vec![], "k", Some(1.into())).await;
            assert!(on_disk(&path, Duration::from_secs(5), says("k", 1)).await);

            // The disk refuses the next write.
            let blocked = if count > 100 {
                disk::changes_path(&path)
            } else {
                path.clone()
            };
            let _ = std::fs::remove_file(&blocked);
            std::fs::create_dir(&blocked).unwrap();
            chat.apply_host_change(vec![], "k", Some(2.into())).await;
            let mut saved = chat.store.as_ref().unwrap().saved.clone();
            tokio::time::timeout(
                Duration::from_secs(5),
                saved.wait_for(|s| s.failed.is_some()),
            )
            .await
            .expect("the save failed")
            .unwrap();
            if blocked == path {
                assert!(!on_disk(&path, Duration::from_millis(100), says("k", 2)).await);
            } else {
                // What can't be read beside it is no chat to read.
                assert!(disk::read(&path).is_err());
                let whole = StoredConversation::decode(&std::fs::read(&path).unwrap()).unwrap();
                assert!(says("k", 1)(Some(&whole)));
            }

            // Room again: no change, and still it is saved (whole, for a small
            // chat, so no file needs putting back).
            std::fs::remove_dir(&blocked).unwrap();
            assert!(
                on_disk(&path, SAVE_RETRY * 4 + REFUSED_WRITE, says("k", 2)).await,
                "{count} items: tried again"
            );
            let revision = chat.snapshot().await.revision;
            chat.saved(revision).await.unwrap();
        }
    }

    /// What a chat opened anew wrote, after the old one was retired.
    fn newer(path: &Path) {
        let mut stored = disk::read(path).unwrap().unwrap();
        stored.host_state.insert("k".into(), 99.into());
        disk::write_whole(path, &stored).unwrap();
    }

    /// Once a retired chat is done, nothing of it writes its files again: not
    /// a change it still makes, not a save it failed.
    #[tokio::test]
    async fn given_a_retired_chat_should_never_write_its_files_after() {
        for failing in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ag.json");
            let chat = opened(&path, 10);
            chat.apply_host_change(vec![], "k", Some(1.into())).await;
            assert!(on_disk(&path, Duration::from_secs(5), says("k", 1)).await);
            let kept = std::fs::read(&path).unwrap();
            if failing {
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
                chat.apply_host_change(vec![], "k", Some(2.into())).await;
                let mut saved = chat.store.as_ref().unwrap().saved.clone();
                let failed = saved.wait_for(|s| s.failed.is_some());
                tokio::time::timeout(Duration::from_secs(5), failed)
                    .await
                    .unwrap()
                    .unwrap();
            }

            // As the engine does: nothing touches the files before the writer
            // has ended, which a refused write can delay past the limit.
            let writer = chat.writer().unwrap();
            chat.retire().await;
            assert!(
                writer.wait(RETIRE_LIMIT + REFUSED_WRITE * 2).await,
                "failing: {failing}"
            );
            if failing {
                std::fs::remove_dir(&path).unwrap();
                std::fs::write(&path, &kept).unwrap();
            }
            newer(&path);
            chat.apply_host_change(vec![], "k", Some(3.into())).await;

            tokio::time::sleep((SAVE_RETRY + SAVE_DEBOUNCE) * 3).await;
            assert!(
                says("k", 99)(disk::read(&path).unwrap().as_ref()),
                "failing: {failing}"
            );
        }
    }

    /// Retiring a chat saves the change it has just made, also while its
    /// writer lets a burst settle, and straight after the change.
    #[tokio::test]
    async fn given_a_change_just_before_retiring_should_save_it() {
        for wait in [Some(SAVE_DEBOUNCE / 3), None] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ag.json");
            let chat = opened(&path, 10);
            chat.apply_host_change(vec![], "k", Some(1.into())).await;
            assert!(on_disk(&path, Duration::from_secs(5), says("k", 1)).await);

            chat.apply_host_change(vec![], "k", Some(2.into())).await;
            if let Some(wait) = wait {
                tokio::time::sleep(wait).await;
            }
            chat.retire().await;

            let saved = disk::read(&path).unwrap();
            assert!(says("k", 2)(saved.as_ref()), "waited {wait:?}");
        }
    }

    /// On a disk that hangs, retiring a chat gives up after its limit, and
    /// hands over the writer, which ends once its save has.
    #[tokio::test]
    async fn given_a_disk_that_hangs_should_retire_in_time_and_hand_over_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let chat = opened(&path, 10);
        chat.apply_host_change(vec![], "k", Some(1.into())).await;
        assert!(on_disk(&path, Duration::from_secs(5), says("k", 1)).await);
        let store = chat.store.as_ref().unwrap();
        store.slow.store(1500, Ordering::SeqCst);
        chat.apply_host_change(vec![], "k", Some(2.into())).await;
        tokio::time::sleep(SAVE_DEBOUNCE * 2).await;

        let started = Instant::now();
        let late = chat.writer().unwrap();
        assert!(!chat.retire().await, "the writer still runs");
        let took = started.elapsed();
        assert!(took < RETIRE_LIMIT * 2, "{took:?}");
        assert!(!late.wait(Duration::from_millis(100)).await);

        assert!(late.wait(Duration::from_secs(5)).await);
        assert!(says("k", 2)(disk::read(&path).unwrap().as_ref()));
    }

    /// A chat dropped with a failed save tries it once more at once, and
    /// then its writer is gone.
    #[tokio::test]
    async fn given_a_dropped_chat_with_a_failed_save_should_end_its_writer_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let chat = opened(&path, 10);
        chat.apply_host_change(vec![], "k", Some(1.into())).await;
        assert!(on_disk(&path, Duration::from_secs(5), says("k", 1)).await);
        let kept = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        chat.apply_host_change(vec![], "k", Some(2.into())).await;
        let mut saved = chat.store.as_ref().unwrap().saved.clone();
        let failed = saved.wait_for(|s| s.failed.is_some());
        tokio::time::timeout(Duration::from_secs(5), failed)
            .await
            .unwrap()
            .unwrap();

        // At once: one try, the time of one write, not a wait for SAVE_RETRY
        // (where a refused write is quick enough to tell the two apart).
        let writer = chat.writer().unwrap();
        drop(chat);
        assert!(
            writer.wait(SAVE_DEBOUNCE + REFUSED_WRITE).await,
            "the writer ends at once"
        );

        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, &kept).unwrap();
        newer(&path);
        tokio::time::sleep((SAVE_RETRY + SAVE_DEBOUNCE) * 3).await;
        assert!(says("k", 99)(disk::read(&path).unwrap().as_ref()));
    }

    #[tokio::test]
    async fn given_a_killed_agent_should_leave_neither_of_its_files_even_mid_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let chat = opened(&path, 400);
        chat.apply_host_change(vec![], "k", Some(1.into())).await;
        assert!(on_disk(&path, Duration::from_secs(5), says("k", 1)).await);
        chat.apply_host_change(vec![], "k", Some(2.into())).await;
        assert!(on_disk(&path, Duration::from_secs(5), says("k", 2)).await);
        assert!(disk::changes_path(&path).exists());

        // A change on its way to disk.
        chat.apply_host_change(vec![], "k", Some(3.into())).await;
        chat.forget();

        let gone = || !path.exists() && !disk::changes_path(&path).exists();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !gone() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            gone(),
            "{:?}",
            std::fs::read_dir(dir.path()).unwrap().collect::<Vec<_>>()
        );
        // And none comes back.
        tokio::time::sleep(SAVE_DEBOUNCE * 3).await;
        assert!(gone());
    }

    #[tokio::test]
    async fn given_a_chat_killed_before_its_first_save_should_leave_neither_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let chat = opened(&path, 400);
        let mut writer = disk::Writer::new(path.clone());
        let stored = disk::read(&path).ok().flatten();
        assert!(stored.is_none());
        // Saved by an earlier daemon; this one has changed nothing yet.
        let earlier = chat.inner.lock().await;
        let earlier = Arc::new(StoredConversation::capture(&earlier));
        writer.save(&earlier).unwrap();
        let mut next = (*earlier).clone_for_test();
        next.snapshot.revision += 1;
        writer.save(&Arc::new(next)).unwrap();
        assert!(path.exists() && disk::changes_path(&path).exists());

        chat.forget();

        let gone = || !path.exists() && !disk::changes_path(&path).exists();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !gone() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone());
    }

    #[tokio::test]
    async fn given_a_large_chat_reopened_should_hold_every_change_saved_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ag.json");
        let chat = opened(&path, 400);
        for n in 1..=20 {
            chat.apply_host_change(vec![], &format!("k{}", n % 4), Some(n.into()))
                .await;
            tokio::time::sleep(SAVE_DEBOUNCE * 2).await;
        }
        let revision = chat.snapshot().await.revision;
        chat.saved(revision).await.unwrap();
        assert!(on_disk(&path, Duration::from_secs(5), says("k0", 20)).await);
        assert!(disk::changes_path(&path).exists(), "saved as its changes");

        let stored = disk::read(&path).unwrap().unwrap();
        let expected = chat.inner.lock().await.host_state.clone();
        assert_eq!(stored.host_state, expected);
        let reopened = ChatSession::from_store(
            "ag-store",
            "/project",
            fake_launch(Path::new("/"), ""),
            Some(stored),
            Some(path.clone()),
            Arc::new(|| {}),
            None,
        );
        assert_eq!(reopened.snapshot().await.items, chat.snapshot().await.items);
        assert_eq!(reopened.host_state("k3").await, Some(19.into()));
    }
}
