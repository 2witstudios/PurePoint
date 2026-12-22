//! Replays recorded agent sessions through the drivers.
//!
//! The fixtures under `tests/fixtures/conversation/` are real sessions
//! captured through the daemon (claude 2.1.333, codex-cli 0.172.0,
//! opencode 1.19.6) and sanitized. Each holds both directions, in order:
//!
//! - `{"dir":"in","frame":…}`: a frame the agent sent, fed to the driver;
//! - `{"dir":"out","frame":…}`: a frame PurePoint sent, which the driver must
//!   produce again, exactly and in the same place;
//! - `{"call":…}`: what the user did (send, interrupt, respond), which the
//!   replay does to the driver at that point.
//!
//! So a replay fails if a driver sends anything the recorded client did not,
//! leaves out anything it did, or sends it at a different point.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};

use super::driver::open;
use super::{
    Conversation, Decision, Driver, DriverKind, Effect, Event, FailureKind, ItemBody, ItemStatus,
    OpenOptions, RequestKind, RuntimeRequest, SendIds, Snapshot, TurnStatus,
};

struct Replay {
    driver: Box<dyn Driver>,
    conversation: Conversation,
    /// Every frame the driver wrote.
    writes: Vec<Value>,
    /// Frames written and not yet matched to a recorded one.
    unmatched: VecDeque<Value>,
    requests: Vec<RuntimeRequest>,
    events: Vec<Event>,
    /// Every action answer the driver gave, in order.
    #[allow(dead_code)] // for drivers' action tests
    actions: Vec<(super::ActionToken, Result<super::ActionReply, String>)>,
    script: VecDeque<Value>,
}

impl Replay {
    fn new(kind: DriverKind, options: OpenOptions, fixture: &str) -> Self {
        let mut driver = open(kind, options);
        let thread = super::Thread {
            agent_version: None,
            driver: kind,
            native_session_id: None,
            model: None,
        };
        let conversation = Conversation::new("ag-test", thread, driver.capabilities());
        let effects = driver.start();
        let script = fixture
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).expect("fixture line is JSON"))
            .collect();
        let mut replay = Self {
            driver,
            conversation,
            writes: Vec::new(),
            unmatched: VecDeque::new(),
            requests: Vec::new(),
            events: Vec::new(),
            actions: Vec::new(),
            script,
        };
        replay.absorb(effects);
        replay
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
                Effect::ActionResult { token, result } => self.actions.push((token, result)),
                // OpenCode title lookups have their own ids and are
                // answered apart; the recorded client made none.
                Effect::Write(frame)
                    if frame["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("title-")) => {}
                Effect::Write(mut frame) => {
                    // The client's own version changes with every release.
                    if let Some(version) = frame.pointer_mut("/params/clientInfo/version") {
                        *version = json!("0.0.0");
                    }
                    if self.driver.kind() == DriverKind::Claude {
                        // These captures predate the message `uuid` Claude
                        // now gets with every message (rewind goes back to
                        // it), and the settings read-backs and AI title the
                        // driver asks for by itself.
                        if frame["type"] == "user"
                            && frame.get("priority").is_none()
                            && let Some(object) = frame.as_object_mut()
                        {
                            object.remove("uuid");
                        }
                        if frame["type"] == "control_request"
                            && matches!(
                                frame["request"]["subtype"].as_str(),
                                Some(
                                    "get_settings" | "generate_session_title" | "get_context_usage"
                                )
                            )
                        {
                            self.writes.push(frame);
                            continue;
                        }
                    }
                    if self.driver.kind() == DriverKind::Codex && frame["method"] == "config/read" {
                        // These captures predate the config read for Plan's
                        // effort (kit `codex-config` records it); left unanswered.
                        self.writes.push(frame);
                        continue;
                    }
                    self.writes.push(frame.clone());
                    self.unmatched.push_back(frame);
                }
                Effect::Event(event) => {
                    if let Event::Request { request } = event.as_ref() {
                        self.requests.push(request.clone());
                    }
                    self.conversation.apply(&event, 1_000);
                    self.events.push(*event);
                }
            }
        }
    }

    fn send(&mut self, text: &str) {
        let n = self.conversation.snapshot().items.len();
        let ids = SendIds {
            message_id: format!("user-{n}"),
            turn_id: format!("turn-{n}"),
        };
        let effects = self.driver.send(ids, text).expect("send accepted");
        self.absorb(effects);
    }

    fn interrupt(&mut self) {
        let effects = self.driver.interrupt();
        self.absorb(effects);
    }

    fn feed(&mut self, frame: &Value) {
        let effects = self.driver.handle(frame);
        self.absorb(effects);
    }

    /// Play one recorded line. False when the recording is over.
    fn step(&mut self) -> bool {
        let Some(line) = self.script.pop_front() else {
            return false;
        };
        if let Some(call) = line["call"].as_str() {
            match call {
                "send" => self.send(line["text"].as_str().expect("text to send")),
                "interrupt" => self.interrupt(),
                "respond" => {
                    let decision: Decision =
                        serde_json::from_value(line["decision"].clone()).expect("a decision");
                    let request = self
                        .conversation
                        .snapshot()
                        .requests
                        .first()
                        .expect("a request is pending when the recording answers one")
                        .id
                        .clone();
                    let effects = self
                        .driver
                        .respond(&request, &decision)
                        .expect("response accepted");
                    self.absorb(effects);
                }
                other => panic!("unknown call {other}"),
            }
        } else if line["dir"] == "out" {
            let written = self.unmatched.pop_front().unwrap_or_else(|| {
                panic!(
                    "the recorded client sent a frame here and the driver sent none: {}",
                    line["frame"]
                )
            });
            let mut expected = line["frame"].clone();
            if expected["method"] == "initialize"
                && let Some(capabilities) = expected.pointer_mut("/params/clientCapabilities")
                && capabilities.get("terminal").is_some()
            {
                // ACP client capabilities declared since these captures: form
                // questions (OpenCode asks none without it), OpenCode's
                // child-session updates, compaction progress and on/off options.
                capabilities["elicitation"] = serde_json::json!({"form": {}});
                capabilities["_meta"] = serde_json::json!({"opencode/child-session-updates": true});
                capabilities["session"] =
                    serde_json::json!({"compaction": {}, "configOptions": {"boolean": {}}});
            }
            assert_eq!(
                written, expected,
                "the driver sent a different frame than the recorded client"
            );
        } else {
            let frame = line["frame"].clone();
            self.feed(&frame);
        }
        true
    }

    /// Play to the end; the driver must have sent exactly what was recorded.
    fn play(&mut self) {
        while self.step() {}
        assert!(
            self.unmatched.is_empty(),
            "the driver sent frames the recorded client did not: {:?}",
            self.unmatched
        );
    }

    /// Play until the first message has been given to the agent.
    fn play_through_first_send(&mut self) {
        let mut sent = false;
        while let Some(line) = self.script.front() {
            if sent && line["dir"] != "out" {
                break;
            }
            sent |= line["call"] == "send";
            self.step();
        }
        assert!(sent, "the recording sends a message");
    }

    /// Feed the first `count` frames the agent sent, and nothing else.
    fn feed_inbound(&mut self, count: usize) {
        let frames: Vec<Value> = self
            .script
            .iter()
            .filter(|line| line["dir"] == "in")
            .take(count)
            .map(|line| line["frame"].clone())
            .collect();
        for frame in frames {
            self.feed(&frame);
        }
    }

    fn snapshot(&self) -> &Snapshot {
        self.conversation.snapshot()
    }

    fn bodies(&self) -> Vec<&ItemBody> {
        self.snapshot().items.iter().map(|i| &i.body).collect()
    }

    fn wrote(&self, matches: impl Fn(&Value) -> bool) -> usize {
        self.writes.iter().filter(|w| matches(w)).count()
    }
}

