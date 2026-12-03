//! The ACP driver against OpenCode's live captures (CHAT-1.1), frame for
//! frame in both directions, and against the subsets Gemini and Cursor
//! send (synthetic frames for what was not captured).

use std::collections::VecDeque;

use base64::Engine as _;
use serde_json::{Value, json};

use super::AcpDriver;
use crate::conversation::{
    Attachment, Capabilities, CommandKind, Conversation, Cost, Decision, Driver, DriverKind,
    Effect, Event, FailureKind, FileChangeKind, ItemBody, ItemStatus, Mention, NoticeLevel,
    OpenOptions, OptionKind, PreparedAttachment, SendIds, Snapshot, Thread, TokenCounts,
    TurnStatus, UserMessage,
};

const STARTUP: &str =
    include_str!("../../tests/fixtures/conversation/live/opencode-startup.ndjson");
const INPUTS: &str = include_str!("../../tests/fixtures/conversation/live/opencode-inputs.ndjson");
const CONTROLS: &str =
    include_str!("../../tests/fixtures/conversation/live/opencode-controls.ndjson");
const MODEL: &str = include_str!("../../tests/fixtures/conversation/live/opencode-model.ndjson");
const IMAGE: &str = include_str!("../../tests/fixtures/conversation/live/opencode-image.ndjson");

const SESSION: &str = "ses-1";

fn options() -> OpenOptions {
    OpenOptions {
        cwd: "/work".into(),
        ..OpenOptions::default()
    }
}

#[test]
fn given_a_claude_goal_extension_should_use_negotiated_actions_and_provider_updates() {
    let mut h = Harness::open(
        OpenOptions {
            require_exact_resume: true,
            ..options()
        },
        json!({
            "protocolVersion": 1,
            "agentInfo": {"name": "Claude Agent"},
            "agentCapabilities": {"loadSession": true},
            "_meta": {"goal": {"version": 1, "controlMethod": "_session/goal", "actions": ["set", "clear"]}},
        }),
        json!({}),
    );
    for (text, action, objective, state) in [
        (
            "/goal Finish the fixture",
            "set",
            Some("Finish the fixture"),
            json!({"objective":"Finish the fixture","status":"active"}),
        ),
        ("/goal clear", "clear", None, Value::Null),
    ] {
        h.send(UserMessage {
            text: text.into(),
            ..Default::default()
        });
        let call = h.last_write().clone();
        assert_eq!(call["method"], "_session/goal");
        assert_eq!(call["params"]["action"], action);
        assert_eq!(call["params"]["objective"].as_str(), objective);
        let session = h.snapshot().thread.native_session_id.clone().unwrap();
        h.feed(json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":session,"update":{"sessionUpdate":"session_info_update","_meta":{"goal":state}},
        }}));
        h.feed(json!({"jsonrpc":"2.0","id":call["id"],"result":{}}));
        assert_eq!(
            h.snapshot()
                .session
                .goal
                .as_ref()
                .unwrap()
                .current
                .as_ref()
                .map(|goal| goal.objective.as_str()),
            objective
        );
        assert_eq!(
            h.snapshot().turn.as_ref().unwrap().status,
            TurnStatus::Completed
        );
        let text = if objective.is_some() {
            "Goal active: Finish the fixture"
        } else {
            "Goal cleared."
        };
        assert!(h.snapshot().items.iter().any(|item| matches!(&item.body,
            ItemBody::Notice { text: notice, .. } if notice == text)));
    }
    let before = h.writes.len();
    h.send(UserMessage {
        text: "/goal pause".into(),
        ..Default::default()
    });
    assert_eq!(h.writes.len(), before);
    assert_eq!(
        h.snapshot().turn.as_ref().unwrap().status,
        TurnStatus::Failed
    );
    assert!(
        h.writes
            .iter()
            .all(|frame| frame["method"] != "session/prompt")
    );
}

#[test]
fn given_explicit_acp_resume_should_wait_for_the_scoped_native_index_before_load() {
    let mut h = Harness::new(OpenOptions {
        resume: Some("target".into()),
        import_history: true,
        ..options()
    });
    let initialize = h.last_write()["id"].clone();
    h.feed(json!({"jsonrpc":"2.0","id":initialize,"result":{
        "protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{}}}
    }}));
    let list = h.last_write().clone();
    assert_eq!(list["method"], "session/list");
    assert_eq!(list["params"], json!({"cwd":"/work"}));
    h.feed(
        json!({"jsonrpc":"2.0","id":list["id"],"result":{"sessions":[
            {"sessionId":"other","cwd":"/work","title":"Current worktree"}
        ]}}),
    );
    assert!(h.driver.broken());
    assert!(
        h.writes
            .iter()
            .all(|frame| frame["method"] != "session/load")
    );
}

#[test]
fn given_opencode_native_replay_should_retain_image_only_input_and_split_text_around_tools() {
    let mut h = Harness::new(OpenOptions {
        resume: Some("target".into()),
        import_history: true,
        ..options()
    });
    let initialize = h.last_write()["id"].clone();
    h.feed(json!({"jsonrpc":"2.0","id":initialize,"result":{
        "protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"2.3.0"},
        "agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{}}}
    }}));
    let list = h.last_write()["id"].clone();
    h.feed(json!({"jsonrpc":"2.0","id":list,"result":{
        "sessions":[{"sessionId":"target","cwd":"/work"}]
    }}));
    let load = h.last_write().clone();
    assert_eq!(load["method"], "session/load");
    for update in [
        json!({"sessionUpdate":"user_message_chunk","messageId":"u","content":{"type":"text","text":""}}),
        json!({"sessionUpdate":"user_message_chunk","messageId":"u","content":{"type":"image","mimeType":"image/png","data":"fixture"}}),
        json!({"sessionUpdate":"agent_message_chunk","messageId":"a","content":{"type":"text","text":"Check"}}),
        json!({"sessionUpdate":"agent_message_chunk","messageId":"a","content":{"type":"text","text":"ing"}}),
        json!({"sessionUpdate":"tool_call","toolCallId":"tool","title":"Fixture tool","status":"completed"}),
        json!({"sessionUpdate":"agent_message_chunk","messageId":"a","content":{"type":"text","text":"Done"}}),
    ] {
        h.feed(json!({"method":"session/update","params":{"sessionId":"target","update":update}}));
    }
    let effects = h
        .driver
        .handle(&json!({"jsonrpc":"2.0","id":load["id"],"result":{}}));
    let items = effects
        .into_iter()
        .find_map(|effect| match effect {
            Effect::NativeHistory { items, .. } => Some(items),
            _ => None,
        })
        .expect("native session/load replay");
    let bodies: Vec<_> = items.iter().map(|item| &item.body).collect();
    assert!(
        matches!(bodies.as_slice(), [
        ItemBody::UserMessage { text: user, .. },
        ItemBody::AssistantMessage { text: before },
        ItemBody::Tool { name, .. },
        ItemBody::AssistantMessage { text: after }
    ] if user == "[Image attachment]" && before == "Checking" && name == "Fixture tool" && after == "Done"),
        "{bodies:?}"
    );
    assert_ne!(items[1].id, items[3].id);
}

