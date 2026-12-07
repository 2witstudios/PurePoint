//! Claude driven LIVE through a real PurePoint daemon
//! (`docs/research/cli-parity-audits/claude-capture-scripts/live_verify.py`,
//! real model). Each capture holds the stream-json frames the kit driver and
//! Claude exchanged, what the script asked the daemon for (`{"call": …}`),
//! and a summary of each Messages API request the pass-through proxy saw
//! (`{"call": "api_request", …}`: model, `thinking`, `output_config`, and the
//! reply's content blocks and text).
//!
//! These tests fold each capture through today's Claude driver and check the
//! claims the CLI-parity rows make about it.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::driver::open;
use super::{
    Conversation, Decision, Driver, DriverKind, Effect, HookOutcome, ItemBody, ItemStatus,
    OpenOptions, SendIds, Snapshot, Thread,
};

const EFFORT: &str =
    include_str!("../../tests/fixtures/conversation/live/claude-daemon-effort.ndjson");
const PARITY: &str =
    include_str!("../../tests/fixtures/conversation/live/claude-daemon-parity.ndjson");
const MODES: &str =
    include_str!("../../tests/fixtures/conversation/live/claude-daemon-modes.ndjson");

fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The request a control frame carries, without its request id.
fn control(frame: &Value) -> Value {
    frame["request"].clone()
}

fn is_out_control(line: &Value, subtype: &str) -> bool {
    line["dir"] == "out"
        && line["frame"]["type"] == "control_request"
        && line["frame"]["request"]["subtype"] == subtype
}

/// A capture folded through today's driver. The script's calls are done to
/// the driver as the daemon did them; Claude's frames are fed to it.
struct Live {
    driver: Box<dyn Driver>,
    conversation: Conversation,
    /// Every frame the driver wrote.
    writes: Vec<Value>,
    /// What the driver wrote for each answer, by Claude's request id.
    answers: BTreeMap<String, Value>,
}

impl Live {
    fn new() -> Self {
        let mut driver = open(
            DriverKind::Claude,
            OpenOptions {
                cwd: "/work".into(),
                ..OpenOptions::default()
            },
        );
        let conversation = Conversation::new(
            "ag-live",
            Thread {
                agent_version: None,
                driver: DriverKind::Claude,
                native_session_id: None,
                model: None,
            },
            driver.capabilities(),
        );
        let started = driver.start();
        let mut live = Live {
            driver,
            conversation,
            writes: Vec::new(),
            answers: BTreeMap::new(),
        };
        live.absorb(started);
        live
    }

    fn absorb(&mut self, effects: Vec<Effect>) -> Vec<Value> {
        let mut written = Vec::new();
        for effect in effects {
            match effect {
                Effect::Write(frame) => written.push(frame),
                Effect::Event(event) => {
                    self.conversation.apply(&event, 1_000);
                }
                _ => {}
            }
        }
        self.writes.extend(written.iter().cloned());
        written
    }

    fn feed(&mut self, line: &Value) {
        let effects = match line["call"].as_str() {
            Some("send") => {
                let n = self.snapshot().items.len();
                let ids = SendIds {
                    message_id: format!("user-{n}"),
                    turn_id: format!("turn-{n}"),
                };
                self.driver
                    .send(ids, line["text"].as_str().unwrap())
                    .unwrap_or_default()
            }
            Some("conversation_set_effort") => self
                .driver
                .set_effort(line["effort"].as_str().unwrap())
                .unwrap(),
            Some("conversation_set_model") => self
                .driver
                .set_model(line["model"].as_str().unwrap())
                .unwrap(),
            Some("conversation_set_setting") => self
                .driver
                .set_setting(
                    line["setting_id"].as_str().unwrap(),
                    line["value"].as_str().unwrap(),
                )
                .unwrap(),
            Some("conversation_respond") => {
                // The daemon's id is `<scope>:<Claude's id>`.
                let native = line["request_id"]
                    .as_str()
                    .unwrap()
                    .rsplit(':')
                    .next()
                    .unwrap()
                    .to_owned();
                let id = self
                    .snapshot()
                    .requests
                    .iter()
                    .find(|request| request.id.ends_with(&native))
                    .map(|request| request.id.clone())
                    .unwrap_or_else(|| panic!("no request {native} to answer"));
                let decision: Decision = serde_json::from_value(line["decision"].clone()).unwrap();
                let effects = self.driver.respond(&id, &decision).unwrap();
                let written = self.absorb(effects);
                let answer = written
                    .into_iter()
                    .find(|frame| frame["type"] == "control_response")
                    .unwrap_or_else(|| panic!("no answer written for {native}"));
                self.answers.insert(native, answer);
                return;
            }
            _ if line["dir"] == "in" => self.driver.handle(&line["frame"]),
            _ => return,
        };
        self.absorb(effects);
    }

