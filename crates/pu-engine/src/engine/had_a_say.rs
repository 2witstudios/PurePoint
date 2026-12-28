//! Which phones and computers had a say in an agent or a terminal here
//! (HAND-5.12): it was started from there, or got a message, keys, an answer
//! or a trigger from there, or from an agent or a terminal that had. An agent
//! does something in the place of the person only when all of them may answer
//! for the person here. And only then does anything reach what every agent
//! gets later, whoever starts it ([`for_others`]).
//!
//! One of the person's tools is among them ([`A_TOOL`]) where its process does
//! that to an agent through PurePoint. An agent that only uses a tool and reads
//! what it answers isn't told anything by it.
//!
//! It can't see what an agent reads: files, branches, web pages, what a tool
//! answers. Nor what it was told before PurePoint kept this.
//!
//! Who started the agents that are older than this is taken over from the
//! projects' manifests once ([`Engine::take_over_starters`]). After that no
//! manifest is asked: an agent can change it. One that isn't kept here is one
//! of which nobody knows who is behind it, also when all that was kept is gone.
//! The person can say of such a one that it is theirs ([`whose`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::sync::{Mutex, MutexGuard, PoisonError};

use pu_core::private_fs::{create_private_dir, write_private_file};
use pu_core::protocol::Response;
use pu_core::protocol::{Request, TriggerSwitch};
use pu_core::roles::Who;
use pu_core::types::{AgentLocation, LaunchedBy};
use serde::{Deserialize, Serialize};

use super::Engine;
use super::confirmed::NOT_CONFIRMED;
use super::mesh::Refusal;
use super::mesh_devices::refusal;
use crate::principal::{A_TOOL, AgentCaller, IN_A_TERMINAL, Launcher, Principal, TerminalCaller};
use crate::roles::PERSON_ONLY;

/// In the mesh's folder: who has a say from elsewhere is in a mesh. It isn't in
/// the project, whose files an agent changes.
const FILE: &str = "had-a-say.json";
/// Where one goes that can't be read.
const DAMAGED: &str = "had-a-say.damaged.json";
/// That there was one: without it, no agent from before is known, as if none
/// had been taken over.
const WAS_THERE: &str = "had-a-say-kept.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// The agents and terminals of which `agents` and `starts` tell all that
    /// this computer can know: those taken over, and those that began since.
    #[serde(default)]
    known: BTreeSet<String>,
    /// The agents that are older than this are among them, or can't be.
    #[serde(default)]
    taken_over: bool,
    /// By agent or terminal, the members that had a say in it, and
    /// [`A_TOOL`].
    agents: BTreeMap<String, BTreeSet<String>>,
    /// By agent or terminal, who is at the beginning of it, unless that is the
    /// person: members, nearest first, which `agents` has too, or
    /// [`IN_A_TERMINAL`]. For one that goes on with another's conversation,
    /// that one's too ([`both`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    starts: BTreeMap<String, Vec<String>>,
    /// By agent or terminal that nobody knew, the phone or tablet on which the
    /// person said that it is theirs, and who passed that on. They count as
    /// those of `agents` do. Apart from them, so that the person can say it
    /// again once that phone doesn't count any more, and takes nobody else off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    said_on: BTreeMap<String, BTreeSet<String>>,
    /// Those that aren't known, and of which the person said that they aren't
    /// theirs.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    not_mine: BTreeSet<String>,
    /// All that was kept was lost, and the person hasn't said yet which of the
    /// agents from before are theirs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    lost: bool,
    /// The file that couldn't be read is still in its place.
    #[serde(skip)]
    unread: bool,
    /// This daemon has no folder to keep anything in (tests).
    #[serde(skip)]
    nowhere: bool,
}

impl Kept {
    fn knows(&self, agent: &str) -> bool {
        // Another machine's agents and terminals have only its name here.
        self.nowhere || !agent.starts_with("ag-") || self.known.contains(agent)
    }

    /// Who had a say in `agent`, or spoke for it.
    fn behind(&self, agent: &str) -> impl Iterator<Item = &String> {
        let (said, spoke) = (self.agents.get(agent), self.said_on.get(agent));
        said.into_iter().chain(spoke).flatten()
    }

