//! Any agent that speaks the Agent Client Protocol (ACP): JSON-RPC 2.0 as
//! newline-delimited JSON over stdio. OpenCode (`opencode acp`), Gemini
//! (`gemini --experimental-acp`), Cursor and others work through this one
//! driver with no agent-specific code. The agent's own option IDs are passed
//! through unchanged and nothing it does not advertise is emulated.

use std::collections::HashMap;
use std::path::Path;

use base64::Engine as _;
use serde_json::{Value, json};

use super::PreparedAttachment;
use super::acp_form::Form;
use super::driver::{
    GoalCommand, GoalSource, NativeSession, Turns, content_text, native_goal, pretty, replace_diff,
    scoped, slash_command, str_at,
};

/// An option this driver adds when the agent offers no way to say no. The
/// protocol always accepts a cancelled outcome, so every request can be declined.
const DECLINE: &str = "pu:decline";
use super::{
    Capabilities, CommandKind, Cost, Decision, Driver, DriverError, DriverKind, Effect, Event,
    FailureKind, FileChange, FileChangeKind, Item, ItemBody, ItemStatus, ModeOption, ModelOption,
    NoticeLevel, OpenOptions, OptionKind, PermissionMode, PlanEntry, PlanStatus, RequestKind,
    RequestOption, RequestStatus, RuntimeRequest, SendIds, SessionCommand, SessionInfoUpdate,
    Thread, TokenCounts, ToolCategory, TurnStatus, Usage, UserMessage,
};

/// The agent's own name for its compaction metadata (OpenCode).
const COMPACTION_META: &str = "opencode/compaction";

enum Call {
    Initialize,
    ListSessions(String),
    VerifyResumeScope {
        remaining_pages: u8,
    },
    OpenSession {
        loading: bool,
    },
    Prompt,
    Goal {
        command: GoalCommand,
        message_id: Option<String>,
    },
    FollowUp {
        item: Box<Item>,
    },
    Setting {
        setting: Setting,
        legacy_value: Option<String>,
        startup_plan: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setting {
    Model,
    Mode,
}

impl Setting {
    fn noun(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Mode => "mode",
        }
    }
}

/// How the agent takes a model or mode change.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Control {
    /// `session/set_config_option` with this config ID: the agent answers
    /// with every option's new value.
    Config(String),
    /// The older `session/set_model` / `session/set_mode` (Gemini): the
    /// agent answers `{}`, so success confirms the value asked for.
    Legacy,
}

#[derive(Default)]
struct Tool {
    name: String,
    title: String,
    kind: String,
    status: String,
    raw_input: Value,
    raw_output: Value,
    content: Value,
    /// The `diff` content blocks last sent: the result that follows an edit
    /// replaces the content with text and must not lose them.
    diffs: Vec<Value>,
    locations: Value,
    turn_id: Option<String>,
}

struct OpenMessage {
    id: String,
    native_id: String,
    reasoning: bool,
    text: String,
}

struct Pending {
    rpc_id: Value,
    request: RuntimeRequest,
    form: Option<Form>,
    cancel_option: Option<String>,
}

pub struct AcpDriver {
    options: OpenOptions,
    turns: Turns,
    thread: Thread,
    session_id: Option<String>,
    open_error: Option<String>,
    can_load: bool,
    can_list: bool,
    goal_actions: Vec<String>,
    claude_goal_storage: bool,
    goal_state: Option<super::GoalState>,
    goal_confirmation: Option<(GoalCommand, String)>,
    opencode_goal_plugin: bool,
    verified_resume_cwd: Option<String>,
    can_delete: bool,
    initialized: bool,
    auth_hint: String,
    /// True while the agent replays an earlier session's history on load.
    replaying: bool,
    replay: Option<super::Conversation>,
    /// The current turn's message, held until the session is open.
    unsent: Option<(UserMessage, Vec<PreparedAttachment>)>,
    /// Images and mentions sent with a message, by turn ID. Made into
    /// prompt parts only when sent: before the handshake it is not known
    /// whether the agent takes images.
    extras: HashMap<String, (UserMessage, Vec<PreparedAttachment>)>,
    /// Messages this driver numbered itself (`send_message`, `compact`).
    own_sends: u64,
    /// The agent takes image prompt parts.
    prompt_image: bool,
    prompt_embedded: bool,
    native_follow_up: bool,
    assistant_workspace_context: bool,
    model_control: Option<Control>,
    mode_control: Option<Control>,
    models: Vec<ModelOption>,
    modes: Vec<ModeOption>,
    commands: Vec<SessionCommand>,
    usage: Usage,
    /// Model and mode changes asked for before the session was open.
    held_settings: Vec<(Setting, String)>,
    /// The capabilities last reported, so a change is reported once.
    reported: Option<Capabilities>,
    notices: u64,
    next_id: u64,
    calls: HashMap<u64, Call>,
    tools: HashMap<String, Tool>,
    message: Option<OpenMessage>,
    message_seq: u64,
    pending: HashMap<String, Pending>,
    request_sequence: u64,
}

impl AcpDriver {
    pub fn new(options: OpenOptions) -> Self {
        let thread = Thread {
            agent_version: options.agent_version.clone(),
            driver: DriverKind::Acp,
            native_session_id: options.resume.clone(),
            model: options.model.clone(),
        };
        Self {
            options,
            turns: Turns::default(),
            thread,
            session_id: None,
            open_error: None,
            can_load: false,
            can_list: false,
            goal_actions: Vec::new(),
            claude_goal_storage: false,
            goal_state: None,
            goal_confirmation: None,
            opencode_goal_plugin: false,
            verified_resume_cwd: None,
            can_delete: false,
            initialized: false,
            auth_hint: String::new(),
            replaying: false,
            replay: None,
            unsent: None,
            extras: HashMap::new(),
            own_sends: 0,
            prompt_image: false,
            prompt_embedded: false,
            native_follow_up: false,
            assistant_workspace_context: false,
            model_control: None,
            mode_control: None,
            models: Vec::new(),
            modes: Vec::new(),
            commands: Vec::new(),
            usage: Usage::default(),
            held_settings: Vec::new(),
            reported: None,
            notices: 0,
            next_id: 0,
            calls: HashMap::new(),
            tools: HashMap::new(),
            message: None,
            message_seq: 0,
            pending: HashMap::new(),
            request_sequence: 0,
        }
    }

    fn call(&mut self, kind: Call, method: &str, params: Value) -> Effect {
        self.next_id += 1;
        self.calls.insert(self.next_id, kind);
        Effect::Write(json!({
            "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params,
        }))
    }

    fn turn(&self) -> Option<String> {
        self.turns.current().map(str::to_owned)
    }

    fn notice(&self, id: &str, level: NoticeLevel, text: String) -> Effect {
        Effect::event(Event::Item {
            item: Item {
                id: id.to_owned(),
                turn_id: None,
                status: ItemStatus::Completed,
                body: ItemBody::Notice { level, text },
                parent_item_id: None,
                sender: None,
                started_at_ms: None,
                ended_at_ms: None,
            },
        })
    }

    fn pump(&mut self, out: &mut Vec<Effect>) {
        if let Some(error) = self.open_error.clone() {
            self.unsent = None;
            self.extras.clear();
            if let Some(turn_id) = self.turns.finish() {
                out.push(Effect::event(Event::TurnEnded {
                    stop_reason: None,
                    ended_at_ms: None,
                    failure: Default::default(),
                    retry_at_ms: Default::default(),
                    turn_id,
                    status: TurnStatus::Failed,
                    error: Some(error.clone()),
                    usage: None,
                }));
            }
            while let Some((turn_id, _)) = self.turns.next() {
                out.push(Effect::event(Event::TurnStarted {
                    started_at_ms: None,
                    turn_id: turn_id.clone(),
                }));
                self.turns.finish();
                out.push(Effect::event(Event::TurnEnded {
                    stop_reason: None,
                    ended_at_ms: None,
                    failure: Default::default(),
                    retry_at_ms: Default::default(),
                    turn_id,
                    status: TurnStatus::Failed,
                    error: Some(error.clone()),
                    usage: None,
                }));
            }
            return;
        }
        if self.following_up() {
            return;
        }
        if self.unsent.is_none()
            && let Some((turn_id, text)) = self.turns.next()
        {
            let (mut message, attachments) = self.extras.remove(&turn_id).unwrap_or_default();
            message.text = text;
            out.push(Effect::event(Event::TurnStarted {
                turn_id,
                started_at_ms: None,
            }));
            self.unsent = Some((message, attachments));
        }
        let Some(session_id) = self.session_id.clone() else {
            return;
        };
        // Stopped before it was ever sent: end it here.
        if self.unsent.is_some() && self.turns.interrupting {
            self.unsent = None;
            if let Some(turn_id) = self.turns.finish() {
                out.push(Effect::event(Event::TurnEnded {
                    stop_reason: None,
                    ended_at_ms: None,
                    failure: Default::default(),
                    retry_at_ms: Default::default(),
                    turn_id,
                    status: TurnStatus::Interrupted,
                    error: None,
                    usage: None,
                }));
            }
            return self.pump(out);
        }
        // Wait for any settings requested before this prompt. RPC writes are
        // ordered, but an agent can handle the requests concurrently.
        if self
            .calls
            .values()
            .any(|call| matches!(call, Call::Setting { .. }))
        {
            return;
        }
        if let Some((mut message, attachments)) = self.unsent.take() {
            if let (Some("goal"), argument) = slash_command(&message.text) {
                let command = GoalCommand::parse(argument);
                if !self.goal_actions.is_empty() {
                    self.goal_control(&session_id, command, None, out);
                    return;
                }
                if self.goal_source() != Some(GoalSource::OpenCodePlugin) {
                    self.finish_goal(
                        Some("This adapter did not advertise a supported goal command.".into()),
                        out,
                    );
                    return;
                }
                if command == GoalCommand::Read {
                    if let Some(turn_id) = self.turn() {
                        out.push(Effect::NativeGoalRead {
                            source: GoalSource::OpenCodePlugin,
                            turn_id,
                        });
                    }
                    self.finish_goal(None, out);
                    return;
                }
                message.text = format!("/goal {argument}");
            }
            let prompt = self.prompt(&message, &attachments, out);
            let params = json!({"sessionId": session_id, "prompt": prompt});
            out.push(self.call(Call::Prompt, "session/prompt", params));
        }
    }

