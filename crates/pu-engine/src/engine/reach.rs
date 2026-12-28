//! Whom an agent with a role can act through (HAND-5.14).
//!
//! What it types into another agent, answers for it or sets in it, that one
//! does with its own rights. So an agent asks these only of one that may do no
//! more than it may itself. A message isn't among them: the other decides
//! what it does with that. One that is a command is: the other's program
//! carries that out before anyone decides.
//!
//! What it leaves for others is the same a step later: a saved agent runs with
//! the rights of the role it names, and a tool, a prompt or a skill with those
//! of whoever uses it. So it saves agents only in roles that may do no more
//! than its own, and leaves the rest to the person. The terminal that a swarm
//! can open is empty, and belongs to whoever starts the swarm.
//!
//! An agent without a role may do everything, and notices nothing of this.

use std::path::Path;
use std::sync::Arc;

use pu_core::agent_def::find_agent_def_in;
use pu_core::conversation::ConversationAction as Action;
use pu_core::protocol::{Request, Response};
use pu_core::roles::Access;
use pu_core::swarm_def::{SwarmDef, find_swarm_def, find_swarm_def_in};
use pu_core::types::AgentLocation;

use super::Engine;
use super::had_a_say::{ForOthers, for_others};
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
        Request::ConversationSend { agent_id, text, .. }
        | Request::ConversationSubmit { agent_id, text, .. }
        | Request::ConversationSubmitSteered { agent_id, text, .. }
            if is_command(text) =>
        {
            (
                agent_id,
                "run a command in it, which is what a message that starts with `/` or `!` does. Begin with a word to send it as a message",
            )
        }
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
        // Those below act without a check that is off, gone or said to be done.
        | Request::AgentTriggerSet { agent_id, .. }
        | Request::AgentTriggerRemove { agent_id, .. }
        | Request::AgentPrSubscribe { agent_id, .. } => (agent_id, "change its triggers"),
        Request::AgentTriggerReport { agent_id, .. } => (agent_id, "say how its loop went"),
        _ => return None,
    })
}

/// Whether an agent's program can take `text` for a command. A path at the
/// start counts too: a skill in a folder has a name like `/apps/web:deploy`.
fn is_command(text: &str) -> bool {
    let unseen = |c: char| c.is_whitespace() || pu_core::roles::hidden(c);
    text.trim_start_matches(unseen).starts_with(['/', '!'])
}

/// What an agent with a role can't leave for others, and how the person does it.
fn left_to_the_person(what: ForOthers) -> Option<(&'static str, &'static str)> {
    Some(match what {
        ForOthers::Tool => (
            "add, change or turn on one of the person's tools: every agent would run it",
            "in the app under Agents & skills, or with `pu tool`",
        ),
        ForOthers::Skill => (
            "change the person's own skills: every agent reads them. One of this project's you can",
            "in the app under Agents & skills",
        ),
        ForOthers::Prompt => (
            "save a prompt: agents that may do more would start with it",
            "in the app under Agents & skills",
        ),
        ForOthers::Preset => (
            "save triggers for others: they would act for agents that may do more",
            "in the app under Agents & skills",
        ),
        ForOthers::Check => (
            "turn a commit check on or off: it runs as the person. A new or changed one is off until they turn it on",
            "in Settings, or with `pu gate on` and `pu gate off`",
        ),
        ForOthers::Start => (
            "change how agents are started: every new one would start that way",
            "in the app under Settings › Agents",
        ),
        ForOthers::Agent | ForOthers::Swarm => return None,
    })
}

/// What runs in the place of PurePoint itself, and holds nobody to a role: an
/// app that the daemon opens for an update, and an older release.
fn in_purepoints_place(request: &Request) -> Option<&'static str> {
    match request {
        Request::RegisterApp { .. } => Some(
            "say which app updates PurePoint: PurePoint would open it. The PurePoint app does that itself when the person opens it",
        ),
        Request::DaemonUpdate { version: Some(_) }
        | Request::MeshUpdate {
            version: Some(_), ..
        } => Some(
            "choose the version of an update: an older one may not hold agents to their roles. Leave the version out for the latest, or ask the person to do it",
        ),
        _ => None,
    }
}

/// The roles of the saved agents that `request` takes away from a project, and
/// of those for every project that have the same name and take their place.
fn uncovers(request: &Request) -> Option<[Vec<Option<String>>; 2]> {
    let (Request::DeleteAgentDef {
        project_root,
        name,
        scope,
    }
    | Request::DeleteSwarmDef {
        project_root,
        name,
        scope,
    }) = request
    else {
        return None;
    };
    if scope != "local" {
        return None;
    }
    let root = Path::new(project_root);
    let role = |name: &str| find_agent_def_in(root, name, None).and_then(|def| def.role);
    let of_a_swarm = |def: SwarmDef| def.roster.iter().map(|it| role(&it.agent_def)).collect();
    let both = ["local", "global"].map(|scope| match request {
        Request::DeleteSwarmDef { .. } => {
            find_swarm_def_in(root, name, Some(scope)).map(of_a_swarm)
        }
        _ => find_agent_def_in(root, name, Some(scope)).map(|def| vec![def.role]),
    });
    Some(both.map(Option::unwrap_or_default))
}