fn options() -> OpenOptions {
    OpenOptions {
        cwd: "/work".into(),
        ..OpenOptions::default()
    }
}

fn scoped_options(scope: &str) -> OpenOptions {
    OpenOptions {
        id_scope: scope.into(),
        ..options()
    }
}

const CLAUDE: &str = include_str!("../../tests/fixtures/conversation/claude-tools-approval.ndjson");
const CLAUDE_QUESTION: &str =
    include_str!("../../tests/fixtures/conversation/claude-question.ndjson");
const CLAUDE_STOP: &str = include_str!("../../tests/fixtures/conversation/claude-stop.ndjson");
const CODEX: &str =
    include_str!("../../tests/fixtures/conversation/codex-unauthenticated-turn.ndjson");
const ACP: &str = include_str!("../../tests/fixtures/conversation/acp-opencode-tools.ndjson");

fn fixture(kind: DriverKind) -> &'static str {
    match kind {
        DriverKind::Claude => CLAUDE,
        DriverKind::Codex => CODEX,
        DriverKind::Acp => ACP,
        DriverKind::Pi => unreachable!("the kit replays pi's recordings"),
    }
}

const ALL: [DriverKind; 3] = [DriverKind::Claude, DriverKind::Codex, DriverKind::Acp];

#[test]
fn given_a_recorded_claude_session_should_send_what_the_client_sent_and_show_the_edit_and_reply() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE);

    // when
    replay.play();

    // then
    let s = replay.snapshot();
    assert_eq!(s.turn.as_ref().unwrap().status, TurnStatus::Completed);
    assert_eq!(
        s.thread.native_session_id.as_deref(),
        Some("3e7213fe-4e22-4d8e-923c-ef7b63adf89e")
    );
    assert!(s.items.iter().all(|i| i.status == ItemStatus::Completed));
    let bodies = replay.bodies();
    assert!(matches!(bodies[0], ItemBody::UserMessage { .. }));
    assert!(matches!(
        bodies[1],
        ItemBody::FileChange { changes }
            if changes[0].path == "/work/note.txt" && changes[0].diff == "+hello\n"
    ));
    assert!(matches!(bodies[2], ItemBody::AssistantMessage { text } if text == "done"));
    assert_eq!(bodies.len(), 3);
}

#[test]
fn given_a_claude_permission_prompt_should_surface_it_until_it_is_answered() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE);

    // when
    replay.play();

    // then
    assert_eq!(
        replay.requests.len(),
        2,
        "one pending, then the same one resolved"
    );
    let asked = &replay.requests[0];
    assert_eq!(asked.kind, RequestKind::FileChange);
    assert_eq!(asked.detail, "/work/note.txt");
    assert_eq!(
        asked.item_id.as_deref(),
        Some("toolu_01WGN4E732jZBLkueGHd5wp5")
    );
    assert!(replay.snapshot().requests.is_empty());
}

#[test]
fn given_a_recorded_claude_question_should_ask_it_and_send_the_chosen_answer() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE_QUESTION);

    // when
    replay.play();

    // then
    let asked = &replay.requests[0];
    assert_eq!(asked.kind, RequestKind::Question);
    assert_eq!(asked.questions.len(), 1);
    assert_eq!(asked.questions[0].question, "Do you prefer tabs or spaces?");
    let labels: Vec<&str> = asked.questions[0]
        .options
        .iter()
        .map(|o| o.label.as_str())
        .collect();
    assert_eq!(labels, ["Tabs", "Spaces"]);
    let s = replay.snapshot();
    assert_eq!(s.turn.as_ref().unwrap().status, TurnStatus::Completed);
    assert!(matches!(
        replay.bodies().last().unwrap(),
        ItemBody::AssistantMessage { text } if text == "Spaces"
    ));
}

#[test]
fn given_a_recorded_claude_stop_should_end_the_turn_as_stopped_not_failed() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE_STOP);

    // when
    replay.play();

    // then
    let turn = replay.snapshot().turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Interrupted);
    assert_eq!(turn.failure, None);
    assert_eq!(turn.error, None);
    assert!(!replay.driver.busy());
}

#[test]
fn given_a_stop_before_the_agent_took_the_message_should_hold_it_until_it_has() {
    // given: the message is written but Claude has shown no sign of it
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE_STOP);
    replay.play_through_first_send();
    let stops = |r: &Replay| r.wrote(|w| w["request"]["subtype"] == "interrupt");

    // when
    replay.interrupt();

    // then: nothing is sent yet
    assert_eq!(stops(&replay), 0);
    assert!(!replay.snapshot().turn.as_ref().unwrap().acknowledged);

    // when: the rest of the recording plays, where the agent starts the turn
    // (the user's stop has already been asked for, so it is not asked again)
    replay.script.retain(|line| line["call"] != "interrupt");
    replay.play();

    // then: the stop went out once, and the turn ended as stopped
    assert_eq!(stops(&replay), 1);
    let turn = replay.snapshot().turn.as_ref().unwrap();
    assert!(turn.acknowledged);
    assert_eq!(turn.status, TurnStatus::Interrupted);
}

#[test]
fn given_a_recorded_codex_session_without_a_login_should_fail_the_turn_as_not_signed_in() {
    // given
    let mut replay = Replay::new(DriverKind::Codex, options(), CODEX);

    // when
    replay.play();

    // then
    let s = replay.snapshot();
    let turn = s.turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Failed);
    assert_eq!(turn.failure, Some(FailureKind::Auth));
    assert!(turn.error.as_deref().unwrap().contains("401 Unauthorized"));
    assert_eq!(
        s.thread.native_session_id.as_deref(),
        Some("01a22f9f-abaf-74a3-be0d-4d61cdb8db73")
    );
    let users = s
        .items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::UserMessage { .. }))
        .count();
    assert_eq!(
        users, 1,
        "Codex's echo of the user message is not shown twice"
    );
}