    fn goal_control(
        &mut self,
        session_id: &str,
        command: GoalCommand,
        message_id: Option<String>,
        out: &mut Vec<Effect>,
    ) {
        let (action, objective) = match &command {
            GoalCommand::Read => {
                if self.claude_goal_storage
                    && self.goal_state.is_none()
                    && let Some(turn_id) = self.turn()
                {
                    out.push(Effect::NativeGoalRead {
                        source: GoalSource::ClaudeTranscript,
                        turn_id,
                    });
                    self.finish_goal(None, out);
                    return;
                }
                let text = self.goal_state.as_ref().map_or_else(
                    || "The adapter has not reported its goal state.".into(),
                    |goal| {
                        goal.current.as_ref().map_or_else(
                            || "No goal is set.".into(),
                            |goal| format!("Goal {}: {}", goal.status, goal.objective),
                        )
                    },
                );
                self.notices += 1;
                out.push(self.notice(
                    &scoped(&self.options.id_scope, &format!("goal:{}", self.notices)),
                    NoticeLevel::Info,
                    text,
                ));
                self.finish_goal(None, out);
                return;
            }
            GoalCommand::Set(objective) => ("set", Some(objective)),
            GoalCommand::Pause => ("pause", None),
            GoalCommand::Resume => ("resume", None),
            GoalCommand::Clear => ("clear", None),
        };
        if !self.goal_actions.iter().any(|accepted| accepted == action) {
            self.finish_goal(
                Some(format!("This adapter does not support goal {action}.")),
                out,
            );
            return;
        }
        let mut params = json!({"sessionId": session_id, "action": action});
        if let Some(objective) = objective {
            params["objective"] = objective.as_str().into();
        }
        self.goal_confirmation = None;
        out.push(self.call(
            Call::Goal {
                command,
                message_id,
            },
            "_session/goal",
            params,
        ));
    }

    fn finish_goal(&mut self, error: Option<String>, out: &mut Vec<Effect>) {
        if error.is_none()
            && let Some((event, _)) = self.turns.acknowledge()
        {
            out.push(event);
        }
        if let Some(turn_id) = self.turns.finish() {
            out.push(Effect::event(Event::TurnEnded {
                turn_id,
                status: if error.is_some() {
                    TurnStatus::Failed
                } else {
                    TurnStatus::Completed
                },
                ended_at_ms: None,
                stop_reason: None,
                failure: error.as_ref().map(|_| FailureKind::Other),
                retry_at_ms: None,
                error,
                usage: None,
            }));
        }
        self.pump(out);
    }

    fn report_goal(&mut self, value: &Value, out: &mut Vec<Effect>) {
        if let Some(goal) = native_goal(value) {
            self.goal_state = Some(goal.clone());
            out.push(session(SessionInfoUpdate {
                goal: Some(goal),
                ..Default::default()
            }));
            self.confirm_goal(out);
        }
    }

    fn confirm_goal(&mut self, out: &mut Vec<Effect>) {
        let Some((command, turn_id)) = self.goal_confirmation.as_ref() else {
            return;
        };
        let Some(state) = &self.goal_state else {
            return;
        };
        let confirmed = match (command, &state.current) {
            (GoalCommand::Clear, None) => Some("Goal cleared.".into()),
            (GoalCommand::Set(objective), Some(goal)) if goal.objective == *objective => {
                Some(format!("Goal {}: {}", goal.status, goal.objective))
            }
            (GoalCommand::Pause, Some(goal)) if goal.status == "paused" => {
                Some(format!("Goal paused: {}", goal.objective))
            }
            (GoalCommand::Resume, Some(goal)) if goal.status == "active" => {
                Some(format!("Goal active: {}", goal.objective))
            }
            _ => None,
        };
        if let Some(text) = confirmed {
            out.push(self.notice(&format!("{turn_id}:goal"), NoticeLevel::Info, text));
            self.goal_confirmation = None;
        }
    }

