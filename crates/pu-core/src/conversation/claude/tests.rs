//! The Claude driver against the live captures of CHAT-1.1
//! (`tests/fixtures/conversation/live/claude-*.ndjson`).
//!
//! Each capture replays through the driver and every frame PurePoint sends
//! must match the recorded one, in the same place (CONV-022). The recorded
//! client also made requests this driver does not make (`list_models`,
//! `mcp_status`, `get_context_usage`, …); those are skipped, and their replies
//! fed to the driver like any other frame. Where the recorded client handed a
//! message to Claude's own queue mid-turn, PurePoint holds it instead
//! (CONV-007): the replay expects the same message once the turn ends.

use std::collections::VecDeque;
use std::io::Write;

use serde_json::{Value, json};
use tempfile::NamedTempFile;

use super::*;
use crate::conversation::{Attachment, Conversation, Mention, Snapshot};

const STARTUP: &str =
    include_str!("../../../tests/fixtures/conversation/live/claude-startup.ndjson");
const COMMANDS: &str =
    include_str!("../../../tests/fixtures/conversation/live/claude-commands.ndjson");
const TOOLS: &str = include_str!("../../../tests/fixtures/conversation/live/claude-tools.ndjson");
const PERMISSIONS: &str =
    include_str!("../../../tests/fixtures/conversation/live/claude-permissions.ndjson");
const CONTROLS: &str =
    include_str!("../../../tests/fixtures/conversation/live/claude-controls.ndjson");
const STEER: &str = include_str!("../../../tests/fixtures/conversation/live/claude-steer.ndjson");

fn options() -> OpenOptions {
    OpenOptions {
        cwd: "/work".into(),
        ..OpenOptions::default()
    }
}

fn lines(fixture: &str) -> Vec<Value> {
    fixture
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("fixture line is JSON"))
        .collect()
}

/// The frame on a 1-based line of a capture, as the findings cite it.
fn frame(fixture: &str, line: usize) -> Value {
    lines(fixture)[line - 1]["frame"].clone()
}

fn ids(n: &str) -> SendIds {
    SendIds {
        message_id: format!("user-{n}"),
        turn_id: format!("turn-{n}"),
    }
}

struct Live {
    driver: ClaudeDriver,
    conversation: Conversation,
    events: Vec<Event>,
    steering: Vec<super::super::SteerOutcome>,
    writes: Vec<Value>,
    /// Frames written and not yet matched to a recorded one.
    unmatched: VecDeque<Value>,
    /// Frames the driver must still write: messages it holds until the turn
    /// ends where the recorded client handed them over at once.
    deferred: Vec<Value>,
    consuming_result: bool,
    /// Messages the driver holds where the recorded client handed them over.
    held: Vec<(String, Value)>,
    script: VecDeque<Value>,
    sends: usize,
    now_ms: i64,
}

impl Live {
    fn new(fixture: &str) -> Self {
        let mut driver = ClaudeDriver::new(options());
        let thread = Thread {
            agent_version: None,
            driver: DriverKind::Claude,
            native_session_id: None,
            model: None,
        };
        let conversation = Conversation::new("ag-live", thread, driver.capabilities());
        let started = driver.start();
        let mut live = Self {
            driver,
            conversation,
            events: Vec::new(),
            steering: Vec::new(),
            writes: Vec::new(),
            unmatched: VecDeque::new(),
            deferred: Vec::new(),
            consuming_result: false,
            held: Vec::new(),
            script: lines(fixture).into(),
            sends: 0,
            now_ms: 1_000,
        };
        live.absorb(started);
        live
    }

