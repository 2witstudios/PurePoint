use super::*;
use crate::conversation::{Attachment, Conversation, Mention, Snapshot};

const STARTUP: &str = include_str!("../../tests/fixtures/conversation/live/codex-startup.ndjson");
const CONTROLS: &str = include_str!("../../tests/fixtures/conversation/live/codex-controls.ndjson");
const INPUTS: &str = include_str!("../../tests/fixtures/conversation/live/codex-inputs.ndjson");
const TOOLS: &str = include_str!("../../tests/fixtures/conversation/live/codex-tools.ndjson");
const PATCH: &str = include_str!("../../tests/fixtures/conversation/live/codex-patch.ndjson");

fn frames(recording: &str) -> impl Iterator<Item = Value> + '_ {
    recording
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
}

#[test]
fn given_workspace_guidance_should_send_developer_instructions_when_starting_or_resuming() {
    let note = "You are Guard (ag-example).";
    for (resume, method) in [(None, "thread/start"), (Some("thread-id"), "thread/resume")] {
        let mut driver = CodexDriver::new(OpenOptions {
            cwd: "/work".into(),
            workspace_instructions: Some(note.into()),
            resume: resume.map(str::to_owned),
            ..Default::default()
        });
        let init = driver
            .start()
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Write(frame) if frame["method"] == "initialize" => Some(frame),
                _ => None,
            })
            .unwrap();
        let writes = driver.handle(&json!({"id": init["id"], "result": {}}));
        let open = writes
            .iter()
            .find_map(|effect| match effect {
                Effect::Write(frame) if frame["method"] == method => Some(frame),
                _ => None,
            })
            .expect("native thread open");
        assert_eq!(open["params"]["developerInstructions"], note);
        assert_eq!(open["params"]["threadId"].as_str(), resume);
        assert!(writes.iter().all(|effect| !matches!(
            effect, Effect::Write(frame) if frame["method"] == "turn/start"
        )));
    }
}

struct Replay {
    driver: CodexDriver,
    conversation: Conversation,
    writes: VecDeque<Value>,
    // The captures used integer IDs for metadata reads. Maintain the correlation
    // of each recorded request and result while comparing the full frame.
    ids: HashMap<String, Value>,
}

impl Replay {
    fn new(permission: PermissionMode, resume: Option<String>) -> Self {
        let mut driver = CodexDriver::new(OpenOptions {
            cwd: "/work".into(),
            permission,
            resume,
            ..Default::default()
        });
        let conversation =
            Conversation::new("ag-test", driver.thread.clone(), driver.capabilities());
        let effects = driver.start();
        let mut replay = Self {
            driver,
            conversation,
            writes: VecDeque::new(),
            ids: HashMap::new(),
        };
        replay.apply(effects);
        replay
    }

    fn apply(&mut self, effects: Vec<Effect>) {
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
                    self.writes.push_back(frame);
                }
                Effect::Event(event) => {
                    self.conversation.apply(&event, 0);
                }
            }
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.conversation.snapshot().clone()
    }

    fn send(&mut self, msg: UserMessage) {
        let effects = self.driver.send_message(&msg).unwrap();
        self.apply(effects);
    }

    fn text(&mut self, text: &str) {
        self.send(UserMessage {
            text: text.into(),
            ..Default::default()
        });
    }

    fn incoming(&mut self, mut frame: Value) {
        if frame["method"].is_null()
            && let Some(actual) = id_key(&frame["id"]).and_then(|id| self.ids.get(&id))
        {
            frame["id"] = actual.clone();
        }
        self.feed(frame);
    }

    fn feed(&mut self, frame: Value) {
        let effects = self.driver.handle(&frame);
        self.apply(effects);
    }

    fn assert_write(&mut self, mut recorded: Value) {
        let actual = self
            .writes
            .pop_front()
            .unwrap_or_else(|| panic!("missing {recorded}"));
        if actual.get("method").is_some()
            && let Some(id) = id_key(&recorded["id"])
        {
            assert!(
                id_key(&actual["id"]).is_some(),
                "missing request ID: {actual}"
            );
            assert!(
                !self.ids.values().any(|id| id == &actual["id"]),
                "reused ID: {actual}"
            );
            self.ids.insert(id, actual["id"].clone());
            recorded["id"] = actual["id"].clone();
        }
        assert_eq!(actual, recorded);
    }

    fn extra_reads(&mut self, recording: &str) {
        // The scripted client only queried metadata in startup and queried
        // models in controls. Use the captured metadata exchange for the
        // reads the driver adds to these other sessions.
        for line in frames(STARTUP) {
            let mut frame = line["frame"].clone();
            if line["dir"] != "out"
                || !frame["method"]
                    .as_str()
                    .is_some_and(|m| SESSION_READS.contains(&m))
                || (recording == CONTROLS && frame["method"] == "model/list")
            {
                continue;
            }
            let id = frame["id"].as_u64().unwrap();
            frame["id"] = json!(format!("extra-{id}"));
            self.assert_write(frame);
            if recording == INPUTS && (id == 3 || id == 4) {
                let mut response = frames(STARTUP)
                    .find(|line| line["dir"] == "in" && line["frame"]["id"] == id)
                    .unwrap()["frame"]
                    .clone();
                response["id"] = json!(format!("extra-{id}"));
                self.incoming(response);
            }
        }
    }

    fn play(&mut self, recording: &str) {
        for (index, line) in frames(recording).enumerate() {
            let number = index + 1;
            let mut frame = line["frame"].clone();
            match line["call"].as_str() {
                Some("send") => {
                    let mut msg = UserMessage {
                        text: line["text"].as_str().unwrap().into(),
                        ..Default::default()
                    };
                    if recording == INPUTS {
                        match number {
                            7 => msg.text = "/shout make it loud".into(),
                            37 => msg.mentions.push(Mention {
                                path: "README.md".into(),
                            }),
                            57 => msg.attachments.push(Attachment {
                                path: "red.png".into(),
                                mime: "image/png".into(),
                            }),
                            _ => panic!("unexpected recorded input"),
                        }
                    }
                    if recording == CONTROLS {
                        match number {
                            35 => {
                                let effects = self.driver.set_model("gpt-5.6-luna").unwrap();
                                self.apply(effects);
                                assert_eq!(
                                    self.snapshot().session.current_model.as_deref(),
                                    Some("gpt-5.6-luna")
                                );
                            }
                            49 => {
                                let effects = self.driver.set_mode("auto").unwrap();
                                self.apply(effects);
                                assert_eq!(
                                    self.snapshot().session.current_mode.as_deref(),
                                    Some("auto")
                                );
                            }
                            _ => {}
                        }
                    }
                    self.send(msg);
                }
                Some("steer") => {
                    let effects = self
                        .driver
                        .steer_prepared(
                            SendIds {
                                message_id: "explicit-steer".into(),
                                turn_id: "reserved".into(),
                            },
                            &UserMessage {
                                text: line["text"].as_str().unwrap().into(),
                                ..Default::default()
                            },
                            &[],
                        )
                        .unwrap()
                        .expect("the recorded turn is steerable");
                    self.apply(effects);
                }
                Some("compact") => {
                    let effects = self.driver.compact();
                    self.apply(effects);
                }
                Some("respond") => {
                    let key = format!("rpc-{}", line["request"].as_str().unwrap());
                    let request = self
                        .snapshot()
                        .requests
                        .into_iter()
                        .find(|request| request.id == key)
                        .expect("recorded request is pending");
                    let decision = Decision {
                        option_id: Some(line["decision"].as_str().unwrap().into()),
                        ..Default::default()
                    };
                    let effects = self.driver.respond(&request.id, &decision).unwrap();
                    self.apply(effects);
                }
                None if line["dir"] == "out" => {
                    // These replays leave the sandbox to Codex, including when changing approvals.
                    if recording == CONTROLS && number == 50 {
                        frame["params"]
                            .as_object_mut()
                            .unwrap()
                            .remove("sandboxPolicy");
                    }
                    if (recording == PATCH || recording == TOOLS)
                        && frame["method"] == "thread/start"
                    {
                        frame["params"].as_object_mut().unwrap().remove("sandbox");
                    }
                    self.assert_write(frame);
                    if recording == CONTROLS && number == 7 {
                        self.extra_reads(recording);
                    }
                }
                None => {
                    let opened = frame["id"] == 2 && frame["result"]["thread"].is_object();
                    self.incoming(frame);
                    if opened && recording != STARTUP && recording != CONTROLS {
                        self.extra_reads(recording);
                    }
                }
                Some(call) => panic!("unexpected call {call} at line {number}"),
            }
        }
        assert!(
            self.writes.is_empty(),
            "unmatched writes: {:?}",
            self.writes
        );
        // The tools capture ends with the child complete and its parent still running.
        assert_eq!(self.driver.busy(), recording == TOOLS);
    }
}

