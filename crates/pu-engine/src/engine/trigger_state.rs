//! What each thing that happens does to a chat's stored triggers. Nothing
//! here reads the chat, runs a check or sends a message: `trigger_executor`
//! does, and records the outcome through these.

use pu_core::protocol::TriggerSwitch;
use pu_core::types::{
    AgentEntry, MAX_WAITING, PauseReason, StoredTrigger, Trigger, TriggerAction, TriggerEvent,
    TriggerOccurrence, TriggerOutcome, TriggerPause, TriggerRepeat, TriggerResult, TriggerSend,
    TriggerSpec,
};

/// Keys a trigger remembers, so an occurrence reaches it once.
const REMEMBERED: usize = 256;

fn is_loop(stored: &StoredTrigger) -> bool {
    stored.trigger.spec.repeat.is_loop()
}

/// A loop that has started and has neither ended nor paused.
fn is_running_loop(stored: &StoredTrigger) -> bool {
    is_loop(stored) && stored.trigger.is_on() && (stored.trigger.round > 0 || stored.due)
}

fn on_turn(stored: &StoredTrigger) -> bool {
    stored.trigger.spec.event == TriggerEvent::TurnFinished
}

/// Pause a trigger that is on. One that is done, off or already paused stays
/// so. A step it had to do stays due, for when the person resumes it.
pub(super) fn pause(
    stored: &mut StoredTrigger,
    reason: PauseReason,
    detail: Option<String>,
    at_ms: i64,
) {
    if !stored.trigger.is_on() {
        return;
    }
    stored.trigger.paused = Some(TriggerPause {
        reason,
        detail,
        at_ms,
        holds: false,
    });
}

fn finish(stored: &mut StoredTrigger, outcome: TriggerOutcome, at_ms: i64) {
    stored.trigger.last = Some(TriggerResult { at_ms, outcome });
    match stored.trigger.spec.repeat {
        TriggerRepeat::Every => stored.due = false,
        TriggerRepeat::Once => {
            stored.due = false;
            stored.trigger.enabled = false;
        }
        // A loop stays due, holding the triggers below it, until it ends.
        TriggerRepeat::UntilPasses | TriggerRepeat::UntilDone => {
            if matches!(outcome, TriggerOutcome::Passed | TriggerOutcome::Done) {
                stored.due = false;
                stored.trigger.enabled = false;
            }
        }
    }
}

/// Add a trigger at the end of the list. A loop starts at once if the chat is
/// idle; `starting` says the chat has yet to get its first message.
pub(super) fn add(agent: &mut AgentEntry, spec: TriggerSpec, starting: bool) {
    let mut stored = StoredTrigger::from(Trigger::new(spec));
    stored.due = is_loop(&stored) && !starting;
    agent.triggers.push(stored);
}

/// New settings. One that now reacts to something else, or repeats another
/// way, starts over.
pub(super) fn update(stored: &mut StoredTrigger, spec: TriggerSpec) {
    let old = std::mem::replace(&mut stored.trigger.spec, spec);
    let new = &stored.trigger.spec;
    if (old.event, old.repeat) != (new.event, new.repeat) {
        forget_message(stored);
        clear_waiting(stored);
        stored.trigger.round = 0;
        stored.trigger.last = None;
        stored.trigger.paused = None;
        stored.due = stored.trigger.enabled && is_loop(stored);
    }
}

/// What becomes of the message it sent is no longer about this trigger.
fn forget_message(stored: &mut StoredTrigger) {
    stored.sending = None;
    stored.sent = None;
}

/// It has nothing left to tell.
fn clear_waiting(stored: &mut StoredTrigger) {
    stored.waiting.clear();
    stored.left_out = 0;
}

pub(super) fn switch(stored: &mut StoredTrigger, state: TriggerSwitch) {
    match state {
        TriggerSwitch::On if stored.trigger.is_on() => {}
        TriggerSwitch::On => {
            forget_message(stored);
            stored.trigger.enabled = true;
            stored.trigger.paused = None;
            stored.trigger.round = 0;
            stored.due |= is_loop(stored);
        }
        TriggerSwitch::Off => stored.switch_off(),
        TriggerSwitch::Resume => {
            let Some(pause) = stored.trigger.paused.take() else {
                return;
            };
            if pause.reason == PauseReason::Limit {
                stored.trigger.round = 0;
            }
            stored.due |= is_loop(stored);
        }
    }
}

