//! Replays recorded agent sessions through the drivers.
//!
//! The fixtures under `tests/fixtures/conversation/` are real frames captured
//! from each agent (claude 2.1.332, codex-cli 0.172.0, opencode 1.19.6) and
//! sanitized. Only the agent's side is stored; the test plays the client.

use serde_json::Value;

use super::driver::open;
use super::{
    Conversation, Decision, Driver, DriverKind, Effect, Event, ItemBody, ItemStatus, OpenOptions,
    OptionKind, RuntimeRequest, SendIds, Snapshot, TurnStatus,
};

struct Replay {
    driver: Box<dyn Driver>,
    conversation: Conversation,
    writes: Vec<Value>,
    requests: Vec<RuntimeRequest>,
}

impl Replay {
    fn new(kind: DriverKind, options: OpenOptions) -> Self {
        let mut driver = open(kind, options);
        let thread = super::Thread {
            driver: kind,
            native_session_id: None,
            model: None,
        };
        let conversation = Conversation::new("ag-test", thread, driver.capabilities());
        let effects = driver.start();
        let mut replay = Self {
            driver,
            conversation,
            writes: Vec::new(),
            requests: Vec::new(),
        };
        replay.absorb(effects);
        replay
    }

    fn absorb(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Write(frame) => self.writes.push(frame),
                Effect::Event(event) => {
                    if let Event::Request { request } = &event {
                        self.requests.push(request.clone());
                    }
                    self.conversation.apply(&event, 1_000);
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

    /// Feed every recorded frame, allowing each approval once as it appears.
    fn play(&mut self, fixture: &str) {
        for line in fixture.lines().filter(|l| !l.trim().is_empty()) {
            let frame: Value = serde_json::from_str(line).expect("fixture line is JSON");
            let effects = self.driver.handle(&frame);
            self.absorb(effects);
            let pending: Vec<RuntimeRequest> = self.conversation.snapshot().requests.clone();
            for request in pending {
                let allow = request
                    .options
                    .iter()
                    .find(|o| o.kind == OptionKind::AllowOnce)
                    .expect("an allow-once option");
                let decision = Decision {
                    option_id: Some(allow.id.clone()),
                    ..Decision::default()
                };
                let effects = self
                    .driver
                    .respond(&request.id, &decision)
                    .expect("response accepted");
                self.absorb(effects);
            }
        }
    }

    fn snapshot(&self) -> &Snapshot {
        self.conversation.snapshot()
    }

    fn bodies(&self) -> Vec<&ItemBody> {
        self.snapshot().items.iter().map(|i| &i.body).collect()
    }
}

fn options() -> OpenOptions {
    OpenOptions {
        cwd: "/work".into(),
        ..OpenOptions::default()
    }
}

const CLAUDE: &str = include_str!("../../tests/fixtures/conversation/claude-tools-approval.ndjson");
const CODEX: &str =
    include_str!("../../tests/fixtures/conversation/codex-unauthenticated-turn.ndjson");
const ACP: &str = include_str!("../../tests/fixtures/conversation/acp-opencode-tools.ndjson");

#[test]
fn given_a_recorded_claude_session_should_show_the_command_the_edit_and_the_reply() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options());
    replay.send("run a command, write a file, reply done");

    // when
    replay.play(CLAUDE);

    // then
    let s = replay.snapshot();
    assert_eq!(s.turn.as_ref().unwrap().status, TurnStatus::Completed);
    assert_eq!(
        s.thread.native_session_id.as_deref(),
        Some("8938824e-a894-4b01-ae58-0058a07627f4")
    );
    assert!(s.items.iter().all(|i| i.status == ItemStatus::Completed));
    let bodies = replay.bodies();
    assert!(matches!(bodies[0], ItemBody::UserMessage { .. }));
    assert!(matches!(
        bodies[1],
        ItemBody::Command { command, output, .. }
            if command == "echo hi-from-probe" && output == "hi-from-probe"
    ));
    assert!(matches!(
        bodies[2],
        ItemBody::FileChange { changes }
            if changes[0].path == "/work/note.txt" && changes[0].diff == "+hello\n"
    ));
    assert!(matches!(bodies[3], ItemBody::AssistantMessage { text } if text == "done"));
    assert_eq!(bodies.len(), 4);
}

#[test]
fn given_a_claude_permission_prompt_should_surface_it_and_send_the_decision_back() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options());
    replay.send("write a file");

    // when
    replay.play(CLAUDE);

    // then
    assert_eq!(
        replay.requests.len(),
        2,
        "one pending, then the same one resolved"
    );
    let asked = &replay.requests[0];
    assert_eq!(asked.detail, "/work/note.txt");
    assert_eq!(
        asked.item_id.as_deref(),
        Some("toolu_01DZ5wbz3GwndiPoRnhSZt9N")
    );
    let reply = replay
        .writes
        .iter()
        .find(|w| w["type"] == "control_response")
        .expect("a control response was written");
    assert_eq!(reply["response"]["request_id"], asked.id.as_str());
    assert_eq!(reply["response"]["response"]["behavior"], "allow");
    assert_eq!(
        reply["response"]["response"]["updatedInput"]["content"],
        "hello\n"
    );
    assert!(replay.snapshot().requests.is_empty());
}

