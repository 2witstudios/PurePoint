//! Which agents are the person's (HAND-5.15): of those that nobody knows who
//! is behind ([`super::Kept::knows`]), the person can say so. It waits for them
//! in the app's Settings and in `pu whose`. Nothing else waits for it, and
//! nothing asks them by itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use pu_core::protocol::{Response, WhoseAgent};

use super::{Kept, elsewhere};
use crate::engine::Engine;
use crate::engine::mesh_devices::refusal;
use crate::principal::Principal;

/// An agent that the projects have, and who started it, as they say.
struct Listed {
    agent: WhoseAgent,
    by: Option<String>,
}

/// Whether `by` is a phone or a computer.
fn is_elsewhere(by: &str) -> bool {
    pu_core::mesh::is_device(by) || pu_core::mesh::is_computer(by)
}

/// The agents and terminals of `roots`, of which the last is this computer's
/// Home if `has_home`. Those of a manifest that can't be read aren't there.
fn listed(roots: &[PathBuf], has_home: bool) -> BTreeMap<String, Listed> {
    let mut all = BTreeMap::new();
    for (index, root) in roots.iter().enumerate() {
        let Ok(manifest) = pu_core::manifest::read_manifest(root) else {
            continue;
        };
        let is_home = has_home && index + 1 == roots.len();
        let project = root.file_name().filter(|_| !is_home);
        let project = project.map(|name| name.to_string_lossy().into_owned());
        for entry in manifest.all_agents() {
            let agent = WhoseAgent {
                id: entry.id.clone(),
                name: entry.name.clone(),
                project: project.clone(),
                terminal: entry.agent_type == "terminal" || entry.command.is_some(),
                from: None,
            };
            let mut by = elsewhere(&entry.started_by).into_iter();
            let by = by.find(|by| is_elsewhere(by));
            all.entry(entry.id.clone()).or_insert(Listed { agent, by });
        }
    }
    all
}

impl Kept {
    /// Whether the person is still asked about `agent`.
    fn asks_about(&self, agent: &str) -> bool {
        !self.knows(agent) && !self.not_mine.contains(agent)
    }
}

impl Engine {
    /// Where agents are kept: the projects, and last this computer's Home.
    pub(super) fn roots_of_agents(&self) -> Vec<PathBuf> {
        let projects = self.registered_projects().into_iter().map(PathBuf::from);
        projects.chain(self.home_scope_on_disk()).collect()
    }

    async fn all_listed(&self) -> BTreeMap<String, Listed> {
        let (roots, has_home) = (self.roots_of_agents(), self.home_scope_on_disk().is_some());
        let read = tokio::task::spawn_blocking(move || listed(&roots, has_home));
        read.await.unwrap_or_default()
    }

    /// `AgentsWhose`. Whoever calls this made sure that the person asks.
    pub(in crate::engine) async fn agents_whose(&self, principal: &Principal) -> Response {
        self.still_asks(principal, self.all_listed().await)
    }

    fn still_asks(&self, principal: &Principal, listed: BTreeMap<String, Listed>) -> Response {
        let (open, lost) = self.with_said(|kept, _| {
            let listed = listed.into_values();
            let open = listed.filter(|it| kept.asks_about(&it.agent.id));
            // What this computer noted itself, an agent can't have changed.
            let open = open.map(|mut it| {
                let mut noted = kept.starts.get(&it.agent.id).into_iter().flatten();
                it.by = noted.find(|by| is_elsewhere(by)).cloned().or(it.by);
                it
            });
            (open.collect::<Vec<_>>(), kept.lost)
        });
        let agents = open.into_iter().map(|Listed { agent, by }| WhoseAgent {
            from: by.map(|by| self.machine_name(Some(&by))),
            ..agent
        });
        Response::AgentsWhose {
            agents: agents.collect(),
            lost,
            confirm_first: self.confirm_first(principal),
        }
    }

