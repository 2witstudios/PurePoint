//! A turn-finished trigger that stopped before finishing its step holds the
//! ones below it (TRIG-003).

use super::*;

impl Chat {
    /// Every message so far, by its first line, once nothing more happens.
    async fn all(&self) -> Vec<String> {
        self.settle().await;
        let snapshot = self.until("an idle chat", |s| !s.is_running()).await;
        first_lines(&snapshot).into_iter().map(Into::into).collect()
    }

    async fn stop(&self) {
        let stopped = within("stop", self.engine.handle_conversation_interrupt(&self.id)).await;
        assert!(matches!(stopped, Response::Ok), "{stopped:?}");
    }

    async fn prompts(&self, count: usize) {
        within("the prompts", async {
            while self.lines("prompts") < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }

    async fn remove(&self, id: &str) {
        let remove = json!({"type": "agent_trigger_remove", "trigger_id": id});
        triggers(self.ask(remove).await);
    }

    /// Turn a trigger off, remove it, or make it `other`.
    async fn edit(&self, id: &str, how: &str, other: &Value) {
        match how {
            "off" => self.set(id, TriggerSwitch::Off).await,
            "removed" => self.remove(id).await,
            _ => {
                let update = json!({"type": "agent_trigger_update", "trigger_id": id,
                                    "trigger": other});
                triggers(self.ask(update).await);
            }
        }
    }

    /// Press Retry on the last turn, once `id` is paused over it.
    async fn retry(&self, id: &str) {
        self.paused(id, PauseReason::TurnFailed).await;
        let retried = Box::pin(self.engine.handle_conversation_retry(&self.id));
        let retried = within("retry", retried).await;
        assert!(
            matches!(retried, Response::ConversationSent { .. }),
            "{retried:?}"
        );
    }

    async fn holds(&self, id: &str) -> bool {
        self.trigger(id).await.paused.is_some_and(|p| p.holds)
    }

    /// A check that has used its one round, above "push".
    async fn at_its_limit() -> (Self, Vec<String>) {
        let chat = Self::new().await;
        let specs = json!([
            limited(check("test -f fixed", "until_passes"), 1),
            send("push", "once"),
        ]);
        let ids = chat.add(specs).await;
        chat.paused(&ids[0], PauseReason::Limit).await;
        (chat, ids)
    }
}

const FAILED: &str = "`test -f fixed` failed with exit code 1.";

#[tokio::test]
async fn given_a_check_at_its_limit_should_hold_the_message_below_over_turns_and_restarts() {
    let (mut chat, ids) = Chat::at_its_limit().await;
    chat.say("one").await;
    assert_eq!(chat.all().await, [FAILED, "one"]);
    assert_eq!(
        chat.trigger(&ids[0]).await.status(0).as_deref(),
        Some("Paused: 1 round reached · those below wait for it")
    );
    chat.restart().await;
    chat.say("two").await;
    assert_eq!(chat.all().await, [FAILED, "one", "two"]);
    chat.paused(&ids[0], PauseReason::Limit).await;
    assert!(chat.trigger(&ids[1]).await.is_on());
}

#[tokio::test]
async fn given_a_preset_whose_check_is_at_its_limit_should_hold_its_message() {
    let chat = Chat::new().await;
    let save = json!({"type": "save_trigger_preset", "project_root": chat.pr(), "name": "ship",
                      "description": "", "scope": "local",
                      "triggers": [limited(check("test -f fixed", "until_passes"), 1),
                                   send("push", "once")]});
    let request = serde_json::from_value(save).unwrap();
    let saved = chat.engine.handle_request(request).await;
    assert!(matches!(saved, Response::Ok), "{saved:?}");
    let add = json!({"type": "agent_trigger_add_preset", "name": "ship"});
    let list = triggers(chat.ask(add).await).triggers;
    chat.paused(&list[0].id, PauseReason::Limit).await;
    chat.say("one").await;
    assert_eq!(chat.all().await, [FAILED, "one"]);
}

#[tokio::test]
async fn given_a_held_message_should_send_it_once_the_check_is_resumed_and_passes() {
    let (chat, ids) = Chat::at_its_limit().await;
    chat.say("one").await;
    chat.heard(&[FAILED, "one"]).await;
    // Still failing, it has a round again, and still holds.
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&[FAILED, "one", FAILED]).await;
    chat.paused(&ids[0], PauseReason::Limit).await;
    assert_eq!(chat.all().await, [FAILED, "one", FAILED]);
    chat.touch("fixed");
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&[FAILED, "one", FAILED, "push"]).await;
}

