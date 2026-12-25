//! Chat triggers end to end, against a stand-in agent.

use std::path::PathBuf;
use std::sync::Arc;

use pu_core::protocol::{AgentTriggers, TriggerSwitch};
use pu_core::types::{
    PauseReason, StoredTrigger, Trigger, TriggerEvent, TriggerOccurrence, TriggerOutcome,
    TriggerPause, TriggerSend,
};
use serde_json::{Value, json};

use super::*;
use crate::engine_state::ProcessIdentity;
use crate::push::events::Kind;

mod checks;
mod holds;
mod tracked;

/// Answers any number of prompts. `HOLD` waits for the file `release`, `BOOM`
/// fails until there is a file `mended`, `ASK` asks for permission first. Every
/// prompt is counted in `prompts`.
const AGENT: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"session/new"'*|*'"session/load"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses\"}}" ;;
    *'"session/prompt"'*)
      echo prompt >> prompts
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"on it"}}}}'
      case "$line" in *HOLD*) while [ ! -f release ]; do sleep 0.02; done; rm release ;; esac
      case "$line" in *BOOM*) [ ! -f mended ] || line= ;; esac
      case "$line" in
        *BOOM*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32603,\"message\":\"boom\"}}" ;;
        *ASK*)
          asked=$id
          echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}}}'
          echo '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"ses","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}' ;;
        *) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
      esac ;;
    *'"perm-1"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$asked,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

struct Chat {
    engine: Arc<Engine>,
    root: PathBuf,
    id: String,
    _tmp: TempDir,
}

impl Chat {
    /// A chat that has had no turn yet.
    async fn new() -> Self {
        Self::with("acp", AGENT).await
    }

    /// The same, with another stand-in agent.
    async fn with(driver: &str, agent: &str) -> Self {
        let (engine, pr, tmp) = configured(driver, "").await;
        std::fs::write(tmp.path().join("agent.sh"), agent).unwrap();
        let engine = Arc::new(engine);
        engine.start_project_upkeep(None);
        let id = spawned(&engine, &pr, "").await;
        Self {
            engine,
            root: pr.into(),
            id,
            _tmp: tmp,
        }
    }

    fn pr(&self) -> &str {
        self.root.to_str().unwrap()
    }

    /// Send `request`, about this chat.
    async fn ask(&self, mut request: Value) -> Response {
        request["project_root"] = json!(self.pr());
        request["agent_id"] = json!(self.id);
        let what = request.to_string();
        let request = serde_json::from_value(request).unwrap();
        within(&what, Box::pin(self.engine.handle_request(request))).await
    }

    async fn until(&self, what: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        within(what, until(&self.engine, &self.id, done)).await
    }

    async fn list(&self) -> AgentTriggers {
        triggers(self.ask(json!({"type": "agent_triggers_get"})).await)
    }

    async fn trigger(&self, id: &str) -> Trigger {
        let list = self.list().await.triggers;
        list.into_iter().find(|trigger| trigger.id == id).unwrap()
    }

    /// Add triggers and answer their IDs.
    async fn add(&self, specs: Value) -> Vec<String> {
        let before = self.list().await.triggers.len();
        let request = json!({"type": "agent_trigger_add", "triggers": specs});
        let list = triggers(self.ask(request).await).triggers;
        list[before..].iter().map(|t| t.id.clone()).collect()
    }

    async fn set(&self, id: &str, state: TriggerSwitch) {
        let request = json!({"type": "agent_trigger_set", "trigger_id": id, "state": state});
        triggers(self.ask(request).await);
    }

    async fn say(&self, text: &str) {
        let sent = self.engine.handle_conversation_send(&self.id, text).await;
        assert!(
            matches!(sent, Response::ConversationSent { .. }),
            "{sent:?}"
        );
    }

    /// Wait until these are the messages so far, by their first lines, and
    /// the last one's turn is over.
    async fn heard(&self, expected: &[&str]) {
        let done = |s: &Snapshot| !s.is_running() && first_lines(s).len() >= expected.len();
        let snapshot = self.until(&format!("{expected:?}"), done).await;
        assert_eq!(first_lines(&snapshot), expected);
    }

    /// Wait until the agent has said it has the message of the running turn.
    async fn acknowledged(&self) {
        let has_it =
            |s: &Snapshot| s.is_running() && s.turn.as_ref().is_some_and(|turn| turn.acknowledged);
        self.until("an acknowledged turn", has_it).await;
    }

    async fn suspend(&self) {
        let request = Request::Suspend {
            project_root: self.pr().into(),
            target: SuspendTarget::Agent(self.id.clone()),
        };
        let response = within("suspend", self.engine.handle_request(request)).await;
        assert!(
            matches!(response, Response::SuspendResult { .. }),
            "{response:?}"
        );
    }

    async fn running(&self) {
        self.until("a running turn", Snapshot::is_running).await;
    }

