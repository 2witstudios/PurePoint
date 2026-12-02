use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::manifest;
use pu_core::protocol::Response;
use pu_core::types::{AgentEntry, AgentLocation, AgentMode, AgentStatus, Manifest, TriggerState};

use super::Engine;

fn trigger_candidate(
    manifest: &Manifest,
    agent: &AgentEntry,
) -> Option<(String, u32, Option<PathBuf>)> {
    if agent.no_trigger || agent.trigger_state != Some(TriggerState::Active) {
        return None;
    }
    let name = agent.trigger_name.clone()?;
    let cwd = match manifest.find_agent(&agent.id) {
        Some(AgentLocation::Worktree { worktree, .. }) => Some(PathBuf::from(&worktree.path)),
        _ => None,
    };
    Some((name, agent.trigger_seq_index.unwrap_or(0), cwd))
}

impl Engine {
    /// Each chat handles its turn completions in order, independently of other
    /// agents and the scheduler. The callback only enqueues under the chat lock.
    pub(super) fn watch_chat_triggers(&self, chat: &crate::chat::ChatSession) {
        let Some(engine) = self.chat_trigger_engine.get().cloned() else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        if !chat.on_turn_end(Arc::new(move || {
            let _ = tx.send(());
        })) {
            return;
        }
        let project_root = chat.project_root.clone();
        let agent_id = chat.agent_id.clone();
        tokio::spawn(async move {
            while rx.recv().await.is_some() {
                let Some(engine) = engine.upgrade() else {
                    break;
                };
                engine.evaluate_chat_trigger(&project_root, &agent_id).await;
            }
        });
    }

    async fn evaluate_chat_trigger(&self, project_root: &str, agent_id: &str) {
        while !self
            .chat_shutdown
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let Ok(manifest) = self.read_manifest_async(project_root).await else {
                return;
            };
            let Some(agent) = manifest
                .find_agent(agent_id)
                .map(|location| match location {
                    AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. } => agent,
                })
            else {
                return;
            };
            if agent.suspended || !agent.mode.is_chat() || self.live_chat(agent_id).is_none() {
                return;
            }
            let Some((trigger, index, cwd)) = trigger_candidate(&manifest, agent) else {
                return;
            };
            let Some(triggers) = Self::load_idle_triggers(project_root).await else {
                return;
            };
            let trigger = triggers.iter().find(|t| t.name == trigger);
            let cwd = cwd.as_deref().unwrap_or_else(|| Path::new(project_root));