/// The person switches the trigger at `at`. Only Off lets go of its step.
pub(super) fn set(agent: &mut AgentEntry, at: usize, state: TriggerSwitch) {
    if state == TriggerSwitch::Off {
        edit(agent, at, |stored| {
            switch(stored, state);
            true
        });
    } else {
        switch(&mut agent.triggers[at], state);
    }
}

/// The person edits the trigger at `at`: `change` answers whether it stays in
/// the list. Let go before it finished its step, it takes the pass with it, as
/// Stop does: the ones below act after the next finished turn, not now.
pub(super) fn edit(
    agent: &mut AgentEntry,
    at: usize,
    change: impl FnOnce(&mut StoredTrigger) -> bool,
) {
    let unfinished = |stored: &StoredTrigger| {
        // A message ends its step only when its turn is over. A loop is due
        // until it ends, and one that is done has let go already.
        let in_its_turn = stored.sent.is_some() && !is_loop(stored);
        let due = stored.trigger.is_on() && stored.due;
        on_turn(stored) && (stored.trigger.holds() || due || in_its_turn)
    };
    let stored = &mut agent.triggers[at];
    let was_unfinished = unfinished(stored);
    let stays = change(stored);
    let let_go = was_unfinished && !(stays && unfinished(stored));
    if !stays {
        agent.triggers.remove(at);
    }
    if let_go {
        for stored in agent.triggers.iter_mut().skip(at) {
            // One that holds keeps its own step, for when it is resumed.
            if on_turn(stored) && !stored.trigger.holds() {
                stored.due = false;
            }
        }
    }
}

/// Follow the chat's pull request (C2.5). For each of `specs`, in order: a
/// trigger on its event that is on is left alone; else one with exactly its
/// action and repeat is switched on or resumed; else it is added. A trigger
/// with another action is never touched.
pub(super) fn subscribe(agent: &mut AgentEntry, specs: Vec<TriggerSpec>) {
    for spec in specs {
        let same_event = |stored: &StoredTrigger| stored.trigger.spec.event == spec.event;
        if agent
            .triggers
            .iter()
            .any(|stored| same_event(stored) && stored.trigger.is_on())
        {
            continue;
        }
        let same = agent.triggers.iter_mut().find(|stored| {
            same_event(stored)
                && stored.trigger.spec.action == spec.action
                && stored.trigger.spec.repeat == spec.repeat
        });
        match same {
            Some(stored) if !stored.trigger.enabled => switch(stored, TriggerSwitch::On),
            Some(stored) => switch(stored, TriggerSwitch::Resume),
            None => add(agent, spec, false),
        }
    }
}

/// Something happened: each trigger on that event takes it, once. A finished
/// turn starts a new pass from the top of the list, also for one that holds
/// the ones below: they wait for its step. A suspended chat keeps
/// nothing (C3.4): false, and whoever told it gives it the state on resume.
/// A trigger keeps the newest [`MAX_WAITING`] events not yet being sent, and
/// counts the older ones it drops.
pub(super) fn occurred(agent: &mut AgentEntry, occurrence: &TriggerOccurrence) -> bool {
    if agent.suspended {
        return false;
    }
    if occurrence.event == TriggerEvent::TurnFinished {
        if agent.trigger_turn.as_ref() == Some(&occurrence.key) {
            return true;
        }
        agent.trigger_turn = Some(occurrence.key.clone());
    }
    for stored in &mut agent.triggers {
        let takes = stored.trigger.is_on() || stored.trigger.holds();
        if stored.trigger.spec.event != occurrence.event || !takes {
            continue;
        }
        if occurrence.event == TriggerEvent::TurnFinished {
            stored.due = true;
        } else if !stored.taken.contains(&occurrence.key) {
            stored.taken.push(occurrence.key.clone());
            if stored.taken.len() > REMEMBERED {
                stored.taken.remove(0);
            }
            stored.waiting.push(occurrence.clone());
            // Those a message is being handed over with stay, in front.
            let sending = stored.sending.as_ref().map_or(0, |send| send.events);
            let sending = sending.min(stored.waiting.len());
            if stored.waiting.len() - sending > MAX_WAITING {
                stored.waiting.remove(sending);
                stored.left_out += 1;
            }
        }
    }
    true
}