#[test]
fn given_a_model_list_default_without_a_current_model_should_keep_the_current_model_unknown() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.driver.options.restore_only = true;
    replay.writes.clear();
    replay.feed(json!({"id": 1, "result": {}}));
    replay.assert_write(json!({"method": "initialized"}));
    let list = replay.writes.pop_front().unwrap();
    assert_eq!(list["method"], "model/list");
    replay.feed(json!({"id": list["id"], "result": {
        "data": [{"id": "default-model", "displayName": "Default", "isDefault": true}],
    }}));

    let snapshot = replay.snapshot();
    assert_eq!(snapshot.session.models[0].id, "default-model");
    assert_eq!(snapshot.session.current_model, None);
    assert!(replay.writes.is_empty());
}

#[test]
fn given_recorded_startup_should_read_metadata_and_fold_usage_without_cost_or_email() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let snapshot = replay.snapshot();
    let session = &snapshot.session;
    assert_eq!(session.current_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(session.current_mode.as_deref(), Some("accept_edits"));
    assert_eq!(
        session
            .modes
            .iter()
            .map(|mode| mode.id.as_str())
            .collect::<Vec<_>>(),
        ["ask", "accept_edits", "auto"]
    );
    let models = &session.models;
    for entry in frames(STARTUP).nth(14).unwrap()["frame"]["result"]["data"]
        .as_array()
        .unwrap()
    {
        assert_eq!(
            models.iter().any(|model| model.id == entry["id"]),
            entry["hidden"] != true
        );
    }
    let commands = &session.commands;
    assert!(
        commands
            .iter()
            .any(|c| c.name == "shout" && c.kind == CommandKind::Skill)
    );
    for name in ["review", "compact"] {
        assert!(
            commands
                .iter()
                .any(|c| c.name == name && c.kind == CommandKind::Command)
        );
    }
    let account = session.account.as_ref().unwrap();
    assert_eq!(
        (&*account.label, account.plan.as_deref()),
        ("ChatGPT", Some("prolite"))
    );
    assert!(
        !serde_json::to_string(session)
            .unwrap()
            .contains("user@example.com")
    );
    let usage = session.usage.as_ref().unwrap();
    assert_eq!(
        (usage.context_used, usage.context_window),
        (32636, Some(475000))
    );
    let total = usage.total.as_ref().unwrap();
    assert_eq!(
        (
            total.input_tokens,
            total.cache_read_tokens,
            total.output_tokens
        ),
        (18935, 13696, 5)
    );
    assert_eq!(usage.last, usage.total);
    assert!(usage.cost.is_none());
    let limit = session.rate_limit.as_ref().unwrap();
    assert_eq!(
        (limit.status, limit.utilization, limit.resets_at_ms),
        (RateLimitStatus::Ok, Some(0.04), Some(1796483935000))
    );
    assert!(
        session
            .mcp_servers
            .iter()
            .any(|s| s.name == "codex_apps" && s.status == McpServerStatus::Connected)
    );
    assert!(session.title.is_none());
    let caps = snapshot.capabilities;
    assert!(caps.set_model && caps.set_mode && caps.attachments && caps.steer && caps.compact);
    assert!(!caps.cost);
}

