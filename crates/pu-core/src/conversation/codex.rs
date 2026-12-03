//! Codex over `codex app-server`: JSON-RPC as newline-delimited JSON.
//!
//! The app-server is the interface OpenAI's own clients use, and it runs on
//! the login `codex` already has (ChatGPT plan or API key). Message shapes
//! follow the schema `codex app-server generate-json-schema` prints for
//! codex-cli 0.172, and the live captures in
//! `tests/fixtures/conversation/live/codex-*.ndjson` (codex-cli 0.171,
//! `docs/research/chat-parity-findings.md`).
//!
//! Once the thread is open the driver reads what Codex knows about the
//! session ([`SESSION_READS`]) and keeps it current from Codex's own
//! notifications. Those reads carry string IDs (`session-N`) so they never
//! share an ID with a turn, whose calls are numbered.
//!
//! Controls:
//! - model and mode are held and sent on the next `turn/start` (`model` +
//!   `effort`, `approvalPolicy` + `sandboxPolicy`); the snapshot shows them
//!   as current once Codex has started a turn with them (REQ-CONV-025).
//! - modes are PurePoint's own three, the values `permission:` takes in the
//!   agent config, mapped as `thread/start` maps them: `ask` →
//!   `untrusted`, `accept_edits` → `on-request`, `auto` → `never`. A configured
//!   sandbox is independent of approval policy. Plan mode restricts it to read-only.
//! - send now is `turn/steer {expectedTurnId}`: the message joins the
//!   running turn and is shown there.
//! - compact is `thread/compact/start`; Codex runs it as a turn of its own,
//!   and nothing else is sent until it ends.
//! - `/review [instructions]` is `review/start`, `/compact` is a compaction,
//!   and `/name` or `$name` for a listed skill sends a `skill` input item.
//! - images are `localImage {path}` items, when the current model takes
//!   images (`model/list` `inputModalities`); mentions are `mention {name,
//!   path}` items.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};

use super::PreparedAttachment;
use super::driver::{
    GoalCommand, NativeSession, Turns, content_text, native_goal, pretty, scoped, slash_command,
    str_at,
};
use super::input::SENDER_CONTEXT_PREFIX;
use super::{
    Account, Capabilities, CodexSandbox, CommandKind, Decision, Driver, DriverError, DriverKind,
    Effect, Event, FailureKind, FileChange, FileChangeKind, GoalState, Hunk, Item, ItemBody,
    ItemStatus, McpServer, McpServerStatus, ModeOption, ModelOption, NoticeLevel, OpenOptions,
    OptionKind, PermissionMode, PlanEntry, PlanStatus, Question, QuestionOption, RateLimit,
    RateLimitStatus, RequestKind, RequestOption, RequestStatus, RuntimeRequest, SendIds, Sender,
    SessionCommand, SessionInfoUpdate, Thread, TokenCounts, ToolCategory, TurnStatus, Usage,
    UserMessage, WebResult,
};

/// What the driver asks Codex about the session once its thread is open,
/// in the order it asks.
const SESSION_READS: [&str; 5] = [
    "model/list",
    "skills/list",
    "account/read",
    "account/rateLimits/read",
    "mcpServerStatus/list",
];

/// The share of a usage limit past which it is shown as close.
const RATE_LIMIT_WARNING_PERCENT: f64 = 90.0;
const MAX_NATIVE_HISTORY_TURNS: usize = 1000;
// Leave one transcript slot for the notice when older history is omitted.
const MAX_NATIVE_HISTORY_ITEMS: usize = super::MAX_TRANSCRIPT_ITEMS - 1;

enum Call {
    Initialize,
    ProbeSandbox {
        open_thread: bool,
    },
    OpenThread,
    VerifyResumeScope,
    PersistFresh,
    ListSessions(String),
    History,
    Goal {
        message_id: Option<String>,
        clear: bool,
    },
    /// A turn (`turn/start` or `review/start`), with the held settings it
    /// carries.
    StartTurn(Settings),
    /// A held message given to the running turn; put back if Codex refuses.
    Steer {
        waiting: Box<Waiting>,
        turn_id: String,
        expected_native: String,
        host_fallback: bool,
    },
    Compact,
    Read(Read),
    Other,
}

#[derive(Clone, Copy)]
enum Read {
    Models,
    Skills,
    Account,
    RateLimits,
    Mcp,
}

/// Model and mode changes waiting for the next turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Settings {
    model: Option<String>,
    mode: Option<Mode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ask,
    AcceptEdits,
    Auto,
    Plan,
}

impl Mode {
    const ALL: [Mode; 3] = [Mode::Ask, Mode::AcceptEdits, Mode::Auto];

    fn id(self) -> &'static str {
        match self {
            Mode::Ask => "ask",
            Mode::AcceptEdits => "accept_edits",
            Mode::Auto => "auto",
            Mode::Plan => "plan",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Mode::Ask => "Ask",
            Mode::AcceptEdits => "Accept edits",
            Mode::Auto => "Auto",
            Mode::Plan => "Plan",
        }
    }

    fn approval_policy(self) -> &'static str {
        match self {
            Mode::Ask => "untrusted",
            Mode::AcceptEdits => "on-request",
            Mode::Auto | Mode::Plan => "never",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain([Self::Plan])
            .find(|m| m.id() == id)
    }

    fn from_permission(permission: PermissionMode) -> Option<Self> {
        match permission {
            PermissionMode::AgentDefault => None,
            PermissionMode::Ask => Some(Mode::Ask),
            PermissionMode::AcceptEdits => Some(Mode::AcceptEdits),
            PermissionMode::Auto => Some(Mode::Auto),
            PermissionMode::Plan => Some(Mode::Plan),
        }
    }

    /// The mode a thread's own policy amounts to, if it is one of ours.
    fn from_policy(approval: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|m| m.approval_policy() == approval)
    }
}

fn reported_sandbox(result: &Value) -> Option<Value> {
    result
        .get("sandbox")
        .filter(|policy| policy.is_object())
        .cloned()
}

struct ModelInfo {
    id: String,
    images: bool,
    selectable: bool,
    efforts: Vec<String>,
    default_effort: Option<String>,
}

enum Work {
    Message {
        message: UserMessage,
        paths: Vec<String>,
    },
    Review {
        instructions: Option<String>,
        message: UserMessage,
    },
    Compact(UserMessage),
    Goal {
        command: GoalCommand,
        message: UserMessage,
    },
}

struct Waiting {
    ids: SendIds,
    work: Work,
    tracked: bool,
}

struct Pending {
    rpc_id: Value,
    method: String,
    params: Value,
    request: RuntimeRequest,
}

/// Where a notification came from.
enum Origin {
    /// This conversation's own thread.
    Main,
    /// A sub-agent's thread, shown under its subagent item.
    Child(String),
    Foreign,
}

pub struct CodexDriver {
    options: OpenOptions,
    turns: Turns,
    thread: Thread,
    thread_id: Option<String>,
    native_cwd: Option<String>,
    goal_supported: bool,
    history_turns: usize,
    history: VecDeque<Item>,
    /// Why the thread could not be opened; every message then fails with it.
    open_error: Option<String>,
    native_turn: Option<String>,
    /// Messages not yet sent, oldest first. Shown when they are sent.
    waiting: VecDeque<Waiting>,
    /// A queued message starting its own fallback turn, pending confirmation.
    starting_queued: Option<String>,
    /// The current turn's work, held until the thread is open.
    unsent: Option<Work>,
    interrupt_sent: bool,
    /// Why the turn that is ending failed, from Codex's own error kind.
    failure: Option<FailureKind>,
    limit_reset_at_ms: Option<i64>,
    next_id: u64,
    next_read: u64,
    calls: HashMap<String, Call>,
    pending: HashMap<String, Pending>,
    models: Vec<ModelInfo>,
    current_model: Option<String>,
    initialized: bool,
    models_read: bool,
    skills_read: bool,
    /// The thread's reasoning effort, kept across a model change.
    effort: Option<String>,
    current_mode: Option<Mode>,
    /// The full policy reported by Codex, including writable roots and network access.
    thread_sandbox: Option<Value>,
    held: Settings,
    /// Enabled skills by name, with the path a `skill` item names.
    skills: Vec<(String, String)>,
    skill_descriptions: HashMap<String, String>,
    mcp: Vec<McpServer>,
    /// Sub-agent thread ID to its subagent item.
    children: HashMap<String, Item>,
    /// A compaction asked for while Codex was busy.
    compact_held: bool,
    /// A compaction sent and not yet finished: nothing else is sent.
    compacting: bool,
    own_sends: u64,
    warnings: u64,
}

impl CodexDriver {
    pub fn new(options: OpenOptions) -> Self {
        let thread = Thread {
            agent_version: options.agent_version.clone(),
            driver: DriverKind::Codex,
            native_session_id: options.resume.clone(),
            model: options.model.clone(),
        };
        Self {
            current_model: options.model.clone(),
            initialized: false,
            models_read: false,
            skills_read: false,
            current_mode: Mode::from_permission(options.permission),
            options,
            turns: Turns::default(),
            thread,
            thread_id: None,
            native_cwd: None,
            goal_supported: false,
            history_turns: 0,
            history: VecDeque::new(),
            open_error: None,
            native_turn: None,
            waiting: VecDeque::new(),
            starting_queued: None,
            unsent: None,
            interrupt_sent: false,
            failure: None,
            limit_reset_at_ms: None,
            next_id: 0,
            next_read: 0,
            calls: HashMap::new(),
            pending: HashMap::new(),
            models: Vec::new(),
            effort: None,
            thread_sandbox: None,
            held: Settings::default(),
            skills: Vec::new(),
            skill_descriptions: HashMap::new(),
            mcp: Vec::new(),
            children: HashMap::new(),
            compact_held: false,
            compacting: false,
            own_sends: 0,
            warnings: 0,
        }
    }

    // ---- controls -------------------------------------------------------

    /// Hold a model for the next turn. Refused for a model Codex did not list.
    pub fn set_model(&mut self, model: &str) -> Result<Vec<Effect>, DriverError> {
        if !self.models.iter().any(|m| m.id == model && m.selectable) {
            return Err(DriverError::InvalidDecision(format!(
                "Codex does not offer the model {model}"
            )));
        }
        Ok(self.select_model(model))
    }

    fn select_model(&mut self, model: &str) -> Vec<Effect> {
        let images = self.takes_images();
        let next_model = self
            .in_flight_settings()
            .and_then(|settings| settings.model.as_deref())
            .or(self.current_model.as_deref());
        self.held.model = (next_model != Some(model)).then(|| model.to_owned());
        let mut out = vec![self.session(SessionInfoUpdate {
            current_model: Some(model.to_owned()),
            ..Default::default()
        })];
        self.capabilities_event(images, &mut out);
        out
    }

    /// Hold a mode (`ask`, `accept_edits` or `auto`) for the next turn.
    pub fn set_mode(&mut self, mode: &str) -> Result<Vec<Effect>, DriverError> {
        let mode = Mode::from_id(mode)
            .ok_or_else(|| DriverError::InvalidDecision(format!("no mode {mode}")))?;
        let next_mode = self
            .in_flight_settings()
            .and_then(|settings| settings.mode)
            .or(self.current_mode);
        self.held.mode = (next_mode != Some(mode)).then_some(mode);
        Ok(vec![self.session(SessionInfoUpdate {
            current_mode: Some(mode.id().to_owned()),
            ..Default::default()
        })])
    }

    fn in_flight_settings(&self) -> Option<&Settings> {
        self.calls.values().find_map(|call| match call {
            Call::StartTurn(settings) => Some(settings),
            _ => None,
        })
    }

