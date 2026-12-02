//! Claude Code over `--input-format stream-json --output-format stream-json`.
//!
//! This is the channel Anthropic's own Agent SDK uses to drive the installed
//! `claude` program, so the session runs on whatever login that program has.
//! Permission prompts arrive as `control_request` frames because the agent is
//! launched with `--permission-prompt-tool=stdio`.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::driver::{Turns, content_text, pretty, replace_diff, scoped, str_at};
use super::{
    Capabilities, Decision, Driver, DriverError, DriverKind, Effect, Event, FailureKind,
    FileChange, FileChangeKind, Item, ItemBody, ItemStatus, NoticeLevel, OpenOptions, OptionKind,
    PermissionMode, PlanEntry, PlanStatus, Question, QuestionOption, RequestKind, RequestOption,
    RequestStatus, RuntimeRequest, SendIds, Thread, ToolCategory, TurnStatus,
};

const ALLOW: &str = "allow";
const ALLOW_REMEMBER: &str = "allow_remember";
const DENY: &str = "deny";

enum Block {
    Text { id: String, text: String },
    Reasoning { id: String, text: String },
    Other,
}

struct ToolCall {
    name: String,
    input: Value,
    turn_id: Option<String>,
}

struct Pending {
    request: RuntimeRequest,
    /// The agent's own ID for the request, which the reply must carry.
    native_id: String,
    input: Value,
    suggestions: Value,
}

pub struct ClaudeDriver {
    options: OpenOptions,
    turns: Turns,
    thread: Thread,
    /// Message the stream events currently belong to.
    stream_message: Option<String>,
    blocks: HashMap<u64, Block>,
    /// Messages whose text arrived as stream events, so the full `assistant`
    /// frame that follows must not add it a second time.
    streamed: HashSet<String>,
    unstreamed: u64,
    tools: HashMap<String, ToolCall>,
    pending: HashMap<String, Pending>,
    control_seq: u64,
    /// The last usage-limit notice: whether the request was refused, and when the limit resets.
    limit: Option<(bool, Option<i64>)>,
    /// The agent named a sign-in problem during this turn.
    auth_failed: bool,
}

impl ClaudeDriver {
    pub fn new(options: OpenOptions) -> Self {
        let thread = Thread {
            agent_version: options.agent_version.clone(),
            driver: DriverKind::Claude,
            native_session_id: options.resume.clone().or(options.session_id.clone()),
            model: options.model.clone(),
        };
        Self {
            options,
            turns: Turns::default(),
            thread,
            stream_message: None,
            blocks: HashMap::new(),
            streamed: HashSet::new(),
            unstreamed: 0,
            tools: HashMap::new(),
            pending: HashMap::new(),
            control_seq: 0,
            limit: None,
            auth_failed: false,
        }
    }

    fn pump(&mut self, out: &mut Vec<Effect>) {
        if let Some((turn_id, text)) = self.turns.next() {
            out.push(Effect::Event(Event::TurnStarted { turn_id }));
            out.push(Effect::Write(json!({
                "type": "user",
                "message": {"role": "user", "content": [{"type": "text", "text": text}]},
            })));
        }
    }

    fn id(&self, native: &str) -> String {
        scoped(&self.options.id_scope, native)
    }

    fn turn(&self) -> Option<String> {
        self.turns.current().map(str::to_owned)
    }

    fn message_item(&self, id: &str, text: &str, reasoning: bool, status: ItemStatus) -> Effect {
        let body = if reasoning {
            ItemBody::Reasoning {
                text: text.to_owned(),
            }
        } else {
            ItemBody::AssistantMessage {
                text: text.to_owned(),
            }
        };
        Effect::Event(Event::Item {
            item: Item {
                id: id.to_owned(),
                turn_id: self.turn(),
                status,
                body,
                parent_item_id: None,
                started_at_ms: None,
                ended_at_ms: None,
            },
        })
    }

