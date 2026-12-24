//! Runs chats' triggers. Each chat with triggers has one task, woken when its
//! turn ends, a request is answered or its triggers change. While the chat is
//! idle, the task takes one step at a time: settle the message it sent, note
//! the turn that ended, then send the next message or run the next check.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pu_core::conversation::{
    Delivery, DeliveryState, Sender, SenderSource, TurnStatus, UserMessage,
};
use pu_core::error::PuError;
use pu_core::manifest;
use pu_core::types::{
    AgentEntry, AgentLocation, PauseReason, StoredTrigger, TriggerAction, TriggerEvent,
    TriggerOccurrence, TriggerOutcome, TriggerRepeat,
};
use tokio::sync::mpsc::Receiver;

use super::Engine;
use super::trigger_state::{self as state, Next};
use crate::chat::{ChatError, ChatSession, SubmitMode, TriggerView};
use crate::gate::CheckRun;

/// How long a chat's check may run when it doesn't say.
const CHECK_TIMEOUT: Duration = Duration::from_secs(600);

/// The most of a failed check's output its message quotes.
const QUOTED_OUTPUT: usize = 16 * 1024;

/// Whether the task has more to do now, or waits to be woken.
#[derive(PartialEq)]
enum Step {
    Again,
    Wait,
}

/// Whether nothing a step depends on has changed since `seen` was read.
fn is_same(agent: &AgentEntry, seen: &AgentEntry) -> bool {
    agent.suspended == seen.suspended
        && agent.triggers == seen.triggers
        && agent.trigger_turn == seen.trigger_turn
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Whether a sent message's turn is over, and why its trigger must pause.
/// `None` while the turn may still run.
fn settled(receipt: Option<&Delivery>) -> Option<Option<(PauseReason, Option<String>)>> {
    let Some(receipt) = receipt else {
        return Some(Some((PauseReason::DeliveryUncertain, None)));
    };
    if receipt.pending() {
        return None;
    }
    let error = receipt.error.clone();
    Some(match receipt.state {
        // The turn's own end says what it means for loops.
        DeliveryState::Completed | DeliveryState::Interrupted => None,
        DeliveryState::Failed if receipt.acknowledged => None,
        DeliveryState::Failed => Some((PauseReason::TurnFailed, error)),
        DeliveryState::Withdrawn => Some((PauseReason::Stopped, None)),
        _ => Some((PauseReason::DeliveryUncertain, error)),
    })
}

impl Engine {
    /// Start running this chat's triggers, or look at them again.
    pub(super) fn watch_chat_triggers(&self, chat: &Arc<ChatSession>) {
        let Some(engine) = self.chat_trigger_engine.get().cloned() else {
            return;
        };
        if let Some(changes) = chat.trigger_changes.get() {
            let _ = changes.try_send(());
            return;
        }
        let (changes, mut changed) = tokio::sync::mpsc::channel(1);
        if chat.trigger_changes.set(changes).is_err() {
            return;
        }
        let chat = Arc::downgrade(chat);
        tokio::spawn(async move {
            loop {
                {
                    let (Some(engine), Some(chat)) = (engine.upgrade(), chat.upgrade()) else {
                        break;
                    };
                    let mut step = Step::Again;
                    while step == Step::Again && !engine.chat_shutdown.load(Ordering::Acquire) {
                        step = engine.trigger_step(&chat, &mut changed).await;
                    }
                }
                if changed.recv().await.is_none() {
                    break;
                }
            }
        });
    }

    /// The one way in for everything triggers react to. An occurrence whose
    /// key a trigger has already taken is ignored.
    pub(super) async fn publish_trigger_event(
        &self,
        project_root: &str,
        agent_id: &str,
        occurrence: TriggerOccurrence,
    ) -> Result<(), PuError> {
        self.change_triggers(project_root, agent_id, move |agent| {
            state::occurred(agent, &occurrence);
        })
        .await?;
        if let Some(chat) = self.live_chat(agent_id) {
            self.watch_chat_triggers(&chat);
        }
        Ok(())
    }

    /// The person pressed Stop. True when that stopped a loop or a check.
    pub(super) async fn stop_chat_triggers(&self, chat: &Arc<ChatSession>) -> bool {
        let stopped = self
            .change_triggers(&chat.project_root, &chat.agent_id, |agent| {
                state::stopped(agent, now())
            })
            .await;
        self.watch_chat_triggers(chat);
        stopped.unwrap_or_else(|error| {
            tracing::warn!(agent = %chat.agent_id, %error, "could not pause triggers");
            None
        }) == Some(true)
    }

    /// Change an agent's triggers under the manifest lock and tell clients.
    /// `None` when there is no such agent.
    pub(super) async fn change_triggers<T: Send + 'static>(
        &self,
        project_root: &str,
        agent_id: &str,
        change: impl FnOnce(&mut AgentEntry) -> T + Send + 'static,
    ) -> Result<Option<T>, PuError> {
        let root = PathBuf::from(project_root);
        let id = agent_id.to_owned();
        let result = tokio::task::spawn_blocking(move || {
            let mut result = None;
            manifest::update_manifest(&root, |mut manifest| {
                if let Some(agent) = manifest.find_agent_mut(&id) {
                    let shown = |agent: &AgentEntry| -> Vec<_> {
                        let triggers = agent.triggers.iter();
                        triggers.map(|stored| stored.trigger.clone()).collect()
                    };
                    let before = shown(agent);
                    result = Some(change(agent));
                    if shown(agent) != before {
                        agent.trigger_revision += 1;
                    }
                }
                manifest
            })?;
            Ok::<_, PuError>(result)
        })
        .await
        .map_err(|error| PuError::Io(std::io::Error::other(error)))??;
        self.notify_status_change(project_root).await;
        Ok(result)
    }

    /// The chat's manifest entry and folder, while its triggers may act.
    async fn triggered_agent(&self, chat: &Arc<ChatSession>) -> Option<(AgentEntry, PathBuf)> {
        if !self
            .live_chat(&chat.agent_id)
            .is_some_and(|live| Arc::ptr_eq(&live, chat))
        {
            return None;
        }
        let manifest = self.read_manifest_async(&chat.project_root).await.ok()?;
        let (agent, cwd) = match manifest.find_agent(&chat.agent_id)? {
            AgentLocation::Root(agent) => (agent, PathBuf::from(&chat.project_root)),
            AgentLocation::Worktree { agent, worktree } => (agent, PathBuf::from(&worktree.path)),
        };
        (!agent.triggers.is_empty()).then(|| (agent.clone(), cwd))
    }

    /// Record a step, unless the triggers changed since `seen`.
    async fn record_step(
        &self,
        chat: &ChatSession,
        seen: &AgentEntry,
        change: impl FnOnce(&mut AgentEntry) + Send + 'static,
    ) -> Step {
        let seen = seen.clone();
        let recorded = self
            .change_triggers(&chat.project_root, &chat.agent_id, move |agent| {
                if is_same(agent, &seen) {
                    change(agent);
                }
            })
            .await;
        match recorded {
            Ok(_) => Step::Again,
            Err(error) => {
                tracing::warn!(agent = %chat.agent_id, %error, "trigger state could not be saved");
                Step::Wait
            }
        }
    }

    async fn trigger_step(&self, chat: &Arc<ChatSession>, changed: &mut Receiver<()>) -> Step {
        let Some((agent, cwd)) = self.triggered_agent(chat).await else {
            return Step::Wait;
        };
        if let Some(request) = agent.triggers.iter().find_map(|stored| stored.sent.clone()) {
            let receipt = match chat.trigger_receipt(&request).await {
                Ok(receipt) => receipt,
                Err(error) => {
                    tracing::warn!(agent = %chat.agent_id, %error, "trigger receipt could not be saved");
                    return Step::Wait;
                }
            };
            let Some(pause) = settled(receipt.as_ref()) else {
                return Step::Wait;
            };
            return self
                .record_step(chat, &agent, move |agent| {
                    for stored in &mut agent.triggers {
                        if stored.sent.as_ref() != Some(&request) {
                            continue;
                        }
                        stored.sent = None;
                        if let Some((reason, detail)) = &pause {
                            state::pause(stored, *reason, detail.clone(), now());
                        }
                    }
                })
                .await;
        }

        let view = chat.trigger_view().await;
        if agent.trigger_turn.is_none() {
            // What ended before its triggers looked is not news.
            let seen = view.ended_turn();
            return self
                .record_step(chat, &agent, |agent| agent.trigger_turn = Some(seen))
                .await;
        }
        if view.running || agent.suspended {
            return Step::Wait;
        }
        let turn = view.turn.as_ref().map(|turn| turn.id.as_str());
        if agent.trigger_turn.as_deref() != Some(turn.unwrap_or_default()) {
            return self.note_turn_end(chat, &agent, &view).await;
        }
        if view.waiting {
            return Step::Wait;
        }
        match state::next(&agent) {
            None => Step::Wait,
            Some(Next::GiveUp(at)) => {
                self.record_step(chat, &agent, move |agent| {
                    state::pause(&mut agent.triggers[at], PauseReason::Limit, None, now());
                })
                .await
            }
            Some(Next::Send(which)) => {
                let text = which
                    .iter()
                    .map(|&at| sent_text(&agent.triggers[at]))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                self.send_trigger_message(chat, agent, which, text, TriggerOutcome::Sent, &view)
                    .await
            }
            Some(Next::Check(at)) => {
                self.run_trigger_check(chat, agent, at, cwd, &view, changed)
                    .await
            }
        }
    }

    /// Take the chat's last turn into account, once.
    async fn note_turn_end(
        &self,
        chat: &Arc<ChatSession>,
        agent: &AgentEntry,
        view: &TriggerView,
    ) -> Step {
        let Some(turn) = view.turn.clone() else {
            return self
                .record_step(chat, agent, |agent| {
                    agent.trigger_turn = Some(String::new());
                })
                .await;
        };
        match turn.status {
            TurnStatus::Completed if !turn.by_trigger => {
                let finished = TriggerOccurrence {
                    event: TriggerEvent::TurnFinished,
                    key: turn.id,
                    facts: String::new(),
                };
                match self
                    .publish_trigger_event(&chat.project_root, &chat.agent_id, finished)
                    .await
                {
                    Ok(()) => Step::Again,
                    Err(error) => {
                        tracing::warn!(agent = %chat.agent_id, %error, "trigger state could not be saved");
                        Step::Wait
                    }
                }
            }
            TurnStatus::Failed => {
                self.record_step(chat, agent, move |agent| {
                    state::turn_failed(agent, &turn.id, turn.error.as_deref(), now());
                })
                .await
            }
            // A trigger's own turn: the pass goes on. So does one cut short by
            // a suspension or a restart; Stop has already paused the loops.
            _ => {
                self.record_step(chat, agent, move |agent| {
                    agent.trigger_turn = Some(turn.id);
                })
                .await
            }
        }
    }

    async fn run_trigger_check(
        &self,
        chat: &Arc<ChatSession>,
        agent: AgentEntry,
        at: usize,
        cwd: PathBuf,
        view: &TriggerView,
        changed: &mut Receiver<()>,
    ) -> Step {
        let TriggerAction::Run {
            command,
            expect_exit,
            timeout_secs,
            ..
        } = agent.triggers[at].trigger.spec.action.clone()
        else {
            return Step::Wait;
        };
        let expected = expect_exit.unwrap_or(0);
        let timeout = timeout_secs.map_or(CHECK_TIMEOUT, Duration::from_secs);
        let worktree = (cwd != Path::new(&chat.project_root)).then_some(cwd.as_path());
        let env = self.check_env(worktree).await;
        let owner = Some(chat.agent_id.as_str());
        let started = self.checks.start(owner, &command, &cwd, &env, &[]);
        // Looked at again once it is listed: a chat that stops from here on
        // finds the check and kills it.
        if !self.is_still_due(chat, &agent, view).await {
            return Step::Again;
        }
        let result = {
            let check = async { started?.finish(timeout).await };
            tokio::pin!(check);
            loop {
                tokio::select! {
                    result = &mut check => break result,
                    // Stop the check if the person took over: its answer would
                    // be about files that are changing, or to nobody.
                    Some(()) = changed.recv() => {
                        if !self.is_still_due(chat, &agent, view).await {
                            return Step::Again;
                        }
                    }
                }
            }
        };
        // Nobody decided anything: the chat goes on when it is next woken.
        if self.chat_shutdown.load(Ordering::Acquire) || matches!(&result, Ok(run) if run.stopped) {
            return Step::Wait;
        }
        if !self.is_still_due(chat, &agent, view).await {
            return Step::Again;
        }
        match result {
            Ok(outcome) if outcome.exit_code == Some(expected) => {
                self.record_step(chat, &agent, move |agent| {
                    state::passed(&mut agent.triggers[at], now());
                })
                .await
            }
            Ok(outcome) => {
                let failure = failure(&command, expected, timeout, &outcome);
                if state::out_of_rounds(&agent.triggers[at]) {
                    let summary = failure.lines().next().unwrap_or_default().to_owned();
                    return self
                        .record_step(chat, &agent, move |agent| {
                            let stored = &mut agent.triggers[at];
                            state::pause(stored, PauseReason::Limit, Some(summary), now());
                        })
                        .await;
                }
                let text = failed_text(&agent.triggers[at], &failure);
                self.send_trigger_message(chat, agent, vec![at], text, TriggerOutcome::Failed, view)
                    .await
            }
            Err(error) => {
                self.record_step(chat, &agent, move |agent| {
                    let stored = &mut agent.triggers[at];
                    let detail = Some(error.to_string());
                    state::pause(stored, PauseReason::CheckError, detail, now());
                })
                .await
            }
        }
    }

    /// Whether the chat is still as idle, and its triggers as they were.
    async fn is_still_due(
        &self,
        chat: &Arc<ChatSession>,
        seen: &AgentEntry,
        view: &TriggerView,
    ) -> bool {
        chat.trigger_view().await == *view
            && self
                .triggered_agent(chat)
                .await
                .is_some_and(|(agent, _)| is_same(&agent, seen))
    }

    async fn send_trigger_message(
        &self,
        chat: &Arc<ChatSession>,
        agent: AgentEntry,
        which: Vec<usize>,
        text: String,
        outcome: TriggerOutcome,
        view: &TriggerView,
    ) -> Step {
        let first = &agent.triggers[which[0]].trigger;
        let message = UserMessage {
            text,
            sender: Some(Sender {
                id: Some(first.id.clone()),
                name: Some(first.spec.event.title().to_owned()),
                ..Sender::from_source(SenderSource::Trigger)
            }),
            ..Default::default()
        };
        // Orders the message against a suspension or a removal.
        let Ok(_activity) = self.lock_chat(chat).await else {
            return Step::Wait;
        };
        let request = format!(
            "{}{}",
            crate::chat::TRIGGER_REQUEST,
            pu_core::id::session_id()
        );
        let mut sending = agent.clone();
        for &at in &which {
            state::sending(&mut sending.triggers[at], &request, outcome, now());
        }
        let triggers = sending.triggers.clone();
        if self
            .record_step(chat, &agent, move |agent| agent.triggers = triggers)
            .await
            == Step::Wait
        {
            return Step::Wait;
        }
        // Someone else changed them first: look again.
        match self.triggered_agent(chat).await {
            Some((now, _)) if now.triggers == sending.triggers => {}
            _ => return Step::Again,
        }
        let sent = chat
            .submit_tracked(
                &request,
                message.submission_fingerprint(None, false),
                message,
                SubmitMode::Trigger { idle: view },
            )
            .await;
        match sent {
            Ok(_) => Step::Again,
            // The chat moved on since it was looked at. Nothing was sent: take
            // it back and look again.
            Err(ChatError::TriggerNotIdle) => {
                let before = agent.triggers;
                self.record_step(chat, &sending, move |agent| agent.triggers = before)
                    .await
            }
            Err(error) => {
                tracing::warn!(agent = %chat.agent_id, %error, "trigger message could not be confirmed");
                let detail = error.to_string();
                match chat.trigger_receipt(&request).await {
                    // Settled like any other, from its receipt.
                    Ok(Some(_)) => Step::Again,
                    _ => {
                        self.record_step(chat, &sending, move |agent| {
                            for at in which {
                                let stored = &mut agent.triggers[at];
                                stored.sent = None;
                                let reason = PauseReason::DeliveryUncertain;
                                state::pause(stored, reason, Some(detail.clone()), now());
                            }
                        })
                        .await
                    }
                }
            }
        }
    }
}