#[test]
fn given_a_recorded_codex_session_without_a_login_should_end_the_turn_as_failed_with_the_reason() {
    // given
    let mut replay = Replay::new(DriverKind::Codex, options());
    replay.send("Reply with exactly: pong");

    // when
    replay.play(CODEX);

    // then
    let s = replay.snapshot();
    let turn = s.turn.as_ref().unwrap();
    assert_eq!(turn.status, TurnStatus::Failed);
    assert!(turn.error.as_deref().unwrap().contains("401 Unauthorized"));
    assert_eq!(
        s.thread.native_session_id.as_deref(),
        Some("01a22957-14ae-7b02-97f9-33dbd550f668")
    );
    assert_eq!(
        s.items.len(),
        1,
        "Codex's echo of the user message is not shown twice"
    );
    let methods: Vec<&str> = replay
        .writes
        .iter()
        .filter_map(|w| w["method"].as_str())
        .collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "thread/start", "turn/start"]
    );
    assert_eq!(
        replay.writes[3]["params"]["threadId"],
        "01a22957-14ae-7b02-97f9-33dbd550f668"
    );
}

#[test]
fn given_a_recorded_acp_session_should_show_reasoning_the_command_the_edit_and_the_reply() {
    // given
    let mut replay = Replay::new(DriverKind::Acp, options());
    replay.send("run a command, write a file, reply done");

    // when
    replay.play(ACP);

    // then
    let s = replay.snapshot();
    assert_eq!(s.turn.as_ref().unwrap().status, TurnStatus::Completed);
    assert_eq!(s.thread.model.as_deref(), Some("opencode/big-pickle"));
    assert!(s.items.iter().all(|i| i.status == ItemStatus::Completed));
    let bodies = replay.bodies();
    assert!(matches!(bodies[0], ItemBody::UserMessage { .. }));
    assert!(matches!(
        bodies[1],
        ItemBody::Reasoning { text } if text.ends_with("Let me start with the shell command.")
    ));
    assert!(matches!(
        bodies[2],
        ItemBody::Command { command, output, exit_code }
            if command == "echo hi-from-probe" && output == "hi-from-probe\n" && *exit_code == Some(0)
    ));
    assert!(matches!(bodies[3], ItemBody::Reasoning { .. }));
    assert!(matches!(
        bodies[4],
        ItemBody::FileChange { changes }
            if changes[0].path == "/work/note.txt" && changes[0].diff == "+hello\n"
    ));
    assert!(matches!(bodies[5], ItemBody::AssistantMessage { text } if text == "done"));
    assert_eq!(bodies.len(), 6);
}

#[test]
fn given_a_message_sent_while_a_turn_runs_should_hold_it_until_the_turn_ends() {
    // given
    let mut replay = Replay::new(DriverKind::Claude, options());
    replay.send("first");
    replay.send("second");
    let sent = |r: &Replay| r.writes.iter().filter(|w| w["type"] == "user").count();
    assert_eq!(sent(&replay), 1);

    // when
    replay.play(CLAUDE);

    // then
    assert_eq!(sent(&replay), 2);
    assert!(
        replay.snapshot().is_running(),
        "the second turn is now running"
    );
}

#[test]
fn given_an_agent_that_exits_mid_turn_should_fail_the_turn_rather_than_leave_it_running() {
    for kind in [DriverKind::Claude, DriverKind::Codex, DriverKind::Acp] {
        // given
        let mut replay = Replay::new(kind, options());
        replay.send("hello");
        let fixture = match kind {
            DriverKind::Claude => CLAUDE,
            DriverKind::Codex => CODEX,
            DriverKind::Acp => ACP,
        };
        let opening: String = fixture.lines().take(6).collect::<Vec<_>>().join("\n");
        replay.play(&opening);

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
    for kind in [DriverKind::Claude, DriverKind::Codex, DriverKind::Acp] {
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
    for kind in [DriverKind::Claude, DriverKind::Codex, DriverKind::Acp] {
        // given
        let mut replay = Replay::new(kind, options());
        replay.send("first");
        replay.send("second");

        // when
        let effects = replay.driver.closed(Some(1));
        let ended = effects
            .iter()
            .filter(|e| matches!(e, Effect::Event(Event::TurnEnded { .. })))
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
    for (kind, fixture, opened_after) in [(DriverKind::Codex, CODEX, 5), (DriverKind::Acp, ACP, 2)]
    {
        // given
        let mut replay = Replay::new(kind, options());
        replay.send("hello");
        let effects = replay.driver.interrupt();
        replay.absorb(effects);

        // when: the handshake completes
        let opening: String = fixture
            .lines()
            .take(opened_after)
            .collect::<Vec<_>>()
            .join("\n");
        replay.play(&opening);

        // then
        let turn = replay.snapshot().turn.as_ref().unwrap();
        assert_eq!(turn.status, TurnStatus::Interrupted, "{kind:?}");
        let sent = replay
            .writes
            .iter()
            .any(|w| matches!(w["method"].as_str(), Some("turn/start" | "session/prompt")));
        assert!(!sent, "{kind:?}: the message was never given to the agent");
    }
}