    fn stream_event(&mut self, event: &Value, out: &mut Vec<Effect>) {
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match str_at(event, "type") {
            "message_start" => {
                let id = str_at(&event["message"], "id").to_owned();
                self.blocks.clear();
                if !id.is_empty() {
                    self.streamed.insert(id.clone());
                    self.stream_message = Some(id);
                }
            }
            "content_block_start" => {
                let Some(message) = self.stream_message.clone() else {
                    return;
                };
                let block = &event["content_block"];
                let id = self.id(&format!("{message}:{index}"));
                let entry = match str_at(block, "type") {
                    "text" => {
                        let text = str_at(block, "text").to_owned();
                        out.push(self.message_item(&id, &text, false, ItemStatus::Running));
                        Block::Text { id, text }
                    }
                    "thinking" => {
                        let text = str_at(block, "thinking").to_owned();
                        out.push(self.message_item(&id, &text, true, ItemStatus::Running));
                        Block::Reasoning { id, text }
                    }
                    _ => Block::Other,
                };
                self.blocks.insert(index, entry);
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                let piece = match str_at(delta, "type") {
                    "text_delta" => str_at(delta, "text"),
                    "thinking_delta" => str_at(delta, "thinking"),
                    _ => return,
                };
                if let Some(Block::Text { id, text } | Block::Reasoning { id, text }) =
                    self.blocks.get_mut(&index)
                {
                    text.push_str(piece);
                    out.push(Effect::Event(Event::TextDelta {
                        item_id: id.clone(),
                        text: piece.to_owned(),
                    }));
                }
            }
            "content_block_stop" => match self.blocks.remove(&index) {
                Some(Block::Text { id, text }) => {
                    out.push(self.message_item(&id, &text, false, ItemStatus::Completed));
                }
                Some(Block::Reasoning { id, text }) => {
                    out.push(self.message_item(&id, &text, true, ItemStatus::Completed));
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn assistant(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let message = &frame["message"];
        match str_at(frame, "error") {
            "authentication_failed"
            | "oauth_org_not_allowed"
            | "account_on_hold"
            | "verification_required"
            | "cloud_credential_error" => self.auth_failed = true,
            "rate_limit" | "billing_error" => {
                let resets = self.limit.and_then(|(_, resets)| resets);
                self.limit = Some((true, resets));
            }
            _ => {}
        }
        let message_id = str_at(message, "id").to_owned();
        let streamed = self.streamed.contains(&message_id);
        let Some(blocks) = message["content"].as_array() else {
            return;
        };
        for block in blocks {
            match str_at(block, "type") {
                "tool_use" => {
                    let id = str_at(block, "id").to_owned();
                    if id.is_empty() {
                        continue;
                    }
                    let call = ToolCall {
                        name: str_at(block, "name").to_owned(),
                        input: block["input"].clone(),
                        turn_id: self.turn(),
                    };
                    out.push(Effect::Event(Event::Item {
                        item: tool_item(&self.id(&id), &call, ItemStatus::Running, ""),
                    }));
                    self.tools.insert(id, call);
                }
                kind @ ("text" | "thinking") if !streamed => {
                    let text = str_at(block, if kind == "text" { "text" } else { "thinking" });
                    if text.is_empty() {
                        continue;
                    }
                    self.unstreamed += 1;
                    let id = self.id(&format!("{message_id}:a{}", self.unstreamed));
                    out.push(self.message_item(
                        &id,
                        text,
                        kind == "thinking",
                        ItemStatus::Completed,
                    ));
                }
                _ => {}
            }
        }
    }

    fn tool_results(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let Some(blocks) = frame["message"]["content"].as_array() else {
            return;
        };
        for block in blocks {
            if str_at(block, "type") != "tool_result" {
                continue;
            }
            let id = str_at(block, "tool_use_id");
            let Some(call) = self.tools.remove(id) else {
                continue;
            };
            let failed = block["is_error"].as_bool().unwrap_or(false);
            let output = content_text(&block["content"]);
            let status = if failed {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            };
            let item_id = self.id(id);
            let item = tool_item(&item_id, &call, status, &output);
            let shows_output =
                matches!(item.body, ItemBody::Command { .. } | ItemBody::Tool { .. });
            out.push(Effect::Event(Event::Item { item }));
            if failed && !shows_output && !output.is_empty() {
                out.push(Effect::Event(Event::Item {
                    item: Item {
                        id: format!("{item_id}:error"),
                        turn_id: call.turn_id.clone(),
                        status: ItemStatus::Completed,
                        body: ItemBody::Notice {
                            level: NoticeLevel::Error,
                            text: output,
                        },
                        parent_item_id: None,
                        started_at_ms: None,
                        ended_at_ms: None,
                    },
                }));
            }
        }
    }

    fn permission(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let request_id = str_at(frame, "request_id").to_owned();
        let body = &frame["request"];
        let name = str_at(body, "tool_name");
        let input = body["input"].clone();
        let suggestions = body["permission_suggestions"].clone();
        let remembers = suggestions.as_array().is_some_and(|s| !s.is_empty());
        let session_only = suggestions
            .as_array()
            .is_some_and(|list| list.iter().all(|s| str_at(s, "destination") == "session"));
        let mut options = vec![RequestOption {
            id: ALLOW.into(),
            label: "Allow once".into(),
            kind: OptionKind::AllowOnce,
        }];
        if remembers {
            options.push(if session_only {
                RequestOption {
                    id: ALLOW_REMEMBER.into(),
                    label: "Allow for this session".into(),
                    kind: OptionKind::AllowSession,
                }
            } else {
                RequestOption {
                    id: ALLOW_REMEMBER.into(),
                    label: "Always allow".into(),
                    kind: OptionKind::AllowAlways,
                }
            });
        }
        options.push(RequestOption {
            id: DENY.into(),
            label: "Deny".into(),
            kind: OptionKind::Deny,
        });
        let description = str_at(body, "description");
        let (kind, title, detail, options, questions) = match name {
            "AskUserQuestion" => (
                RequestKind::Question,
                "Question".to_owned(),
                String::new(),
                Vec::new(),
                questions(&input),
            ),
            "ExitPlanMode" => (
                RequestKind::Plan,
                "Plan ready for review".to_owned(),
                str_at(&input, "plan").to_owned(),
                vec![
                    RequestOption {
                        id: ALLOW.into(),
                        label: "Approve plan".into(),
                        kind: OptionKind::AllowOnce,
                    },
                    RequestOption {
                        id: DENY.into(),
                        label: "Keep planning".into(),
                        kind: OptionKind::Deny,
                    },
                ],
                Vec::new(),
            ),
            "Bash" => (
                RequestKind::Command,
                "Run a command".to_owned(),
                str_at(&input, "command").to_owned(),
                options,
                Vec::new(),
            ),
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => (
                RequestKind::FileChange,
                "Edit a file".to_owned(),
                str_at(&input, "file_path").to_owned(),
                options,
                Vec::new(),
            ),
            _ => {
                let shown = str_at(body, "display_name");
                (
                    RequestKind::Tool,
                    format!("Use {}", if shown.is_empty() { name } else { shown }),
                    if description.is_empty() {
                        tool_title(name, &input)
                    } else {
                        description.to_owned()
                    },
                    options,
                    Vec::new(),
                )
            }
        };
        let tool_use_id = str_at(body, "tool_use_id");
        let request = RuntimeRequest {
            id: self.id(&request_id),
            turn_id: self.turn(),
            item_id: (!tool_use_id.is_empty()).then(|| self.id(tool_use_id)),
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
                native_id: request_id,
                request,
                input,
                suggestions,
            },
        );
    }

    fn result(&mut self, frame: &Value, out: &mut Vec<Effect>) {
        let interrupted = self.turns.interrupting;
        let Some(turn_id) = self.turns.finish() else {
            return;
        };
        let failed =
            frame["is_error"].as_bool().unwrap_or(false) || str_at(frame, "subtype") != "success";
        let limited = self.limit.is_some_and(|(refused, _)| refused);
        let (failure, retry_at_ms) = if interrupted || !failed {
            (None, None)
        } else if limited {
            (
                Some(FailureKind::UsageLimit),
                self.limit.and_then(|(_, resets)| resets),
            )
        } else if self.auth_failed {
            (Some(FailureKind::Auth), None)
        } else {
            (Some(FailureKind::Other), None)
        };
        self.limit = None;
        self.auth_failed = false;
        self.tools.clear();
        let (status, error) = if interrupted {
            (TurnStatus::Interrupted, None)
        } else if failed {
            let text = str_at(frame, "result");
            let text = if text.is_empty() {
                str_at(frame, "subtype")
            } else {
                text
            };
            (TurnStatus::Failed, Some(text.to_owned()))
        } else {
            (TurnStatus::Completed, None)
        };
        self.blocks.clear();
        self.streamed.clear();
        self.stream_message = None;
        self.pending.clear();
        out.push(Effect::Event(Event::TurnEnded {
            failure,
            retry_at_ms,
            turn_id,
            status,
            error,
            usage: None,
        }));
        self.pump(out);
    }
}

impl Driver for ClaudeDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Claude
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
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool=stdio",
        ]
        .map(String::from)
        .into();
        if let Some(id) = &self.options.resume {
            args.extend(["--resume".into(), id.clone()]);
        } else if let Some(id) = &self.options.session_id {
            args.extend(["--session-id".into(), id.clone()]);
        }
        let mode = match self.options.permission {
            PermissionMode::AgentDefault => None,
            PermissionMode::Ask => Some("default"),
            PermissionMode::AcceptEdits => Some("acceptEdits"),
            PermissionMode::Auto => Some("bypassPermissions"),
            PermissionMode::Plan => Some("plan"),
        };
        if let Some(mode) = mode {
            args.extend(["--permission-mode".into(), mode.into()]);
        }
        if let Some(model) = &self.options.model {
            args.extend(["--model".into(), model.clone()]);
        }
        args
    }