#[test]
fn given_a_recorded_acp_session_should_show_the_command_the_edit_and_the_reply() {
    // given
    let mut replay = Replay::new(DriverKind::Acp, options(), ACP);

    // when
    replay.play();

    // then
    let s = replay.snapshot();
    assert_eq!(s.turn.as_ref().unwrap().status, TurnStatus::Completed);
    assert_eq!(s.thread.model.as_deref(), Some("opencode/big-pickle"));
    assert!(s.items.iter().all(|i| i.status == ItemStatus::Completed));
    let bodies = replay.bodies();
    assert!(matches!(bodies[0], ItemBody::UserMessage { .. }));
    assert!(matches!(
        bodies[1],
        ItemBody::AssistantMessage { text } if text == "I'll run the command and create the file."
    ));
    assert!(matches!(
        bodies[2],
        ItemBody::Command { command, output, exit_code }
            if command == "echo hi-from-probe" && output == "hi-from-probe\n" && *exit_code == Some(0)
    ));
    assert!(matches!(
        bodies[3],
        ItemBody::FileChange { changes }
            if changes[0].path == "/work/note.txt" && changes[0].diff == "+hello\n"
    ));
    assert!(matches!(bodies[4], ItemBody::AssistantMessage { text } if text == "done"));
    assert_eq!(bodies.len(), 5);
}

#[test]
fn given_any_recorded_session_should_mark_the_turn_taken_only_after_the_agent_shows_it() {
    for kind in ALL {
        // given
        let mut replay = Replay::new(kind, options(), fixture(kind));

        // when
        replay.play_through_first_send();

        // then
        let turn = replay.snapshot().turn.as_ref().unwrap();
        assert_eq!(turn.status, TurnStatus::Running, "{kind:?}");
        assert!(!turn.acknowledged, "{kind:?}: sent, not yet taken");

        // when
        replay.play();

        // then
        let acknowledged = replay
            .events
            .iter()
            .filter(|e| matches!(e, Event::TurnAcknowledged { .. }))
            .count();
        assert_eq!(acknowledged, 1, "{kind:?}");
        assert!(replay.snapshot().turn.as_ref().unwrap().acknowledged);
    }
}

#[test]
fn given_two_processes_of_one_agent_should_never_hand_out_the_same_id() {
    for kind in ALL {
        // given: the same recording played by two processes of the agent
        let mut first = Replay::new(kind, scoped_options("p1"), fixture(kind));
        let mut second = Replay::new(kind, scoped_options("p2"), fixture(kind));

        // when
        first.play();
        second.play();

        // then: only the IDs PurePoint itself assigned (the user's message) match
        let ids = |r: &Replay| -> Vec<String> {
            let items = r.snapshot().items.iter();
            items
                .filter(|i| !matches!(i.body, ItemBody::UserMessage { .. }))
                .map(|i| i.id.clone())
                .chain(r.requests.iter().map(|q| q.id.clone()))
                .collect()
        };
        let (a, b) = (ids(&first), ids(&second));
        assert!(a.iter().all(|id| id.starts_with("p1:")), "{kind:?}: {a:?}");
        assert!(a.iter().all(|id| !b.contains(id)), "{kind:?}");
    }
}

#[test]
fn given_a_message_sent_while_a_turn_runs_should_hold_it_until_the_turn_ends() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE);
    replay.play_through_first_send();
    replay.send("second");
    let sent = |r: &Replay| r.wrote(|w| w["type"] == "user");
    assert_eq!(sent(&replay), 1);

    // when
    while replay.step() {}

    // then
    assert_eq!(sent(&replay), 2);
    assert_eq!(replay.unmatched.len(), 1, "only the held message is new");
    assert!(
        replay.snapshot().is_running(),
        "the second turn is now running"
    );
}

#[test]
fn given_an_agent_that_exits_mid_turn_should_fail_the_turn_rather_than_leave_it_running() {
    for kind in ALL {
        // given
        let mut replay = Replay::new(kind, options(), fixture(kind));
        replay.play_through_first_send();

        // when
        let effects = replay.driver.closed(Some(1));
        replay.absorb(effects);

        // then
        assert!(!replay.snapshot().is_running(), "{kind:?}");
        assert!(!replay.driver.busy(), "{kind:?}");
    }
}

#[test]
fn given_an_answer_for_a_request_that_does_not_exist_should_refuse_it() {
    for kind in ALL {
        // given
        let mut driver = open(kind, options());

        // when
        let result = driver.respond("nope", &Decision::default());

        // then
        assert!(
            matches!(result, Err(super::DriverError::UnknownRequest(_))),
            "{kind:?}"
        );
    }
}

#[test]
fn given_messages_still_queued_when_the_agent_exits_should_fail_each_rather_than_drop_it() {
    for kind in ALL {
        // given
        let mut replay = Replay::new(kind, options(), "");
        replay.send("first");
        replay.send("second");

        // when
        let effects = replay.driver.closed(Some(1));
        let ended = effects
            .iter()
            .filter(|e| matches!(e, Effect::Event(event) if matches!(event.as_ref(), Event::TurnEnded { .. })))
            .count();
        replay.absorb(effects);

        // then
        assert_eq!(ended, 2, "{kind:?}: both turns are accounted for");
        assert!(!replay.driver.busy(), "{kind:?}");
        assert!(!replay.snapshot().is_running(), "{kind:?}");
    }
}

#[test]
fn given_a_stop_before_the_session_is_open_should_end_the_turn_without_sending_it() {
    for kind in [DriverKind::Codex, DriverKind::Acp] {
        // given
        let mut replay = Replay::new(kind, options(), fixture(kind));
        replay.send("hello");
        replay.interrupt();

        // when: the handshake completes (two replies open the session)
        replay.feed_inbound(2);

        // then
        let turn = replay.snapshot().turn.as_ref().unwrap();
        assert_eq!(turn.status, TurnStatus::Interrupted, "{kind:?}");
        let sent =
            replay.wrote(|w| matches!(w["method"].as_str(), Some("turn/start" | "session/prompt")));
        assert_eq!(
            sent, 0,
            "{kind:?}: the message was never given to the agent"
        );
    }
}

#[test]
fn given_agent_output_with_no_message_from_the_user_should_show_it_as_a_turn_of_its_own() {
    // given: a Claude session whose turn has ended
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE);
    replay.play();
    let finished = replay.snapshot().turn.as_ref().unwrap().id.clone();

    // when: a background task reports back and Claude speaks unprompted
    replay.feed(&json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "message": {
            "id": "msg_late",
            "role": "assistant",
            "content": [{"type": "text", "text": "The build finished."}],
        },
    }));

    // then: it is running work, not text added to a finished turn
    let s = replay.snapshot();
    let turn = s.turn.as_ref().unwrap();
    assert_ne!(turn.id, finished);
    assert_eq!(turn.status, TurnStatus::Running);
    assert!(turn.acknowledged);
    assert!(replay.driver.busy());
    let last = s.items.last().unwrap();
    assert_eq!(last.turn_id.as_deref(), Some(turn.id.as_str()));

    // when
    replay.feed(&json!({"type": "result", "subtype": "success", "is_error": false}));

    // then
    assert_eq!(
        replay.snapshot().turn.as_ref().unwrap().status,
        TurnStatus::Completed
    );
    assert!(!replay.driver.busy());
}

#[test]
fn given_claude_refused_for_its_usage_limit_should_say_so_and_when_it_resets() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE);
    replay.play_through_first_send();

    // when
    replay.feed(&json!({
        "type": "rate_limit_event",
        "rate_limit_info": {"status": "rejected", "resetsAt": 1_800_000_000},
    }));
    replay.feed(&json!({
        "type": "result",
        "subtype": "success",
        "is_error": true,
        "result": "You've hit your limit",
    }));

    // then
    let turn = replay.snapshot().turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Failed);
    assert_eq!(turn.failure, Some(FailureKind::UsageLimit));
    assert_eq!(turn.retry_at_ms, Some(1_800_000_000_000));
}