#[test]
fn given_an_acp_steering_handshake_should_enable_only_known_managed_adapters() {
    // given
    for (name, extension, point_guard, expected) in [
        ("OpenCode", true, false, true),
        ("openma-pi-acp", true, false, true),
        ("pi-acp", true, false, true),
        ("@rivet-dev/pi-acp", false, false, false),
        ("OpenCode", false, false, false),
        ("custom-acp", true, false, false),
        ("openma-pi-acp", true, true, false),
    ] {
        let mut h = Harness::new(OpenOptions {
            require_exact_resume: point_guard,
            ..options()
        });
        let init = h.last_write()["id"].clone();

        // when
        h.feed(json!({"jsonrpc": "2.0", "id": init, "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": name},
            "agentCapabilities": {"loadSession": true},
            "_meta": {"steering": {"supported": extension}}
        }}));

        // then
        assert_eq!(
            h.snapshot().capabilities.native_follow_up,
            expected,
            "{name}"
        );
        assert!(!h.snapshot().capabilities.steer);
    }
}

#[test]
fn given_an_acp_handshake_should_send_workspace_context_once_only_to_supported_opencode() {
    let note = "You are Guard (ag-example).";
    for (name, version, embedded, supported) in [
        ("OpenCode", "2.1.3", true, true),
        ("OpenCode", "1.19.6", true, false),
        ("OpenCode", "2.1.3", false, false),
        ("Other", "9.9.9", true, false),
    ] {
        let mut h = Harness::new(OpenOptions {
            workspace_instructions: Some(note.into()),
            resume: Some(SESSION.into()),
            ..options()
        });
        let init = h.last_write()["id"].clone();
        h.feed(json!({"jsonrpc": "2.0", "id": init, "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": name, "version": version},
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": {"embeddedContext": embedded}
            }
        }}));
        let load = h.last_write().clone();
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["mcpServers"], json!([]));
        h.feed(json!({"jsonrpc": "2.0", "id": load["id"], "result": {}}));
        assert!(h.writes.iter().all(|f| f["method"] != "session/prompt"));

        for (index, text) in ["First real message", "Second real message"]
            .into_iter()
            .enumerate()
        {
            h.send(UserMessage {
                text: text.into(),
                ..Default::default()
            });
            let prompt = h.last_write().clone();
            assert_eq!(prompt["method"], "session/prompt");
            let mut expected = vec![json!({"type": "text", "text": text})];
            if supported && index == 0 {
                expected.push(json!({
                    "type": "text", "text": note, "annotations": {"audience": ["assistant"]}
                }));
            }
            assert_eq!(
                prompt["params"]["prompt"],
                json!(expected),
                "{name} {version}"
            );
            h.feed(
                json!({"jsonrpc": "2.0", "id": prompt["id"], "result": {"stopReason": "end_turn"}}),
            );
        }
        let shown = serde_json::to_string(&h.snapshot().items).unwrap();
        assert!(shown.contains("First real message"));
        assert!(shown.contains("Second real message"));
        assert!(!shown.contains(note));
    }
}

#[test]
fn given_slash_prompts_should_preserve_parts_and_keep_workspace_context_for_ordinary_text() {
    let note = "You are Guard (ag-example).";
    let mut agent = opencode_agent();
    agent["agentInfo"] = json!({"name": "OpenCode", "version": "2.1.3"});
    agent["agentCapabilities"]["promptCapabilities"]["embeddedContext"] = json!(true);
    let mut h = Harness::open(
        OpenOptions {
            workspace_instructions: Some(note.into()),
            ..options()
        },
        agent,
        json!({}),
    );

    for (index, text) in [
        "/review before discovery",
        "/review with arguments",
        "  /review with leading spaces",
        "/another-command",
        "First ordinary message",
        "Second ordinary message",
    ]
    .into_iter()
    .enumerate()
    {
        if index == 1 {
            h.update(json!({
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{"name": "review", "description": "Review a branch"}],
            }));
        }
        h.send(UserMessage {
            text: text.into(),
            ..Default::default()
        });

        let mut parts = vec![json!({"type": "text", "text": text})];
        if text == "First ordinary message" {
            parts.push(json!({
                "type": "text", "text": note, "annotations": {"audience": ["assistant"]},
            }));
        }
        let prompt = h.last_write();
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"], json!(parts), "{text:?}");
        h.answer(json!({"stopReason": "end_turn"}));
    }
}

/// A driver, the conversation it folds into, and every frame it wrote.
struct Harness {
    driver: AcpDriver,
    conversation: Conversation,
    writes: Vec<Value>,
    unmatched: VecDeque<Value>,
    events: Vec<Event>,
    sends: usize,
    files: tempfile::TempDir,
}

impl Harness {
    fn new(options: OpenOptions) -> Self {
        let mut driver = AcpDriver::new(options);
        let thread = Thread {
            agent_version: None,
            driver: DriverKind::Acp,
            native_session_id: None,
            model: None,
        };
        let conversation = Conversation::new("ag-acp", thread, driver.capabilities());
        let started = driver.start();
        let mut harness = Self {
            driver,
            conversation,
            writes: Vec::new(),
            unmatched: VecDeque::new(),
            events: Vec::new(),
            sends: 0,
            files: tempfile::tempdir().unwrap(),
        };
        harness.absorb(started);
        harness
    }