            // Gate-only steps have no resulting turn to wait for.
            if !self
                .advance_idle_trigger(project_root, agent_id, trigger, index, cwd, AgentMode::Chat)
                .await
            {
                return;
            }
        }
    }

    /// Scan terminal agents for the existing PTY idle threshold.
    pub(super) async fn evaluate_idle_triggers(&self, project_root: &str) {
        let Ok(manifest) = self.read_manifest_async(project_root).await else {
            return;
        };
        let candidates: Vec<_> = {
            let sessions = self.sessions.lock().await;
            manifest
                .all_agents()
                .into_iter()
                .filter_map(|agent| {
                    if agent.mode.is_chat() {
                        return None;
                    }
                    let candidate = trigger_candidate(&manifest, agent)?;
                    let (status, _, idle_seconds) =
                        self.live_agent_status_sync(&agent.id, agent, &sessions);
                    (status == AgentStatus::Running && idle_seconds.unwrap_or(0) >= 30)
                        .then_some((agent.id.clone(), candidate))
                })
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let Some(triggers) = Self::load_idle_triggers(project_root).await else {
            return;
        };
        for (agent_id, (name, index, cwd)) in candidates {
            let trigger = triggers.iter().find(|t| t.name == name);
            let cwd = cwd.as_deref().unwrap_or_else(|| Path::new(project_root));
            self.advance_idle_trigger(
                project_root,
                &agent_id,
                trigger,
                index,
                cwd,
                AgentMode::Terminal,
            )
            .await;
        }
    }

    async fn load_idle_triggers(
        project_root: &str,
    ) -> Option<Vec<pu_core::trigger_def::TriggerDef>> {
        let pr = project_root.to_string();
        tokio::task::spawn_blocking(move || {
            pu_core::trigger_def::triggers_for_event(
                Path::new(&pr),
                &pu_core::trigger_def::TriggerEvent::AgentIdle,
            )
        })
        .await
        .ok()
    }

    /// Run one step. A gate-only success can immediately advance a chat.
    async fn advance_idle_trigger(
        &self,
        project_root: &str,
        agent_id: &str,
        trigger: Option<&pu_core::trigger_def::TriggerDef>,
        index: u32,
        cwd: &Path,
        mode: AgentMode,
    ) -> bool {
        let Some(trigger) = trigger else {
            self.update_trigger_state(project_root, agent_id, TriggerState::Failed, None, None)
                .await;
            return false;
        };
        let Some(action) = trigger.sequence.get(index as usize) else {
            self.update_trigger_state(project_root, agent_id, TriggerState::Completed, None, None)
                .await;
            return false;
        };

        // If action has a gate, evaluate it first (no lock held)
        if let Some(ref gate) = action.gate {
            let resolved_run =
                pu_core::trigger_def::substitute_variables(&gate.run, &trigger.variables);

            // Mark as Gating while the command runs
            if !self
                .update_trigger_state(project_root, agent_id, TriggerState::Gating, None, None)
                .await
            {
                return false;
            }

            match crate::gate::run_gate_command(&resolved_run, cwd).await {
                Ok((exit_code, stdout, stderr)) => {
                    let expect_exit = gate.expect_exit.unwrap_or(0);
                    if exit_code != expect_exit {
                        let max_retries = action
                            .max_retries
                            .unwrap_or(crate::gate::DEFAULT_GATE_MAX_RETRIES);
                        let manifest = self.read_manifest_async(project_root).await;
                        let attempts = manifest
                            .ok()
                            .and_then(|m| {
                                m.find_agent(agent_id).map(|loc| match loc {
                                    pu_core::types::AgentLocation::Root(a) => a.gate_attempts,
                                    pu_core::types::AgentLocation::Worktree { agent, .. } => {
                                        agent.gate_attempts
                                    }
                                })
                            })
                            .flatten()
                            .unwrap_or(0);

                        if attempts < max_retries {
                            let failure_msg = format!(
                                "\n\nGate '{resolved_run}' failed (exit {exit_code}, expected {expect_exit}):\n{stdout}{stderr}\nPlease fix the issues and try again.\n"
                            );
                            let retry = match self
                                .inject_trigger_text(agent_id, &failure_msg, mode)
                                .await
                            {
                                Ok(true) => true,
                                result => {
                                    tracing::warn!(
                                        agent_id,
                                        ?result,
                                        "failed to inject gate failure"
                                    );
                                    false
                                }
                            };
                            self.update_trigger_state(
                                project_root,
                                agent_id,
                                if retry || !mode.is_chat() {
                                    TriggerState::Active
                                } else {
                                    TriggerState::Failed
                                },
                                None,
                                Some(attempts + 1),
                            )
                            .await;
                        } else {
                            self.update_trigger_state(
                                project_root,
                                agent_id,
                                TriggerState::Failed,
                                None,
                                None,
                            )
                            .await;
                        }
                        return false;
                    }
                }
                Err(e) => {
                    tracing::warn!(agent_id, gate = %resolved_run, "gate command error: {e}");
                    self.update_trigger_state(
                        project_root,
                        agent_id,
                        TriggerState::Failed,
                        None,
                        None,
                    )
                    .await;
                    return false;
                }
            }
        }

        // Inject text if present — only advance on success
        if let Some(ref inject_text) = action.inject {
            let resolved =
                pu_core::trigger_def::substitute_variables(inject_text, &trigger.variables);
            match self.inject_trigger_text(agent_id, &resolved, mode).await {
                Ok(true) => {} // success, proceed to advance
                Ok(false) => {
                    tracing::warn!(agent_id, "inject_text: session not found, marking failed");
                    self.update_trigger_state(
                        project_root,
                        agent_id,
                        TriggerState::Failed,
                        None,
                        None,
                    )
                    .await;
                    return false;
                }
                Err(e) => {
                    tracing::warn!(agent_id, "inject_text failed: {e}, marking failed");
                    self.update_trigger_state(
                        project_root,
                        agent_id,
                        TriggerState::Failed,
                        None,
                        None,
                    )
                    .await;
                    return false;
                }
            }
        }

        // Advance sequence index
        let new_index = index + 1;
        let new_state = if new_index >= trigger.sequence.len() as u32 {
            TriggerState::Completed
        } else {
            TriggerState::Active
        };
        let updated = self
            .update_trigger_state(project_root, agent_id, new_state, Some(new_index), Some(0))
            .await;
        updated && new_state == TriggerState::Active && action.inject.is_none()
    }

    async fn inject_trigger_text(
        &self,
        agent_id: &str,
        text: &str,
        mode: AgentMode,
    ) -> std::io::Result<bool> {
        if !mode.is_chat() {
            return self.inject_text(agent_id, text).await;
        }
        if self
            .chat_shutdown
            .load(std::sync::atomic::Ordering::Acquire)
            || self.live_chat(agent_id).is_none()
        {
            return Ok(false);
        }
        match self.handle_conversation_send(agent_id, text).await {
            Response::ConversationSent { .. } => Ok(true),
            Response::Error { message, .. } => Err(std::io::Error::other(message)),
            response => Err(std::io::Error::other(format!(
                "unexpected chat reply: {response:?}"
            ))),
        }
    }

    /// Inject text into an agent's PTY using chunked typing + Enter submission.
    /// Returns `Ok(true)` on success, `Ok(false)` if the session was not found.
    pub(super) async fn inject_text(
        &self,
        agent_id: &str,
        text: &str,
    ) -> Result<bool, std::io::Error> {
        self.deliver_text(agent_id, text)
            .await
            .map_err(|e| match e {
                crate::delivery::DeliveryError::Io(e) => e,
                e => std::io::Error::other(e.to_string()),
            })
    }

    async fn update_trigger_state(
        &self,
        project_root: &str,
        agent_id: &str,
        state: TriggerState,
        seq_index: Option<u32>,
        gate_attempts: Option<u32>,
    ) -> bool {
        let agent_id = agent_id.to_string();
        let pr = project_root.to_string();
        let result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(Path::new(&pr), move |mut m| {
                if let Some(agent) = m.find_agent_mut(&agent_id) {
                    agent.trigger_state = Some(state);
                    if let Some(idx) = seq_index {
                        agent.trigger_seq_index = Some(idx);
                    }
                    if let Some(attempts) = gate_attempts {
                        agent.gate_attempts = Some(attempts);
                    }
                }
                m
            })
        })
        .await;
        match result {
            Ok(Ok(_)) => {
                self.notify_status_change(project_root).await;
                true
            }
            Ok(Err(e)) => {
                tracing::warn!("failed to update trigger state in manifest: {e}");
                false
            }
            Err(e) => {
                tracing::warn!("trigger state update task panicked: {e}");
                false
            }
        }
    }
}