#[test]
fn given_a_usage_limit_that_did_not_refuse_the_turn_should_not_fail_it() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options(), CLAUDE);
    replay.play_through_first_send();

    // when: a warning that the limit is near, then a normal end
    replay.feed(&json!({
        "type": "rate_limit_event",
        "rate_limit_info": {"status": "allowed_warning", "resetsAt": 1_800_000_000},
    }));
    replay.feed(&json!({"type": "result", "subtype": "success", "is_error": false}));

    // then
    let turn = replay.snapshot().turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.failure, None);
    assert_eq!(turn.retry_at_ms, None);
}

#[test]
fn given_an_acp_permission_request_should_always_offer_a_way_to_decline() {
    // given: an agent that offers only ways to allow
    let mut replay = Replay::new(DriverKind::Acp, options(), ACP);
    replay.play_through_first_send();
    replay.feed(&json!({
        "jsonrpc": "2.0",
        "id": 77,
        "method": "session/request_permission",
        "params": {
            "sessionId": "ses_dd061e780ffecxw8sTkWs0iwg7",
            "toolCall": {"toolCallId": "call_1", "title": "rm -rf build", "kind": "execute"},
            "options": [{"optionId": "once", "name": "Allow", "kind": "allow_once"}],
        },
    }));
    let request = replay.snapshot().requests[0].clone();
    let decline = request
        .options
        .iter()
        .find(|o| o.id == "pu:decline")
        .expect("a decline option is added");

    // when
    let decision = Decision {
        option_id: Some(decline.id.clone()),
        ..Decision::default()
    };
    let effects = replay.driver.respond(&request.id, &decision).unwrap();
    replay.absorb(effects);

    // then: the agent is told the request was cancelled, in its own terms
    let reply = replay.writes.last().unwrap();
    assert_eq!(reply["id"], 77);
    assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
    assert!(replay.snapshot().requests.is_empty());
}

#[test]
fn given_an_acp_agent_that_offers_its_own_refusal_should_not_add_another() {
    // given
    let mut replay = Replay::new(DriverKind::Acp, options(), ACP);
    replay.play_through_first_send();

    // when
    replay.feed(&json!({
        "jsonrpc": "2.0",
        "id": 78,
        "method": "session/request_permission",
        "params": {
            "sessionId": "ses_dd061e780ffecxw8sTkWs0iwg7",
            "toolCall": {"toolCallId": "call_2", "title": "ls", "kind": "execute"},
            "options": [
                {"optionId": "once", "name": "Allow", "kind": "allow_once"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            ],
        },
    }));

    // then
    let ids: Vec<&str> = replay.snapshot().requests[0]
        .options
        .iter()
        .map(|o| o.id.as_str())
        .collect();
    assert_eq!(ids, ["once", "no"]);
}

#[test]
fn given_codex_error_kinds_should_tell_a_usage_limit_from_a_sign_in_failure() {
    for (info, expected) in [
        (json!("usageLimitExceeded"), FailureKind::UsageLimit),
        (json!("unauthorized"), FailureKind::Auth),
        (
            json!({"httpConnectionFailed": {"httpStatusCode": 401}}),
            FailureKind::Auth,
        ),
        (json!("sandboxError"), FailureKind::Other),
    ] {
        // given
        let mut replay = Replay::new(DriverKind::Codex, options(), CODEX);
        replay.play_through_first_send();
        replay.feed_inbound(6);
        let thread = "01a22f9f-abaf-74a3-be0d-4d61cdb8db73";

        // when
        replay.feed(&json!({
            "method": "error",
            "params": {
                "threadId": thread,
                "willRetry": false,
                "error": {"message": "refused", "codexErrorInfo": info},
            },
        }));
        replay.feed(&json!({
            "method": "turn/completed",
            "params": {
                "threadId": thread,
                "turn": {"id": "01a22f9f-b0c7-70f2-a9c4-513a763429d7", "status": "failed", "error": {"message": "refused", "codexErrorInfo": info}},
            },
        }));

        // then
        let turn = replay.snapshot().turn.as_ref().unwrap();
        assert_eq!(turn.status, TurnStatus::Failed, "{info}");
        assert_eq!(turn.failure, Some(expected), "{info}");
    }
}

/// The one event stream every client's fold is tested against: the Swift
/// model (`ConversationModelTests`) and the TypeScript one
/// (`conversation.test.ts`) replay this same file and must arrive at `final`.
/// It is built from the recorded sessions above plus the events no recording
/// holds, so a change to the reducer or the events shows up here first.
///
/// Regenerate with `PU_UPDATE_FIXTURES=1 cargo test -p pu-core shared_stream`.
#[test]
fn given_the_shared_stream_fixture_should_match_what_the_reducer_makes_of_the_recordings() {
    // given: three recorded sessions, each from its own process of the agent
    let mut events = Vec::new();
    for (scope, fixture) in [("p1", CLAUDE), ("p2", CLAUDE_QUESTION), ("p3", CLAUDE_STOP)] {
        let mut replay = Replay::new(DriverKind::Claude, scoped_options(scope), fixture);
        // Distinct IDs for each session's message and turn.
        replay.script = replay
            .script
            .into_iter()
            .map(|mut line| {
                if line["call"] == "send" {
                    line["call"] = json!("send_as");
                    line["scope"] = json!(scope);
                }
                line
            })
            .collect();
        while let Some(line) = replay.script.front().cloned() {
            if line["call"] == "send_as" {
                replay.script.pop_front();
                let ids = SendIds {
                    message_id: format!("user-{scope}"),
                    turn_id: format!("turn-{scope}"),
                };
                let effects = replay
                    .driver
                    .send(ids, line["text"].as_str().unwrap())
                    .unwrap();
                replay.absorb(effects);
            } else {
                replay.step();
            }
        }
        events.extend(replay.events);
    }
    // ...and what no recording holds: a refused turn, a protocol 17 turn
    // with session info, a queue, nesting, timing and the newer item bodies,
    // and late capabilities.
    events.push(Event::TurnStarted {
        started_at_ms: None,
        turn_id: "turn-limit".into(),
    });
    events.push(Event::TurnEnded {
        stop_reason: None,
        ended_at_ms: None,
        turn_id: "turn-limit".into(),
        status: TurnStatus::Failed,
        error: Some("You've hit your limit".into()),
        failure: Some(FailureKind::UsageLimit),
        retry_at_ms: Some(1_800_000_000_000),
        usage: None,
    });
    events.extend(protocol_17_turn());
    // An approval saying why the agent asks (Claude's safety check), apart
    // from its plain title, then answered.
    let checked = RuntimeRequest {
        id: "req-why".into(),
        turn_id: None,
        item_id: None,
        kind: RequestKind::Command,
        title: "Run a command".into(),
        detail: "rm -rf $(cat stale.txt)".into(),
        reason: Some(
            "Claude's safety check asks even in Bypass Permissions: Dangerous rm operation on \
             statically-unresolvable target: command substitution output"
                .into(),
        ),
        options: Vec::new(),
        questions: Vec::new(),
        status: super::RequestStatus::Pending,
        server: None,
        url: None,
    };
    events.push(Event::Request {
        request: checked.clone(),
    });
    events.push(Event::Request {
        request: RuntimeRequest {
            status: super::RequestStatus::Resolved,
            ..checked
        },
    });
    let mut capabilities = open(DriverKind::Claude, options()).capabilities();
    capabilities.questions = false;
    capabilities.set_model = true;
    capabilities.set_mode = true;
    capabilities.attachments = true;
    capabilities.steer = true;
    capabilities.compact = true;
    capabilities.cost = true;
    events.push(Event::Capabilities { capabilities });

    // when
    let thread = super::Thread {
        agent_version: None,
        driver: DriverKind::Claude,
        native_session_id: None,
        model: None,
    };
    let mut conversation = Conversation::new(
        "ag-shared",
        thread,
        open(DriverKind::Claude, options()).capabilities(),
    );
    let initial = conversation.snapshot().clone();
    let mut updates = Vec::new();
    for (n, event) in events.into_iter().enumerate() {
        // Each event lands at its own time, so started and ended differ.
        let now_ms = 1_000 + 10 * n as i64;
        // As the daemon publishes it: with the item times it stamped.
        let event = conversation.stamp(event, now_ms);
        if conversation.apply(&event, now_ms) {
            updates.push(json!({
                "revision": conversation.snapshot().revision,
                "now_ms": now_ms,
                "event": event,
            }));
        }
    }
    let built = json!({
        "initial": initial,
        "updates": updates,
        "final": conversation.snapshot(),
    });

    // then
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/conversation/shared-stream.json"
    );
    if std::env::var_os("PU_UPDATE_FIXTURES").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&built).unwrap() + "\n").unwrap();
    }
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("the shared fixture")).unwrap();
    assert_eq!(
        stored, built,
        "the shared fixture is out of date: see this test's comment"
    );
    let last = &built["final"];
    // 15 with the answered question the Claude recording leaves.
    assert_eq!(last["items"].as_array().unwrap().len(), 15);
    assert!(
        last["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "question"
                && item["outcome"] == "answered"
                && item["summary"] == "Spaces")
    );
    assert_eq!(last["turn"]["id"], "turn-v17");
    assert_eq!(last["turn"]["usage"]["total"]["output_tokens"], 400);
    assert_eq!(last["session"]["usage"]["cost"]["currency"], "USD");
    assert_eq!(last["session"]["rate_limit"]["utilization"], 0.93);
    assert_eq!(last["session"]["current_model"], "claude-sonnet-5-5");
    assert_eq!(
        last["session"]["title"], "Parser cleanup",
        "kept by the partial update"
    );
    assert_eq!(
        last["queued"],
        json!([{"id": "q2", "text": "then run the linter", "state": "handed_over"}])
    );
    let types: Vec<&str> = built["updates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["event"]["type"].as_str().unwrap())
        .collect();
    for wanted in ["session_info", "queued", "unqueued"] {
        assert!(types.contains(&wanted), "{wanted} is in the stream");
    }
}