    fn start(&mut self) -> Vec<Effect> {
        let mut effects = vec![
            Effect::Event(Event::Thread {
                thread: self.thread.clone(),
            }),
            Effect::Write(json!({
                "type": "control_request",
                "request_id": "pu-init",
                "request": {"subtype": "initialize"},
            })),
        ];
        if self.options.permission == PermissionMode::Plan {
            effects.push(Effect::Write(json!({
                "type": "control_request",
                "request_id": "pu-plan",
                "request": {"subtype": "set_permission_mode", "mode": "plan"},
            })));
        }
        effects
    }

    fn handle(&mut self, frame: &Value) -> Vec<Effect> {
        let mut out = Vec::new();
        // Frames from a subagent carry the tool call that spawned it; only the
        // root conversation is shown.
        let root = frame.get("parent_tool_use_id").is_none_or(Value::is_null);
        let kind = str_at(frame, "type");
        let working = root
            && (matches!(kind, "stream_event" | "assistant")
                || (kind == "system" && str_at(frame, "subtype") == "status"));
        if working {
            // Output with no turn open is the agent continuing by itself:
            // a background task reporting back, for example.
            if kind != "system" {
                out.extend(self.turns.begin_unsolicited(&self.options.id_scope));
            }
            // The first sign that the agent took the message.
            if let Some((event, stop_held)) = self.turns.acknowledge() {
                out.push(event);
                if stop_held {
                    out.extend(self.interrupt());
                }
            }
        }
        match kind {
            "system" if str_at(frame, "subtype") == "init" => {
                let session = str_at(frame, "session_id");
                let model = str_at(frame, "model");
                let mut thread = self.thread.clone();
                if !session.is_empty() {
                    thread.native_session_id = Some(session.to_owned());
                }
                if !model.is_empty() {
                    thread.model = Some(model.to_owned());
                }
                if thread != self.thread {
                    self.thread = thread.clone();
                    out.push(Effect::Event(Event::Thread { thread }));
                }
            }
            "rate_limit_event" => {
                let info = &frame["rate_limit_info"];
                self.limit = Some((
                    str_at(info, "status") == "rejected",
                    info["resetsAt"].as_i64().map(|seconds| seconds * 1000),
                ));
            }
            "stream_event" if root => self.stream_event(&frame["event"], &mut out),
            "assistant" if root => self.assistant(frame, &mut out),
            "user" if root => self.tool_results(frame, &mut out),
            "control_request" => {
                if str_at(&frame["request"], "subtype") == "can_use_tool" {
                    self.permission(frame, &mut out);
                } else {
                    // Any other request needs an answer or the agent waits forever.
                    out.push(Effect::Write(json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "error",
                            "request_id": str_at(frame, "request_id"),
                            "error": "not supported by this client",
                        },
                    })));
                }
            }
            "control_cancel_request" => {
                let id = self.id(str_at(frame, "request_id"));
                if let Some(mut pending) = self.pending.remove(&id) {
                    pending.request.status = RequestStatus::Cancelled;
                    out.push(Effect::Event(Event::Request {
                        request: pending.request,
                    }));
                }
            }
            "result" => self.result(frame, &mut out),
            _ => {}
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
        if !self.turns.acknowledged() {
            // Sent as soon as the agent has taken the message.
            self.turns.stop_held = true;
            return Vec::new();
        }
        self.control_seq += 1;
        vec![Effect::Write(json!({
            "type": "control_request",
            "request_id": format!("pu-interrupt-{}", self.control_seq),
            "request": {"subtype": "interrupt"},
        }))]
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
        let deny = |text: &str| json!({"behavior": "deny", "message": text});
        let reason = decision
            .text
            .clone()
            .unwrap_or_else(|| "The user declined this request.".into());
        let response = if pending.request.kind == RequestKind::Question {
            if decision.answers.is_empty() {
                match &decision.text {
                    // Typed instead of choosing: hand the text to the agent.
                    Some(text) => deny(&format!("The user replied: {text}")),
                    None => deny("The user dismissed the question."),
                }
            } else {
                let mut answers = serde_json::Map::new();
                for question in &pending.request.questions {
                    if let Some(chosen) = decision.answers.get(&question.id) {
                        answers.insert(question.question.clone(), chosen.join(", ").into());
                    }
                }
                let mut input = pending.input.clone();
                input["answers"] = Value::Object(answers);
                json!({"behavior": "allow", "updatedInput": input})
            }
        } else {
            match decision.option_id.as_deref() {
                Some(ALLOW) => json!({"behavior": "allow", "updatedInput": pending.input}),
                Some(ALLOW_REMEMBER) => json!({
                    "behavior": "allow",
                    "updatedInput": pending.input,
                    "updatedPermissions": pending.suggestions,
                }),
                Some(DENY) => deny(&reason),
                other => {
                    return Err(DriverError::InvalidDecision(format!(
                        "request {request_id} has no option {other:?}"
                    )));
                }
            }
        };
        let mut pending = self.pending.remove(request_id).expect("checked above");
        pending.request.status = RequestStatus::Resolved;
        Ok(vec![
            Effect::Write(json!({
                "type": "control_response",
                "response": {"subtype": "success", "request_id": pending.native_id, "response": response},
            })),
            Effect::Event(Event::Request {
                request: pending.request,
            }),
        ])
    }

    fn closed(&mut self, exit_code: Option<i32>) -> Vec<Effect> {
        let interrupted = self.turns.interrupting;
        self.pending.clear();
        self.blocks.clear();
        let reason = match exit_code {
            Some(code) => format!("Claude Code exited with code {code}"),
            None => "Claude Code exited".into(),
        };
        let mut out = Vec::new();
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
                error: (!interrupted).then(|| reason.clone()),
                usage: None,
            }));
        }
        // Messages still waiting were never given to the agent: say so,
        // rather than leave them looking as if they will run.
        for turn_id in self.turns.drain() {
            out.push(Effect::Event(Event::TurnStarted {
                turn_id: turn_id.clone(),
            }));
            out.push(Effect::Event(Event::TurnEnded {
                failure: Default::default(),
                retry_at_ms: Default::default(),
                turn_id,
                status: TurnStatus::Failed,
                error: Some(format!("{reason} before this message was sent")),
                usage: None,
            }));
        }
        out
    }

    fn busy(&self) -> bool {
        self.turns.busy()
    }
}