    fn absorb(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Steer { .. }
                | Effect::NativeInboxAccepted { .. }
                | Effect::ControlComplete { .. }
                | Effect::NativeSessions { .. }
                | Effect::NativeGoalRead { .. }
                | Effect::NativeHistory { .. } => {}
                Effect::Write(mut frame) => {
                    if let Some(version) = frame.pointer_mut("/params/clientInfo/version") {
                        *version = json!("0.0.0");
                    }
                    self.writes.push(frame.clone());
                    self.unmatched.push_back(frame);
                }
                Effect::Event(event) => {
                    self.conversation.apply(&event, 1_000);
                    self.events.push(*event);
                }
            }
        }
    }

    fn feed(&mut self, frame: Value) {
        let effects = self.driver.handle(&frame);
        self.absorb(effects);
    }

    fn send(&mut self, message: UserMessage) {
        self.sends += 1;
        let ids = SendIds {
            message_id: format!("user-{}", self.sends),
            turn_id: format!("turn-{}", self.sends),
        };
        let prepared: Vec<_> = message
            .attachments
            .iter()
            .map(|attachment| {
                PreparedAttachment::Bytes(
                    std::fs::read(&attachment.path).unwrap_or_default().into(),
                )
            })
            .collect();
        let effects =
            Driver::send_prepared(&mut self.driver, ids, &message, &prepared).expect("accepted");
        self.absorb(effects);
    }

    fn snapshot(&self) -> &Snapshot {
        self.conversation.snapshot()
    }

    fn last_write(&self) -> &Value {
        self.writes.last().expect("a frame was written")
    }

    /// Write the image a recorded prompt carried, so it can be attached.
    fn attachment(&self, part: &Value) -> Attachment {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(part["data"].as_str().unwrap())
            .unwrap();
        let path = self.files.path().join("red.png");
        std::fs::write(&path, bytes).unwrap();
        Attachment {
            path: path.to_string_lossy().into_owned(),
            mime: part["mimeType"].as_str().unwrap().to_owned(),
        }
    }

    /// The message a recorded `send` call made, with the images and
    /// mentions its prompt carried, as a person would attach them.
    fn message(&self, text: &str, prompt: Option<&Value>) -> UserMessage {
        let mut message = UserMessage {
            text: text.to_owned(),
            ..Default::default()
        };
        for part in prompt.and_then(Value::as_array).into_iter().flatten() {
            match part["type"].as_str() {
                Some("image") => message.attachments.push(self.attachment(part)),
                Some("resource_link") => message.mentions.push(Mention {
                    path: part["uri"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("file:///work/")
                        .to_owned(),
                }),
                _ => {}
            }
        }
        message
    }

    /// Replay a live capture. Every frame the recorded client sent must
    /// come from the driver, exactly and at the same point, except:
    /// - `set_mode` calls: the client used `session/set_mode`; the driver
    ///   uses `session/set_config_option {configId: mode}` (plan amendment A5),
    ///   under the same request ID;
    /// - lines in `skip` (a second prompt while one runs, which the driver
    ///   queues rather than sends: asserted on its own below).
    fn replay(&mut self, fixture: &str, skip: &[usize]) {
        let lines: Vec<Value> = fixture
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let mut translate: Option<Value> = None;
        // Request IDs the recorded client used on skipped frames, which the
        // driver never took: later IDs are that many lower.
        let mut skipped: Vec<u64> = Vec::new();
        let shifted = |frame: &Value, skipped: &[u64]| {
            let mut frame = frame.clone();
            if let Some(id) = frame["id"].as_u64() {
                frame["id"] = json!(id - skipped.iter().filter(|s| **s < id).count() as u64);
            }
            frame
        };
        for (index, line) in lines.iter().enumerate() {
            let number = index + 1;
            if skip.contains(&number) {
                if line["dir"] == "out" && line["frame"]["method"].is_string() {
                    skipped.extend(line["frame"]["id"].as_u64());
                }
                continue;
            }
            match line["call"].as_str() {
                Some("send") => {
                    let prompt = lines[index + 1..]
                        .iter()
                        .find(|l| l["dir"] == "out")
                        .map(|l| &l["frame"]["params"]["prompt"]);
                    let message = self.message(line["text"].as_str().unwrap(), prompt);
                    self.send(message);
                }
                Some("respond") => {
                    let kind = match line["decision"].as_str().unwrap() {
                        "allow" => OptionKind::AllowOnce,
                        _ => OptionKind::Deny,
                    };
                    let id = format!("rpc-{}", line["request"].as_str().unwrap());
                    let request = self
                        .snapshot()
                        .requests
                        .iter()
                        .find(|r| r.id == id)
                        .unwrap_or_else(|| panic!("line {number}: no request {id}"))
                        .clone();
                    let option = request.options.iter().find(|o| o.kind == kind).unwrap();
                    let decision = Decision {
                        option_id: Some(option.id.clone()),
                        ..Default::default()
                    };
                    let effects = self.driver.respond(&id, &decision).unwrap();
                    self.absorb(effects);
                }
                Some("set_config_option") => {
                    let value = line["value"].as_str().unwrap();
                    let effects = match line["config"].as_str().unwrap() {
                        "model" => Driver::set_model(&mut self.driver, value).unwrap(),
                        "mode" => Driver::set_mode(&mut self.driver, value).unwrap(),
                        other => panic!("line {number}: no control for {other}"),
                    };
                    self.absorb(effects);
                }
                Some("set_mode") => {
                    let mode = line["mode"].as_str().unwrap();
                    let effects = Driver::set_mode(&mut self.driver, mode).unwrap();
                    self.absorb(effects);
                    translate = Some(json!({"configId": "mode", "value": mode}));
                }
                Some(other) => panic!("line {number}: unknown call {other}"),
                None if line["dir"] == "out" => {
                    let mut expected = shifted(&line["frame"], &skipped);
                    if let Some(params) = translate.take() {
                        assert_eq!(expected["method"], "session/set_mode");
                        expected["method"] = json!("session/set_config_option");
                        let session = expected["params"]["sessionId"].clone();
                        expected["params"] = params;
                        expected["params"]["sessionId"] = session;
                    }
                    let written = self.unmatched.pop_front().unwrap_or_else(|| {
                        panic!("line {number}: the recorded client sent {expected} and the driver nothing")
                    });
                    assert_eq!(written, expected, "line {number}: a different frame");
                }
                None if line["frame"]["method"].is_string() => self.feed(line["frame"].clone()),
                None => self.feed(shifted(&line["frame"], &skipped)),
            }
        }
        assert!(
            self.unmatched.is_empty(),
            "the driver sent frames the recorded client did not: {:?}",
            self.unmatched
        );
    }

    /// Handshake with a synthetic agent: `initialize` answered with
    /// `agent`, `session/new` with `session`.
    fn open(options: OpenOptions, agent: Value, session: Value) -> Self {
        let mut harness = Self::new(options);
        harness.feed(json!({"jsonrpc": "2.0", "id": 1, "result": agent}));
        let mut result = session;
        result["sessionId"] = json!(SESSION);
        harness.feed(json!({"jsonrpc": "2.0", "id": 2, "result": result}));
        harness
    }

    fn update(&mut self, update: Value) {
        self.feed(json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": SESSION, "update": update},
        }));
    }

    /// Answer the last request the driver wrote.
    fn answer(&mut self, result: Value) {
        let id = self.last_write()["id"].clone();
        self.feed(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn reply(&mut self, text: &str) {
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text},
        }));
    }

    fn notices(&self) -> Vec<String> {
        self.snapshot()
            .items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}