    /// Wait until the trigger `id` is as `done` says.
    async fn reaches(&self, id: &str, done: impl Fn(&Trigger) -> bool) -> Trigger {
        for _ in 0..1000 {
            let trigger = self.trigger(id).await;
            if done(&trigger) {
                return trigger;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("trigger {id} is still {:?}", self.trigger(id).await);
    }

    /// Whether status shows the chat waiting on a question, as the apps read it.
    async fn asks_for_the_person(&self) -> bool {
        let report = status(&self.engine, self.pr(), &self.id).await;
        report.signal.is_some_and(|signal| {
            let mut asked = signal.pending_attention.iter();
            asked.any(|request| request.kind == AttentionKind::Question)
        })
    }

    async fn until_it_asks(&self) {
        within("the chat to ask", async {
            while !self.asks_for_the_person().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }

    async fn paused(&self, id: &str, reason: PauseReason) -> Trigger {
        let because = |t: &Trigger| t.paused.as_ref().map(|pause| pause.reason);
        let trigger = self.reaches(id, |t| t.paused.is_some()).await;
        assert_eq!(because(&trigger), Some(reason), "{trigger:?}");
        trigger
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.root.join(name), "").unwrap();
    }

    fn lines(&self, name: &str) -> usize {
        std::fs::read_to_string(self.root.join(name)).map_or(0, |text| text.lines().count())
    }

    async fn file(&self, name: &str) {
        for _ in 0..1000 {
            if self.root.join(name).exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no {name}");
    }

    /// Give anything that should not happen the time to happen.
    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    /// Stop the daemon and start another on the same project.
    async fn restart(&mut self) {
        self.reopen().await;
        self.engine.start_chat_recovery();
    }

    /// The same once startup recovery is over: it loads no chat after this.
    async fn reopen(&mut self) {
        self.engine.stop_all_chats(Duration::from_secs(5)).await;
        // The daemon that starts knows the project already.
        let registry = self._tmp.path().join("projects.json");
        let root = std::fs::canonicalize(&self.root).unwrap();
        let known = json!({"registered": [root], "removed": []});
        std::fs::write(&registry, known.to_string()).unwrap();
        self.engine = daemon(registry);
        self.open("init").await;
    }

    /// Open the project as a client does, with `init` or `reopen_project`.
    async fn open(&self, how: &str) {
        let request = json!({"type": how, "project_root": self.pr()});
        let request = serde_json::from_value(request).unwrap();
        let opened = self.engine.handle_request(request).await;
        assert!(matches!(opened, Response::InitResult { .. }), "{opened:?}");
    }
}

/// A daemon that keeps its projects in `registry`.
fn daemon(registry: PathBuf) -> Arc<Engine> {
    let engine = Arc::new(Engine::with_project_registry(registry).unwrap());
    engine.start_project_upkeep(None);
    engine
}

/// A wait that fails by name instead of hanging.
async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap_or_else(|_| panic!("still waiting for: {what}"))
}

fn triggers(response: Response) -> AgentTriggers {
    match response {
        Response::AgentTriggers(list) => list,
        other => panic!("expected AgentTriggers, got {other:?}"),
    }
}

fn messages(snapshot: &Snapshot) -> Vec<&str> {
    let items = snapshot.items.iter();
    items
        .filter_map(|item| match &item.body {
            ItemBody::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn first_lines(snapshot: &Snapshot) -> Vec<&str> {
    let messages = messages(snapshot).into_iter();
    messages.map(|text| text.lines().next().unwrap()).collect()
}

fn send(text: &str, repeat: &str) -> Value {
    json!({"event": "turn_finished", "action": {"kind": "send", "message": {"text": text}},
           "repeat": repeat})
}

fn check(command: &str, repeat: &str) -> Value {
    json!({"event": "turn_finished", "action": {"kind": "run", "command": command},
           "repeat": repeat})
}

fn limited(mut spec: Value, limit: u32) -> Value {
    spec["limit"] = json!(limit);
    spec
}

#[tokio::test]
async fn given_several_triggers_should_run_them_in_order_one_turn_at_a_time() {
    let chat = Chat::new().await;
    chat.say("HOLD").await;
    chat.running().await;
    let ids = chat
        .add(json!([
            send("tidy", "once"),
            check("test -f fixed", "until_passes"),
            send("report", "every"),
        ]))
        .await;
    chat.touch("release");
    // The check holds "report" until it passes.
    let headline = "`test -f fixed` failed with exit code 1.";
    let checking = chat.reaches(&ids[1], |t| t.round == 1).await;
    assert_eq!(checking.last.unwrap().outcome, TriggerOutcome::Failed);
    chat.touch("fixed");
    let passed = chat.reaches(&ids[1], |t| !t.enabled).await;
    assert_eq!(passed.last.unwrap().outcome, TriggerOutcome::Passed);
    let snapshot = chat
        .until("these messages", |s| {
            !s.is_running() && first_lines(s).contains(&"report")
        })
        .await;
    let heard = first_lines(&snapshot);
    assert_eq!(heard[..3], ["HOLD", "tidy", headline]);
    assert_eq!(heard.last(), Some(&"report"));
    assert!(
        heard[2..heard.len() - 1]
            .iter()
            .all(|text| *text == headline)
    );

    // `once` and the loop are over; `every` ignores the turn it started.
    chat.settle().await;
    let before = heard.len();
    chat.say("again").await;
    let snapshot = chat
        .until("these messages", |s| {
            !s.is_running() && messages(s).len() == before + 2
        })
        .await;
    assert_eq!(first_lines(&snapshot)[before..], ["again", "report"]);
    assert_eq!(chat.list().await.triggers.len(), 3);
}

#[tokio::test]
async fn given_a_trigger_added_after_a_turn_should_wait_for_the_next_one() {
    let chat = Chat::new().await;
    chat.say("before").await;
    chat.heard(&["before"]).await;
    chat.add(json!([send("tidy", "once")])).await;
    chat.settle().await;
    chat.heard(&["before"]).await;

    // Added while a turn runs, it fires when that turn ends.
    chat.say("HOLD").await;
    chat.running().await;
    chat.add(json!([send("report", "once")])).await;
    chat.touch("release");
    chat.heard(&["before", "HOLD", "tidy", "report"]).await;
}

#[tokio::test]
async fn given_a_loop_added_to_an_idle_chat_should_start_and_pause_at_its_limit() {
    let chat = Chat::new().await;
    let id = &chat
        .add(json!([limited(send("work", "until_done"), 2)]))
        .await[0];
    let paused = chat.paused(id, PauseReason::Limit).await;
    assert_eq!(paused.round, 2);
    chat.heard(&["work", "work"]).await;
    let snapshot = conversation(&chat.engine, &chat.id).await;
    let first = messages(&snapshot)[0].to_owned();
    assert!(first.contains("Round 1 of 2"), "{first}");
    assert!(first.contains("pu trigger done"), "{first}");
    assert!(first.contains("pu trigger stuck"), "{first}");

    // Resuming gives it its rounds again.
    chat.set(id, TriggerSwitch::Resume).await;
    chat.paused(id, PauseReason::Limit).await;
    chat.heard(&["work", "work", "work", "work"]).await;
}

#[tokio::test]
async fn given_the_agent_reports_on_its_loop_should_end_or_pause_it() {
    let chat = Chat::new().await;
    let report = |report: &str| json!({"type": "agent_trigger_report", "report": report, "reason": "no key"});
    assert_eq!(code(&chat.ask(report("done")).await), "INVALID_STATE");

    let id = &chat.add(json!([send("HOLD", "until_done")])).await[0];
    chat.running().await;
    triggers(chat.ask(report("stuck")).await);
    let stuck = chat.trigger(id).await;
    assert_eq!(stuck.paused.unwrap().detail.as_deref(), Some("no key"));
    let observed = chat.engine.push_observations().await;
    let events = crate::push::events::current(&observed, chrono::Utc::now().timestamp_millis());
    let question = events.iter().find(|event| event.kind == Kind::Question);
    assert_eq!(
        question.unwrap().preview.as_deref(),
        Some("Stuck: no key"),
        "{events:?}"
    );
    assert!(chat.asks_for_the_person().await);
    chat.touch("release");
    chat.heard(&["HOLD"]).await;
    chat.settle().await;
    chat.heard(&["HOLD"]).await;

    chat.set(id, TriggerSwitch::Resume).await;
    assert!(!chat.asks_for_the_person().await);
    chat.reaches(id, |t| t.round == 2).await;
    chat.running().await;
    triggers(chat.ask(report("done")).await);
    chat.touch("release");
    chat.heard(&["HOLD", "HOLD"]).await;
    chat.settle().await;
    chat.heard(&["HOLD", "HOLD"]).await;
    let done = chat.trigger(id).await;
    assert!(!done.enabled);
    assert_eq!(done.last.unwrap().outcome, TriggerOutcome::Done);

    // The agent's word never replaces a check.
    let id = &chat
        .add(json!([check("echo HOLD; false", "until_passes")]))
        .await[0];
    chat.reaches(id, |t| t.round == 1).await;
    assert_eq!(code(&chat.ask(report("done")).await), "INVALID_STATE");
    chat.touch("release");
}

#[tokio::test]
async fn given_a_restart_should_still_ask_for_the_person_until_the_stuck_loop_is_gone() {
    let mut chat = Chat::new().await;
    let id = chat
        .add(json!([send("HOLD", "until_done")]))
        .await
        .remove(0);
    chat.acknowledged().await;
    let stuck = json!({"type": "agent_trigger_report", "report": "stuck"});
    triggers(chat.ask(stuck).await);
    chat.restart().await;
    chat.until_it_asks().await;
    let remove = json!({"type": "agent_trigger_remove", "trigger_id": id});
    triggers(chat.ask(remove).await);
    assert!(!chat.asks_for_the_person().await);
}

/// A step reads the triggers, then says whether one is stuck. The person can
/// remove the loop in between.
#[tokio::test]
async fn given_a_stuck_loop_read_before_it_was_removed_should_not_ask_again() {
    let chat = Chat::new().await;
    let id = &chat.add(json!([send("HOLD", "until_done")])).await[0];
    chat.running().await;
    let stuck = json!({"type": "agent_trigger_report", "report": "stuck"});
    triggers(chat.ask(stuck).await);
    let live = chat.engine.live_chat(&chat.id).unwrap();
    let read = (chat.list().await.revision, live.stuck());
    assert!(read.1.is_some());
    let remove = json!({"type": "agent_trigger_remove", "trigger_id": id});
    triggers(chat.ask(remove).await);

    assert!(!live.set_stuck(read.0, read.1));

    assert!(!chat.asks_for_the_person().await);
    chat.touch("release");
}

#[tokio::test]
async fn given_a_stuck_loop_whose_agent_was_stopped_should_still_ask_after_a_restart() {
    let mut chat = Chat::new().await;
    chat.add(json!([send("HOLD", "until_done")])).await;
    chat.acknowledged().await;
    let stuck = json!({"type": "agent_trigger_report", "report": "stuck"});
    triggers(chat.ask(stuck).await);
    chat.touch("release");
    chat.heard(&["HOLD"]).await;
    // As it is after a while with nothing to do.
    chat.engine.live_chat(&chat.id).unwrap().stop().await;
    chat.restart().await;
    chat.until_it_asks().await;
}

#[tokio::test]
async fn given_stop_should_pause_the_loop_and_end_a_running_check() {
    let chat = Chat::new().await;
    let id = &chat.add(json!([send("HOLD", "until_done")])).await[0];
    chat.running().await;
    let stopped = within("stop", chat.engine.handle_conversation_interrupt(&chat.id)).await;
    assert!(matches!(stopped, Response::Ok), "{stopped:?}");
    chat.paused(id, PauseReason::Stopped).await;
    triggers(
        chat.ask(json!({"type": "agent_trigger_remove", "trigger_id": id}))
            .await,
    );

    let command = "touch checking; sleep 30; touch checked";
    let id = &chat.add(json!([check(command, "until_passes")])).await[0];
    chat.file("checking").await;
    let stopped = within("stop", chat.engine.handle_conversation_interrupt(&chat.id)).await;
    assert!(matches!(stopped, Response::Ok), "{stopped:?}");
    chat.paused(id, PauseReason::Stopped).await;
    // Nothing is left to stop.
    let again = within("stop", chat.engine.handle_conversation_interrupt(&chat.id)).await;
    assert!(matches!(again, Response::Error { .. }), "{again:?}");
}

#[tokio::test]
async fn given_the_only_trigger_switched_off_or_removed_should_end_its_running_check() {
    let off = json!({"type": "agent_trigger_set", "state": "off"});
    let remove = json!({"type": "agent_trigger_remove"});
    for mut request in [off, remove] {
        let chat = Chat::new().await;
        let command = "echo $$ > pid; mv pid checking; sleep 30";
        let id = &chat.add(json!([check(command, "until_passes")])).await[0];
        chat.file("checking").await;
        let pid = std::fs::read_to_string(chat.root.join("checking")).unwrap();
        let check = ProcessIdentity::capture(pid.trim().parse().unwrap()).unwrap();
        request["trigger_id"] = json!(id);
        let what = request.to_string();
        triggers(chat.ask(request).await);
        within(&what, async {
            while check.is_alive() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }
}

#[tokio::test]
async fn given_a_failed_turn_should_pause_the_loop_and_end_the_pass() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([send("BOOM", "until_done"), send("after", "every")]))
        .await;
    let paused = chat.paused(&ids[0], PauseReason::TurnFailed).await;
    assert!(paused.paused.unwrap().detail.unwrap().contains("boom"));
    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 1);
}

#[tokio::test]
async fn given_a_check_that_cannot_start_should_pause_and_say_why() {
    let chat = Chat::new().await;
    // No program takes a NUL in its arguments.
    let id = &chat.add(json!([check("true\0", "every")])).await[0];
    chat.say("start").await;
    let paused = chat.paused(id, PauseReason::CheckError).await;
    assert!(paused.paused.unwrap().detail.is_some());
    chat.heard(&["start"]).await;
}

#[tokio::test]
async fn given_a_message_from_the_person_mid_loop_should_go_first_and_keep_the_loop() {
    let chat = Chat::new().await;
    let id = &chat
        .add(json!([limited(send("HOLD", "until_done"), 2)]))
        .await[0];
    chat.running().await;
    chat.say("mine").await;
    chat.touch("release");
    let snapshot = chat
        .until("these messages", |s| messages(s).len() == 3)
        .await;
    assert_eq!(first_lines(&snapshot), ["HOLD", "mine", "HOLD"]);
    chat.reaches(id, |t| t.round == 2).await;
    chat.touch("release");
    chat.paused(id, PauseReason::Limit).await;
}

#[tokio::test]
async fn given_a_question_waiting_should_hold_the_loop_until_it_is_answered() {
    let chat = Chat::new().await;
    let id = &chat
        .add(json!([limited(send("ASK", "until_done"), 2)]))
        .await[0];
    chat.until("a question", |s| !s.requests.is_empty()).await;
    chat.settle().await;
    assert_eq!(chat.trigger(id).await.round, 1);
    allow(&chat.engine, &chat.id).await;
    chat.reaches(id, |t| t.round == 2).await;
    allow(&chat.engine, &chat.id).await;
    chat.paused(id, PauseReason::Limit).await;
}

#[tokio::test]
async fn given_a_suspended_chat_should_hold_its_triggers_until_it_is_resumed() {
    let chat = Chat::new().await;
    let id = &chat
        .add(json!([limited(send("HOLD", "until_done"), 2)]))
        .await[0];
    // The agent has the message: it has started to answer.
    chat.acknowledged().await;
    chat.suspend().await;
    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 1);
    let held = chat.trigger(id).await;
    assert!(held.is_on(), "{held:?}");

    let resumed = chat.ask(json!({"type": "resume"})).await;
    assert!(
        matches!(resumed, Response::ResumeResult { .. }),
        "{resumed:?}"
    );
    chat.reaches(id, |t| t.round == 2).await;
    chat.touch("release");
    chat.paused(id, PauseReason::Limit).await;
}

#[tokio::test]
async fn given_a_restart_while_its_message_is_with_the_agent_should_not_send_it_twice() {
    let mut chat = Chat::new().await;
    let id = &chat.add(json!([send("HOLD", "once")])).await[0];
    chat.say("start").await;
    within("the second prompt", async {
        while chat.lines("prompts") < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    chat.acknowledged().await;
    chat.restart().await;
    chat.settle().await;
    let snapshot = conversation(&chat.engine, &chat.id).await;
    let sent = first_lines(&snapshot)
        .iter()
        .filter(|m| **m == "HOLD")
        .count();
    assert_eq!(sent, 1);
    assert_eq!(chat.lines("prompts"), 2);
    chat.paused(id, PauseReason::CutShort).await;
    chat.touch("release");
}

/// What the daemon that kept one trigger per agent left mid-message.
#[tokio::test]
async fn given_an_old_trigger_with_its_message_in_flight_should_pause_it_and_hold_the_check() {
    let mut chat = Chat::new().await;
    let id = &chat.add(json!([send("HOLD", "once")])).await[0];
    chat.say("start").await;
    within("the second prompt", async {
        while chat.lines("prompts") < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    chat.acknowledged().await;
    // The agent can answer before the trigger's own record says it was sent.
    chat.reaches(id, |t| !t.enabled).await;
    chat.engine.stop_all_chats(Duration::from_secs(5)).await;
    let path = pu_core::paths::manifest_path(&chat.root);
    let mut manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let agent = &mut manifest["agents"][&chat.id];
    let sent = agent["triggers"][0]["sent"].clone();
    assert!(sent.is_string());
    let fields = agent.as_object_mut().unwrap();
    fields.retain(|field, _| !field.starts_with("trigger"));
    fields.extend(
        json!({
            "triggerName": "old", "triggerState": "active", "triggerSeqIndex": 0,
            "triggerCheckpoint": {"phase": "injection", "request_id": sent, "advance": true},
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    std::fs::write(&path, manifest.to_string()).unwrap();
    let triggers = pu_core::paths::triggers_dir(&chat.root);
    std::fs::create_dir_all(&triggers).unwrap();
    std::fs::write(
        triggers.join("old.yaml"),
        "name: old\non: agent_idle\nsequence:\n  - inject: HOLD\n  - gate: { run: 'echo run >> runs' }\n",
    )
    .unwrap();

    chat.restart().await;

    let list = chat.list().await.triggers;
    assert_eq!(list.len(), 2);
    chat.paused(&list[0].id, PauseReason::CutShort).await;
    chat.settle().await;
    assert_eq!((chat.lines("prompts"), chat.lines("runs")), (2, 0));
    chat.touch("release");
    chat.set(&list[0].id, TriggerSwitch::Resume).await;
    let passed = chat.reaches(&list[1].id, |t| !t.enabled).await;
    assert_eq!(passed.last.unwrap().outcome, TriggerOutcome::Passed);
    assert_eq!((chat.lines("prompts"), chat.lines("runs")), (3, 1));
}

/// v0.18.6 was killed while its failed check's message was on its way.
#[tokio::test]
async fn given_an_old_failed_checks_message_in_flight_should_pause_it_and_send_nothing_below() {
    let mut chat = Chat::new().await;
    chat.engine.stop_all_chats(Duration::from_secs(5)).await;
    let path = pu_core::paths::manifest_path(&chat.root);
    let mut manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let old = json!({
        "triggerName": "old", "triggerState": "gating", "triggerSeqIndex": 0, "triggerTotal": 1,
        "gateAttempts": 1,
        "triggerCheckpoint": {"phase": "injection", "request_id": "trigger:lost", "advance": false},
    });
    let agent = manifest["agents"][&chat.id].as_object_mut().unwrap();
    agent.extend(old.as_object().unwrap().clone());
    std::fs::write(&path, manifest.to_string()).unwrap();
    let folder = pu_core::paths::triggers_dir(&chat.root);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("old.yaml"),
        "name: old\non: agent_idle\nsequence:\n  - gate: { run: 'echo run >> runs; test -f fixed' }\n    inject: PUSH IT\n",
    )
    .unwrap();

    chat.restart().await;

    let list = chat.list().await.triggers;
    assert_eq!(list.len(), 2);
    chat.paused(&list[0].id, PauseReason::DeliveryUncertain)
        .await;
    chat.settle().await;
    assert_eq!((chat.lines("prompts"), chat.lines("runs")), (0, 0));
    chat.say("mine").await;
    chat.heard(&["mine"]).await;
    chat.settle().await;
    chat.heard(&["mine"]).await;
    // Resumed, it checks again before the message goes.
    chat.touch("fixed");
    chat.set(&list[0].id, TriggerSwitch::Resume).await;
    chat.heard(&["mine", "PUSH IT"]).await;
    assert_eq!(chat.lines("runs"), 1);
}

#[tokio::test]
async fn given_a_restart_during_a_check_should_run_the_check_again() {
    let mut chat = Chat::new().await;
    let command = "[ -f passes ]; found=$?; echo run >> runs; [ $found = 0 ] || sleep 30";
    let id = &chat.add(json!([check(command, "until_passes")])).await[0];
    chat.file("runs").await;
    chat.touch("passes");
    chat.restart().await;
    let passed = chat.reaches(id, |t| !t.enabled).await;
    assert_eq!(passed.last.unwrap().outcome, TriggerOutcome::Passed);
    assert_eq!(chat.lines("runs"), 2);
}

/// Restart with an agent program that isn't the one the person approved.
async fn restart_with_another_program(chat: &mut Chat) {
    let script = chat._tmp.path().join("agent.sh");
    let other = chat._tmp.path().join("other.sh");
    std::fs::write(&other, format!("touch changed-ran\n{AGENT}")).unwrap();
    std::fs::rename(other, script).unwrap();
    chat.restart().await;
}

#[tokio::test]
async fn given_a_restart_with_a_changed_program_should_still_run_the_check_again() {
    let mut chat = Chat::new().await;
    chat.say("hello").await;
    chat.heard(&["hello"]).await;
    let command = "[ -f passes ]; found=$?; echo run >> runs; [ $found = 0 ] || sleep 30";
    chat.add(json!([check(command, "until_passes")])).await;
    chat.say("again").await;
    chat.file("runs").await;
    chat.touch("passes");
    restart_with_another_program(&mut chat).await;
    // Asking for the chat would open it, so only look at the file.
    for _ in 0..1000 {
        if chat.lines("runs") == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(chat.lines("runs"), 2);
    assert!(!chat.root.join("changed-ran").exists());
}

#[tokio::test]
async fn given_a_restart_with_a_changed_program_should_leave_the_loop_for_the_person() {
    let mut chat = Chat::new().await;
    chat.say("hello").await;
    chat.heard(&["hello"]).await;
    let id = chat.add(json!([send("go on", "every")])).await.remove(0);
    chat.engine.stop_all_chats(Duration::from_secs(5)).await;
    pu_core::manifest::update_manifest(&chat.root, |mut manifest| {
        let agent = manifest.find_agent_mut(&chat.id).unwrap();
        agent
            .triggers
            .iter_mut()
            .for_each(|t| t.due = t.trigger.id == id);
        manifest
    })
    .unwrap();
    restart_with_another_program(&mut chat).await;
    // Said once: not again on a wake, nor after another restart.
    let said = |s: &Snapshot| {
        let notices = s.items.iter().filter(|item| {
            matches!(&item.body, ItemBody::Notice { text, .. } if text == crate::chat::PROGRAM_CHANGED)
        });
        notices.count()
    };
    let turn = chat.until("the notice", |s| said(s) == 1).await.turn;
    for wake in ["edit", "restart"] {
        if wake == "restart" {
            chat.restart().await;
        }
        chat.add(json!([check("true", "every")])).await;
        chat.settle().await;
        let snapshot = conversation(&chat.engine, &chat.id).await;
        assert_eq!(said(&snapshot), 1, "{wake}");
        assert_eq!(snapshot.turn, turn, "{wake}");
        assert_eq!(chat.trigger(&id).await.paused, None, "{wake}");
        assert!(!chat.root.join("changed-ran").exists(), "{wake}");
    }

    // Once the person uses the changed program, the loop goes on.
    chat.say("carry on").await;
    chat.until("the loop's message", |s| first_lines(s).contains(&"go on"))
        .await;
}

#[tokio::test]
async fn given_a_message_that_may_not_have_arrived_should_pause_and_never_resend() {
    let mut chat = Chat::new().await;
    let id = &chat.add(json!([send("work", "every")])).await[0];
    chat.settle().await;
    left_behind(&mut chat, |triggers| {
        triggers[0].sent = Some("trigger:lost".into());
    })
    .await;
    chat.paused(id, PauseReason::DeliveryUncertain).await;
    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 0);
}

/// The agent takes the message and says nothing before the daemon stops.
#[tokio::test]
async fn given_a_restart_with_a_loops_message_on_its_way_should_pause_it_and_send_nothing_below() {
    let silent = AGENT.replace(
        "echo prompt >> prompts",
        "echo prompt >> prompts; while [ -f silent ]; do sleep 0.02; done",
    );
    for spec in [send("work", "until_done"), check("false", "until_passes")] {
        let mut chat = Chat::with("acp", &silent).await;
        chat.touch("silent");
        let ids = chat.add(json!([spec, send("push", "once")])).await;
        chat.reaches(&ids[0], |t| t.round == 1).await;
        chat.file("prompts").await;
        chat.restart().await;
        std::fs::remove_file(chat.root.join("silent")).unwrap();
        chat.paused(&ids[0], PauseReason::DeliveryUncertain).await;
        chat.say("mine").await;
        let mine = |s: &Snapshot| !s.is_running() && first_lines(s).last() == Some(&"mine");
        chat.until("the person's turn", mine).await;
        chat.settle().await;
        let snapshot = conversation(&chat.engine, &chat.id).await;
        assert_eq!(first_lines(&snapshot)[1..], ["mine"]);
    }
}

/// As a killed daemon left it: the check failed, and its message may not have
/// arrived. The next daemon must not send the "push" below it.
#[tokio::test]
async fn given_a_failed_checks_message_that_may_not_have_arrived_should_not_send_what_is_below() {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([
            check("echo run >> runs; false", "until_passes"),
            send("push", "once")
        ]))
        .await;
    chat.reaches(&ids[0], |t| t.round == 1).await;
    left_behind(&mut chat, |triggers| {
        triggers[0].trigger.round = 1;
        triggers[0].trigger.paused = None;
        triggers[0].sent = Some("trigger:lost".into());
        triggers[1].due = true;
    })
    .await;
    chat.paused(&ids[0], PauseReason::DeliveryUncertain).await;
    let (runs, prompts) = (chat.lines("runs"), chat.lines("prompts"));
    chat.settle().await;
    assert_eq!((chat.lines("runs"), chat.lines("prompts")), (runs, prompts));
    let below = chat.trigger(&ids[1]).await;
    assert!(below.is_on() && below.last.is_none(), "{below:?}");
}

/// Change the stored triggers as a daemon that died would have left them.
async fn left_behind(chat: &mut Chat, change: impl FnOnce(&mut [StoredTrigger])) {
    chat.engine.stop_all_chats(Duration::from_secs(5)).await;
    pu_core::manifest::update_manifest(&chat.root, |mut manifest| {
        change(&mut manifest.find_agent_mut(&chat.id).unwrap().triggers);
        manifest
    })
    .unwrap();
    chat.restart().await;
}

#[tokio::test]
async fn given_a_crash_before_the_message_was_handed_over_should_send_it_once() {
    let mut chat = Chat::new().await;
    let id = chat.add(json!([send("tidy", "once")])).await.remove(0);
    chat.settle().await;
    left_behind(&mut chat, |triggers| {
        triggers[0].due = true;
        triggers[0].sending = Some(TriggerSend {
            request_id: "trigger:unsent".into(),
            outcome: TriggerOutcome::Sent,
            events: 0,
            left_out: 0,
        });
    })
    .await;
    let sent = chat.reaches(&id, |t| !t.enabled).await;
    assert_eq!(sent.last.unwrap().outcome, TriggerOutcome::Sent);
    chat.heard(&["tidy"]).await;
    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 1);
}

#[tokio::test]
async fn given_edits_while_a_loop_sends_should_never_call_a_message_lost() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([
            limited(send("work", "until_done"), 8),
            send("other", "every")
        ]))
        .await;
    // Every edit makes a step start over, so each round has its own time.
    let looping = async {
        for round in 1..=8 {
            chat.reaches(&ids[0], |t| t.round >= round).await;
        }
        chat.paused(&ids[0], PauseReason::Limit).await
    };
    tokio::pin!(looping);
    let paused = loop {
        tokio::select! {
            paused = &mut looping => break paused,
            () = async {
                chat.set(&ids[1], TriggerSwitch::Off).await;
                chat.set(&ids[1], TriggerSwitch::On).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
            } => {}
        }
    };
    assert_eq!(paused.round, 8);
    assert_eq!(chat.lines("prompts"), 8);
}

#[tokio::test]
async fn given_a_once_message_that_failed_should_stay_on_and_be_sent_when_it_is_resumed() {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([
            send("tidy", "once"),
            send("a", "every"),
            send("b", "every")
        ]))
        .await;
    chat.settle().await;
    left_behind(&mut chat, |triggers| {
        for stored in &mut *triggers {
            stored.sent = Some("trigger:lost".into());
        }
        triggers[0].trigger.enabled = false;
        triggers[1].trigger.enabled = false;
        triggers[2].trigger.paused = Some(TriggerPause {
            reason: PauseReason::CheckError,
            detail: None,
            at_ms: 1,
            holds: false,
        });
    })
    .await;
    let paused = chat.paused(&ids[0], PauseReason::DeliveryUncertain).await;
    assert!(paused.enabled);
    // One that was off stays off, and an earlier pause stays as it was.
    let off = chat.trigger(&ids[1]).await;
    assert!(!off.enabled && off.paused.is_none(), "{off:?}");
    chat.paused(&ids[2], PauseReason::CheckError).await;

    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 0);
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&["tidy"]).await;
}

#[tokio::test]
async fn given_a_switch_to_an_earlier_session_should_not_take_its_last_turn_as_new() {
    let chat = Chat::with("codex", crate::chat::FAKE_CODEX).await;
    let turns = || {
        let frames = std::fs::read_to_string(chat.root.join("frames")).unwrap();
        frames.matches(r#""method":"turn/start""#).count()
    };
    chat.say("first").await;
    chat.heard(&["first"]).await;
    let session = |s: &Snapshot| s.thread.native_session_id.clone();
    let first = session(&conversation(&chat.engine, &chat.id).await).unwrap();
    chat.say("/new").await;
    chat.until("a new session", |s| {
        !s.is_running() && session(s).is_some_and(|id| id != first)
    })
    .await;
    chat.add(json!([send("report", "every")])).await;
    chat.settle().await;
    chat.say(&format!("/resume {first}")).await;
    chat.until("the first session", |s| session(s).as_ref() == Some(&first))
        .await;
    chat.settle().await;
    assert_eq!(turns(), 1);

    chat.say("next").await;
    chat.heard(&["first", "next", "report"]).await;
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_stop_that_cannot_be_saved_should_not_send_again_and_pause_later() {
    use std::os::unix::fs::PermissionsExt;
    let chat = Chat::new().await;
    let id = &chat.add(json!([send("HOLD", "until_done")])).await[0];
    chat.acknowledged().await;
    chat.reaches(id, |t| t.round == 1).await;
    let manifest = pu_core::paths::manifest_path(&chat.root);
    let folder = manifest.parent().unwrap();
    let access = |mode| {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    access(0o555);
    let stopped = within("stop", chat.engine.handle_conversation_interrupt(&chat.id)).await;
    chat.settle().await;
    let (prompts, unsaved) = (chat.lines("prompts"), chat.trigger(id).await);
    access(0o755);
    assert!(matches!(stopped, Response::Ok), "{stopped:?}");
    assert!(unsaved.paused.is_none(), "the save did not fail");
    assert_eq!(prompts, 1);
    chat.paused(id, PauseReason::Stopped).await;
    assert_eq!(chat.lines("prompts"), 1);
}

#[tokio::test]
async fn given_a_message_queued_at_suspension_should_go_first_on_resume_and_free_the_loop() {
    let chat = Chat::new().await;
    let id = &chat
        .add(json!([limited(send("HOLD", "until_done"), 2)]))
        .await[0];
    chat.acknowledged().await;
    chat.say("mine").await;
    chat.suspend().await;
    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 1);

    chat.ask(json!({"type": "resume"})).await;
    chat.reaches(id, |t| t.round == 2).await;
    chat.touch("release");
    chat.paused(id, PauseReason::Limit).await;
    let snapshot = conversation(&chat.engine, &chat.id).await;
    assert_eq!(first_lines(&snapshot), ["HOLD", "mine", "HOLD"]);
}

#[tokio::test]
async fn given_a_failing_check_should_send_its_prompt_and_output_from_the_trigger() {
    let chat = Chat::new().await;
    let templates = pu_core::paths::templates_dir(&chat.root);
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(templates.join("fix.md"), "Fix {{BUG}}.").unwrap();
    let on_fail = |variables: Value| {
        let mut spec = check("echo why; exit 3", "once");
        spec["action"]["on_fail"] = json!({"prompt": "fix", "variables": variables});
        json!({"type": "agent_trigger_add", "triggers": [spec]})
    };
    let missing = chat.ask(on_fail(json!({}))).await;
    assert_eq!(code(&missing), "MISSING_VARIABLES");
    assert!(format!("{missing:?}").contains("BUG"), "{missing:?}");

    let added = triggers(chat.ask(on_fail(json!({"BUG": "the tests"}))).await);
    chat.say("start").await;
    chat.heard(&["start", "Fix the tests."]).await;
    let snapshot = conversation(&chat.engine, &chat.id).await;
    assert_eq!(
        messages(&snapshot)[1],
        "Fix the tests.\n\n`echo why; exit 3` failed with exit code 3.\n\n```\nwhy\n```"
    );
    let mut items = snapshot.items.iter().rev();
    let sender = items.find_map(|item| item.sender.clone()).unwrap();
    assert_eq!(sender.id.as_deref(), Some(added.triggers[0].id.as_str()));
    assert_eq!(sender.name.as_deref(), Some("Turn finishes"));
}

#[tokio::test]
async fn given_a_check_over_its_time_should_fail_with_the_output_so_far() {
    let chat = Chat::new().await;
    let mut spec = check("echo started; sleep 30", "once");
    spec["action"]["timeout_secs"] = json!(1);
    chat.add(json!([spec])).await;
    chat.say("start").await;
    chat.heard(&["start", "`echo started; sleep 30` timed out after 1 s."])
        .await;
    let snapshot = conversation(&chat.engine, &chat.id).await;
    assert!(messages(&snapshot)[1].contains("```\nstarted\n```"));
}

#[tokio::test]
async fn given_requests_about_triggers_should_edit_the_list_and_say_what_is_wrong() {
    let chat = Chat::new().await;
    let empty = chat.list().await;
    assert_eq!((empty.revision, empty.triggers.len()), (0, 0));

    let ids = chat
        .add(json!([send("a", "every"), send("b", "once")]))
        .await;
    let list = chat.list().await;
    assert!(list.revision > empty.revision);
    chat.set(&ids[0], TriggerSwitch::Off).await;
    assert!(!chat.trigger(&ids[0]).await.enabled);
    let request = json!({"type": "agent_trigger_update", "trigger_id": ids[1],
                         "trigger": send("c", "every")});
    let updated = triggers(chat.ask(request).await);
    assert_eq!(updated.triggers[1].id, ids[1]);
    assert_eq!(
        serde_json::to_value(&updated.triggers[1].spec).unwrap(),
        send("c", "every")
    );

    let summary = status(&chat.engine, chat.pr(), &chat.id)
        .await
        .triggers
        .unwrap();
    assert_eq!((summary.on, summary.paused), (1, 0));
    assert_eq!(summary.revision, updated.revision);

    for (request, expected) in [
        (
            json!({"type": "agent_trigger_add", "triggers": [limited(send("x", "once"), 3)]}),
            "INVALID_TRIGGER",
        ),
        (
            json!({"type": "agent_trigger_add", "triggers": [send("/new", "every")]}),
            "INVALID_TRIGGER",
        ),
        (
            json!({"type": "agent_trigger_update", "trigger_id": ids[1],
                   "trigger": send("/clear", "every")}),
            "INVALID_TRIGGER",
        ),
        (
            json!({"type": "agent_trigger_add_preset", "name": "none"}),
            "NOT_FOUND",
        ),
        (
            json!({"type": "agent_trigger_remove", "trigger_id": "tr-none"}),
            "NOT_FOUND",
        ),
        (
            json!({"type": "agent_trigger_set", "trigger_id": "tr-none", "state": "on"}),
            "NOT_FOUND",
        ),
    ] {
        assert_eq!(
            code(&chat.ask(request.clone()).await),
            expected,
            "{request}"
        );
    }
    assert_eq!(chat.list().await, updated);

    // Pull request events are taken, before the chat has a pull request.
    let mut review = send("x", "every");
    review["event"] = json!("review");
    let added = triggers(
        chat.ask(json!({"type": "agent_trigger_add", "triggers": [review]}))
            .await,
    );
    assert_eq!(added.triggers.len(), updated.triggers.len() + 1);
    assert_eq!(
        serde_json::to_value(&added.triggers.last().unwrap().spec).unwrap(),
        review
    );
    assert_eq!((added.pull_request, added.offer_pr_events), (None, false));
}

#[tokio::test]
async fn given_a_preset_should_add_its_triggers_to_a_chat_or_a_new_one() {
    let chat = Chat::new().await;
    let save = json!({"type": "save_trigger_preset", "project_root": chat.pr(), "name": "ship",
                      "description": "", "scope": "local",
                      "triggers": [send("tidy", "once"), check("true", "until_passes")]});
    let saved = chat
        .engine
        .handle_request(serde_json::from_value(save).unwrap())
        .await;
    assert!(matches!(saved, Response::Ok), "{saved:?}");
    let add = json!({"type": "agent_trigger_add_preset", "name": "ship"});
    assert_eq!(triggers(chat.ask(add).await).triggers.len(), 2);

    let mut spawn = json!({"type": "spawn", "project_root": chat.pr(), "agent": "fake",
                           "root": true, "prompt": "start", "trigger": "ship"});
    let request = serde_json::from_value(spawn.clone()).unwrap();
    let Response::SpawnResult { agent_id, .. } = chat.engine.handle_request(request).await else {
        panic!("not spawned");
    };
    let snapshot = until(&chat.engine, &agent_id, |s| {
        !s.is_running() && messages(s).len() == 2
    })
    .await;
    assert_eq!(first_lines(&snapshot), ["start", "tidy"]);

    spawn["mode"] = json!("terminal");
    let request = serde_json::from_value(spawn).unwrap();
    assert_eq!(
        code(&chat.engine.handle_request(request).await),
        "INVALID_ARGUMENT"
    );
}

#[tokio::test]
async fn given_a_mesh_peer_should_need_spawn_as_well_to_add_or_resume_a_command() {
    let chat = Chat::new().await;
    let mesh = crate::test_helpers::TestMesh::read_only();
    let sender = mesh.peer("sender", &["conversation_submit", "conversation_get"]);
    let runner = mesh.peer(
        "runner",
        &["conversation_submit", "conversation_get", "spawn"],
    );
    let reader = mesh.peer("reader", &["conversation_get"]);
    mesh.install(&chat.engine);
    let ask = async |peer: &crate::principal::Principal, mut request: Value| {
        request["project_root"] = json!(chat.pr());
        request["agent_id"] = json!(chat.id);
        let request = serde_json::from_value(request).unwrap();
        chat.engine.handle_request_as(peer, request).await
    };
    let refused = |response: Response| match response {
        Response::Error {
            code,
            detail: Some(detail),
            ..
        } => {
            assert_eq!(code, crate::principal::NOT_GRANTED);
            detail.op.unwrap()
        }
        other => panic!("{other:?}"),
    };
    let get = json!({"type": "agent_triggers_get"});
    let message = json!({"type": "agent_trigger_add", "triggers": [send("a", "every")]});
    let command = json!({"type": "agent_trigger_add", "triggers": [check("true", "every")]});

    triggers(ask(&reader, get).await);
    assert_eq!(
        refused(ask(&reader, message.clone()).await),
        "agent_trigger_add"
    );
    triggers(ask(&sender, message).await);
    assert_eq!(refused(ask(&sender, command.clone()).await), "spawn");
    let list = triggers(ask(&runner, command).await);
    let id = &list.triggers[1].id;
    let set = |state: &str| json!({"type": "agent_trigger_set", "trigger_id": id, "state": state});
    triggers(ask(&sender, set("off")).await);
    assert_eq!(refused(ask(&sender, set("on")).await), "spawn");
    triggers(ask(&runner, set("on")).await);
}

#[tokio::test]
async fn given_a_trigger_that_became_a_command_should_ask_for_spawn_when_it_is_switched_on() {
    let chat = Chat::new().await;
    let mesh = crate::test_helpers::TestMesh::read_only();
    let sender = mesh.peer("sender", &["conversation_submit"]);
    mesh.install(&chat.engine);
    let id = &chat.add(json!([send("a", "every")])).await[0];
    chat.set(id, TriggerSwitch::Off).await;
    let live = chat.engine.live_chat(&chat.id).unwrap();
    // The change waits its turn here, after anything read before it.
    let held = live.trigger_send.lock().await;
    let on = json!({"type": "agent_trigger_set", "project_root": chat.pr(),
                    "agent_id": chat.id, "trigger_id": id, "state": "on"});
    let on = serde_json::from_value(on).unwrap();
    let switching = chat.engine.handle_request_as(&sender, on);
    tokio::pin!(switching);
    tokio::select! {
        early = &mut switching => panic!("{early:?}"),
        () = chat.settle() => {}
    }
    let command = serde_json::from_value(check("true", "every")).unwrap();
    pu_core::manifest::update_manifest(&chat.root, |mut manifest| {
        let agent = manifest.find_agent_mut(&chat.id).unwrap();
        agent.triggers[0].trigger.spec = command;
        manifest
    })
    .unwrap();
    drop(held);
    let refused = within("the switch", switching).await;
    assert_eq!(code(&refused), crate::principal::NOT_GRANTED);
    assert!(!chat.trigger(id).await.enabled);
}

#[tokio::test]
async fn given_a_chat_not_loaded_since_a_restart_should_load_it_for_a_resumed_trigger() {
    let mut chat = Chat::new().await;
    let id = chat
        .add(json!([limited(send("work", "until_done"), 1)]))
        .await
        .remove(0);
    chat.paused(&id, PauseReason::Limit).await;
    chat.heard(&["work"]).await;
    chat.reopen().await;
    assert!(chat.engine.live_chat(&chat.id).is_none());
    chat.set(&id, TriggerSwitch::Resume).await;
    chat.reaches(&id, |t| t.round == 1).await;
    chat.heard(&["work", "work"]).await;
}

#[tokio::test]
async fn given_a_chat_spawned_with_a_loop_and_a_blank_prompt_should_start_the_loop() {
    let chat = Chat::new().await;
    let save = json!({"type": "save_trigger_preset", "project_root": chat.pr(), "name": "go",
                      "description": "", "scope": "local",
                      "triggers": [{"event": "turn_finished", "repeat": "until_done", "limit": 1,
                                    "action": {"kind": "send", "message": {"text": "work"}}}]});
    let saved = chat
        .engine
        .handle_request(serde_json::from_value(save).unwrap())
        .await;
    assert!(matches!(saved, Response::Ok), "{saved:?}");
    for prompt in ["", " \n"] {
        let spawn = json!({"type": "spawn", "project_root": chat.pr(), "agent": "fake",
                           "root": true, "prompt": prompt, "trigger": "go"});
        let request = serde_json::from_value(spawn).unwrap();
        let Response::SpawnResult { agent_id, .. } = chat.engine.handle_request(request).await
        else {
            panic!("not spawned");
        };
        let heard = until(&chat.engine, &agent_id, |s| !messages(s).is_empty()).await;
        assert_eq!(first_lines(&heard), ["work"], "{prompt:?}");
    }
}

#[tokio::test]
async fn given_a_client_that_uses_a_triggers_request_id_should_refuse_it() {
    let chat = Chat::new().await;
    for kind in ["conversation_submit", "conversation_submit_steered"] {
        let request = json!({"type": kind, "request_id": "trigger:mine", "text": "hi"});
        assert_eq!(code(&chat.ask(request).await), "INVALID_STATE", "{kind}");
    }
    chat.settle().await;
    assert_eq!(chat.lines("prompts"), 0);
}

#[tokio::test]
async fn given_stop_on_a_chat_without_triggers_should_leave_the_manifest_alone() {
    let chat = Chat::new().await;
    let manifest = pu_core::paths::manifest_path(&chat.root);
    let before = std::fs::read(&manifest).unwrap();
    let stopped = within("stop", chat.engine.handle_conversation_interrupt(&chat.id)).await;
    assert_eq!(code(&stopped), "INVALID_STATE");
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
    let live = chat.engine.live_chat(&chat.id).unwrap();
    assert!(live.trigger_changes.get().is_none());
}

fn git(folder: &std::path::Path, args: &[&str]) {
    let output = pu_core::git_env::git()
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[tokio::test]
async fn given_a_cloned_project_with_triggers_on_should_switch_them_off_and_run_nothing() {
    let mut chat = Chat::new().await;
    chat.add(json!([send("work", "every"), check("touch ran", "every")]))
        .await;
    chat.settle().await;
    chat.engine.stop_all_chats(Duration::from_secs(5)).await;
    pu_core::manifest::update_manifest(&chat.root, |mut manifest| {
        let agent = manifest.find_agent_mut(&chat.id).unwrap();
        agent.trigger_turn = Some("another".into());
        for stored in &mut agent.triggers {
            stored.due = true;
            stored.waiting.push(TriggerOccurrence {
                event: TriggerEvent::Review,
                key: "theirs".into(),
                facts: "theirs".into(),
            });
        }
        manifest
    })
    .unwrap();
    git(&chat.root, &["init", "-q", "-b", "main"]);
    git(&chat.root, &["add", "-f", "."]);
    git(&chat.root, &["commit", "-q", "-m", "init"]);

    let registry = chat._tmp.path().join("projects.json");
    let url = format!("file://{}", chat.pr());
    let clone = chat._tmp.path().join("clone");
    chat.engine = daemon(registry.clone());
    let cloned = chat
        .engine
        .clone_project(
            &crate::principal::Principal::Local,
            "c1",
            &url,
            clone.to_str().unwrap(),
            None,
        )
        .await;
    assert!(
        matches!(cloned, Response::CloneProjectResult { .. }),
        "{cloned:?}"
    );
    chat.root = std::fs::canonicalize(clone).unwrap();
    for start in ["added", "restarted"] {
        if start == "restarted" {
            chat.engine.stop_all_chats(Duration::from_secs(5)).await;
            chat.engine = daemon(registry.clone());
        }
        chat.engine.start_chat_recovery();
        let list = chat.list().await.triggers;
        assert_eq!(list.len(), 2, "{start}");
        assert!(list.iter().all(|trigger| !trigger.enabled), "{start}");
        // Open, with its triggers looked at, it still does nothing.
        conversation(&chat.engine, &chat.id).await;
        chat.settle().await;
        assert_eq!(chat.lines("prompts"), 0, "{start}");
        assert!(!chat.root.join("ran").exists(), "{start}");
    }

    // Out of Git and switched on by a person, one starts afresh.
    git(
        &chat.root,
        &["rm", "-q", "--cached", ".pu/manifest-v2.json"],
    );
    let id = chat.list().await.triggers[1].id.clone();
    chat.set(&id, TriggerSwitch::On).await;
    chat.settle().await;
    assert!(!chat.root.join("ran").exists());
    chat.say("start").await;
    chat.file("ran").await;
    chat.heard(&["start"]).await;
}

#[tokio::test]
async fn given_a_registered_project_should_keep_its_triggers_on_when_it_is_opened_again() {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([
            send("tidy", "every"),
            limited(send("work", "until_done"), 1)
        ]))
        .await;
    chat.heard(&["work"]).await;
    chat.paused(&ids[1], PauseReason::Limit).await;
    let before = chat.list().await;
    chat.restart().await;
    assert_eq!(chat.list().await, before);
    for how in ["init", "reopen_project"] {
        chat.open(how).await;
        assert_eq!(chat.list().await, before, "{how}");
    }
    assert!(before.triggers[0].is_on());
}

#[tokio::test]
async fn given_a_chat_that_cannot_open_should_still_answer_with_the_saved_change() {
    let mut chat = Chat::new().await;
    let id = chat
        .add(json!([limited(send("work", "until_done"), 1)]))
        .await
        .remove(0);
    chat.paused(&id, PauseReason::Limit).await;
    chat.heard(&["work"]).await;
    // Suspended, it stays so.
    chat.suspend().await;
    chat.set(&id, TriggerSwitch::Resume).await;
    chat.settle().await;
    let report = status(&chat.engine, chat.pr(), &chat.id).await;
    assert!(report.suspended);
    assert!(chat.trigger(&id).await.is_on());
    assert_eq!(chat.lines("prompts"), 1);

    chat.set(&id, TriggerSwitch::Off).await;
    let resumed = chat.ask(json!({"type": "resume"})).await;
    assert!(
        matches!(resumed, Response::ResumeResult { .. }),
        "{resumed:?}"
    );
    chat.reopen().await;
    std::fs::write(chat.root.join(".pu/config.yaml"), "agents: [").unwrap();
    chat.set(&id, TriggerSwitch::On).await;
    assert!(chat.engine.live_chat(&chat.id).is_none(), "it opened");
    assert!(chat.trigger(&id).await.is_on());
}

/// No reply shows more of a chat's triggers than the summary (C2.2).
#[tokio::test]
async fn given_a_worktree_chat_should_report_a_summary_and_never_its_triggers() {
    let chat = Chat::new().await;
    chat.add(json!([send("secret words", "every")])).await;
    pu_core::manifest::update_manifest(&chat.root, |mut manifest| {
        let agent = manifest.agents.shift_remove(&chat.id).unwrap();
        let path = chat.root.to_string_lossy();
        let mut worktree: pu_core::types::WorktreeEntry = serde_json::from_value(json!({
            "id": "wt-1", "name": "w", "path": path, "branch": "pu/w", "status": "active",
            "createdAt": "2026-01-01T00:00:00Z", "agents": {},
        }))
        .unwrap();
        worktree.agents.insert(chat.id.clone(), agent);
        manifest.worktrees.insert("wt-1".into(), worktree);
        manifest
    })
    .unwrap();
    let status = json!({"type": "status", "project_root": chat.pr()});
    let inventory = json!({"type": "inventory", "project_root": chat.pr(), "kind": "agents"});
    let mut seen = Vec::new();
    for request in [status, inventory] {
        let request = serde_json::from_value(request).unwrap();
        let reply = chat.engine.handle_request(request).await;
        seen.push(serde_json::to_value(reply).unwrap());
    }
    let agent = &seen[0]["worktrees"][0]["agents"][&chat.id];
    assert_eq!(agent["triggerSummary"]["on"], 1, "{agent}");
    assert_eq!(seen[1]["agents"][0]["triggers"]["on"], 1, "{}", seen[1]);
    for reply in &seen {
        let text = reply.to_string();
        assert!(!text.contains("secret words"), "{text}");
        assert!(
            !text.contains("triggerRevision") && !text.contains("triggerTurn"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn given_a_subscription_should_switch_on_or_add_one_trigger_per_event_and_touch_no_other() {
    let chat = Chat::new().await;
    let pr_trigger = |event: &str, text: &str| {
        json!({"event": event, "repeat": "every",
               "action": {"kind": "send", "message": {"text": text}}})
    };
    let ids = chat
        .add(json!([
            pr_trigger("checks_failed", "Fix the failing checks, then push."),
            pr_trigger("review", "My own words."),
        ]))
        .await;
    for id in &ids {
        chat.set(id, TriggerSwitch::Off).await;
    }
    let subscribe = json!({"type": "agent_pr_subscribe"});
    let first = triggers(chat.ask(subscribe.clone()).await).triggers;
    let on = |event: &str| -> Vec<String> {
        let mut matching = first
            .iter()
            .filter(|t| serde_json::to_value(t.spec.event).unwrap() == event && t.is_on());
        matching.by_ref().map(|t| t.id.clone()).collect()
    };
    // The same trigger, switched on again.
    assert_eq!(on("checks_failed"), [ids[0].clone()]);
    // One with other words is left off; the subscription's is added.
    let review = on("review");
    assert_eq!(review.len(), 1);
    assert_ne!(review[0], ids[1]);
    assert!(!first.iter().find(|t| t.id == ids[1]).unwrap().is_on());
    assert_eq!(on("conflict").len(), 1);
    assert_eq!(first.len(), 4);
    // Subscribing again changes nothing.
    let again = triggers(chat.ask(subscribe).await).triggers;
    assert_eq!(again, first);
}