    fn steering(&self) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::Steer { .. }))
    }

    fn steer_target(&self) -> Option<(String, String, String)> {
        if !self.turns.acknowledged()
            || self.turns.interrupting
            || self.compacting
            || self.steering()
        {
            return None;
        }
        Some((
            self.turn()?,
            self.thread_id.clone()?,
            self.native_turn.clone()?,
        ))
    }

    fn steer_rpc(
        &mut self,
        waiting: Waiting,
        (turn_id, thread_id, native): (String, String, String),
        host_fallback: bool,
    ) -> Effect {
        let Work::Message { message, paths } = &waiting.work else {
            unreachable!("checked before steering");
        };
        let params = json!({
            "threadId": thread_id, "expectedTurnId": native, "input": self.input(message, paths)
        });
        self.call(
            Call::Steer {
                waiting: Box::new(waiting),
                turn_id,
                expected_native: native,
                host_fallback,
            },
            "turn/steer",
            params,
        )
    }

    /// Give a message this driver still holds to the running turn
    /// (`turn/steer`), or send it next when no turn is running. Refused
    /// while the running turn cannot take it yet; the message stays held.
    pub fn send_now(&mut self, queued_id: &str) -> Result<Vec<Effect>, DriverError> {
        let at = self
            .waiting
            .iter()
            .position(|w| w.ids.message_id == queued_id)
            .ok_or_else(|| DriverError::UnknownQueued(queued_id.to_owned()))?;
        self.waiting[at].tracked = true;
        let mut out = Vec::new();
        if self.turn().is_none() {
            let waiting = self.waiting.remove(at).expect("found above");
            self.waiting.push_front(waiting);
            self.pump(&mut out);
            return Ok(out);
        }
        let Some(target) = self
            .steer_target()
            .filter(|_| matches!(self.waiting[at].work, Work::Message { .. }))
        else {
            return Err(DriverError::InvalidDecision(
                "the running turn cannot take a message now".into(),
            ));
        };
        let waiting = self.waiting.remove(at).expect("found above");
        out.push(self.steer_rpc(waiting, target, false));
        Ok(out)
    }

    /// Drop a message this driver still holds, so it is never sent.
    pub fn cancel_queued(&mut self, queued_id: &str) -> Result<Vec<Effect>, DriverError> {
        if let Some(at) = self
            .waiting
            .iter()
            .position(|w| w.ids.message_id == queued_id)
        {
            let waiting = self.waiting.remove(at).expect("found above");
            return Ok(waiting.unqueued().into_iter().collect());
        }
        if self.starting_queued.as_deref() == Some(queued_id)
            || self.calls.values().any(|call| {
                matches!(call, Call::Steer { waiting, .. } if waiting.ids.message_id == queued_id)
            })
        {
            return Err(DriverError::QueuedInFlight(queued_id.to_owned()));
        }
        Err(DriverError::UnknownQueued(queued_id.to_owned()))
    }

    /// Compact the conversation (`thread/compact/start`). Held while a turn
    /// runs or before the thread is open, and sent when Codex is free.
    pub fn compact(&mut self) -> Vec<Effect> {
        if self.open_error.is_some() {
            return Vec::new();
        }
        self.compact_held = true;
        let mut out = Vec::new();
        self.pump(&mut out);
        out
    }

    /// Run a skill Codex listed, with no further text.
    pub fn run_skill(&mut self, name: &str) -> Result<Vec<Effect>, DriverError> {
        if !self.skills.iter().any(|(n, _)| n == name) {
            return Err(DriverError::InvalidDecision(format!("no skill {name}")));
        }
        self.send_message(&UserMessage {
            text: format!("${name}"),
            ..Default::default()
        })
    }

    /// Submit a message, numbering it and its turn here.
    pub fn send_message(&mut self, msg: &UserMessage) -> Result<Vec<Effect>, DriverError> {
        self.own_sends += 1;
        let n = self.own_sends;
        let ids = SendIds {
            message_id: scoped(&self.options.id_scope, &format!("user-{n}")),
            turn_id: scoped(&self.options.id_scope, &format!("turn-{n}")),
        };
        self.send_with_ids(ids, msg)
    }

    /// Submit a message under IDs the host chose. It runs as the next turn;
    /// until then it is held here and shown only once sent.
    pub fn send_with_ids(
        &mut self,
        ids: SendIds,
        msg: &UserMessage,
    ) -> Result<Vec<Effect>, DriverError> {
        let paths = msg
            .attachments
            .iter()
            .map(|attachment| self.absolute(&attachment.path))
            .collect();
        self.send_with_paths(ids, msg, paths)
    }

    fn send_with_paths(
        &mut self,
        ids: SendIds,
        msg: &UserMessage,
        paths: Vec<String>,
    ) -> Result<Vec<Effect>, DriverError> {
        if msg.text.trim().is_empty() && msg.attachments.is_empty() && msg.mentions.is_empty() {
            return Err(DriverError::EmptyMessage);
        }
        if !msg.attachments.is_empty() && self.models_read && !self.takes_images() {
            return Err(DriverError::InvalidDecision(format!(
                "{} does not take images",
                self.current_model.as_deref().unwrap_or("this model")
            )));
        }
        let (command, rest) = slash_command(&msg.text);
        let work = match command {
            Some("goal") => {
                if !msg.attachments.is_empty() || !msg.mentions.is_empty() {
                    return Err(DriverError::InvalidDecision("/goal takes text only".into()));
                }
                Work::Goal {
                    command: GoalCommand::parse(rest),
                    message: msg.clone(),
                }
            }
            Some("compact")
                if msg.attachments.is_empty() && msg.mentions.is_empty() && rest.is_empty() =>
            {
                Work::Compact(msg.clone())
            }
            Some("review") if msg.attachments.is_empty() && msg.mentions.is_empty() => {
                Work::Review {
                    instructions: (!rest.is_empty()).then(|| rest.to_owned()),
                    message: msg.clone(),
                }
            }
            Some("compact" | "review") => {
                return Err(DriverError::InvalidDecision(
                    "Use /compact or /review [instructions] without attachments or mentions."
                        .into(),
                ));
            }
            Some(name)
                if self.skills_read
                    && !name.contains('/')
                    && !self.skills.iter().any(|(skill, _)| skill == name) =>
            {
                return Err(DriverError::InvalidDecision(format!(
                    "/{name} is not available in Codex managed chat."
                )));
            }
            _ => Work::Message {
                message: msg.clone(),
                paths,
            },
        };
        self.waiting.push_back(Waiting {
            ids,
            work,
            tracked: false,
        });
        let mut out = Vec::new();
        self.pump(&mut out);
        Ok(out)
    }

    // ---- plumbing -------------------------------------------------------

    fn call(&mut self, kind: Call, method: &str, params: Value) -> Effect {
        self.next_id += 1;
        self.calls.insert(self.next_id.to_string(), kind);
        Effect::Write(json!({"id": self.next_id, "method": method, "params": params}))
    }

    fn read(&mut self, kind: Read, method: &str, params: Value) -> Effect {
        self.next_read += 1;
        let id = format!("session-{}", self.next_read);
        self.calls.insert(id.clone(), Call::Read(kind));
        Effect::Write(json!({"id": id, "method": method, "params": params}))
    }

    fn turn(&self) -> Option<String> {
        self.turns.current().map(str::to_owned)
    }

    fn takes_images(&self) -> bool {
        self.selected_model()
            .and_then(|id| self.models.iter().find(|m| m.id == id))
            .is_some_and(|m| m.images)
    }

    fn selected_model(&self) -> Option<&str> {
        self.held
            .model
            .as_deref()
            .or_else(|| {
                self.in_flight_settings()
                    .and_then(|settings| settings.model.as_deref())
            })
            .or(self.current_model.as_deref())
    }

    fn selected_mode(&self) -> Option<Mode> {
        self.held
            .mode
            .or_else(|| self.in_flight_settings().and_then(|settings| settings.mode))
            .or(self.current_mode)
    }

    fn session(&self, update: SessionInfoUpdate) -> Effect {
        Effect::event(Event::SessionInfo {
            session: Box::new(update),
        })
    }

    fn capabilities_event(&self, before: bool, out: &mut Vec<Effect>) {
        if self.takes_images() != before {
            out.push(Effect::event(Event::Capabilities {
                capabilities: self.capabilities(),
            }));
        }
    }

    /// The current model, after a change; tells clients and the thread.
    fn model_changed(&mut self, model: String, out: &mut Vec<Effect>) {
        if self.current_model.as_deref() == Some(model.as_str()) {
            return;
        }
        let images = self.takes_images();
        self.current_model = Some(model.clone());
        out.push(self.session(SessionInfoUpdate {
            current_model: self.selected_model().map(str::to_owned),
            ..Default::default()
        }));
        if self.thread.model.as_deref() != Some(model.as_str()) {
            self.thread.model = Some(model);
            out.push(Effect::event(Event::Thread {
                thread: self.thread.clone(),
            }));
        }
        self.capabilities_event(images, out);
    }

    /// Codex's input items for a message: the text, each image as a
    /// `localImage`, each mention as a `mention`, a listed skill as `skill`.
    fn input(&self, msg: &UserMessage, paths: &[String]) -> Vec<Value> {
        let mut input = Vec::new();
        let (command, rest) = slash_command(&msg.text);
        let slash_skill = command.filter(|name| self.skills.iter().any(|(skill, _)| skill == name));
        let text = match slash_skill {
            Some(name) if rest.is_empty() => format!("${name}"),
            Some(name) => format!("${name} {rest}"),
            None => msg.text.clone(),
        };
        if !text.is_empty() {
            input.push(json!({"type": "text", "text": text, "text_elements": []}));
        }
        for path in paths {
            input.push(json!({"type": "localImage", "path": path}));
        }
        for mention in &msg.mentions {
            let path = self.absolute(&mention.path);
            let name = mention
                .path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(&mention.path);
            input.push(json!({"type": "mention", "name": name, "path": path}));
        }
        if let Some(name) = text
            .strip_prefix('$')
            .map(|s| s.split(char::is_whitespace).next().unwrap_or(""))
            && let Some((name, path)) = self.skills.iter().find(|(n, _)| n == name)
        {
            input.push(json!({"type": "skill", "name": name, "path": path}));
        }
        if (command.is_none() || slash_skill.is_some())
            && let Some(context) = msg.sender_context()
        {
            input.push(json!({"type": "text", "text": context, "text_elements": []}));
        }
        input
    }

    fn absolute(&self, path: &str) -> String {
        if path.starts_with('/') || self.options.cwd.is_empty() {
            path.to_owned()
        } else {
            format!("{}/{}", self.options.cwd.trim_end_matches('/'), path)
        }
    }

    fn pump(&mut self, out: &mut Vec<Effect>) {
        if let Some(error) = self.open_error.clone() {
            self.unsent = None;
            self.compact_held = false;
            self.compacting = false;
            if let Some(turn_id) = self.turns.finish() {
                out.push(failed(turn_id, &error));
            }
            while let Some(waiting) = self.waiting.pop_front() {
                out.extend(waiting.unqueued());
                let turn_id = waiting.ids.turn_id.clone();
                out.push(Effect::event(Event::Item {
                    item: waiting.item(),
                }));
                out.push(Effect::event(Event::TurnStarted {
                    started_at_ms: None,
                    turn_id: turn_id.clone(),
                }));
                out.push(failed(turn_id, &error));
            }
            return;
        }
        let Some(thread_id) = self.thread_id.clone() else {
            // Nothing can be sent yet; a message waits as the turn to come.
            self.begin_next(out);
            return;
        };
        if self.steering()
            || self.in_flight_settings().is_some()
            || self
                .calls
                .values()
                .any(|call| matches!(call, Call::ProbeSandbox { .. }))
        {
            return;
        }
        if self.turns.current().is_none() && !self.compacting && self.compact_held {
            self.compact_held = false;
            self.compacting = true;
            out.push(self.call(
                Call::Compact,
                "thread/compact/start",
                json!({"threadId": thread_id}),
            ));
            return;
        }
        if self.compacting {
            return;
        }
        if self.calls.values().any(|call| {
            matches!(
                call,
                Call::Goal {
                    message_id: Some(_),
                    ..
                }
            )
        }) {
            return;
        }
        if self.turn().is_none()
            && let Some(Waiting {
                work: Work::Goal { .. },
                ..
            }) = self.waiting.front()
            && let Some(waiting) = self.waiting.pop_front()
            && let Work::Goal { command, .. } = waiting.work
        {
            out.extend(waiting.tracked.then(|| {
                Effect::event(Event::Unqueued {
                    id: waiting.ids.message_id.clone(),
                })
            }));
            out.push(self.goal_request(&thread_id, command, Some(waiting.ids.message_id)));
            return;
        }
        self.begin_next(out);
        // Stopped before it was ever sent: end it here.
        if self.unsent.is_some() && self.turns.interrupting {
            self.unsent = None;
            self.end_turn(TurnStatus::Interrupted, None, out);
            return;
        }
        match self.unsent.take() {
            Some(Work::Message {
                message: msg,
                paths,
            }) => {
                let slash = slash_command(&msg.text)
                    .0
                    .filter(|name| !name.contains('/'));
                if (!msg.attachments.is_empty() && !self.models_read)
                    || (slash.is_some() && !self.skills_read)
                {
                    self.unsent = Some(Work::Message {
                        message: msg,
                        paths,
                    });
                    return;
                }
                if let Some(name) = slash
                    && !self.skills.iter().any(|(skill, _)| skill == name)
                {
                    self.end_turn(
                        TurnStatus::Failed,
                        Some(format!("/{name} is not available in Codex managed chat.")),
                        out,
                    );
                    return;
                }
                if !msg.attachments.is_empty() && !self.takes_images() {
                    self.end_turn(
                        TurnStatus::Failed,
                        Some("The model for this turn does not take images.".into()),
                        out,
                    );
                    return;
                }
                let mut params = json!({"threadId": thread_id, "input": self.input(&msg, &paths)});
                let settings = std::mem::take(&mut self.held);
                if let Some(model) = &settings.model {
                    params["model"] = model.clone().into();
                    if let Some(effort) = self.effort_for(model) {
                        params["effort"] = effort.into();
                    }
                }
                let mode = settings.mode.or(self.current_mode);
                let approval_mode = if self.options.codex_sandbox.is_some() {
                    mode
                } else {
                    settings.mode
                };
                if let Some(mode) = approval_mode {
                    params["approvalPolicy"] = mode.approval_policy().into();
                }
                if let Some(policy) = self.turn_sandbox(mode) {
                    params["sandboxPolicy"] = policy;
                }
                if (mode == Some(Mode::Plan) || self.current_mode == Some(Mode::Plan))
                    && let Some(model) = settings.model.as_ref().or(self.current_model.as_ref())
                {
                    let collaboration = if mode == Some(Mode::Plan) {
                        "plan"
                    } else {
                        "default"
                    };
                    params["collaborationMode"] = json!({
                        "mode": collaboration,
                        "settings": {
                            "model": model,
                            "reasoning_effort": self.effort_for(model),
                        },
                    });
                }
                out.push(self.call(Call::StartTurn(settings), "turn/start", params));
            }
            Some(Work::Review { instructions, .. }) => {
                let target = match instructions {
                    Some(instructions) => json!({"type": "custom", "instructions": instructions}),
                    None => json!({"type": "uncommittedChanges"}),
                };
                let params = json!({"threadId": thread_id, "target": target});
                out.push(self.call(Call::StartTurn(Settings::default()), "review/start", params));
            }
            Some(Work::Compact(_)) => {
                self.compacting = true;
                out.push(self.call(
                    Call::Compact,
                    "thread/compact/start",
                    json!({"threadId": thread_id}),
                ));
            }
            Some(Work::Goal { .. }) => unreachable!("goals are handled before opening a turn"),
            None => {}
        }
    }

    /// Open the next waiting message's turn, if Codex is free.
    fn begin_next(&mut self, out: &mut Vec<Effect>) {
        if self.unsent.is_some() || self.turns.current().is_some() || self.compacting {
            return;
        }
        if matches!(
            self.waiting.front().map(|waiting| &waiting.work),
            Some(Work::Goal { .. })
        ) {
            return;
        }
        let Some(waiting) = self.waiting.pop_front() else {
            return;
        };
        let item = waiting.item();
        self.turns
            .submit_message(waiting.ids.clone(), waiting.message())
            .expect("validated when submitted");
        if waiting.tracked {
            self.starting_queued = Some(waiting.ids.message_id.clone());
        }
        let (turn_id, _) = self.turns.next().expect("just submitted");
        out.push(Effect::event(Event::Item { item }));
        out.push(Effect::event(Event::TurnStarted {
            turn_id,
            started_at_ms: None,
        }));
        self.unsent = Some(waiting.work);
    }

    /// The effort to send with a new model: the thread's own when the model
    /// takes it, else the model's default.
    fn effort_for(&self, model: &str) -> Option<String> {
        let info = self.models.iter().find(|m| m.id == model);
        match (&self.effort, info) {
            (Some(effort), Some(info)) if info.efforts.contains(effort) => Some(effort.clone()),
            (Some(effort), None) => Some(effort.clone()),
            (_, Some(info)) => info.default_effort.clone(),
            (None, None) => None,
        }
    }

    fn finish_queued_start(&mut self, out: &mut Vec<Effect>) {
        if let Some(id) = self.starting_queued.take() {
            out.push(Effect::event(Event::Unqueued { id }));
        }
    }

    fn end_turn(&mut self, status: TurnStatus, error: Option<String>, out: &mut Vec<Effect>) {
        self.finish_queued_start(out);
        let interrupted = self.turns.interrupting;
        self.interrupt_sent = false;
        self.native_turn = None;
        self.compacting = false;
        self.pending.clear();
        if let Some(turn_id) = self.turns.finish() {
            let status = if interrupted && status != TurnStatus::Completed {
                TurnStatus::Interrupted
            } else {
                status
            };
            let error = if status == TurnStatus::Failed {
                error
            } else {
                None
            };
            let failure = (status == TurnStatus::Failed)
                .then(|| self.failure.take().unwrap_or(FailureKind::Other));
            self.failure = None;
            out.push(Effect::event(Event::TurnEnded {
                stop_reason: None,
                ended_at_ms: None,
                failure,
                retry_at_ms: (failure == Some(FailureKind::UsageLimit))
                    .then_some(self.limit_reset_at_ms)
                    .flatten(),
                turn_id,
                status,
                error,
                usage: None,
            }));
        }
        self.pump(out);
    }

    fn response(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let Some(call) = id_key(&frame["id"]).and_then(|id| self.calls.remove(&id)) else {
            return;
        };
        let error = frame
            .get("error")
            .map(|e| str_at(e, "message").to_owned())
            .map(|m| {
                if m.is_empty() {
                    "request failed".to_owned()
                } else {
                    m
                }
            });
        let result = &frame["result"];
        match call {
            Call::Initialize => {
                if let Some(error) = error {
                    self.open_failed(format!("Codex could not start: {error}"), out);
                    return;
                }
                self.initialized = true;
                out.push(Effect::Write(json!({"method": "initialized"})));
                if self.options.restore_only && self.options.resume.is_none() {
                    out.push(self.offers());
                    out.push(self.read(Read::Models, SESSION_READS[0], json!({})));
                } else {
                    out.push(self.begin_open());
                }
            }
            Call::ProbeSandbox { open_thread } => {
                if error.is_none() {
                    self.thread_sandbox = reported_sandbox(result);
                    let thread_id = str_at(&result["thread"], "id");
                    if !thread_id.is_empty() {
                        out.push(self.call(
                            Call::Other,
                            "thread/unsubscribe",
                            json!({"threadId": thread_id}),
                        ));
                    }
                }
                if open_thread {
                    out.push(self.open_thread());
                } else {
                    self.pump(out);
                }
            }
            Call::OpenThread => {
                if let Some(error) = error {
                    self.open_failed(format!("Codex could not open the session: {error}"), out);
                    return;
                }
                let id = str_at(&result["thread"], "id").to_owned();
                if id.is_empty() {
                    self.open_failed("Codex returned no session id".into(), out);
                    return;
                }
                self.opened(id, result, out);
            }
            Call::VerifyResumeScope => {
                let thread = &result["thread"];
                let cwd = str_at(thread, "cwd");
                if let Some(error) = error {
                    self.open_failed(format!("Codex could not look up the session: {error}"), out);
                } else if cwd.is_empty() || thread["id"].as_str() != self.options.resume.as_deref()
                {
                    self.open_failed("Codex could not confirm the session scope.".into(), out);
                } else {
                    self.native_cwd = Some(cwd.to_owned());
                    out.push(self.open_thread());
                }
            }
            Call::PersistFresh => {
                if let Some(error) = error {
                    self.open_failed(
                        format!("Codex could not save the new session: {error}"),
                        out,
                    );
                }
            }
            Call::ListSessions(request_id) => {
                let result = match (error, result["data"].as_array()) {
                    (Some(error), _) => Err(error),
                    (None, None) => Err("Codex returned an invalid thread list.".into()),
                    (None, Some(threads)) => Ok(threads
                        .iter()
                        .filter(|thread| {
                            thread["parentThreadId"].is_null()
                                && thread["agentRole"].is_null()
                                && thread["ephemeral"].as_bool() != Some(true)
                        })
                        .filter_map(|thread| {
                            Some(NativeSession {
                                id: thread["id"].as_str()?.to_owned(),
                                cwd: thread["cwd"].as_str()?.to_owned(),
                                label: ["name", "preview"]
                                    .into_iter()
                                    .map(|key| str_at(thread, key))
                                    .find(|label| !label.is_empty())
                                    .unwrap_or_default()
                                    .to_owned(),
                            })
                        })
                        .collect()),
                };
                out.push(Effect::NativeSessions { request_id, result });
            }
            Call::History => {
                if let Some(error) = error {
                    self.open_failed(
                        format!("Codex could not read the resumed history: {error}"),
                        out,
                    );
                    return;
                }
                let Some(turns) = result["data"].as_array() else {
                    self.open_failed("Codex returned an invalid history page.".into(), out);
                    return;
                };
                self.history_turns += turns.len();
                let mut truncated = false;
                let items = history_items(&self.options.id_scope, turns.iter().rev());
                for item in items.into_iter().rev() {
                    if self.history.len() == MAX_NATIVE_HISTORY_ITEMS {
                        truncated = true;
                        break;
                    }
                    self.history.push_front(item);
                }
                let next = result["nextCursor"].as_str().filter(|_| !turns.is_empty());
                if let Some(cursor) = next
                    && self.history_turns < MAX_NATIVE_HISTORY_TURNS
                    && self.history.len() < MAX_NATIVE_HISTORY_ITEMS
                {
                    out.push(self.history_page(Some(cursor)));
                } else {
                    let history = std::mem::take(&mut self.history);
                    out.push(Effect::NativeHistory {
                        items: history.into(),
                        limited: truncated || next.is_some(),
                    });
                }
            }
            Call::Goal { message_id, clear } => {
                let goal = if clear && result["cleared"].is_boolean() {
                    Some(GoalState::default())
                } else {
                    result.get("goal").and_then(native_goal)
                };
                if let Some(goal) = &goal {
                    self.report_goal(goal.clone(), out);
                }
                if let Some(message_id) = message_id {
                    let error = error.or_else(|| {
                        goal.is_none()
                            .then(|| "Codex did not confirm the goal state.".into())
                    });
                    let text = match (&error, goal.and_then(|goal| goal.current)) {
                        (Some(error), _) => error.clone(),
                        (None, Some(goal)) => format!("Goal {}: {}", goal.status, goal.objective),
                        (None, None) => "No goal is set.".into(),
                    };
                    let level = if error.is_some() {
                        NoticeLevel::Error
                    } else {
                        NoticeLevel::Info
                    };
                    out.push(self.notice(message_id.clone(), level, &text, None));
                    out.push(Effect::ControlComplete { message_id, error });
                }
                self.pump(out);
            }
            Call::StartTurn(settings) => match error {
                Some(error) => {
                    out.push(self.selection());
                    out.push(Effect::event(Event::Capabilities {
                        capabilities: self.capabilities(),
                    }));
                    if settings != Settings::default() {
                        let id =
                            scoped(&self.options.id_scope, &format!("settings-{}", frame["id"]));
                        out.push(self.notice(id, NoticeLevel::Error, &error, None));
                    }
                    self.end_turn(TurnStatus::Failed, Some(error), out);
                }
                None => {
                    self.finish_queued_start(out);
                    let id = str_at(&result["turn"], "id");
                    if self.turns.current().is_some()
                        && self.native_turn.is_none()
                        && !id.is_empty()
                    {
                        self.native_turn = Some(id.to_owned());
                    }
                    self.settings_applied(settings, out);
                    // A stop that arrived before the turn had an ID.
                    if self.turns.interrupting && !self.interrupt_sent {
                        out.extend(self.interrupt());
                    }
                    self.pump(out);
                }
            },
            Call::Steer {
                waiting,
                turn_id,
                expected_native,
                host_fallback,
            } => {
                if frame["error"].is_object() && frame.get("result").is_none() {
                    if host_fallback {
                        out.push(Effect::Steer {
                            message_id: waiting.ids.message_id,
                            outcome: super::SteerOutcome::QueuedForNextTurn,
                            fallback: true,
                        });
                    } else {
                        self.waiting.push_front(*waiting);
                    }
                } else if result["turnId"].as_str() == Some(expected_native.as_str()) {
                    out.extend(waiting.unqueued());
                    let mut item = waiting.item();
                    item.turn_id = Some(turn_id);
                    out.push(Effect::event(Event::Item { item }));
                } else if host_fallback {
                    out.push(Effect::Steer {
                        message_id: waiting.ids.message_id,
                        outcome: super::SteerOutcome::Uncertain,
                        fallback: false,
                    });
                } else {
                    out.extend(waiting.unqueued());
                }
                self.pump(out);
            }
            Call::Compact => {
                if let Some(error) = error {
                    if self.turns.current().is_some() {
                        self.end_turn(TurnStatus::Failed, Some(error), out);
                    } else {
                        self.compacting = false;
                        let id =
                            scoped(&self.options.id_scope, &format!("compact-{}", frame["id"]));
                        out.push(self.notice(id, NoticeLevel::Error, &error, None));
                        self.pump(out);
                    }
                }
            }
            Call::Read(read) => {
                self.models_read |= matches!(read, Read::Models);
                self.skills_read |= matches!(read, Read::Skills);
                if error.is_none() {
                    self.read_result(read, result, out);
                }
                if matches!(read, Read::Models | Read::Skills) {
                    self.pump(out);
                }
            }
            Call::Other => {}
        }
    }

    /// Read the normal policy from an ephemeral thread so a Plan chat can
    /// restore it when leaving the read-only Plan sandbox.
    fn probe_sandbox(&mut self, open_thread: bool) -> Effect {
        let mut params = json!({"cwd": self.options.cwd, "ephemeral": true});
        if let Some(sandbox) = self.options.codex_sandbox {
            params["sandbox"] = sandbox.thread_value().into();
        }
        self.call(Call::ProbeSandbox { open_thread }, "thread/start", params)
    }

    fn begin_open(&mut self) -> Effect {
        if self.options.permission == PermissionMode::Plan && !self.options.restore_only {
            self.probe_sandbox(true)
        } else {
            self.open_thread()
        }
    }

    fn selection(&self) -> Effect {
        self.session(SessionInfoUpdate {
            current_model: self.selected_model().map(str::to_owned),
            current_mode: self.selected_mode().map(|mode| mode.id().to_owned()),
            ..Default::default()
        })
    }

    fn offers(&self) -> Effect {
        self.session(SessionInfoUpdate {
            current_model: self.selected_model().map(str::to_owned),
            modes: Some(
                Mode::ALL
                    .into_iter()
                    .chain((self.options.permission == PermissionMode::Plan).then_some(Mode::Plan))
                    .map(|m| ModeOption {
                        id: m.id().to_owned(),
                        label: m.label().to_owned(),
                        description: None,
                    })
                    .collect(),
            ),
            current_mode: self.selected_mode().map(|m| m.id().to_owned()),
            commands: Some(self.commands()),
            ..Default::default()
        })
    }

    fn open_thread(&mut self) -> Effect {
        let mut params = json!({"cwd": self.options.cwd});
        if let Some(note) = &self.options.workspace_instructions {
            params["developerInstructions"] = note.clone().into();
        }
        let mode = Mode::from_permission(self.options.permission);
        if let Some(mode) = mode {
            params["approvalPolicy"] = mode.approval_policy().into();
        }
        let sandbox = if mode == Some(Mode::Plan) {
            Some(CodexSandbox::ReadOnly)
        } else {
            self.options.codex_sandbox
        };
        if let Some(sandbox) = sandbox {
            params["sandbox"] = sandbox.thread_value().into();
        }
        if let Some(model) = &self.options.model {
            params["model"] = model.clone().into();
        }
        match &self.options.resume {
            Some(thread_id) => {
                if self.options.import_history && self.native_cwd.is_none() {
                    return self.call(
                        Call::VerifyResumeScope,
                        "thread/read",
                        json!({
                            "threadId": thread_id, "includeTurns": false,
                        }),
                    );
                }
                params["threadId"] = thread_id.clone().into();
                params["excludeTurns"] = (!self.options.import_history).into();
                self.call(Call::OpenThread, "thread/resume", params)
            }
            None => self.call(Call::OpenThread, "thread/start", params),
        }
    }

    fn turn_sandbox(&self, mode: Option<Mode>) -> Option<Value> {
        if mode == Some(Mode::Plan) {
            return Some(CodexSandbox::ReadOnly.turn_policy());
        }
        if let Some(configured) = self.options.codex_sandbox {
            return Some(
                self.thread_sandbox
                    .as_ref()
                    .filter(|policy| policy["type"] == configured.policy_type())
                    .cloned()
                    .unwrap_or_else(|| configured.turn_policy()),
            );
        }
        // Turn overrides persist on the server. Undo our Plan override with
        // the original policy, if Codex reported one.
        if self.current_mode == Some(Mode::Plan) {
            return self.thread_sandbox.clone();
        }
        None
    }

    /// The thread is open: record what Codex says it runs with, read the
    /// rest of the session, and send what is waiting.
    fn opened(&mut self, id: String, result: &Value, out: &mut Vec<Effect>) {
        self.thread_id = Some(id.clone());
        self.native_cwd = result["thread"]["cwd"].as_str().map(str::to_owned);
        let model = str_at(result, "model");
        let effort = str_at(result, "reasoningEffort");
        if !effort.is_empty() {
            self.effort = Some(effort.to_owned());
        }
        if !model.is_empty() {
            self.current_model = Some(model.to_owned());
        }
        let thread = Thread {
            agent_version: self.options.agent_version.clone(),
            driver: DriverKind::Codex,
            native_session_id: Some(id),
            model: self.current_model.clone().or(self.thread.model.clone()),
        };
        if thread != self.thread {
            self.thread = thread.clone();
            out.push(Effect::event(Event::Thread { thread }));
        }
        if self.options.resume.is_some() && self.options.import_history {
            if result["thread"]["historyMode"] == "paginated" {
                out.push(self.history_page(None));
            } else if let Some(turns) = result["thread"]["turns"].as_array() {
                let skipped_turns = turns.len().saturating_sub(MAX_NATIVE_HISTORY_TURNS);
                let mut items = history_items(&self.options.id_scope, &turns[skipped_turns..]);
                let skipped_items = items.len().saturating_sub(MAX_NATIVE_HISTORY_ITEMS);
                items.drain(..skipped_items);
                out.push(Effect::NativeHistory {
                    items,
                    limited: skipped_turns != 0 || skipped_items != 0,
                });
            }
        }
        if self.options.persist_fresh && self.options.resume.is_none() {
            // Codex has no rollout to resume until its first persisted operation.
            // A native title materializes the thread without writing a message.
            out.push(self.call(
                Call::PersistFresh,
                "thread/name/set",
                json!({
                    "threadId": self.thread_id,
                    "name": "New session",
                }),
            ));
        }
        let approval = result["approvalPolicy"].as_str().unwrap_or("");
        if self.options.permission != PermissionMode::Plan {
            self.thread_sandbox = reported_sandbox(result);
            if let Some(mode) = Mode::from_policy(approval) {
                self.current_mode = Some(mode);
            } else if !approval.is_empty() {
                self.current_mode = None;
            }
        }
        out.push(self.offers());
        let cwd = self.options.cwd.clone();
        out.push(self.read(Read::Models, SESSION_READS[0], json!({})));
        out.push(self.read(Read::Skills, SESSION_READS[1], json!({"cwds": [cwd]})));
        out.push(self.read(Read::Account, SESSION_READS[2], json!({})));
        out.push(self.read(Read::RateLimits, SESSION_READS[3], Value::Null));
        out.push(self.read(Read::Mcp, SESSION_READS[4], json!({})));
        if self
            .options
            .agent_version
            .as_deref()
            .and_then(super::version_parts)
            .is_some_and(|version| version.as_slice() >= &[0, 173, 0])
        {
            let thread_id = self.thread_id.clone().expect("set above");
            out.push(self.goal_request(&thread_id, GoalCommand::Read, None));
        }
        self.pump(out);
    }

    fn history_page(&mut self, cursor: Option<&str>) -> Effect {
        let mut params = json!({
            "threadId": self.thread_id,
            "sortDirection": "desc",
            "itemsView": "full",
            "limit": 100,
        });
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        self.call(Call::History, "thread/turns/list", params)
    }

    fn goal_request(
        &mut self,
        thread: &str,
        command: GoalCommand,
        message_id: Option<String>,
    ) -> Effect {
        let mut params = json!({"threadId": thread});
        let clear = command == GoalCommand::Clear;
        if command != GoalCommand::Read {
            params["origin"] = "user".into();
        }
        let method = match command {
            GoalCommand::Read => "thread/goal/get",
            GoalCommand::Clear => "thread/goal/clear",
            GoalCommand::Set(objective) => {
                params["objective"] = objective.into();
                params["status"] = "active".into();
                "thread/goal/set"
            }
            GoalCommand::Pause | GoalCommand::Resume => {
                params["status"] = if command == GoalCommand::Pause {
                    "paused"
                } else {
                    "active"
                }
                .into();
                "thread/goal/set"
            }
        };
        self.call(Call::Goal { message_id, clear }, method, params)
    }

    fn report_goal(&mut self, goal: GoalState, out: &mut Vec<Effect>) {
        let commands = if self.goal_supported {
            None
        } else {
            self.goal_supported = true;
            Some(self.commands())
        };
        out.push(self.session(SessionInfoUpdate {
            goal: Some(goal),
            commands,
            ..Default::default()
        }));
    }

    /// Codex started a turn with held settings: they are now current.
    fn settings_applied(&mut self, settings: Settings, out: &mut Vec<Effect>) {
        if let Some(model) = settings.model {
            if let Some(effort) = self.effort_for(&model) {
                self.effort = Some(effort);
            }
            self.model_changed(model, out);
        }
        if let Some(mode) = settings.mode
            && self.current_mode != Some(mode)
        {
            self.current_mode = Some(mode);
            out.push(self.session(SessionInfoUpdate {
                current_mode: self.selected_mode().map(|mode| mode.id().to_owned()),
                ..Default::default()
            }));
        }
    }

    fn commands(&self) -> Vec<SessionCommand> {
        let mut commands = vec![
            SessionCommand {
                name: "compact".into(),
                description: "Summarize the conversation to free context".into(),
                argument_hint: None,
                kind: CommandKind::Command,
            },
            SessionCommand {
                name: "review".into(),
                description: "Review the current changes".into(),
                argument_hint: Some("[instructions]".into()),
                kind: CommandKind::Command,
            },
        ];
        if self.goal_supported {
            commands.push(SessionCommand {
                name: "goal".into(),
                description: "Show or change the session goal".into(),
                argument_hint: Some("[objective | pause | resume | clear]".into()),
                kind: CommandKind::Command,
            });
        }
        for (name, _) in &self.skills {
            if commands.iter().all(|c| c.name != *name) {
                let description = self
                    .skill_descriptions
                    .get(name)
                    .cloned()
                    .unwrap_or_default();
                commands.push(SessionCommand {
                    name: name.clone(),
                    description,
                    argument_hint: None,
                    kind: CommandKind::Skill,
                });
            }
        }
        super::driver::session_commands(&mut commands);
        commands
    }

    fn read_result(&mut self, read: Read, result: &Value, out: &mut Vec<Effect>) {
        match read {
            Read::Models => {
                let images = self.takes_images();
                let list = result["data"].as_array().cloned().unwrap_or_default();
                let shown: Vec<&Value> = list
                    .iter()
                    .filter(|m| !m["hidden"].as_bool().unwrap_or(false))
                    .collect();
                self.models = list
                    .iter()
                    .map(|m| ModelInfo {
                        id: str_at(m, "id").to_owned(),
                        images: m["inputModalities"]
                            .as_array()
                            .is_some_and(|kinds| kinds.iter().any(|k| k == "image")),
                        selectable: m["hidden"] != true,
                        efforts: m["supportedReasoningEfforts"]
                            .as_array()
                            .map(|efforts| {
                                efforts
                                    .iter()
                                    .map(|e| str_at(e, "reasoningEffort").to_owned())
                                    .collect()
                            })
                            .unwrap_or_default(),
                        default_effort: m["defaultReasoningEffort"].as_str().map(str::to_owned),
                    })
                    .collect();
                let models = shown
                    .iter()
                    .map(|m| {
                        let id = str_at(m, "id");
                        let label = str_at(m, "displayName");
                        let description = str_at(m, "description");
                        ModelOption {
                            id: id.to_owned(),
                            label: if label.is_empty() { id } else { label }.to_owned(),
                            description: (!description.is_empty()).then(|| description.to_owned()),
                        }
                    })
                    .collect();
                out.push(self.session(SessionInfoUpdate {
                    models: Some(models),
                    current_model: self.selected_model().map(str::to_owned),
                    ..Default::default()
                }));
                self.capabilities_event(images, out);
            }
            Read::Skills => {
                self.skills.clear();
                self.skill_descriptions.clear();
                for group in result["data"].as_array().into_iter().flatten() {
                    for skill in group["skills"].as_array().into_iter().flatten() {
                        let name = str_at(skill, "name");
                        let enabled = skill["enabled"].as_bool().unwrap_or(true);
                        if name.is_empty() || !enabled || self.skills.iter().any(|(n, _)| n == name)
                        {
                            continue;
                        }
                        self.skills
                            .push((name.to_owned(), str_at(skill, "path").to_owned()));
                        self.skill_descriptions
                            .insert(name.to_owned(), str_at(skill, "description").to_owned());
                    }
                }
                out.push(self.session(SessionInfoUpdate {
                    commands: Some(self.commands()),
                    ..Default::default()
                }));
            }
            Read::Account => {
                let account = &result["account"];
                if account.is_object() {
                    out.push(self.session(SessionInfoUpdate {
                        account: Some(Account {
                            label: account_label(str_at(account, "type")),
                            plan: plan(str_at(account, "planType")),
                        }),
                        ..Default::default()
                    }));
                }
            }
            Read::RateLimits => {
                if let Some(limit) = rate_limit(&result["rateLimits"]) {
                    self.limit_reset_at_ms = limit.resets_at_ms;
                    out.push(self.session(SessionInfoUpdate {
                        rate_limit: Some(limit),
                        ..Default::default()
                    }));
                }
            }
            Read::Mcp => {
                for server in result["data"].as_array().into_iter().flatten() {
                    let name = str_at(server, "name");
                    if name.is_empty() {
                        continue;
                    }
                    let status = if str_at(server, "authStatus") == "notLoggedIn" {
                        McpServerStatus::NeedsAuth
                    } else if !server["toolsError"].is_null() {
                        McpServerStatus::Failed
                    } else if let Some(known) = self.mcp.iter().find(|s| s.name == name) {
                        known.status
                    } else {
                        McpServerStatus::Connected
                    };
                    self.set_mcp(name, status);
                }
                out.push(self.session(SessionInfoUpdate {
                    mcp_servers: Some(self.mcp.clone()),
                    ..Default::default()
                }));
            }
        }
    }

    fn set_mcp(&mut self, name: &str, status: McpServerStatus) {
        match self.mcp.iter_mut().find(|s| s.name == name) {
            Some(server) => server.status = status,
            None => self.mcp.push(McpServer {
                name: name.to_owned(),
                status,
            }),
        }
    }

    fn open_failed(&mut self, error: String, out: &mut Vec<Effect>) {
        out.push(Effect::event(Event::Item {
            item: Item::new(
                scoped(&self.options.id_scope, "open-error"),
                None,
                ItemStatus::Completed,
                ItemBody::Notice {
                    level: NoticeLevel::Error,
                    text: error.clone(),
                },
            ),
        }));
        self.open_error = Some(error);
        self.pump(out);
    }

    fn origin(&self, params: &Value) -> Origin {
        let thread = str_at(params, "threadId");
        if thread.is_empty() || self.thread_id.as_deref() == Some(thread) {
            Origin::Main
        } else if let Some(item) = self.children.get(thread) {
            Origin::Child(item.id.clone())
        } else {
            Origin::Foreign
        }
    }

    /// A sub-agent thread seen before its start was reported: shown under a
    /// subagent item of its own.
    fn adopt(&mut self, thread: &str, out: &mut Vec<Effect>) {
        let mut item = Item::new(
            scoped(&self.options.id_scope, &format!("subagent-{thread}")),
            self.turn(),
            ItemStatus::Running,
            ItemBody::Subagent {
                title: "Subagent".into(),
                agent: None,
            },
        );
        item.started_at_ms = None;
        self.children.insert(thread.to_owned(), item.clone());
        out.push(Effect::event(Event::Item { item }));
    }

    fn subagent_activity(&mut self, native: &Value, parent: Option<String>, out: &mut Vec<Effect>) {
        let child = str_at(native, "agentThreadId").to_owned();
        if child.is_empty() {
            return;
        }
        let at = native["startedAtMs"].as_i64();
        let ended = native["completedAtMs"].as_i64().or(at);
        match str_at(native, "kind") {
            "started" => {
                if self.children.contains_key(&child) {
                    return;
                }
                let path = str_at(native, "agentPath");
                let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
                let mut item = Item::new(
                    scoped(&self.options.id_scope, str_at(native, "id")),
                    self.turn(),
                    ItemStatus::Running,
                    ItemBody::Subagent {
                        title: if name.is_empty() { "Subagent" } else { name }.to_owned(),
                        agent: None,
                    },
                );
                item.started_at_ms = at;
                item.parent_item_id = parent;
                self.children.insert(child, item.clone());
                out.push(Effect::event(Event::Item { item }));
            }
            "completed" => self.close_child(&child, ItemStatus::Completed, ended, out),
            "failed" | "errored" => self.close_child(&child, ItemStatus::Failed, ended, out),
            "interrupted" | "cancelled" => {
                self.close_child(&child, ItemStatus::Cancelled, ended, out)
            }
            _ => {}
        }
    }

    fn close_child(
        &mut self,
        child: &str,
        status: ItemStatus,
        at: Option<i64>,
        out: &mut Vec<Effect>,
    ) {
        let Some(item) = self.children.get_mut(child) else {
            return;
        };
        if item.status != ItemStatus::Running && item.status != status {
            return;
        }
        item.status = status;
        item.ended_at_ms = at.or(item.ended_at_ms);
        out.push(Effect::event(Event::Item { item: item.clone() }));
    }

    fn notice(
        &mut self,
        id: String,
        level: NoticeLevel,
        text: &str,
        parent: Option<String>,
    ) -> Effect {
        let mut item = Item::new(
            id,
            self.turn(),
            ItemStatus::Completed,
            ItemBody::Notice {
                level,
                text: text.to_owned(),
            },
        );
        item.parent_item_id = parent;
        Effect::event(Event::Item { item })
    }

    fn notification(&mut self, method: &str, params: &Value, out: &mut Vec<Effect>) {
        let mut origin = self.origin(params);
        if matches!(origin, Origin::Foreign) && method == "turn/started" {
            let root = str_at(&params["turn"], "rootTurnId");
            if !root.is_empty() && self.native_turn.as_deref() == Some(root) {
                self.adopt(str_at(params, "threadId"), out);
                origin = self.origin(params);
            }
        }
        let parent = match origin {
            Origin::Foreign => return,
            Origin::Main => None,
            Origin::Child(item) => Some(item),
        };
        let scope = self.options.id_scope.clone();
        let scope = scope.as_str();
        let delta = |out: &mut Vec<Effect>| {
            let text = str_at(params, "delta");
            if !text.is_empty() {
                out.push(Effect::event(Event::TextDelta {
                    item_id: scoped(scope, str_at(params, "itemId")),
                    text: text.to_owned(),
                }));
            }
        };
        match method {
            "item/started" | "item/completed" => {
                let native = &params["item"];
                if str_at(native, "type") == "subAgentActivity" {
                    self.subagent_activity(native, parent, out);
                    return;
                }
                if let Some(mut item) = item(scope, native, method == "item/completed", self.turn())
                {
                    item.parent_item_id = parent;
                    out.push(Effect::event(Event::Item { item }));
                }
            }
            "item/agentMessage/delta"
            | "item/plan/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
            | "item/commandExecution/outputDelta" => delta(out),
            "serverRequest/resolved" => {
                let id = scoped(scope, &request_key(&params["requestId"]));
                if let Some(mut pending) = self.pending.remove(&id) {
                    pending.request.status = RequestStatus::Resolved;
                    out.push(Effect::event(Event::Request {
                        request: pending.request,
                    }));
                }
            }
            "warning" => {
                let text = str_at(params, "message");
                if !text.is_empty() && !diagnostic_advisory(text) {
                    self.warnings += 1;
                    let id = scoped(scope, &format!("warning-{}", self.warnings));
                    out.push(self.notice(id, NoticeLevel::Warning, text, parent));
                }
            }
            "thread/goal/updated" if parent.is_none() => {
                if let Some(goal) = params.get("goal").and_then(native_goal) {
                    self.report_goal(goal, out);
                }
            }
            "thread/goal/cleared" if parent.is_none() => {
                self.report_goal(GoalState::default(), out);
            }
            "error" => {
                let text = str_at(&params["error"], "message");
                let retrying = params["willRetry"].as_bool().unwrap_or(false);
                if text.is_empty() {
                    return;
                }
                match self.turn() {
                    // One notice per turn, showing the latest attempt.
                    Some(turn) if retrying => {
                        let id = scoped(scope, &format!("retry-{turn}"));
                        out.push(self.notice(id, NoticeLevel::Warning, text, parent));
                    }
                    _ => {
                        self.warnings += 1;
                        let id = scoped(scope, &format!("error-{}", self.warnings));
                        out.push(self.notice(id, NoticeLevel::Error, text, parent));
                    }
                }
            }
            _ if parent.is_some() => {
                if method == "turn/completed" {
                    let turn = &params["turn"];
                    let status = match str_at(turn, "status") {
                        "completed" => ItemStatus::Completed,
                        "interrupted" => ItemStatus::Cancelled,
                        _ => ItemStatus::Failed,
                    };
                    let at = params["emittedAtMs"].as_i64().or_else(|| {
                        turn["completedAt"]
                            .as_i64()
                            .and_then(|s| s.checked_mul(1000))
                    });
                    self.close_child(str_at(params, "threadId"), status, at, out);
                }
                // A sub-agent's own turn start, usage and plan belong to it.
            }
            "turn/started" => {
                let id = str_at(&params["turn"], "id");
                if !id.is_empty() {
                    self.native_turn = Some(id.to_owned());
                }
                // A turn Codex opened by itself (a compaction, or a
                // continuation after background work) is still work to show.
                out.extend(self.turns.begin_unsolicited(scope));
                // Codex has registered the turn: a stop can now take effect.
                if let Some((event, _)) = self.turns.acknowledge() {
                    self.finish_queued_start(out);
                    out.push(event);
                }
                if self.turns.interrupting {
                    out.extend(self.interrupt());
                }
            }
            "turn/plan/updated" => {
                let Some(turn_id) = self.turn() else { return };
                let entries = params["plan"]
                    .as_array()
                    .map(|steps| {
                        steps
                            .iter()
                            .map(|s| PlanEntry {
                                text: str_at(s, "step").to_owned(),
                                status: match str_at(s, "status") {
                                    "completed" => PlanStatus::Completed,
                                    "inProgress" => PlanStatus::InProgress,
                                    _ => PlanStatus::Pending,
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(Effect::event(Event::Item {
                    item: Item::new(
                        format!("plan:{turn_id}"),
                        Some(turn_id),
                        ItemStatus::Completed,
                        ItemBody::Plan { entries },
                    ),
                }));
            }
            "thread/tokenUsage/updated" => {
                out.push(self.session(SessionInfoUpdate {
                    usage: Some(usage(&params["tokenUsage"])),
                    ..Default::default()
                }));
            }
            "account/rateLimits/updated" => {
                if let Some(limit) = rate_limit(&params["rateLimits"]) {
                    self.limit_reset_at_ms = limit.resets_at_ms;
                    out.push(self.session(SessionInfoUpdate {
                        rate_limit: Some(limit),
                        ..Default::default()
                    }));
                }
            }
            "account/updated" => {
                let mode = str_at(params, "authMode");
                if !mode.is_empty() {
                    out.push(self.session(SessionInfoUpdate {
                        account: Some(Account {
                            label: account_label(mode),
                            plan: plan(str_at(params, "planType")),
                        }),
                        ..Default::default()
                    }));
                }
            }
            "thread/name/updated" => {
                let name = params["threadName"]
                    .as_str()
                    .or_else(|| params["name"].as_str())
                    .unwrap_or("")
                    .trim();
                if !name.is_empty() {
                    out.push(self.session(SessionInfoUpdate {
                        title: Some(name.to_owned()),
                        ..Default::default()
                    }));
                }
            }
            "mcpServer/startupStatus/updated" => {
                let name = str_at(params, "name");
                if name.is_empty() {
                    return;
                }
                let reason = str_at(params, "failureReason").to_ascii_lowercase();
                let status = match str_at(params, "status") {
                    "starting" => McpServerStatus::Pending,
                    "ready" => McpServerStatus::Connected,
                    "failed" if reason.contains("auth") => McpServerStatus::NeedsAuth,
                    "failed" => McpServerStatus::Failed,
                    "cancelled" | "disabled" => McpServerStatus::Disabled,
                    _ => McpServerStatus::Other,
                };
                self.set_mcp(name, status);
                out.push(self.session(SessionInfoUpdate {
                    mcp_servers: Some(self.mcp.clone()),
                    ..Default::default()
                }));
            }
            "model/rerouted" => {
                let to = str_at(params, "toModel");
                if !to.is_empty() {
                    self.model_changed(to.to_owned(), out);
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let native = str_at(turn, "id");
                if self
                    .native_turn
                    .as_deref()
                    .is_some_and(|current| !native.is_empty() && current != native)
                {
                    return;
                }
                self.failure = failure_kind(&turn["error"]["codexErrorInfo"]);
                let (status, error) = match str_at(turn, "status") {
                    "completed" => (TurnStatus::Completed, None),
                    "interrupted" => (TurnStatus::Interrupted, None),
                    _ => {
                        let message = str_at(&turn["error"], "message");
                        (
                            TurnStatus::Failed,
                            Some(if message.is_empty() {
                                "The turn failed.".to_owned()
                            } else {
                                message.to_owned()
                            }),
                        )
                    }
                };
                // Sub-agents still running end with the turn that started them.
                let open: Vec<String> = self
                    .children
                    .iter()
                    .filter(|(_, item)| item.status == ItemStatus::Running)
                    .map(|(thread, _)| thread.clone())
                    .collect();
                let closed = if status == TurnStatus::Completed {
                    ItemStatus::Completed
                } else {
                    ItemStatus::Cancelled
                };
                let at = turn["completedAt"].as_i64().map(|s| s * 1000);
                for thread in open {
                    self.close_child(&thread, closed, at, out);
                }
                self.end_turn(status, error, out);
            }
            _ => {}
        }
    }

    fn server_request(&mut self, method: &str, frame: &Value, out: &mut Vec<Effect>) {
        let rpc_id = frame["id"].clone();
        let params = &frame["params"];
        let option = |id: &str, label: &str, kind| RequestOption {
            id: id.into(),
            label: label.into(),
            kind,
        };
        let approvals = || {
            vec![
                option("accept", "Allow once", OptionKind::AllowOnce),
                option(
                    "acceptForSession",
                    "Allow for this session",
                    OptionKind::AllowSession,
                ),
                option("decline", "Deny", OptionKind::Deny),
                option("cancel", "Deny and stop", OptionKind::Cancel),
            ]
        };
        let reason = str_at(params, "reason");
        let (kind, title, detail, options, questions) = match method {
            "item/commandExecution/requestApproval" => {
                let host = str_at(&params["networkApprovalContext"], "host");
                if host.is_empty() {
                    let command = str_at(params, "command");
                    (
                        RequestKind::Command,
                        "Run a command".to_owned(),
                        if command.is_empty() { reason } else { command }.to_owned(),
                        approvals(),
                        Vec::new(),
                    )
                } else {
                    (
                        RequestKind::Command,
                        "Allow network access".to_owned(),
                        host.to_owned(),
                        approvals(),
                        Vec::new(),
                    )
                }
            }
            "item/fileChange/requestApproval" => (
                RequestKind::FileChange,
                "Edit files".to_owned(),
                reason.to_owned(),
                approvals(),
                Vec::new(),
            ),
            "item/tool/requestUserInput" => (
                RequestKind::Question,
                "Question".to_owned(),
                String::new(),
                Vec::new(),
                params["questions"]
                    .as_array()
                    .map(|list| list.iter().map(question).collect())
                    .unwrap_or_default(),
            ),
            "item/permissions/requestApproval" => (
                RequestKind::Tool,
                "Grant extra permissions".to_owned(),
                if reason.is_empty() {
                    pretty(&params["permissions"])
                } else {
                    reason.to_owned()
                },
                vec![
                    option("turn", "Allow for this turn", OptionKind::AllowOnce),
                    option(
                        "session",
                        "Allow for this session",
                        OptionKind::AllowSession,
                    ),
                    option("decline", "Deny", OptionKind::Deny),
                ],
                Vec::new(),
            ),
            "mcpServer/elicitation/request" => (
                RequestKind::Tool,
                "A connected tool is asking for input".to_owned(),
                str_at(params, "message").to_owned(),
                vec![
                    option("decline", "Decline", OptionKind::Deny),
                    option("cancel", "Cancel", OptionKind::Cancel),
                ],
                Vec::new(),
            ),
            "execCommandApproval" => (
                RequestKind::Command,
                "Run a command".to_owned(),
                params["command"]
                    .as_array()
                    .map(|argv| {
                        argv.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default(),
                legacy_approvals(),
                Vec::new(),
            ),
            "applyPatchApproval" => (
                RequestKind::FileChange,
                "Edit files".to_owned(),
                reason.to_owned(),
                legacy_approvals(),
                Vec::new(),
            ),
            _ => {
                out.push(Effect::Write(json!({
                    "id": rpc_id,
                    "error": {"code": -32601, "message": "not supported by this client"},
                })));
                return;
            }
        };
        let item_id = str_at(params, "itemId");
        let request = RuntimeRequest {
            id: scoped(&self.options.id_scope, &request_key(&rpc_id)),
            turn_id: self.turn(),
            item_id: (!item_id.is_empty()).then(|| scoped(&self.options.id_scope, item_id)),
            kind,
            title,
            detail,
            options,
            questions,
            status: RequestStatus::Pending,
        };
        out.push(Effect::event(Event::Request {
            request: request.clone(),
        }));
        self.pending.insert(
            request.id.clone(),
            Pending {
                rpc_id,
                method: method.to_owned(),
                params: params.clone(),
                request,
            },
        );
    }
}

impl Waiting {
    fn unqueued(&self) -> Option<Effect> {
        self.tracked.then(|| {
            Effect::event(Event::Unqueued {
                id: self.ids.message_id.clone(),
            })
        })
    }

    fn message(&self) -> &UserMessage {
        match &self.work {
            Work::Message { message, .. }
            | Work::Review { message, .. }
            | Work::Goal { message, .. }
            | Work::Compact(message) => message,
        }
    }

    fn item(&self) -> Item {
        user_item(
            &self.ids.message_id,
            Some(self.ids.turn_id.clone()),
            self.message(),
        )
    }
}

/// The person's message as shown. An image sent alone shows its file name.
fn user_item(id: &str, turn_id: Option<String>, msg: &UserMessage) -> Item {
    let text = if msg.text.trim().is_empty() {
        msg.attachments
            .iter()
            .map(|a| a.path.rsplit('/').next().unwrap_or(&a.path))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        msg.text.clone()
    };
    let mut item = Item::new(
        id,
        turn_id,
        ItemStatus::Completed,
        ItemBody::UserMessage {
            text,
            attachments: (!msg.attachments.is_empty()).then(|| msg.attachments.clone()),
            mentions: (!msg.mentions.is_empty()).then(|| msg.mentions.clone()),
        },
    );
    item.sender.clone_from(&msg.sender);
    item
}

fn failed(turn_id: String, error: &str) -> Effect {
    Effect::event(Event::TurnEnded {
        stop_reason: None,
        ended_at_ms: None,
        failure: None,
        retry_at_ms: None,
        turn_id,
        status: TurnStatus::Failed,
        error: Some(error.to_owned()),
        usage: None,
    })
}

impl Driver for CodexDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Codex
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: true,
            interrupt: true,
            approvals: true,
            questions: true,
            resume: true,
            set_model: true,
            set_mode: true,
            attachments: self.takes_images(),
            steer: true,
            native_follow_up: true,
            compact: true,
            cost: false,
        }
    }

    fn launch_args(&self) -> Vec<String> {
        Vec::new()
    }

    fn start(&mut self) -> Vec<Effect> {
        let mut params = json!({
            "clientInfo": {
                "name": "purepoint",
                "title": "PurePoint",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        if self.options.permission == PermissionMode::Plan {
            params["capabilities"] = json!({"experimentalApi": true});
        }
        vec![
            Effect::event(Event::Thread {
                thread: self.thread.clone(),
            }),
            self.call(Call::Initialize, "initialize", params),
        ]
    }

    fn starting(&self) -> bool {
        !self.initialized
            || self.calls.values().any(|call| {
                matches!(
                    call,
                    Call::OpenThread
                        | Call::VerifyResumeScope
                        | Call::PersistFresh
                        | Call::ProbeSandbox { .. }
                )
            })
    }

    fn activate(&mut self) -> Vec<Effect> {
        if !std::mem::take(&mut self.options.restore_only) || !self.initialized {
            return Vec::new();
        }
        if self.options.resume.is_none() {
            return vec![self.begin_open()];
        }
        if self.options.permission == PermissionMode::Plan && self.options.codex_sandbox.is_none() {
            // Automatic recovery may only resume the saved thread. Restore
            // this policy when there is explicit work and a probe is allowed.
            return vec![self.probe_sandbox(false)];
        }
        Vec::new()
    }

    fn handle(&mut self, frame: &Value) -> Vec<Effect> {
        let mut out = Vec::new();
        match (frame.get("method").and_then(Value::as_str), frame.get("id")) {
            (Some(method), Some(_)) => self.server_request(method, frame, &mut out),
            (Some(method), None) => self.notification(method, &frame["params"], &mut out),
            (None, Some(_)) => self.response(frame, &mut out),
            (None, None) => {}
        }
        out
    }

    fn send(&mut self, ids: SendIds, text: &str) -> Result<Vec<Effect>, DriverError> {
        self.send_with_ids(
            ids,
            &UserMessage {
                text: text.to_owned(),
                ..Default::default()
            },
        )
    }

    fn send_message(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
    ) -> Result<Vec<Effect>, DriverError> {
        self.send_prepared(ids, message, &[])
    }

    fn send_prepared(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Vec<Effect>, DriverError> {
        self.send_with_paths(ids, message, private_paths(message, attachments)?)
    }

    fn can_follow_up(&self, message: &UserMessage) -> bool {
        !message.text.trim_start().starts_with(['/', '!']) && self.can_steer(message)
    }

    fn can_steer(&self, message: &UserMessage) -> bool {
        self.steer_target().is_some()
            && !message.text.trim_start().starts_with('!')
            && slash_command(&message.text)
                .0
                .is_none_or(|name| name.contains('/'))
            && (message.attachments.is_empty() || self.takes_images())
    }

    fn follow_up_prepared(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Option<Vec<Effect>>, DriverError> {
        if !self.can_follow_up(message) {
            return Ok(None);
        }
        self.steer_prepared(ids, message, attachments)
    }

    fn steer_prepared(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Option<Vec<Effect>>, DriverError> {
        let Some(target) = self.steer_target().filter(|_| self.can_steer(message)) else {
            return Ok(None);
        };
        let waiting = Waiting {
            ids,
            work: Work::Message {
                message: message.clone(),
                paths: private_paths(message, attachments)?,
            },
            tracked: true,
        };
        Ok(Some(vec![self.steer_rpc(waiting, target, true)]))
    }

    fn abandon_steer(&mut self, message_id: &str) {
        self.calls.retain(|_, call| {
            !matches!(
                call, Call::Steer { waiting, host_fallback: true, .. }
                    if waiting.ids.message_id == message_id
            )
        });
    }

    fn set_model(&mut self, model: &str) -> Result<Vec<Effect>, DriverError> {
        CodexDriver::set_model(self, model)
    }
    fn set_listed_model(&mut self, model: &str) -> Result<Vec<Effect>, DriverError> {
        if self.models_read {
            self.set_model(model)
        } else {
            Ok(self.select_model(model))
        }
    }
    fn set_mode(&mut self, mode: &str) -> Result<Vec<Effect>, DriverError> {
        CodexDriver::set_mode(self, mode)
    }
    fn send_now(&mut self, id: &str) -> Result<Vec<Effect>, DriverError> {
        CodexDriver::send_now(self, id)
    }
    fn cancel_queued(&mut self, id: &str) -> Result<Vec<Effect>, DriverError> {
        CodexDriver::cancel_queued(self, id)
    }
    fn compact(&mut self) -> Result<Vec<Effect>, DriverError> {
        Ok(CodexDriver::compact(self))
    }

    fn interrupt(&mut self) -> Vec<Effect> {
        if self.turns.current().is_none() {
            return Vec::new();
        }
        self.turns.interrupting = true;
        // Held until Codex reports the turn started: a stop sent before
        // that can be ignored.
        if !self.turns.acknowledged() {
            return Vec::new();
        }
        let (Some(thread_id), Some(turn_id)) = (self.thread_id.clone(), self.native_turn.clone())
        else {
            return Vec::new();
        };
        if self.interrupt_sent {
            return Vec::new();
        }
        self.interrupt_sent = true;
        vec![self.call(
            Call::Other,
            "turn/interrupt",
            json!({"threadId": thread_id, "turnId": turn_id}),
        )]
    }

    fn respond(
        &mut self,
        request_id: &str,
        decision: &Decision,
    ) -> Result<Vec<Effect>, DriverError> {
        let pending = self
            .pending
            .get(request_id)
            .ok_or_else(|| DriverError::UnknownRequest(request_id.to_owned()))?;
        let chosen = decision.option_id.as_deref();
        let known = |id: &str| pending.request.options.iter().any(|o| o.id == id);
        let option = || match chosen {
            Some(id) if known(id) => Ok(id),
            other => Err(DriverError::InvalidDecision(format!(
                "request {request_id} has no option {other:?}"
            ))),
        };
        let result = match pending.method.as_str() {
            "item/tool/requestUserInput" => {
                let answers: serde_json::Map<String, Value> = pending
                    .request
                    .questions
                    .iter()
                    .map(|q| {
                        let chosen = decision
                            .answers
                            .get(&q.id)
                            .cloned()
                            .or_else(|| decision.text.clone().map(|t| vec![t]))
                            .unwrap_or_default();
                        (q.id.clone(), json!({"answers": chosen}))
                    })
                    .collect();
                json!({"answers": answers})
            }
            "item/permissions/requestApproval" => match option()? {
                "decline" => json!({"permissions": {}}),
                scope => json!({"permissions": pending.params["permissions"], "scope": scope}),
            },
            "mcpServer/elicitation/request" => json!({"action": option()?}),
            "execCommandApproval" | "applyPatchApproval" => match option()? {
                "denied" => json!({"decision": {"denied": {
                    "rejection": decision.text.clone().unwrap_or_default(),
                }}}),
                other => json!({"decision": other}),
            },
            _ => json!({"decision": option()?}),
        };
        let mut pending = self.pending.remove(request_id).expect("checked above");
        pending.request.status = RequestStatus::Resolved;
        Ok(vec![
            Effect::Write(json!({"id": pending.rpc_id, "result": result})),
            Effect::event(Event::Request {
                request: pending.request,
            }),
        ])
    }

    fn closed(&mut self, exit_code: Option<i32>) -> Vec<Effect> {
        let mut out = Vec::new();
        self.thread_id = None;
        let error = match exit_code {
            Some(code) => format!("Codex exited with code {code}"),
            None => "Codex exited".into(),
        };
        self.open_error = Some(error.clone());
        for (_, call) in self.calls.drain() {
            if let Call::Steer {
                waiting,
                host_fallback: false,
                ..
            } = call
            {
                self.waiting.push_front(*waiting);
            }
        }
        if self.turns.current().is_some() {
            self.end_turn(TurnStatus::Failed, Some(error), &mut out);
        } else {
            self.pump(&mut out);
        }
        out
    }

    fn busy(&self) -> bool {
        self.turns.busy()
            || !self.waiting.is_empty()
            || self.unsent.is_some()
            || self.compact_held
            || self.compacting
            || self.steering()
            || self.in_flight_settings().is_some()
            || self.calls.values().any(|call| {
                matches!(
                    call,
                    Call::Goal {
                        message_id: Some(_),
                        ..
                    }
                )
            })
    }

    fn broken(&self) -> bool {
        self.open_error.is_some()
    }

    fn session_opened(&self) -> bool {
        self.thread_id.is_some()
            && !self
                .calls
                .values()
                .any(|call| matches!(call, Call::History | Call::PersistFresh))
    }

    fn native_cwd(&self) -> Option<&str> {
        self.native_cwd.as_deref()
    }

    fn list_sessions(&mut self, request_id: String) -> Result<Vec<Effect>, DriverError> {
        let cwd = self.options.cwd.clone();
        Ok(vec![self.call(
            Call::ListSessions(request_id),
            "thread/list",
            json!({
                "cwd": cwd, "limit": 100,
            }),
        )])
    }
}

fn private_paths(
    message: &UserMessage,
    attachments: &[PreparedAttachment],
) -> Result<Vec<String>, DriverError> {
    if message.attachments.len() != attachments.len() {
        return Err(DriverError::InvalidDecision(
            "attachment content is missing".into(),
        ));
    }
    attachments
        .iter()
        .map(|attachment| match attachment {
            PreparedAttachment::PrivatePath(path) => Ok(path.clone()),
            _ => Err(DriverError::InvalidDecision(
                "attachment needs a private local path".into(),
            )),
        })
        .collect()
}

fn diagnostic_advisory(text: &str) -> bool {
    // The frame trace retains these local log-write advisories.
    if matches!(
        text,
        "Codex couldn't save diagnostic logs to its local database. Use /feedback with logs included before closing Codex, or run `codex doctor` for diagnostics."
            | "Codex couldn't save diagnostic logs to its local database. Run `codex doctor` for diagnostics."
    ) {
        return true;
    }

    // Codex already loaded these instructions. Project-file truncation and
    // other warnings still reach the chat.
    let Some((bytes, budget)) = text
        .strip_prefix("Combined user instructions use ")
        .and_then(|text| text.split_once(" bytes, above the "))
        .and_then(|(bytes, rest)| {
            rest.strip_suffix("-byte `project_doc_max_bytes` setting. The total includes global and thread instructions. The limit applies only to project files.")
                .map(|budget| (bytes, budget))
        })
    else {
        return false;
    };
    matches!((bytes.parse::<usize>(), budget.parse::<usize>()), (Ok(bytes), Ok(budget)) if bytes > budget && budget > 0)
}

fn id_key(id: &Value) -> Option<String> {
    match id {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// What to call the sign-in: never the email.
fn account_label(kind: &str) -> String {
    match kind {
        "chatgpt" => "ChatGPT".into(),
        "apiKey" | "apikey" => "API key".into(),
        "" => "Codex".into(),
        other => other.to_owned(),
    }
}

fn plan(plan: &str) -> Option<String> {
    (!plan.is_empty()).then(|| plan.to_owned())
}

/// Codex's token breakdown. Its input count includes cached input, which is
/// counted apart here.
fn token_counts(value: &Value) -> TokenCounts {
    let n = |key: &str| value[key].as_u64().unwrap_or(0);
    TokenCounts {
        input_tokens: n("inputTokens").saturating_sub(n("cachedInputTokens")),
        output_tokens: n("outputTokens"),
        cache_read_tokens: n("cachedInputTokens"),
        cache_write_tokens: n("cacheWriteInputTokens"),
        reasoning_tokens: n("reasoningOutputTokens"),
    }
}

fn usage(token_usage: &Value) -> Usage {
    let last = &token_usage["last"];
    let context_used = last["totalTokens"].as_u64().unwrap_or_else(|| {
        last["inputTokens"].as_u64().unwrap_or(0) + last["outputTokens"].as_u64().unwrap_or(0)
    });
    Usage {
        total: token_usage["total"]
            .is_object()
            .then(|| token_counts(&token_usage["total"])),
        last: last.is_object().then(|| token_counts(last)),
        context_used,
        context_window: token_usage["modelContextWindow"].as_u64(),
        cost: None,
    }
}

/// Codex reports the primary window for the active account limit.
fn rate_limit(limits: &Value) -> Option<RateLimit> {
    if !limits.is_object() {
        return None;
    }
    let primary = &limits["primary"];
    let reached = !limits["rateLimitReachedType"].is_null();
    let used = primary["usedPercent"].as_f64();
    if used.is_none() && !reached {
        return None;
    }
    let status = match used {
        _ if reached => RateLimitStatus::Limited,
        Some(used) if used >= 100.0 => RateLimitStatus::Limited,
        Some(used) if used >= RATE_LIMIT_WARNING_PERCENT => RateLimitStatus::Warning,
        _ => RateLimitStatus::Ok,
    };
    Some(RateLimit {
        status,
        utilization: used.map(|u| (u / 100.0).clamp(0.0, 1.0)),
        resets_at_ms: primary["resetsAt"]
            .as_i64()
            .and_then(|s| s.checked_mul(1000)),
    })
}

/// Codex's error kind is a bare name, or an object keyed by the name.
fn failure_kind(info: &Value) -> Option<FailureKind> {
    let name = match info {
        Value::String(name) => name.as_str(),
        Value::Object(map) => {
            let unauthorized = map
                .values()
                .any(|detail| detail["httpStatusCode"].as_i64() == Some(401));
            if unauthorized {
                return Some(FailureKind::Auth);
            }
            map.keys().next().map(String::as_str)?
        }
        _ => return None,
    };
    Some(match name {
        "usageLimitExceeded"
        | "rateLimitExceeded"
        | "sessionBudgetExceeded"
        | "apiKeySpendLimitExceeded"
        | "projectSpendLimitExceeded"
        | "organizationSpendLimitExceeded" => FailureKind::UsageLimit,
        "unauthorized" => FailureKind::Auth,
        _ => FailureKind::Other,
    })
}

fn request_key(rpc_id: &Value) -> String {
    match rpc_id {
        Value::String(s) => format!("rpc-{s}"),
        other => format!("rpc-{other}"),
    }
}

fn legacy_approvals() -> Vec<RequestOption> {
    [
        ("approved", "Allow once", OptionKind::AllowOnce),
        (
            "approved_for_session",
            "Allow for this session",
            OptionKind::AllowSession,
        ),
        ("denied", "Deny", OptionKind::Deny),
        ("abort", "Deny and stop", OptionKind::Cancel),
    ]
    .into_iter()
    .map(|(id, label, kind)| RequestOption {
        id: id.into(),
        label: label.into(),
        kind,
    })
    .collect()
}

fn question(q: &Value) -> Question {
    Question {
        id: str_at(q, "id").to_owned(),
        header: str_at(q, "header").to_owned(),
        question: str_at(q, "question").to_owned(),
        options: q["options"]
            .as_array()
            .map(|options| {
                options
                    .iter()
                    .map(|o| QuestionOption {
                        label: str_at(o, "label").to_owned(),
                        description: str_at(o, "description").to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        multi_select: false,
        allow_custom: q["isOther"].as_bool().unwrap_or(false)
            || q["options"].as_array().is_none_or(Vec::is_empty),
    }
}

fn lines(value: &Value) -> String {
    value
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n\n")
        })
        .unwrap_or_default()
}

/// One change of a `fileChange` item. A new or deleted file carries its
/// content; a modified one a unified diff with `@@` hunk headers.
fn file_change(change: &Value) -> FileChange {
    let kind = match str_at(&change["kind"], "type") {
        "add" => FileChangeKind::Add,
        "delete" => FileChangeKind::Delete,
        _ => FileChangeKind::Modify,
    };
    let raw = str_at(change, "diff");
    let hunks = match kind {
        FileChangeKind::Modify => parse_hunks(raw),
        FileChangeKind::Add | FileChangeKind::Delete
            if raw.contains("\n@@ ") || raw.starts_with("@@ ") =>
        {
            parse_hunks(raw)
        }
        FileChangeKind::Add => whole_file(raw, '+'),
        FileChangeKind::Delete => whole_file(raw, '-'),
    };
    let diff = if hunks.is_empty() {
        raw.to_owned()
    } else {
        hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .map(|l| format!("{l}\n"))
            .collect()
    };
    FileChange {
        path: str_at(change, "path").to_owned(),
        kind,
        diff,
        hunks,
    }
}

/// A whole file added (`+`) or removed (`-`) as one hunk.
fn whole_file(content: &str, mark: char) -> Vec<Hunk> {
    let lines: Vec<String> = content.lines().map(|l| format!("{mark}{l}")).collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let n = lines.len() as u32;
    let (old, new) = if mark == '+' {
        ((0, 0), (1, n))
    } else {
        ((1, n), (0, 0))
    };
    vec![Hunk {
        old_start: old.0,
        old_lines: old.1,
        new_start: new.0,
        new_lines: new.1,
        lines,
    }]
}

/// The hunks of a unified diff, from each `@@ -a,b +c,d @@` header.
fn parse_hunks(diff: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("@@ ") {
            let Some((ranges, _)) = header.split_once(" @@") else {
                continue;
            };
            let mut parts = ranges.split_whitespace();
            let range = |part: Option<&str>, sign: char| -> Option<(u32, u32)> {
                let part = part?.strip_prefix(sign)?;
                let (start, count) = match part.split_once(',') {
                    Some((s, c)) => (s.parse().ok()?, c.parse().ok()?),
                    None => (part.parse().ok()?, 1),
                };
                Some((start, count))
            };
            let (Some(old), Some(new)) = (range(parts.next(), '-'), range(parts.next(), '+'))
            else {
                continue;
            };
            hunks.push(Hunk {
                old_start: old.0,
                old_lines: old.1,
                new_start: new.0,
                new_lines: new.1,
                lines: Vec::new(),
            });
        } else if let Some(hunk) = hunks.last_mut()
            && (line.starts_with('+') || line.starts_with('-') || line.starts_with(' '))
        {
            hunk.lines.push(line.to_owned());
        } else if let Some(hunk) = hunks.last_mut()
            && line.is_empty()
        {
            // An empty context line whose leading space was trimmed.
            hunk.lines.push(" ".to_owned());
        }
    }
    hunks
}

/// Map one Codex thread item. `None` for items the conversation does not show.
fn history_items<'a>(scope: &str, turns: impl IntoIterator<Item = &'a Value>) -> Vec<Item> {
    let mut out = Vec::new();
    for turn in turns {
        let turn_id = scoped(scope, str_at(turn, "id"));
        for native in turn["items"].as_array().into_iter().flatten() {
            if native["type"] == "userMessage" {
                let parts = native["content"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                // Codex stores the separate PurePoint context input alongside
                // the visible text. Keep literal text, including a sole part
                // that happens to begin with the marker.
                let visible = match parts.split_last() {
                    Some((last, visible))
                        if !visible.is_empty()
                            && str_at(last, "text")
                                .strip_prefix(SENDER_CONTEXT_PREFIX)
                                .is_some_and(|json| {
                                    serde_json::from_str::<Sender>(json).is_ok()
                                }) =>
                    {
                        visible
                    }
                    _ => parts,
                };
                let text = visible
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                out.push(Item::new(
                    scoped(scope, str_at(native, "id")),
                    Some(turn_id.clone()),
                    ItemStatus::Completed,
                    ItemBody::UserMessage {
                        text,
                        attachments: None,
                        mentions: None,
                    },
                ));
            } else if let Some(item) = item(scope, native, true, Some(turn_id.clone())) {
                out.push(item);
            }
        }
    }
    out
}

fn item(scope: &str, native: &Value, completed: bool, turn_id: Option<String>) -> Option<Item> {
    let id = str_at(native, "id");
    if id.is_empty() {
        return None;
    }
    let lifecycle = if completed {
        ItemStatus::Completed
    } else {
        ItemStatus::Running
    };
    let own_status = match str_at(native, "status") {
        "inProgress" => Some(ItemStatus::Running),
        "completed" => Some(ItemStatus::Completed),
        "failed" => Some(ItemStatus::Failed),
        "declined" => Some(ItemStatus::Cancelled),
        _ => None,
    };
    let tool = |name: &str, category, title: &str, input: String, output: String| ItemBody::Tool {
        name: name.to_owned(),
        category,
        title: title.to_owned(),
        input,
        output,
    };
    let kind = str_at(native, "type");
    let body = match kind {
        // The person's own message is shown when sent, steered input too.
        "userMessage" | "hookPrompt" | "functionCallOutput" | "subAgentActivity" | "sleep" => {
            return None;
        }
        // A plan Codex writes as prose is kept as its reply text.
        "agentMessage" | "plan" => ItemBody::AssistantMessage {
            text: str_at(native, "text").to_owned(),
        },
        "reasoning" => {
            let summary = lines(&native["summary"]);
            ItemBody::Reasoning {
                text: if summary.is_empty() {
                    lines(&native["content"])
                } else {
                    summary
                },
            }
        }
        "commandExecution" => ItemBody::Command {
            command: str_at(native, "command").to_owned(),
            output: str_at(native, "aggregatedOutput").to_owned(),
            exit_code: native["exitCode"].as_i64().map(|c| c as i32),
        },
        "fileChange" => ItemBody::FileChange {
            changes: native["changes"]
                .as_array()
                .map(|changes| changes.iter().map(file_change).collect())
                .unwrap_or_default(),
        },
        "mcpToolCall" => {
            let error = str_at(&native["error"], "message");
            tool(
                &format!("{}/{}", str_at(native, "server"), str_at(native, "tool")),
                ToolCategory::Other,
                "",
                pretty(&native["arguments"]),
                if error.is_empty() {
                    content_text(&native["result"]["content"])
                } else {
                    error.to_owned()
                },
            )
        }
        "dynamicToolCall" => tool(
            str_at(native, "tool"),
            ToolCategory::Other,
            "",
            pretty(&native["arguments"]),
            content_text(&native["contentItems"]),
        ),
        "webSearch" => {
            let action = &native["action"];
            let query = [
                str_at(native, "query"),
                str_at(action, "query"),
                str_at(action, "url"),
            ]
            .into_iter()
            .find(|q| !q.is_empty())
            .unwrap_or("")
            .to_owned();
            let url = str_at(action, "url");
            ItemBody::WebSearch {
                query,
                results: if url.is_empty() {
                    Vec::new()
                } else {
                    vec![WebResult {
                        title: url.to_owned(),
                        url: url.to_owned(),
                    }]
                },
            }
        }
        "imageView" => tool(
            "view_image",
            ToolCategory::Read,
            str_at(native, "path"),
            String::new(),
            String::new(),
        ),
        "collabAgentToolCall" => {
            let prompt = str_at(native, "prompt");
            tool(
                "agent",
                ToolCategory::Agent,
                if prompt.is_empty() {
                    str_at(native, "tool")
                } else {
                    prompt
                },
                String::new(),
                String::new(),
            )
        }
        "contextCompaction" => ItemBody::Compaction { summary: None },
        "enteredReviewMode" | "exitedReviewMode" => ItemBody::Notice {
            level: NoticeLevel::Info,
            text: str_at(native, "review").to_owned(),
        },
        other => tool(other, ToolCategory::Other, "", String::new(), String::new()),
    };
    let status = own_status.unwrap_or(lifecycle);
    let mut item = Item::new(scoped(scope, id), turn_id, status, body);
    item.started_at_ms = native["startedAtMs"].as_i64();
    if status != ItemStatus::Running {
        item.ended_at_ms = native["completedAtMs"].as_i64();
    }
    Some(item)
}

#[cfg(test)]
#[path = "codex_tests.rs"]
mod tests;