fn questions(input: &Value) -> Vec<Question> {
    input["questions"]
        .as_array()
        .map(|list| {
            list.iter()
                .enumerate()
                .map(|(n, q)| Question {
                    id: format!("q{n}"),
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
                    multi_select: q["multiSelect"].as_bool().unwrap_or(false),
                    allow_custom: true,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tool_title(name: &str, input: &Value) -> String {
    let key = match name {
        "Read" | "NotebookEdit" => "file_path",
        "Glob" | "Grep" => "pattern",
        "WebFetch" => "url",
        "WebSearch" => "query",
        "Task" | "Agent" => "description",
        _ => [
            "description",
            "file_path",
            "path",
            "query",
            "url",
            "command",
        ]
        .into_iter()
        .find(|k| input.get(*k).is_some_and(Value::is_string))
        .unwrap_or(""),
    };
    str_at(input, key).to_owned()
}

fn tool_item(id: &str, call: &ToolCall, status: ItemStatus, output: &str) -> Item {
    let input = &call.input;
    let change = |kind, diff| FileChange {
        path: str_at(input, "file_path").to_owned(),
        kind,
        diff,
        hunks: Vec::new(),
    };
    let body = match call.name.as_str() {
        "Bash" => ItemBody::Command {
            command: str_at(input, "command").to_owned(),
            output: output.to_owned(),
            exit_code: None,
        },
        "Edit" => ItemBody::FileChange {
            changes: vec![change(
                FileChangeKind::Modify,
                replace_diff(str_at(input, "old_string"), str_at(input, "new_string")),
            )],
        },
        "MultiEdit" => ItemBody::FileChange {
            changes: vec![change(
                FileChangeKind::Modify,
                input["edits"]
                    .as_array()
                    .map(|edits| {
                        edits
                            .iter()
                            .map(|e| replace_diff(str_at(e, "old_string"), str_at(e, "new_string")))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default(),
            )],
        },
        "Write" => ItemBody::FileChange {
            changes: vec![change(
                FileChangeKind::Add,
                replace_diff("", str_at(input, "content")),
            )],
        },
        "TodoWrite" => ItemBody::Plan {
            entries: input["todos"]
                .as_array()
                .map(|todos| {
                    todos
                        .iter()
                        .map(|t| PlanEntry {
                            text: str_at(t, "content").to_owned(),
                            status: match str_at(t, "status") {
                                "completed" => PlanStatus::Completed,
                                "in_progress" => PlanStatus::InProgress,
                                _ => PlanStatus::Pending,
                            },
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        name => ItemBody::Tool {
            name: name.to_owned(),
            category: match name {
                "Read" => ToolCategory::Read,
                "Glob" | "Grep" | "LS" => ToolCategory::Search,
                "WebFetch" | "WebSearch" => ToolCategory::Fetch,
                "Task" | "Agent" => ToolCategory::Agent,
                "BashOutput" | "KillShell" => ToolCategory::Execute,
                "NotebookEdit" => ToolCategory::Edit,
                _ => ToolCategory::Other,
            },
            title: tool_title(name, input),
            input: pretty(input),
            output: output.to_owned(),
        },
    };
    Item {
        id: id.to_owned(),
        turn_id: call.turn_id.clone(),
        status,
        body,
        parent_item_id: None,
        started_at_ms: None,
        ended_at_ms: None,
    }
}