/// The person pressed Stop: running loops pause and the pass ends. One that
/// holds the ones below goes on doing so. False when there was nothing to stop.
pub(super) fn stopped(agent: &mut AgentEntry, at_ms: i64) -> bool {
    let mut any = false;
    for stored in &mut agent.triggers {
        if stored.trigger.holds() {
            // If it was being retried, it stays paused however that ends.
            if lost_its_turn(stored) {
                stored.sending = None;
            }
            continue;
        }
        if is_running_loop(stored) {
            pause(stored, PauseReason::Stopped, None, at_ms);
            any = true;
        } else if on_turn(stored) {
            // The person ended its message's turn: nothing cut that short.
            stored.sent = None;
        }
        any |= std::mem::take(&mut stored.due);
    }
    any
}

/// A turn failed: the running loop pauses, holding the ones below it, or
/// else the pass ends.
pub(super) fn turn_failed(agent: &mut AgentEntry, turn_id: &str, error: Option<&str>, at_ms: i64) {
    agent.trigger_turn = Some(turn_id.to_owned());
    for stored in &mut agent.triggers {
        if is_running_loop(stored) {
            let error = error.map(str::to_owned);
            pause(stored, PauseReason::TurnFailed, error, at_ms);
        }
        if stored.trigger.holds() {
            break;
        }
        stored.due = false;
    }
}

/// What the chat does next, now that it is idle.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    /// Send the messages of these triggers as one, by position.
    Send(Vec<usize>),
    Check(usize),
    /// This loop has used its rounds.
    GiveUp(usize),
}

/// Waiting pull request events go first: a loop would hold them until it ends.
/// Then the first turn-finished trigger with a step to do, unless one above it
/// holds it.
pub(super) fn next(agent: &AgentEntry) -> Option<Next> {
    let sends =
        |stored: &StoredTrigger| matches!(stored.trigger.spec.action, TriggerAction::Send { .. });
    let on = || {
        agent
            .triggers
            .iter()
            .enumerate()
            .filter(|(_, stored)| stored.trigger.is_on())
    };
    let waiting: Vec<usize> = on()
        .filter(|(_, stored)| !stored.waiting.is_empty() && sends(stored))
        .map(|(at, _)| at)
        .collect();
    if !waiting.is_empty() {
        return Some(Next::Send(waiting));
    }
    let (at, stored) = on()
        .find(|(_, stored)| !stored.waiting.is_empty())
        .or_else(|| {
            let triggers = agent.triggers.iter().enumerate();
            triggers
                .take_while(|(_, stored)| !stored.trigger.holds())
                .find(|(_, stored)| stored.trigger.is_on() && stored.due)
        })?;
    Some(if !sends(stored) {
        Next::Check(at)
    } else if out_of_rounds(stored) {
        Next::GiveUp(at)
    } else {
        Next::Send(vec![at])
    })
}

pub(super) fn out_of_rounds(stored: &StoredTrigger) -> bool {
    let limit = stored.trigger.spec.round_limit();
    limit.is_some_and(|limit| stored.trigger.round >= limit)
}

/// Whether what became of its message's turn is why it is paused.
fn lost_its_turn(stored: &StoredTrigger) -> bool {
    stored.trigger.paused.as_ref().is_some_and(|pause| {
        matches!(
            pause.reason,
            PauseReason::TurnFailed | PauseReason::CutShort | PauseReason::DeliveryUncertain
        )
    })
}

/// The person retries the last turn, which a message of the trigger `id`
/// started, as `request_id`. If that turn is why it is paused, the new one is
/// its own again, as it is for those told in the same message, which paused
/// with it. They stay paused until the chat has the message. False when the
/// retry is no trigger's.
pub(super) fn retried(agent: &mut AgentEntry, id: &str, request_id: &str) -> bool {
    let first = agent.triggers.iter().find(|it| it.trigger.id == id);
    let Some(pause) = first
        .filter(|stored| lost_its_turn(stored))
        .and_then(|stored| stored.trigger.paused.clone())
    else {
        return false;
    };
    for stored in &mut agent.triggers {
        if stored.trigger.paused.as_ref() == Some(&pause) {
            stored.sending = Some(TriggerSend {
                request_id: request_id.to_owned(),
                outcome: match stored.trigger.spec.action {
                    TriggerAction::Send { .. } => TriggerOutcome::Sent,
                    TriggerAction::Run { .. } => TriggerOutcome::Failed,
                },
                events: 0,
                left_out: 0,
            });
        }
    }
    true
}