fn opencode_agent() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {"loadSession": true, "promptCapabilities": {"image": true, "embeddedContext": true}},
    })
}

fn gemini_agent() -> Value {
    json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": false}})
}

fn config_session(model: &str, mode: &str) -> Value {
    json!({"configOptions": [
        {"id": "model", "name": "Model", "category": "model", "type": "select",
         "currentValue": model,
         "options": [{"value": "a/one", "name": "One"}, {"value": "b/two", "name": "Two"}]},
        {"id": "effort", "category": "thought_level", "type": "select", "currentValue": "default",
         "options": [{"value": "low", "name": "Low"}, {"value": "default", "name": "Default"}]},
        {"id": "mode", "name": "Session Mode", "category": "mode", "type": "select",
         "currentValue": mode,
         "options": [{"value": "build", "name": "Build", "description": "Default"},
                     {"value": "plan", "name": "Plan"}]},
    ]})
}

// ---- Live captures ----

#[test]
fn given_opencode_startup_should_report_commands_models_modes_usage_cost_and_turn_usage() {
    // given
    let mut h = Harness::new(options());

    // when
    h.replay(STARTUP, &[]);

    // then
    let s = h.snapshot();
    let session = &s.session;
    let commands: Vec<(&str, CommandKind)> = session
        .commands
        .iter()
        .map(|c| (c.name.as_str(), c.kind))
        .collect();
    assert_eq!(
        commands,
        [
            ("init", CommandKind::Command),
            ("review", CommandKind::Command),
            ("compact", CommandKind::Command),
            ("new", CommandKind::Command),
            ("resume", CommandKind::Command)
        ]
    );
    assert_eq!(session.commands[2].description, "Compact the session");
    assert_eq!(session.models.len(), 3);
    assert_eq!(
        session.models[0].id,
        "kimi-code-plan-cn/kimi-for-coding-highspeed"
    );
    assert_eq!(
        session.models[0].label,
        "kimi-code-plan-cn/Kimi For Coding HighSpeed"
    );
    assert_eq!(
        session.current_model.as_deref(),
        Some("opencode-go/beam-contributor")
    );
    let modes: Vec<&str> = session.modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(modes, ["build", "plan"], "the effort option is not a mode");
    assert_eq!(session.current_mode.as_deref(), Some("build"));
    assert_eq!(
        session.modes[1].description.as_deref(),
        Some("Read-only agent for exploring the codebase and planning work before implementation.")
    );
    let usage = session.usage.as_ref().unwrap();
    assert_eq!(usage.context_used, 17245);
    assert_eq!(usage.context_window, Some(1_048_576));
    assert_eq!(
        usage.cost,
        Some(Cost {
            amount: 4.83e-05,
            currency: "USD".into()
        })
    );
    let turn = s.turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(
        turn.usage.as_ref().unwrap().last,
        Some(TokenCounts {
            input_tokens: 15685,
            output_tokens: 3,
            cache_read_tokens: 1536,
            cache_write_tokens: 0,
            reasoning_tokens: 21,
        })
    );
    assert_eq!(usage.last, turn.usage.as_ref().unwrap().last);
    assert_eq!(usage.total, None, "ACP reports no session total");
    assert!(session.rate_limit.is_none() && session.mcp_servers.is_empty());
    assert!(session.account.is_none() && session.title.is_none());
    assert_eq!(
        s.capabilities,
        Capabilities {
            streaming: true,
            interrupt: true,
            approvals: true,
            questions: false,
            resume: true,
            set_model: true,
            set_mode: true,
            attachments: true,
            steer: false,
            native_follow_up: false,
            compact: true,
            cost: true,
        }
    );
    assert_eq!(
        s.thread.model.as_deref(),
        Some("opencode-go/beam-contributor")
    );
}

#[test]
fn given_opencode_inputs_should_send_a_mention_as_a_resource_link_and_an_image_as_an_image_part() {
    // given
    let mut h = Harness::new(options());

    // when: the outbound prompts are asserted frame for frame
    h.replay(INPUTS, &[]);

    // then
    let prompts: Vec<&Value> = h
        .writes
        .iter()
        .filter(|w| w["method"] == "session/prompt")
        .map(|w| &w["params"]["prompt"])
        .collect();
    assert_eq!(
        prompts[0][1],
        json!({"type": "resource_link", "uri": "file:///work/README.md", "name": "README.md"})
    );
    assert_eq!(prompts[1][1]["type"], "image");
    assert_eq!(prompts[1][1]["mimeType"], "image/png");
    assert_eq!(
        prompts[2],
        &json!([{"type": "text", "text": "/shout make it loud"}])
    );
    let replies: Vec<&str> = h
        .snapshot()
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies[0], "# Lighthouse demo");
    assert_eq!(replies[2], "MAKE IT LOUD");
}

#[test]
fn given_opencode_image_should_send_the_uploaded_file_as_base64_and_get_the_reply() {
    // given
    let mut h = Harness::new(options());

    // when
    h.replay(IMAGE, &[]);

    // then
    assert!(h.snapshot().capabilities.attachments);
    assert_eq!(
        h.snapshot().session.current_model.as_deref(),
        Some("opencode-go/claude-haiku-5-5")
    );
    assert!(
        h.snapshot()
            .items
            .iter()
            .any(|i| matches!(&i.body, ItemBody::AssistantMessage { text } if text == "Red"))
    );
}

#[test]
fn given_opencode_model_should_change_model_and_mode_through_config_options() {
    // given
    let mut h = Harness::new(options());

    // when
    h.replay(MODEL, &[]);

    // then
    let s = h.snapshot();
    assert_eq!(
        s.session.current_model.as_deref(),
        Some("opencode-go/glm-5.3-flash")
    );
    assert_eq!(s.thread.model.as_deref(), Some("opencode-go/glm-5.3-flash"));
    // The capture used the legacy RPC here. Its empty response does not
    // confirm any value for the config-option RPC used in the replay.
    assert_eq!(s.session.current_mode.as_deref(), Some("build"));
    let usage = s.session.usage.as_ref().unwrap();
    assert_eq!(usage.context_window, Some(1_000_000));
    assert_eq!(usage.cost.as_ref().unwrap().amount, 0.00339064);
    assert_eq!(
        h.writes
            .iter()
            .filter(|w| w["method"] == "session/set_mode")
            .count(),
        0,
        "modes go through session/set_config_option"
    );
}