    fn following_up(&self) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::FollowUp { .. }))
    }

    fn open_failed(&mut self, error: String, out: &mut Vec<Effect>) {
        out.push(self.notice(
            &scoped(&self.options.id_scope, "open-error"),
            NoticeLevel::Error,
            error.clone(),
        ));
        self.open_error = Some(error);
        self.pump(out);
    }

    fn close_message(&mut self, out: &mut Vec<Effect>) {
        if let Some(open) = self.message.take() {
            out.push(self.message_item(&open, ItemStatus::Completed));
        }
    }

    fn message_item(&self, open: &OpenMessage, status: ItemStatus) -> Effect {
        let body = if open.reasoning {
            ItemBody::Reasoning {
                text: open.text.clone(),
            }
        } else {
            ItemBody::AssistantMessage {
                text: open.text.clone(),
            }
        };
        Effect::event(Event::Item {
            item: Item {
                id: open.id.clone(),
                turn_id: self.turn(),
                status,
                body,
                parent_item_id: None,
                sender: None,
                started_at_ms: None,
                ended_at_ms: None,
            },
        })
    }

    fn chunk(&mut self, update: &Value, reasoning: bool, out: &mut Vec<Effect>) {
        let text = content_text(&update["content"]);
        if text.is_empty() {
            return;
        }
        let native = str_at(update, "messageId");
        let continues = self.message.as_ref().is_some_and(|open| {
            open.reasoning == reasoning && (native.is_empty() || open.native_id == native)
        });
        if continues {
            let open = self.message.as_mut().expect("checked above");
            open.text.push_str(&text);
            out.push(Effect::event(Event::TextDelta {
                item_id: open.id.clone(),
                text,
            }));
            return;
        }
        self.close_message(out);
        self.message_seq += 1;
        let prefix = if reasoning { "think" } else { "msg" };
        let id = scoped(
            &self.options.id_scope,
            &if native.is_empty() {
                format!("{prefix}:{}", self.message_seq)
            } else if self.replaying {
                format!("{prefix}:{}:{native}", self.message_seq)
            } else {
                format!("{prefix}:{native}")
            },
        );
        let open = OpenMessage {
            id,
            native_id: native.to_owned(),
            reasoning,
            text,
        };
        out.push(self.message_item(&open, ItemStatus::Running));
        self.message = Some(open);
    }

    fn tool_update(&mut self, update: &Value, out: &mut Vec<Effect>) {
        let id = str_at(update, "toolCallId").to_owned();
        if id.is_empty() {
            return;
        }
        self.close_message(out);
        let turn_id = self.turn();
        let tool = self.tools.entry(id.clone()).or_insert_with(|| Tool {
            turn_id,
            ..Tool::default()
        });
        for (key, slot) in [
            ("name", &mut tool.name),
            ("title", &mut tool.title),
            ("kind", &mut tool.kind),
            ("status", &mut tool.status),
        ] {
            let value = str_at(update, key);
            if !value.is_empty() {
                *slot = value.to_owned();
            }
        }
        for (key, slot) in [
            ("rawInput", &mut tool.raw_input),
            ("rawOutput", &mut tool.raw_output),
            ("content", &mut tool.content),
            ("locations", &mut tool.locations),
        ] {
            match update.get(key) {
                Some(Value::Null) | None => {}
                Some(Value::Object(map)) if map.is_empty() => {}
                Some(Value::Array(list)) if list.is_empty() => {}
                Some(value) => *slot = value.clone(),
            }
        }
        let diffs: Vec<Value> = tool
            .content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| str_at(block, "type") == "diff")
            .cloned()
            .collect();
        if !diffs.is_empty() {
            tool.diffs = diffs;
        }
        out.push(Effect::event(Event::Item {
            item: tool_item(&scoped(&self.options.id_scope, &id), tool),
        }));
        if matches!(tool.status.as_str(), "completed" | "failed") {
            self.tools.remove(&id);
        }
    }

    fn update(&mut self, params: &Value, out: &mut Vec<Effect>) {
        // While loading, the session is the one being reopened.
        let session_id = match &self.session_id {
            Some(id) => Some(id),
            None if self.replaying => self.options.resume.as_ref(),
            None => None,
        };
        if session_id.map(String::as_str) != Some(str_at(params, "sessionId")) {
            return;
        }
        let update = &params["update"];
        // Facts about the session, kept even while an earlier session's
        // history is replayed on load. None of them shows the prompt was taken.
        match str_at(update, "sessionUpdate") {
            "available_commands_update" => return self.commands_update(update, out),
            "usage_update" => return self.usage_update(update, out),
            "config_option_update" => return self.config_options(&update["configOptions"], out),
            "current_mode_update" => {
                let mode = str_at(update, "currentModeId");
                if !mode.is_empty() {
                    self.confirm(Setting::Mode, mode, out);
                }
                return;
            }
            "session_info_update" => {
                if !self.goal_actions.is_empty()
                    && let Some(value) = update["_meta"].get("goal")
                {
                    self.report_goal(value, out);
                }
                if let Some(title) = update["title"].as_str() {
                    out.push(session(SessionInfoUpdate {
                        title: Some(title.to_owned()),
                        ..Default::default()
                    }));
                }
                if update["_meta"].get(COMPACTION_META).is_none() {
                    return;
                }
            }
            _ => {}
        }
        if self.replaying {
            if self.replay.is_some() {
                self.replay_update(update);
            }
            return;
        }
        // The first update after a prompt shows the agent has taken it.
        if let Some((event, stop_held)) = self.turns.acknowledge() {
            out.push(event);
            if stop_held {
                out.extend(self.interrupt());
            }
        }
        match str_at(update, "sessionUpdate") {
            "agent_message_chunk" => self.chunk(update, false, out),
            "agent_thought_chunk" => self.chunk(update, true, out),
            "tool_call" | "tool_call_update" => self.tool_update(update, out),
            "session_info_update" => self.compaction(&update["_meta"][COMPACTION_META], out),
            "plan" => {
                let Some(turn_id) = self.turn() else { return };
                self.close_message(out);
                let entries = update["entries"]
                    .as_array()
                    .map(|entries| {
                        entries
                            .iter()
                            .map(|e| PlanEntry {
                                text: str_at(e, "content").to_owned(),
                                status: match str_at(e, "status") {
                                    "completed" => PlanStatus::Completed,
                                    "in_progress" => PlanStatus::InProgress,
                                    _ => PlanStatus::Pending,
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(Effect::event(Event::Item {
                    item: Item {
                        id: format!("plan:{turn_id}"),
                        turn_id: Some(turn_id),
                        status: ItemStatus::Completed,
                        body: ItemBody::Plan { entries },
                        parent_item_id: None,
                        sender: None,
                        started_at_ms: None,
                        ended_at_ms: None,
                    },
                }));
            }
            _ => {}
        }
    }

    fn replay_update(&mut self, update: &Value) {
        let mut effects = Vec::new();
        match str_at(update, "sessionUpdate") {
            "user_message_chunk" => {
                self.close_message(&mut effects);
                let content = &update["content"];
                let image = content["type"] == "image";
                let text = if image {
                    "[Image attachment]".to_owned()
                } else {
                    content_text(content)
                };
                if text.is_empty() {
                    return;
                }
                let native = str_at(update, "messageId");
                let id = if native.is_empty() {
                    self.message_seq += 1;
                    format!("history-user:{}", self.message_seq)
                } else {
                    format!("history-user:{native}")
                };
                let id = scoped(&self.options.id_scope, &id);
                let replay = self.replay.as_ref().expect("checked by caller");
                if let Some(mut item) = replay
                    .snapshot()
                    .items
                    .iter()
                    .find(|item| item.id == id)
                    .cloned()
                {
                    if let ItemBody::UserMessage { text: previous, .. } = &mut item.body {
                        if image && !previous.is_empty() {
                            previous.push('\n');
                        }
                        previous.push_str(&text);
                    }
                    effects.push(Effect::event(Event::Item { item }));
                } else {
                    effects.push(Effect::event(Event::Item {
                        item: Item::new(
                            id,
                            None,
                            ItemStatus::Completed,
                            ItemBody::UserMessage {
                                text,
                                attachments: None,
                                mentions: None,
                            },
                        ),
                    }));
                }
            }
            "agent_message_chunk" => self.chunk(update, false, &mut effects),
            "agent_thought_chunk" => self.chunk(update, true, &mut effects),
            "tool_call" | "tool_call_update" => self.tool_update(update, &mut effects),
            "session_info_update" => {
                self.compaction(&update["_meta"][COMPACTION_META], &mut effects)
            }
            _ => {}
        }
        let replay = self.replay.as_mut().expect("checked by caller");
        for effect in effects {
            if let Effect::Event(event) = effect {
                replay.apply(&event, 0);
            }
        }
    }

    /// OpenCode's compaction metadata: `started`, then `completed`, under
    /// the message that holds the summary. One divider item for both.
    fn compaction(&mut self, meta: &Value, out: &mut Vec<Effect>) {
        let status = match str_at(meta, "status") {
            "started" => ItemStatus::Running,
            "completed" => ItemStatus::Completed,
            "failed" | "error" => ItemStatus::Failed,
            _ => return,
        };
        self.close_message(out);
        let native = str_at(meta, "messageId");
        let id = if native.is_empty() {
            format!("compaction:{}", self.turn().unwrap_or_default())
        } else {
            format!("compaction:{native}")
        };
        out.push(Effect::event(Event::Item {
            item: Item::new(
                scoped(&self.options.id_scope, &id),
                self.turn(),
                status,
                ItemBody::Compaction { summary: None },
            ),
        }));
    }

    fn commands_update(&mut self, update: &Value, out: &mut Vec<Effect>) {
        self.commands = update["availableCommands"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| !str_at(c, "name").is_empty())
            .map(|c| SessionCommand {
                name: str_at(c, "name").trim_start_matches('/').to_owned(),
                description: str_at(c, "description").to_owned(),
                argument_hint: Some(str_at(&c["input"], "hint"))
                    .filter(|h| !h.is_empty())
                    .map(str::to_owned),
                kind: CommandKind::Command,
            })
            .collect();
        if self.can_load && self.can_list && !self.options.require_exact_resume {
            super::driver::session_commands(&mut self.commands);
        }
        self.commands.retain(|command| {
            command.name != "goal"
                || !self.goal_actions.is_empty()
                || (self.opencode_goal_plugin
                    && command.description
                        == "keep working until an objective is met [pause|resume|clear]")
        });
        if !self.goal_actions.is_empty()
            && !self.commands.iter().any(|command| command.name == "goal")
        {
            self.commands.push(SessionCommand {
                name: "goal".into(),
                description: "Show or change the session goal".into(),
                argument_hint: Some("[objective | clear]".into()),
                kind: CommandKind::Command,
            });
        }
        out.push(session(SessionInfoUpdate {
            commands: Some(self.commands.clone()),
            ..Default::default()
        }));
        self.report_capabilities(out);
    }

    /// `usage_update {used, size, cost}`: how full the context is and what
    /// the session has cost.
    fn usage_update(&mut self, update: &Value, out: &mut Vec<Effect>) {
        if let Some(used) = update["used"].as_u64() {
            self.usage.context_used = used;
        }
        if let Some(size) = update["size"].as_u64() {
            self.usage.context_window = Some(size);
        }
        let cost = &update["cost"];
        if let Some(amount) = cost["amount"].as_f64() {
            self.usage.cost = Some(Cost {
                amount,
                currency: Some(str_at(cost, "currency"))
                    .filter(|c| !c.is_empty())
                    .unwrap_or("USD")
                    .to_owned(),
            });
        }
        out.push(session(SessionInfoUpdate {
            usage: Some(self.usage.clone()),
            ..Default::default()
        }));
        self.report_capabilities(out);
    }

    /// The agent's `configOptions` (from `session/new`, `session/load`,
    /// `session/set_config_option` or `config_option_update`). The `model`
    /// and `mode` categories become the models and modes; other options,
    /// such as the effort level, have no place in the session info.
    fn config_options(&mut self, options: &Value, out: &mut Vec<Effect>) {
        let Some(options) = options.as_array() else {
            return;
        };
        let mut update = SessionInfoUpdate::default();
        let mut current_model = None;
        for option in options {
            let category = match str_at(option, "category") {
                "" => str_at(option, "id"),
                category => category,
            };
            let setting = match category {
                "model" => Setting::Model,
                "mode" => Setting::Mode,
                _ => continue,
            };
            let id = str_at(option, "id");
            if id.is_empty() {
                continue;
            }
            let choices = select_options(&option["options"]);
            let current = Some(str_at(option, "currentValue"))
                .filter(|v| !v.is_empty())
                .map(str::to_owned);
            match setting {
                Setting::Model => {
                    self.model_control = Some(Control::Config(id.to_owned()));
                    self.models = choices
                        .into_iter()
                        .map(|(id, label, description)| ModelOption {
                            id,
                            label,
                            description,
                        })
                        .collect();
                    update.models = Some(self.models.clone());
                    update.current_model.clone_from(&current);
                    current_model = current;
                }
                Setting::Mode => {
                    self.mode_control = Some(Control::Config(id.to_owned()));
                    self.modes = choices
                        .into_iter()
                        .map(|(id, label, description)| ModeOption {
                            id,
                            label,
                            description,
                        })
                        .collect();
                    update.modes = Some(self.modes.clone());
                    update.current_mode = current;
                }
            }
        }
        if update != SessionInfoUpdate::default() {
            out.push(session(update));
        }
        if let Some(model) = current_model {
            self.set_thread_model(model, out);
        }
        self.report_capabilities(out);
    }

    /// The older `modes` / `models` objects on `session/new` (Gemini), read
    /// only when the agent sent no config option for the same thing.
    fn legacy_settings(&mut self, result: &Value, out: &mut Vec<Effect>) {
        let mut update = SessionInfoUpdate::default();
        let modes = &result["modes"];
        if self.mode_control.is_none() && modes["availableModes"].is_array() {
            self.mode_control = Some(Control::Legacy);
            self.modes = modes["availableModes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| !str_at(m, "id").is_empty())
                .map(|m| ModeOption {
                    id: str_at(m, "id").to_owned(),
                    label: label(m, "id"),
                    description: description(m),
                })
                .collect();
            update.modes = Some(self.modes.clone());
            let current = str_at(modes, "currentModeId");
            if !current.is_empty() {
                update.current_mode = Some(current.to_owned());
            }
        }
        let models = &result["models"];
        if self.model_control.is_none() && models["availableModels"].is_array() {
            self.model_control = Some(Control::Legacy);
            self.models = models["availableModels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| !str_at(m, "modelId").is_empty())
                .map(|m| ModelOption {
                    id: str_at(m, "modelId").to_owned(),
                    label: label(m, "modelId"),
                    description: description(m),
                })
                .collect();
            update.models = Some(self.models.clone());
            let current = str_at(models, "currentModelId");
            if !current.is_empty() {
                update.current_model = Some(current.to_owned());
            }
        }
        if update != SessionInfoUpdate::default() {
            out.push(session(update));
        }
    }

    /// The agent confirmed a model or mode.
    fn confirm(&mut self, setting: Setting, value: &str, out: &mut Vec<Effect>) {
        match setting {
            Setting::Model => {
                out.push(session(SessionInfoUpdate {
                    current_model: Some(value.to_owned()),
                    ..Default::default()
                }));
                self.set_thread_model(value.to_owned(), out);
            }
            Setting::Mode => {
                out.push(session(SessionInfoUpdate {
                    current_mode: Some(value.to_owned()),
                    ..Default::default()
                }));
            }
        }
    }

    fn set_thread_model(&mut self, model: String, out: &mut Vec<Effect>) {
        if self.thread.model.as_deref() != Some(model.as_str()) {
            self.thread.model = Some(model);
            out.push(Effect::event(Event::Thread {
                thread: self.thread.clone(),
            }));
        }
    }

    /// Report the capabilities if they changed: some are only known once
    /// the agent has said (its commands, its first cost, its options).
    fn report_capabilities(&mut self, out: &mut Vec<Effect>) {
        let capabilities = self.capabilities();
        if self.reported != Some(capabilities) {
            self.reported = Some(capabilities);
            out.push(Effect::event(Event::Capabilities { capabilities }));
        }
    }

    fn warn(&mut self, text: String) -> Effect {
        self.notices += 1;
        let id = scoped(&self.options.id_scope, &format!("notice:{}", self.notices));
        Effect::event(Event::Item {
            item: Item::new(
                id,
                None,
                ItemStatus::Completed,
                ItemBody::Notice {
                    level: NoticeLevel::Warning,
                    text,
                },
            ),
        })
    }

    /// The frame that asks for a model or mode, or nothing if the agent
    /// offers no way to change it. A value the agent did not list is the
    /// host's to refuse (REQ-CONV-026); the agent refuses it too, and the
    /// lists OpenCode sends can be long, so it is passed through.
    fn setting(&mut self, setting: Setting, value: &str, startup_plan: bool) -> Vec<Effect> {
        let control = match setting {
            Setting::Model => self.model_control.clone(),
            Setting::Mode => self.mode_control.clone(),
        };
        if value.is_empty() {
            return Vec::new();
        }
        let Some(session_id) = self.session_id.clone() else {
            // Not open yet: what it offers is not known. Asked again once it is.
            if self.open_error.is_none() {
                self.held_settings.retain(|(s, _)| *s != setting);
                self.held_settings.push((setting, value.to_owned()));
            }
            return Vec::new();
        };
        let Some(control) = control else {
            return Vec::new();
        };
        let legacy_value = (control == Control::Legacy).then(|| value.to_owned());
        let (method, params) = match (control, setting) {
            (Control::Config(config_id), _) => (
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": config_id, "value": value}),
            ),
            (Control::Legacy, Setting::Model) => (
                "session/set_model",
                json!({"sessionId": session_id, "modelId": value}),
            ),
            (Control::Legacy, Setting::Mode) => (
                "session/set_mode",
                json!({"sessionId": session_id, "modeId": value}),
            ),
        };
        let call = Call::Setting {
            setting,
            legacy_value,
            startup_plan,
        };
        vec![self.call(call, method, params)]
    }

    /// Change the model through the agent's own control
    /// (`session/set_config_option`). The snapshot shows the new model
    /// only when the agent confirms it.
    pub fn set_model(&mut self, model: &str) -> Vec<Effect> {
        self.setting(Setting::Model, model, false)
    }

    /// Change the mode (such as OpenCode's build / plan) through the
    /// agent's own control. Shown once the agent confirms it.
    pub fn set_mode(&mut self, mode: &str) -> Vec<Effect> {
        self.setting(Setting::Mode, mode, false)
    }

    /// Run the agent's own `compact` command, when it lists one. It is
    /// sent as a message and queued like one.
    pub fn compact(&mut self) -> Vec<Effect> {
        if !self.commands.iter().any(|c| c.name == "compact") {
            return Vec::new();
        }
        self.send_message(
            &UserMessage {
                text: "/compact".into(),
                ..Default::default()
            },
            &[],
        )
        .unwrap_or_default()
    }

    /// Submit a message with its images and file mentions, numbering it
    /// and its turn here. Queued like [`Driver::send`].
    pub fn send_message(
        &mut self,
        msg: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Vec<Effect>, DriverError> {
        self.own_sends += 1;
        let n = self.own_sends;
        let ids = SendIds {
            message_id: scoped(&self.options.id_scope, &format!("user-{n}")),
            turn_id: scoped(&self.options.id_scope, &format!("turn-{n}")),
        };
        self.send_with_ids(ids, msg, attachments)
    }

    /// Submit a message under IDs the host chose. Images become `image`
    /// prompt parts, other attachments become embedded resources when supported,
    /// and mentions remain resource links.
    pub fn send_with_ids(
        &mut self,
        ids: SendIds,
        msg: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Vec<Effect>, DriverError> {
        if slash_command(&msg.text).0 == Some("goal")
            && (!msg.attachments.is_empty() || !msg.mentions.is_empty())
        {
            return Err(DriverError::InvalidDecision("/goal takes text only".into()));
        }
        if msg.attachments.len() != attachments.len()
            || attachments
                .iter()
                .any(|attachment| !matches!(attachment, PreparedAttachment::Bytes(_)))
        {
            return Err(DriverError::InvalidDecision(
                "attachment content is missing".into(),
            ));
        }
        let turn_id = ids.turn_id.clone();
        let mut out = vec![self.turns.submit_message(ids, msg)?];
        if !msg.attachments.is_empty() || !msg.mentions.is_empty() || msg.sender.is_some() {
            self.extras
                .insert(turn_id, (msg.clone(), attachments.to_vec()));
        }
        self.pump(&mut out);
        Ok(out)
    }

    /// The prompt for a message: its text, then each image as an `image`
    /// part (when the agent takes images), embedded files, and mention links.
    fn prompt(
        &mut self,
        msg: &UserMessage,
        attachments: &[PreparedAttachment],
        out: &mut Vec<Effect>,
    ) -> Vec<Value> {
        let mut parts = Vec::new();
        if !msg.text.is_empty() {
            parts.push(json!({"type": "text", "text": msg.text}));
        }
        for (attachment, prepared) in msg.attachments.iter().zip(attachments) {
            let path = self.absolute(&attachment.path);
            if !attachment.mime.starts_with("image/") {
                if self.prompt_embedded
                    && let PreparedAttachment::Bytes(bytes) = prepared
                {
                    parts.push(json!({
                        "type": "resource",
                        "resource": {
                            "uri": file_uri(&path),
                            "mimeType": attachment.mime,
                            "blob": base64::engine::general_purpose::STANDARD.encode(bytes),
                        },
                    }));
                } else {
                    out.push(self.warn(format!(
                        "{} was not sent: this agent does not take embedded files.",
                        file_name(&path)
                    )));
                }
                continue;
            }
            if !self.prompt_image {
                let text = format!(
                    "{} was not sent: this agent does not take images.",
                    file_name(&path)
                );
                out.push(self.warn(text));
                continue;
            }
            if let PreparedAttachment::Bytes(bytes) = prepared {
                parts.push(json!({
                    "type": "image",
                    "mimeType": attachment.mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                }));
            }
        }
        for mention in &msg.mentions {
            parts.push(resource_link(&self.absolute(&mention.path)));
        }
        // Native slash commands can be accepted before the agent advertises them.
        if msg.text.trim_start().starts_with('/') {
            return parts;
        }
        if let Some(context) = msg.sender_context() {
            parts.push(json!({"type": "text", "text": context}));
        }
        if self.assistant_workspace_context
            && let Some(note) = self.options.workspace_instructions.take()
        {
            parts.push(json!({
                "type": "text",
                "text": note,
                "annotations": {"audience": ["assistant"]},
            }));
        }
        parts
    }

    fn absolute(&self, path: &str) -> String {
        if Path::new(path).is_absolute() || path.starts_with('/') {
            path.to_owned()
        } else {
            Path::new(&self.options.cwd)
                .join(path)
                .to_string_lossy()
                .into_owned()
        }
    }

    fn open_session(&mut self, out: &mut Vec<Effect>) {
        let mut params = json!({"cwd": self.options.cwd, "mcpServers": []});
        if let Some(session_id) = self.options.resume.clone() {
            if self.can_load {
                if self.options.import_history && self.verified_resume_cwd.is_none() {
                    if !self.can_list {
                        self.open_failed("This adapter cannot verify the worktree of an explicitly selected session.".into(), out);
                        return;
                    }
                    out.push(self.verify_resume_scope(None, 32));
                    return;
                }
                params["sessionId"] = session_id.into();
                self.replaying = true;
                if self.options.import_history {
                    self.replay = Some(super::Conversation::new(
                        "",
                        self.thread.clone(),
                        self.capabilities(),
                    ));
                }
                out.push(self.call(Call::OpenSession { loading: true }, "session/load", params));
                return;
            }
            if self.options.require_exact_resume {
                self.open_failed(
                    "This ACP adapter cannot reopen this Point Guard conversation. Start a new conversation to continue.".into(),
                    out,
                );
                return;
            }
            if self.options.restore_only {
                return;
            }
            out.push(self.notice(
                &scoped(&self.options.id_scope, "no-resume"),
                NoticeLevel::Warning,
                "This agent cannot reopen an earlier session, so a new one was started.".into(),
            ));
        }
        if !self.options.restore_only {
            out.push(self.call(Call::OpenSession { loading: false }, "session/new", params));
        }
    }

    fn verify_resume_scope(&mut self, cursor: Option<&str>, remaining_pages: u8) -> Effect {
        let mut params = json!({"cwd": self.options.cwd});
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        self.call(
            Call::VerifyResumeScope { remaining_pages },
            "session/list",
            params,
        )
    }

    fn response(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let Some(call) = frame["id"].as_u64().and_then(|id| self.calls.remove(&id)) else {
            return;
        };
        let error = frame.get("error").map(|e| {
            let message = str_at(e, "message");
            if message.is_empty() {
                "request failed".to_owned()
            } else {
                message.to_owned()
            }
        });
        let result = &frame["result"];
        match call {
            Call::Initialize => {
                if let Some(error) = error {
                    self.open_failed(format!("The agent could not start: {error}"), out);
                    return;
                }
                if self.options.require_exact_resume
                    && result["protocolVersion"].as_u64() != Some(1)
                {
                    self.open_failed(
                        "Point Guard needs an adapter that speaks ACP v1 over stdio.".into(),
                        out,
                    );
                    return;
                }
                let agent = &result["agentCapabilities"];
                self.initialized = true;
                self.can_load = agent["loadSession"].as_bool().unwrap_or(false);
                self.can_list = agent["sessionCapabilities"]["list"].is_object();
                self.can_delete = agent["sessionCapabilities"]["delete"].is_object();
                self.prompt_image = agent["promptCapabilities"]["image"]
                    .as_bool()
                    .unwrap_or(false);
                self.prompt_embedded = agent["promptCapabilities"]["embeddedContext"]
                    .as_bool()
                    .unwrap_or(false);
                // ACP's embeddedContext alone says nothing about audience
                // handling. OpenCode documents an assistant-only text part.
                let info = &result["agentInfo"];
                let goal = &result["_meta"]["goal"];
                if goal["version"] == 1 && goal["controlMethod"] == "_session/goal" {
                    self.goal_actions = goal["actions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|action| matches!(*action, "set" | "clear" | "pause" | "resume"))
                        .map(str::to_owned)
                        .collect();
                }
                self.claude_goal_storage = info["name"] == "@agentclientprotocol/claude-agent-acp"
                    && !self.goal_actions.is_empty();
                self.opencode_goal_plugin = info["name"] == "OpenCode"
                    && info["version"]
                        .as_str()
                        .and_then(super::version_parts)
                        .is_some_and(|version| {
                            version.as_slice() >= &[2, 3, 0] && version.first() == Some(&2)
                        });
                self.assistant_workspace_context = self.prompt_embedded
                    && info["name"].as_str() == Some("OpenCode")
                    && info["version"]
                        .as_str()
                        .and_then(super::version_parts)
                        .is_some_and(|version| {
                            version.first() == Some(&2) && version.as_slice() >= &[2, 1, 3]
                        });
                self.native_follow_up = !self.options.require_exact_resume
                    && result["protocolVersion"] == 1
                    && matches!(
                        info["name"].as_str(),
                        Some("OpenCode" | "openma-pi-acp" | "pi-acp")
                    )
                    && result["_meta"]["steering"]["supported"].as_bool() == Some(true);
                // Only now is it known what this agent can do.
                self.report_capabilities(out);
                self.auth_hint = result["authMethods"]
                    .as_array()
                    .and_then(|methods| methods.first())
                    .map(|m| str_at(m, "description").to_owned())
                    .unwrap_or_default();
                self.open_session(out);
            }
            Call::ListSessions(request_id) => {
                let result = match (error, result["sessions"].as_array()) {
                    (Some(error), _) => Err(error),
                    (None, None) => Err("The adapter returned an invalid session list.".into()),
                    (None, Some(sessions)) => Ok(sessions
                        .iter()
                        .filter_map(|session| {
                            Some(NativeSession {
                                id: session["sessionId"].as_str()?.to_owned(),
                                cwd: session["cwd"].as_str()?.to_owned(),
                                label: str_at(session, "title").to_owned(),
                            })
                        })
                        .collect()),
                };
                out.push(Effect::NativeSessions { request_id, result });
            }
            Call::VerifyResumeScope { remaining_pages } => {
                let cwd = result["sessions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|session| session["sessionId"].as_str() == self.options.resume.as_deref())
                    .and_then(|session| session["cwd"].as_str())
                    .filter(|cwd| !cwd.is_empty());
                if let Some(error) = error {
                    self.open_failed(
                        format!("The adapter could not verify the session scope: {error}"),
                        out,
                    );
                } else if let Some(cwd) = cwd {
                    self.verified_resume_cwd = Some(cwd.to_owned());
                    self.open_session(out);
                } else if let Some(cursor) = result["nextCursor"].as_str().filter(|_| {
                    remaining_pages > 1
                        && result["sessions"]
                            .as_array()
                            .is_some_and(|sessions| !sessions.is_empty())
                }) {
                    out.push(self.verify_resume_scope(Some(cursor), remaining_pages - 1));
                } else {
                    self.open_failed(
                        "The adapter did not list this session in the current worktree.".into(),
                        out,
                    );
                }
            }
            Call::OpenSession { loading } => {
                self.replaying = false;
                if let Some(error) = error {
                    let hint = if self.auth_hint.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", self.auth_hint)
                    };
                    self.open_failed(
                        format!("The agent could not open a session: {error}{hint}"),
                        out,
                    );
                    return;
                }
                if self.options.require_exact_resume && !result.is_object() {
                    self.open_failed(
                        "The Point Guard adapter returned an invalid ACP session response.".into(),
                        out,
                    );
                    return;
                }
                let id = if loading {
                    self.options.resume.clone().unwrap_or_default()
                } else {
                    str_at(result, "sessionId").to_owned()
                };
                if loading
                    && result["sessionId"]
                        .as_str()
                        .is_some_and(|actual| actual != id)
                {
                    self.open_failed(
                        "The adapter opened a different session than requested.".into(),
                        out,
                    );
                    return;
                }
                if id.is_empty() {
                    self.open_failed("The agent returned no session id".into(), out);
                    return;
                }
                self.session_id = Some(id.clone());
                if let Some(mut replay) = self.replay.take() {
                    let mut effects = Vec::new();
                    self.close_message(&mut effects);
                    for effect in effects {
                        if let Effect::Event(event) = effect {
                            replay.apply(&event, 0);
                        }
                    }
                    self.tools.clear();
                    out.push(Effect::NativeHistory {
                        items: super::Conversation::from_snapshot(replay.snapshot().clone())
                            .snapshot()
                            .items
                            .clone(),
                        limited: false,
                    });
                }
                if !self.goal_actions.is_empty() {
                    if let Some(value) = result["_meta"].get("goal") {
                        self.report_goal(value, out);
                    } else if !loading {
                        self.report_goal(&Value::Null, out);
                    }
                }
                let model = result["configOptions"]
                    .as_array()
                    .and_then(|options| {
                        options
                            .iter()
                            .find(|o| str_at(o, "category") == "model")
                            .map(|o| str_at(o, "currentValue"))
                    })
                    .filter(|m| !m.is_empty())
                    .or_else(|| {
                        Some(str_at(&result["models"], "currentModelId")).filter(|m| !m.is_empty())
                    });
                let thread = Thread {
                    agent_version: self.options.agent_version.clone(),
                    driver: DriverKind::Acp,
                    native_session_id: Some(id),
                    model: model.map(str::to_owned).or(self.thread.model.clone()),
                };
                if thread != self.thread {
                    self.thread = thread.clone();
                    out.push(Effect::event(Event::Thread { thread }));
                }
                self.config_options(&result["configOptions"], out);
                self.legacy_settings(result, out);
                self.report_capabilities(out);
                // The configured model, then anything asked for while the
                // session was opening, before the first prompt.
                let mut settings = std::mem::take(&mut self.held_settings);
                if let Some(model) = self.options.model.clone()
                    && model != model_now(result)
                    && !settings.iter().any(|(s, _)| *s == Setting::Model)
                {
                    settings.insert(0, (Setting::Model, model));
                }
                if self.options.permission == PermissionMode::Plan
                    && !settings
                        .iter()
                        .any(|(setting, value)| *setting == Setting::Mode && value != "plan")
                {
                    let plan = self.setting(Setting::Mode, "plan", true);
                    if plan.is_empty() {
                        self.open_failed("The agent does not offer plan mode.".into(), out);
                        return;
                    }
                    settings.retain(|(setting, _)| *setting != Setting::Mode);
                    out.extend(plan);
                }
                for (setting, value) in settings {
                    out.extend(self.setting(setting, &value, false));
                }
                self.pump(out);
            }
            Call::FollowUp { item } => {
                let owned = error.is_none() && result["outcome"] == "injected";
                let method_missing = frame.get("result").is_none()
                    && frame["error"]["code"].as_i64() == Some(-32601);
                let fallback = method_missing
                    || (error.is_none()
                        && result["outcome"] == "promptRequired"
                        && result["reason"] == "noRunningTurn");
                // Some Pi adapters also return "turnEnded" after a failed
                // downstream RPC. That reason does not prove non-delivery.
                if method_missing {
                    self.native_follow_up = false;
                    self.report_capabilities(out);
                }
                if owned {
                    out.push(Effect::NativeInboxAccepted {
                        message_id: item.id.clone(),
                    });
                    out.push(Effect::event(Event::Unqueued {
                        id: item.id.clone(),
                    }));
                    out.push(Effect::event(Event::Item { item: *item }));
                } else {
                    out.push(Effect::Steer {
                        message_id: item.id,
                        outcome: if fallback {
                            super::SteerOutcome::QueuedForNextTurn
                        } else {
                            super::SteerOutcome::Uncertain
                        },
                        fallback,
                    });
                }
                self.pump(out);
            }
            Call::Goal {
                command,
                message_id,
            } => {
                if error.is_none()
                    && let Some(id) = message_id.clone().or_else(|| self.turn())
                {
                    self.goal_confirmation = Some((command, id));
                    self.confirm_goal(out);
                }
                if let Some(message_id) = message_id {
                    out.push(Effect::ControlComplete { message_id, error });
                } else {
                    self.finish_goal(error, out);
                }
            }
            Call::Prompt => {
                self.close_message(out);
                let interrupted = self.turns.interrupting;
                // -32000 is the protocol's "authentication required"; OpenCode
                // also says so when the model's provider is not signed in.
                let failure = error.as_ref().map(|message| {
                    if frame["error"]["code"].as_i64() == Some(-32000)
                        || message.starts_with("Authentication required")
                    {
                        FailureKind::Auth
                    } else {
                        FailureKind::Other
                    }
                });
                if self.options.require_exact_resume
                    && failure == Some(FailureKind::Auth)
                    && !interrupted
                {
                    out.push(self.warn("Sign in to the Point Guard adapter or its provider on this computer. Check history before submitting again.".into()));
                }
                let stop_reason = result["stopReason"].as_str().map(str::to_owned);
                if stop_reason.is_some()
                    && let Some((acknowledged, _)) = self.turns.acknowledge()
                {
                    out.push(acknowledged);
                }
                let (status, error) = match (error, stop_reason.as_deref().unwrap_or_default()) {
                    (Some(_), _) if interrupted => (TurnStatus::Interrupted, None),
                    (Some(error), _) => (TurnStatus::Failed, Some(error)),
                    (None, "cancelled") => (TurnStatus::Interrupted, None),
                    (None, "refusal") => (
                        TurnStatus::Failed,
                        Some("The agent declined to continue.".to_owned()),
                    ),
                    (None, "max_tokens") => (
                        TurnStatus::Failed,
                        Some("The agent reached its token limit before finishing.".into()),
                    ),
                    (None, "max_turn_requests") => (
                        TurnStatus::Failed,
                        Some("The agent reached its request limit before finishing.".into()),
                    ),
                    (None, "end_turn") => (TurnStatus::Completed, None),
                    (None, _) => (
                        TurnStatus::Failed,
                        Some("The agent returned an unrecognized stop reason.".into()),
                    ),
                };
                self.tools.clear();
                self.pending.clear();
                // `PromptResponse.usage`: what this turn used.
                let usage = token_counts(&result["usage"]).map(|counts| {
                    self.usage.last = Some(counts);
                    out.push(session(SessionInfoUpdate {
                        usage: Some(self.usage.clone()),
                        ..Default::default()
                    }));
                    Usage {
                        last: Some(counts),
                        context_used: self.usage.context_used,
                        context_window: self.usage.context_window,
                        ..Default::default()
                    }
                });
                if let Some(turn_id) = self.turns.finish() {
                    out.push(Effect::event(Event::TurnEnded {
                        stop_reason,
                        ended_at_ms: None,
                        failure: if status == TurnStatus::Failed {
                            failure.or(Some(FailureKind::Other))
                        } else {
                            None
                        },
                        retry_at_ms: None,
                        turn_id,
                        status,
                        error,
                        usage,
                    }));
                }
                self.pump(out);
            }
            Call::Setting {
                setting,
                legacy_value,
                startup_plan,
            } => {
                if let Some(error) = error {
                    if startup_plan {
                        self.open_failed(
                            format!("The agent could not enter plan mode: {error}"),
                            out,
                        );
                        return;
                    }
                    let text = format!("The {} was not changed: {error}", setting.noun());
                    out.push(self.warn(text));
                } else if let Some(value) = legacy_value {
                    // The legacy RPC confirms the requested value with an empty result.
                    self.confirm(setting, &value, out);
                } else {
                    let options = &result["configOptions"];
                    self.config_options(options, out);
                    if startup_plan
                        && !options.as_array().is_some_and(|options| {
                            options.iter().any(|option| {
                                str_at(option, "category") == "mode"
                                    && str_at(option, "currentValue") == "plan"
                            })
                        })
                    {
                        self.open_failed("The agent did not confirm plan mode.".into(), out);
                        return;
                    }
                }
                self.pump(out);
            }
        }
    }

    /// An adapter can recycle a JSON-RPC ID after replying. Each visible request
    /// keeps a unique ID so a delayed answer cannot authorize a different tool.
    fn point_guard_request_id(&mut self, rpc_id: &Value) -> Option<String> {
        if !(rpc_id.is_string() || rpc_id.is_number())
            || self
                .pending
                .values()
                .any(|pending| pending.rpc_id == *rpc_id)
        {
            return None;
        }
        self.request_sequence += 1;
        Some(scoped(
            &self.options.id_scope,
            &format!("request-{}", self.request_sequence),
        ))
    }

    fn permission(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let rpc_id = frame["id"].clone();
        let params = &frame["params"];
        if self.options.require_exact_resume
            && (self.replaying
                || self.session_id.as_deref() != params["sessionId"].as_str()
                || self.session_id.is_none()
                || self.turn().is_none())
        {
            out.push(Effect::Write(json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {"outcome": {"outcome": "cancelled"}},
            })));
            return;
        }
        let id = if self.options.require_exact_resume {
            let Some(id) = self.point_guard_request_id(&rpc_id) else {
                return;
            };
            id
        } else {
            let id = rpc_id
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| rpc_id.to_string());
            scoped(&self.options.id_scope, &format!("rpc-{id}"))
        };
        let mut stop_held = false;
        // Some agents ask for permission before emitting any session update.
        // The request itself proves the active prompt reached this session.
        if params["sessionId"].as_str() == self.session_id.as_deref()
            && self.calls.values().any(|call| matches!(call, Call::Prompt))
            && let Some((event, stop)) = self.turns.acknowledge()
        {
            out.push(event);
            stop_held = stop;
        }
        let call = &params["toolCall"];
        let tool_id = str_at(call, "toolCallId");
        if !tool_id.is_empty() {
            self.tool_update(call, out);
        }
        let kind = match str_at(call, "kind") {
            "execute" => RequestKind::Command,
            "edit" | "delete" | "move" => RequestKind::FileChange,
            _ => RequestKind::Tool,
        };
        let command = str_at(&call["rawInput"], "command");
        let path = str_at(&call["locations"][0], "path");
        let title = str_at(call, "title");
        let request = RuntimeRequest {
            id,
            turn_id: self.turn(),
            item_id: (!tool_id.is_empty()).then(|| scoped(&self.options.id_scope, tool_id)),
            kind,
            title: match kind {
                RequestKind::Command => "Run a command".to_owned(),
                RequestKind::FileChange => "Edit a file".to_owned(),
                _ if title.is_empty() => "Use a tool".to_owned(),
                _ => title.to_owned(),
            },
            detail: [command, path, title]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or("")
                .to_owned(),
            options: params["options"]
                .as_array()
                .map(|options| {
                    options
                        .iter()
                        .map(|o| RequestOption {
                            id: str_at(o, "optionId").to_owned(),
                            label: str_at(o, "name").to_owned(),
                            kind: match str_at(o, "kind") {
                                "allow_once" => OptionKind::AllowOnce,
                                "allow_always" => OptionKind::AllowAlways,
                                "reject_once" | "reject_always" => OptionKind::Deny,
                                _ => OptionKind::Other,
                            },
                        })
                        .collect()
                })
                .unwrap_or_default(),
            questions: Vec::new(),
            status: RequestStatus::Pending,
        };
        let mut request = request;
        let cancel_option =
            (!request.options.iter().any(|o| o.kind == OptionKind::Deny)).then(|| {
                let mut id = DECLINE.to_owned();
                while request.options.iter().any(|option| option.id == id) {
                    id.push(':');
                }
                request.options.push(RequestOption {
                    id: id.clone(),
                    label: "Decline".into(),
                    kind: OptionKind::Cancel,
                });
                id
            });
        out.push(Effect::event(Event::Request {
            request: request.clone(),
        }));
        self.pending.insert(
            request.id.clone(),
            Pending {
                rpc_id,
                request,
                form: None,
                cancel_option,
            },
        );
        if stop_held {
            out.extend(self.interrupt());
        }
    }

    fn acknowledge_request(&mut self, out: &mut Vec<Effect>) {
        if let Some((event, stop_held)) = self.turns.acknowledge() {
            out.push(event);
            if stop_held {
                out.extend(self.interrupt());
            }
        }
    }

    fn elicit(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let params = &frame["params"];
        let rpc_id = frame["id"].clone();
        if self.replaying
            || self.session_id.is_none()
            || self.session_id.as_deref() != params["sessionId"].as_str()
            || self.turn().is_none()
        {
            out.push(Effect::Write(
                json!({"jsonrpc": "2.0", "id": rpc_id, "result": {"action": "cancel"}}),
            ));
            return;
        }
        let Some(form) = Form::parse(params) else {
            out.push(Effect::Write(json!({
                "jsonrpc": "2.0", "id": rpc_id,
                "error": {"code": -32602, "message": "PurePoint supports session-scoped text, choice and boolean ACP forms."},
            })));
            return;
        };
        let Some(id) = self.point_guard_request_id(&rpc_id) else {
            return;
        };
        let request = RuntimeRequest {
            id,
            turn_id: self.turn(),
            item_id: params["toolCallId"]
                .as_str()
                .map(|id| scoped(&self.options.id_scope, id)),
            kind: RequestKind::Question,
            title: str_at(params, "message").to_owned(),
            detail: String::new(),
            options: Vec::new(),
            questions: form.questions(),
            status: RequestStatus::Pending,
        };
        out.push(Effect::event(Event::Request {
            request: request.clone(),
        }));
        self.pending.insert(
            request.id.clone(),
            Pending {
                rpc_id,
                request,
                form: Some(form),
                cancel_option: None,
            },
        );
        self.acknowledge_request(out);
    }
}

impl Driver for AcpDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Acp
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: true,
            interrupt: true,
            approvals: true,
            questions: self.options.require_exact_resume,
            resume: self.can_load,
            set_model: self.model_control.is_some(),
            set_mode: self.mode_control.is_some(),
            attachments: self.prompt_image,
            // A second prompt while one runs is refused: messages queue.
            steer: false,
            native_follow_up: self.native_follow_up,
            compact: self.commands.iter().any(|c| c.name == "compact"),
            cost: self.usage.cost.is_some(),
        }
    }

    fn launch_args(&self) -> Vec<String> {
        Vec::new()
    }

    fn start(&mut self) -> Vec<Effect> {
        let mut params = json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
            },
            "clientInfo": {
                "name": "purepoint",
                "title": "PurePoint",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        if self.options.require_exact_resume {
            params["clientCapabilities"]["elicitation"] = json!({"form": {}});
        }
        vec![
            Effect::event(Event::Thread {
                thread: self.thread.clone(),
            }),
            self.call(Call::Initialize, "initialize", params),
        ]
    }

    fn activate(&mut self) -> Vec<Effect> {
        let mut out = Vec::new();
        if std::mem::take(&mut self.options.restore_only)
            && self.initialized
            && self.session_id.is_none()
            && !self
                .calls
                .values()
                .any(|call| matches!(call, Call::OpenSession { .. }))
        {
            self.open_session(&mut out);
        }
        out
    }

    fn discard_unused_session(&mut self) -> Option<Value> {
        let session_id = self.session_id.as_ref().filter(|_| self.can_delete)?;
        self.next_id += 1;
        Some(json!({
            "jsonrpc": "2.0", "id": self.next_id, "method": "session/delete",
            "params": {"sessionId": session_id},
        }))
    }

    fn starting(&self) -> bool {
        !self.initialized
            || self.calls.values().any(|call| {
                matches!(
                    call,
                    Call::OpenSession { .. } | Call::VerifyResumeScope { .. }
                )
            })
    }

    fn handle(&mut self, frame: &Value) -> Vec<Effect> {
        let mut out = Vec::new();
        match (frame.get("method").and_then(Value::as_str), frame.get("id")) {
            (Some("session/request_permission"), Some(_)) => self.permission(frame, &mut out),
            (Some("elicitation/create"), Some(_)) if self.options.require_exact_resume => {
                self.elicit(frame, &mut out)
            }
            (Some(_), Some(id)) => out.push(Effect::Write(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "not supported by this client"},
            }))),
            (Some("session/update"), None) => self.update(&frame["params"], &mut out),
            (Some(_), None) => {}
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
            &[],
        )
    }

    fn send_message(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
    ) -> Result<Vec<Effect>, DriverError> {
        self.send_with_ids(ids, message, &[])
    }

    fn send_prepared(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
        attachments: &[PreparedAttachment],
    ) -> Result<Vec<Effect>, DriverError> {
        self.send_with_ids(ids, message, attachments)
    }

    fn can_follow_up(&self, message: &UserMessage) -> bool {
        self.native_follow_up
            && self.session_id.is_some()
            && self.turns.current().is_some()
            && self.turns.acknowledged()
            && !self.turns.interrupting
            && !self.following_up()
            && !message.text.trim().is_empty()
            && !message.text.trim_start().starts_with(['/', '!'])
    }

    fn can_mutate_active_goal(&self, message: &UserMessage) -> bool {
        let (name, argument) = slash_command(&message.text);
        if name != Some("goal")
            || self.turns.interrupting
            || self.session_id.is_none()
            || self.goal_confirmation.is_some()
            || !self.calls.values().any(|call| matches!(call, Call::Prompt))
            || self
                .calls
                .values()
                .any(|call| matches!(call, Call::Goal { .. }))
        {
            return false;
        }
        let action = match GoalCommand::parse(argument) {
            GoalCommand::Set(_) => "set",
            GoalCommand::Clear => "clear",
            GoalCommand::Pause => "pause",
            GoalCommand::Resume => "resume",
            GoalCommand::Read => return false,
        };
        self.goal_actions
            .iter()
            .any(|supported| supported == action)
    }

    fn mutate_active_goal(
        &mut self,
        ids: SendIds,
        message: &UserMessage,
    ) -> Result<Vec<Effect>, DriverError> {
        if !self.can_mutate_active_goal(message) {
            return Err(DriverError::Unsupported("changing an active goal"));
        }
        if !message.attachments.is_empty() || !message.mentions.is_empty() {
            return Err(DriverError::InvalidDecision("/goal takes text only".into()));
        }
        let mut out = Vec::new();
        let session_id = self.session_id.clone().expect("checked above");
        self.goal_control(
            &session_id,
            GoalCommand::parse(slash_command(&message.text).1),
            Some(ids.message_id),
            &mut out,
        );
        Ok(out)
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
        let mut out = Vec::new();
        let prompt = self.prompt(message, attachments, &mut out);
        let mut item = Item::new(
            ids.message_id,
            None,
            ItemStatus::Completed,
            ItemBody::UserMessage {
                text: message.text.clone(),
                attachments: (!message.attachments.is_empty()).then(|| message.attachments.clone()),
                mentions: (!message.mentions.is_empty()).then(|| message.mentions.clone()),
            },
        );
        item.sender.clone_from(&message.sender);
        let params = json!({"sessionId": self.session_id, "prompt": prompt});
        out.push(self.call(
            Call::FollowUp {
                item: Box::new(item),
            },
            "_session/steering",
            params,
        ));
        Ok(Some(out))
    }

    fn abandon_steer(&mut self, message_id: &str) {
        self.calls
            .retain(|_, call| !matches!(call, Call::FollowUp { item } if item.id == message_id));
    }

    fn set_model(&mut self, model: &str) -> Result<Vec<Effect>, DriverError> {
        Ok(AcpDriver::set_model(self, model))
    }

    fn set_mode(&mut self, mode: &str) -> Result<Vec<Effect>, DriverError> {
        Ok(AcpDriver::set_mode(self, mode))
    }

    fn compact(&mut self) -> Result<Vec<Effect>, DriverError> {
        Ok(AcpDriver::compact(self))
    }

    fn interrupt(&mut self) -> Vec<Effect> {
        if self.turns.current().is_none() {
            return Vec::new();
        }
        self.turns.interrupting = true;
        let Some(session_id) = self.session_id.clone() else {
            return Vec::new();
        };
        // Held until the agent shows it has the prompt: a cancel sent before
        // that can be ignored.
        if !self.turns.acknowledged() {
            self.turns.stop_held = true;
            return Vec::new();
        }
        let mut out = vec![Effect::Write(json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": {"sessionId": session_id},
        }))];
        // The protocol requires every open permission request to be answered
        // as cancelled when the turn is cancelled.
        for (_, mut pending) in self.pending.drain() {
            out.push(Effect::Write(json!({
                "jsonrpc": "2.0",
                "id": pending.rpc_id,
                "result": if pending.form.is_some() {
                    json!({"action": "cancel"})
                } else {
                    json!({"outcome": {"outcome": "cancelled"}})
                },
            })));
            pending.request.status = RequestStatus::Cancelled;
            out.push(Effect::event(Event::Request {
                request: pending.request,
            }));
        }
        out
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
        let result = if let Some(form) = &pending.form {
            form.answer(decision)?
        } else {
            let option = decision
                .option_id
                .as_deref()
                .filter(|id| pending.request.options.iter().any(|o| o.id == *id))
                .ok_or_else(|| {
                    DriverError::InvalidDecision(format!(
                        "request {request_id} has no option {:?}",
                        decision.option_id
                    ))
                })?;
            if pending.cancel_option.as_deref() == Some(option) {
                json!({"outcome": {"outcome": "cancelled"}})
            } else {
                json!({"outcome": {"outcome": "selected", "optionId": option}})
            }
        };
        let mut pending = self.pending.remove(request_id).expect("checked above");
        pending.request.status = RequestStatus::Resolved;
        Ok(vec![
            Effect::Write(json!({
                "jsonrpc": "2.0",
                "id": pending.rpc_id,
                "result": result,
            })),
            Effect::event(Event::Request {
                request: pending.request,
            }),
        ])
    }

    fn closed(&mut self, exit_code: Option<i32>) -> Vec<Effect> {
        let mut out = Vec::new();
        self.close_message(&mut out);
        self.session_id = None;
        if std::mem::take(&mut self.native_follow_up) {
            self.report_capabilities(&mut out);
        }
        self.pending.clear();
        self.tools.clear();
        self.held_settings.clear();
        let error = match exit_code {
            Some(code) => format!("The agent exited with code {code}"),
            None => "The agent exited".into(),
        };
        self.calls.retain(|_, call| {
            if let Call::Goal {
                message_id: Some(message_id),
                ..
            } = call
            {
                out.push(Effect::ControlComplete {
                    message_id: message_id.clone(),
                    error: Some(error.clone()),
                });
                false
            } else {
                true
            }
        });
        let interrupted = self.turns.interrupting;
        if let Some(turn_id) = self.turns.finish() {
            out.push(Effect::event(Event::TurnEnded {
                stop_reason: None,
                ended_at_ms: None,
                failure: Default::default(),
                retry_at_ms: Default::default(),
                turn_id,
                status: if interrupted {
                    TurnStatus::Interrupted
                } else {
                    TurnStatus::Failed
                },
                error: (!interrupted).then(|| error.clone()),
                usage: None,
            }));
        }
        self.open_error = Some(error);
        self.pump(&mut out);
        out
    }

    fn busy(&self) -> bool {
        self.turns.busy()
            || self.following_up()
            || self
                .calls
                .values()
                .any(|call| matches!(call, Call::Goal { .. }))
    }

    fn broken(&self) -> bool {
        self.open_error.is_some()
    }

    fn session_opened(&self) -> bool {
        self.session_id.is_some() && !self.broken()
    }

    fn list_sessions(&mut self, request_id: String) -> Result<Vec<Effect>, DriverError> {
        if !self.can_list {
            return Err(DriverError::Unsupported("listing native sessions"));
        }
        let cwd = self.options.cwd.clone();
        Ok(vec![self.call(
            Call::ListSessions(request_id),
            "session/list",
            json!({"cwd": cwd}),
        )])
    }

    fn goal_source(&self) -> Option<GoalSource> {
        if self.claude_goal_storage {
            return Some(GoalSource::ClaudeTranscript);
        }
        (self.opencode_goal_plugin && self.commands.iter().any(|command| command.name == "goal"))
            .then_some(GoalSource::OpenCodePlugin)
    }

    fn native_cwd(&self) -> Option<&str> {
        self.verified_resume_cwd.as_deref()
    }
}

