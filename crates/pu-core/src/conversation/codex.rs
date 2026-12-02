//! Codex over `codex app-server`: JSON-RPC as newline-delimited JSON.
//!
//! The app-server is the interface OpenAI's own clients use, and it runs on
//! the login `codex` already has (ChatGPT plan or API key). Message shapes
//! follow the schema `codex app-server generate-json-schema` prints for
//! codex-cli 0.172.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::driver::{Turns, content_text, pretty, scoped, str_at};
use super::{
    Capabilities, Decision, Driver, DriverError, DriverKind, Effect, Event, FailureKind,
    FileChange, FileChangeKind, Item, ItemBody, ItemStatus, NoticeLevel, OpenOptions, OptionKind,
    PermissionMode, PlanEntry, PlanStatus, Question, QuestionOption, RequestKind, RequestOption,
    RequestStatus, RuntimeRequest, SendIds, Thread, ToolCategory, TurnStatus,
};

enum Call {
    Initialize,
    OpenThread,
    StartTurn,
    Other,
}

struct Pending {
    rpc_id: Value,
    method: String,
    params: Value,
    request: RuntimeRequest,
}

pub struct CodexDriver {
    options: OpenOptions,
    turns: Turns,
    thread: Thread,
    thread_id: Option<String>,
    /// Why the thread could not be opened; every message then fails with it.
    open_error: Option<String>,
    native_turn: Option<String>,
    /// The current turn's message, held until the thread is open.
    unsent: Option<String>,
    interrupt_sent: bool,
    /// Why the turn that is ending failed, from Codex's own error kind.
    failure: Option<FailureKind>,
    next_id: u64,
    calls: HashMap<u64, Call>,
    pending: HashMap<String, Pending>,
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
            options,
            turns: Turns::default(),
            thread,
            thread_id: None,
            open_error: None,
            native_turn: None,
            unsent: None,
            interrupt_sent: false,
            failure: None,
            next_id: 0,
            calls: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    fn call(&mut self, kind: Call, method: &str, params: Value) -> Effect {
        self.next_id += 1;
        self.calls.insert(self.next_id, kind);
        Effect::Write(json!({"id": self.next_id, "method": method, "params": params}))
    }

    fn turn(&self) -> Option<String> {
        self.turns.current().map(str::to_owned)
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
        let Some(thread_id) = self.thread_id.clone() else {
            return;
        };
        // Stopped before it was ever sent: end it here.
        if self.unsent.is_some() && self.turns.interrupting {
            self.unsent = None;
            self.end_turn(TurnStatus::Interrupted, None, out);
            return;
        }
        if let Some(text) = self.unsent.take() {
            let mut params = json!({
                "threadId": thread_id,
                "input": [{"type": "text", "text": text, "text_elements": []}],
            });
            if self.options.permission == PermissionMode::Plan
                && let Some(model) = &self.thread.model
            {
                params["collaborationMode"] = json!({
                    "mode": "plan",
                    "settings": {"model": model},
                });
            }
            out.push(self.call(Call::StartTurn, "turn/start", params));
        }
    }

