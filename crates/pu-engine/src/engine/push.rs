//! Push notification requests and the dispatcher that watches every agent.
use super::Engine;
use crate::push::{OwnerGrant, events::Observed};
use pu_core::protocol::{PushDeviceRegistration, Response};
use pu_core::signals::{AttentionKind, PendingAttention, SignalConfidence};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn invalid(message: String) -> Response {
    Response::Error {
        code: "PUSH_INVALID".into(),
        message,
        detail: None,
    }
}

impl Engine {
    pub(super) fn handle_push_register(
        &self,
        device: PushDeviceRegistration,
        member: Option<&str>,
    ) -> Response {
        match self
            .push
            .register_as(device, chrono::Utc::now().timestamp_millis(), member)
        {
            Ok(()) => self.push_devices_for(member),
            Err(message) => invalid(message),
        }
    }

    pub(super) fn handle_push_unregister(&self, device_id: &str, member: Option<&str>) -> Response {
        match self.push.unregister_as(device_id, member) {
            Ok(_) => self.push_devices_for(member),
            Err(message) => invalid(message),
        }
    }

    /// The registrations a client may see: a mesh member its own only, this
    /// computer's own client every one (`PushDevices` is local-only).
    fn push_devices_for(&self, member: Option<&str>) -> Response {
        Response::PushDevices {
            devices: match member {
                Some(member) => self.push.devices_of(member),
                None => self.push.devices(),
            },
        }
    }

    pub(super) fn handle_push_devices(&self) -> Response {
        Response::PushDevices {
            devices: self.push.devices(),
        }
    }

    pub(super) async fn handle_push_test(&self, device_id: &str) -> Response {
        match self
            .push
            .test(device_id, chrono::Utc::now().timestamp_millis(), |member| {
                self.push_grant(member)
            })
            .await
        {
            Some(outcome) => Response::PushTestResult {
                result: outcome.label().into(),
                reason: outcome.reason(),
            },
            None => Response::Error {
                code: "PUSH_DEVICE_NOT_FOUND".into(),
                message: format!("no push device {device_id}"),
                detail: None,
            },
        }
    }

    /// Watch every agent's signal once a second and push what is new.
    pub fn start_push_dispatcher(self: &Arc<Self>) {
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                let observed = engine.push_observations().await;
                engine.push_tick(&observed, chrono::Utc::now().timestamp_millis());
            }
        });
    }

    /// Push what is new in `observed`, each send checked against its
    /// owner's grant then (C2.3).
    pub(super) fn push_tick(self: &Arc<Self>, observed: &[Observed], now_ms: i64) {
        let engine = Arc::downgrade(self);
        self.push.tick(observed, now_ms, agent_name, move |member| {
            engine
                .upgrade()
                .map_or(OwnerGrant::Unknown, |engine| engine.push_grant(member))
        });
    }

    /// Every live agent's signal: terminal agents with their captured
    /// previews, then chat agents with their requests' text.
    pub(super) async fn push_observations(&self) -> Vec<Observed> {
        let handles: Vec<(String, String, Option<String>, Option<String>)> = {
            let sessions = self.sessions.lock().await;
            sessions
                .iter()
                .map(|(id, h)| {
                    (
                        id.clone(),
                        h.name.clone(),
                        h.project_root.clone(),
                        h.worktree_id.clone(),
                    )
                })
                .collect()
        };
        let mut observed = Vec::new();
        {
            let states = self.signal_states.lock().unwrap_or_else(|e| e.into_inner());
            for (id, name, project_root, worktree_id) in handles {
                let Some(state) = states.get(&id) else {
                    continue;
                };
                let Some(snapshot) = state.snapshot() else {
                    continue;
                };
                let previews = snapshot
                    .pending_attention
                    .iter()
                    .filter_map(|r| Some((r.request_id.clone(), state.preview(r)?)))
                    .collect();
                observed.push(Observed {
                    agent_id: id,
                    name: Some(name).filter(|n| !n.is_empty()),
                    project_root,
                    worktree_id,
                    snapshot,
                    previews,
                });
            }
        }
        let chats: Vec<_> = self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for chat in chats {
            if observed.iter().any(|o| o.agent_id == chat.agent_id) {
                continue;
            }
            let Some(mut snapshot) = self.chat_signal(&chat.agent_id, None) else {
                continue;
            };
            let mut previews: HashMap<_, _> = chat.summary().previews.into_iter().collect();
            let stuck = chat.stuck.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some((at_ms, words)) = stuck {
                let request_id = format!("stuck:{at_ms}");
                previews.insert(request_id.clone(), crate::signals::preview_text(&words));
                snapshot.pending_attention.push(PendingAttention {
                    event_id: request_id.clone(),
                    request_id,
                    kind: AttentionKind::Question,
                    turn_id: None,
                    confidence: SignalConfidence::Authoritative,
                    actionability: Default::default(),
                });
            }
            observed.push(Observed {
                agent_id: chat.agent_id.clone(),
                name: None,
                project_root: Some(chat.project_root.clone()).filter(|r| !r.is_empty()),
                worktree_id: None,
                snapshot,
                previews,
            });
        }
        observed
    }
}

/// An agent's name from its project's manifest.
fn agent_name(agent_id: &str, project_root: &str) -> Option<String> {
    let manifest = pu_core::manifest::read_manifest(Path::new(project_root)).ok()?;
    let name = match manifest.find_agent(agent_id)? {
        pu_core::types::AgentLocation::Root(agent) => agent.name.clone(),
        pu_core::types::AgentLocation::Worktree { agent, .. } => agent.name.clone(),
    };
    (!name.is_empty()).then_some(name)
}