    fn snapshot(&self) -> &Snapshot {
        self.conversation.snapshot()
    }
}

// ----- EFF-C: an effort change applies to the next real turn

#[test]
fn given_the_daemon_effort_capture_should_ask_the_same_question_at_low_then_max_and_think_only_at_max()
 {
    // given: the same question sent twice through `pu send`, after
    // `conversation_set_effort` low and then max
    let lines = lines(EFFORT);
    let sends: Vec<&str> = lines
        .iter()
        .filter(|line| line["call"] == "send")
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(sends.len(), 3, "{sends:?}");
    let question = sends[1];
    assert_eq!(
        sends[2], question,
        "the two effort turns ask the same thing"
    );
    let asked_for: Vec<&str> = lines
        .iter()
        .filter(|line| line["call"] == "conversation_set_effort")
        .map(|line| line["effort"].as_str().unwrap())
        .collect();
    assert_eq!(asked_for, ["low", "max"]);

    // then: the driver told Claude each level, and each turn's Messages
    // request carried it as `output_config.effort`
    let applied: Vec<(usize, &Value)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| is_out_control(line, "apply_flag_settings"))
        .map(|(n, line)| (n, &line["frame"]["request"]["settings"]["effortLevel"]))
        .collect();
    assert_eq!(
        applied.iter().map(|(_, level)| *level).collect::<Vec<_>>(),
        [&json!("low"), &json!("max")]
    );
    let requests: Vec<(usize, &Value)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line["call"] == "api_request" && line["last_user"] == question)
        .collect();
    assert_eq!(requests.len(), 2, "one model request per turn");
    let (low_at, low) = requests[0];
    let (max_at, max) = requests[1];
    assert_eq!(low["output_config"]["effort"], "low");
    assert_eq!(max["output_config"]["effort"], "max");
    assert!(applied[0].0 < low_at && low_at < applied[1].0 && applied[1].0 < max_at);

    // and the effect is visible: at low Claude answers with text alone; at
    // max it thinks first, and says so with `thinking_tokens` frames
    assert_eq!(low["reply"]["blocks"], json!(["text"]));
    assert_eq!(max["reply"]["blocks"], json!(["thinking", "text"]));
    let thinking_frames = |from: usize, to: usize| {
        lines[from..to]
            .iter()
            .filter(|line| line["frame"]["subtype"] == "thinking_tokens")
            .count()
    };
    assert_eq!(thinking_frames(applied[0].0, applied[1].0), 0);
    assert!(thinking_frames(applied[1].0, lines.len()) > 0);
    // Both full replies are kept, and both are right.
    for reply in [low, max] {
        assert!(
            reply["reply"]["text"].as_str().unwrap().contains("$0.05"),
            "{reply}"
        );
    }

    // when: today's driver folds the capture
    let mut live = Live::new();
    for line in &lines {
        live.feed(line);
    }

    // then: it asks for each level exactly as the daemon's driver did
    let written: Vec<Value> = live
        .writes
        .iter()
        .filter(|frame| frame["request"]["subtype"] == "apply_flag_settings")
        .map(control)
        .collect();
    let recorded: Vec<Value> = lines
        .iter()
        .filter(|line| is_out_control(line, "apply_flag_settings"))
        .map(|line| control(&line["frame"]))
        .collect();
    assert_eq!(written, recorded);
    // and the chat shows thinking in the max turn only, at the effort
    // Claude reports applying
    let snapshot = live.snapshot();
    let turn_of = |n: usize| {
        snapshot
            .items
            .iter()
            .filter(
                |item| matches!(&item.body, ItemBody::UserMessage { text, .. } if text == question),
            )
            .nth(n)
            .and_then(|item| item.turn_id.clone())
            .unwrap()
    };
    let thinking_turns: Vec<&str> = snapshot
        .items
        .iter()
        .filter(|item| matches!(item.body, ItemBody::Reasoning { .. }))
        .filter_map(|item| item.turn_id.as_deref())
        .collect();
    assert_eq!(thinking_turns, [turn_of(1)]);
    assert_eq!(snapshot.session.current_effort.as_deref(), Some("max"));
}

// ----- CL-F: an output style chosen in PurePoint reaches the model