#[test]
fn given_recorded_controls_should_send_settings_steer_and_compact_and_keep_one_steered_item() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(CONTROLS);
    let snapshot = replay.snapshot();
    assert_eq!(
        snapshot.session.current_model.as_deref(),
        Some("gpt-5.6-luna")
    );
    assert_eq!(snapshot.session.current_mode.as_deref(), Some("auto"));
    let find_user = |prefix: &'static str| {
        snapshot.items.iter().filter(move |item|
        matches!(&item.body, ItemBody::UserMessage { text, .. } if text.starts_with(prefix)))
    };
    let steering: Vec<_> = find_user("Also, after").collect();
    assert_eq!(steering.len(), 1);
    assert_eq!(
        steering[0].turn_id,
        find_user("Write the numbers").next().unwrap().turn_id
    );
    let dividers: Vec<_> = snapshot
        .items
        .iter()
        .filter(|item| matches!(item.body, ItemBody::Compaction { .. }))
        .collect();
    assert_eq!(dividers.len(), 1);
    assert_eq!(dividers[0].status, ItemStatus::Completed);
    assert_eq!(dividers[0].ended_at_ms, Some(1796162132426));
}

#[test]
fn given_recorded_inputs_should_send_canonical_skill_mention_and_image_parts() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(INPUTS);
    let snapshot = replay.snapshot();
    for reply in ["MAKE IT LOUD!!!", "Lighthouse demo", "Red"] {
        assert!(
            snapshot.items.iter().any(
                |i| matches!(&i.body, ItemBody::AssistantMessage { text } if text.contains(reply))
            ),
            "missing {reply}"
        );
    }
}

#[test]
fn given_recorded_subagent_and_approvals_should_nest_child_items_and_keep_native_times() {
    let mut replay = Replay::new(PermissionMode::Ask, None);
    replay.play(TOOLS);
    let snapshot = replay.snapshot();
    assert!(snapshot.requests.is_empty());
    let child = snapshot
        .items
        .iter()
        .find(|i| matches!(&i.body, ItemBody::Subagent { title, .. } if title == "count_functions"))
        .unwrap();
    assert_eq!(child.status, ItemStatus::Completed);
    assert_eq!(child.started_at_ms, Some(1796162106163));
    assert!(
        snapshot
            .items
            .iter()
            .any(|i| i.parent_item_id.as_ref() == Some(&child.id)
                && matches!(&i.body, ItemBody::AssistantMessage { text } if !text.is_empty()))
    );
    for number in [45, 49] {
        let frame = &frames(TOOLS).nth(number - 1).unwrap()["frame"]["params"]["item"];
        let item = snapshot
            .items
            .iter()
            .find(|item| item.id == frame["id"])
            .unwrap();
        assert_eq!(item.started_at_ms, frame["startedAtMs"].as_i64());
        assert_eq!(item.ended_at_ms, frame["completedAtMs"].as_i64());
    }
}

#[test]
fn given_recorded_file_changes_should_keep_created_and_modified_hunks() {
    let mut replay = Replay::new(PermissionMode::Ask, None);
    replay.play(PATCH);
    let snapshot = replay.snapshot();
    let changes: Vec<_> = snapshot
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::FileChange { changes } => changes.first(),
            _ => None,
        })
        .collect();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].hunks[0].lines, ["+hello"]);
    let hunk = &changes[1].hunks[0];
    assert_eq!(
        (
            hunk.old_start,
            hunk.old_lines,
            hunk.new_start,
            hunk.new_lines
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(hunk.lines, ["-hello", "+goodbye"]);
}

#[test]
fn given_a_resumed_thread_should_read_metadata_and_start_an_inline_review() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, Some("saved".into()));
    replay.writes.pop_front().unwrap();
    replay.incoming(json!({"id": 1, "result": {}}));
    replay.assert_write(json!({"method": "initialized"}));
    replay.assert_write(json!({"id": 2, "method": "thread/resume",
        "params": {"cwd": "/work", "threadId": "saved", "excludeTurns": true}}));
    replay.incoming(json!({"id": 2, "result": {"thread": {"id": "saved"}}}));
    replay.extra_reads("");
    replay.text("/review Check the tests");
    replay.assert_write(json!({"id": 3, "method": "review/start", "params": {
        "threadId": "saved", "target": {"type": "custom", "instructions": "Check the tests"},
    }}));
    assert_eq!(
        replay.snapshot().thread.native_session_id.as_deref(),
        Some("saved")
    );
    assert!(replay.writes.is_empty());
}

#[test]
fn given_a_resumed_thread_with_long_history_should_show_the_newest_turns_in_order() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, Some("saved".into()));
    replay.driver.options.import_history = true;
    let init = replay.writes.pop_front().unwrap();
    replay.feed(json!({"id": init["id"], "result": {}}));
    assert_eq!(replay.writes.pop_front().unwrap()["method"], "initialized");
    let read = replay.writes.pop_front().unwrap();
    assert_eq!(read["method"], "thread/read");
    replay.feed(json!({"id": read["id"], "result": {
        "thread": {"id": "saved", "cwd": "/work"}
    }}));
    let resume = replay.writes.pop_front().unwrap();
    assert_eq!(resume["method"], "thread/resume");
    replay.feed(json!({"id": resume["id"], "result": {
        "thread": {"id": "saved", "cwd": "/work", "historyMode": "paginated"}
    }}));
    let mut page = replay
        .writes
        .drain(..)
        .find(|frame| frame["method"] == "thread/turns/list")
        .unwrap();
    let mut history = None;
    for index in 0..10 {
        assert!(!replay.driver.session_opened());
        assert_eq!(page["params"]["sortDirection"], "desc");
        assert_eq!(page["params"]["limit"], 100);
        if index != 0 {
            assert_eq!(page["params"]["cursor"], index.to_string());
        }
        let end = 1100 - 100 * index;
        let turns = (end - 99..=end)
            .rev()
            .map(|n| json!({
                "id": format!("turn-{n}"),
                "items": [{"id": format!("answer-{n}"), "type": "agentMessage", "text": n.to_string()}]
            }))
            .collect::<Vec<_>>();
        let effects = replay.driver.handle(&json!({"id": page["id"], "result": {
            "data": turns, "nextCursor": (index + 1).to_string()
        }}));
        match effects.as_slice() {
            [Effect::Write(next)] => page = next.clone(),
            [Effect::NativeHistory { items, limited }] => {
                assert!(*limited);
                history = Some(items.clone());
            }
            _ => panic!("expected the next page or the final history"),
        }
    }
    assert!(replay.driver.session_opened());
    let history = history.expect("history after the tenth page");
    assert_eq!(history.len(), 1000);
    for (item, n) in history.iter().zip(101..=1100) {
        assert!(item.id.ends_with(&format!("answer-{n}")));
    }
}

