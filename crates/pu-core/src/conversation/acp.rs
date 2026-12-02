//! Any agent that speaks the Agent Client Protocol (ACP): JSON-RPC 2.0 as
//! newline-delimited JSON over stdio. OpenCode (`opencode acp`), Gemini
//! (`gemini --experimental-acp`), Cursor and others work through this one
//! driver with no agent-specific code. The agent's own option IDs are passed
//! through unchanged and nothing it does not advertise is emulated.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::driver::{Turns, content_text, pretty, replace_diff, scoped, str_at};

/// An option this driver adds when the agent offers no way to say no. The
/// protocol always accepts a cancelled outcome, so every request can be declined.
const DECLINE: &str = "pu:decline";
use super::{
    Capabilities, Decision, Driver, DriverError, DriverKind, Effect, Event, FailureKind,
    FileChange, FileChangeKind, Item, ItemBody, ItemStatus, NoticeLevel, OpenOptions, OptionKind,
    PermissionMode, PlanEntry, PlanStatus, RequestKind, RequestOption, RequestStatus,
    RuntimeRequest, SendIds, Thread, ToolCategory, TurnStatus,
};

enum Call {
    Initialize,
    OpenSession { loading: bool },
    Prompt,
    PlanMode,
}

#[derive(Default)]
struct Tool {
    title: String,
    kind: String,
    status: String,
    raw_input: Value,
    raw_output: Value,
    content: Value,
    locations: Value,
    turn_id: Option<String>,
}

struct OpenMessage {
    id: String,
    reasoning: bool,
    text: String,
}

struct Pending {
    rpc_id: Value,
    request: RuntimeRequest,
}