fn session(update: SessionInfoUpdate) -> Effect {
    Effect::event(Event::SessionInfo {
        session: Box::new(update),
    })
}

/// The current model a `session/new` or `session/load` result names.
fn model_now(result: &Value) -> String {
    result["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| str_at(o, "category") == "model")
        .map(|o| str_at(o, "currentValue"))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| str_at(&result["models"], "currentModelId"))
        .to_owned()
}

/// A select option's choices as (value, label, description), with grouped
/// choices (`{group, name, options}`) flattened.
fn select_options(options: &Value) -> Vec<(String, String, Option<String>)> {
    let mut out = Vec::new();
    for option in options.as_array().into_iter().flatten() {
        if option["options"].is_array() {
            out.extend(select_options(&option["options"]));
            continue;
        }
        let value = str_at(option, "value");
        if !value.is_empty() {
            out.push((
                value.to_owned(),
                label(option, "value"),
                description(option),
            ));
        }
    }
    out
}

fn label(value: &Value, id_key: &str) -> String {
    first(value, &["name", id_key]).to_owned()
}

fn description(value: &Value) -> Option<String> {
    Some(str_at(value, "description"))
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
}

/// ACP's `Usage`: `{inputTokens, outputTokens, totalTokens, thoughtTokens,
/// cachedReadTokens, cachedWriteTokens}`.
fn token_counts(usage: &Value) -> Option<TokenCounts> {
    if !usage.is_object() {
        return None;
    }
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    Some(TokenCounts {
        input_tokens: n("inputTokens"),
        output_tokens: n("outputTokens"),
        cache_read_tokens: n("cachedReadTokens"),
        cache_write_tokens: n("cachedWriteTokens"),
        reasoning_tokens: n("thoughtTokens"),
    })
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A `resource_link` prompt part for a file on this machine.
fn resource_link(path: &str) -> Value {
    json!({"type": "resource_link", "uri": file_uri(path), "name": file_name(path)})
}

/// A `file://` URI, with anything outside a path's plain characters
/// percent-encoded. Windows paths (`C:\\x`) get forward slashes.
fn file_uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut uri = String::from("file://");
    if !path.starts_with('/') {
        uri.push('/');
    }
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                uri.push(byte as char)
            }
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