#[test]
fn given_native_user_items_should_exclude_only_a_separate_sender_context_part() {
    let sender_context = format!(r#"{SENDER_CONTEXT_PREFIX}{{"source":"ui"}}"#);
    let similar = format!("{SENDER_CONTEXT_PREFIX}literal content");
    let turns = [json!({"id": "turn", "items": [
        {"id": "managed", "type": "userMessage", "content": [
            {"type": "text", "text": "visible text"},
            {"type": "text", "text": sender_context}
        ]},
        {"id": "single", "type": "userMessage", "content": [
            {"type": "text", "text": sender_context}
        ]},
        {"id": "literal", "type": "userMessage", "content": [
            {"type": "text", "text": "visible text"},
            {"type": "text", "text": similar}
        ]}
    ]})];
    let items = history_items("scope", &turns);
    let expected = [
        "visible text".to_owned(),
        sender_context,
        format!("visible text\n{similar}"),
    ];
    assert_eq!(items.len(), expected.len());
    for (item, expected) in items.iter().zip(expected) {
        assert!(matches!(&item.body, ItemBody::UserMessage { text, .. } if text == &expected));
    }
}

#[test]
fn given_late_and_rejected_steering_should_send_the_message_next_without_a_duplicate() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread = replay.snapshot().thread.native_session_id.unwrap();
    replay.text("first");
    let start = replay.writes.pop_front().unwrap();
    replay.feed(json!({"id": start["id"], "result": {"turn": {"id": "active"}}}));
    replay.feed(json!({"method": "turn/started", "params": {
        "threadId": thread, "turn": {"id": "active"}
    }}));
    replay.text("steer me");
    let queued = replay.driver.waiting.back().unwrap().ids.message_id.clone();
    replay.text("discard me");
    let discarded = replay.driver.waiting.back().unwrap().ids.message_id.clone();
    let effects = replay.driver.cancel_queued(&discarded).unwrap();
    replay.apply(effects);
    assert!(replay.driver.cancel_queued(&discarded).is_err());
    replay.text("third");
    let effects = replay.driver.send_now(&queued).unwrap();
    replay.apply(effects);
    let steer = replay.writes.pop_front().unwrap();
    assert_eq!(steer["method"], "turn/steer");
    assert_eq!(steer["params"]["expectedTurnId"], "active");
    replay.feed(json!({"method": "turn/completed", "params": {
        "threadId": thread, "turn": {"id": "active", "status": "completed"}
    }}));
    assert!(replay.writes.is_empty());
    replay.feed(json!({"id": steer["id"], "error": {"message": "stale turn id"}}));
    let next = replay.writes.pop_front().unwrap();
    assert_eq!(next["method"], "turn/start");
    assert_eq!(next["params"]["input"][0]["text"], "steer me");
    assert_eq!(
        replay.driver.cancel_queued(&queued),
        Err(DriverError::QueuedInFlight(queued.clone()))
    );
    let snapshot = replay.snapshot();
    let steered: Vec<_> = snapshot.items.iter().filter(|i| i.id == queued).collect();
    assert_eq!(steered.len(), 1);
    assert_eq!(
        steered[0].turn_id.as_deref(),
        snapshot.turn.as_ref().map(|t| t.id.as_str())
    );
    replay.feed(json!({"id": next["id"], "result": {"turn": {"id": "next"}}}));
    replay.feed(json!({"method": "turn/completed", "params": {
        "threadId": thread, "turn": {"id": "next", "status": "completed"}
    }}));
    assert_eq!(
        replay.writes.pop_front().unwrap()["params"]["input"][0]["text"],
        "third"
    );
    assert!(replay.writes.is_empty());
}

#[test]
fn given_a_steer_reply_for_a_different_turn_should_record_uncertainty_without_resending() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread = replay.snapshot().thread.native_session_id.unwrap();
    replay.text("first");
    let start = replay.writes.pop_front().unwrap();
    replay.feed(json!({"id": start["id"], "result": {"turn": {"id": "active"}}}));
    replay.feed(json!({"method": "turn/started", "params": {
        "threadId": thread, "turn": {"id": "active"}
    }}));
    let effects = replay
        .driver
        .steer_prepared(
            SendIds {
                message_id: "steered".into(),
                turn_id: "reserved".into(),
            },
            &UserMessage {
                text: "explicit steer".into(),
                ..Default::default()
            },
            &[],
        )
        .unwrap()
        .unwrap();
    replay.apply(effects);
    let steer = replay.writes.pop_front().unwrap();
    let effects = replay.driver.handle(&json!({
        "id": steer["id"], "result": {"turnId": "different-native-turn"},
    }));
    assert_eq!(
        effects,
        [Effect::Steer {
            message_id: "steered".into(),
            outcome: super::super::SteerOutcome::Uncertain,
            fallback: false,
        }]
    );
    replay.apply(effects);
    assert!(replay.writes.is_empty());
    assert!(
        replay
            .snapshot()
            .items
            .iter()
            .all(|item| item.id != "steered")
    );
}

#[test]
fn given_an_in_flight_steer_should_refuse_removal_until_codex_answers() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread = replay.snapshot().thread.native_session_id.unwrap();
    replay.text("first");
    let start = replay.writes.pop_front().unwrap();
    replay.feed(json!({"id": start["id"], "result": {"turn": {"id": "active"}}}));
    replay.feed(json!({"method": "turn/started", "params": {
        "threadId": thread, "turn": {"id": "active"}
    }}));
    replay.text("steer me");
    let id = replay.driver.waiting.back().unwrap().ids.message_id.clone();
    let effects = replay.driver.send_now(&id).unwrap();
    replay.apply(effects);
    let steer = replay.writes.pop_front().unwrap();

    let removal = replay.driver.cancel_queued(&id);
    replay.feed(json!({"id": steer["id"], "result": {"turnId": "active"}}));

    assert!(replay.snapshot().items.iter().any(|item| item.id == id));
    assert_eq!(removal, Err(DriverError::QueuedInFlight(id.clone())));
    assert!(matches!(
        replay.driver.cancel_queued(&id),
        Err(DriverError::UnknownQueued(_))
    ));
}