/// Events for one turn of every protocol 17 kind: session info in full and
/// in part, a queue, a subagent with a child, a web search, a file change
/// with hunks and its own start time, a compaction, an item the turn's end
/// closes, and the turn's usage.
fn protocol_17_turn() -> Vec<Event> {
    use super::{
        Account, CommandKind, CompactionStats, CompactionTrigger, Cost, EffortOption, FileChange,
        FileChangeKind, Hunk, Item, McpServer, McpServerStatus, ModeOption, ModelOption,
        QueueState, QueuedMessage, RateLimit, RateLimitStatus, SessionCommand, SessionInfoUpdate,
        TokenCounts, Usage, WebResult,
    };
    let turn = || Some("turn-v17".to_owned());
    let item = |id: &str, status, body| Event::Item {
        item: Item::new(id, turn(), status, body),
    };
    let child = |status| {
        let mut item = Item::new(
            "v17:read",
            turn(),
            status,
            ItemBody::Tool {
                name: "Read".into(),
                category: super::ToolCategory::Read,
                title: "src/parser.rs".into(),
                input: "{\"file_path\":\"src/parser.rs\"}".into(),
                output: String::new(),
            },
        );
        item.parent_item_id = Some("v17:agent".into());
        Event::Item { item }
    };
    let subagent = |status| {
        item(
            "v17:agent",
            status,
            ItemBody::Subagent {
                title: "Explore the parser".into(),
                agent: Some("Explore".into()),
                progress: None,
                duration_ms: None,
            },
        )
    };
    let search = |results| {
        item(
            "v17:search",
            if results == 0 {
                ItemStatus::Running
            } else {
                ItemStatus::Completed
            },
            ItemBody::WebSearch {
                query: "tree-sitter incremental parsing".into(),
                results: (0..results)
                    .map(|n| WebResult {
                        title: format!("Result {n}"),
                        url: format!("https://example.com/{n}"),
                        snippet: None,
                    })
                    .collect(),
            },
        )
    };
    let mut edit = Item::new(
        "v17:edit",
        turn(),
        ItemStatus::Completed,
        ItemBody::FileChange {
            changes: vec![FileChange {
                path: "/work/src/parser.rs".into(),
                kind: FileChangeKind::Modify,
                diff: "-let x = 1;\n+let x = 2;\n".into(),
                hunks: vec![Hunk {
                    old_start: 12,
                    old_lines: 2,
                    new_start: 12,
                    new_lines: 2,
                    lines: vec![
                        " fn parse() {".into(),
                        "-let x = 1;".into(),
                        "+let x = 2;".into(),
                    ],
                }],
                diagnostics: Vec::new(),
            }],
        },
    );
    // A driver that knows when the item started says so; the reducer keeps it.
    edit.started_at_ms = Some(500);
    let queued = |id: &str, text: &str, state| Event::Queued {
        message: QueuedMessage {
            sender: None,
            id: id.into(),
            text: text.into(),
            state,
        },
    };
    let counts = |input, output| TokenCounts {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: 2_000,
        cache_write_tokens: 300,
        reasoning_tokens: 0,
    };
    // `total` for the session so far, `last` for the latest call, and the cost so far.
    let usage = |input, output, used, cost| Usage {
        total: Some(counts(input, output)),
        last: Some(counts(input / 4, output / 4)),
        context_used: used,
        context_window: Some(200_000),
        compact_at: Some(167_000),
        cost: Some(Cost {
            amount: cost,
            currency: "USD".into(),
        }),
    };
    vec![
        Event::SessionInfo {
            session: Box::new(SessionInfoUpdate {
                goal: None,
                title: Some("Parser cleanup".into()),
                commands: Some(vec![
                    SessionCommand {
                        name: "review".into(),
                        description: "Review the current changes".into(),
                        argument_hint: Some("<branch>".into()),
                        kind: CommandKind::Command,
                    },
                    SessionCommand {
                        name: "pdf".into(),
                        description: String::new(),
                        argument_hint: None,
                        kind: CommandKind::Skill,
                    },
                    SessionCommand {
                        name: "Explore".into(),
                        description: "Fast codebase search".into(),
                        argument_hint: None,
                        kind: CommandKind::Agent,
                    },
                ]),
                models: Some(vec![
                    ModelOption {
                        id: "claude-opus-5-5".into(),
                        label: "Opus 5.5".into(),
                        description: Some("Most capable".into()),
                    },
                    ModelOption {
                        id: "claude-sonnet-5-5".into(),
                        label: "Sonnet 5.5".into(),
                        description: None,
                    },
                ]),
                current_model: Some("claude-opus-5-5".into()),
                modes: Some(vec![
                    ModeOption {
                        id: "default".into(),
                        label: "Ask".into(),
                        description: None,
                    },
                    ModeOption {
                        id: "acceptEdits".into(),
                        label: "Auto-edit".into(),
                        description: Some("Edits without asking".into()),
                    },
                ]),
                current_mode: Some("default".into()),
                efforts: Some(vec![EffortOption {
                    id: "high".into(),
                    label: "High".into(),
                    description: None,
                }]),
                current_effort: Some("high".into()),
                usage: Some(usage(10_000, 500, 12_800, 0.042)),
                rate_limit: Some(RateLimit {
                    status: RateLimitStatus::Ok,
                    utilization: None,
                    resets_at_ms: None,
                }),
                mcp_servers: Some(vec![
                    McpServer {
                        name: "pagespace".into(),
                        status: McpServerStatus::Connected,
                    },
                    McpServer {
                        name: "sentry".into(),
                        status: McpServerStatus::Failed,
                    },
                    McpServer {
                        name: "linear".into(),
                        status: McpServerStatus::NeedsAuth,
                    },
                ]),
                account: Some(Account {
                    label: "dev@example.com".into(),
                    plan: Some("Max".into()),
                }),
                rate_limits: None,
                settings: None,
                mode_cycle: None,
                rewind_options: None,
                background_tasks: None,
            }),
        },
        queued("q1", "also add tests", QueueState::Held),
        Event::TurnStarted {
            started_at_ms: None,
            turn_id: "turn-v17".into(),
        },
        item(
            "user-v17",
            ItemStatus::Completed,
            ItemBody::UserMessage {
                text: "Clean up the parser.".into(),
                attachments: None,
                mentions: None,
                rewind: None,
                review: None,
            },
        ),
        Event::TurnAcknowledged {
            turn_id: "turn-v17".into(),
        },
        queued("q2", "then run linter", QueueState::Held),
        subagent(ItemStatus::Running),
        child(ItemStatus::Running),
        child(ItemStatus::Completed),
        search(0),
        search(2),
        Event::Item { item: edit },
        // Only some fields: the rest keep their values.
        Event::SessionInfo {
            session: Box::new(SessionInfoUpdate {
                current_model: Some("claude-sonnet-5-5".into()),
                usage: Some(usage(14_000, 900, 17_200, 0.061)),
                rate_limit: Some(RateLimit {
                    status: RateLimitStatus::Warning,
                    utilization: Some(0.93),
                    resets_at_ms: Some(1_800_000_000_000),
                }),
                ..SessionInfoUpdate::default()
            }),
        },
        // Edited, and handed to the agent, which queues it itself.
        queued("q2", "then run the linter", QueueState::HandedOver),
        Event::Unqueued { id: "q1".into() },
        item(
            "v17:compact",
            ItemStatus::Completed,
            ItemBody::Compaction {
                summary: Some("Parser work so far".into()),
                stats: Some(CompactionStats {
                    trigger: Some(CompactionTrigger::Auto),
                    tokens_before: Some(165_200),
                    tokens_after: Some(13_600),
                    duration_ms: Some(24_000),
                }),
            },
        ),
        item(
            "v17:think",
            ItemStatus::Running,
            ItemBody::Reasoning {
                text: "Checking the tests".into(),
                summary: false,
            },
        ),
        Event::TurnEnded {
            stop_reason: None,
            ended_at_ms: None,
            turn_id: "turn-v17".into(),
            status: TurnStatus::Completed,
            error: None,
            failure: None,
            retry_at_ms: None,
            usage: Some(usage(4_000, 400, 17_200, 0.019)),
        },
    ]
}

