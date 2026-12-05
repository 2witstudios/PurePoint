use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use pu_core::conversation::{Delivery, DeliveryState, Sender, SenderSource, UserMessage};
use pu_core::manifest;
use pu_core::signals::{
    OutcomeKind, SignalActivity, SignalConfidence, SignalIdentity, SignalSnapshot,
};
use pu_core::trigger_def::{TriggerDef, TriggerEvent, substitute_variables};
use pu_core::types::{AgentEntry, AgentLocation, TriggerCheckpoint, TriggerState};

use super::Engine;
use crate::chat::{ChatError, ChatSession, SubmitMode};

struct Candidate {
    agent: AgentEntry,
    cwd: PathBuf,
    worktree_id: Option<String>,
    name: String,
    index: u32,
}

struct IdleBasis {
    identity: SignalIdentity,
    completed_turn: Option<String>,
}

enum Observation {
    Idle(IdleBasis),
    Waiting,
    Unsupported,
    Stopped,
}

#[derive(Debug, PartialEq, Eq)]
enum InjectionProgress {
    Pending,
    Completed,
    Failed,
    Unsupported,
}

fn injection_progress(receipt: Option<&Delivery>) -> InjectionProgress {
    match receipt {
        Some(receipt) if receipt.native_inbox_accepted => InjectionProgress::Unsupported,
        Some(receipt) if receipt.pending() => InjectionProgress::Pending,
        Some(receipt) if receipt.state == DeliveryState::Completed => InjectionProgress::Completed,
        _ => InjectionProgress::Failed,
    }
}

fn is_authoritative_idle(signal: &SignalSnapshot, now: i64) -> bool {
    signal.is_current(now)
        && !signal.identity.native_session_id.is_empty()
        && signal.activity == SignalActivity::Idle
        && signal.pending_attention.is_empty()
        && signal
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.confidence == SignalConfidence::Authoritative)
}