#[test]
fn given_opencode_controls_should_approve_deny_switch_fail_on_auth_and_compact() {
    // given
    let mut h = Harness::new(options());

    // when: lines 52–54 are a second prompt sent while one runs, which
    // OpenCode refused; the driver queues it instead (tested below).
    h.replay(CONTROLS, &[52, 53, 54]);

    // then: the new file has a plain diff, as sent by the agent
    let s = h.snapshot();
    let change = s
        .items
        .iter()
        .find_map(|i| match &i.body {
            ItemBody::FileChange { changes } => Some(&changes[0]),
            _ => None,
        })
        .unwrap();
    assert_eq!(change.path, "/work/acp.txt");
    assert_eq!(change.kind, FileChangeKind::Add);
    assert_eq!(change.diff, "+hello\n");
    assert!(change.hunks.is_empty());
    // the provider that is not signed in failed its turn as auth
    let ended: Vec<(TurnStatus, Option<FailureKind>)> = h
        .events
        .iter()
        .filter_map(|e| match e {
            Event::TurnEnded {
                status, failure, ..
            } => Some((*status, *failure)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ended,
        [
            (TurnStatus::Completed, None),
            (TurnStatus::Interrupted, None),
            (TurnStatus::Failed, Some(FailureKind::Auth)),
            (TurnStatus::Completed, None),
            (TurnStatus::Completed, None),
            (TurnStatus::Completed, None),
        ]
    );
    // the model went to highspeed and back; the mode stayed build
    let models: Vec<&str> = h
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Thread { thread } => thread.model.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(
        models,
        [
            "opencode-go/beam-contributor",
            "kimi-code-plan-cn/kimi-for-coding-highspeed",
            "opencode-go/beam-contributor"
        ]
    );
    assert_eq!(
        s.session.current_model.as_deref(),
        Some("opencode-go/beam-contributor")
    );
    assert_eq!(s.session.current_mode.as_deref(), Some("build"));
    // `/compact` gave one compaction divider, started then completed
    let compactions: Vec<_> = s
        .items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::Compaction { .. }))
        .collect();
    assert_eq!(compactions.len(), 1);
    assert_eq!(
        compactions[0].id,
        "compaction:msg_2339c73f5001cxbECxnmf3QQ3W"
    );
    assert_eq!(compactions[0].status, ItemStatus::Completed);
    assert_eq!(compactions[0].turn_id.as_deref(), Some("turn-5"));
}

#[test]
fn given_a_message_while_opencode_runs_a_turn_should_queue_it_and_send_it_when_the_turn_ends() {
    // given: lines 1–51 of the capture, a turn still streaming
    let mut h = Harness::new(options());
    let head: String = CONTROLS.lines().take(51).collect::<Vec<_>>().join("\n");
    h.replay(&head, &[]);
    let prompts = |h: &Harness| {
        h.writes
            .iter()
            .filter(|w| w["method"] == "session/prompt")
            .count()
    };
    let before = prompts(&h);

    // when
    h.send(UserMessage {
        text: "Also write the word BANANA.".into(),
        ..Default::default()
    });

    // then: nothing is sent while the turn runs (no steer)
    assert_eq!(prompts(&h), before);
    assert!(!h.driver.capabilities().steer);
    h.feed(json!({"jsonrpc": "2.0", "id": 10, "result": {"stopReason": "end_turn"}}));
    assert_eq!(prompts(&h), before + 1);
    assert_eq!(
        h.last_write()["params"]["prompt"],
        json!([{"type": "text", "text": "Also write the word BANANA."}])
    );
}

// ---- Synthetic: what OpenCode did not send, and Gemini / Cursor subsets ----

#[test]
fn given_a_gemini_session_with_legacy_modes_should_list_them_and_change_mode_with_set_mode() {
    // given
    let session = json!({"modes": {
        "currentModeId": "default",
        "availableModes": [
            {"id": "default", "name": "Default", "description": "Ask before edits"},
            {"id": "yolo", "name": "YOLO"},
        ],
    }});
    let mut h = Harness::open(options(), gemini_agent(), session);
    assert_eq!(
        h.snapshot().session.current_mode.as_deref(),
        Some("default")
    );
    assert!(h.snapshot().capabilities.set_mode);
    assert!(!h.snapshot().capabilities.set_model);

    // when
    let effects = h.driver.set_mode("yolo");
    h.absorb(effects);

    // then
    assert_eq!(
        h.last_write(),
        &json!({"jsonrpc": "2.0", "id": 3, "method": "session/set_mode",
                "params": {"sessionId": SESSION, "modeId": "yolo"}})
    );
    assert_eq!(
        h.snapshot().session.current_mode.as_deref(),
        Some("default")
    );
    h.answer(json!({}));
    assert_eq!(h.snapshot().session.current_mode.as_deref(), Some("yolo"));
    h.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "default"}));
    assert_eq!(
        h.snapshot().session.current_mode.as_deref(),
        Some("default")
    );
    assert!(h.driver.set_model("anything").is_empty());
}

#[test]
fn given_legacy_models_should_list_them_and_change_model_with_set_model() {
    // given
    let session = json!({"models": {
        "currentModelId": "gemini-pro",
        "availableModels": [
            {"modelId": "gemini-pro", "name": "Pro"},
            {"modelId": "gemini-flash", "name": "Flash"},
        ],
    }});
    let mut h = Harness::open(options(), gemini_agent(), session);

    // when
    let effects = h.driver.set_model("gemini-flash");
    h.absorb(effects);
    h.answer(json!({}));

    // then
    assert_eq!(h.writes[2]["method"], "session/set_model");
    assert_eq!(h.writes[2]["params"]["modelId"], "gemini-flash");
    let s = h.snapshot();
    assert_eq!(s.session.models[1].label, "Flash");
    assert_eq!(s.session.current_model.as_deref(), Some("gemini-flash"));
    assert_eq!(s.thread.model.as_deref(), Some("gemini-flash"));
}

