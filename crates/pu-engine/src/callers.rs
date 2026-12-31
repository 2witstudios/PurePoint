//! Which agent, if any, is calling (ROLE-1, ROLE-2).
//!
//! Every local connection comes from a process of this user, and most of
//! those are the agents' own. The daemon settles who is behind one before it
//! reads what that one asks for, from what it can check itself:
//!
//! - **The process.** Every process the daemon starts is registered here with
//!   whoever it acts for. A caller that descends from one, or that one left
//!   behind detached, stands for the same, whatever it says of itself.
//! - **A credential,** which only the `pu mcp` of a chat is given. It ends
//!   with its run.
//! - **The run its environment names.** Anyone can set that, so it only ever
//!   turns the person into an agent, never an agent into the person.
//!
//! What stays open until agents run in a sandbox (ROLE-10) is listed in
//! `docs/architecture/daemon-engine.md`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pu_core::protocol::{Credential, Response};
use rand::RngExt as _;
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;

use crate::principal::{AgentCaller, Principal, TerminalCaller};

mod process;

use process::Process;

/// The error code of a caller that is not who its credential says, whose run
/// has ended, or who can't be told.
pub const CALLER_REFUSED: &str = "CALLER_REFUSED";

/// How long a process the daemon just started may take to be registered. Its
/// first request can come sooner, and waits.
const REGISTERED_WITHIN: Duration = Duration::from_secs(3);

/// The most processes above a caller that are looked at.
const DEEPEST: usize = 128;

pub(crate) type Refusal = Box<Response>;

/// The processes of this daemon and who each acts for.
#[derive(Debug, Default)]
pub struct Callers {
    runs: Mutex<Runs>,
    /// One was registered, or ended.
    changed: Notify,
}

#[derive(Debug, Default)]
struct Runs {
    live: HashMap<String, Run>,
    /// Their own process is gone, and something they started may not be.
    ending: HashMap<String, Run>,
    /// Every agent's run that is over.
    over: HashSet<String>,
    /// Every other one that is, and where it was: what somebody left running
    /// there still names it.
    over_terminals: HashMap<String, TerminalCaller>,
}

#[derive(Debug)]
struct Run {
    /// An agent, or where the daemon started what no agent is behind.
    who: Principal,
    /// The ID of a terminal that no manifest has.
    shell: Option<String>,
    /// It is the desktop app, which the daemon only opened.
    app: bool,
    /// It is no run of its own, but was started for this one, if that has an
    /// ID, and stands for the agent no longer than that lasts.
    of: Option<String>,
    /// `None` until its process exists.
    root: Option<Process>,
    /// What an ending run left: process IDs with their start times.
    left: HashSet<(u32, u64)>,
    /// SHA-256 of its credential's secret, once it has one.
    secret: Option<[u8; 32]>,
    /// Its agent was given PurePoint's tools.
    has_tools: bool,
}

impl Runs {
    /// Who a process stands for that was seen to come from the runs `ids`, if
    /// from any. It can come from two: its tool's own, and that of the agent
    /// the tool runs for, which its environment names. The tool's counts.
    fn that_left(&self, ids: &[String]) -> Result<Option<Principal>, Refusal> {
        let alive = |id: &String| self.live.get(id).filter(|_| self.lives(id));
        let who = |run: &Run| Ok(Some(run.who.clone()));
        if let Some(tool) = ids.iter().filter_map(alive).find(|run| run.who.is_a_tool()) {
            return who(tool);
        }
        for id in ids {
            if let Some(run) = alive(id) {
                return who(run);
            }
            if self.live.contains_key(id) || self.over.contains(id) {
                return Err(refused(ENDED));
            }
        }
        Ok(None)
    }

    /// Whether `run_id` may still ask for anything.
    fn lives(&self, run_id: &str) -> bool {
        let run = self.live.get(run_id);
        run.is_some_and(|run| match run.of.as_deref() {
            None | Some("") => true,
            Some(of) => self.lives(of),
        })
    }