/// The names of the agents that `request` saves or has in what it replaces,
/// each with its role. What a project uses in its place counts as replaced.
fn saves(request: &Request) -> Vec<(String, Option<String>)> {
    match request {
        Request::SaveAgentDef {
            project_root,
            name,
            role,
            ..
        } => {
            let root = Path::new(project_root);
            let own = find_agent_def_in(root, name, Some("local"));
            // Left out, the file keeps the one it has.
            let new = role.clone().or_else(|| own.and_then(|def| def.role));
            let old = find_agent_def_in(root, name, None).map(|def| def.role);
            let roles = std::iter::once(new).chain(old);
            roles.map(|role| (name.clone(), role)).collect()
        }
        Request::SaveSwarmDef {
            project_root,
            name,
            roster,
            ..
        } => {
            let root = Path::new(project_root);
            let old = find_swarm_def(root, name).map(|def| def.roster);
            let old = old.into_iter().flatten().map(|entry| entry.agent_def);
            let mut names: Vec<_> = roster.iter().map(|entry| entry.agent_def.clone()).collect();
            names.extend(old);
            names.sort();
            names.dedup();
            let with_role = |name: String| {
                let role = find_agent_def_in(root, &name, None).and_then(|def| def.role);
                (name, role)
            };
            names.into_iter().map(with_role).collect()
        }
        _ => Vec::new(),
    }
}

impl Engine {
    /// Whether `principal`, if it has a role, may leave for others what
    /// `request` changes for them, or a refusal that says who can do it
    /// instead.
    pub(crate) async fn may_leave_for_others(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Refusal> {
        let mine = principal.access();
        if mine.is_full() {
            return Ok(());
        }
        let mine = self.own_tools().held(&mine)?;
        let refuse = |why: String| {
            let role = &mine.role;
            let text = format!("your role `{role}` can't {why}");
            Err(Box::new(Response::error(ROLE_REFUSED, text)))
        };
        if let Some(what) = in_purepoints_place(request) {
            return refuse(what.to_owned());
        }
        if matches!(request, Request::MeshGrant { .. }) {
            return refuse(
                "give a phone or a machine more access: who may do more in this mesh is the person's to say, or an agent's without a role. Taking access away you can. Ask the person to do it, in the app under Settings › Machines & devices, or with `pu mesh grant`".into(),
            );
        }
        if self.uncovers_more(request, &mine).await? {
            return refuse(
                "delete this: the one of the same name for every project would take its place, and it may do more than you. Ask the person to do it, in the app under Agents & skills".into(),
            );
        }
        let what = match request {
            // Off, it no longer holds others back.
            Request::CommitCheckSet { .. } => ForOthers::Check,
            request => match for_others(self, request).await {
                Some(what) => what,
                None => return Ok(()),
            },
        };
        if let Some((what, how)) = left_to_the_person(what) {
            return refuse(format!("{what}. Ask the person to do it, {how}"));
        }
        let (Request::SaveAgentDef {
            project_root,
            scope,
            ..
        }
        | Request::SaveSwarmDef {
            project_root,
            scope,
            ..
        }) = request
        else {
            return Ok(());
        };
        let how = "ask the person to do it, in the app under Agents & skills";
        // Another project may have a freer role of the same name.
        if scope != "local" {
            return refuse(format!(
                "save one for every project. Save it for this one, or {how}"
            ));
        }
        let asked = request.clone();
        let saved = tokio::task::spawn_blocking(move || saves(&asked)).await;
        let saved = saved
            .map_err(|error| Box::new(Response::error("INTERNAL_ERROR", error.to_string())))?;
        for (name, role) in saved {
            let Some(role) = role else {
                return refuse(format!(
                    "save or replace this: the agent `{name}` has no role there, so it may do more than you. Name a role that may do no more than yours, or {how}"
                ));
            };
            let theirs = self
                .roles()
                .uncut(project_root, &role)
                .await
                .map_err(Box::new)?;
            if !theirs.is_within(&mine) {
                return refuse(format!(
                    "save or replace this: the agent `{name}` is in the role `{role}`, which may do more than yours. Name a role that may do no more, or {how}"
                ));
            }
        }
        Ok(())
    }

    /// Whether what takes the place of what `request` deletes may do more than
    /// `mine`, and more than that did.
    async fn uncovers_more(&self, request: &Request, mine: &Access) -> Result<bool, Refusal> {
        if !matches!(
            request,
            Request::DeleteAgentDef { .. } | Request::DeleteSwarmDef { .. }
        ) {
            return Ok(false);
        }
        let asked = request.clone();
        let found = tokio::task::spawn_blocking(move || uncovers(&asked)).await;
        let found = found
            .map_err(|error| Box::new(Response::error("INTERNAL_ERROR", error.to_string())))?;
        let (Some([gone, instead]), Some(root)) = (found, request.project_root()) else {
            return Ok(false);
        };
        Ok(self.gives_more(root, gone, instead, mine).await)
    }

    /// Whether one of the roles `instead` may do more than `mine`, and more
    /// than each of those that are `gone`.
    async fn gives_more(
        &self,
        root: &str,
        gone: Vec<Option<String>>,
        instead: Vec<Option<String>>,
        mine: &Access,
    ) -> bool {
        let mut gave = Vec::new();
        for role in gone {
            gave.extend(self.saved_role_gives(root, role).await);
        }
        for role in instead {
            if let Some(theirs) = self.saved_role_gives(root, role).await
                && !theirs.is_within(mine)
                && !gave.iter().any(|gave| theirs.is_within(gave))
            {
                return true;
            }
        }
        false
    }

    /// What a saved agent in `role` may do: all without one, and nothing in
    /// one that isn't there or isn't approved, since it doesn't start.
    async fn saved_role_gives(&self, root: &str, role: Option<String>) -> Option<Access> {
        match role {
            None => Some(Access::default()),
            Some(role) => self.roles().uncut(root, &role).await.ok(),
        }
    }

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
        // The person may have lowered the level of either role since.
        let theirs = self.own_tools().held(&*self.access_of(agent).await?)?;
        if theirs.is_within(&self.own_tools().held(&mine)?) {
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
        // No manifest has a plain shell.
        if let Some(access) = self.callers.shell_access(agent) {
            return Ok(access);
        }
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