    fn absorb(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Steer { outcome, .. } => self.steering.push(outcome),
                Effect::NativeInboxAccepted { .. }
                | Effect::ControlComplete { .. }
                | Effect::NativeSessions { .. }
                | Effect::NativeGoalRead { .. }
                | Effect::NativeHistory { .. } => {}
                Effect::Write(frame) => {
                    self.writes.push(frame.clone());
                    if let Some(at) = self.deferred.iter().position(|d| *d == frame) {
                        assert!(
                            self.consuming_result,
                            "held message sent before the turn ended"
                        );
                        assert_eq!(at, 0, "held messages were sent out of order");
                        self.deferred.remove(at);
                    } else {
                        self.unmatched.push_back(frame);
                    }
                }
                Effect::Event(event) => {
                    self.now_ms += 10;
                    self.conversation.apply(&event, self.now_ms);
                    self.events.push(*event);
                }
            }
        }
    }

    /// The recorded frame the client sent right after the current call.
    fn next_out(&self) -> Option<Value> {
        self.script
            .front()
            .filter(|l| l["dir"] == "out")
            .map(|l| l["frame"].clone())
    }

    fn drop_next_out(&mut self) {
        while self.script.front().is_some_and(|l| l["dir"] == "out") {
            self.script.pop_front();
        }
    }

    fn send(&mut self, text: &str) {
        self.sends += 1;
        let out = self.next_out().unwrap_or(Value::Null);
        let uuid = out["uuid"].as_str().map(str::to_owned);
        let ids = SendIds {
            message_id: uuid
                .clone()
                .unwrap_or_else(|| format!("user-{}", self.sends)),
            turn_id: format!("turn-{}", self.sends),
        };
        if text == COMPACT {
            let effects = self.driver.compact().expect("compact accepted");
            self.absorb(effects);
            return;
        }
        let (images, prepared): (Vec<Attachment>, Vec<PreparedAttachment>) =
            out["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "image")
                .map(|b| {
                    let bytes = decode64(b["source"]["data"].as_str().unwrap());
                    let attachment = Attachment {
                        path: "fixture.png".into(),
                        mime: b["source"]["media_type"].as_str().unwrap().to_owned(),
                    };
                    (attachment, PreparedAttachment::Bytes(bytes.into()))
                })
                .unzip();
        let message = UserMessage {
            sender: None,
            text: text.to_owned(),
            attachments: images,
            mentions: Vec::new(),
        };
        if out["priority"] == "now" {
            let effects = self
                .driver
                .steer_prepared(ids, &message, &prepared)
                .unwrap()
                .expect("the recorded turn is steerable");
            self.absorb(effects);
            return;
        }
        let effects = self
            .driver
            .send_message_with_ids(ids.clone(), &message, &prepared)
            .expect("send accepted");
        self.absorb(effects);
        if let Some(uuid) = uuid {
            // Handed to Claude's queue by the recorded client; held here.
            self.drop_next_out();
            let mut later = out.clone();
            later.as_object_mut().unwrap().remove("uuid");
            self.deferred.push(later.clone());
            self.held.push((uuid, later));
        }
    }

    /// Play one recorded line. False when the recording is over.
    fn step(&mut self) -> bool {
        let Some(line) = self.script.pop_front() else {
            return false;
        };
        if let Some(call) = line["call"].as_str() {
            let out = self.next_out().unwrap_or(Value::Null);
            let effects = match call {
                "send" => {
                    self.send(line["text"].as_str().expect("text to send"));
                    return true;
                }
                "set_model" => self
                    .driver
                    .set_model(out["request"]["model"].as_str().unwrap())
                    .unwrap(),
                "set_permission_mode" => self
                    .driver
                    .set_mode(out["request"]["mode"].as_str().unwrap())
                    .unwrap(),
                "cancel_async_message" => {
                    let uuid = out["request"]["message_uuid"].as_str().unwrap().to_owned();
                    let effects = self.driver.cancel_queued(&uuid).unwrap();
                    if let Some(at) = self.held.iter().position(|(h, _)| *h == uuid) {
                        // Still held: dropped here, never sent, nothing to ask.
                        let (_, later) = self.held.remove(at);
                        self.deferred.retain(|d| *d != later);
                        self.drop_next_out();
                    }
                    effects
                }
                "respond" => {
                    let request = self.conversation.snapshot().requests[0].id.clone();
                    let decision = Decision {
                        option_id: line["decision"].as_str().map(str::to_owned),
                        ..Default::default()
                    };
                    self.driver.respond(&request, &decision).unwrap()
                }
                "interrupt" => self.driver.interrupt(),
                // Requests the recorded client made and this driver does not.
                "mcp_status" | "list_models" | "file_suggestions" | "get_context_usage"
                | "get_session_cost" => {
                    self.drop_next_out();
                    Vec::new()
                }
                other => panic!("unknown captured client call: {other}"),
            };
            self.absorb(effects);
        } else if line["dir"] == "out" {
            let written = self.unmatched.pop_front().unwrap_or_else(|| {
                panic!(
                    "the recorded client sent a frame here and the driver sent none: {}",
                    line["frame"]
                )
            });
            assert_eq!(
                written, line["frame"],
                "the driver sent a different frame than the recorded client"
            );
        } else {
            self.consuming_result = line["frame"]["type"] == "result";
            let effects = self.driver.handle(&line["frame"]);
            self.absorb(effects);
            self.consuming_result = false;
        }
        true
    }

    fn play(mut self) -> Self {
        while self.step() {}
        assert!(
            self.unmatched.is_empty(),
            "the driver sent frames the recorded client did not: {:?}",
            self.unmatched
        );
        assert!(
            self.deferred.is_empty(),
            "held messages were never sent: {:?}",
            self.deferred
        );
        self
    }

    fn snapshot(&self) -> &Snapshot {
        self.conversation.snapshot()
    }

    fn texts(&self) -> Vec<&str> {
        self.snapshot()
            .items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::AssistantMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn turn_ends(&self) -> Vec<(&str, TurnStatus)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::TurnEnded {
                    turn_id, status, ..
                } => Some((turn_id.as_str(), *status)),
                _ => None,
            })
            .collect()
    }
}

fn write_temp(bytes: &[u8], ext: &str) -> NamedTempFile {
    let mut file = tempfile::Builder::new()
        .suffix(&format!(".{ext}"))
        .tempfile()
        .unwrap();
    file.write_all(bytes).unwrap();
    file
}

fn decode64(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let clean: Vec<u8> = text.bytes().filter(|&c| c != b'=').collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &c)| n | (u32::from(value(c)) << (18 - 6 * i)));
        for i in 0..chunk.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

fn writes(effects: &[Effect]) -> Vec<&Value> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn session_updates(events: &[Event]) -> Vec<&SessionInfoUpdate> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::SessionInfo { session } => Some(session.as_ref()),
            _ => None,
        })
        .collect()
}

fn effect_events(effects: Vec<Effect>) -> Vec<Event> {
    effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Event(event) => Some(*event),
            _ => None,
        })
        .collect()
}

/// A driver mid-turn: started, initialized and given one message.
fn running() -> ClaudeDriver {
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    driver.handle(&frame(STEER, 10));
    driver.send(ids("1"), "first").unwrap();
    driver.handle(&frame(STEER, 13));
    driver.handle(&frame(STEER, 15));
    driver
}

// ----- Capabilities

#[test]
fn given_claude_should_report_every_control_it_was_proven_to_take() {
    // given
    let driver = ClaudeDriver::new(options());

    // when
    let caps = driver.capabilities();

    // then
    assert!(caps.set_model && caps.set_mode && caps.attachments);
    assert!(
        !caps.steer,
        "Send now requires the installed agent's handshake"
    );
    assert!(caps.compact && caps.cost);
    assert!(caps.streaming && caps.interrupt && caps.approvals && caps.questions && caps.resume);
}

#[test]
fn given_a_claude_init_without_both_queue_capabilities_should_refuse_send_now() {
    for advertised in [
        Value::Null,
        json!([]),
        json!(["interrupt_send_now_v1"]),
        json!(["interrupt_cancel_queued_v1"]),
    ] {
        let mut driver = ClaudeDriver::new(options());
        driver.send(ids("1"), "first").unwrap();
        let mut init = frame(STEER, 13);
        init["capabilities"] = advertised.clone();
        let events = effect_events(driver.handle(&init));
        driver.send(ids("2"), "later").unwrap();

        assert!(
            matches!(driver.send_now("user-2"), Err(DriverError::Unsupported(_))),
            "{advertised}"
        );
        assert!(!driver.capabilities().steer, "{advertised}");
        assert!(events.iter().all(|event| !matches!(
            event,
            Event::Capabilities { capabilities } if capabilities.steer
        )));
        assert!(writes(&driver.cancel_queued("user-2").unwrap()).is_empty());
    }
}