    fn end_turn(&mut self, status: TurnStatus, error: Option<String>, out: &mut Vec<Effect>) {
        let interrupted = self.turns.interrupting;
        self.interrupt_sent = false;
        self.native_turn = None;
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
            out.push(Effect::Event(Event::TurnEnded {
                failure,
                retry_at_ms: None,
                turn_id,
                status,
                error,
                usage: None,
            }));
        }
        self.pump(out);
    }

    fn response(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let Some(call) = frame["id"].as_u64().and_then(|id| self.calls.remove(&id)) else {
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
        match call {
            Call::Initialize => {
                if let Some(error) = error {
                    self.open_failed(format!("Codex could not start: {error}"), out);
                    return;
                }
                out.push(Effect::Write(json!({"method": "initialized"})));
                let mut params = json!({"cwd": self.options.cwd});
                match self.options.permission {
                    PermissionMode::AgentDefault => {}
                    PermissionMode::Ask => {
                        params["approvalPolicy"] = "untrusted".into();
                        params["sandbox"] = "workspace-write".into();
                    }
                    PermissionMode::AcceptEdits => {
                        params["approvalPolicy"] = "on-request".into();
                        params["sandbox"] = "workspace-write".into();
                    }
                    PermissionMode::Plan => {
                        params["approvalPolicy"] = "never".into();
                        params["sandbox"] = "read-only".into();
                    }
                    PermissionMode::Auto => {
                        params["approvalPolicy"] = "never".into();
                        params["sandbox"] = "workspace-write".into();
                    }
                }
                if let Some(model) = &self.options.model {
                    params["model"] = model.clone().into();
                }
                let effect = match self.options.resume.clone() {
                    Some(thread_id) => {
                        params["threadId"] = thread_id.into();
                        params["excludeTurns"] = true.into();
                        self.call(Call::OpenThread, "thread/resume", params)
                    }
                    None => self.call(Call::OpenThread, "thread/start", params),
                };
                out.push(effect);
            }
            Call::OpenThread => {
                if let Some(error) = error {
                    self.open_failed(format!("Codex could not open the session: {error}"), out);
                    return;
                }
                let result = &frame["result"];
                let id = str_at(&result["thread"], "id").to_owned();
                if id.is_empty() {
                    self.open_failed("Codex returned no session id".into(), out);
                    return;
                }
                self.thread_id = Some(id.clone());
                let model = str_at(result, "model");
                let thread = Thread {
                    agent_version: self.options.agent_version.clone(),
                    driver: DriverKind::Codex,
                    native_session_id: Some(id),
                    model: (!model.is_empty())
                        .then(|| model.to_owned())
                        .or(self.thread.model.clone()),
                };
                if thread != self.thread {
                    self.thread = thread.clone();
                    out.push(Effect::Event(Event::Thread { thread }));
                }
                self.pump(out);
            }
            Call::StartTurn => match error {
                Some(error) => self.end_turn(TurnStatus::Failed, Some(error), out),
                None => {
                    let id = str_at(&frame["result"]["turn"], "id");
                    if !id.is_empty() {
                        self.native_turn = Some(id.to_owned());
                    }
                    // A stop that arrived before the turn had an ID.
                    if self.turns.interrupting && !self.interrupt_sent {
                        out.extend(self.interrupt());
                    }
                }
            },
            Call::Other => {}
        }
    }

    fn open_failed(&mut self, error: String, out: &mut Vec<Effect>) {
        out.push(Effect::Event(Event::Item {
            item: Item {
                id: scoped(&self.options.id_scope, "open-error"),
                turn_id: None,
                status: ItemStatus::Completed,
                body: ItemBody::Notice {
                    level: NoticeLevel::Error,
                    text: error.clone(),
                },
                parent_item_id: None,
                started_at_ms: None,
                ended_at_ms: None,
            },
        }));
        self.open_error = Some(error);
        self.pump(out);
    }

    fn ours(&self, params: &Value) -> bool {
        let thread = str_at(params, "threadId");
        thread.is_empty() || self.thread_id.as_deref() == Some(thread)
    }

    fn notification(&mut self, method: &str, params: &Value, out: &mut Vec<Effect>) {
        if !self.ours(params) {
            return;
        }
        let scope = self.options.id_scope.clone();
        let scope = scope.as_str();
        let delta = |out: &mut Vec<Effect>| {
            let text = str_at(params, "delta");
            if !text.is_empty() {
                out.push(Effect::Event(Event::TextDelta {
                    item_id: scoped(scope, str_at(params, "itemId")),
                    text: text.to_owned(),
                }));
            }
        };
        match method {
            "turn/started" => {
                let id = str_at(&params["turn"], "id");
                if !id.is_empty() {
                    self.native_turn = Some(id.to_owned());
                }
                // A turn Codex opened by itself (a continuation after
                // background work) is still work to show.
                out.extend(self.turns.begin_unsolicited(scope));
                // Codex has registered the turn: a stop can now take effect.
                if let Some((event, _)) = self.turns.acknowledge() {
                    out.push(event);
                }
                if self.turns.interrupting {
                    out.extend(self.interrupt());
                }
            }
            "item/started" | "item/completed" => {
                if let Some(item) = item(
                    scope,
                    &params["item"],
                    method == "item/completed",
                    self.turn(),
                ) {
                    out.push(Effect::Event(Event::Item { item }));
                }
            }
            "item/agentMessage/delta"
            | "item/plan/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
            | "item/commandExecution/outputDelta" => delta(out),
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
            "serverRequest/resolved" => {
                let id = scoped(scope, &request_key(&params["requestId"]));
                if let Some(mut pending) = self.pending.remove(&id) {
                    pending.request.status = RequestStatus::Resolved;
                    out.push(Effect::Event(Event::Request {
                        request: pending.request,
                    }));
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
        out.push(Effect::Event(Event::Request {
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
            Effect::Event(Event::Thread {
                thread: self.thread.clone(),
            }),
            self.call(Call::Initialize, "initialize", params),
        ]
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
        let mut out = vec![self.turns.submit(ids, text)?];
        self.pump(&mut out);
        Ok(out)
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
            Effect::Event(Event::Request {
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
        if self.turns.current().is_some() {
            self.open_error = Some(error.clone());
            self.end_turn(TurnStatus::Failed, Some(error), &mut out);
        } else {
            self.open_error = Some(error);
            self.pump(&mut out);
        }
        out
    }

    fn busy(&self) -> bool {
        self.turns.busy()
    }

    fn broken(&self) -> bool {
        self.open_error.is_some()
    }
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

/// Map one Codex thread item. `None` for items the conversation does not show.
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
        "userMessage" | "hookPrompt" | "functionCallOutput" | "subAgentActivity" | "sleep" => {
            return None;
        }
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
                .map(|changes| {
                    changes
                        .iter()
                        .map(|c| FileChange {
                            path: str_at(c, "path").to_owned(),
                            kind: match str_at(&c["kind"], "type") {
                                "add" => FileChangeKind::Add,
                                "delete" => FileChangeKind::Delete,
                                _ => FileChangeKind::Modify,
                            },
                            diff: str_at(c, "diff").to_owned(),
                            hunks: Vec::new(),
                        })
                        .collect()
                })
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
        "webSearch" => tool(
            "web_search",
            ToolCategory::Fetch,
            str_at(native, "query"),
            String::new(),
            String::new(),
        ),
        "imageView" => tool(
            "view_image",
            ToolCategory::Read,
            str_at(native, "path"),
            String::new(),
            String::new(),
        ),
        "collabAgentToolCall" => tool(
            "agent",
            ToolCategory::Agent,
            str_at(native, "prompt"),
            String::new(),
            String::new(),
        ),
        "contextCompaction" => ItemBody::Notice {
            level: NoticeLevel::Info,
            text: "Earlier conversation was compacted.".into(),
        },
        "enteredReviewMode" | "exitedReviewMode" => ItemBody::Notice {
            level: NoticeLevel::Info,
            text: str_at(native, "review").to_owned(),
        },
        other => tool(other, ToolCategory::Other, "", String::new(), String::new()),
    };
    Some(Item {
        id: scoped(scope, id),
        turn_id,
        status: own_status.unwrap_or(lifecycle),
        body,
        parent_item_id: None,
        started_at_ms: None,
        ended_at_ms: None,
    })
}
