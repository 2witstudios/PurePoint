//! Which phones and computers had a say in an agent here (HAND-5.12): it was
//! started from there, or got a message, keys, an answer or a trigger from
//! there, or from an agent that had. An agent does something in the place of
//! the person only when all of them may answer for the person here.
//!
//! It can't see what an agent reads: files, branches, web pages, what a tool
//! answers. Nor what it
//! was told before PurePoint kept this.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::sync::{Mutex, MutexGuard, PoisonError};

use pu_core::private_fs::write_private_file;
use pu_core::protocol::Response;
use pu_core::protocol::{Request, TriggerSwitch};
use pu_core::roles::Who;
use pu_core::types::AgentLocation;
use serde::{Deserialize, Serialize};

use super::Engine;
use super::confirmed::NOT_CONFIRMED;
use super::mesh::Refusal;
use super::mesh_devices::refusal;
use crate::principal::{AgentCaller, Launcher, Principal};
use crate::roles::PERSON_ONLY;

/// In the mesh's folder: who has a say from elsewhere is in a mesh. It isn't in
/// the project, whose files an agent changes.
const FILE: &str = "had-a-say.json";
/// Where one goes that can't be read.
const DAMAGED: &str = "had-a-say.damaged.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// By agent, the members that had a say in it.
    agents: BTreeMap<String, BTreeSet<String>>,
    /// Set once a file couldn't be read: only the agents that began since, of
    /// which `agents` tells everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<BTreeSet<String>>,
    /// The file that couldn't be read is still in its place.
    #[serde(skip)]
    unread: bool,
}

impl Kept {
    fn knows(&self, agent: &str) -> bool {
        let since = self.since.as_ref();
        since.is_none_or(|since| since.contains(agent))
    }

    fn add(&mut self, agent: &str, say: &Say, begins: bool) {
        if !say.members.is_empty() {
            let of = self.agents.entry(agent.to_owned()).or_default();
            of.extend(say.members.iter().cloned());
        }
        if let Some(since) = &mut self.since {
            if !say.all {
                since.remove(agent);
            } else if begins {
                since.insert(agent.to_owned());
            }
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// Unset until it is first needed.
    kept: Option<Kept>,
    /// The file lacks some of it.
    unsaved: bool,
}

#[derive(Debug, Default)]
pub(super) struct HadASay(Mutex<State>);

/// Who is behind something that is asked or said.
#[derive(Debug)]
struct Say {
    members: BTreeSet<String>,
    /// Nothing is missing, as far as this computer can know.
    all: bool,
}

#[cfg(test)]
#[path = "had_a_say_tests.rs"]
mod tests;

/// The agent that `request` puts something to. Not among it is what only
/// stops something or shows it differently, and what sends again what was
/// noted when it came.
fn told(request: &Request) -> Option<&str> {
    use pu_core::conversation::ConversationAction as Action;
    match request {
        Request::ConversationSend { agent_id, .. }
        | Request::ConversationSubmit { agent_id, .. }
        | Request::ConversationSubmitSteered { agent_id, .. }
        | Request::ConversationRespond { agent_id, .. }
        | Request::ConversationAction {
            agent_id,
            action: Action::Review { .. } | Action::ImplementPlan { .. } | Action::Rename { .. },
        }
        // What it is asked about at all, and more.
        | Request::ConversationSetMode { agent_id, .. }
        | Request::ConversationSetSetting { agent_id, .. }
        // It is told its name.
        | Request::Rename { agent_id, .. }
        | Request::Input { agent_id, .. } => Some(agent_id),
        request => triggers(request),
    }
}

/// The agent whose triggers `request` adds to, changes or switches on.
fn triggers(request: &Request) -> Option<&str> {
    match request {
        Request::AgentTriggerSet {
            state: TriggerSwitch::Off,
            ..
        } => None,
        Request::AgentTriggerAdd { agent_id, .. }
        | Request::AgentTriggerAddPreset { agent_id, .. }
        | Request::AgentTriggerUpdate { agent_id, .. }
        | Request::AgentTriggerSet { agent_id, .. }
        | Request::AgentPrSubscribe { agent_id, .. } => Some(agent_id),
        _ => None,
    }
}

fn members(ids: &[String]) -> impl Iterator<Item = String> + '_ {
    let is_one = |id: &&String| pu_core::mesh::is_device(id) || pu_core::mesh::is_computer(id);
    ids.iter().filter(is_one).cloned()
}

impl Engine {
    fn said(&self) -> MutexGuard<'_, State> {
        let state = self.had_a_say.0.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    /// Call `f` with what is kept.
    fn with_said<T>(&self, f: impl FnOnce(&mut Kept, &mut bool) -> T) -> T {
        let mut state = self.said();
        let State { kept, unsaved } = &mut *state;
        f(kept.get_or_insert_with(|| self.read_said()), unsaved)
    }