#[test]
fn given_both_claude_queue_capabilities_should_publish_steer_until_lost() {
    let mut live = Live::new(STEER);
    assert!(!live.snapshot().capabilities.steer);
    let mut init = frame(STEER, 13);
    let effects = live.driver.handle(&init);
    live.absorb(effects);
    assert!(live.snapshot().capabilities.steer);
    let repeated = effect_events(live.driver.handle(&init));
    assert!(
        !repeated
            .iter()
            .any(|event| matches!(event, Event::Capabilities { .. }))
    );

    init["capabilities"] = json!(["interrupt_send_now_v1"]);
    let effects = live.driver.handle(&init);
    live.absorb(effects);
    assert!(!live.snapshot().capabilities.steer);
}

#[test]
fn given_an_active_claude_turn_should_keep_goal_commands_on_validated_dispatch() {
    let mut driver = running();
    assert!(driver.can_steer(&UserMessage {
        text: "ordinary message".into(),
        ..Default::default()
    }));
    let goal = UserMessage {
        text: " /goal pause".into(),
        ..Default::default()
    };
    assert!(
        driver
            .steer_prepared(ids("2"), &goal, &[])
            .unwrap()
            .is_none()
    );
}

#[test]
fn given_a_handed_over_message_should_refuse_native_cancellation_when_support_is_lost() {
    let mut driver = running();
    driver.send(ids("2"), "later").unwrap();
    driver.send_now("user-2").unwrap();
    let mut init = frame(STEER, 13);
    init["capabilities"] = json!(["interrupt_send_now_v1"]);
    driver.handle(&init);

    assert!(matches!(
        driver.cancel_queued("user-2"),
        Err(DriverError::Unsupported(_))
    ));
}

#[test]
fn given_claude_exits_should_withdraw_its_negotiated_steer_capability() {
    let mut driver = running();
    let events = effect_events(driver.closed(Some(0)));

    assert!(!driver.capabilities().steer);
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Capabilities { capabilities } if !capabilities.steer
    )));
}

// ----- Session info

#[test]
fn given_the_startup_capture_should_send_what_the_client_sent_and_hold_the_whole_session_info() {
    // when
    let live = Live::new(STARTUP).play();

    // then
    let session = &live.snapshot().session;
    let command = |name: &str| {
        session
            .commands
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("/{name} is listed"))
    };
    assert_eq!(command("shout").kind, CommandKind::Skill);
    assert_eq!(command("review").kind, CommandKind::Skill);
    assert_eq!(command("hello").kind, CommandKind::Command);
    assert_eq!(command("hello").argument_hint.as_deref(), Some("<name>"));
    assert_eq!(
        command("hello").description,
        "Say hello to someone (project)"
    );
    assert_eq!(command("compact").kind, CommandKind::Command);
    assert_eq!(command("context").kind, CommandKind::Command);
    assert_eq!(command("cost").kind, CommandKind::Command);
    assert_eq!(command("Explore").kind, CommandKind::Agent);
    assert_eq!(command("aidd-churn").kind, CommandKind::Skill);
    assert_eq!(command("shout").argument_hint, None);

    let haiku = session.models.iter().find(|m| m.id == "haiku").unwrap();
    assert_eq!(haiku.label, "Haiku 5.5");
    assert_eq!(session.current_model.as_deref(), Some("haiku"));

    let account = session.account.as_ref().unwrap();
    assert_eq!(account.plan.as_deref(), Some("Claude Ultra"));
    assert!(!account.label.contains('@'), "never the email");

    assert_eq!(session.current_mode.as_deref(), Some("auto"));
    let modes: Vec<(&str, &str)> = session
        .modes
        .iter()
        .map(|m| (m.id.as_str(), m.label.as_str()))
        .collect();
    assert_eq!(
        modes,
        [
            ("default", "Ask first"),
            ("acceptEdits", "Accept edits"),
            ("plan", "Plan"),
            ("auto", "Auto"),
        ]
    );

    assert_eq!(
        session.mcp_servers,
        [
            McpServer {
                name: "plugin:vercel:vercel".into(),
                status: McpServerStatus::NeedsAuth,
            },
            McpServer {
                name: "plugin:sentry:sentry".into(),
                status: McpServerStatus::Pending,
            },
        ]
    );

    assert_eq!(
        session.rate_limit,
        Some(RateLimit {
            status: RateLimitStatus::Warning,
            utilization: Some(0.93),
            resets_at_ms: Some(1_796_605_200_000),
        })
    );

    let usage = session.usage.as_ref().unwrap();
    assert_eq!(
        usage.cost,
        Some(Cost {
            amount: 0.0038482,
            currency: "USD".into()
        })
    );
    assert_eq!(usage.context_window, Some(1_000_000));
    // The last call's input, cache reads and writes, and output.
    assert_eq!(usage.context_used, 2 + 13_500 + 18_555 + 4);
    assert_eq!(
        usage.last,
        Some(TokenCounts {
            input_tokens: 2,
            output_tokens: 4,
            cache_read_tokens: 13_500,
            cache_write_tokens: 18_555,
            reasoning_tokens: 0,
        })
    );
    assert_eq!(usage.total.unwrap().cache_write_tokens, 18_555);
    let turn = live.snapshot().turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.usage.as_ref().unwrap().total.unwrap().output_tokens, 4);
    assert_eq!(live.texts(), ["ready"]);
}

#[test]
fn given_the_initialize_reply_should_hold_session_info_before_any_message() {
    // given
    let mut driver = ClaudeDriver::new(options());
    driver.start();

    // when
    let events = effect_events(driver.handle(&frame(STARTUP, 10)));

    // then
    let updates = session_updates(&events);
    assert_eq!(updates.len(), 1);
    let update = updates[0];
    assert!(update.commands.as_ref().is_some_and(|c| c.len() > 5));
    assert!(update.models.as_ref().is_some_and(|m| m.len() >= 5));
    assert_eq!(update.current_mode.as_deref(), Some("auto"));
    assert_eq!(update.account.as_ref().unwrap().label, "Claude Ultra");
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("example.com"),
        "the account's email is never kept"
    );
}