#[test]
fn given_an_agent_that_says_nothing_extra_should_report_no_extra_capabilities_or_session_info() {
    // given: a Cursor-like agent with no options, commands, images or cost
    let mut h = Harness::open(options(), gemini_agent(), json!({}));

    // when
    h.send(UserMessage {
        text: "hi".into(),
        ..Default::default()
    });
    h.reply("hello");
    h.update(json!({"sessionUpdate": "usage_update", "used": 100, "size": 2000}));
    h.answer(json!({"stopReason": "end_turn"}));

    // then
    let s = h.snapshot();
    let c = s.capabilities;
    assert!(!(c.set_model || c.set_mode || c.attachments || c.steer || c.compact || c.cost));
    assert!(s.session.commands.is_empty() && s.session.models.is_empty());
    let usage = s.session.usage.as_ref().unwrap();
    assert_eq!(
        (usage.context_used, usage.context_window),
        (100, Some(2000))
    );
    assert_eq!(usage.cost, None);
    assert_eq!(s.turn.as_ref().unwrap().usage, None);
    assert!(h.driver.compact().is_empty());
    assert!(h.driver.set_model("x").is_empty() && h.driver.set_mode("x").is_empty());
}

#[test]
fn given_a_session_title_should_show_it() {
    // given
    let mut h = Harness::open(options(), opencode_agent(), json!({}));

    // when
    h.update(json!({"sessionUpdate": "session_info_update", "title": "Fix the login bug"}));

    // then
    assert_eq!(
        h.snapshot().session.title.as_deref(),
        Some("Fix the login bug")
    );
    assert!(h.snapshot().items.is_empty());
}

#[test]
fn given_a_refused_model_change_should_warn_and_keep_the_current_model() {
    // given
    let mut h = Harness::open(
        options(),
        opencode_agent(),
        config_session("a/one", "build"),
    );
    let effects = h.driver.set_model("b/two");
    h.absorb(effects);

    // when
    let id = h.last_write()["id"].clone();
    h.feed(
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "no such model"}}),
    );

    // then
    assert_eq!(h.snapshot().session.current_model.as_deref(), Some("a/one"));
    assert_eq!(h.notices(), ["The model was not changed: no such model"]);
}

#[test]
fn given_a_configured_model_should_set_it_after_session_new_and_before_the_first_prompt() {
    // given
    let mut h = Harness::new(OpenOptions {
        model: Some("b/two".into()),
        ..options()
    });
    h.send(UserMessage {
        text: "hi".into(),
        ..Default::default()
    });

    // when
    h.feed(json!({"jsonrpc": "2.0", "id": 1, "result": opencode_agent()}));
    let mut session = config_session("a/one", "build");
    session["sessionId"] = json!(SESSION);
    h.feed(json!({"jsonrpc": "2.0", "id": 2, "result": session}));

    // then
    assert_eq!(h.writes.len(), 3, "wait for confirmation before prompting");
    assert_eq!(h.last_write()["method"], "session/set_config_option");
    assert_eq!(
        h.last_write()["params"],
        json!({"sessionId": SESSION, "configId": "model", "value": "b/two"})
    );
    assert_eq!(h.snapshot().session.current_model.as_deref(), Some("a/one"));

    h.answer(config_session("b/two", "build"));
    assert_eq!(h.snapshot().session.current_model.as_deref(), Some("b/two"));
    assert_eq!(h.last_write()["method"], "session/prompt");
}

#[test]
fn given_a_mode_change_before_the_session_opens_should_send_it_once_it_is_open() {
    // given
    let mut h = Harness::new(options());
    let effects = h.driver.set_mode("plan");
    assert!(effects.is_empty());

    // when
    h.feed(json!({"jsonrpc": "2.0", "id": 1, "result": opencode_agent()}));
    let mut session = config_session("a/one", "build");
    session["sessionId"] = json!(SESSION);
    h.feed(json!({"jsonrpc": "2.0", "id": 2, "result": session}));

    // then
    assert_eq!(
        h.last_write()["params"],
        json!({"sessionId": SESSION, "configId": "mode", "value": "plan"})
    );
}

#[test]
fn given_grouped_model_options_should_list_every_choice() {
    // given
    let session = json!({"configOptions": [{
        "id": "model", "category": "model", "type": "select", "currentValue": "x/1",
        "options": [
            {"group": "x", "name": "X", "options": [{"value": "x/1", "name": "One"}]},
            {"group": "y", "name": "Y", "options": [{"value": "y/2", "name": "Two"}]},
        ],
    }]});

    // when
    let h = Harness::open(options(), opencode_agent(), session);

    // then
    let ids: Vec<&str> = h
        .snapshot()
        .session
        .models
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(ids, ["x/1", "y/2"]);
}

#[test]
fn given_an_image_for_an_agent_that_takes_none_should_warn_and_send_only_the_text() {
    // given
    let mut h = Harness::open(options(), gemini_agent(), json!({}));
    let path = h.files.path().join("shot.png");
    std::fs::write(&path, b"png").unwrap();

    // when
    h.send(UserMessage {
        text: "look".into(),
        attachments: vec![Attachment {
            path: path.to_string_lossy().into_owned(),
            mime: "image/png".into(),
        }],
        ..Default::default()
    });

    // then
    assert_eq!(
        h.last_write()["params"]["prompt"],
        json!([{"type": "text", "text": "look"}])
    );
    assert_eq!(
        h.notices(),
        ["shot.png was not sent: this agent does not take images."]
    );
    let notice = h
        .snapshot()
        .items
        .iter()
        .find(|i| matches!(i.body, ItemBody::Notice { .. }))
        .unwrap();
    assert!(matches!(
        notice.body,
        ItemBody::Notice {
            level: NoticeLevel::Warning,
            ..
        }
    ));
}

#[test]
fn given_a_file_and_a_mention_should_embed_the_file_and_link_the_mention() {
    // given
    let mut h = Harness::open(options(), opencode_agent(), json!({}));

    // when
    let file = h.files.path().join("notes.txt");
    std::fs::write(&file, b"notes").unwrap();
    h.send(UserMessage {
        sender: None,
        text: "read these".into(),
        attachments: vec![Attachment {
            path: file.to_string_lossy().into_owned(),
            mime: "text/plain".into(),
        }],
        mentions: vec![Mention {
            path: "docs/my notes.md".into(),
        }],
    });

    // then
    assert_eq!(
        h.last_write()["params"]["prompt"],
        json!([
            {"type": "text", "text": "read these"},
            {"type": "resource", "resource": {"uri": super::file_uri(&file.to_string_lossy()), "mimeType": "text/plain", "blob": "bm90ZXM="}},
            {"type": "resource_link", "uri": "file:///work/docs/my%20notes.md", "name": "my notes.md"},
        ])
    );
}