impl Engine {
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
                    // Wake immediately to reconcile a checkpoint even if no provider is running.
                    engine
                        .evaluate_trigger(&chat.project_root, &chat.agent_id, Some(&chat))
                        .await;
                }
                if changed.recv().await.is_none() {
                    break;
                }
            }
        });
    }

    pub(super) async fn evaluate_idle_triggers(&self, project_root: &str) {
        let Ok(manifest) = self.read_manifest_async(project_root).await else {
            return;
        };
        for agent in manifest.all_agents() {
            if agent.mode.is_terminal()
                && matches!(
                    agent.trigger_state,
                    Some(TriggerState::Active | TriggerState::Gating)
                )
            {
                self.evaluate_trigger(project_root, &agent.id, None).await;
            }
        }
    }

    async fn trigger_candidate(&self, project: &str, id: &str) -> Option<Candidate> {
        let manifest = self.read_manifest_async(project).await.ok()?;
        let (agent, worktree_id, cwd) = match manifest.find_agent(id)? {
            AgentLocation::Root(agent) => (agent, None, PathBuf::from(project)),
            AgentLocation::Worktree { agent, worktree } => (
                agent,
                Some(worktree.id.clone()),
                PathBuf::from(&worktree.path),
            ),
        };
        if agent.no_trigger
            || agent.suspended
            || !matches!(
                agent.trigger_state,
                Some(TriggerState::Active | TriggerState::Gating)
            )
        {
            return None;
        }
        Some(Candidate {
            agent: agent.clone(),
            name: agent.trigger_name.clone()?,
            index: agent.trigger_seq_index.unwrap_or(0),
            cwd,
            worktree_id,
        })
    }

    async fn trigger_observation(
        &self,
        project: &str,
        candidate: &Candidate,
        chat: Option<&Arc<ChatSession>>,
    ) -> Observation {
        let id = &candidate.agent.id;
        let signal = if let Some(chat) = chat {
            if !self
                .live_chat(id)
                .is_some_and(|current| Arc::ptr_eq(chat, &current))
            {
                return Observation::Stopped;
            }
            let Some(signal) = self.chat_signal(id, candidate.worktree_id.as_deref()) else {
                return Observation::Waiting;
            };
            // Preserve the post-task boundary for chats opened before their first prompt.
            if !signal
                .outcome
                .as_ref()
                .is_some_and(|outcome| outcome.kind == OutcomeKind::Completed)
            {
                return Observation::Waiting;
            }
            signal
        } else {
            let sessions = self.sessions.lock().await;
            let Some(handle) = sessions.get(id) else {
                return Observation::Stopped;
            };
            if handle.exit_rx.borrow().is_some()
                || handle.project_root.as_deref() != Some(project)
                || handle.worktree_id != candidate.worktree_id
                || candidate.agent.pid != Some(handle.pid)
            {
                return Observation::Stopped;
            }
            let Some(launch_id) = handle.signal_launch_id.as_deref() else {
                return Observation::Unsupported;
            };
            let Some(signal) = self.signal_snapshot(id, candidate.worktree_id.as_deref()) else {
                return Observation::Waiting;
            };
            if signal.identity.launch_id != launch_id {
                return Observation::Waiting;
            }
            signal
        };
        if signal.identity.agent_id == *id
            && signal.identity.worktree_id == candidate.worktree_id
            && is_authoritative_idle(&signal, chrono::Utc::now().timestamp_millis())
        {
            Observation::Idle(IdleBasis {
                identity: signal.identity,
                completed_turn: signal.outcome.and_then(|outcome| outcome.turn_id),
            })
        } else {
            Observation::Waiting
        }
    }

    async fn idle_trigger_def(project: &str, name: &str) -> Option<TriggerDef> {
        let project = project.to_owned();
        let name = name.to_owned();
        tokio::task::spawn_blocking(move || {
            pu_core::trigger_def::triggers_for_event(Path::new(&project), &TriggerEvent::AgentIdle)
                .into_iter()
                .find(|trigger| trigger.name == name)
        })
        .await
        .ok()
        .flatten()
    }

    async fn evaluate_trigger(&self, project: &str, id: &str, chat: Option<&Arc<ChatSession>>) {
        while !self.chat_shutdown.load(Ordering::Acquire) {
            let Some(candidate) = self.trigger_candidate(project, id).await else {
                return;
            };
            if candidate.agent.mode.is_chat() != chat.is_some() {
                return;
            }
            match &candidate.agent.trigger_checkpoint {
                Some(TriggerCheckpoint::Injection {
                    request_id,
                    advance,
                }) => {
                    let Some(chat) = chat else { return };
                    let receipt = match chat.trigger_receipt(request_id).await {
                        Ok(receipt) => receipt,
                        Err(error) => {
                            tracing::warn!(agent_id = id, %error, "trigger receipt could not be saved");
                            return;
                        }
                    };
                    match injection_progress(receipt.as_ref()) {
                        InjectionProgress::Pending => return,
                        InjectionProgress::Completed => {
                            if self
                                .finish_trigger_step(project, &candidate, *advance)
                                .await
                            {
                                continue;
                            }
                        }
                        InjectionProgress::Unsupported => {
                            self.stop_unsupported_trigger(project, &candidate).await;
                        }
                        InjectionProgress::Failed => {
                            self.stop_trigger(project, &candidate, TriggerState::Failed)
                                .await;
                        }
                    }
                    return;
                }
                Some(TriggerCheckpoint::Gate { owner }) if owner == &self.trigger_epoch => return,
                Some(TriggerCheckpoint::Gate { .. }) | None
                    if candidate.agent.trigger_state == Some(TriggerState::Gating) =>
                {
                    self.stop_trigger(project, &candidate, TriggerState::Failed)
                        .await;
                    return;
                }
                _ => {}
            }

            let signal = match self.trigger_observation(project, &candidate, chat).await {
                Observation::Idle(signal) => signal,
                Observation::Unsupported => {
                    self.stop_unsupported_trigger(project, &candidate).await;
                    return;
                }
                Observation::Stopped if candidate.agent.trigger_checkpoint.is_some() => {
                    self.stop_trigger(project, &candidate, TriggerState::Failed)
                        .await;
                    return;
                }
                Observation::Stopped | Observation::Waiting => return,
            };
            if let Some(
                ready @ TriggerCheckpoint::Ready {
                    identity,
                    text,
                    advance,
                },
            ) = &candidate.agent.trigger_checkpoint
            {
                if signal.identity != *identity {
                    self.stop_trigger(project, &candidate, TriggerState::Failed)
                        .await;
                    return;
                }
                let Some(text) = text else {
                    if !self
                        .finish_trigger_step(project, &candidate, *advance)
                        .await
                    {
                        return;
                    }
                    continue;
                };
                let Some(chat) = chat else {
                    self.stop_unsupported_trigger(project, &candidate).await;
                    return;
                };
                let Some(idle_turn) = signal.completed_turn.as_deref() else {
                    return;
                };
                let Ok(_activity) = self.lock_chat(chat).await else {
                    return;
                };
                let request_id = format!("trigger:{}", pu_core::id::session_id());
                let pending = TriggerCheckpoint::Injection {
                    request_id: request_id.clone(),
                    advance: *advance,
                };
                if !self
                    .change_trigger(
                        project,
                        &candidate,
                        TriggerState::Active,
                        Some(pending.clone()),
                        None,
                        None,
                    )
                    .await
                {
                    return;
                }
                let message = UserMessage {
                    text: text.clone(),
                    sender: Some(Sender::from_source(SenderSource::Trigger)),
                    ..Default::default()
                };
                let result = chat
                    .submit_tracked(
                        &request_id,
                        message.submission_fingerprint(None, false),
                        message,
                        SubmitMode::Trigger {
                            native_session: &identity.native_session_id,
                            idle_turn,
                        },
                    )
                    .await;
                let ready = ready.clone();
                let mut candidate = candidate;
                candidate.agent.trigger_checkpoint = Some(pending);
                match result {
                    Ok(_) => continue,
                    Err(ChatError::TriggerNotIdle) => {
                        self.change_trigger(
                            project,
                            &candidate,
                            TriggerState::Active,
                            Some(ready),
                            None,
                            None,
                        )
                        .await;
                    }
                    Err(error) => {
                        tracing::warn!(agent_id = id, %error, "trigger injection could not be confirmed");
                        // Delivery may have reached the provider. Reconcile the receipt and never resubmit.
                        continue;
                    }
                }
                return;
            }

            let Some(trigger) = Self::idle_trigger_def(project, &candidate.name).await else {
                self.stop_trigger(project, &candidate, TriggerState::Failed)
                    .await;
                return;
            };
            let Some(action) = trigger.sequence.get(candidate.index as usize) else {
                self.stop_trigger(project, &candidate, TriggerState::Completed)
                    .await;
                return;
            };

            if chat.is_none() && action.inject.is_some() {
                self.stop_unsupported_trigger(project, &candidate).await;
                return;
            }
            if let Some(chat) = chat
                && chat.has_untracked_trigger_input().await
            {
                self.stop_trigger(project, &candidate, TriggerState::Failed)
                    .await;
                return;
            }

            let mut candidate = candidate;
            let mut text = action
                .inject
                .as_ref()
                .map(|text| substitute_variables(text, &trigger.variables));
            let mut advance = true;
            let mut attempts = candidate.agent.gate_attempts.unwrap_or(0);
            if let Some(gate) = &action.gate {
                let claim = TriggerCheckpoint::Gate {
                    owner: self.trigger_epoch.clone(),
                };
                if !self
                    .change_trigger(
                        project,
                        &candidate,
                        TriggerState::Gating,
                        Some(claim.clone()),
                        None,
                        None,
                    )
                    .await
                {
                    return;
                }
                candidate.agent.trigger_state = Some(TriggerState::Gating);
                candidate.agent.trigger_checkpoint = Some(claim);
                let run = substitute_variables(&gate.run, &trigger.variables);
                let expected = gate.expect_exit.unwrap_or(0);
                match crate::gate::run_gate_command(&run, &candidate.cwd).await {
                    Ok((code, _, _)) if code == expected => {}
                    Ok((code, stdout, stderr))
                        if attempts
                            < action
                                .max_retries
                                .unwrap_or(crate::gate::DEFAULT_GATE_MAX_RETRIES) =>
                    {
                        if chat.is_none() {
                            self.stop_unsupported_trigger(project, &candidate).await;
                            return;
                        }
                        attempts += 1;
                        advance = false;
                        text = Some(format!(
                            "\n\nGate '{run}' failed (exit {code}, expected {expected}):\n{stdout}{stderr}\nPlease fix the issues and try again.\n"
                        ));
                    }
                    result => {
                        tracing::warn!(agent_id = id, exit_code = ?result.as_ref().ok().map(|r| r.0), "idle trigger gate failed");
                        self.stop_trigger(project, &candidate, TriggerState::Failed)
                            .await;
                        return;
                    }
                }
            }
            let ready = TriggerCheckpoint::Ready {
                identity: signal.identity,
                text,
                advance,
            };
            if !self
                .change_trigger(
                    project,
                    &candidate,
                    TriggerState::Active,
                    Some(ready),
                    None,
                    Some(attempts),
                )
                .await
            {
                return;
            }
            // Re-read liveness, attention and identity after the gate before using its result.
        }
    }

    async fn finish_trigger_step(
        &self,
        project: &str,
        candidate: &Candidate,
        advance: bool,
    ) -> bool {
        let index = candidate.index + u32::from(advance);
        let state = if advance
            && candidate
                .agent
                .trigger_total
                .is_some_and(|total| index >= total)
        {
            TriggerState::Completed
        } else {
            TriggerState::Active
        };
        let changed = self
            .change_trigger(
                project,
                candidate,
                state,
                None,
                Some(index),
                advance.then_some(0),
            )
            .await;
        changed && state == TriggerState::Active
    }

    async fn stop_trigger(&self, project: &str, candidate: &Candidate, state: TriggerState) {
        self.change_trigger(project, candidate, state, None, None, None)
            .await;
    }

    async fn stop_unsupported_trigger(&self, project: &str, candidate: &Candidate) {
        self.change_trigger(
            project,
            candidate,
            TriggerState::Failed,
            Some(TriggerCheckpoint::Unsupported),
            None,
            None,
        )
        .await;
    }

    async fn change_trigger(
        &self,
        project: &str,
        candidate: &Candidate,
        state: TriggerState,
        checkpoint: Option<TriggerCheckpoint>,
        index: Option<u32>,
        attempts: Option<u32>,
    ) -> bool {
        let expected = candidate.agent.clone();
        let root = PathBuf::from(project);
        let result = tokio::task::spawn_blocking(move || {
            let mut changed = false;
            manifest::update_manifest(&root, |mut manifest| {
                if let Some(agent) = manifest.find_agent_mut(&expected.id)
                    && !agent.no_trigger
                    && (!agent.suspended
                        || matches!(
                            expected.trigger_checkpoint,
                            Some(TriggerCheckpoint::Gate { .. })
                        ))
                    && agent.trigger_name == expected.trigger_name
                    && agent.trigger_state == expected.trigger_state
                    && agent.trigger_seq_index == expected.trigger_seq_index
                    && agent.trigger_checkpoint == expected.trigger_checkpoint
                {
                    agent.trigger_state = Some(state);
                    agent.trigger_checkpoint = checkpoint;
                    if let Some(index) = index {
                        agent.trigger_seq_index = Some(index);
                    }
                    if let Some(attempts) = attempts {
                        agent.gate_attempts = Some(attempts);
                    }
                    changed = true;
                }
                manifest
            })?;
            Ok::<_, pu_core::error::PuError>(changed)
        })
        .await;
        match result {
            Ok(Ok(true)) => {
                self.notify_status_change(project).await;
                true
            }
            Ok(Ok(false)) => false,
            error => {
                tracing::warn!(?error, "idle trigger state could not be saved");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::signals::{
        ApplyResult, AttentionActionability, AttentionKind, ObservationState, PendingAttention,
        SIGNAL_SCHEMA_VERSION, SignalEvent, SignalEventKind, SignalIdentity, SignalLimits,
        SignalReducer,
    };

    #[test]
    fn given_accepted_receipts_should_wait_only_when_the_receiving_turn_is_tracked() {
        let mut receipt: Delivery = serde_json::from_value(serde_json::json!({
            "request_id": "trigger:test",
            "message_id": "input",
            "turn_id": "reserved",
            "state": "accepted",
            "acknowledged": true
        }))
        .unwrap();
        assert_eq!(
            injection_progress(Some(&receipt)),
            InjectionProgress::Pending
        );
        receipt.native_inbox_accepted = true;
        assert_eq!(
            injection_progress(Some(&receipt)),
            InjectionProgress::Unsupported
        );
        receipt.native_inbox_accepted = false;
        receipt.accepted_turn_id = Some("actual".into());
        receipt.state = DeliveryState::Completed;
        assert_eq!(
            injection_progress(Some(&receipt)),
            InjectionProgress::Completed
        );
    }

    #[test]
    fn given_root_turn_signals_should_distinguish_work_attention_idle_and_staleness() {
        let identity = SignalIdentity {
            agent_id: "agent".into(),
            worktree_id: Some("worktree".into()),
            launch_id: "launch".into(),
            generation: 1,
            native_session_id: "native-root".into(),
        };
        let mut reducer = SignalReducer::new(
            identity.clone(),
            SignalLimits {
                freshness_ms: 100,
                max_pending: 4,
                max_event_ids: 16,
            },
        )
        .unwrap();
        let event = |sequence: u64, kind| SignalEvent {
            schema_version: SIGNAL_SCHEMA_VERSION,
            tool: "test".into(),
            tool_version: "1".into(),
            adapter_version: "1".into(),
            identity: identity.clone(),
            parent_session_id: None,
            turn_id: Some("turn".into()),
            event_id: format!("event-{sequence}"),
            sequence,
            occurred_at_ms: 1_000,
            confidence: SignalConfidence::Authoritative,
            kind,
        };
        assert_eq!(
            reducer.apply(event(1, SignalEventKind::Start), 1_005),
            ApplyResult::Applied
        );
        // A long silent tool still has a working turn. Freshness expiry also leaves it ineligible.
        assert!(!is_authoritative_idle(&reducer.snapshot(1_090), 1_090));

        let mut child = event(
            2,
            SignalEventKind::Outcome {
                kind: OutcomeKind::Completed,
            },
        );
        child.parent_session_id = Some("native-root".into());
        assert_eq!(reducer.apply(child, 1_010), ApplyResult::Invalid);
        assert!(!is_authoritative_idle(&reducer.snapshot(1_010), 1_010));

        let request = PendingAttention {
            request_id: "request".into(),
            kind: AttentionKind::Permission,
            event_id: "event-2".into(),
            turn_id: Some("turn".into()),
            confidence: SignalConfidence::Authoritative,
            actionability: AttentionActionability::default(),
        };
        assert_eq!(
            reducer.apply(
                event(2, SignalEventKind::AttentionPending { request }),
                1_020
            ),
            ApplyResult::Applied
        );
        let mut blocked = reducer.snapshot(1_020);
        // An adapter may report idle independently of its pending attention.
        blocked.activity = SignalActivity::Idle;
        assert!(!is_authoritative_idle(&blocked, 1_020));
        assert_eq!(
            reducer.apply(
                event(
                    3,
                    SignalEventKind::AttentionResolved {
                        request_id: "request".into()
                    }
                ),
                1_025
            ),
            ApplyResult::Applied
        );
        assert_eq!(
            reducer.apply(
                event(
                    4,
                    SignalEventKind::Outcome {
                        kind: OutcomeKind::Completed
                    }
                ),
                1_030
            ),
            ApplyResult::Applied
        );
        let idle = reducer.snapshot(1_030);
        assert!(is_authoritative_idle(&idle, 1_030));
        assert_eq!(idle.outcome.unwrap().kind, OutcomeKind::Completed);
        assert!(!is_authoritative_idle(&reducer.snapshot(1_200), 1_200));
        assert_eq!(
            reducer.snapshot(1_200).observation.state,
            ObservationState::Stale
        );
    }
}
