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
use crate::principal::{A_TOOL, Principal};

/// An agent that the projects have, and who started it, as they say.
struct Listed {
    agent: WhoseAgent,
    by: Option<String>,
}

/// By which ID it is kept who had a say in `principal`.
fn kept_as(principal: &Principal) -> Option<&String> {
    match principal {
        Principal::Agent(agent) => Some(&agent.agent_id),
        Principal::Terminal(terminal) => terminal.agent_id.as_ref(),
        Principal::Local | Principal::Peer(_) => None,
    }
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
                said_on: None,
            };
            let mut by = elsewhere(&entry.started_by).into_iter();
            let by = by.find(|by| is_elsewhere(by));
            all.entry(entry.id.clone()).or_insert(Listed { agent, by });
        }
    }
    all
}

impl Kept {
    /// Whether nobody knows who is behind `agent`, and the person hasn't said
    /// it either.
    fn is_open(&self, agent: &str) -> bool {
        !self.knows(agent) && !self.not_mine.contains(agent)
    }

    /// The phone on which the person said that `agent` is theirs, if it isn't
    /// among those `confirmed` any more: then they are asked again, unless
    /// saying it again wouldn't help, since that phone or one that `is_gone`
    /// had a say in it too.
    fn said_in_vain(
        &self,
        agent: &str,
        confirmed: &[String],
        is_gone: impl Fn(&str) -> bool,
    ) -> Option<&String> {
        let mut on = self.said_on.get(agent)?.iter();
        let mut had = self.agents.get(agent).into_iter().flatten();
        if had.any(|by| *by != A_TOOL && is_gone(by)) {
            return None;
        }
        on.find(|id| !confirmed.contains(id) && self.only_spoke_for(agent, id))
    }

    /// Whether all that `by` had to do with `agent` is that the person said on
    /// it that the agent is theirs.
    fn only_spoke_for(&self, agent: &str, by: &str) -> bool {
        let has = |all: &BTreeMap<String, BTreeSet<String>>| {
            all.get(agent).is_some_and(|of| of.contains(by))
        };
        has(&self.said_on) && !has(&self.agents)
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
        let (confirmed, policy) = (self.confirmed_here(), self.mesh_policy());
        let is_gone = |id: &str| policy.as_ref().is_none_or(|it| it.member(id).is_none());
        let (mut open, mut not_mine) = (Vec::new(), Vec::new());
        let lost = self.with_said(|kept, _| {
            for mut it in listed.into_values() {
                let id = &it.agent.id;
                let vain = kept.said_in_vain(id, &confirmed, is_gone).cloned();
                let of = match () {
                    () if kept.not_mine.contains(id) => &mut not_mine,
                    () if vain.is_some() || kept.is_open(id) => &mut open,
                    () => continue,
                };
                // What this computer noted itself, an agent can't have changed.
                let mut noted = kept.starts.get(id).into_iter().flatten();
                it.by = noted.find(|by| is_elsewhere(by)).cloned().or(it.by);
                of.push((it, vain));
            }
            kept.lost
        });
        let named = |all: Vec<(Listed, Option<String>)>| {
            let name = |id: Option<String>| id.map(|id| self.machine_name(Some(&id)));
            let all = all.into_iter();
            all.map(|(Listed { agent, by }, said_on)| WhoseAgent {
                from: name(by),
                said_on: name(said_on),
                ..agent
            })
            .collect()
        };
        Response::AgentsWhose {
            agents: named(open),
            not_mine: named(not_mine),
            lost,
            confirm_first: self.confirm_first(principal),
        }
    }

    /// `AgentsSayWhose`: `mine` are the person's, `not_mine` aren't. Whoever
    /// calls this made sure that the person asks, and at this computer for
    /// `mine` in the app ([`crate::roles::says_mine`]).
    ///
    /// Said on a phone, `mine` counts only as long as the phone is confirmed,
    /// also where that ends while this is being answered. After that they are
    /// asked again.
    pub(in crate::engine) async fn agents_say_whose(
        &self,
        principal: &Principal,
        mine: Vec<String>,
        not_mine: Vec<String>,
    ) -> Response {
        // Also that one isn't theirs: it would end what the person has.
        if let Err(refused) = self.may_answer_for_the_person(principal) {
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
                // In the place of one that doesn't count any more.
                next.said_on.remove(id);
                if !says_so.is_empty() {
                    next.said_on.insert(id.clone(), says_so.clone());
                }
                next.known.insert(id.clone());
                next.not_mine.remove(id);
            }
            for id in not_mine.iter().filter(|id| listed.contains_key(*id)) {
                next.known.remove(id);
                next.said_on.remove(id);
                next.not_mine.insert(id.clone());
            }
            // Whatever is unknown later isn't because of that.
            next.lost &= listed.keys().any(|id| next.is_open(id));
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
        let (id, is_agent) = (kept_as(principal), matches!(principal, Principal::Agent(_)));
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
        match self.can_say(principal) {
            Some(can) => format!("{unknown}. {can}. Without that, only {anew}"),
            None => format!("{unknown}. So only {anew}"),
        }
    }

    /// Why `principal` may not do something when `gone`, who aren't in the mesh
    /// any more, had a say in it, and what helps.
    pub(super) fn says_gone(
        &self,
        principal: &Principal,
        gone: &[&String],
        here: &str,
        anew: &str,
    ) -> String {
        let id = kept_as(principal);
        // Where they only spoke for it, the person can say it again.
        let only_said = id.is_some_and(|id| {
            self.with_said(|kept, _| gone.iter().all(|by| kept.only_spoke_for(id, by)))
        });
        let can = only_said.then(|| self.can_say(principal)).flatten();
        match can {
            Some(can) => {
                let it = match principal {
                    Principal::Agent(_) => "you are",
                    _ => "this terminal is",
                };
                format!(
                    "the person said that {it} theirs on a phone that is no longer in this mesh. {can}. Without that, only {anew}"
                )
            }
            None => format!(
                "a phone or machine that is no longer in this mesh had a say in {here}, so only {anew}"
            ),
        }
    }

    /// That the person can say that `principal` is theirs, and where, if they
    /// can.
    fn can_say(&self, principal: &Principal) -> Option<String> {
        let id = kept_as(principal)?;
        let home = self.home_scope_on_disk().is_some();
        if !listed(&self.roots_of_agents(), home).contains_key(id) {
            return None;
        }
        let is_agent = matches!(principal, Principal::Agent(_));
        let can = if is_agent {
            "The person can say that you are theirs"
        } else {
            "You can say that it is yours"
        };
        let place = crate::roles::WHERE_TO_SAY_MINE;
        Some(format!(
            "{can} ({id}): at “Which of these are yours?” {place}"
        ))
    }
}