/// Live captures (CHAT-1.1) of each agent's whole protocol surface, recorded
/// by a scripted client rather than the drivers: see `live/README.md`. They
/// hold requests today's drivers do not send yet, so they are checked for
/// shape and scrubbing and folded through the drivers, not replayed exactly.
const LIVE: [(&str, DriverKind, &str); 28] = [
    (
        "claude-startup",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-startup.ndjson"),
    ),
    (
        "claude-commands",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-commands.ndjson"),
    ),
    (
        "claude-tools",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-tools.ndjson"),
    ),
    (
        "claude-permissions",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-permissions.ndjson"),
    ),
    (
        "claude-controls",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-controls.ndjson"),
    ),
    (
        "claude-steer",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-steer.ndjson"),
    ),
    (
        "claude-effort",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-effort.ndjson"),
    ),
    (
        "claude-effort-launch",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-effort-launch.ndjson"),
    ),
    (
        "claude-rewind",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-rewind.ndjson"),
    ),
    (
        "claude-rewind-off",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-rewind-off.ndjson"),
    ),
    (
        "claude-rewind-settings",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-rewind-settings.ndjson"),
    ),
    (
        "claude-sessions",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-sessions.ndjson"),
    ),
    (
        "claude-fork",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-fork.ndjson"),
    ),
    (
        "claude-fork-at",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-fork-at.ndjson"),
    ),
    (
        "claude-errors",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-errors.ndjson"),
    ),
    (
        "claude-background",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-background.ndjson"),
    ),
    (
        "claude-mcp",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-mcp.ndjson"),
    ),
    (
        "claude-hooks",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-hooks.ndjson"),
    ),
    (
        "codex-startup",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-startup.ndjson"),
    ),
    (
        "codex-inputs",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-inputs.ndjson"),
    ),
    (
        "codex-tools",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-tools.ndjson"),
    ),
    (
        "codex-patch",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-patch.ndjson"),
    ),
    (
        "codex-controls",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-controls.ndjson"),
    ),
    (
        "opencode-startup",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-startup.ndjson"),
    ),
    (
        "opencode-inputs",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-inputs.ndjson"),
    ),
    (
        "opencode-controls",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-controls.ndjson"),
    ),
    (
        "opencode-model",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-model.ndjson"),
    ),
    (
        "opencode-image",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-image.ndjson"),
    ),
];