#[test]
fn given_send_message_should_number_the_message_and_its_turn_itself() {
    // given
    let mut h = Harness::open(
        OpenOptions {
            id_scope: "p1".into(),
            ..options()
        },
        opencode_agent(),
        json!({}),
    );

    // when
    let effects = h
        .driver
        .send_message(
            &UserMessage {
                text: "hi".into(),
                ..Default::default()
            },
            &[],
        )
        .unwrap();
    h.absorb(effects);

    // then
    let user = &h.snapshot().items[0];
    assert_eq!(user.id, "p1:user-1");
    assert_eq!(user.turn_id.as_deref(), Some("p1:turn-1"));
    assert_eq!(h.last_write()["method"], "session/prompt");
}

#[test]
fn given_native_stop_reasons_should_keep_limit_and_refusal_outcomes_incomplete() {
    for (reason, status) in [
        ("end_turn", TurnStatus::Completed),
        ("cancelled", TurnStatus::Interrupted),
        ("refusal", TurnStatus::Failed),
        ("max_tokens", TurnStatus::Failed),
        ("max_turn_requests", TurnStatus::Failed),
        ("future_reason", TurnStatus::Failed),
    ] {
        let mut h = Harness::open(options(), opencode_agent(), json!({}));
        h.send(UserMessage {
            text: "test outcome".into(),
            ..Default::default()
        });
        h.answer(json!({"stopReason": reason}));
        let turn = h.snapshot().turn.as_ref().unwrap();
        assert_eq!(turn.status, status, "{reason}");
        assert_eq!(turn.stop_reason.as_deref(), Some(reason));
        assert_eq!(turn.error.is_some(), status == TurnStatus::Failed);
    }
}

#[test]
fn given_attributed_prompts_should_pass_model_context_without_changing_native_slash_arguments() {
    for text in ["please look", "/review branch"] {
        let mut h = Harness::open(options(), opencode_agent(), json!({}));
        let sender = crate::conversation::Sender {
            source: crate::conversation::SenderSource::ManagedAgent,
            id: Some("ag-42".into()),
            name: Some("Builder".into()),
            worktree_id: Some("wt-42".into()),
        };
        h.send(UserMessage {
            text: text.into(),
            sender: Some(sender),
            ..Default::default()
        });
        let parts = h.last_write()["params"]["prompt"].as_array().unwrap();
        assert_eq!(parts[0], json!({"type":"text", "text":text}));
        if text.starts_with('/') {
            assert_eq!(parts.len(), 1);
        } else {
            let context = parts[1]["text"].as_str().unwrap();
            assert!(
                context.contains("Builder")
                    && context.contains("ag-42")
                    && context.contains("wt-42")
            );
        }
        assert!(
            matches!(&h.snapshot().items[0].body, ItemBody::UserMessage{ text: recorded, .. } if recorded == text)
        );
    }
}

#[test]
fn given_compact_when_the_agent_lists_it_should_send_the_compact_command() {
    // given
    let mut h = Harness::open(options(), opencode_agent(), json!({}));
    assert!(h.driver.compact().is_empty());
    h.update(
        json!({"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "compact", "description": "Compact the session"},
            {"name": "review", "description": "Review", "input": {"hint": "[commit|branch]"}},
        ]}),
    );
    assert!(h.snapshot().capabilities.compact);

    // when
    let effects = Driver::compact(&mut h.driver).unwrap();
    h.absorb(effects);

    // then
    assert_eq!(
        h.last_write()["params"]["prompt"],
        json!([{"type": "text", "text": "/compact"}])
    );
    assert_eq!(
        h.snapshot().session.commands[1].argument_hint.as_deref(),
        Some("[commit|branch]")
    );
}

#[test]
fn given_an_authentication_error_with_another_code_should_fail_the_turn_as_auth() {
    // given
    let mut h = Harness::open(options(), opencode_agent(), json!({}));
    h.send(UserMessage {
        text: "hi".into(),
        ..Default::default()
    });

    // when
    let id = h.last_write()["id"].clone();
    h.feed(json!({"jsonrpc": "2.0", "id": id,
        "error": {"code": -32603, "message": "Authentication required: provider authentication required"}}));

    // then
    let turn = h.snapshot().turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Failed);
    assert_eq!(turn.failure, Some(FailureKind::Auth));
}

#[test]
fn given_a_web_search_tool_should_show_a_web_search_item() {
    // given
    let mut h = Harness::open(options(), opencode_agent(), json!({}));
    h.send(UserMessage {
        text: "search".into(),
        ..Default::default()
    });

    // when
    h.update(
        json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "name": "websearch",
        "title": "websearch", "kind": "fetch", "status": "completed",
        "rawInput": {"query": "rust 2024 edition"}}),
    );

    // then
    let item = &h.snapshot().items[1];
    assert_eq!(
        item.body,
        ItemBody::WebSearch {
            query: "rust 2024 edition".into(),
            results: vec![]
        }
    );
    assert_eq!(item.status, ItemStatus::Completed);
}

#[test]
fn given_point_guard_load_should_only_open_on_the_matching_success_response() {
    for result in [Some(json!({})), None] {
        let mut h = Harness::new(OpenOptions {
            resume: Some(SESSION.into()),
            require_exact_resume: true,
            ..options()
        });
        h.feed(json!({"jsonrpc": "2.0", "id": 1, "result": opencode_agent()}));
        assert_eq!(h.last_write()["method"], "session/load");
        h.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}));
        h.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
        assert!(!h.driver.session_opened());

        let success = result.is_some();
        let mut response = json!({"jsonrpc": "2.0", "id": 2});
        if let Some(result) = result {
            response["result"] = result;
        }
        h.feed(response);
        assert_eq!(h.driver.session_opened(), success);
        assert_eq!(h.driver.broken(), !success);
        assert_eq!(h.writes.len(), 2, "a load test must send no prompt");
    }
}