fn first<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|k| str_at(value, k))
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

/// A web search tool (OpenCode `websearch`, Gemini `google_web_search`)
/// with the query it ran.
fn is_web_search(tool: &Tool) -> bool {
    let name = tool.name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    matches!(tool.kind.as_str(), "search" | "fetch" | "other" | "")
        && name.ends_with("websearch")
        && !first(&tool.raw_input, &["query", "q"]).is_empty()
}

fn tool_item(id: &str, tool: &Tool) -> Item {
    let status = match tool.status.as_str() {
        "completed" => ItemStatus::Completed,
        "failed" => ItemStatus::Failed,
        _ => ItemStatus::Running,
    };
    let output = {
        let shown = content_text(&tool.content);
        if shown.is_empty() {
            first(&tool.raw_output, &["output", "stdout", "text"]).to_owned()
        } else {
            shown
        }
    };
    let path = {
        let from_input = first(&tool.raw_input, &["filePath", "file_path", "path"]);
        if from_input.is_empty() {
            str_at(&tool.locations[0], "path")
        } else {
            from_input
        }
    };
    let body = match tool.kind.as_str() {
        "execute" => {
            let command = str_at(&tool.raw_input, "command");
            ItemBody::Command {
                command: if command.is_empty() {
                    tool.title.clone()
                } else {
                    command.to_owned()
                },
                output,
                exit_code: tool.raw_output["metadata"]["exit"]
                    .as_i64()
                    .or_else(|| tool.raw_output["exitCode"].as_i64())
                    .or_else(|| tool.raw_output["exit_code"].as_i64())
                    .map(|c| c as i32),
            }
        }
        "edit" | "delete" | "move" => {
            let deleted = tool.kind == "delete";
            let mut changes: Vec<FileChange> = tool
                .diffs
                .iter()
                .map(|block| {
                    let old = block["oldText"].as_str();
                    let new = str_at(block, "newText");
                    FileChange {
                        path: str_at(block, "path").to_owned(),
                        kind: match old {
                            _ if deleted => FileChangeKind::Delete,
                            None => FileChangeKind::Add,
                            Some(_) => FileChangeKind::Modify,
                        },
                        diff: replace_diff(old.unwrap_or(""), new),
                        hunks: Vec::new(),
                    }
                })
                .collect();
            if changes.is_empty() && !path.is_empty() {
                let old = first(&tool.raw_input, &["oldString", "old_string", "oldText"]);
                let new = first(
                    &tool.raw_input,
                    &["newString", "new_string", "newText", "content"],
                );
                changes.push(FileChange {
                    path: path.to_owned(),
                    kind: if deleted {
                        FileChangeKind::Delete
                    } else if old.is_empty() {
                        FileChangeKind::Add
                    } else {
                        FileChangeKind::Modify
                    },
                    diff: replace_diff(old, new),
                    hunks: Vec::new(),
                });
            }
            ItemBody::FileChange { changes }
        }
        _ if is_web_search(tool) => ItemBody::WebSearch {
            query: first(&tool.raw_input, &["query", "q"]).to_owned(),
            results: Vec::new(),
        },
        kind => ItemBody::Tool {
            name: if tool.title.is_empty() {
                kind.to_owned()
            } else {
                tool.title.clone()
            },
            category: match kind {
                "read" => ToolCategory::Read,
                "search" => ToolCategory::Search,
                "fetch" => ToolCategory::Fetch,
                "think" => ToolCategory::Think,
                _ => ToolCategory::Other,
            },
            title: path.to_owned(),
            input: pretty(&tool.raw_input),
            output,
        },
    };
    Item {
        id: id.to_owned(),
        turn_id: tool.turn_id.clone(),
        status,
        body,
        parent_item_id: None,
        sender: None,
        started_at_ms: None,
        ended_at_ms: None,
    }
}

#[cfg(test)]
#[path = "acp_tests.rs"]
mod tests;