#[test]
fn given_system_init_on_every_turn_should_merge_it_and_not_repeat_what_did_not_change() {
    // when
    let live = Live::new(CONTROLS).play();

    // then: the commands once from initialize, once with init's skills.
    let updates = session_updates(&live.events);
    let with_commands = updates.iter().filter(|u| u.commands.is_some()).count();
    assert_eq!(with_commands, 2);
    let with_mcp = updates.iter().filter(|u| u.mcp_servers.is_some()).count();
    let inits = lines(CONTROLS)
        .iter()
        .filter(|l| l["frame"]["subtype"] == "init")
        .count();
    assert!(with_mcp < inits, "{with_mcp} MCP updates for {inits} inits");
}

#[test]
fn given_a_partial_usage_delta_should_keep_the_call_input_and_update_output() {
    let mut driver = running();
    let frames = lines(TOOLS);
    let start = frames
        .iter()
        .find(|line| line["frame"]["event"]["type"] == "message_start")
        .unwrap();
    driver.handle(&start["frame"]);
    let mut delta = frames
        .iter()
        .find(|line| line["frame"]["event"]["type"] == "message_delta")
        .unwrap()["frame"]
        .clone();
    delta["event"]["usage"] = json!({"output_tokens": 368});

    let events = effect_events(driver.handle(&delta));

    let usage = session_updates(&events)[0].usage.as_ref().unwrap();
    assert_eq!(usage.last.unwrap().input_tokens, 2);
    assert_eq!(usage.context_used, 2 + 16_561 + 15_473 + 368);
}

// ----- Controls

#[test]
fn given_the_controls_capture_should_send_its_model_mode_and_compact_requests_exactly() {
    // when
    let live = Live::new(CONTROLS).play();

    // then
    let s = live.snapshot();
    assert_eq!(s.session.current_model.as_deref(), Some("haiku"));
    assert_eq!(s.session.current_mode.as_deref(), Some("default"));
    let texts = live.texts();
    assert!(texts.contains(&"Sonnet 5.5"), "the turn on the new model");
    assert!(texts.iter().any(|t| t.ends_with("BANANA")), "{texts:?}");
    assert_eq!(texts.last(), Some(&"after"));
    assert!(
        live.writes
            .iter()
            .all(|w| !w.to_string().contains("CANCELLED")),
        "a message removed while held is never sent"
    );
    let cancelled = s.items.iter().find(
        |i| matches!(&i.body, ItemBody::UserMessage { text, .. } if text == "Say the word CANCELLED."),
    );
    assert_eq!(cancelled.unwrap().status, ItemStatus::Cancelled);
    assert!(
        live.turn_ends()
            .iter()
            .all(|(_, s)| *s == TurnStatus::Completed)
    );
    assert!(s.queued.is_empty());
}

#[test]
fn given_a_model_change_should_show_it_only_once_claude_confirms_it() {
    // given
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    driver.handle(&frame(CONTROLS, 10));
    driver.handle(&frame(CONTROLS, 13));

    // when
    let asked = driver.set_model("sonnet").unwrap();
    let echoed = effect_events(driver.handle(&frame(CONTROLS, 26)));
    let confirmed = effect_events(driver.handle(&frame(CONTROLS, 27)));

    // then
    assert_eq!(
        writes(&asked),
        [&json!({
            "type": "control_request",
            "request_id": "pu-set_model-1",
            "request": {"subtype": "set_model", "model": "sonnet"},
        })]
    );
    assert!(asked.iter().all(|e| matches!(e, Effect::Write(_))));
    assert!(
        echoed.is_empty(),
        "the local echo outside a turn shows nothing"
    );
    let update = session_updates(&confirmed);
    assert_eq!(update[0].current_model.as_deref(), Some("sonnet"));
}

#[test]
fn given_native_goal_discovery_should_use_the_structured_local_command_and_goal_frames() {
    let mut driver = ClaudeDriver::new(options());
    let message = UserMessage {
        text: "/goal Finish the fixture".into(),
        ..Default::default()
    };
    let held = driver.send_message(&message, &[]).unwrap();
    assert!(writes(&held).is_empty());
    let ready = driver.handle(&json!({"type":"control_response","response":{
        "request_id":"pu-init","subtype":"success","response":{
            "commands":[{"name":"goal","builtin":true}],
        },
    }}));
    assert_eq!(
        writes(&ready)[0]["message"]["content"][0]["text"],
        message.text
    );
    let active = effect_events(
        driver.handle(&json!({"type":"active_goal","value":{"condition":"Finish the fixture"}})),
    );
    assert_eq!(
        session_updates(&active)[0]
            .goal
            .as_ref()
            .unwrap()
            .current
            .as_ref()
            .unwrap()
            .objective,
        "Finish the fixture"
    );
    let cleared = effect_events(driver.handle(&json!({"type":"active_goal","value":null})));
    assert_eq!(
        session_updates(&cleared)[0].goal,
        Some(crate::conversation::GoalState::default())
    );
}

#[test]
fn given_an_unconfirmed_alias_should_keep_the_current_model_even_if_both_resolve_the_same() {
    let mut driver = ClaudeDriver::new(OpenOptions {
        model: Some("opus".into()),
        ..options()
    });
    driver.handle(&frame(STARTUP, 10));
    let mut init = frame(STARTUP, 22);
    init["model"] = json!("claude-opus-5-5");
    driver.handle(&init);

    driver.set_model("default").unwrap();
    let events = effect_events(driver.handle(&init));

    assert!(
        session_updates(&events)
            .iter()
            .all(|u| u.current_model.is_none())
    );
    assert_eq!(driver.session.current_model.as_deref(), Some("opus"));
}

#[test]
fn given_a_mode_change_should_send_set_permission_mode_and_show_the_confirmed_mode() {
    // given
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    driver.handle(&frame(CONTROLS, 10));

    // when
    let asked = driver.set_mode("acceptEdits").unwrap();
    let mut confirm = frame(CONTROLS, 47);
    confirm["response"]["request_id"] = json!("pu-set_permission_mode-1");
    let confirmed = effect_events(driver.handle(&confirm));

    // then
    assert_eq!(
        writes(&asked)[0]["request"],
        json!({"subtype": "set_permission_mode", "mode": "acceptEdits"})
    );
    assert_eq!(
        session_updates(&confirmed)[0].current_mode.as_deref(),
        Some("acceptEdits")
    );
}