    fn end(&mut self, run_id: &str) -> Option<Run> {
        let run = self.live.remove(run_id)?;
        match &run.who {
            Principal::Terminal(terminal) => {
                self.over_terminals
                    .insert(run_id.to_owned(), terminal.clone());
            }
            _ if run.of.is_none() => {
                self.over.insert(run_id.to_owned());
            }
            _ => {}
        }
        Some(run)
    }
}

impl Run {
    fn has(&self, process: &Process) -> bool {
        self.root.is_some_and(|root| process.belongs_to(&root))
            || self.left.contains(&(process.pid, process.started))
    }
}

/// Who a new run acts for.
#[derive(Debug, Clone)]
pub struct Subject {
    pub agent_id: String,
    pub project_root: String,
    /// A plain terminal: whoever opened it is the one who types there.
    pub terminal: bool,
    /// [`pu_core::types::AgentEntry::started_by`].
    pub started_by: Vec<String>,
    /// What its role lets it do.
    pub access: Arc<pu_core::roles::Access>,
}

impl Subject {
    fn caller(self, run_id: &str) -> Principal {
        let mut started_by = self.started_by;
        let agent_id = match self.terminal {
            false => self.agent_id,
            true if started_by.first().is_some_and(|id| id.starts_with("ag-")) => {
                started_by.remove(0)
            }
            // Another machine or a phone opened it: the person, there.
            true if self.access.is_full() => {
                return Principal::Terminal(TerminalCaller {
                    agent_id: Some(self.agent_id),
                    started_by,
                });
            }
            // An agent, there. Here only the terminal has a name.
            true => self.agent_id,
        };
        Principal::Agent(AgentCaller {
            agent_id,
            run_id: run_id.to_owned(),
            project_root: self.project_root,
            started_by,
            call: None,
            access: self.access,
            by_a_tool: false,
        })
    }
}

/// Who a process stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub caller: Principal,
    /// The daemon started it. Otherwise it is the person for want of any
    /// sign of an agent.
    by_daemon: bool,
}

impl Known {
    /// Whether it is the person beyond what an agent could bring about by
    /// typing into a terminal of theirs.
    pub(crate) fn is_the_person(&self) -> bool {
        self.caller == Principal::Local && !self.by_daemon
    }
}

fn refused(message: &str) -> Refusal {
    Box::new(Response::error(CALLER_REFUSED, message))
}

/// It was never found out who calls.
pub(crate) fn unknown() -> Refusal {
    refused("the calling process ended before PurePoint could tell whose it is")
}

pub(crate) fn old_shell() -> Refusal {
    refused("this shell was started by an agent that has ended: open a new one")
}

const ENDED: &str = "the agent run this comes from has ended";

/// A process the daemon started for itself or for someone, for as long as
/// this is kept.
#[derive(Debug)]
#[must_use]
pub(crate) struct Registered {
    callers: Arc<Callers>,
    id: String,
    #[cfg(unix)]
    tracked: bool,
}

impl Registered {
    /// Whether its process still runs.
    pub(crate) fn lives(&self) -> bool {
        let runs = self.callers.runs();
        let root = runs.live.get(&self.id).and_then(|run| run.root);
        drop(runs);
        root.is_some_and(|root| {
            Process::of(root.pid).is_some_and(|now| now.belongs_to(&root))
                && !crate::os::is_zombie(root.pid.cast_signed())
        })
    }
}

impl Drop for Registered {
    /// What it leaves running still stands for the agent or the terminal. For
    /// the person that needs no telling.
    fn drop(&mut self) {
        let (callers, id) = (Arc::clone(&self.callers), std::mem::take(&mut self.id));
        #[cfg(unix)]
        if self.tracked {
            let looks = move || {
                let of = id.clone();
                crate::guardian::tracker::until_gone(&of, move || callers.forget(&id));
            };
            // It looks at every process, which takes some milliseconds.
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => drop(runtime.spawn_blocking(looks)),
                Err(_) => looks(),
            }
            return;
        }
        callers.forget(&id);
    }
}