/// OpenCode 2.1.3 captures for the CLI-parity work
/// (`docs/research/cli-parity-audits/opencode-acp-captures.md`). Most open
/// with the cold-service `session/new` failure, which the driver retries.
/// Checked for shape and scrubbing and folded like [`LIVE`].
const LIVE_PARITY: [(&str, DriverKind, &str); 17] = [
    (
        "opencode-question",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-question.ndjson"),
    ),
    (
        "opencode-subagent",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-subagent.ndjson"),
    ),
    (
        "opencode-subagent-no-opt-in",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-subagent-no-opt-in.ndjson"),
    ),
    (
        "opencode-edit-no-lsp",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-edit-no-lsp.ndjson"),
    ),
    (
        "opencode-lsp-configured-edit",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-lsp-configured-edit.ndjson"),
    ),
    (
        "opencode-lsp-configured-write",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-lsp-configured-write.ndjson"),
    ),
    (
        "opencode-1196-lsp-diagnostics",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-1196-lsp-diagnostics.ndjson"),
    ),
    (
        "opencode-quota",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-quota.ndjson"),
    ),
    (
        "opencode-subagent-nested",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-subagent-nested.ndjson"),
    ),
    (
        "opencode-retry",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-retry.ndjson"),
    ),
    (
        "opencode-errors",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-errors.ndjson"),
    ),
    (
        "opencode-retry-cancel",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-retry-cancel.ndjson"),
    ),
    (
        "opencode-sessions",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-sessions.ndjson"),
    ),
    (
        "opencode-title",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-title.ndjson"),
    ),
    (
        "opencode-title-id",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-title-id.ndjson"),
    ),
    (
        "opencode-fork",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-fork.ndjson"),
    ),
    (
        "opencode-skills",
        DriverKind::Acp,
        include_str!("../../tests/fixtures/conversation/live/opencode-skills.ndjson"),
    ),
];

/// Codex 0.173.0 captures for the CLI-parity work, copied from the kit's
/// own fixtures (`docs/research/cli-parity-audits/codex-captures.md`). All
/// six are MOCK PROVIDER runs: the real `codex app-server` against a
/// scripted Responses API, so every app-server frame is Codex's own and only
/// the model's output is scripted (`live/README.md`). Checked and folded like
/// [`LIVE`].
const LIVE_CODEX_PARITY: [(&str, DriverKind, &str); 7] = [
    (
        "codex-usage-limit",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-usage-limit.ndjson"),
    ),
    (
        "codex-slash",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-slash.ndjson"),
    ),
    (
        "codex-sessions",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-sessions.ndjson"),
    ),
    (
        "codex-status",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-status.ndjson"),
    ),
    (
        "codex-review",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-review.ndjson"),
    ),
    (
        "codex-review-targets",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-review-targets.ndjson"),
    ),
    (
        "codex-plan",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-plan.ndjson"),
    ),
];

/// Claude driven through a real PurePoint daemon with a real model
/// (`docs/research/cli-parity-audits/claude-capture-scripts/live_verify.py`),
/// and Shift+Tab in Claude's own TUI (`tui_shift_tab.py`). Checked for shape
/// and scrubbing and folded like [`LIVE`]; `claude_live_tests` checks what
/// they show.
/// Codex captures the kit's driver tests replay one request at a time
/// (`codex_tests.rs`): history reads, settings and config probes, and turns
/// that need their own scripted answers. Here they are checked for shape and
/// scrubbing only.
const LIVE_CODEX_RECORDS: [(&str, DriverKind, &str); 6] = [
    (
        "codex-image",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-image.ndjson"),
    ),
    (
        "codex-summary",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-summary.ndjson"),
    ),
    (
        "codex-settings",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-settings.ndjson"),
    ),
    (
        "codex-web",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-web.ndjson"),
    ),
    (
        "codex-elicit",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-elicit.ndjson"),
    ),
    (
        "codex-config",
        DriverKind::Codex,
        include_str!("../../tests/fixtures/conversation/live/codex-config.ndjson"),
    ),
];

const LIVE_DAEMON: [(&str, DriverKind, &str); 6] = [
    (
        "claude-daemon-modes",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-daemon-modes.ndjson"),
    ),
    (
        "claude-daemon-open",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-daemon-open.ndjson"),
    ),
    (
        "claude-daemon-effort",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-daemon-effort.ndjson"),
    ),
    (
        "claude-daemon-parity",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-daemon-parity.ndjson"),
    ),
    (
        "claude-daemon-fork",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-daemon-fork.ndjson"),
    ),
    (
        "claude-tui-shift-tab",
        DriverKind::Claude,
        include_str!("../../tests/fixtures/conversation/live/claude-tui-shift-tab.ndjson"),
    ),
];

#[test]
fn given_the_live_captures_should_hold_only_recorded_lines_with_no_machine_or_account_details() {
    for (name, _, text) in LIVE
        .iter()
        .chain(LIVE_PARITY.iter())
        .chain(LIVE_CODEX_PARITY.iter())
        .chain(LIVE_CODEX_RECORDS.iter())
        .chain(LIVE_DAEMON.iter())
    {
        for (n, line) in text.lines().enumerate() {
            // given
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("{name}:{} is not JSON: {e}", n + 1));

            // then
            let shaped = value.get("call").is_some_and(Value::is_string)
                || (matches!(value["dir"].as_str(), Some("in" | "out"))
                    && value["frame"].is_object());
            assert!(shaped, "{name}:{} is neither a frame nor a call", n + 1);
            for leak in ["/Users/", "/private/", "claude-501", "@gmail", "2b74cc74"] {
                assert!(!line.contains(leak), "{name}:{} holds {leak}", n + 1);
            }
            for word in line.split(|c: char| c == '"' || c.is_whitespace()) {
                if word.contains('@') && word.contains(".com") {
                    assert!(
                        word.ends_with("user@example.com"),
                        "{name}:{} holds an email",
                        n + 1
                    );
                }
            }
        }
    }
}