#[test]
fn given_a_compact_request_should_send_claudes_own_command_as_a_turn_and_show_a_divider() {
    // given
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    driver.handle(&frame(CONTROLS, 10));

    // when
    let effects = driver.compact().unwrap();

    // then
    assert_eq!(
        writes(&effects),
        [
            &json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "/compact"}]}})
        ]
    );
    let events = effect_events(effects);
    assert!(matches!(&events[0], Event::TurnStarted { .. }));
    assert!(
        !events.iter().any(|e| matches!(e, Event::Item { .. })),
        "no message bubble for a compaction"
    );

    // when: the capture's compaction
    let mut shown = Vec::new();
    for line in 205..=219 {
        shown.extend(effect_events(driver.handle(&frame(CONTROLS, line))));
    }

    // then
    let compaction = shown
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Item { item } if matches!(item.body, ItemBody::Compaction { .. }) => Some(item),
            _ => None,
        })
        .unwrap();
    assert!(matches!(
        &compaction.body,
        ItemBody::Compaction { summary: Some(s) } if s.starts_with("This session is being continued")
    ));
    let usage = session_updates(&shown)
        .iter()
        .rev()
        .find_map(|u| u.usage.clone())
        .unwrap();
    assert_eq!(usage.context_used, 13_557, "post_tokens of the boundary");
    assert!(matches!(
        shown.last(),
        Some(Event::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
    assert!(!driver.busy());
}

#[test]
fn given_a_compact_while_a_turn_runs_should_hold_it_until_the_turn_ends() {
    // given
    let mut driver = running();

    // when
    let now = driver.compact().unwrap();
    let ended = driver.handle(&frame(STEER, 35));

    // then
    assert!(writes(&now).is_empty());
    assert_eq!(
        writes(&ended)[0]["message"]["content"][0]["text"],
        "/compact"
    );
}

// ----- Queue: send now and remove

#[test]
fn given_the_steer_capture_should_send_the_queued_message_now_and_run_it_as_the_next_turn() {
    // when
    let live = Live::new(STEER).play();

    // then
    let uuid = "8bb21902-3578-46e8-b5bf-b27845fdd4b1";
    assert_eq!(
        live.steering,
        [super::super::SteerOutcome::InterruptedAndSentNext]
    );
    assert_eq!(
        live.turn_ends(),
        [
            ("turn-1", TurnStatus::Interrupted),
            ("turn-2", TurnStatus::Completed)
        ]
    );
    let s = live.snapshot();
    assert!(s.queued.is_empty());
    assert!(
        live.texts()
            .last()
            .unwrap()
            .contains("`first`, `second`, and `third`")
    );
    let user = s.items.iter().find(|i| i.id == uuid).unwrap();
    assert_eq!(user.turn_id.as_deref(), Some("turn-2"));
}

#[test]
fn given_a_handed_over_message_removed_should_ask_claude_to_cancel_it_and_drop_it_when_claude_does()
{
    // given
    let mut driver = running();
    let uuid = "415ffc96-01b3-46b1-a5ab-25d303ece302";
    driver
        .send(
            SendIds {
                message_id: uuid.into(),
                turn_id: "turn-2".into(),
            },
            "Say the word CANCELLED.",
        )
        .unwrap();
    driver.send_now(uuid).unwrap();

    // when
    let asked = driver.cancel_queued(uuid).unwrap();
    let mut shown = Vec::new();
    for line in [182, 183, 184] {
        shown.extend(effect_events(driver.handle(&frame(CONTROLS, line))));
    }

    // then
    assert_eq!(
        writes(&asked),
        [&json!({
            "type": "control_request",
            "request_id": "pu-cancel_async_message-1",
            "request": {"subtype": "cancel_async_message", "message_uuid": uuid},
        })]
    );
    assert!(matches!(&shown[0], Event::Unqueued { id } if id == uuid));
    assert!(
        matches!(&shown[1], Event::Item { item } if item.id == uuid && item.status == ItemStatus::Cancelled)
    );
    let ended = driver.handle(&frame(STEER, 35));
    assert!(writes(&ended).is_empty(), "never sent");
    assert!(!driver.busy());
}

#[test]
fn given_a_held_message_removed_should_never_send_it_and_ask_nothing_of_claude() {
    // given
    let mut driver = running();
    driver.send(ids("2"), "later").unwrap();

    // when
    let removed = driver.cancel_queued("user-2").unwrap();
    let ended = driver.handle(&frame(STEER, 35));

    // then
    assert!(writes(&removed).is_empty());
    assert!(matches!(
        &removed[0],
        Effect::Event(event) if matches!(event.as_ref(), Event::Unqueued { id } if id == "user-2")
    ));
    assert!(matches!(
        &removed[1],
        Effect::Event(event) if matches!(event.as_ref(), Event::Item { item } if item.status == ItemStatus::Cancelled)
    ));
    assert!(writes(&ended).is_empty());
    assert!(!driver.busy());
}

#[test]
fn given_a_message_waiting_for_claudes_next_turn_should_send_now_with_priority() {
    let mut driver = running();
    driver.send(ids("2"), "two").unwrap();
    driver.send(ids("3"), "three").unwrap();
    driver.send_now("user-2").unwrap();
    driver.handle(&frame(STEER, 35));

    let sent = driver.send_now("user-3").unwrap();

    let requests = writes(&sent);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["uuid"], "user-3");
    assert_eq!(requests[0]["priority"], "now");
}

#[test]
fn given_send_now_for_an_unknown_message_should_refuse_it_and_send_nothing() {
    // given
    let mut driver = running();

    // when
    let now = driver.send_now("nope");
    let removed = driver.cancel_queued("nope");

    // then
    assert!(now.is_err());
    assert!(removed.is_err());
}

#[test]
fn given_a_message_sent_now_should_hold_back_others_until_it_has_run() {
    // given
    let mut driver = running();
    driver.send(ids("2"), "steered").unwrap();
    driver.send(ids("3"), "after").unwrap();
    driver.send_now("user-2").unwrap();

    // when: the running turn ends before Claude starts the steered message
    let ended = driver.handle(&frame(STEER, 35));
    let mut started = frame(STEER, 36);
    started["command_uuid"] = json!("user-2");
    let begun = effect_events(driver.handle(&started));

    // then
    assert!(writes(&ended).is_empty(), "the held one waits its turn");
    assert!(begun.contains(&Event::TurnStarted {
        started_at_ms: None,
        turn_id: "turn-2".into()
    }));
    assert!(driver.busy());
}

fn follow_up_init(version: &str) -> Value {
    json!({
        "type": "system", "subtype": "init", "claude_code_version": version,
        "capabilities": ["msg_lifecycle_v1", "interrupt_send_now_v1", "interrupt_cancel_queued_v1"]
    })
}

fn follow_up_lifecycle(id: &str, state: &str) -> Value {
    json!({"type": "command_lifecycle", "command_uuid": id, "state": state})
}

#[test]
fn given_a_verified_claude_tool_boundary_should_consume_a_batch_in_the_running_turn() {
    use crate::conversation::SteerOutcome;
    // given
    let mut driver = running();
    driver.handle(&follow_up_init("2.1.335"));
    let message = UserMessage {
        text: "guide the work".into(),
        ..Default::default()
    };
    let first = driver
        .follow_up_prepared(ids("2"), &message, &[])
        .unwrap()
        .unwrap();
    assert_eq!(writes(&first)[0]["priority"], "next");
    assert_eq!(writes(&first)[0]["uuid"], "user-2");
    assert!(!driver.can_follow_up(&message));
    driver.handle(&follow_up_lifecycle("user-2", "queued"));
    let second = driver
        .follow_up_prepared(ids("3"), &message, &[])
        .unwrap()
        .unwrap();
    assert_eq!(writes(&second)[0]["priority"], "next");
    driver.handle(&follow_up_lifecycle("user-3", "queued"));

    // when
    let effects: Vec<_> = ["user-2", "user-3"]
        .into_iter()
        .flat_map(|id| driver.handle(&follow_up_lifecycle(id, "started")))
        .collect();

    // then
    let receipts: Vec<_> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Steer {
                message_id,
                outcome,
                fallback,
            } => Some((message_id.as_str(), *outcome, *fallback)),
            _ => None,
        })
        .collect();
    assert_eq!(
        receipts,
        [
            ("user-2", SteerOutcome::JoinedRunningTurn, false),
            ("user-3", SteerOutcome::JoinedRunningTurn, false)
        ]
    );
    let events = effect_events(effects);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::TurnStarted { .. }))
    );
    assert!(
        events
            .iter()
            .filter_map(|event| match event {
                Event::Item { item } => Some(item.turn_id.as_deref()),
                _ => None,
            })
            .eq([Some("turn-1"), Some("turn-1")])
    );
}