/// Letting go of a failing check must not send the "push" below it there and
/// then: that waits for the next finished turn.
#[tokio::test]
async fn given_the_check_that_holds_let_go_should_run_the_ones_below_after_the_next_turn() {
    let once = check("true", "once");
    let every = check("true", "every");
    let mut review = send("look", "every");
    review["event"] = json!("review");
    for (how, other) in [
        ("off", &Value::Null),
        ("removed", &Value::Null),
        ("changed", &once),
        ("changed", &every),
        ("changed", &review),
    ] {
        let (chat, ids) = Chat::at_its_limit().await;
        chat.say("one").await;
        assert_eq!(chat.all().await, [FAILED, "one"]);
        chat.edit(&ids[0], how, other).await;
        assert_eq!(chat.all().await, [FAILED, "one"], "{how} {other}");
        chat.say("two").await;
        chat.heard(&[FAILED, "one", "two", "push"]).await;
    }
}

/// The usual repair: the pause outlives the edit, and so does what waits.
#[tokio::test]
async fn given_the_command_of_the_check_that_holds_mended_should_send_the_message_on_resume() {
    let (chat, ids) = Chat::at_its_limit().await;
    chat.say("one").await;
    let mended = limited(check("true", "until_passes"), 1);
    chat.edit(&ids[0], "changed", &mended).await;
    assert!(chat.holds(&ids[0]).await);
    assert_eq!(chat.all().await, [FAILED, "one"]);
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&[FAILED, "one", "push"]).await;
}

#[tokio::test]
async fn given_a_check_still_trying_let_go_should_not_send_what_is_below_either() {
    let hold = check("echo HOLD; test -f fixed", "until_passes");
    for how in ["off", "removed", "changed"] {
        let chat = Chat::new().await;
        chat.say("HOLD").await;
        chat.running().await;
        let ids = chat.add(json!([hold.clone(), send("push", "once")])).await;
        chat.touch("release");
        chat.reaches(&ids[0], |t| t.round == 1).await;
        chat.acknowledged().await;
        chat.edit(&ids[0], how, &check("true", "once")).await;
        chat.touch("release");
        assert_eq!(chat.all().await.len(), 2, "{how}");
        chat.say("two").await;
        let pushed = |s: &Snapshot| !s.is_running() && first_lines(s).last() == Some(&"push");
        chat.until("the push", pushed).await;
    }
}

#[tokio::test]
async fn given_a_loop_whose_turn_failed_should_hold_the_ones_below_after_the_next_turn() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([send("BOOM", "until_done"), send("after", "every")]))
        .await;
    chat.paused(&ids[0], PauseReason::TurnFailed).await;
    chat.say("mine").await;
    assert_eq!(chat.all().await, ["BOOM", "mine"]);
    assert!(chat.holds(&ids[0]).await);
    chat.set(&ids[0], TriggerSwitch::Off).await;
    chat.say("again").await;
    chat.heard(&["BOOM", "mine", "again", "after"]).await;
}

#[tokio::test]
async fn given_a_message_whose_turn_failed_should_pause_and_hold_the_ones_below() {
    for repeat in ["once", "every"] {
        let chat = Chat::new().await;
        let ids = chat
            .add(json!([send("BOOM", repeat), send("after", "every")]))
            .await;
        chat.say("start").await;
        let paused = chat.paused(&ids[0], PauseReason::TurnFailed).await;
        assert!(paused.enabled);
        assert!(paused.paused.unwrap().detail.unwrap().contains("boom"));
        chat.say("mine").await;
        assert_eq!(chat.all().await, ["start", "BOOM", "mine"], "{repeat}");
    }
}

#[tokio::test]
async fn given_a_failed_message_retried_should_go_on_once_its_turn_completes() {
    for repeat in ["once", "every"] {
        let chat = Chat::new().await;
        let ids = chat
            .add(json!([send("BOOM", repeat), send("after", "every")]))
            .await;
        chat.say("start").await;
        let first = chat.paused(&ids[0], PauseReason::TurnFailed).await.paused;
        chat.retry(&ids[0]).await;
        chat.reaches(&ids[0], |t| t.paused.is_some() && t.paused != first)
            .await;
        chat.heard(&["start", "BOOM", "BOOM"]).await;
        assert!(chat.holds(&ids[0]).await);

        chat.touch("mended");
        chat.retry(&ids[0]).await;
        let heard = ["start", "BOOM", "BOOM", "BOOM", "after"];
        chat.heard(&heard).await;
        assert_eq!(chat.all().await, heard, "{repeat}");
        let done = chat.trigger(&ids[0]).await;
        assert_eq!(done.paused, None);
        assert_eq!(done.enabled, repeat == "every");
    }
}