tokio::task_local! {
    /// Whom the request being answered is for.
    static ACTING: (Arc<Callers>, Principal);
}

/// Answer a request of `caller`. What is started meanwhile with
/// [`started_for_the_caller`] stands for them.
pub(crate) async fn acting_for<T>(
    callers: &Arc<Callers>,
    caller: &Principal,
    answer: impl Future<Output = T>,
) -> T {
    let acting = (Arc::clone(callers), caller.clone());
    ACTING.scope(acting, answer).await
}

tokio::task_local! {
    /// Whether the app proved the request being answered to be its own.
    static PROVEN: bool;
}

/// Answer a request that the app `proved` to be its own, or not.
pub(crate) async fn with_proof<T>(proved: bool, answer: impl Future<Output = T>) -> T {
    PROVEN.scope(proved, answer).await
}

/// Whether this is part of a request that the app proved to be its own.
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn is_proven() -> bool {
    PROVEN.try_with(|proved| *proved).unwrap_or(false)
}

/// The process `pid` stands for whoever's request this is part of, if it is
/// part of one, until what this returns is dropped.
pub(crate) fn started_for_the_caller(pid: u32) -> Option<Registered> {
    let start = |(callers, caller): &(Arc<Callers>, Principal)| callers.enlist(pid, caller);
    ACTING.try_with(start).ok()
}

