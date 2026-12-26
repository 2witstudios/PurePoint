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

use crate::principal::{AgentCaller, Principal};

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
}

#[derive(Debug)]
struct Run {
    /// `None` when it acts for the person.
    agent: Option<AgentCaller>,
    /// `None` until its process exists.
    root: Option<Process>,
    /// What an ending run left: process IDs with their start times.
    left: HashSet<(u32, u64)>,
    /// SHA-256 of its credential's secret, once it has one.
    secret: Option<[u8; 32]>,
}

impl Run {
    fn caller(&self) -> Principal {
        let agent = self.agent.clone();
        agent.map_or(Principal::Local, Principal::Agent)
    }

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
}

impl Subject {
    fn caller(self, run_id: &str) -> Option<AgentCaller> {
        let mut started_by = self.started_by;
        let agent_id = match self.terminal {
            false => self.agent_id,
            // Another machine or a phone opened it: the person, there.
            true if !started_by.first()?.starts_with("ag-") => return None,
            true => started_by.remove(0),
        };
        Some(AgentCaller {
            agent_id,
            run_id: run_id.to_owned(),
            project_root: self.project_root,
            started_by,
            call: None,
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

fn refused(message: &str) -> Refusal {
    Box::new(Response::error(CALLER_REFUSED, message))
}

/// It was never found out who calls.
pub(crate) fn unknown() -> Refusal {
    refused("the calling process ended before PurePoint could tell whose it is")
}

const ENDED: &str = "the agent run this comes from has ended";

/// A process the daemon started for itself or for someone, for as long as
/// this is kept.
#[derive(Debug)]
#[must_use]
pub(crate) struct Registered {
    callers: Arc<Callers>,
    id: String,
}

impl Drop for Registered {
    fn drop(&mut self) {
        self.callers.ended(&self.id, HashSet::new());
    }
}

impl Callers {
    fn runs(&self) -> MutexGuard<'_, Runs> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, id: &str, agent: Option<AgentCaller>, root: Option<Process>) {
        let run = Run {
            agent,
            root,
            left: HashSet::new(),
            secret: None,
        };
        self.runs().live.insert(id.to_owned(), run);
        self.changed.notify_waiters();
    }

    /// A run is about to start its process.
    pub(crate) fn accepted(&self, run_id: &str, subject: Subject) {
        self.add(run_id, subject.caller(run_id), None);
    }

    /// Its process is `pid`. To be called as soon as that exists: until then
    /// what it asks for waits.
    pub(crate) fn started(&self, run_id: &str, pid: u32) {
        let root = Process::of(pid);
        if let Some(run) = self.runs().live.get_mut(run_id) {
            run.root = root;
        }
        self.changed.notify_waiters();
    }

    /// The process `pid` that the daemon started is not a run, and acts for
    /// `caller` until what this returns is dropped.
    pub(crate) fn register(self: &Arc<Self>, pid: u32, caller: &Principal) -> Registered {
        let id = crate::engine_state::new_id("c");
        let agent = caller.agent().map(|agent| AgentCaller {
            run_id: id.clone(),
            ..agent.clone()
        });
        self.add(&id, agent, Process::of(pid));
        Registered {
            callers: Arc::clone(self),
            id,
        }
    }

    /// Its process is gone, so its credential no longer counts. What it
    /// `left` is about to be stopped, and may ask for nothing meanwhile.
    pub(crate) fn ending(&self, run_id: &str, left: HashSet<(u32, u64)>) {
        let mut runs = self.runs();
        if let Some(mut run) = runs.live.remove(run_id) {
            if run.agent.is_some() {
                runs.over.insert(run_id.to_owned());
            }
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
            run.left = left;
        }
    }

    /// A new credential for a live run, the only one that counts. The secret
    /// itself is kept nowhere.
    pub(crate) fn credential(&self, run_id: &str) -> Option<Credential> {
        let secret: [u8; 32] = rand::rng().random();
        let secret: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        let mut runs = self.runs();
        let run = runs.live.get_mut(run_id)?;
        run.agent.as_ref()?;
        run.secret = Some(Sha256::digest(&secret).into());
        Some(Credential::new(format!("{run_id}.{secret}")))
    }

    /// The run's agent went without its tools after all.
    pub(crate) fn forget_credential(&self, run_id: &str) {
        if let Some(run) = self.runs().live.get_mut(run_id) {
            run.secret = None;
        }
    }

    /// Whether `agent_id` has a process that was given PurePoint's tools.
    pub(crate) fn has_tools(&self, agent_id: &str) -> bool {
        self.runs().live.values().any(|run| {
            let agent = run.agent.as_ref();
            run.secret.is_some() && agent.is_some_and(|agent| agent.agent_id == agent_id)
        })
    }

    /// Whether `caller` may still ask for anything: an agent may until its
    /// run ends.
    pub(crate) fn still(&self, caller: &Principal) -> Result<(), Refusal> {
        match caller {
            Principal::Agent(agent) if !self.runs().live.contains_key(&agent.run_id) => {
                Err(refused(ENDED))
            }
            _ => Ok(()),
        }
    }

    /// Completes once `run_id` is over.
    pub(crate) async fn over(self: Arc<Self>, run_id: String) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !self.runs().live.contains_key(&run_id) {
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
        // The system named no process, as for one outside this container.
        let Some(pid) = pid.filter(|pid| *pid > 0) else {
            return Ok(person);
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
                            caller,
                            by_daemon: true,
                        });
                    }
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
            if let Some(run) = runs.live.values().find(|run| run.has(process)) {
                return Ok(Behind::Registered(run.caller()));
            }
            if let Some(run) = runs.ending.values().find(|run| run.has(process)) {
                return match run.agent {
                    Some(_) => Err(refused(ENDED)),
                    None => Ok(Behind::Registered(Principal::Local)),
                };
            }
        }
        // Detached, so the line to its run is broken.
        for process in line {
            for run_id in process::runs_that_left(process) {
                if let Some(run) = runs.live.get(&run_id) {
                    return Ok(Behind::Registered(run.caller()));
                }
                if runs.over.contains(&run_id) {
                    return Err(refused(ENDED));
                }
            }
        }
        let own = std::process::id();
        if line.iter().any(|process| process.parent == own) && !hosted_by_a_test() {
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
            Some(run) => Ok(run.caller()),
            None if runs.over.contains(run_id) => Err(refused(
                "this shell was started by an agent that has ended: open a new one",
            )),
            // An earlier daemon's, or another's as when PurePoint's own tests
            // run inside an agent.
            None => Ok(known.caller),
        }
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
            .caller();
        match (known.caller.agent(), proven.agent()) {
            (Some(process), Some(agent)) if process.agent_id != agent.agent_id => Err(refused(
                "this credential belongs to another agent than the process that presents it",
            )),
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
    Registered(Principal),
    /// Something the daemon started and has not registered, or not yet.
    TheDaemon,
    Nobody,
}

#[cfg(test)]
#[path = "callers/tests.rs"]
mod tests;