#[test]
fn given_a_rejected_steer_should_leave_the_message_cancellable_before_the_fallback() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread = replay.snapshot().thread.native_session_id.unwrap();
    replay.text("first");
    let start = replay.writes.pop_front().unwrap();
    replay.feed(json!({"id": start["id"], "result": {"turn": {"id": "active"}}}));
    replay.feed(json!({"method": "turn/started", "params": {
        "threadId": thread, "turn": {"id": "active"}
    }}));
    replay.text("discard me");
    let id = replay.driver.waiting.back().unwrap().ids.message_id.clone();
    replay.apply(vec![Effect::event(Event::Queued {
        message: crate::conversation::QueuedMessage {
            sender: None,
            id: id.clone(),
            text: "discard me".into(),
            state: crate::conversation::QueueState::HandedOver,
        },
    })]);

    let effects = replay.driver.send_now(&id).unwrap();
    replay.apply(effects);
    let steer = replay.writes.pop_front().unwrap();
    assert_eq!(
        replay.driver.cancel_queued(&id),
        Err(DriverError::QueuedInFlight(id.clone()))
    );
    replay.feed(json!({"id": steer["id"], "error": {"message": "stale turn id"}}));
    assert_eq!(replay.snapshot().queued[0].id, id);
    let effects = replay.driver.cancel_queued(&id).unwrap();
    replay.apply(effects);
    replay.feed(json!({"method": "turn/completed", "params": {
        "threadId": thread, "turn": {"id": "active", "status": "completed"}
    }}));
    assert!(replay.snapshot().queued.is_empty());
    assert!(replay.writes.is_empty());
    assert!(!replay.snapshot().items.iter().any(|item| item.id == id));
}

#[test]
fn given_codex_updates_should_report_names_notices_search_plans_and_model_capabilities() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    assert!(replay.driver.set_model("not listed").is_err());
    assert!(replay.driver.set_mode("not supported").is_err());
    let thread = replay.snapshot().thread.native_session_id.unwrap();
    let effects = replay.driver.read(Read::Models, "model/list", json!({}));
    let Effect::Write(request) = effects else {
        panic!("model list request")
    };
    replay.feed(json!({"id": request["id"], "result": {"data": [
        {"id": "gpt-6.1-sol", "inputModalities": ["text", "image"]},
        {"id": "text-only", "inputModalities": ["text"]},
        {"id": "hidden", "hidden": true},
    ]}}));
    assert!(replay.driver.set_model("hidden").is_err());
    replay.text("Find a source and plan");
    assert_eq!(replay.writes.pop_front().unwrap()["method"], "turn/start");
    let updates = [
        ("thread/name/updated", json!({"threadName": "Research"})),
        (
            "account/updated",
            json!({"authMode": "chatgpt", "planType": "team", "email": "omit@example.com"}),
        ),
        (
            "account/rateLimits/updated",
            json!({"rateLimits": {
                "primary": {"usedPercent": 94, "resetsAt": 4200}, "secondary": {"usedPercent": 100, "resetsAt": 5000},
                "rateLimitReachedType": "rateLimitReached",
            }}),
        ),
        (
            "mcpServer/startupStatus/updated",
            json!({"name": "example", "status": "failed", "failureReason": "auth"}),
        ),
        ("model/rerouted", json!({"toModel": "text-only"})),
        ("warning", json!({"message": "Using fallback model"})),
        (
            "error",
            json!({"willRetry": true, "error": {"message": "Retrying in 1 second"}}),
        ),
        (
            "error",
            json!({"willRetry": false, "error": {"message": "Usage limit exceeded"}}),
        ),
        (
            "item/completed",
            json!({"item": {"id": "search", "type": "webSearch", "query": "protocol",
            "action": {"type": "openPage", "url": "https://example.com/"}}}),
        ),
        (
            "item/completed",
            json!({"item": {"id": "plan", "type": "plan", "text": "Read the source."}}),
        ),
    ];
    for (method, mut params) in updates {
        params["threadId"] = json!(thread);
        replay.feed(json!({"method": method, "params": params}));
    }
    replay.feed(json!({"method": "turn/completed", "params": {"threadId": thread, "turn": {
        "id": "active", "status": "failed", "error": {"message": "Usage limit", "codexErrorInfo": "usageLimitExceeded"}
    }}}));
    let snapshot = replay.snapshot();
    assert_eq!(snapshot.session.title.as_deref(), Some("Research"));
    assert_eq!(
        snapshot.session.account.unwrap().plan.as_deref(),
        Some("team")
    );
    assert_eq!(snapshot.session.current_model.as_deref(), Some("text-only"));
    assert!(!snapshot.capabilities.attachments);
    let limit = snapshot.session.rate_limit.unwrap();
    assert_eq!(
        (limit.status, limit.utilization, limit.resets_at_ms),
        (RateLimitStatus::Limited, Some(0.94), Some(4200000))
    );
    assert_eq!(
        snapshot.turn.unwrap().failure,
        Some(FailureKind::UsageLimit)
    );
    assert!(
        snapshot
            .session
            .mcp_servers
            .iter()
            .any(|s| s.name == "example" && s.status == McpServerStatus::NeedsAuth)
    );
    assert!(snapshot.items.iter().any(|i| matches!(&i.body,
        ItemBody::WebSearch { query, results } if query == "protocol" && results[0].url == "https://example.com/")));
    assert!(snapshot.items.iter().any(|i| matches!(&i.body,
        ItemBody::AssistantMessage { text } if text == "Read the source.")));
    for (expected, severity) in [
        ("Using fallback model", NoticeLevel::Warning),
        ("Retrying in 1 second", NoticeLevel::Warning),
        ("Usage limit exceeded", NoticeLevel::Error),
    ] {
        assert!(snapshot.items.iter().any(|i| matches!(&i.body,
            ItemBody::Notice { text, level } if text == expected && *level == severity)));
    }
    let image = UserMessage {
        attachments: vec![Attachment {
            path: "red.png".into(),
            mime: "image/png".into(),
        }],
        ..Default::default()
    };
    assert!(replay.driver.send_message(&image).is_err());
    assert!(replay.writes.is_empty());
}

