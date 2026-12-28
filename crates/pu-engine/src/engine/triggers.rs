//! Requests about one chat's triggers.

use std::path::Path;

use pu_core::protocol::{AgentTriggers, Request, Response, TriggerReport, TriggerSwitch};
use pu_core::types::{
    AgentEntry, AgentLocation, MessageDraft, TriggerDraft, TriggerMessage, TriggerSpec,
};
use pu_core::{template, trigger_preset};

use super::Engine;
use super::trigger_state as state;
use crate::principal::Principal;

/// A refusal, boxed because a [`Response`] is large.
type Refused = Box<Response>;

fn refuse(code: &str, message: impl Into<String>) -> Refused {
    Box::new(Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    })
}

fn no_such_trigger(id: &str) -> Refused {
    refuse("NOT_FOUND", format!("this chat has no trigger {id}"))
}

/// Where in the chat's list a trigger is.
fn position(agent: &AgentEntry, id: &str) -> Result<usize, Refused> {
    let mut triggers = agent.triggers.iter();
    triggers
        .position(|stored| stored.trigger.id == id)
        .ok_or_else(|| no_such_trigger(id))
}

fn listed(agent: &AgentEntry) -> Response {
    Response::AgentTriggers(AgentTriggers {
        agent_id: agent.id.clone(),
        revision: agent.trigger_revision,
        pull_request: agent.pull_request.as_ref().map(|pr| pr.link.clone()),
        offer_pr_events: agent.offers_pr_events(),
        triggers: state::shown(agent),
    })
}

/// A client's draft as it is stored: saved prompts copied, settings checked.
fn resolve(project_root: &Path, draft: TriggerDraft) -> Result<TriggerSpec, Refused> {
    let spec = draft.try_map(|message| message_text(project_root, message))?;
    spec.validate()
        .map_err(|error| refuse("INVALID_TRIGGER", error.to_string()))?;
    Ok(spec)
}

fn message_text(project_root: &Path, draft: MessageDraft) -> Result<TriggerMessage, Refused> {
    let (name, variables) = match draft {
        MessageDraft::Text { text, prompt } => return Ok(TriggerMessage { text, prompt }),
        MessageDraft::Prompt { prompt, variables } => (prompt, variables),
    };
    let prompt = template::find_template(project_root, &name)
        .ok_or_else(|| refuse("NOT_FOUND", format!("there is no saved prompt '{name}'")))?;
    let mut missing = template::extract_variables(&prompt.body);
    missing.retain(|variable| !variables.contains_key(variable));
    if !missing.is_empty() {
        return Err(refuse(
            "MISSING_VARIABLES",
            format!("the prompt '{name}' needs {}", missing.join(", ")),
        ));
    }
    Ok(TriggerMessage {
        text: template::render(&prompt, &variables),
        prompt: Some(name),
    })
}

/// Whether an agent with `access` in `cwd` may have the checks of `specs`.
pub(super) fn checks_allowed(
    access: &pu_core::roles::Access,
    cwd: &Path,
    specs: &[TriggerSpec],
) -> Result<(), Refused> {
    for command in specs.iter().filter_map(TriggerSpec::command) {
        access
            .runs(command, cwd, cwd)
            .map_err(|why| refuse(crate::roles::ROLE_REFUSED, why))?;
    }
    Ok(())
}

impl Engine {
    pub(super) async fn handle_trigger_request(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        self.trigger_request(principal, request)
            .await
            .unwrap_or_else(|refused| *refused)
    }