#[test]
fn given_the_live_captures_should_fold_through_todays_drivers_to_a_reply() {
    for (name, kind, text) in LIVE
        .into_iter()
        .chain(LIVE_PARITY)
        .chain(LIVE_CODEX_PARITY)
        .chain(LIVE_DAEMON)
    {
        // given
        let mut driver = open(kind, options());
        let thread = super::Thread {
            agent_version: None,
            driver: kind,
            native_session_id: None,
            model: None,
        };
        let mut conversation = Conversation::new("ag-live", thread, driver.capabilities());
        let fold = |conversation: &mut Conversation, effects: Vec<Effect>| {
            for effect in effects {
                if let Effect::Event(event) = effect {
                    conversation.apply(&event, 1_000);
                }
            }
        };
        let started = driver.start();
        fold(&mut conversation, started);

        // when
        for line in text.lines() {
            let value: Value = serde_json::from_str(line).unwrap();
            if value["call"] == "send" {
                let n = conversation.snapshot().items.len();
                let ids = SendIds {
                    message_id: format!("user-{n}"),
                    turn_id: format!("turn-{n}"),
                };
                // A message sent while one runs is queued (CONV-007).
                if let Ok(effects) = driver.send(ids, value["text"].as_str().unwrap()) {
                    fold(&mut conversation, effects);
                }
            } else if value["dir"] == "in" {
                let effects = driver.handle(&value["frame"]);
                fold(&mut conversation, effects);
            }
        }

        // then
        if !text
            .lines()
            .any(|line| line.starts_with(r#"{"call":"send""#))
        {
            continue; // a capture of controls only, with no turn
        }
        // An API failure Claude reports in place of a reply is an error
        // notice (`claude-errors`).
        let replied = conversation.snapshot().items.iter().any(|i| match &i.body {
            ItemBody::AssistantMessage { text } => !text.is_empty(),
            ItemBody::Notice { level, text } => {
                *level == super::NoticeLevel::Error && text.starts_with("API Error")
            }
            _ => false,
        });
        // A turn the account's usage limit refuses answers with its failure
        // (`codex-usage-limit`).
        let refused = conversation.snapshot().turn.as_ref().is_some_and(|turn| {
            turn.status == super::TurnStatus::Failed
                && turn.failure == Some(super::FailureKind::UsageLimit)
        });
        assert!(
            replied || refused,
            "{name} folds to no reply from the agent"
        );
    }
}

#[test]
fn given_codexs_recorded_usage_limit_should_fail_the_turn_as_one_with_when_it_resets() {
    // given: the real-account capture, where Codex refused the turn with
    // `usageLimitExceeded` (VIS-E) after reporting when the window resets.
    let text = include_str!("../../tests/fixtures/conversation/live/codex-usage-limit.ndjson");
    let resets_at_s = text
        .lines()
        .find_map(|line| {
            let at = line.find(r#""resetsAt":"#)? + r#""resetsAt":"#.len();
            line[at..]
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<i64>()
                .ok()
        })
        .expect("the capture reports a reset time");
    let mut driver = open(DriverKind::Codex, options());
    let thread = super::Thread {
        agent_version: None,
        driver: DriverKind::Codex,
        native_session_id: None,
        model: None,
    };
    let mut conversation = Conversation::new("ag-limit", thread, driver.capabilities());
    // The driver's own requests carry its IDs; the recorded answers carry
    // the scripted client's. Pair them by method, as the replay harness does.
    let mut asked: HashMap<String, Value> = HashMap::new();
    fn fold(
        conversation: &mut Conversation,
        asked: &mut HashMap<String, Value>,
        effects: Vec<Effect>,
    ) {
        for effect in effects {
            match effect {
                Effect::Event(event) => {
                    conversation.apply(&event, 1_000);
                }
                Effect::Write(frame) => {
                    if let Some(method) = frame["method"].as_str() {
                        asked.insert(method.to_owned(), frame["id"].clone());
                    }
                }
                _ => {}
            }
        }
    }
    let started = driver.start();
    fold(&mut conversation, &mut asked, started);
    let methods: HashMap<String, String> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["dir"] == "out" && line["frame"]["id"].is_number())
        .map(|line| {
            (
                line["frame"]["id"].to_string(),
                line["frame"]["method"].as_str().unwrap().to_owned(),
            )
        })
        .collect();

    // when
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).unwrap();
        if value["call"] == "send" {
            let ids = SendIds {
                message_id: "user-1".into(),
                turn_id: "turn-1".into(),
            };
            let effects = driver.send(ids, value["text"].as_str().unwrap()).unwrap();
            fold(&mut conversation, &mut asked, effects);
        } else if value["dir"] == "in" {
            let mut frame = value["frame"].clone();
            if frame.get("method").is_none()
                && let Some(method) = methods.get(&frame["id"].to_string())
            {
                let Some(id) = asked.get(method) else {
                    continue; // the driver did not ask this
                };
                frame["id"] = id.clone();
            }
            let effects = driver.handle(&frame);
            fold(&mut conversation, &mut asked, effects);
        }
    }

    // then
    let snapshot = conversation.snapshot();
    let turn = snapshot.turn.as_ref().expect("the refused turn");
    assert_eq!(turn.status, TurnStatus::Failed);
    assert_eq!(turn.failure, Some(FailureKind::UsageLimit));
    assert_eq!(turn.retry_at_ms, Some(resets_at_s * 1000));
    assert!(snapshot.items.iter().any(|item| matches!(
        &item.body,
        ItemBody::Notice { level: super::NoticeLevel::Error, text }
            if text.contains("hit your usage limit")
    )));
}

#[test]
fn given_the_codex_daemon_run_should_hold_every_step_passing_with_what_the_model_saw() {
    // given: live_verify.py through a real daemon, pu CLI and codex
    // app-server, against a scripted Responses API (MOCK PROVIDER).
    let capture =
        include_str!("../../tests/fixtures/conversation/live/codex-daemon-live-verify.ndjson");
    let lines: Vec<Value> = capture
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let step = |name: &str| {
        lines
            .iter()
            .find(|line| line["step"].as_str().is_some_and(|s| s.contains(name)))
            .unwrap_or_else(|| panic!("no step {name}"))
    };

    // then: labelled, on the shipped kit, and every step passed
    assert!(
        lines[0]["note"]
            .as_str()
            .unwrap()
            .starts_with("MOCK PROVIDER")
    );
    assert_eq!(lines[0]["codex"], "codex-cli 0.173.0");
    assert!(lines[0]["build"].as_str().unwrap().contains("b6fa382"));
    assert_eq!(lines.len(), 19);
    for line in &lines[1..] {
        assert_eq!(line["result"], "PASS", "{}", line["step"]);
    }
    // No typed slash command reached the model as text.
    for line in &lines[1..] {
        for seen in line["model_saw"].as_array().unwrap() {
            let text = seen["last_user"].as_str().unwrap_or_default();
            assert!(
                !text.trim_start().starts_with('/'),
                "{}: {text}",
                line["step"]
            );
        }
    }
    // /model, /goal, /compact and /review typed as text ran natively.
    let typed = &step("typed as text")["commands"];
    assert_eq!(
        typed["/model"]["added"][0][2],
        "gpt-6.2-sol runs from the next turn."
    );
    assert_eq!(
        typed["/goal"]["goal"]["current"]["objective"],
        "Ship the add() test"
    );
    assert!(
        typed["/compact"]["added"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a[0] == "compaction")
    );
    assert_eq!(
        typed["/review"]["added"][1][2],
        "Code review started: Check the error handling"
    );
    // Every inventory command the driver neither runs nor leaves to the host
    // failed its receipt, with nothing sent to the model.
    let refused = step("Codex TUI commands the driver neither runs");
    let answers = refused["refused"].as_object().unwrap();
    assert_eq!(answers.len(), 61);
    for (name, answer) in answers {
        assert_eq!(answer["state"], "failed", "/{name}");
        assert!(
            answer["error"]
                .as_str()
                .unwrap()
                .starts_with(&format!("/{name} is a Codex terminal command")),
            "/{name}"
        );
    }
    assert_eq!(
        answers["ps"]["error"],
        "/ps is a Codex terminal command, not available in PurePoint: PurePoint does not list Codex's background terminals."
    );
    assert!(refused["model_saw"].as_array().unwrap().is_empty());
    // Fork and rewind (SES-B, SES-D) through the daemon.
    assert_eq!(step("SES-D")["files_kept"], true);
    assert_eq!(step("SES-D")["model_history_forgot_it"], true);
    assert_eq!(step("SES-B")["fork_history_user_messages"][0], "Say hi");
    // The usage limit fails the turn as one, with when it resets (VIS-E).
    let limit = &step("VIS-E")["turn"];
    assert_eq!(limit["failure"], "usage_limit");
    assert!(limit["retry_at_ms"].as_i64().is_some());
}