pub struct AcpDriver {
    options: OpenOptions,
    turns: Turns,
    thread: Thread,
    session_id: Option<String>,
    open_error: Option<String>,
    can_load: bool,
    auth_hint: String,
    /// True while the agent replays an earlier session's history on load.
    replaying: bool,
    /// The current turn's message, held until the session is open.
    unsent: Option<String>,
    next_id: u64,
    calls: HashMap<u64, Call>,
    tools: HashMap<String, Tool>,
    message: Option<OpenMessage>,
    message_seq: u64,
    pending: HashMap<String, Pending>,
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
            auth_hint: String::new(),
            replaying: false,
            unsent: None,
            next_id: 0,
            calls: HashMap::new(),
            tools: HashMap::new(),
            message: None,
            message_seq: 0,
            pending: HashMap::new(),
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
        Effect::Event(Event::Item {
            item: Item {
                id: id.to_owned(),
                turn_id: None,
                status: ItemStatus::Completed,
                body: ItemBody::Notice { level, text },
                parent_item_id: None,
                started_at_ms: None,
                ended_at_ms: None,
            },
        })
    }

    fn pump(&mut self, out: &mut Vec<Effect>) {
        if let Some(error) = self.open_error.clone() {
            self.unsent = None;
            if let Some(turn_id) = self.turns.finish() {
                out.push(Effect::Event(Event::TurnEnded {
                    failure: Default::default(),
                    retry_at_ms: Default::default(),
                    turn_id,
                    status: TurnStatus::Failed,
                    error: Some(error.clone()),
                    usage: None,
                }));
            }
            while let Some((turn_id, _)) = self.turns.next() {
                out.push(Effect::Event(Event::TurnStarted {
                    turn_id: turn_id.clone(),
                }));
                self.turns.finish();
                out.push(Effect::Event(Event::TurnEnded {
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
        if self.unsent.is_none()
            && let Some((turn_id, text)) = self.turns.next()
        {
            out.push(Effect::Event(Event::TurnStarted { turn_id }));
            self.unsent = Some(text);
        }
        if self
            .calls
            .values()
            .any(|call| matches!(call, Call::PlanMode))
        {
            return;
        }
        let Some(session_id) = self.session_id.clone() else {
            return;
        };
        // Stopped before it was ever sent: end it here.
        if self.unsent.is_some() && self.turns.interrupting {
            self.unsent = None;
            if let Some(turn_id) = self.turns.finish() {
                out.push(Effect::Event(Event::TurnEnded {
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
        if let Some(text) = self.unsent.take() {
            let params = json!({
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": text}],
            });
            out.push(self.call(Call::Prompt, "session/prompt", params));
        }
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
        Effect::Event(Event::Item {
            item: Item {
                id: open.id.clone(),
                turn_id: self.turn(),
                status,
                body,
                parent_item_id: None,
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
            open.reasoning == reasoning && (native.is_empty() || open.id.ends_with(native))
        });
        if continues {
            let open = self.message.as_mut().expect("checked above");
            open.text.push_str(&text);
            out.push(Effect::Event(Event::TextDelta {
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
            } else {
                format!("{prefix}:{native}")
            },
        );
        let open = OpenMessage {
            id,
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
        out.push(Effect::Event(Event::Item {
            item: tool_item(&scoped(&self.options.id_scope, &id), tool),
        }));
        if matches!(tool.status.as_str(), "completed" | "failed") {
            self.tools.remove(&id);
        }
    }

    fn update(&mut self, params: &Value, out: &mut Vec<Effect>) {
        if self.replaying || self.session_id.as_deref() != Some(str_at(params, "sessionId")) {
            return;
        }
        let update = &params["update"];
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
                out.push(Effect::Event(Event::Item {
                    item: Item {
                        id: format!("plan:{turn_id}"),
                        turn_id: Some(turn_id),
                        status: ItemStatus::Completed,
                        body: ItemBody::Plan { entries },
                        parent_item_id: None,
                        started_at_ms: None,
                        ended_at_ms: None,
                    },
                }));
            }
            _ => {}
        }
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
                self.can_load = result["agentCapabilities"]["loadSession"]
                    .as_bool()
                    .unwrap_or(false);
                // Only now is it known what this agent can do.
                out.push(Effect::Event(Event::Capabilities {
                    capabilities: self.capabilities(),
                }));
                self.auth_hint = result["authMethods"]
                    .as_array()
                    .and_then(|methods| methods.first())
                    .map(|m| str_at(m, "description").to_owned())
                    .unwrap_or_default();
                let mut params = json!({"cwd": self.options.cwd, "mcpServers": []});
                let effect = match self.options.resume.clone() {
                    Some(session_id) if self.can_load => {
                        params["sessionId"] = session_id.into();
                        self.replaying = true;
                        self.call(Call::OpenSession { loading: true }, "session/load", params)
                    }
                    resume => {
                        if resume.is_some() {
                            out.push(self.notice(
                                &scoped(&self.options.id_scope, "no-resume"),
                                NoticeLevel::Warning,
                                "This agent cannot reopen an earlier session, so a new one was started.".into(),
                            ));
                        }
                        self.call(Call::OpenSession { loading: false }, "session/new", params)
                    }
                };
                out.push(effect);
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
                let id = if loading {
                    self.options.resume.clone().unwrap_or_default()
                } else {
                    str_at(result, "sessionId").to_owned()
                };
                if id.is_empty() {
                    self.open_failed("The agent returned no session id".into(), out);
                    return;
                }
                self.session_id = Some(id.clone());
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
                    native_session_id: Some(id.clone()),
                    model: model.map(str::to_owned).or(self.thread.model.clone()),
                };
                if thread != self.thread {
                    self.thread = thread.clone();
                    out.push(Effect::Event(Event::Thread { thread }));
                }
                if self.options.permission == PermissionMode::Plan {
                    let option = result["configOptions"].as_array().and_then(|options| {
                        options.iter().find(|o| str_at(o, "category") == "mode")
                    });
                    let effect = if let Some(option) = option {
                        self.call(
                            Call::PlanMode,
                            "session/set_config_option",
                            json!({
                                "sessionId": id,
                                "configId": str_at(option, "id"),
                                "value": "plan",
                            }),
                        )
                    } else {
                        self.call(
                            Call::PlanMode,
                            "session/set_mode",
                            json!({
                                "sessionId": id,
                                "modeId": "plan",
                            }),
                        )
                    };
                    out.push(effect);
                } else {
                    self.pump(out);
                }
            }
            Call::PlanMode => {
                if let Some(error) = error {
                    self.open_failed(format!("The agent could not enter plan mode: {error}"), out);
                } else {
                    self.pump(out);
                }
            }
            Call::Prompt => {
                self.close_message(out);
                let interrupted = self.turns.interrupting;
                // -32000 is the protocol's "authentication required".
                let failure = error.as_ref().map(|_| {
                    if frame["error"]["code"].as_i64() == Some(-32000) {
                        FailureKind::Auth
                    } else {
                        FailureKind::Other
                    }
                });
                let (status, error) = match (error, str_at(result, "stopReason")) {
                    (Some(_), _) if interrupted => (TurnStatus::Interrupted, None),
                    (Some(error), _) => (TurnStatus::Failed, Some(error)),
                    (None, "cancelled") => (TurnStatus::Interrupted, None),
                    (None, "refusal") => (
                        TurnStatus::Failed,
                        Some("The agent declined to continue.".to_owned()),
                    ),
                    (None, _) => (TurnStatus::Completed, None),
                };
                self.tools.clear();
                self.pending.clear();
                if let Some(turn_id) = self.turns.finish() {
                    out.push(Effect::Event(Event::TurnEnded {
                        failure: if status == TurnStatus::Failed {
                            failure.or(Some(FailureKind::Other))
                        } else {
                            None
                        },
                        retry_at_ms: None,
                        turn_id,
                        status,
                        error,
                        usage: None,
                    }));
                }
                self.pump(out);
            }
        }
    }

    fn permission(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let rpc_id = frame["id"].clone();
        let params = &frame["params"];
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
            id: match &rpc_id {
                Value::String(s) => scoped(&self.options.id_scope, &format!("rpc-{s}")),
                other => scoped(&self.options.id_scope, &format!("rpc-{other}")),
            },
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
        if !request.options.iter().any(|o| o.kind == OptionKind::Deny) {
            request.options.push(RequestOption {
                id: DECLINE.into(),
                label: "Decline".into(),
                kind: OptionKind::Cancel,
            });
        }
        out.push(Effect::Event(Event::Request {
            request: request.clone(),
        }));
        self.pending
            .insert(request.id.clone(), Pending { rpc_id, request });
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
            questions: false,
            resume: self.can_load,
            set_model: false,
            set_mode: false,
            attachments: false,
            steer: false,
            compact: false,
            cost: false,
        }
    }

    fn launch_args(&self) -> Vec<String> {
        Vec::new()
    }

    fn start(&mut self) -> Vec<Effect> {
        let params = json!({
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
        vec![
            Effect::Event(Event::Thread {
                thread: self.thread.clone(),
            }),
            self.call(Call::Initialize, "initialize", params),
        ]
    }

    fn handle(&mut self, frame: &Value) -> Vec<Effect> {
        let mut out = Vec::new();
        match (frame.get("method").and_then(Value::as_str), frame.get("id")) {
            (Some("session/request_permission"), Some(_)) => self.permission(frame, &mut out),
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
        let mut out = vec![self.turns.submit(ids, text)?];
        self.pump(&mut out);
        Ok(out)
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
                "result": {"outcome": {"outcome": "cancelled"}},
            })));
            pending.request.status = RequestStatus::Cancelled;
            out.push(Effect::Event(Event::Request {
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
        let option = decision
            .option_id
            .as_deref()
            .filter(|id| pending.request.options.iter().any(|o| o.id == *id))
            .ok_or_else(|| {
                DriverError::InvalidDecision(format!(
                    "request {request_id} has no option {:?}",
                    decision.option_id
                ))
            })?
            .to_owned();
        let mut pending = self.pending.remove(request_id).expect("checked above");
        pending.request.status = RequestStatus::Resolved;
        Ok(vec![
            Effect::Write(json!({
                "jsonrpc": "2.0",
                "id": pending.rpc_id,
                "result": if option == DECLINE {
                    json!({"outcome": {"outcome": "cancelled"}})
                } else {
                    json!({"outcome": {"outcome": "selected", "optionId": option}})
                },
            })),
            Effect::Event(Event::Request {
                request: pending.request,
            }),
        ])
    }

    fn closed(&mut self, exit_code: Option<i32>) -> Vec<Effect> {
        let mut out = Vec::new();
        self.close_message(&mut out);
        self.session_id = None;
        self.pending.clear();
        self.tools.clear();
        let error = match exit_code {
            Some(code) => format!("The agent exited with code {code}"),
            None => "The agent exited".into(),
        };
        let interrupted = self.turns.interrupting;
        if let Some(turn_id) = self.turns.finish() {
            out.push(Effect::Event(Event::TurnEnded {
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
    }

    fn broken(&self) -> bool {
        self.open_error.is_some()
    }
}

fn first<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|k| str_at(value, k))
        .find(|s| !s.is_empty())
        .unwrap_or("")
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
                .content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| str_at(block, "type") == "diff")
                .map(|block| {
                    let old = block["oldText"].as_str();
                    FileChange {
                        path: str_at(block, "path").to_owned(),
                        kind: match old {
                            _ if deleted => FileChangeKind::Delete,
                            None => FileChangeKind::Add,
                            Some(_) => FileChangeKind::Modify,
                        },
                        diff: replace_diff(old.unwrap_or(""), str_at(block, "newText")),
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
        started_at_ms: None,
        ended_at_ms: None,
    }
}