    fn read_said(&self) -> Kept {
        let Some(store) = self.mesh_store_if_any() else {
            return Kept::default();
        };
        let file = store.dir().join(FILE);
        let read = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::from),
            Err(error) if error.kind() == ErrorKind::NotFound => return Kept::default(),
            Err(error) => Err(error),
        };
        read.unwrap_or_else(|error| {
            tracing::error!(%error, "who had a say in the agents can't be read: none that began before stands in for the person");
            let mut kept = Kept {
                since: Some(BTreeSet::new()),
                unread: true,
                ..Kept::default()
            };
            if let Err(error) = self.write_said(&mut kept) {
                tracing::warn!(%error, "could not begin a new one");
            }
            kept
        })
    }

    /// The whole of it, in the place of what was there. One that couldn't be
    /// read is put aside first, or stays.
    fn write_said(&self, kept: &mut Kept) -> std::io::Result<()> {
        let Some(store) = self.mesh_store_if_any() else {
            return Ok(());
        };
        let file = store.dir().join(FILE);
        if kept.unread {
            // Copied, so that this one says so again until the new one is there.
            std::fs::copy(&file, store.dir().join(DAMAGED))?;
        }
        write_private_file(&file, &serde_json::to_vec_pretty(kept)?)?;
        kept.unread = false;
        Ok(())
    }

    /// Note that `say` had one in `agents`, which `begin` now or are there. It
    /// is written only where that is new. Where it can't be, that is an error
    /// if it `must` be, and else it is kept for the next time.
    fn note_said(
        &self,
        agents: &[String],
        say: &Say,
        must: bool,
        begin: bool,
    ) -> std::io::Result<()> {
        self.with_said(|kept, unsaved| {
            let mut next = kept.clone();
            for agent in agents {
                next.add(agent, say, begin);
            }
            let settled = !*unsaved || say.members.is_empty();
            if settled && next == *kept {
                return Ok(());
            }
            match self.write_said(&mut next) {
                Ok(()) => *unsaved = false,
                Err(error) if must => return Err(error),
                Err(error) => {
                    tracing::warn!(%error, "who had a say in an agent is kept in memory only");
                    *unsaved = true;
                }
            }
            *kept = next;
            Ok(())
        })
    }

    /// `agents` are gone for good.
    pub(super) fn forget_said(&self, agents: &[String]) {
        self.with_said(|kept, unsaved| {
            let mut next = kept.clone();
            for agent in agents {
                next.agents.remove(agent);
                if let Some(since) = &mut next.since {
                    since.remove(agent);
                }
            }
            if next == *kept {
                return;
            }
            if let Err(error) = self.write_said(&mut next) {
                tracing::warn!(%error, "a removed agent stays in the file");
                *unsaved = true;
            }
            *kept = next;
        });
    }

    fn said_to(&self, agent: &str) -> Say {
        self.with_said(|kept, _| Say {
            members: kept.agents.get(agent).cloned().unwrap_or_default(),
            all: kept.knows(agent),
        })
    }

    /// The phones and computers behind `agent`: the one place that knows it,
    /// for whatever an agent does in the place of the person.
    fn behind(&self, agent: &AgentCaller) -> Say {
        let mut say = self.said_to(&agent.agent_id);
        say.members.extend(members(&agent.started_by));
        say
    }

    /// Before `principal` puts something to an agent with `request`: note who
    /// had a say in it. An error where it can't be noted and nothing may be
    /// delivered therefore.
    pub(crate) async fn note_a_say(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Refusal> {
        let Some(agent) = told(request) else {
            return Ok(());
        };
        let say = match principal {
            Principal::Local | Principal::Terminal => return Ok(()),
            Principal::Agent(agent) => self.behind(agent),
            Principal::Peer(_) => Say {
                members: members(&principal.launcher().agents).collect(),
                all: true,
            },
        };
        // Once it is noted, a message or a key costs no more than this.
        let noted = self.with_said(|kept, unsaved| {
            let none = say.members.is_empty();
            let of = kept.agents.get(agent);
            (none || of.is_some_and(|of| !*unsaved && of.is_superset(&say.members)))
                && (say.all || !kept.knows(agent))
        });
        if noted {
            return Ok(());
        }
        let agents = self.who_is_told(agent).await?;
        let ids = say.members.iter().map(String::as_str);
        let must = triggers(request).is_some() || !self.not_confirmed(ids).is_empty();
        self.note_said(&agents, &say, must, false)
            .map_err(|error| self.not_noted(&say, &error))
    }

    fn not_noted(&self, say: &Say, error: &std::io::Error) -> Refusal {
        let names = say.members.iter().map(|id| self.machine_name(Some(id)));
        let names = names.collect::<Vec<_>>().join(" and ");
        refusal(
            "IO_ERROR",
            format!(
                "nothing was done: PurePoint has to note that {names} had a say in this agent, and couldn't write it down: {error}"
            ),
        )
    }

    /// Whom something reaches that is put to `agent`: in a terminal that an
    /// agent opened, that one too. Nobody, if there is no such agent.
    async fn who_is_told(&self, agent: &str) -> Result<Vec<String>, Refusal> {
        let mut told = vec![agent.to_owned()];
        if self.live_chat(agent).is_some() {
            return Ok(told);
        }
        let Ok((root, _)) = self.resolve_agent(agent, None).await else {
            return Ok(Vec::new());
        };
        if let Some(root) = root {
            let manifest = self.read_manifest_async(&root).await;
            let manifest = manifest.map_err(|error| Box::new(Self::error_response(&error)))?;
            if let Some(AgentLocation::Root(entry) | AgentLocation::Worktree { agent: entry, .. }) =
                manifest.find_agent(agent)
                && (entry.agent_type == "terminal" || entry.command.is_some())
                && let Some(by) = entry.started_by.first().filter(|by| by.starts_with("ag-"))
            {
                told.push(by.clone());
            }
        }
        Ok(told)
    }

    /// `agent` is about to start for `by`: whoever had a say in the agent that
    /// starts it, or that it is made from, has one in it.
    pub(super) fn note_a_start(&self, agent: &str, by: &Launcher) -> Result<(), Response> {
        let mut say = Say {
            members: BTreeSet::new(),
            all: true,
        };
        let starter = by.agents.first().filter(|by| by.starts_with("ag-"));
        if let Some(starter) = starter {
            say = self.said_to(starter);
        }
        if let Some(from) = &by.made_from {
            let from = self.behind(from);
            say.members.extend(from.members);
            say.all &= from.all;
        }
        let ids = say.members.iter().map(String::as_str);
        let must = !self.not_confirmed(ids).is_empty();
        self.note_said(&[agent.to_owned()], &say, must, true)
            .map_err(|error| *self.not_noted(&say, &error))
    }

    /// Whether `agent` may do what the person let agents do for them when they
    /// chose never to be asked ([`crate::roles::is_let_do`]). An error where
    /// someone elsewhere is behind it, which says what helps.
    pub(crate) fn stands_in(&self, agent: &AgentCaller) -> Result<bool, Refusal> {
        if !self.own_tools().never_asks() {
            return Ok(false);
        }
        if !crate::roles::could_stand_in(agent) {
            let mut above = agent.access.chain.iter();
            let machine = above.find_map(|link| match &link.who {
                Who::NoRoleOn { machine } => Some(machine),
                _ => None,
            });
            return match machine.filter(|_| agent.access.is_full()) {
                Some(machine) => Err(refusal(
                    PERSON_ONLY,
                    format!(
                        "you were started from {}, and only an agent started on this machine can do this for the person: ask them to do it, or to start one here",
                        self.machine_name(Some(machine))
                    ),
                )),
                None => Ok(false),
            };
        }
        let behind = self.behind(agent);
        if !behind.all {
            return Err(refusal(
                PERSON_ONLY,
                "PurePoint can't read any more who had a say in what you do, so only an agent that the person starts anew on this machine can do this for them",
            ));
        }
        let unconfirmed = self.not_confirmed(behind.members.iter().map(String::as_str));
        let policy = self.mesh_policy();
        let is_in = |id: &&String| policy.as_ref().is_some_and(|it| it.member(id).is_some());
        if !unconfirmed.iter().all(|id| is_in(&id)) {
            return Err(refusal(
                PERSON_ONLY,
                "a phone or machine that is no longer in this mesh had a say in what you do, so only an agent that the person starts anew on this machine can do this for them",
            ));
        }
        match self.says_confirm(&unconfirmed) {
            None => Ok(true),
            Some(says) => {
                self.tried(unconfirmed);
                Err(refusal(
                    NOT_CONFIRMED,
                    format!(
                        "a phone or machine had a say in what you do that the person hasn't confirmed here, and only they can change that. Tell them: {says}"
                    ),
                ))
            }
        }
    }
}