#[test]
fn given_a_goal_should_use_native_thread_state_without_starting_a_model_turn() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let prior_turn = replay.snapshot().turn;
    let thread_id = replay.snapshot().thread.native_session_id.unwrap();
    for (text, method, params, result) in [
        (
            "/goal Verify the fixture",
            "thread/goal/set",
            json!({"threadId": thread_id, "objective":"Verify the fixture", "status":"active", "origin":"user"}),
            json!({"goal":{"threadId":thread_id,"objective":"Verify the fixture","status":"active"}}),
        ),
        (
            "/goal pause",
            "thread/goal/set",
            json!({"threadId": thread_id, "status":"paused", "origin":"user"}),
            json!({"goal":{"threadId":thread_id,"objective":"Verify the fixture","status":"paused"}}),
        ),
        (
            "/goal",
            "thread/goal/get",
            json!({"threadId": thread_id}),
            json!({"goal":{"threadId":thread_id,"objective":"Verify the fixture","status":"paused"}}),
        ),
        (
            "/goal clear",
            "thread/goal/clear",
            json!({"threadId": thread_id, "origin":"user"}),
            json!({"cleared":true}),
        ),
    ] {
        replay.text(text);
        let call = replay.writes.pop_front().unwrap();
        assert_eq!(call["method"], method);
        assert_eq!(call["params"], params);
        replay.feed(json!({"id":call["id"], "result":result}));
        assert!(replay.writes.is_empty());
    }
    let snapshot = replay.snapshot();
    assert_eq!(snapshot.session.goal, Some(GoalState::default()));
    assert_eq!(snapshot.turn, prior_turn);
    assert!(
        snapshot
            .session
            .commands
            .iter()
            .any(|command| command.name == "goal")
    );
}

#[test]
fn given_an_active_turn_should_refuse_to_steer_a_native_goal_as_text() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread = replay.snapshot().thread.native_session_id.unwrap();
    replay.text("first");
    let start = replay.writes.pop_front().unwrap();
    replay.feed(json!({"id": start["id"], "result": {"turn": {"id": "active"}}}));
    replay.feed(json!({"method": "turn/started", "params": {
        "threadId": thread, "turn": {"id": "active"}
    }}));
    assert!(replay.driver.can_steer(&UserMessage {
        text: "ordinary steer".into(),
        ..Default::default()
    }));
    let goal = UserMessage {
        text: " /goal Verify the fixture".into(),
        ..Default::default()
    };
    assert!(
        replay
            .driver
            .steer_prepared(
                SendIds {
                    message_id: "goal-input".into(),
                    turn_id: "reserved".into(),
                },
                &goal,
                &[],
            )
            .unwrap()
            .is_none()
    );
    replay.send(goal);
    assert!(replay.writes.is_empty());
    replay.feed(json!({"method": "turn/completed", "params": {
        "threadId": thread, "turn": {"id": "active", "status": "completed"}
    }}));
    let call = replay.writes.pop_front().unwrap();
    assert_eq!(call["method"], "thread/goal/set");
    assert_eq!(call["params"]["objective"], "Verify the fixture");
    assert!(replay.writes.is_empty());
}

#[test]
fn given_combined_instruction_advisory_should_keep_only_actionable_warnings_in_chat() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread_id = replay.snapshot().thread.native_session_id.unwrap();
    let advisory = "Combined user instructions use 40123 bytes, above the 32768-byte `project_doc_max_bytes` setting. The total includes global and thread instructions. The limit applies only to project files.";
    let truncation =
        "Project instructions in AGENTS.md were truncated at the project_doc_max_bytes limit.";
    let other_warning =
        "Combined user instructions use 40123 bytes, and context compaction is required.";
    for message in [advisory, truncation, other_warning] {
        replay.feed(json!({"method": "warning", "params": {
            "threadId": thread_id, "message": message,
        }}));
    }
    let snapshot = replay.snapshot();
    let warnings: Vec<_> = snapshot
        .items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Notice {
                level: NoticeLevel::Warning,
                text,
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(warnings, [truncation, other_warning]);
}

#[test]
fn given_log_write_advisories_should_keep_actionable_warnings_and_errors_in_chat() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let with_feedback = "Codex couldn't save diagnostic logs to its local database. Use /feedback with logs included before closing Codex, or run `codex doctor` for diagnostics.";
    let without_feedback = "Codex couldn't save diagnostic logs to its local database. Run `codex doctor` for diagnostics.";
    let actionable = format!("{without_feedback} Free up disk space before retrying.");

    for message in [with_feedback, without_feedback, actionable.as_str()] {
        replay.feed(json!({"method": "warning", "params": {"message": message}}));
    }
    replay.feed(json!({"method": "error", "params": {
        "willRetry": false, "error": {"message": without_feedback},
    }}));

    let snapshot = replay.snapshot();
    let notices: Vec<_> = snapshot
        .items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Notice { level, text } => Some((level, text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        [
            (&NoticeLevel::Warning, actionable.as_str()),
            (&NoticeLevel::Error, without_feedback),
        ]
    );
}