#[test]
fn given_an_output_style_chosen_through_the_daemon_should_reach_claude_and_the_next_request() {
    // given
    let lines = lines(PARITY);
    let chosen = lines
        .iter()
        .position(|line| {
            line["call"] == "conversation_set_setting" && line["setting_id"] == "output_style"
        })
        .unwrap();
    assert_eq!(lines[chosen]["value"], "Explanatory");
    let next_send = chosen
        + lines[chosen..]
            .iter()
            .position(|line| line["call"] == "send")
            .unwrap();
    let after = next_send
        + 1
        + lines[next_send + 1..]
            .iter()
            .position(|line| line["call"] == "send")
            .unwrap();

    // when: today's driver folds the capture up to the turn after it
    let mut live = Live::new();
    for line in &lines[..after] {
        live.feed(line);
    }

    // then: the driver asks Claude for the style, as the daemon's driver did
    let asked =
        json!({"subtype": "apply_flag_settings", "settings": {"outputStyle": "Explanatory"}});
    assert!(live.writes.iter().any(|frame| control(frame) == asked));
    assert!(
        lines[chosen..next_send + 4]
            .iter()
            .any(|line| line["dir"] == "out" && control(&line["frame"]) == asked)
    );
    // Claude reports the style on its next `system/init`, and the chat shows
    // it as the current choice
    assert!(lines[next_send..after].iter().any(|line| {
        line["frame"]["subtype"] == "init" && line["frame"]["output_style"] == "Explanatory"
    }));
    let style = live
        .snapshot()
        .session
        .settings
        .iter()
        .find(|s| s.id == "output_style")
        .and_then(|setting| setting.current.clone());
    assert_eq!(style.as_deref(), Some("Explanatory"));
    // and the model got the style's instructions with that turn, not before
    let requests = |from: usize, to: usize| -> Vec<&Value> {
        lines[from..to]
            .iter()
            .filter(|line| line["call"] == "api_request")
            .map(|line| &line["has"])
            .collect()
    };
    assert!(
        requests(next_send, after)
            .iter()
            .all(|has| has.as_array().unwrap().contains(&json!("Explanatory")))
    );
    assert!(
        requests(0, chosen)
            .iter()
            .all(|has| !has.as_array().unwrap().contains(&json!("Explanatory")))
    );
}

// ----- CL-D: a hook that blocks a tool call

#[test]
fn given_a_live_blocking_hook_should_show_it_failed_with_what_it_said_next_to_a_passing_one() {
    // given: a PreToolUse hook on Bash that exits 2 for `forbidden`
    let lines = lines(PARITY);
    let blocking = lines
        .iter()
        .find(|line| {
            line["frame"]["subtype"] == "hook_response"
                && line["frame"]["stderr"]
                    .as_str()
                    .is_some_and(|stderr| stderr.contains("forbidden"))
        })
        .expect("a live hook_response that blocked");
    assert_eq!(blocking["frame"]["exit_code"], 2);

    // when
    let mut live = Live::new();
    for line in &lines {
        live.feed(line);
    }

    // then
    let hooks: Vec<(&ItemStatus, &Option<HookOutcome>, &str, &Option<i32>)> = live
        .snapshot()
        .items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Hook {
                output,
                outcome,
                exit_code,
                ..
            } => Some((&item.status, outcome, output.as_str(), exit_code)),
            _ => None,
        })
        .collect();
    assert!(
        hooks.iter().any(|(status, outcome, output, exit_code)| {
            **status == ItemStatus::Failed
                && **outcome == Some(HookOutcome::Error)
                && **exit_code == Some(2)
                && output.contains("Blocked by the project policy")
        }),
        "{hooks:?}"
    );
    assert!(
        hooks.iter().any(|(status, outcome, output, _)| {
            **status == ItemStatus::Completed
                && **outcome == Some(HookOutcome::Success)
                && output.contains("policy check passed")
        }),
        "{hooks:?}"
    );
}

// ----- CL-J: MCP questions answered, not refused