/// The message a `send` trigger sends now: its text, what happened, and for a
/// loop how to end it.
fn sent_text(stored: &StoredTrigger) -> String {
    let TriggerAction::Send { message } = &stored.trigger.spec.action else {
        return String::new();
    };
    let facts = stored.waiting.iter().map(|occurrence| &occurrence.facts);
    let mut parts = vec![message.text.clone()];
    parts.extend(facts.filter(|facts| !facts.is_empty()).cloned());
    parts.extend(loop_note(stored));
    parts.join("\n\n")
}

/// The message a `run` trigger sends when its check fails.
fn failed_text(stored: &StoredTrigger, failure: &str) -> String {
    let TriggerAction::Run { on_fail, .. } = &stored.trigger.spec.action else {
        return String::new();
    };
    let facts = stored.waiting.iter().map(|occurrence| &occurrence.facts);
    let mut parts: Vec<String> = on_fail.iter().map(|message| message.text.clone()).collect();
    parts.extend(facts.filter(|facts| !facts.is_empty()).cloned());
    parts.push(failure.to_owned());
    parts.extend(loop_note(stored));
    parts.join("\n\n")
}

/// How the agent ends the loop, on every message the loop sends.
fn loop_note(stored: &StoredTrigger) -> Option<String> {
    let limit = stored.trigger.spec.round_limit()?;
    let round = stored.trigger.round + 1;
    let ending = match stored.trigger.spec.repeat {
        TriggerRepeat::UntilPasses => "The check runs again when your turn ends.",
        _ => {
            "This message repeats when your turn ends. When all of the work is finished, run `pu trigger done`."
        }
    };
    Some(format!(
        "(Round {round} of {limit}. {ending} If you can't go on, run `pu trigger stuck \"<reason>\"`.)"
    ))
}

/// What a failed check says: how it ended, then the end of its output.
fn failure(command: &str, expected: i32, timeout: Duration, outcome: &CheckRun) -> String {
    let ended = match outcome.exit_code {
        None if outcome.timed_out => format!("timed out after {} s", timeout.as_secs()),
        None => "was killed".into(),
        Some(code) if expected == 0 => format!("failed with exit code {code}"),
        Some(code) => format!("failed with exit code {code} (expected {expected})"),
    };
    let headline = format!("`{command}` {ended}.");
    let output = outcome.output.trim_end();
    if output.is_empty() {
        return headline;
    }
    let mut start = output.len().saturating_sub(QUOTED_OUTPUT);
    while !output.is_char_boundary(start) {
        start += 1;
    }
    let (note, quoted) = match start {
        0 => ("", output),
        _ => ("The end of its output:\n\n", &output[start..]),
    };
    // Longer than any fence inside.
    let fence = quoted
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .map_or(3, |longest| longest.max(2) + 1);
    let fence = "`".repeat(fence);
    format!("{headline}\n\n{note}{fence}\n{quoted}\n{fence}")
}
