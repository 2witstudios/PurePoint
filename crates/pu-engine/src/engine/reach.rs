//! Whom an agent with a role can act through (HAND-5.14).
//!
//! What it types into another agent, answers for it or sets in it, that one
//! does with its own rights. So an agent asks these only of one that may do no
//! more than it may itself. A message isn't among them: the other decides
//! what it does with that. An agent without a role may do everything, and
//! notices nothing of this.

use std::sync::Arc;

use pu_core::conversation::ConversationAction as Action;
use pu_core::protocol::{Request, Response};
use pu_core::roles::Access;
use pu_core::types::AgentLocation;

use super::Engine;
use crate::callers::Refusal;
use crate::principal::Principal;
use crate::roles::ROLE_REFUSED;

#[cfg(test)]
#[path = "reach_tests.rs"]
mod tests;

/// The agent that `request` acts through, and what that is called.
fn acts_through(request: &Request) -> Option<(&str, &'static str)> {
    Some(match request {
        Request::Input { agent_id, .. } => (agent_id, "type into it"),
        Request::ConversationRespond { agent_id, .. } => (agent_id, "answer for it"),
        Request::ConversationAction {
            agent_id,
            action: Action::ImplementPlan { .. },
        } => (agent_id, "approve its plan"),
        // They say what it is asked about at all.
        Request::ConversationSetMode { agent_id, .. }
        | Request::ConversationSetSetting { agent_id, .. } => (agent_id, "change what it may do"),
        // They act for it.
        Request::AgentTriggerAdd { agent_id, .. }
        | Request::AgentTriggerAddPreset { agent_id, .. }
        | Request::AgentTriggerUpdate { agent_id, .. }
        | Request::AgentTriggerSet { agent_id, .. }
        | Request::AgentPrSubscribe { agent_id, .. } => (agent_id, "change its triggers"),
        _ => return None,
    })
}

impl Engine {
    /// Whether `principal` may do no less than the agent that `request` acts
    /// through, or a refusal that says who can do it instead.
    pub(crate) async fn may_act_through(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Refusal> {
        let mine = principal.access();
        if mine.is_full() {
            return Ok(());
        }
        let Some((agent, what)) = acts_through(request) else {
            return Ok(());
        };
        if self.access_of(agent).await?.is_within(&mine) {
            return Ok(());
        }
        Err(Box::new(Response::error(
            ROLE_REFUSED,
            format!(
                "the agent {agent} may do things that your role `{}` can't, so you can't {what}. Leave this to the person, or ask an agent that may do as much as {agent}",
                mine.role
            ),
        )))
    }

    /// What `agent` may do. A terminal has what its owner has.
    async fn access_of(&self, agent: &str) -> Result<Arc<Access>, Refusal> {
        let gone = || Box::new(Self::agent_not_found(agent));
        let (root, _) = self.resolve_agent(agent, None).await?;
        let manifest = self.read_manifest_async(&root.ok_or_else(gone)?).await;
        let manifest = manifest.map_err(|error| Box::new(Self::error_response(&error)))?;
        let (AgentLocation::Root(entry) | AgentLocation::Worktree { agent: entry, .. }) =
            manifest.find_agent(agent).ok_or_else(gone)?;
        self.roles()
            .of(agent, entry.role.as_deref(), &entry.started_by)
    }
}