#[tokio::test]
async fn given_a_failed_round_retried_should_go_on_with_the_next_round() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([limited(send("BOOM", "until_done"), 2)]))
        .await;
    chat.paused(&ids[0], PauseReason::TurnFailed).await;
    chat.touch("mended");
    chat.retry(&ids[0]).await;
    let paused = chat.reaches(&ids[0], |t| t.round == 2 && !t.is_on()).await;
    assert_eq!(paused.paused.unwrap().reason, PauseReason::Limit);
    assert_eq!(chat.all().await, ["BOOM", "BOOM", "BOOM"]);
}

#[tokio::test]
async fn given_a_look_while_a_retry_is_being_sent_should_not_take_it_for_lost() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([limited(send("BOOM", "until_done"), 2)]))
        .await;
    chat.paused(&ids[0], PauseReason::TurnFailed).await;
    chat.settle().await;
    chat.touch("mended");
    let live = chat.engine.live_chat(&chat.id).unwrap();
    // What Retry does, with a look at the triggers before the chat has the message.
    let sending = live.trigger_send.lock().await;
    let (id, request) = (ids[0].clone(), "trigger:retried");
    let own = chat
        .engine
        .change_triggers(chat.pr(), &chat.id, move |agent| {
            crate::engine::trigger_state::retried(agent, &id, request)
        })
        .await;
    assert_eq!(own.unwrap(), Some(true));
    chat.engine.watch_chat_triggers(&live);
    chat.settle().await;
    let message = live.message_to_retry().await.unwrap();
    let print = message.submission_fingerprint(None, false);
    let fifo = crate::chat::SubmitMode::Fifo;
    let sent = live.submit_tracked(request, print, message, fifo);
    within("the retry", sent).await.unwrap();
    drop(sending);
    chat.engine.watch_chat_triggers(&live);
    let paused = chat.reaches(&ids[0], |t| t.round == 2 && !t.is_on()).await;
    assert_eq!(paused.paused.unwrap().reason, PauseReason::Limit);
    assert_eq!(chat.all().await, ["BOOM", "BOOM", "BOOM"]);
}

/// A message ends its step only when its turn is over (REQ-TRIG-025).
#[tokio::test]
async fn given_a_message_let_go_during_its_turn_should_run_the_ones_below_after_the_next_turn() {
    for (repeat, how) in [
        ("once", "off"),
        ("every", "off"),
        ("once", "removed"),
        ("every", "changed"),
    ] {
        let chat = Chat::new().await;
        let ids = chat
            .add(json!([send("HOLD", repeat), send("after", "once")]))
            .await;
        chat.say("start").await;
        chat.prompts(2).await;
        chat.acknowledged().await;
        chat.reaches(&ids[0], |t| t.last.is_some()).await;
        chat.edit(&ids[0], how, &check("true", "once")).await;
        chat.touch("release");
        assert_eq!(chat.all().await, ["start", "HOLD"], "{repeat} {how}");
        chat.touch("release");
        chat.say("mine").await;
        chat.until("the one below", |s| {
            !s.is_running() && first_lines(s).last() == Some(&"after")
        })
        .await;
    }
}

#[tokio::test]
async fn given_a_pause_with_no_step_to_do_resumed_should_keep_the_step_below() {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([send("upper", "every"), send("lower", "every")]))
        .await;
    chat.settle().await;
    left_behind(&mut chat, |triggers| {
        for stored in &mut *triggers {
            stored.trigger.paused = Some(TriggerPause {
                reason: PauseReason::GitUnreadable,
                detail: None,
                at_ms: 1,
                holds: false,
            });
        }
        triggers[1].due = true;
    })
    .await;
    chat.set(&ids[1], TriggerSwitch::Resume).await;
    assert_eq!(chat.all().await, [""; 0]);
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&["lower"]).await;
}

/// The person's message waits behind the turn that fails, so its own end is
/// the only one left to see.
#[tokio::test]
async fn given_a_failed_turn_with_a_message_queued_behind_it_should_still_hold() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([
            send("HOLD BOOM", "until_done"),
            send("after", "every")
        ]))
        .await;
    chat.acknowledged().await;
    chat.say("mine").await;
    chat.touch("release");
    chat.paused(&ids[0], PauseReason::TurnFailed).await;
    assert_eq!(chat.all().await, ["HOLD BOOM", "mine"]);
}