    fn add(&mut self, agent: &str, say: &Say, begins: bool) {
        if !say.members.is_empty() {
            let of = self.agents.entry(agent.to_owned()).or_default();
            of.extend(say.members.iter().cloned());
        }
        if begins && !say.starts.is_empty() {
            self.starts.insert(agent.to_owned(), say.starts.clone());
        }
        if !say.all {
            self.known.remove(agent);
        } else if begins {
            self.known.insert(agent.to_owned());
            self.not_mine.remove(agent);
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
    /// [`Kept::starts`] of what begins now.
    starts: Vec<String>,
    /// Nothing is missing, as far as this computer can know.
    all: bool,
}

impl Say {
    /// The person at this computer alone.
    fn nobody() -> Self {
        Self {
            members: BTreeSet::new(),
            starts: Vec::new(),
            all: true,
        }
    }

    /// Those from elsewhere, who can be confirmed or not.
    fn elsewhere(&self) -> impl Iterator<Item = &str> {
        let ids = self.members.iter().map(String::as_str);
        ids.filter(|id| *id != A_TOOL)
    }
}

#[path = "whose.rs"]
mod whose;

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

/// What others get later: it runs as every agent that uses it, or is read by
/// them, whoever starts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ForOthers {
    Tool,
    /// One of the person's own, which every agent reads.
    Skill,
    Prompt,
    Agent,
    Swarm,
    Preset,
    Check,
    /// How agents of a kind are started.
    Start,
}

/// What `request` adds or changes for others. It can't be noted for one agent,
/// so nobody has it who isn't confirmed, and an agent with a role only as far
/// as `reach.rs` says. Where it is only about one project's files, that is no
/// more than those files are.
///
/// Not among it is what takes something away, starts it again as it is, or
/// says whose account it uses.
pub(super) async fn for_others(engine: &Engine, request: &Request) -> Option<ForOthers> {
    let skill = |persons: bool| persons.then_some(ForOthers::Skill);
    match request {
        Request::OwnToolSave { .. }
        | Request::OwnToolSwitch { on: true, .. }
        | Request::OwnToolsBringIn { .. } => Some(ForOthers::Tool),
        Request::SaveTemplate { .. } => Some(ForOthers::Prompt),
        Request::SaveAgentDef { .. } => Some(ForOthers::Agent),
        Request::SaveSwarmDef { .. } => Some(ForOthers::Swarm),
        Request::SaveTriggerPreset { .. } => Some(ForOthers::Preset),
        Request::CommitCheckSet { enabled: true, .. } => Some(ForOthers::Check),
        Request::UpdateAgentConfig { .. } | Request::UpdateGlobalAgentSettings { .. } => {
            Some(ForOthers::Start)
        }
        Request::SkillImport { project_root, .. } => {
            skill(project_root.as_deref().is_none_or(str::is_empty))
        }
        Request::SkillCreate { .. }
        | Request::SkillDuplicate { .. }
        | Request::SkillResolveConflict { .. } => {
            skill(engine.skills_project(request).await.is_none())
        }
        Request::FsWrite { path, .. } => skill(engine.changes_persons_skill(path).await),
        _ => None,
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
    let is_one = |id: &&String| {
        pu_core::mesh::is_device(id) || pu_core::mesh::is_computer(id) || *id == A_TOOL
    };
    ids.iter().filter(is_one).cloned()
}

/// Who is at the beginning of something, where that is `one` and `other`
/// ([`Kept::starts`]). What a computer began goes first: a computer that comes
/// after a phone only passed it on.
fn both(one: Vec<String>, other: Vec<String>) -> Vec<String> {
    let by_a_computer = (other.first()).is_some_and(|by| pu_core::mesh::is_computer(by));
    let (mut starts, then) = if by_a_computer {
        (other, one)
    } else {
        (one, other)
    };
    for by in then {
        if !starts.contains(&by) {
            starts.push(by);
        }
    }
    starts
}

/// Those among `started_by` that are no agents of this computer.
fn elsewhere(started_by: &[String]) -> Vec<String> {
    let others = started_by.iter().filter(|by| !by.starts_with("ag-"));
    others.cloned().collect()
}

impl Engine {
    /// Take over who started the agents that are older than this from the
    /// manifests, unless that was done. For the start of the daemon, before
    /// it hears any request: whoever is first to ask does it, else.
    pub fn take_over_starters(&self) {
        self.with_said(|_, _| ());
    }

    fn said(&self) -> MutexGuard<'_, State> {
        let state = self.had_a_say.0.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    /// Call `f` with what is kept.
    fn with_said<T>(&self, f: impl FnOnce(&mut Kept, &mut bool) -> T) -> T {
        let mut state = self.said();
        let State { kept, unsaved } = &mut *state;
        let kept = kept.get_or_insert_with(|| {
            let (kept, saved) = self.read_said();
            *unsaved = !saved;
            kept
        });
        f(kept, unsaved)
    }

    /// What is kept, and whether it is written down as it is.
    fn read_said(&self) -> (Kept, bool) {
        let Some(store) = self.mesh_store_if_any() else {
            let nowhere = Kept {
                nowhere: true,
                ..Kept::default()
            };
            return (nowhere, true);
        };
        let was_there = store.dir().join(WAS_THERE).try_exists().unwrap_or(true);
        let read = match std::fs::read(store.dir().join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::from),
            Err(error) if error.kind() == ErrorKind::NotFound && !was_there => Ok(Kept::default()),
            Err(error) => Err(error),
        };
        let mut kept = match read {
            Ok(kept) if was_there => return (kept, true),
            Ok(kept) => kept,
            Err(error) => {
                tracing::error!(%error, "who had a say in the agents is gone or can't be read: none that began before stands in for the person");
                Kept {
                    // The manifests can say anything by now.
                    taken_over: true,
                    lost: true,
                    unread: error.kind() != ErrorKind::NotFound,
                    ..Kept::default()
                }
            }
        };
        if !kept.taken_over {
            self.take_over(&mut kept);
        }
        let written = self.write_said(&mut kept);
        if let Err(error) = &written {
            tracing::warn!(%error, "who had a say in the agents is kept in memory only");
        }
        (kept, written.is_ok())
    }

    /// Add to `kept` who started the agents that the manifests have. Those of
    /// a manifest that can't be read stay unknown.
    fn take_over(&self, kept: &mut Kept) {
        for root in self.roots_of_agents() {
            let manifest = match pu_core::manifest::read_manifest(&root) {
                Ok(manifest) => manifest,
                Err(pu_core::error::PuError::NotInitialized) => continue,
                Err(error) => {
                    tracing::warn!(root = %root.display(), %error, "who started its agents can't be read: none of them stands in for the person");
                    continue;
                }
            };
            for agent in manifest.all_agents() {
                let mut starts = elsewhere(&agent.started_by);
                // All that a manifest from before the agents' tools says.
                if let LaunchedBy::Peer { member } = &agent.launched_by
                    && starts.is_empty()
                {
                    starts.push(member.clone());
                }
                let before = kept.starts.remove(&agent.id).unwrap_or_default();
                let starts = both(before, starts);
                let say = Say {
                    members: members(&starts).collect(),
                    starts,
                    all: true,
                };
                kept.add(&agent.id, &say, true);
            }
        }
        kept.taken_over = true;
    }

    /// The whole of it, in the place of what was there. One that couldn't be
    /// read is put aside first, or stays.
    fn write_said(&self, kept: &mut Kept) -> std::io::Result<()> {
        let Some(store) = self.mesh_store_if_any() else {
            return Ok(());
        };
        let file = store.dir().join(FILE);
        // A tool has a say also where there is no mesh yet.
        create_private_dir(store.dir())?;
        if kept.unread {
            // Copied, so that this one says so again until the new one is there.
            std::fs::copy(&file, store.dir().join(DAMAGED))?;
        }
        write_private_file(&file, &serde_json::to_vec_pretty(kept)?)?;
        kept.unread = false;
        // After it: a stop between the two finds that all was taken over.
        let was_there = store.dir().join(WAS_THERE);
        if !was_there.try_exists()? {
            write_private_file(&was_there, b"true")?;
        }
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

    /// `agents` are gone for good. What was left running in a terminal among
    /// them isn't, perhaps.
    pub(super) fn forget_said(&self, agents: &[String]) {
        self.with_said(|kept, unsaved| {
            let mut next = kept.clone();
            for agent in agents {
                next.starts.remove(agent);
                next.not_mine.remove(agent);
                let mut of = next.agents.remove(agent).unwrap_or_default();
                of.extend(next.said_on.remove(agent).unwrap_or_default());
                // Of one that isn't known, nobody knows it later either.
                if next.known.remove(agent) {
                    let of: Vec<_> = of.into_iter().collect();
                    self.callers.removed_terminal(agent, &of);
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
            members: kept.behind(agent).cloned().collect(),
            starts: Vec::new(),
            all: kept.knows(agent),
        })
    }

    /// [`Kept::starts`] of `agent`.
    fn starts_of(&self, agent: &str) -> Vec<String> {
        self.with_said(|kept, _| kept.starts.get(agent).cloned().unwrap_or_default())
    }

    /// The phones, computers and tools behind `agent`: the one place that knows it,
    /// for whatever an agent does in the place of the person.
    fn behind(&self, agent: &AgentCaller) -> Say {
        let mut say = self.said_to(&agent.agent_id);
        // One of another machine has only that machine's name here, and
        // nothing is kept of it.
        if !agent.agent_id.starts_with("ag-") {
            say.members
                .extend(members(std::slice::from_ref(&agent.agent_id)));
            say.members.extend(members(&agent.started_by));
        }
        if agent.by_a_tool {
            say.members.insert(A_TOOL.to_owned());
        }
        say
    }

    /// Those behind what is asked in `terminal`, just as behind an agent.
    fn behind_terminal(&self, terminal: &TerminalCaller) -> Say {
        let mut say = match &terminal.agent_id {
            Some(id) => self.said_to(id),
            None => Say::nobody(),
        };
        say.members.extend(members(&terminal.started_by));
        say
    }

    /// Those behind what `principal` asks for: nobody for the person here.
    fn behind_it(&self, principal: &Principal) -> Say {
        match principal {
            Principal::Local => Say::nobody(),
            Principal::Terminal(terminal) => self.behind_terminal(terminal),
            Principal::Agent(agent) => self.behind(agent),
            Principal::Peer(_) => Say {
                members: members(&principal.launcher().agents).collect(),
                starts: Vec::new(),
                all: true,
            },
        }
    }

    /// Before `principal` adds or changes what others get later
    /// ([`for_others`]): all behind that have to be confirmed here.
    pub(super) async fn may_change_for_others(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Refusal> {
        let say = self.behind_it(principal);
        if say.members.is_empty() && say.all {
            return Ok(());
        }
        if for_others(self, request).await.is_none() {
            return Ok(());
        }
        self.all_confirmed(principal, &say)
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
        let say = self.behind_it(principal);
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
        let must = triggers(request).is_some() || self.must_note(&say);
        self.note_said(&agents, &say, must, false)
            .map_err(|error| self.not_noted(&say, &error))
    }

    /// Whether nothing may be delivered for `say` that isn't written down: it
    /// would be forgotten when the daemon starts again. A tool's counts only
    /// where agents do anything for the person at all.
    fn must_note(&self, say: &Say) -> bool {
        !self.not_confirmed(say.elsewhere()).is_empty()
            || (say.members.contains(A_TOOL) && self.own_tools().never_asks())
    }

    fn not_noted(&self, say: &Say, error: &std::io::Error) -> Refusal {
        let names = say.members.iter().map(|id| match id.as_str() {
            A_TOOL => "a tool".to_owned(),
            id => self.machine_name(Some(id)),
        });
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
        if let Some(behind) = self.callers.behind_shell(agent) {
            return Ok(vec![behind]);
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

    /// `agent` is about to start for `by`: whoever had a say in the agent or
    /// the terminal that starts it, or that it is made from, has one in it.
    /// `speaks`: what runs in it speaks for the agent that starts it, as a
    /// terminal does.
    pub(crate) fn note_a_start(
        &self,
        agent: &str,
        by: &Launcher,
        speaks: bool,
    ) -> Result<(), Response> {
        let starter = by.agents.first().filter(|by| by.starts_with("ag-"));
        let mut say = match (starter, &by.terminal) {
            (Some(starter), _) => self.said_to(starter),
            (None, Some(terminal)) => self.behind_terminal(terminal),
            (None, None) => Say::nobody(),
        };
        if by.by_a_tool {
            say.members.insert(A_TOOL.to_owned());
            if let Some(starter) = starter.filter(|_| speaks) {
                let must = self.must_note(&say);
                self.note_said(std::slice::from_ref(starter), &say, must, false)
                    .map_err(|error| *self.not_noted(&say, &error))?;
            }
        }
        say.starts = match starter {
            Some(starter) => self.starts_of(starter),
            None => elsewhere(&by.agents),
        };
        if let Some(from) = &by.made_from {
            say.starts = both(say.starts, self.starts_of(&from.agent_id));
            let from = self.behind(from);
            say.members.extend(from.members);
            say.all &= from.all;
        }
        say.members.extend(members(&say.starts));
        let must = self.must_note(&say);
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
        let starts = self.starts_of(&agent.agent_id);
        // Behind a phone comes the computer that passed it on.
        let machine = starts.first().filter(|by| pu_core::mesh::is_computer(by));
        let typed = starts.iter().any(|by| by == IN_A_TERMINAL);
        if machine.is_some() || typed || !crate::roles::could_stand_in(agent) {
            let mut above = agent.access.chain.iter();
            let machine = machine.or_else(|| {
                above.find_map(|link| match &link.who {
                    Who::NoRoleOn { machine } => Some(machine),
                    _ => None,
                })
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
        let principal = Principal::Agent(agent.clone());
        let say = self.behind(agent);
        // Before anybody is to be confirmed: that wouldn't help.
        if say.members.contains(A_TOOL) {
            return Err(refusal(
                PERSON_ONLY,
                "one of the person's tools started you or told you what to do, so you can't do this for them. Ask them to do it themselves in PurePoint's Settings, or to start a new agent on this machine for it",
            ));
        }
        self.all_confirmed(&principal, &say)?;
        Ok(true)
    }

    /// Everybody who is behind what `principal` asks for, `say`, may answer for
    /// the person here. Else what helps, as whoever asks has to hear it.
    fn all_confirmed(&self, principal: &Principal, say: &Say) -> Result<(), Refusal> {
        let (here, anew) = match principal {
            Principal::Agent(_) => (
                "what you do",
                "an agent that the person starts anew on this machine can do this for them",
            ),
            _ => (
                "this terminal",
                "a terminal that you open anew on this machine can do this",
            ),
        };
        if !say.all {
            return Err(refusal(
                PERSON_ONLY,
                self.says_unknown(principal, here, anew),
            ));
        }
        let unconfirmed = self.not_confirmed(say.elsewhere());
        let policy = self.mesh_policy();
        let is_in = |id: &&String| policy.as_ref().is_some_and(|it| it.member(id).is_some());
        let gone: Vec<_> = unconfirmed.iter().filter(|id| !is_in(id)).collect();
        if !gone.is_empty() {
            return Err(refusal(
                PERSON_ONLY,
                self.says_gone(principal, &gone, here, anew),
            ));
        }
        let Some(says) = self.says_confirm(&unconfirmed) else {
            return Ok(());
        };
        self.tried(unconfirmed);
        let says = match principal {
            Principal::Agent(_) => format!(
                "a phone or machine had a say in what you do that the person hasn't confirmed here, and only they can change that. Tell them: {says}"
            ),
            Principal::Peer(_) => says,
            Principal::Local | Principal::Terminal(_) => format!(
                "a phone or machine had a say in this terminal that isn't confirmed here. {says}"
            ),
        };
        Err(refusal(NOT_CONFIRMED, says))
    }
}