/// The chat has the message sent as `request_id`, or never got it: then the
/// step is undone, to be tried again; one the person retried stays paused.
pub(super) fn handed_over(agent: &mut AgentEntry, request_id: &str, has_it: bool, at_ms: i64) {
    for stored in &mut agent.triggers {
        let Some(send) = stored.sending.take_if(|send| send.request_id == request_id) else {
            continue;
        };
        if !has_it {
            continue;
        }
        // Retried, its step is under way again, in the round it was in.
        let retried = lost_its_turn(stored);
        if retried {
            stored.trigger.paused = None;
        }
        // One the person has stopped since doesn't wait for how its turn ends.
        if stored.due || is_loop(stored) || !on_turn(stored) {
            stored.sent = Some(send.request_id);
        }
        // One that came after the message was written is still to be told.
        stored
            .waiting
            .drain(..send.events.min(stored.waiting.len()));
        // The message said how many were left out; any dropped since are
        // still to be said.
        stored.left_out -= send.left_out.min(stored.left_out);
        if is_loop(stored) && !retried {
            stored.trigger.round += 1;
        }
        // The agent may already have reported its loop done.
        if stored.trigger.enabled {
            finish(stored, send.outcome, at_ms);
        }
        if !stored.trigger.enabled {
            clear_waiting(stored);
        }
    }
}

/// Why a message did not do its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unfinished {
    pub reason: PauseReason,
    pub detail: Option<String>,
    /// The agent had the message: only its turn went wrong.
    pub delivered: bool,
}

/// The turn of the message sent as `request_id` is over. `unfinished` says
/// why, when the message did not do its work.
pub(super) fn settled(
    agent: &mut AgentEntry,
    request_id: &str,
    unfinished: Option<Unfinished>,
    at_ms: i64,
) {
    for stored in &mut agent.triggers {
        if stored.sent.take_if(|sent| sent == request_id).is_none() {
            continue;
        }
        let Some(unfinished) = &unfinished else {
            continue;
        };
        // A loop goes on with its next round after a turn cut short. A pull
        // request event has been told once the agent has the message.
        let cut_short = unfinished.reason == PauseReason::CutShort;
        let goes_on = if on_turn(stored) {
            cut_short && is_loop(stored)
        } else {
            cut_short || unfinished.delivered
        };
        if goes_on {
            continue;
        }
        // It switched off when it was sent, but it has not done its work.
        if stored.trigger.spec.repeat == TriggerRepeat::Once {
            stored.trigger.enabled = true;
        }
        if stored.trigger.is_on() {
            stored.due = on_turn(stored);
            pause(stored, unfinished.reason, unfinished.detail.clone(), at_ms);
        }
    }
}

pub(super) fn passed(stored: &mut StoredTrigger, at_ms: i64) {
    clear_waiting(stored);
    finish(stored, TriggerOutcome::Passed, at_ms);
}

/// The chat's triggers as clients see them: one that others wait for says so.
pub(super) fn shown(agent: &AgentEntry) -> Vec<Trigger> {
    let mut below = false;
    let mut triggers: Vec<_> = agent
        .triggers
        .iter()
        .rev()
        .map(|stored| {
            let mut trigger = stored.trigger.clone();
            let holds = below && trigger.holds();
            if let Some(pause) = &mut trigger.paused {
                pause.holds = holds;
            }
            below |= on_turn(stored) && trigger.is_on();
            trigger
        })
        .collect();
    triggers.reverse();
    triggers
}

/// Since when a loop is stuck, and the words that say why.
pub(super) fn stuck(agent: &AgentEntry, now_ms: i64) -> Option<(i64, String)> {
    agent.triggers.iter().find_map(|stored| {
        let pause = stored.trigger.paused.as_ref()?;
        let words = stored.trigger.status(now_ms)?;
        (pause.reason == PauseReason::Stuck).then_some((pause.at_ms, words))
    })
}