#[test]
fn given_no_claude_tool_boundary_should_report_one_native_next_turn_for_multiple_inputs() {
    use crate::conversation::SteerOutcome;
    // given
    let mut driver = running();
    driver.handle(&follow_up_init("2.1.335"));
    let message = UserMessage {
        text: "after the reply".into(),
        ..Default::default()
    };
    for n in ["2", "3"] {
        let ids = ids(n);
        driver
            .follow_up_prepared(ids.clone(), &message, &[])
            .unwrap()
            .unwrap();
        driver.handle(&follow_up_lifecycle(&ids.message_id, "queued"));
    }

    // when
    let ended = effect_events(driver.handle(&json!({
        "type": "result", "subtype": "success", "stop_reason": "end_turn", "queued_turn_count": 0
    })));
    let effects: Vec<_> = ["user-2", "user-3"]
        .into_iter()
        .flat_map(|id| driver.handle(&follow_up_lifecycle(id, "started")))
        .collect();

    // then
    assert!(ended.iter().any(|event| matches!(event, Event::TurnEnded {
        turn_id, status: TurnStatus::Completed, ..
    } if turn_id == "turn-1")));
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(
                effect,
                Effect::Steer {
                    outcome: SteerOutcome::QueuedForNextTurn,
                    fallback: false,
                    ..
                }
            ))
            .count(),
        2
    );
    let events = effect_events(effects);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::TurnStarted { .. }))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .filter_map(|event| match event {
                Event::Item { item } => Some(item.turn_id.as_deref()),
                _ => None,
            })
            .eq([Some("turn-2"), Some("turn-2")])
    );
    driver.handle(&json!({"type":"result", "subtype":"success", "stop_reason":"end_turn"}));
    assert!(
        driver
            .follow_up_prepared(ids("4"), &message, &[])
            .unwrap()
            .is_none()
    );
}

#[test]
fn given_claude_follow_up_cancellation_should_wait_for_the_native_uuid_receipt() {
    // given
    let mut driver = running();
    driver.handle(&follow_up_init("2.1.335"));
    let message = UserMessage {
        text: "remove this".into(),
        ..Default::default()
    };
    driver
        .follow_up_prepared(ids("2"), &message, &[])
        .unwrap()
        .unwrap();
    driver.handle(&follow_up_lifecycle("user-2", "queued"));

    // when
    let cancellation = driver.cancel_queued("user-2").unwrap();
    assert_eq!(
        writes(&cancellation)[0]["request"]["message_uuid"],
        "user-2"
    );
    assert!(!driver.can_follow_up(&message));
    let events = effect_events(driver.handle(&follow_up_lifecycle("user-2", "cancelled")));

    // then
    assert!(events.contains(&Event::Unqueued {
        id: "user-2".into()
    }));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Item { item }
        if item.id == "user-2" && item.status == ItemStatus::Cancelled))
    );
    assert!(driver.can_follow_up(&message));
    assert_eq!(driver.turn().as_deref(), Some("turn-1"));
}

#[test]
fn given_an_unverified_claude_version_should_keep_follow_up_disabled_and_send_now_available() {
    // given
    let mut driver = running();
    driver.handle(&follow_up_init("2.1.336"));
    let message = UserMessage {
        text: "follow up".into(),
        ..Default::default()
    };

    // when
    let follow_up = driver.follow_up_prepared(ids("2"), &message, &[]).unwrap();
    let explicit = driver
        .steer_prepared(ids("2"), &message, &[])
        .unwrap()
        .unwrap();

    // then
    assert!(!driver.capabilities().native_follow_up);
    assert!(follow_up.is_none());
    assert_eq!(writes(&explicit)[0]["priority"], "now");
}

// ----- Messages: images and mentions