#[test]
fn given_a_new_choice_during_turn_start_should_apply_it_to_the_following_turn() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let thread = replay.snapshot().thread.native_session_id.unwrap();

    let effects = replay.driver.set_model("gpt-5.6-luna").unwrap();
    replay.apply(effects);
    let effects = replay.driver.set_mode("auto").unwrap();
    replay.apply(effects);
    assert_eq!(
        replay.snapshot().session.current_model.as_deref(),
        Some("gpt-5.6-luna")
    );
    assert_eq!(
        replay.snapshot().session.current_mode.as_deref(),
        Some("auto")
    );
    assert!(replay.writes.is_empty());
    replay.text("use the new settings");
    let first = replay.writes.pop_front().unwrap();
    assert_eq!(first["params"]["model"], "gpt-5.6-luna");
    assert_eq!(first["params"]["approvalPolicy"], "never");

    let effects = replay.driver.set_model("gpt-6.1-sol").unwrap();
    replay.apply(effects);
    let effects = replay.driver.set_mode("accept_edits").unwrap();
    replay.apply(effects);
    replay.text("restore the old settings");
    replay.feed(json!({"id": first["id"], "result": {"turn": {"id": "first"}}}));
    assert_eq!(
        replay.snapshot().session.current_model.as_deref(),
        Some("gpt-6.1-sol")
    );
    assert_eq!(
        replay.snapshot().session.current_mode.as_deref(),
        Some("accept_edits")
    );
    assert!(replay.writes.is_empty());
    replay.feed(json!({"method": "turn/completed", "params": {
        "threadId": thread, "turn": {"id": "first", "status": "completed"}
    }}));
    let second = replay.writes.pop_front().unwrap();
    assert_eq!(second["params"]["model"], "gpt-6.1-sol");
    assert_eq!(second["params"]["approvalPolicy"], "on-request");
    replay.feed(json!({"id": second["id"], "error": {"message": "model unavailable"}}));
    let snapshot = replay.snapshot();
    assert_eq!(
        snapshot.session.current_model.as_deref(),
        Some("gpt-5.6-luna")
    );
    assert_eq!(snapshot.session.current_mode.as_deref(), Some("auto"));
    assert!(snapshot.items.iter().any(|i| matches!(&i.body,
        ItemBody::Notice { level: NoticeLevel::Error, text } if text == "model unavailable")));
    assert!(!replay.driver.busy());
}

#[test]
fn given_configured_sandboxes_should_keep_the_outbound_policy_after_mode_changes() {
    use crate::conversation::driver::CodexSandbox;

    for (sandbox, thread_sandbox, turn_sandbox, permission, approval) in [
        (
            CodexSandbox::ReadOnly,
            "read-only",
            "readOnly",
            PermissionMode::Ask,
            "untrusted",
        ),
        (
            CodexSandbox::WorkspaceWrite,
            "workspace-write",
            "workspaceWrite",
            PermissionMode::AcceptEdits,
            "on-request",
        ),
        (
            CodexSandbox::DangerFullAccess,
            "danger-full-access",
            "dangerFullAccess",
            PermissionMode::Auto,
            "never",
        ),
    ] {
        for resume in [None, Some("saved".to_owned())] {
            let mut replay = Replay::new(permission, resume.clone());
            replay.driver.options.codex_sandbox = Some(sandbox);
            replay.writes.clear();
            replay.incoming(json!({"id": 1, "result": {}}));
            replay.assert_write(json!({"method": "initialized"}));
            let open = replay.writes.pop_front().unwrap();
            assert_eq!(
                open["method"],
                if resume.is_some() {
                    "thread/resume"
                } else {
                    "thread/start"
                }
            );
            assert_eq!(open["params"]["sandbox"], thread_sandbox);
            assert_eq!(open["params"]["approvalPolicy"], approval);

            replay.feed(json!({"id": open["id"], "result": {
                "thread": {"id": "saved"}, "approvalPolicy": approval, "sandbox": {"type": turn_sandbox},
            }}));
            replay.writes.clear();

            for (mode, expected_approval, expected_sandbox) in [
                (None, approval, turn_sandbox),
                (Some("plan"), "never", "readOnly"),
                (Some("accept_edits"), "on-request", turn_sandbox),
                (None, "on-request", turn_sandbox),
            ] {
                if let Some(mode) = mode {
                    replay.driver.set_mode(mode).unwrap();
                }
                replay.text("Check the policy");
                let turn = replay.writes.pop_front().unwrap();
                assert_eq!(turn["method"], "turn/start");
                assert_eq!(
                    turn["params"]["sandboxPolicy"],
                    json!({"type": expected_sandbox})
                );
                assert_eq!(turn["params"]["approvalPolicy"], expected_approval);
                replay.feed(json!({"id": turn["id"], "result": {"turn": {"id": "turn"}}}));
                replay.feed(json!({"method": "turn/completed", "params": {
                    "threadId": "saved", "turn": {"id": "turn", "status": "completed"},
                }}));
            }
        }
    }
}

#[test]
fn given_an_initial_plan_should_restore_codexs_native_sandbox_when_leaving_plan() {
    for (resume, native_policy) in [
        (
            None,
            json!({"type": "workspaceWrite", "excludeSlashTmp": true}),
        ),
        (
            Some("saved".to_owned()),
            json!({"type": "readOnly", "networkAccess": false}),
        ),
    ] {
        let mut replay = Replay::new(PermissionMode::Plan, resume.clone());
        replay.writes.clear();
        replay.incoming(json!({"id": 1, "result": {}}));
        replay.assert_write(json!({"method": "initialized"}));
        let probe = replay.writes.pop_front().unwrap();
        assert_eq!(probe["method"], "thread/start");
        assert_eq!(probe["params"], json!({"cwd": "/work", "ephemeral": true}));
        replay.feed(json!({"id": probe["id"], "result": {
            "thread": {"id": "probe"}, "sandbox": native_policy,
        }}));

        replay.assert_write(json!({
            "id": 3, "method": "thread/unsubscribe", "params": {"threadId": "probe"},
        }));
        let open = replay.writes.pop_front().unwrap();
        assert_eq!(
            open["method"],
            if resume.is_some() {
                "thread/resume"
            } else {
                "thread/start"
            }
        );
        assert_eq!(open["params"]["sandbox"], "read-only");
        assert_eq!(open["params"]["approvalPolicy"], "never");
        replay.feed(json!({"id": open["id"], "result": {
            "thread": {"id": "saved"}, "approvalPolicy": "never", "sandbox": {"type": "readOnly"},
        }}));
        replay.writes.clear();

        replay.driver.set_mode("accept_edits").unwrap();
        replay.text("Edit if the native sandbox allows it");
        let turn = replay.writes.pop_front().unwrap();
        assert_eq!(turn["method"], "turn/start");
        assert_eq!(turn["params"]["sandboxPolicy"], native_policy);
        assert_eq!(turn["params"]["approvalPolicy"], "on-request");
    }
}