    async fn trigger_request(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Result<Response, Refused> {
        self.may_change_triggers(principal, &request).await?;
        match request {
            Request::AgentTriggersGet {
                project_root,
                agent_id,
            } => Ok(listed(&self.chat_entry(&project_root, &agent_id).await?)),
            Request::AgentTriggerAdd {
                project_root,
                agent_id,
                triggers,
            } => {
                self.chat_entry(&project_root, &agent_id).await?;
                let specs = self.resolve_triggers(&project_root, triggers).await?;
                self.add_triggers(principal, &project_root, &agent_id, specs)
                    .await
            }
            Request::AgentTriggerAddPreset {
                project_root,
                agent_id,
                name,
            } => {
                self.chat_entry(&project_root, &agent_id).await?;
                let specs = self.resolve_preset(&project_root, &name).await?;
                self.add_triggers(principal, &project_root, &agent_id, specs)
                    .await
            }
            Request::AgentTriggerUpdate {
                project_root,
                agent_id,
                trigger_id,
                trigger,
            } => {
                self.chat_entry(&project_root, &agent_id).await?;
                let mut specs = self.resolve_triggers(&project_root, vec![trigger]).await?;
                self.role_runs(&project_root, &agent_id, &specs).await?;
                self.may_run(principal, &project_root, &specs).await?;
                let spec = specs.remove(0);
                self.edit(&project_root, &agent_id, move |agent| {
                    let at = position(agent, &trigger_id)?;
                    state::edit(agent, at, |stored| {
                        state::update(stored, spec);
                        true
                    });
                    Ok(())
                })
                .await
            }
            Request::AgentTriggerSet {
                project_root,
                agent_id,
                trigger_id,
                state: switch,
            } => {
                let may_spawn = self.may_spawn(principal, &project_root).await;
                self.edit(&project_root, &agent_id, move |agent| {
                    let at = position(agent, &trigger_id)?;
                    // Asked of what is stored now, whatever it was before.
                    let spec = &agent.triggers[at].trigger.spec;
                    if switch != TriggerSwitch::Off && spec.command().is_some() {
                        may_spawn?;
                    }
                    state::set(agent, at, switch);
                    Ok(())
                })
                .await
            }
            Request::AgentTriggerRemove {
                project_root,
                agent_id,
                trigger_id,
            } => {
                self.edit(&project_root, &agent_id, move |agent| {
                    let at = position(agent, &trigger_id)?;
                    state::edit(agent, at, |_| false);
                    if agent.triggers.is_empty() {
                        agent.trigger_turn = None;
                    }
                    Ok(())
                })
                .await
            }
            Request::AgentTriggerReport {
                project_root,
                agent_id,
                trigger_id,
                report,
                reason,
            } => {
                let at_ms = chrono::Utc::now().timestamp_millis();
                let stuck = (report == TriggerReport::Stuck).then_some(reason);
                self.edit(&project_root, &agent_id, move |agent| {
                    state::reported(agent, trigger_id.as_deref(), stuck, at_ms)
                        .map_err(|why| refuse("INVALID_STATE", why))
                })
                .await
            }
            Request::AgentPrOfferDismiss {
                project_root,
                agent_id,
                ..
            } => {
                self.chat_entry(&project_root, &agent_id).await?;
                self.close_pr_offer(&project_root, &agent_id).await;
                Ok(listed(&self.chat_entry(&project_root, &agent_id).await?))
            }
            Request::AgentPrSubscribe {
                project_root,
                agent_id,
            } => {
                self.chat_entry(&project_root, &agent_id).await?;
                let specs = pu_core::types::pr_event_subscription();
                self.may_run(principal, &project_root, &specs).await?;
                // The turn that is last now is not news to them.
                let turn = self
                    .chat(&agent_id)
                    .await?
                    .trigger_view()
                    .await
                    .ended_turn();
                self.edit(&project_root, &agent_id, move |agent| {
                    agent.trigger_turn.get_or_insert(turn);
                    state::subscribe(agent, specs);
                    Ok(())
                })
                .await?;
                self.close_pr_offer(&project_root, &agent_id).await;
                Ok(listed(&self.chat_entry(&project_root, &agent_id).await?))
            }
            _ => unreachable!("dispatch sends only trigger requests here"),
        }
    }

    /// A chat's manifest entry; triggers are only for chats.
    async fn chat_entry(&self, project_root: &str, agent_id: &str) -> Result<AgentEntry, Refused> {
        let manifest = self
            .read_manifest_async(project_root)
            .await
            .map_err(|error| Self::error_response(&error))?;
        let (AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. }) = manifest
            .find_agent(agent_id)
            .ok_or_else(|| Self::agent_not_found(agent_id))?;
        if !agent.mode.is_chat() {
            return Err(refuse(
                "NOT_A_CHAT",
                format!("agent {agent_id} runs in a terminal; triggers are for chats"),
            ));
        }
        Ok(agent.clone())
    }

    async fn resolve_triggers(
        &self,
        project_root: &str,
        drafts: Vec<TriggerDraft>,
    ) -> Result<Vec<TriggerSpec>, Refused> {
        let root = project_root.to_owned();
        tokio::task::spawn_blocking(move || {
            let drafts = drafts.into_iter();
            drafts
                .map(|draft| resolve(Path::new(&root), draft))
                .collect()
        })
        .await
        .map_err(|error| refuse("INTERNAL_ERROR", error.to_string()))?
    }

    /// The triggers a preset adds to a chat.
    pub(super) async fn resolve_preset(
        &self,
        project_root: &str,
        name: &str,
    ) -> Result<Vec<TriggerSpec>, Refused> {
        let (root, preset) = (project_root.to_owned(), name.to_owned());
        let preset =
            tokio::task::spawn_blocking(move || trigger_preset::find(Path::new(&root), &preset))
                .await
                .map_err(|error| refuse("INTERNAL_ERROR", error.to_string()))?
                .ok_or_else(|| {
                    refuse("NOT_FOUND", format!("there is no trigger preset '{name}'"))
                })?;
        if let Some(error) = preset.error {
            return Err(refuse(
                "INVALID_TRIGGER",
                format!("the preset '{name}' can't be used: {error}"),
            ));
        }
        self.resolve_triggers(project_root, preset.triggers).await
    }