impl Callers {
    fn runs(&self) -> MutexGuard<'_, Runs> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, id: &str, who: Principal, of: Option<String>, root: Option<Process>) {
        let run = Run {
            who,
            shell: None,
            app: false,
            of,
            root,
            left: HashSet::new(),
            secret: None,
            has_tools: false,
        };
        self.runs().live.insert(id.to_owned(), run);
        self.changed.notify_waiters();
    }

    /// A run is about to start its process.
    pub(crate) fn accepted(&self, run_id: &str, subject: Subject) {
        self.add(run_id, subject.caller(run_id), None, None);
    }

    /// Its process is `pid`. To be called as soon as that exists: until then
    /// what it asks for waits.
    pub(crate) fn started(&self, run_id: &str, pid: u32) {
        let root = Process::just_started(pid);
        if let Some(run) = self.runs().live.get_mut(run_id) {
            run.root = Some(root);
        }
        self.changed.notify_waiters();
    }

    /// The process `pid` that the daemon started is not a run, and acts for
    /// `caller` until what this returns is dropped, and what it started until
    /// that ends. It leads its own session or group.
    pub(crate) fn register(self: &Arc<Self>, pid: u32, caller: &Principal) -> Registered {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut registered = self.enlist(pid, caller);
        #[cfg(unix)]
        if caller.behind_a_process() != Principal::Local {
            let root = Process::just_started(pid);
            crate::guardian::tracker::track(&registered.id, (pid, root.started));
            registered.tracked = true;
        }
        registered
    }

    /// [`Self::register`], for whoever the live run `run_id` acts for.
    pub(crate) fn register_for(self: &Arc<Self>, run_id: &str, pid: u32) -> Option<Registered> {
        let caller = self.runs().live.get(run_id).map(|run| run.who.clone())?;
        Some(self.register(pid, &caller))
    }

    /// [`Self::register`], for the terminal `id` that no manifest has, which
    /// `opener` opened.
    pub(crate) fn register_shell(
        self: &Arc<Self>,
        pid: u32,
        id: &str,
        opener: &Principal,
    ) -> Registered {
        let caller = match opener.behind_a_process() {
            agent @ Principal::Agent(_) => agent,
            _ => Principal::Terminal(TerminalCaller {
                agent_id: Some(id.to_owned()),
                started_by: opener.launcher().agents,
            }),
        };
        let registered = self.register(pid, &caller);
        if let Some(run) = self.runs().live.get_mut(&registered.id) {
            run.shell = Some(id.to_owned());
        }
        registered
    }

    /// Whom something reaches that is typed into the terminal `id` that no
    /// manifest has: the agent that opened it, or the terminal itself.
    pub(crate) fn behind_shell(&self, id: &str) -> Option<String> {
        let runs = self.runs();
        let run = (runs.live.values()).find(|run| run.shell.as_deref() == Some(id))?;
        let agent = run.who.agent().map(|agent| agent.agent_id.clone());
        Some(agent.unwrap_or_else(|| id.to_owned()))
    }

    /// What is typed into the terminal `id` that no manifest has may do: as
    /// much as the agent that opened it, or all if none did.
    pub(crate) fn shell_access(&self, id: &str) -> Option<Arc<pu_core::roles::Access>> {
        let runs = self.runs();
        let run = (runs.live.values()).find(|run| run.shell.as_deref() == Some(id))?;
        Some(run.who.access())
    }

    /// The terminal `id` is removed, and with it what was noted of it:
    /// `members` had a say there. What was left running there may go on, and
    /// takes that along, as nothing is noted under its name any more.
    pub(crate) fn removed_terminal(&self, id: &str, members: &[String]) {
        let mut runs = self.runs();
        let Runs {
            live,
            ending,
            over_terminals,
            ..
        } = &mut *runs;
        let running = live.values_mut().chain(ending.values_mut());
        let running = running.filter_map(|run| match &mut run.who {
            Principal::Terminal(terminal) => Some(terminal),
            _ => None,
        });
        for terminal in running.chain(over_terminals.values_mut()) {
            if terminal.agent_id.as_deref() == Some(id) {
                terminal.agent_id = None;
                terminal.started_by.extend_from_slice(members);
            }
        }
    }

    /// The desktop app, which the daemon opened as its child. Whoever asked
    /// for that, it is the person's.
    pub(crate) fn register_app(self: &Arc<Self>, pid: u32) -> Registered {
        let registered = self.register(pid, &Principal::Local);
        if let Some(run) = self.runs().live.get_mut(&registered.id) {
            run.app = true;
        }
        registered
    }

    /// What to add to the environment of a process that is started for
    /// `caller`: the run it stands for, which it keeps however it detaches.
    pub(crate) fn environment(&self, caller: &Principal) -> Option<(String, String)> {
        let mut run_id = caller.agent()?.run_id.clone();
        let runs = self.runs();
        while let Some(of) = runs.live.get(&run_id).and_then(|run| run.of.clone()) {
            run_id = of;
        }
        (!run_id.is_empty()).then(|| (pu_core::config::RUN_ID_ENV.to_owned(), run_id))
    }

    /// [`Self::register`], for one that leaves nothing behind.
    fn enlist(self: &Arc<Self>, pid: u32, caller: &Principal) -> Registered {
        let id = crate::engine_state::new_id("c");
        let mut who = caller.behind_a_process();
        let of = match &mut who {
            Principal::Agent(agent) => Some(std::mem::replace(&mut agent.run_id, id.clone())),
            _ => None,
        };
        if who == Principal::Local {
            who = Principal::Terminal(TerminalCaller::default());
        }
        self.add(&id, who, of, Some(Process::just_started(pid)));
        Registered {
            callers: Arc::clone(self),
            id,
            #[cfg(unix)]
            tracked: false,
        }
    }

    /// As a daemon that has just started.
    #[cfg(test)]
    pub(crate) fn forget_all(&self) {
        *self.runs() = Runs::default();
    }

    fn forget(&self, id: &str) {
        self.runs().live.remove(id);
        self.changed.notify_waiters();
    }

    /// Its process is gone, so its credential no longer counts. What it
    /// `left` is about to be stopped, and may ask for nothing meanwhile.
    pub(crate) fn ending(&self, run_id: &str, left: HashSet<(u32, u64)>) {
        let mut runs = self.runs();
        if let Some(mut run) = runs.end(run_id) {
            run.left = left;
            runs.ending.insert(run_id.to_owned(), run);
        }
        drop(runs);
        self.changed.notify_waiters();
    }

    /// All of it is gone but what is `left`.
    pub(crate) fn ended(&self, run_id: &str, left: HashSet<(u32, u64)>) {
        self.ending(run_id, HashSet::new());
        let mut runs = self.runs();
        if left.is_empty() {
            runs.ending.remove(run_id);
        } else if let Some(run) = runs.ending.get_mut(run_id) {
            // Its own ID, and that of its session, can be another's from now.
            (run.root, run.left) = (None, left);
        }
        let alive =
            |(pid, at): &(u32, u64)| Process::of(*pid).is_some_and(|now| now.started == *at);
        runs.ending
            .retain(|_, run| run.root.is_some() || run.left.iter().any(alive));
    }

    /// A new credential for a live run, the only one that counts. The secret
    /// itself is kept nowhere.
    pub(crate) fn credential(&self, run_id: &str) -> Option<Credential> {
        let secret: [u8; 32] = rand::rng().random();
        let secret: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        let mut runs = self.runs();
        let run = runs.live.get_mut(run_id)?;
        run.who.agent()?;
        run.secret = Some(Sha256::digest(&secret).into());
        run.has_tools = true;
        Some(Credential::new(format!("{run_id}.{secret}")))
    }

    /// The run's agent went without its tools after all.
    pub(crate) fn forget_credential(&self, run_id: &str) {
        if let Some(run) = self.runs().live.get_mut(run_id) {
            run.secret = None;
            run.has_tools = false;
        }
    }

    /// The run's agent has the tools without a credential: what it starts is
    /// told by its process.
    pub(crate) fn given_tools(&self, run_id: &str) {
        if let Some(run) = self.runs().live.get_mut(run_id) {
            run.has_tools = true;
        }
    }

    /// Whether `agent_id` has a process that was given PurePoint's tools.
    pub(crate) fn has_tools(&self, agent_id: &str) -> bool {
        self.runs().live.values().any(|run| {
            let agent = run.who.agent();
            run.has_tools && agent.is_some_and(|agent| agent.agent_id == agent_id)
        })
    }

    /// Whether `caller` may still ask for anything: an agent may until its
    /// run ends.
    pub(crate) fn still(&self, caller: &Principal) -> Result<(), Refusal> {
        match caller {
            Principal::Agent(agent) if !self.runs().lives(&agent.run_id) => Err(refused(ENDED)),
            _ => Ok(()),
        }
    }

    /// Completes once `run_id` is over.
    pub(crate) async fn over(self: Arc<Self>, run_id: String) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !self.runs().lives(&run_id) {
                return;
            }
            changed.await;
        }
    }

    /// Who the process `pid` stands for. One that is gone can't be told, and
    /// is refused.
    pub(crate) async fn by_process(&self, pid: Option<u32>) -> Result<Known, Refusal> {
        let person = Known {
            caller: Principal::Local,
            by_daemon: false,
        };
        let Some(pid) = pid.filter(|pid| *pid > 0) else {
            // Linux names none for a process outside this container. Windows
            // always can, but for one that is gone.
            return if cfg!(windows) {
                Err(unknown())
            } else {
                Ok(person)
            };
        };
        let deadline = tokio::time::Instant::now() + REGISTERED_WITHIN;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            match process::line_of(pid, DEEPEST) {
                Ok(line) => match self.behind(&line)? {
                    Behind::Registered(caller) => {
                        return Ok(Known {
                            caller: *caller,
                            by_daemon: true,
                        });
                    }
                    Behind::TheApp => return Ok(person),
                    Behind::Nobody => return Ok(person),
                    Behind::TheDaemon => {}
                },
                Err(process::Unread::Hidden) => {
                    tracing::warn!(
                        pid,
                        "a caller's process can't be read: taken for the person"
                    );
                    return Ok(person);
                }
                Err(process::Unread::Gone) => {
                    return Err(unknown());
                }
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Err(refused(
                    "this command was started by PurePoint itself, not by you or an agent, so it can't use PurePoint",
                ));
            }
        }
    }

    fn behind(&self, line: &[Process]) -> Result<Behind, Refusal> {
        let runs = self.runs();
        // The nearest wins: a daemon inside an agent knows only its own.
        for process in line {
            if let Some((id, run)) = runs.live.iter().find(|(_, run)| run.has(process)) {
                if run.app {
                    return Ok(Behind::TheApp);
                }
                return runs
                    .lives(id)
                    .then(|| Behind::Registered(Box::new(run.who.clone())))
                    .ok_or_else(|| refused(ENDED));
            }
            if let Some(run) = runs.ending.values().find(|run| run.has(process)) {
                return match run.who.agent() {
                    Some(_) => Err(refused(ENDED)),
                    None => Ok(Behind::Registered(Box::new(run.who.clone()))),
                };
            }
        }
        // Detached, so the line to its run is broken.
        for process in line {
            if let Some(who) = runs.that_left(&process::runs_that_left(process))? {
                return Ok(Behind::Registered(Box::new(who)));
            }
        }
        if line.iter().any(process::is_the_daemons) && !hosted_by_a_test() {
            return Ok(Behind::TheDaemon);
        }
        Ok(Behind::Nobody)
    }

    /// `known`, once the run its environment names is looked at.
    pub(crate) fn by_environment(
        &self,
        known: Known,
        run_id: Option<&str>,
    ) -> Result<Principal, Refusal> {
        let Some(run_id) = run_id.filter(|_| !known.by_daemon) else {
            return Ok(known.caller);
        };
        let runs = self.runs();
        match runs.live.get(run_id) {
            Some(run) => Ok(run.who.clone()),
            None if runs.over.contains(run_id) => Err(old_shell()),
            None if runs.over_terminals.contains_key(run_id) => {
                Ok(Principal::Terminal(runs.over_terminals[run_id].clone()))
            }
            // An earlier daemon's ([`Self::never_had`]), or another's as when
            // PurePoint's own tests run inside an agent.
            None => Ok(known.caller),
        }
    }

    /// Whether `run_id` is none that began since this daemon did.
    pub(crate) fn never_had(&self, run_id: &str) -> bool {
        let runs = self.runs();
        !runs.live.contains_key(run_id)
            && !runs.over.contains(run_id)
            && !runs.over_terminals.contains_key(run_id)
    }

    /// The agent `credential` proves. A caller that presents one that proves
    /// nothing is never taken for the person.
    pub(crate) fn by_credential(
        &self,
        known: &Known,
        credential: &Credential,
    ) -> Result<Principal, Refusal> {
        let (run_id, secret) = credential.parts();
        let given: [u8; 32] = Sha256::digest(secret).into();
        let runs = self.runs();
        let proven = runs
            .live
            .get(run_id)
            // Hashes, so how long this takes says nothing of the secret.
            .filter(|run| run.secret == Some(given))
            .ok_or_else(|| refused("this credential is not valid, or its run has ended"))?
            .who
            .clone();
        match (known.caller.agent(), proven.agent()) {
            (Some(process), Some(agent)) if process.agent_id != agent.agent_id => Err(refused(
                "this credential belongs to another agent than the process that presents it",
            )),
            // A tool of the agent's that has it is no more the agent for that.
            (Some(process), Some(_)) if process.by_a_tool => Ok(known.caller.clone()),
            _ => Ok(proven),
        }
    }
}

/// A test that has a daemon in its own process starts `pu` as the person
/// would.
fn hosted_by_a_test() -> bool {
    #[cfg(all(feature = "test-support", not(test)))]
    return crate::test_isolation::runs_programs();
    #[cfg(not(all(feature = "test-support", not(test))))]
    false
}

enum Behind {
    Registered(Box<Principal>),
    TheApp,
    /// Something the daemon started and has not registered, or not yet.
    TheDaemon,
    Nobody,
}

#[cfg(test)]
#[path = "callers/tests.rs"]
mod tests;