#[test]
fn given_an_automatically_restored_plan_chat_should_recover_its_sandbox_before_leaving_plan() {
    let mut replay = Replay::new(PermissionMode::Plan, Some("saved".into()));
    replay.driver.options.restore_only = true;
    replay.writes.clear();
    replay.feed(json!({"id": 1, "result": {}}));
    replay.assert_write(json!({"method": "initialized"}));
    let resume = replay.writes.pop_front().unwrap();
    assert_eq!(resume["method"], "thread/resume");
    assert_eq!(resume["params"]["sandbox"], "read-only");
    assert!(replay.writes.is_empty());
    replay.feed(json!({"id": resume["id"], "result": {
        "thread": {"id": "saved"}, "approvalPolicy": "never", "sandbox": {"type": "readOnly"},
    }}));
    assert!(
        replay
            .writes
            .iter()
            .all(|frame| frame["method"] != "thread/start")
    );
    replay.writes.clear();

    let activation = replay.driver.activate();
    replay.apply(activation);
    let probe = replay.writes.pop_front().unwrap();
    assert_eq!(probe["method"], "thread/start");
    assert_eq!(probe["params"]["ephemeral"], true);

    replay.driver.set_mode("accept_edits").unwrap();
    replay.text("Edit in the original sandbox");
    assert!(
        replay.writes.is_empty(),
        "wait for the original policy before sending"
    );

    let sandbox = json!({"type": "workspaceWrite", "excludeSlashTmp": true});
    replay.feed(json!({"id": probe["id"], "result": {
        "thread": {"id": "probe"}, "sandbox": sandbox,
    }}));
    let unsubscribe = replay.writes.pop_front().unwrap();
    assert_eq!(unsubscribe["method"], "thread/unsubscribe");
    assert_eq!(unsubscribe["params"]["threadId"], "probe");
    let turn = replay.writes.pop_front().unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["threadId"], "saved");
    assert_eq!(turn["params"]["sandboxPolicy"], sandbox);
    assert_eq!(turn["params"]["approvalPolicy"], "on-request");
}

#[test]
fn given_a_listed_slash_skill_should_keep_literal_history_and_send_native_skill_with_context() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    replay
        .driver
        .skills
        .push(("example".into(), "/skills/example/SKILL.md".into()));
    replay.send(UserMessage {
        text: "/example hello".into(),
        sender: Some(crate::conversation::Sender {
            source: crate::conversation::SenderSource::ManagedAgent,
            id: Some("ag-sender".into()),
            name: Some("Builder".into()),
            worktree_id: None,
        }),
        ..Default::default()
    });
    let rpc = replay.writes.back().unwrap();
    assert_eq!(rpc["method"], "turn/start");
    let input = rpc["params"]["input"].as_array().unwrap();
    assert_eq!(input[0]["text"], "$example hello");
    assert_eq!(
        input[1],
        json!({"type":"skill","name":"example","path":"/skills/example/SKILL.md"})
    );
    assert!(input[2]["text"].as_str().unwrap().contains("ag-sender"));
    assert!(replay.snapshot().items.iter().any(|item| {
        matches!(&item.body, ItemBody::UserMessage { text, .. } if text == "/example hello")
            && item
                .sender
                .as_ref()
                .and_then(|sender| sender.name.as_deref())
                == Some("Builder")
    }));
}

#[test]
fn given_slash_input_before_skills_load_should_wait_and_send_only_a_discovered_native_skill() {
    for discovered in [true, false] {
        let mut replay = Replay::new(PermissionMode::AgentDefault, Some("saved".into()));
        let init = replay.writes.pop_front().unwrap();
        replay.feed(json!({"id": init["id"], "result": {}}));
        assert_eq!(replay.writes.pop_front().unwrap()["method"], "initialized");
        let resume = replay.writes.pop_front().unwrap();
        assert_eq!(resume["method"], "thread/resume");
        replay.feed(json!({"id": resume["id"], "result": {"thread": {"id": "saved"}}}));
        let skills = replay
            .writes
            .drain(..)
            .find(|frame| frame["method"] == "skills/list")
            .unwrap();
        replay.text("/example hello");
        assert!(replay.writes.is_empty());
        if discovered {
            replay.feed(json!({"id": skills["id"], "result": {
                "data": [{"cwd": "/work", "skills": [{
                    "name":"example", "path":"/skills/example/SKILL.md", "enabled":true
                }]}]
            }}));
            let turn = replay.writes.pop_front().unwrap();
            assert_eq!(turn["method"], "turn/start");
            assert_eq!(turn["params"]["threadId"], "saved");
            assert_eq!(turn["params"]["input"][0]["text"], "$example hello");
            assert_eq!(
                turn["params"]["input"][1],
                json!({
                    "type": "skill", "name": "example", "path": "/skills/example/SKILL.md"
                })
            );
        } else {
            replay.feed(json!({"id": skills["id"], "error": {"message": "skills unavailable"}}));
            let turn = replay.snapshot().turn.unwrap();
            assert_eq!(turn.status, TurnStatus::Failed);
            assert_eq!(
                turn.error.as_deref(),
                Some("/example is not available in Codex managed chat.")
            );
        }
        assert!(replay.writes.is_empty());
    }
}

#[test]
fn given_a_compact_slash_submission_should_keep_its_assigned_turn_for_the_native_result() {
    let mut replay = Replay::new(PermissionMode::AgentDefault, None);
    replay.play(STARTUP);
    let ids = SendIds {
        message_id: "compact-message".into(),
        turn_id: "compact-turn".into(),
    };
    let effects = replay
        .driver
        .send_with_ids(
            ids,
            &UserMessage {
                text: "/compact".into(),
                ..Default::default()
            },
        )
        .unwrap();
    replay.apply(effects);
    let rpc = replay.writes.back().unwrap();
    assert_eq!(rpc["method"], "thread/compact/start");
    let id = rpc["id"].clone();
    replay.feed(json!({"id":id,"error":{"message":"compaction failed"}}));
    let snapshot = replay.snapshot();
    let turn = snapshot.turn.unwrap();
    assert_eq!(turn.id, "compact-turn");
    assert_eq!(turn.status, TurnStatus::Failed);
    assert!(
        snapshot
            .items
            .iter()
            .any(|item| item.id == "compact-message")
    );
}