#[test]
fn given_the_commands_capture_should_send_its_image_block_and_show_local_command_output() {
    // when
    let live = Live::new(COMMANDS).play();

    // then
    let texts = live.texts();
    assert!(texts.contains(&"Hello, Ada!"));
    assert!(texts.contains(&"MAKE IT LOUD!!!"));
    assert!(
        texts.iter().any(|t| t.starts_with("## Context Usage")),
        "/context"
    );
    assert!(
        texts.iter().any(|t| t.contains("using your subscription")),
        "/cost"
    );
    assert!(texts.contains(&"Lighthouse demo"), "@README.md");
    assert_eq!(texts.last(), Some(&"Red"));
}

#[test]
fn given_mentions_should_add_each_as_an_at_path_unless_the_text_already_names_it() {
    // given
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    let message = UserMessage {
        sender: None,
        text: "What is the title line of @README.md?".into(),
        attachments: Vec::new(),
        mentions: vec![
            Mention {
                path: "README.md".into(),
            },
            Mention {
                path: "src/app.py".into(),
            },
            Mention {
                path: "docs/my notes.md".into(),
            },
        ],
    };

    // when
    let effects = driver.send_message(&message, &[]).unwrap();

    // then
    assert_eq!(
        writes(&effects)[0]["message"]["content"],
        json!([{"type": "text", "text": "What is the title line of @README.md? @src/app.py @\"docs/my notes.md\""}])
    );
}

#[test]
fn given_an_image_should_send_its_bytes_with_the_type_they_show() {
    // given: JPEG bytes uploaded as PNG
    let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    let file = write_temp(&jpeg, "png");
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    let message = UserMessage {
        sender: None,
        text: String::new(),
        attachments: vec![Attachment {
            path: file.path().to_str().unwrap().to_owned(),
            mime: "image/png".into(),
        }],
        mentions: Vec::new(),
    };

    // when
    let effects = driver
        .send_message(&message, &[PreparedAttachment::Bytes(jpeg.into())])
        .unwrap();

    // then
    assert_eq!(
        writes(&effects)[0]["message"]["content"],
        json!([{"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "/9j/4AAQ"}}])
    );
}

#[test]
fn given_an_attachment_that_is_not_an_image_or_cannot_be_read_should_refuse_it_and_send_nothing() {
    // given
    let text = write_temp(b"hello", "txt");
    let mut driver = ClaudeDriver::new(options());
    driver.start();
    let with = |path: &str| UserMessage {
        sender: None,
        text: "look".into(),
        attachments: vec![Attachment {
            path: path.into(),
            mime: "text/plain".into(),
        }],
        mentions: Vec::new(),
    };

    // when
    let not_image = driver.send_message(
        &with(text.path().to_str().unwrap()),
        &[PreparedAttachment::Bytes(b"hello".as_slice().into())],
    );
    let missing = driver.send_message(&with("/nonexistent/pu.png"), &[]);

    // then
    assert!(not_image.is_err());
    assert!(missing.is_err());
    assert!(!driver.busy());
}

#[test]
fn given_base64_should_match_the_standard_alphabet_and_padding() {
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
}

// ----- Tools, edits, subagents

#[test]
fn given_the_tools_capture_should_show_hunks_a_nested_subagent_and_the_agents_own_times() {
    // when
    let live = Live::new(TOOLS).play();

    // then
    let s = live.snapshot();
    let change = |id: &str| {
        let item = s.items.iter().find(|i| i.id == id).unwrap();
        match &item.body {
            ItemBody::FileChange { changes } => changes[0].clone(),
            other => panic!("{id} is {other:?}"),
        }
    };
    let created = change("toolu_013hUvthsFmgANxfhRbE46TB");
    assert_eq!(created.kind, FileChangeKind::Add);
    assert_eq!(
        created.hunks,
        [Hunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: 1,
            lines: vec!["+hello".into()],
        }]
    );
    let edited = change("toolu_01Wp4ANub13Juzx5ahKTDYjC");
    assert_eq!(
        edited.hunks,
        [Hunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            lines: vec!["-hello".into(), "+goodbye".into()],
        }]
    );
    assert_eq!(edited.diff, "-hello\n+goodbye\n");

    let agent = s
        .items
        .iter()
        .find(|i| i.id == "toolu_01JL9GHWXAVjND1zDWostFFY")
        .unwrap();
    assert_eq!(
        agent.body,
        ItemBody::Subagent {
            title: "Count functions in src/app.py".into(),
            agent: Some("general-purpose".into()),
        }
    );
    assert_eq!(agent.status, ItemStatus::Completed);
    assert_eq!(agent.started_at_ms, Some(1_796_162_008_560), "task_started");
    assert_eq!(agent.ended_at_ms, Some(1_796_162_012_130), "task_updated");
    let children: Vec<&Item> = s
        .items
        .iter()
        .filter(|i| i.parent_item_id.as_deref() == Some("toolu_01JL9GHWXAVjND1zDWostFFY"))
        .collect();
    assert!(
        children
            .iter()
            .any(|i| i.id == "toolu_01YGbAicfsm32XpRVnqcD8Ag"
                && matches!(&i.body, ItemBody::Tool { name, .. } if name == "Read")),
        "the subagent's Read nests under it"
    );
    assert!(children.iter().all(|i| i.status == ItemStatus::Completed));
    assert!(
        s.items
            .iter()
            .filter(|i| i.parent_item_id.is_none())
            .all(|i| !matches!(&i.body, ItemBody::Tool { name, .. } if name == "SubagentHandback")),
        "a subagent's own tools stay inside it"
    );

    let bash = s
        .items
        .iter()
        .find(|i| i.id == "toolu_012W8TyA5N4VkCb9t93zyX2y")
        .unwrap();
    assert!(matches!(&bash.body, ItemBody::Command { command, .. } if command == "rm note.txt"));
    assert!(bash.started_at_ms.unwrap() <= bash.ended_at_ms.unwrap());
    assert_eq!(
        bash.ended_at_ms,
        Some(1_796_162_005_413),
        "the result's timestamp"
    );

    let thoughts = s
        .items
        .iter()
        .filter(|i| matches!(&i.body, ItemBody::Reasoning { text } if text.is_empty()))
        .count();
    assert!(
        thoughts > 0,
        "empty thinking still gives a timed thought (A7)"
    );
    assert!(
        s.items
            .iter()
            .filter(|i| matches!(i.body, ItemBody::Reasoning { .. }))
            .all(|i| i.started_at_ms.is_some() && i.ended_at_ms.is_some())
    );
}

#[test]
fn given_the_permissions_capture_should_answer_each_request_exactly_as_recorded() {
    // when
    let live = Live::new(PERMISSIONS).play();

    // then
    assert!(live.snapshot().requests.is_empty());
    assert_eq!(live.turn_ends().len(), 2);
}

#[test]
fn given_interleaved_streams_should_keep_the_children_under_their_subagents() {
    let mut driver = running();
    let parent = "toolu_01JL9GHWXAVjND1zDWostFFY";
    let stream = |parent: Option<&str>, event: Value| json!({"type": "stream_event", "parent_tool_use_id": parent, "event": event});
    for (parent, id) in [(None, "root"), (Some(parent), "child")] {
        driver.handle(&stream(
            parent,
            json!({"type": "message_start", "message": {"id": id}}),
        ));
        driver.handle(&stream(
            parent,
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": id}}),
        ));
    }

    let stop = json!({"type": "content_block_stop", "index": 0});
    let child = effect_events(driver.handle(&stream(Some(parent), stop.clone())));
    let root = effect_events(driver.handle(&stream(None, stop)));

    assert!(
        matches!(&child[0], Event::Item { item } if item.id == "child:0"
        && item.status == ItemStatus::Completed && item.parent_item_id.as_deref() == Some(parent))
    );
    assert!(
        matches!(&root[0], Event::Item { item } if item.id == "root:0"
        && item.status == ItemStatus::Completed && item.parent_item_id.is_none())
    );
}

#[test]
fn given_a_background_shell_task_should_leave_it_to_its_command_item() {
    // when
    let live = Live::new(STEER).play();

    // then
    assert!(
        !live
            .snapshot()
            .items
            .iter()
            .any(|i| matches!(i.body, ItemBody::Subagent { .. }))
    );
}

#[test]
fn given_a_web_search_should_show_the_query_and_the_pages_found() {
    // given
    let mut driver = running();
    driver.handle(&json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "message": {"id": "msg_w", "content": [
            {"type": "tool_use", "id": "toolu_w", "name": "WebSearch", "input": {"query": "rust 2027 edition"}}
        ]},
    }));

    // when
    let events = effect_events(driver.handle(&json!({
        "type": "user",
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_w", "content": "Found 1 result"}
        ]},
        "tool_use_result": {"query": "rust 2027 edition", "results": [
            {"tool_use_id": "srvtoolu_1", "content": [{"title": "Rust Blog", "url": "https://blog.rust-lang.org/"}]},
            "The edition ships next year."
        ]},
    })));

    // then
    let Event::Item { item } = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(
        item.body,
        ItemBody::WebSearch {
            query: "rust 2027 edition".into(),
            results: vec![WebResult {
                title: "Rust Blog".into(),
                url: "https://blog.rust-lang.org/".into(),
            }],
        }
    );
}