#[test]
fn given_live_mcp_questions_should_offer_a_form_and_a_page_and_answer_each_as_recorded() {
    // given
    let lines = lines(PARITY);
    let asked: Vec<&Value> = lines
        .iter()
        .filter(|line| line["frame"]["request"]["subtype"] == "elicitation")
        .map(|line| &line["frame"]["request"])
        .collect();
    assert_eq!(
        asked
            .iter()
            .map(|request| request["mode"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["form", "url"],
        "a form and a page to open, both from the live server"
    );

    // when: today's driver folds the capture and answers as the daemon did
    let mut live = Live::new();
    let mut page = None;
    for line in &lines {
        live.feed(line);
        if page.is_none() {
            page = live
                .snapshot()
                .requests
                .iter()
                .find(|request| request.url.is_some())
                .cloned();
        }
    }

    // then: the page is a request with its URL and Done, Decline and Cancel
    let page = page.expect("the page to open became a request");
    assert_eq!(
        page.url.as_deref(),
        Some("https://example.com/deploy/approve")
    );
    assert_eq!(
        page.options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["accept", "decline", "cancel"]
    );
    // and every answer (tool approvals, the form, the page) is written
    // exactly as the daemon's driver wrote it to Claude
    assert!(live.answers.len() >= 3, "{:?}", live.answers.keys());
    for (native, written) in &live.answers {
        let recorded = lines
            .iter()
            .find(|line| {
                line["dir"] == "out"
                    && line["frame"]["type"] == "control_response"
                    && line["frame"]["response"]["request_id"] == native.as_str()
            })
            .unwrap_or_else(|| panic!("no recorded answer to {native}"));
        assert_eq!(written, &recorded["frame"], "answer to {native}");
    }
    let contents: Vec<&Value> = live
        .answers
        .values()
        .map(|frame| &frame["response"]["response"])
        .filter(|response| response.get("action").is_some())
        .collect();
    assert!(contents.contains(
        &&json!({"action": "accept", "content": {"target": "staging", "notes": "live check"}})
    ));
    assert!(contents.contains(&&json!({"action": "accept"})));
}

#[test]
fn given_launch_args_with_chrome_and_rc_should_launch_claude_in_bypass_and_ask_it_for_remote_control()
 {
    // given: the daemon launched Claude from the launchArgs
    // `--dangerously-skip-permissions --chrome --rc` (`claude-daemon-modes`)
    let lines = lines(MODES);
    let argv: Vec<&str> = lines.iter().find(|line| line["call"] == "launch").unwrap()["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();

    // then: bypass as `--permission-mode`, and neither flag stream-json mode
    // ignores is on the command line
    let mode = argv.iter().position(|a| *a == "--permission-mode").unwrap();
    assert_eq!(argv[mode + 1], "bypassPermissions");
    for gone in [
        "--chrome",
        "--rc",
        "--remote-control",
        "--dangerously-skip-permissions",
    ] {
        assert!(!argv.contains(&gone), "{argv:?}");
    }

    // and: Remote Control went on through Claude's own request, and its
    // bridge connected
    let asked = lines
        .iter()
        .find(|line| is_out_control(line, "remote_control"))
        .expect("remote_control sent");
    assert_eq!(
        control(&asked["frame"]),
        json!({"subtype": "remote_control", "enabled": true})
    );
    let id = &asked["frame"]["request_id"];
    let reply = lines
        .iter()
        .find(|line| line["dir"] == "in" && line["frame"]["response"]["request_id"] == *id)
        .unwrap();
    assert_eq!(reply["frame"]["response"]["subtype"], "success");
    assert_eq!(
        reply["frame"]["response"]["response"]["session_url"],
        "https://claude.ai/code/session_01Scrubbed"
    );
    assert_eq!(
        reply["frame"]["response"]["response"]["connect_url"],
        "REDACTED"
    );
    let states: Vec<&str> = lines
        .iter()
        .filter(|line| line["frame"]["subtype"] == "bridge_state")
        .filter_map(|line| line["frame"]["state"].as_str())
        .collect();
    assert_eq!(states, ["ready", "connected"]);

    // and: Claude stayed in bypass at every turn, and asked once, for the
    // command its safety check stops
    let inits: Vec<&str> = lines
        .iter()
        .filter(|line| line["frame"]["subtype"] == "init")
        .filter_map(|line| line["frame"]["permissionMode"].as_str())
        .collect();
    assert!(inits.contains(&"bypassPermissions"));
    assert!(
        inits
            .iter()
            .all(|m| *m == "bypassPermissions" || *m == "plan"),
        "{inits:?}"
    );
    let asks: Vec<&Value> = lines
        .iter()
        .filter(|line| line["frame"]["request"]["subtype"] == "can_use_tool")
        .map(|line| &line["frame"]["request"])
        .collect();
    assert_eq!(asks.len(), 2, "the safety check and the plan");
    assert_eq!(asks[0]["decision_reason_type"], "safetyCheck");
    assert_eq!(asks[1]["tool_name"], "ExitPlanMode");
}