#[test]
fn given_session_facts_while_loading_should_keep_them_and_drop_the_replayed_history() {
    // given
    let mut h = Harness::new(OpenOptions {
        resume: Some(SESSION.into()),
        ..options()
    });
    h.feed(json!({"jsonrpc": "2.0", "id": 1, "result": opencode_agent()}));
    assert_eq!(h.last_write()["method"], "session/load");

    // when
    h.update(json!({"sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "old reply"}}));
    h.update(json!({"sessionUpdate": "available_commands_update",
        "availableCommands": [{"name": "compact", "description": "Compact"}]}));
    h.feed(json!({"jsonrpc": "2.0", "id": 2, "result": config_session("a/one", "plan")}));

    // then
    let s = h.snapshot();
    assert!(s.items.is_empty());
    assert_eq!(s.session.commands.len(), 1);
    assert_eq!(s.session.current_mode.as_deref(), Some("plan"));
    assert!(s.capabilities.compact && s.capabilities.resume);
}

#[test]
fn given_session_updates_should_not_count_as_the_agent_taking_the_prompt() {
    // given
    let mut h = Harness::open(options(), opencode_agent(), json!({}));
    h.send(UserMessage {
        text: "hi".into(),
        ..Default::default()
    });

    // when
    h.update(json!({"sessionUpdate": "available_commands_update", "availableCommands": []}));
    h.update(json!({"sessionUpdate": "usage_update", "used": 1, "size": 2}));

    // then
    assert!(!h.snapshot().turn.as_ref().unwrap().acknowledged);
    h.reply("hello");
    assert!(h.snapshot().turn.as_ref().unwrap().acknowledged);
}

#[test]
fn given_an_image_sent_before_the_handshake_should_send_it_once_the_agent_says_it_takes_images() {
    // given
    let mut h = Harness::new(options());
    let path = h.files.path().join("shot.png");
    std::fs::write(&path, b"png").unwrap();
    h.send(UserMessage {
        attachments: vec![Attachment {
            path: path.to_string_lossy().into_owned(),
            mime: "image/png".into(),
        }],
        ..Default::default()
    });

    // when
    h.feed(json!({"jsonrpc": "2.0", "id": 1, "result": opencode_agent()}));
    h.feed(json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": SESSION}}));

    // then
    assert_eq!(
        h.last_write()["params"]["prompt"],
        json!([
            {"type": "image", "mimeType": "image/png", "data": "cG5n"},
        ])
    );
    assert_eq!(h.snapshot().turn.as_ref().unwrap().id, "turn-1");
    assert!(h.snapshot().items.iter().any(|item| {
        item.id == "user-1"
            && matches!(&item.body, ItemBody::UserMessage { attachments: Some(attachments), .. }
                if attachments.len() == 1 && attachments[0].mime == "image/png")
    }));
    assert!(h.notices().is_empty());
}

#[test]
fn given_point_guard_with_a_session_form_should_return_exact_validated_values() {
    let mut harness = Harness::new(OpenOptions {
        require_exact_resume: true,
        ..options()
    });
    assert_eq!(
        harness.writes[0]["params"]["clientCapabilities"]["elicitation"]["form"],
        json!({})
    );
    harness.send(UserMessage {
        text: "Ask a question".into(),
        ..Default::default()
    });
    harness.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}));
    harness.feed(json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": SESSION}}));
    harness.feed(json!({
        "jsonrpc": "2.0", "id": "draft-form", "method": "elicitation/create",
        "params": {"mode": "form", "sessionId": SESSION, "message": "Pick a deployment target",
            "requestedSchema": {"type": "object", "required": ["target"], "properties": {
                "target": {"type": "string", "oneOf": [{"const": "qa-exact", "title": "QA"}, {"const": "prod-exact", "title": "Production"}]},
                "note": {"type": "string", "title": "Optional note"}
            }}}
    }));
    let request = harness.conversation.snapshot().requests[0].clone();
    assert_eq!(request.kind, crate::conversation::RequestKind::Question);
    let invalid = Decision {
        answers: [
            ("target".into(), vec!["wrong".into()]),
            ("note".into(), vec!["test note".into()]),
        ]
        .into(),
        ..Default::default()
    };
    assert!(matches!(
        harness.driver.respond(&request.id, &invalid),
        Err(crate::conversation::DriverError::InvalidDecision(_))
    ));
    let valid = Decision {
        answers: [
            ("target".into(), vec!["QA".into()]),
            ("note".into(), vec!["test note".into()]),
        ]
        .into(),
        ..Default::default()
    };
    let effects = harness.driver.respond(&request.id, &valid).unwrap();
    harness.absorb(effects);
    assert_eq!(
        harness.writes.last().unwrap(),
        &json!({
            "jsonrpc": "2.0", "id": "draft-form",
            "result": {"action": "accept", "content": {"target": "qa-exact", "note": "test note"}},
        })
    );
    assert!(harness.conversation.snapshot().requests.is_empty());
}

#[test]
fn given_point_guard_with_an_external_form_should_never_open_it() {
    let mut harness = Harness::new(OpenOptions {
        require_exact_resume: true,
        ..options()
    });
    harness.send(UserMessage {
        text: "Ask a question".into(),
        ..Default::default()
    });
    harness.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}));
    harness.feed(json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": SESSION}}));
    harness.feed(json!({
        "jsonrpc": "2.0", "id": "external", "method": "elicitation/create",
        "params": {"mode": "url", "sessionId": SESSION, "message": "Open a page", "url": "https://example.net"}
    }));
    assert!(harness.conversation.snapshot().requests.is_empty());
    assert_eq!(harness.writes.last().unwrap()["error"]["code"], -32602);
}

#[test]
fn given_reused_point_guard_rpc_ids_should_reject_stale_approvals_in_the_same_process() {
    let mut harness = Harness::new(OpenOptions {
        require_exact_resume: true,
        ..options()
    });
    let user_message = UserMessage {
        text: "Show the working folder".into(),
        ..Default::default()
    };
    let permission = json!({
        "jsonrpc": "2.0", "id": "approval", "method": "session/request_permission",
        "params": {"sessionId": SESSION, "toolCall": {"toolCallId": "read-folder", "kind": "execute"},
            "options": [{"optionId":"pu:decline","name":"Allow once","kind":"allow_once"}]},
    });
    let decision = Decision {
        option_id: Some("pu:decline".into()),
        ..Default::default()
    };

    harness.send(user_message.clone());
    harness.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}));
    harness.feed(json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": SESSION}}));
    harness.feed(permission.clone());
    let first = harness.conversation.snapshot().requests[0].id.clone();
    let effects = harness.driver.respond(&first, &decision).unwrap();
    harness.absorb(effects);
    assert_eq!(
        harness.writes.last().unwrap()["result"]["outcome"],
        json!({
            "outcome":"selected","optionId":"pu:decline"
        })
    );
    harness.feed(json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}));

    harness.send(user_message);
    harness.feed(permission);
    let live = &harness.conversation.snapshot().requests[0].id;
    assert_ne!(&first, live);
    assert!(matches!(
        harness.driver.respond(&first, &decision),
        Err(crate::conversation::DriverError::UnknownRequest(_))
    ));
}