    /// A trigger that runs a command needs the grant that already allows
    /// running one in the project.
    async fn may_run(
        &self,
        principal: &Principal,
        project_root: &str,
        specs: &[TriggerSpec],
    ) -> Result<(), Refused> {
        if specs.iter().all(|spec| spec.command().is_none()) {
            return Ok(());
        }
        self.may_spawn(principal, project_root).await
    }

    /// A trigger acts for its chat, so an agent changes only those of a chat
    /// that may do no more than it may.
    async fn may_change_triggers(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Refused> {
        let (project_root, agent_id) = match request {
            Request::AgentTriggerAdd {
                project_root,
                agent_id,
                ..
            }
            | Request::AgentTriggerAddPreset {
                project_root,
                agent_id,
                ..
            }
            | Request::AgentTriggerUpdate {
                project_root,
                agent_id,
                ..
            }
            | Request::AgentTriggerSet {
                project_root,
                agent_id,
                ..
            }
            | Request::AgentPrSubscribe {
                project_root,
                agent_id,
            } => (project_root, agent_id),
            _ => return Ok(()),
        };
        let mine = principal.access();
        if mine.is_full() {
            return Ok(());
        }
        let entry = self.chat_entry(project_root, agent_id).await?;
        let theirs = self
            .roles()
            .of(agent_id, entry.role.as_deref(), &entry.started_by)?;
        if theirs.is_within(&mine) {
            return Ok(());
        }
        Err(refuse(
            crate::roles::ROLE_REFUSED,
            format!(
                "the agent {agent_id} may do things that your role `{}` can't, so you can't change its triggers",
                mine.role
            ),
        ))
    }

    /// A confined chat's checks keep to its lists too.
    async fn role_runs(
        &self,
        project_root: &str,
        agent_id: &str,
        specs: &[TriggerSpec],
    ) -> Result<(), Refused> {
        let entry = self.chat_entry(project_root, agent_id).await?;
        let access = self
            .roles()
            .of(agent_id, entry.role.as_deref(), &entry.started_by)?;
        checks_allowed(&access, Path::new(project_root), specs)
    }

    async fn may_spawn(&self, principal: &Principal, project_root: &str) -> Result<(), Refused> {
        let spawn = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": project_root, "agent": "", "prompt": "",
        }))
        .expect("a spawn request needs only these");
        self.authorize_request(principal, &spawn).await
    }

    async fn add_triggers(
        &self,
        principal: &Principal,
        project_root: &str,
        agent_id: &str,
        specs: Vec<TriggerSpec>,
    ) -> Result<Response, Refused> {
        self.may_run(principal, project_root, &specs).await?;
        self.role_runs(project_root, agent_id, &specs).await?;
        // The turn that is last now is not news to them.
        let turn = self.chat(agent_id).await?.trigger_view().await.ended_turn();
        self.edit(project_root, agent_id, move |agent| {
            agent.trigger_turn.get_or_insert(turn);
            for spec in specs {
                state::add(agent, spec, false);
            }
            Ok(())
        })
        .await
    }

    /// Change a chat's triggers and look at them again: a check running for one
    /// that is now off ends. Loads the chat if one is on. Answers the new list.
    async fn edit(
        &self,
        project_root: &str,
        agent_id: &str,
        change: impl FnOnce(&mut AgentEntry) -> Result<(), Refused> + Send + 'static,
    ) -> Result<Response, Refused> {
        self.chat_entry(project_root, agent_id).await?;
        let chat = self.live_chat(agent_id);
        {
            let _sending = match &chat {
                Some(chat) => Some(chat.trigger_send.lock().await),
                None => None,
            };
            self.change_triggers(project_root, agent_id, change)
                .await
                .map_err(|error| Self::error_response(&error))?
                .ok_or_else(|| Self::agent_not_found(agent_id))??;
        }
        let agent = self.chat_entry(project_root, agent_id).await?;
        if let Some(chat) = self.live_chat(agent_id) {
            self.watch_chat_triggers(&chat);
        // A suspended chat looks at them when it is resumed.
        } else if !agent.suspended && agent.triggers.iter().any(|stored| stored.trigger.is_on()) {
            match self.chat(agent_id).await {
                Ok(chat) => self.watch_chat_triggers(&chat),
                // The change is saved: it acts once the chat can be opened.
                Err(error) => {
                    tracing::warn!(agent = agent_id, ?error, "a trigger's chat did not open");
                }
            }
        }
        Ok(listed(&agent))
    }
}