/// The agent says its loop is finished, or that it can't go on. Without an
/// ID, it means the loop that is running.
pub(super) fn reported(
    agent: &mut AgentEntry,
    trigger_id: Option<&str>,
    stuck: Option<Option<String>>,
    at_ms: i64,
) -> Result<(), &'static str> {
    let stored = agent
        .triggers
        .iter_mut()
        .find(|stored| match trigger_id {
            Some(id) => stored.trigger.id == id,
            None => is_running_loop(stored),
        })
        .filter(|stored| is_running_loop(stored))
        .ok_or("no loop is running in this chat")?;
    match stuck {
        Some(reason) => pause(stored, PauseReason::Stuck, reason, at_ms),
        None if stored.trigger.spec.repeat == TriggerRepeat::UntilPasses => {
            return Err(
                "this loop ends when its check passes; if it can't, say that you are stuck",
            );
        }
        None => finish(stored, TriggerOutcome::Done, at_ms),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chat_with(event: &str) -> AgentEntry {
        let spec = json!({"event": event, "repeat": "every",
                          "action": {"kind": "send", "message": {"text": "look"}}});
        let mut agent: AgentEntry = serde_json::from_value(json!({
            "id": "ag-1", "name": "a", "agentType": "claude", "status": "running",
            "startedAt": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        add(&mut agent, serde_json::from_value(spec).unwrap(), false);
        agent
    }

    fn review(key: impl Into<String>) -> TriggerOccurrence {
        TriggerOccurrence {
            event: TriggerEvent::Review,
            key: key.into(),
            facts: "> hi".into(),
        }
    }

    fn keys(stored: &StoredTrigger) -> Vec<&str> {
        stored.waiting.iter().map(|e| e.key.as_str()).collect()
    }

    #[test]
    fn given_a_subscription_should_resume_a_paused_trigger_and_leave_one_that_is_on() {
        let mut agent = chat_with("review");
        let specs = pu_core::types::pr_event_subscription();
        // A review trigger with other words is on: review is left alone.
        let review = agent.triggers[0].trigger.id.clone();
        // A paused copy of the subscription's checks_failed trigger.
        add(&mut agent, specs[0].clone(), false);
        pause(&mut agent.triggers[1], PauseReason::GithubFailures, None, 1);
        subscribe(&mut agent, specs.clone());
        let events: Vec<_> = agent
            .triggers
            .iter()
            .map(|stored| (stored.trigger.spec.event, stored.trigger.is_on()))
            .collect();
        assert_eq!(
            events,
            [
                (TriggerEvent::Review, true),
                (TriggerEvent::ChecksFailed, true),
                (TriggerEvent::Conflict, true),
            ]
        );
        assert_eq!(agent.triggers[0].trigger.id, review);
        let before = agent.triggers.clone();
        subscribe(&mut agent, specs);
        assert_eq!(agent.triggers, before);
    }

    #[test]
    fn given_a_suspended_chat_should_keep_nothing_and_say_so() {
        let mut agent = chat_with("review");
        agent.suspended = true;
        assert!(!occurred(&mut agent, &review("r1")));
        let stored = &agent.triggers[0];
        assert!(stored.waiting.is_empty() && stored.taken.is_empty());
        // Resumed, the same event is new to it.
        agent.suspended = false;
        assert!(occurred(&mut agent, &review("r1")));
        assert_eq!(keys(&agent.triggers[0]), ["r1"]);
    }

    #[test]
    fn given_more_than_twenty_waiting_events_should_keep_the_newest_twenty_and_count_the_rest() {
        let mut agent = chat_with("review");
        for n in 0..MAX_WAITING + 3 {
            assert!(occurred(&mut agent, &review(format!("r{n}"))));
        }
        let stored = &agent.triggers[0];
        assert_eq!(stored.waiting.len(), MAX_WAITING);
        assert_eq!(keys(stored).first(), Some(&"r3"));
        assert_eq!(keys(stored).last(), Some(&"r22"));
        assert_eq!(stored.left_out, 3);
        // A dropped event is still taken: it never comes back.
        assert!(occurred(&mut agent, &review("r0")));
        assert_eq!(agent.triggers[0].left_out, 3);
        assert_eq!(keys(&agent.triggers[0]).first(), Some(&"r3"));
    }

    /// A chat with a check at its limit, then a message, both on `turn_finished`.
    fn held() -> AgentEntry {
        let mut agent = chat_with("turn_finished");
        let check = json!({"event": "turn_finished", "repeat": "until_passes",
                           "action": {"kind": "run", "command": "false"}});
        add(&mut agent, serde_json::from_value(check).unwrap(), false);
        agent.triggers.swap(0, 1);
        pause(&mut agent.triggers[0], PauseReason::Limit, None, 1);
        agent
    }

    fn turn(agent: &mut AgentEntry, key: &str) {
        let finished = TriggerOccurrence {
            event: TriggerEvent::TurnFinished,
            key: key.into(),
            facts: String::new(),
        };
        assert!(occurred(agent, &finished));
    }

    #[test]
    fn given_the_list_reordered_should_hold_what_is_below_now() {
        let mut agent = held();
        turn(&mut agent, "t1");
        assert_eq!(next(&agent), None);
        agent.triggers.swap(0, 1);
        assert_eq!(next(&agent), Some(Next::Send(vec![0])));
        agent.triggers.swap(0, 1);
        assert_eq!(next(&agent), None);
    }

    #[test]
    fn given_every_pause_should_hold_unless_the_person_made_it() {
        for (reason, holds) in [
            (PauseReason::Limit, true),
            (PauseReason::Stuck, true),
            (PauseReason::TurnFailed, true),
            (PauseReason::CheckError, true),
            (PauseReason::DeliveryUncertain, true),
            (PauseReason::CutShort, true),
            (PauseReason::NoRetries, true),
            (PauseReason::ManifestTracked, true),
            (PauseReason::GitUnreadable, true),
            (PauseReason::Stopped, false),
        ] {
            let mut agent = held();
            agent.triggers[0].trigger.paused.as_mut().unwrap().reason = reason;
            turn(&mut agent, "t1");
            let below = (!holds).then(|| Next::Send(vec![1]));
            assert_eq!(next(&agent), below, "{reason:?}");
        }
    }

    #[test]
    fn given_pull_request_triggers_should_neither_hold_nor_be_held() {
        let mut agent = held();
        agent.triggers.extend(chat_with("review").triggers);
        turn(&mut agent, "t1");
        assert!(occurred(&mut agent, &review("r1")));
        assert_eq!(next(&agent), Some(Next::Send(vec![2])));

        let mut agent = chat_with("review");
        agent.triggers.extend(chat_with("turn_finished").triggers);
        pause(&mut agent.triggers[0], PauseReason::GithubFailures, None, 1);
        turn(&mut agent, "t1");
        assert_eq!(next(&agent), Some(Next::Send(vec![1])));
    }

    #[test]
    fn given_a_message_cut_short_should_pause_only_a_turn_finished_trigger() {
        for (event, pauses) in [("turn_finished", true), ("review", false)] {
            for delivered in [true, false] {
                let mut agent = chat_with(event);
                agent.triggers[0].sent = Some("trigger:1".into());
                let cut = Unfinished {
                    reason: PauseReason::CutShort,
                    detail: None,
                    delivered,
                };
                settled(&mut agent, "trigger:1", Some(cut), 1);
                assert_eq!(!agent.triggers[0].trigger.is_on(), pauses, "{event}");
            }
        }
    }

    #[test]
    fn given_a_retry_the_chat_never_got_or_the_person_stopped_should_stay_paused() {
        for stop in [false, true] {
            let mut agent = held();
            let first = &mut agent.triggers[0];
            first.trigger.paused.as_mut().unwrap().reason = PauseReason::TurnFailed;
            first.due = true;
            let id = first.trigger.id.clone();
            let before = agent.triggers.clone();
            assert!(retried(&mut agent, &id, "trigger:2"));
            if stop {
                stopped(&mut agent, 1);
            }
            handed_over(&mut agent, "trigger:2", stop, 1);
            assert_eq!(agent.triggers, before, "{stop}");
        }
    }

    #[test]
    fn given_a_failed_turn_below_a_hold_should_keep_what_is_held() {
        let mut agent = held();
        turn(&mut agent, "t1");
        turn_failed(&mut agent, "t2", None, 1);
        assert_eq!(next(&agent), None);
        assert!(agent.triggers[1].due);
    }

    #[test]
    fn given_stop_with_a_hold_should_end_what_was_held_and_say_so_once() {
        let mut agent = held();
        turn(&mut agent, "t1");
        assert!(stopped(&mut agent, 1));
        assert!(!stopped(&mut agent, 1));
        assert!(agent.triggers[0].due);
        switch(&mut agent.triggers[0], TriggerSwitch::Off);
        assert_eq!(next(&agent), None);
    }

    #[test]
    fn given_stop_as_a_message_is_handed_over_should_not_wait_for_how_its_turn_ends() {
        let mut agent = chat_with("turn_finished");
        turn(&mut agent, "t1");
        sending(&mut agent, 0);
        assert!(stopped(&mut agent, 1));
        handed_over(&mut agent, "trigger:1", true, 1);
        assert_eq!(agent.triggers[0].sent, None);
    }

    fn sending(agent: &mut AgentEntry, events: usize) {
        let left_out = agent.triggers[0].left_out;
        agent.triggers[0].sending = Some(pu_core::types::TriggerSend {
            request_id: "trigger:1".into(),
            outcome: TriggerOutcome::Sent,
            events,
            left_out,
        });
    }

    #[test]
    fn given_a_message_handed_over_should_keep_the_later_events_and_count_only_those_dropped_since()
    {
        let mut agent = chat_with("review");
        for n in 0..MAX_WAITING + 2 {
            occurred(&mut agent, &review(format!("r{n}")));
        }
        sending(&mut agent, MAX_WAITING);
        // While it is handed over, the twenty in it stay and don't count.
        for n in 0..MAX_WAITING + 1 {
            occurred(&mut agent, &review(format!("late{n}")));
        }
        let stored = &agent.triggers[0];
        assert_eq!(stored.waiting.len(), MAX_WAITING * 2);
        assert_eq!(keys(stored).first(), Some(&"r2"));
        assert_eq!(keys(stored)[MAX_WAITING], "late1");
        assert_eq!(stored.left_out, 3);
        handed_over(&mut agent, "trigger:1", true, 1);
        let stored = &agent.triggers[0];
        assert_eq!(keys(stored).first(), Some(&"late1"));
        assert_eq!(stored.waiting.len(), MAX_WAITING);
        // The message said 2; late0, dropped while it was handed over, is next.
        assert_eq!(stored.left_out, 1);
    }

    #[test]
    fn given_a_message_the_chat_never_got_should_keep_the_count() {
        let mut agent = chat_with("review");
        for n in 0..MAX_WAITING + 2 {
            occurred(&mut agent, &review(format!("r{n}")));
        }
        sending(&mut agent, MAX_WAITING);
        handed_over(&mut agent, "trigger:1", false, 1);
        let stored = &agent.triggers[0];
        assert_eq!(stored.left_out, 2);
        assert_eq!(stored.waiting.len(), MAX_WAITING);
    }

    #[test]
    fn given_a_trigger_switched_off_should_forget_its_left_out_count() {
        let mut agent = chat_with("review");
        for n in 0..MAX_WAITING + 1 {
            occurred(&mut agent, &review(format!("r{n}")));
        }
        switch(&mut agent.triggers[0], TriggerSwitch::Off);
        assert_eq!(agent.triggers[0].left_out, 0);
        assert!(agent.triggers[0].waiting.is_empty());
    }

    #[test]
    fn given_an_event_after_the_message_was_written_should_keep_it_unless_once_is_done() {
        for (repeat, left) in [("every", vec!["second"]), ("once", vec![])] {
            let spec = json!({"event": "review", "repeat": repeat,
                              "action": {"kind": "send", "message": {"text": "look"}}});
            let mut stored = StoredTrigger::from(pu_core::types::Trigger::new(
                serde_json::from_value(spec).unwrap(),
            ));
            stored.sending = Some(pu_core::types::TriggerSend {
                request_id: "trigger:1".into(),
                outcome: TriggerOutcome::Sent,
                events: 1,
                left_out: 0,
            });
            stored.waiting = ["first", "second"]
                .map(|key| TriggerOccurrence {
                    event: TriggerEvent::Review,
                    key: key.into(),
                    facts: String::new(),
                })
                .into();
            let mut agent: AgentEntry = serde_json::from_value(json!({
                "id": "ag-1", "name": "a", "agentType": "claude", "status": "running",
                "startedAt": "2026-01-01T00:00:00Z",
            }))
            .unwrap();
            agent.triggers = vec![stored];
            handed_over(&mut agent, "trigger:1", true, 1);
            let waiting = agent.triggers[0].waiting.iter();
            assert_eq!(
                waiting.map(|e| e.key.as_str()).collect::<Vec<_>>(),
                left,
                "{repeat}"
            );
        }
    }
}