    /// `AgentsSayWhose`: `mine` are the person's, `not_mine` aren't. Whoever
    /// calls this made sure that the person asks, and at this computer for
    /// `mine` in the app ([`crate::roles::says_mine`]).
    ///
    /// A phone that says `mine` has a say in that agent from then on, as with a
    /// message: it counts only as long as the phone is confirmed, also where
    /// that ends while this is being answered.
    pub(in crate::engine) async fn agents_say_whose(
        &self,
        principal: &Principal,
        mine: Vec<String>,
        not_mine: Vec<String>,
    ) -> Response {
        // That one isn't theirs only takes away.
        if !mine.is_empty()
            && let Err(refused) = self.may_answer_for_the_person(principal)
        {
            return *refused;
        }
        let listed = self.all_listed().await;
        let mine: BTreeSet<_> = mine.into_iter().collect();
        let not_mine: BTreeSet<_> = not_mine.into_iter().collect();
        if mine.is_empty() && not_mine.is_empty() {
            return *refusal("INVALID_ARGUMENT", "it names no agent");
        }
        if let Some(id) = mine.intersection(&not_mine).next() {
            return *refusal("INVALID_ARGUMENT", format!("{id} can't be both"));
        }
        // One that isn't theirs may have gone meanwhile.
        if let Some(id) = mine.iter().find(|id| !listed.contains_key(*id)) {
            return *refusal(
                "AGENT_NOT_FOUND",
                format!("nothing was changed: no agent on this machine has the ID {id}"),
            );
        }
        let says_so = self.behind_it(principal).members;
        let written = self.with_said(|kept, unsaved| {
            let mut next = kept.clone();
            for id in &mine {
                if !says_so.is_empty() {
                    let of = next.agents.entry(id.clone()).or_default();
                    of.extend(says_so.iter().cloned());
                }
                next.known.insert(id.clone());
                next.not_mine.remove(id);
            }
            for id in not_mine.iter().filter(|id| listed.contains_key(*id)) {
                next.known.remove(id);
                next.not_mine.insert(id.clone());
            }
            // Whatever is unknown later isn't because of that.
            next.lost &= listed.keys().any(|id| next.asks_about(id));
            self.write_said(&mut next)?;
            *unsaved = false;
            *kept = next;
            std::io::Result::Ok(())
        });
        if let Err(error) = written {
            tracing::error!(%error, "could not write which agents are the person's");
            return *refusal(
                "IO_ERROR",
                format!("nothing was changed: PurePoint couldn't write it down: {error}"),
            );
        }
        let by = principal.peer_member_id();
        for id in &mine {
            self.join_audit_by("agent_mine", id, by);
        }
        for id in &not_mine {
            self.join_audit_by("agent_not_mine", id, by);
        }
        self.still_asks(principal, listed)
    }

    /// Why `principal`, of which nobody knows who is behind it, may not do
    /// something, and what the person can do about it, and where.
    pub(super) fn says_unknown(&self, principal: &Principal, here: &str, anew: &str) -> String {
        let (id, is_agent) = match principal {
            Principal::Agent(agent) => (Some(&agent.agent_id), true),
            Principal::Terminal(terminal) => (terminal.agent_id.as_ref(), false),
            Principal::Local | Principal::Peer(_) => (None, false),
        };
        let (said_no, lost) = self.with_said(|kept, _| {
            let said_no = id.is_some_and(|id| kept.not_mine.contains(id));
            (said_no, kept.lost)
        });
        if said_no {
            let said = if is_agent {
                "the person said that you aren't theirs"
            } else {
                "you said that this terminal isn't yours"
            };
            return format!("{said}, so only {anew}");
        }
        let why = if lost {
            "it lost its note of it"
        } else {
            "it has no note of it"
        };
        let unknown = format!("PurePoint doesn't know who had a say in {here}: {why}");
        let asked = id.filter(|id| {
            let home = self.home_scope_on_disk().is_some();
            listed(&self.roots_of_agents(), home).contains_key(*id)
        });
        let Some(id) = asked else {
            return format!("{unknown}. So only {anew}");
        };
        let can = if is_agent {
            "The person can say that you are theirs"
        } else {
            "You can say that it is yours"
        };
        let place = crate::roles::WHERE_TO_SAY_MINE;
        format!(
            "{unknown}. {can} ({id}): at “Which of these are yours?” {place}. Without that, only {anew}"
        )
    }
}