#[test]
fn given_a_server_web_search_should_pair_its_result_with_the_query() {
    let mut driver = running();
    let events = effect_events(driver.handle(&json!({
        "type": "assistant",
        "message": {"content": [
            {"type": "server_tool_use", "name": "web_search", "id": "srvtoolu_1",
             "input": {"query": "Rust editions"}},
            {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1",
             "content": [{"type": "web_search_result", "url": "https://doc.rust-lang.org/edition-guide/",
                          "title": "Edition Guide"}]}
        ]},
    })));

    assert!(matches!(
        &events[1],
        Event::Item { item } if item.id == "srvtoolu_1"
            && item.status == ItemStatus::Completed
            && matches!(&item.body, ItemBody::WebSearch { query, results }
                if query == "Rust editions" && results[0].title == "Edition Guide")
    ));
}

#[test]
fn given_a_local_command_echo_should_show_its_output_in_a_turn_but_not_a_replayed_one() {
    // given
    let mut driver = running();
    let echo = |replay: bool| {
        json!({
            "type": "user",
            "parent_tool_use_id": null,
            "uuid": format!("u-{replay}"),
            "isReplay": replay,
            "message": {"role": "user", "content": "<local-command-stdout>Total cost: $0.01</local-command-stdout>"},
        })
    };

    // when
    let shown = effect_events(driver.handle(&echo(false)));
    let replayed = effect_events(driver.handle(&echo(true)));

    // then
    assert!(matches!(
        &shown[..],
        [Event::Item { item }] if item.body == ItemBody::AssistantMessage { text: "Total cost: $0.01".into() }
    ));
    assert!(replayed.is_empty());
}

#[test]
fn given_the_agent_exits_with_a_message_sent_now_should_take_it_out_of_the_queue_and_fail_it() {
    // given
    let mut driver = running();
    driver.send(ids("2"), "now").unwrap();
    driver.send_now("user-2").unwrap();

    // when
    let events = effect_events(driver.closed(Some(1)));

    // then
    assert!(events.contains(&Event::Unqueued {
        id: "user-2".into()
    }));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TurnEnded { turn_id, status: TurnStatus::Failed, .. } if turn_id == "turn-2"
    )));
    assert!(!driver.busy());
}

#[test]
fn given_a_first_tool_request_should_acknowledge_only_the_current_turn() {
    for (tool, kind) in [
        ("Bash", RequestKind::Command),
        ("AskUserQuestion", RequestKind::Question),
    ] {
        let mut driver = ClaudeDriver::new(options());
        let request = json!({
            "type": "control_request", "request_id": "permission-first",
            "request": {"subtype": "can_use_tool", "tool_name": tool, "input": {}}
        });
        let idle = effect_events(driver.handle(&request));
        assert!(
            matches!(idle.as_slice(), [Event::Request { request }] if request.turn_id.is_none())
        );

        driver.send(ids("active"), "active message").unwrap();
        driver.send(ids("queued"), "queued message").unwrap();
        let effects = driver.handle(&request);
        assert!(matches!(
            effect_events(effects).as_slice(),
            [Event::TurnAcknowledged { turn_id }, Event::Request { request }]
                if turn_id == "turn-active" && request.turn_id.as_deref() == Some("turn-active")
                    && request.kind == kind
        ));
    }
}