#[tokio::test]
async fn given_a_restart_during_a_loops_turn_should_go_on_with_it_and_still_hold() {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([
            limited(send("HOLD", "until_done"), 2),
            send("after", "every")
        ]))
        .await;
    chat.acknowledged().await;
    chat.reaches(&ids[0], |t| t.round == 1).await;
    chat.restart().await;
    chat.reaches(&ids[0], |t| t.round == 2).await;
    chat.touch("release");
    chat.paused(&ids[0], PauseReason::Limit).await;
    chat.say("mine").await;
    assert_eq!(chat.all().await, ["HOLD", "HOLD", "mine"]);
}

#[tokio::test]
async fn given_a_restart_during_a_messages_turn_should_pause_it_and_hold_until_it_is_resumed() {
    cut_short(false).await;
}

#[tokio::test]
async fn given_a_suspension_during_a_messages_turn_should_pause_it_and_hold_until_it_is_resumed() {
    cut_short(true).await;
}

async fn cut_short(suspended: bool) {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([send("HOLD", "once"), send("after", "once")]))
        .await;
    chat.say("start").await;
    chat.prompts(2).await;
    chat.acknowledged().await;
    if suspended {
        chat.suspend().await;
        chat.settle().await;
        let resumed = chat.ask(json!({"type": "resume"})).await;
        assert!(
            matches!(resumed, Response::ResumeResult { .. }),
            "{resumed:?}"
        );
    } else {
        chat.restart().await;
    }
    let paused = chat.paused(&ids[0], PauseReason::CutShort).await;
    assert!(paused.enabled);
    assert!(chat.holds(&ids[0]).await);
    // Not sent again by itself, now or after the person's next turn.
    chat.say("mine").await;
    assert_eq!(chat.all().await, ["start", "HOLD", "mine"]);

    chat.touch("release");
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&["start", "HOLD", "mine", "HOLD", "after"])
        .await;
}

#[tokio::test]
async fn given_a_message_that_may_not_have_arrived_should_hold_and_be_sent_again_only_on_resume() {
    let mut chat = Chat::new().await;
    let ids = chat
        .add(json!([send("tidy", "once"), send("after", "once")]))
        .await;
    chat.settle().await;
    left_behind(&mut chat, |triggers| {
        triggers[0].sent = Some("trigger:lost".into());
        triggers[0].trigger.enabled = false;
        triggers[1].due = true;
    })
    .await;
    chat.paused(&ids[0], PauseReason::DeliveryUncertain).await;
    chat.say("mine").await;
    assert_eq!(chat.all().await, ["mine"]);
    chat.restart().await;
    assert_eq!(chat.all().await, ["mine"]);
    chat.set(&ids[0], TriggerSwitch::Resume).await;
    chat.heard(&["mine", "tidy", "after"]).await;
    assert_eq!(chat.all().await, ["mine", "tidy", "after"]);
}

#[tokio::test]
async fn given_a_loop_the_person_stopped_should_hold_nothing() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([send("HOLD", "until_done"), send("after", "every")]))
        .await;
    chat.acknowledged().await;
    chat.stop().await;
    chat.paused(&ids[0], PauseReason::Stopped).await;
    assert!(!chat.holds(&ids[0]).await);
    chat.say("mine").await;
    chat.heard(&["HOLD", "mine", "after"]).await;
}

#[tokio::test]
async fn given_a_messages_turn_the_person_stopped_should_not_pause_it_or_hold() {
    let chat = Chat::new().await;
    let ids = chat
        .add(json!([send("HOLD", "once"), send("after", "every")]))
        .await;
    chat.say("start").await;
    chat.prompts(2).await;
    chat.acknowledged().await;
    chat.stop().await;
    assert_eq!(chat.all().await, ["start", "HOLD"]);
    let stopped = chat.trigger(&ids[0]).await;
    assert!(!stopped.enabled && stopped.paused.is_none(), "{stopped:?}");
    chat.say("mine").await;
    chat.heard(&["start", "HOLD", "mine", "after"]).await;
}

#[tokio::test]
async fn given_a_loop_the_agent_reports_on_should_hold_when_stuck_and_let_go_when_done() {
    for report in ["stuck", "done"] {
        let chat = Chat::new().await;
        chat.add(json!([send("HOLD", "until_done"), send("after", "once")]))
            .await;
        chat.acknowledged().await;
        let request = json!({"type": "agent_trigger_report", "report": report});
        triggers(chat.ask(request).await);
        chat.touch("release");
        chat.heard(&["HOLD"]).await;
        chat.say("mine").await;
        if report == "done" {
            chat.heard(&["HOLD", "mine", "after"]).await;
        } else {
            assert_eq!(chat.all().await, ["HOLD", "mine"]);
        }
    }
}
