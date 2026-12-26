//! The person's own tools (TOOL-3), as a [`Source`]: those of every machine
//! in the mesh, each run by the daemon that keeps it.
//!
//! Every machine is asked for its own list and followed from then on, so a
//! chat hears of a new tool within moments. A machine that is out of reach
//! keeps the tools it had: a list that comes and goes costs a chat what it
//! has remembered of its conversation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use pu_core::protocol::own_tools::{SEPARATOR, digest, key};
use pu_core::protocol::{OwnToolCall, OwnToolset, Request, Response};
use rmcp::ErrorData;
use rmcp::model::InputRequiredResult;
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::Error;
use crate::machines::{Machine, everywhere};
use crate::purepoint::{Failure, is_sandboxed_chat, lock, sandboxed};
use crate::tools::{
    Answer, Call, CallToolResponse, CallToolResult, Caller, Progress, Source, Tool, Update,
    unknown_tool,
};

/// The longest name some harness takes, without what it puts before it.
const LONGEST_NAME: usize = 64 - "mcp__purepoint__".len();
/// As much of the entry's name as a name that is too long keeps.
const LONGEST_ENTRY: usize = 28;
/// How long the first list waits for this machine, which may just have
/// started, and for the others.
const FIRST: Duration = Duration::from_secs(4);
const FIRST_OF_OTHERS: Duration = Duration::from_secs(1);
/// Between looks at which machines there are.
const MACHINES_EVERY: Duration = Duration::from_secs(60);
/// Before a machine that didn't answer is asked again.
const AGAIN: Duration = Duration::from_secs(5);
const AGAIN_OF_OTHERS: Duration = Duration::from_secs(60);
/// The most a call may say: the daemon reads no longer lines.
const LARGEST_CALL: usize = 900 * 1024;

/// Clones are one source.
#[derive(Clone)]
pub struct OwnTools(Arc<Inner>);

struct Inner {
    socket: PathBuf,
    /// Where the chat works, for a program on this machine.
    folder: String,
    /// Tells this chat from others, for a server that each has a copy of.
    chat: String,
    agent: OnceLock<String>,
    known: Mutex<Known>,
    /// Counts what [`Known::offers`] has been.
    changed: watch::Sender<u64>,
    /// Counts the answers, of whatever kind.
    heard: watch::Sender<u64>,
    /// Follows which machines there are.
    follows: Mutex<Option<Task>>,
}

#[derive(Default)]
struct Known {
    /// Whether it is known which machines there are.
    looked: bool,
    machines: Vec<Followed>,
    hub: Option<String>,
    /// This chat may only look, and so has none.
    sandboxed: bool,
    offers: Arc<Vec<Offer>>,
}

struct Followed {
    machine: Machine,
    /// `None` until it has answered, or failed to.
    says: Option<Catalog>,
    /// Listens to it.
    _task: Task,
}

/// A task that ends with this.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default)]
struct Catalog {
    sets: Vec<OwnToolset>,
    /// What the harness has itself.
    has: Vec<String>,
}

/// One tool as this chat has it.
#[derive(Debug, Clone)]
pub struct Offer {
    pub tool: Tool,
    /// Whose it is.
    pub machine: Machine,
    pub entry: String,
    /// What the server calls it.
    named: String,
}

impl OwnTools {
    pub fn new(socket: PathBuf, folder: &Path) -> Self {
        Self(Arc::new(Inner {
            socket,
            folder: folder.to_string_lossy().into_owned(),
            chat: pu_core::id::message_id().replacen("ms-", "chat-", 1),
            agent: OnceLock::new(),
            known: Mutex::default(),
            changed: watch::channel(0).0,
            heard: watch::channel(0).0,
            follows: Mutex::default(),
        }))
    }

    /// Every tool that `caller` has here, once all that can be known at once
    /// is.
    pub async fn offers(&self, caller: &Caller) -> Arc<Vec<Offer>> {
        self.follow(caller);
        let mut heard = self.0.heard.subscribe();
        let started = tokio::time::Instant::now();
        loop {
            heard.borrow_and_update();
            let until = {
                let known = lock(&self.0.known);
                let silent = |local| {
                    let mut all = known.machines.iter();
                    all.any(|it| it.says.is_none() && it.machine.local == local)
                };
                match () {
                    () if !known.looked || silent(true) => started + FIRST,
                    () if silent(false) => started + FIRST_OF_OTHERS,
                    () => return known.offers.clone(),
                }
            };
            if tokio::time::timeout_at(until, heard.changed())
                .await
                .is_err()
            {
                return lock(&self.0.known).offers.clone();
            }
        }
    }

    /// Start to follow the machines, unless that is done.
    fn follow(&self, caller: &Caller) {
        if let Some(agent) = &caller.agent {
            let _ = self.0.agent.set(agent.clone());
        }
        lock(&self.0.follows).get_or_insert_with(|| {
            let (me, socket) = (Arc::downgrade(&self.0), self.0.socket.clone());
            Task(tokio::spawn(async move {
                loop {
                    let found = everywhere(&socket).await;
                    let Some(me) = me.upgrade() else { return };
                    let again = match found {
                        Ok(covered) => {
                            me.these(covered.machines, covered.hub);
                            MACHINES_EVERY
                        }
                        Err(_) => AGAIN,
                    };
                    drop(me);
                    tokio::time::sleep(again).await;
                }
            }))
        });
    }

    async fn run(&self, call: Call) -> Result<CallToolResponse, ErrorData> {
        let offers = self.offers(&call.caller).await;
        let Some(offer) = offers.iter().find(|offer| offer.tool.name == call.name) else {
            return Err(unknown_tool(&call.name));
        };
        // Asked again each time: the person can change it at any turn.
        if let Some(agent) = &call.caller.agent {
            match is_sandboxed_chat(&self.0.socket, agent).await {
                Ok(false) => {}
                Ok(true) => return Ok(sandboxed().result().into()),
                Err(error) => return Ok(Failure::from(error).result().into()),
            }
        }
        Ok(match self.ask(offer, call).await {
            Ok(answer) => answer,
            Err(error) => failure(&offer.machine, error).result().into(),
        })
    }

    async fn ask(&self, offer: &Offer, call: Call) -> Result<CallToolResponse, Error> {
        let request = Request::OwnToolCall {
            call: OwnToolCall {
                entry: offer.entry.clone(),
                tool: offer.named.clone(),
                arguments: call.arguments,
                answers: call.answers,
                state: call.state,
                can_ask: call.can_ask,
                chat: self.0.chat.clone(),
                // Folders are each machine's own.
                folder: offer.machine.local.then(|| self.0.folder.clone()),
            },
        };
        let size = serde_json::to_vec(&request)?.len();
        if size > LARGEST_CALL {
            return Err(Error::Refused {
                code: "TOO_LARGE",
                message: format!(
                    "the arguments are {} KB, and at most {} KB can be passed on",
                    size / 1024,
                    LARGEST_CALL / 1024
                ),
                command_hint: "",
            });
        }
        let is_update = |answer: &Response| matches!(answer, Response::OwnToolProgress { .. });
        let answer = offer
            .machine
            .daemon
            .stream(&request, is_update, |update| {
                pass_on(&call.progress, update)
            })
            .await?;
        match crate::client::accepted(answer)? {
            Response::OwnToolResult { result } if result["resultType"] == "input_required" => {
                let asked: InputRequiredResult = serde_json::from_value(result)?;
                Ok(asked.into())
            }
            Response::OwnToolResult { result } => {
                let result: CallToolResult = serde_json::from_value(result)?;
                Ok(result.into())
            }
            other => Err(crate::ops::agent::unexpected("a tool's result", &other)),
        }
    }
}

fn pass_on(progress: &Progress, update: &Response) {
    if let Response::OwnToolProgress {
        progress: so_far,
        total,
        message,
    } = update
    {
        progress.report(Update {
            progress: *so_far,
            total: *total,
            message: message.clone(),
        });
    }
}

/// Why a call failed that may have reached its tool.
fn failure(machine: &Machine, error: Error) -> Failure {
    let in_doubt = error.is_out_of_reach() && !matches!(error, Error::DaemonNotRunning);
    let mut failure = Failure::from(error);
    if !machine.local {
        failure.message = format!("on {}: {}", machine.name, failure.message);
    }
    if in_doubt {
        failure.next = "The connection to it was lost, so what you asked for may have been done all the same. Check that before you ask again.".into();
    }
    failure
}

impl Source for OwnTools {
    fn tools<'a>(&'a self, caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>> {
        Box::pin(async {
            let offers = self.offers(caller).await;
            Ok(offers.iter().map(|offer| offer.tool.clone()).collect())
        })
    }

    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(self.run(call))
    }

    fn changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.0.changed.subscribe())
    }
}

impl Inner {
    /// These are the machines now.
    fn these(self: &Arc<Self>, machines: Vec<Machine>, hub: Option<String>) {
        {
            let mut known = lock(&self.known);
            let mut before: HashMap<_, _> = std::mem::take(&mut known.machines)
                .into_iter()
                .map(|followed| (followed.machine.member_id.clone(), followed))
                .collect();
            let follow = |machine: Machine| match before.remove(&machine.member_id) {
                Some(followed) => Followed {
                    // It may have another name.
                    machine,
                    ..followed
                },
                None => Followed {
                    _task: Task(tokio::spawn(listen(Arc::downgrade(self), machine.clone()))),
                    machine,
                    says: None,
                },
            };
            known.machines = machines.into_iter().map(follow).collect();
            known.hub = hub;
            known.looked = true;
        }
        self.settle();
    }

    /// `machine` says it has this, or nothing at all; or it said nothing and
    /// keeps what it had.
    fn heard_of(&self, machine: &Machine, says: Option<Catalog>) {
        {
            let mut known = lock(&self.known);
            let mut all = known.machines.iter_mut();
            if let Some(it) = all.find(|it| it.machine.member_id == machine.member_id) {
                match says {
                    Some(says) => it.says = Some(says),
                    None => drop(it.says.get_or_insert_default()),
                }
            }
        }
        self.settle();
    }

    /// Work out what the chat has, and tell whoever waits for that.
    fn settle(&self) {
        let is_other = {
            let mut known = lock(&self.known);
            let offers = match known.sandboxed {
                true => Vec::new(),
                false => offers(&known.machines, known.hub.as_deref()),
            };
            let tools = |offers: &[Offer]| -> Vec<_> {
                let one = |it: &Offer| (it.tool.clone(), it.machine.member_id.clone());
                offers.iter().map(one).collect()
            };
            let is_other = tools(&offers) != tools(&known.offers);
            known.offers = Arc::new(offers);
            is_other
        };
        if is_other {
            self.changed.send_modify(|count| *count += 1);
        }
        self.heard.send_modify(|count| *count += 1);
    }
}

/// Follow what `machine` has, for as long as anybody wants to know.
async fn listen(of: Weak<Inner>, machine: Machine) {
    let mut after = None;
    loop {
        if machine.local {
            let agent = of.upgrade().and_then(|it| it.agent.get().cloned());
            if let Some(agent) = agent
                && let Ok(sandboxed) = is_sandboxed_chat(machine.daemon.socket(), &agent).await
                && let Some(of) = of.upgrade()
            {
                lock(&of.known).sandboxed = sandboxed;
                of.settle();
            }
        }
        let request = Request::OwnToolCatalog {
            after: after.clone(),
        };
        let answer = machine.daemon.ask(&request).await;
        let Some(of) = of.upgrade() else { return };
        let again = match answer {
            Ok(Response::OwnToolCatalog {
                revision,
                sets,
                has,
            }) => {
                if after.as_ref() != Some(&revision) {
                    of.heard_of(&machine, Some(Catalog { sets, has }));
                    after = Some(revision);
                }
                // One that changes all the time is asked now and then.
                Duration::from_millis(500)
            }
            Err(error) if error.is_out_of_reach() => {
                of.heard_of(&machine, None);
                match machine.local {
                    true => AGAIN,
                    false => AGAIN_OF_OTHERS,
                }
            }
            // It says no, or is too old to have any.
            _ => {
                of.heard_of(&machine, Some(Catalog::default()));
                after = None;
                AGAIN_OF_OTHERS
            }
        };
        drop(of);
        tokio::time::sleep(again).await;
    }
}

/// What a chat has of all that the machines have (C15). An entry that several
/// have is one: this machine's, else the hub's. One that is bound to its
/// machine is another tool on each.
fn offers(machines: &[Followed], hub: Option<&str>) -> Vec<Offer> {
    let mut order: Vec<_> = machines.iter().collect();
    order.sort_by_key(|it| (!it.machine.local, it.machine.member_id.as_deref() != hub));
    let has: HashSet<_> = order
        .iter()
        .filter(|it| it.machine.local)
        .flat_map(|it| it.says.iter().flat_map(|says| &says.has))
        .collect();
    let mut taken = HashSet::new();
    let mut offers = BTreeMap::new();
    for Followed { machine, says, .. } in order {
        for set in says.iter().flat_map(|says| &says.sets) {
            let shown = match set.bound && !machine.local {
                true => format!("{}-on-{}", set.entry, plain(&machine.name, '-')),
                false => set.entry.clone(),
            };
            if has.contains(&set.same) || !taken.insert(key(&shown)) {
                continue;
            }
            for tool in &set.tools {
                if let Some(offer) = offer(&shown, set, tool, machine) {
                    offers.insert(offer.tool.name.clone(), offer);
                }
            }
        }
    }
    offers.into_values().collect()
}

fn offer(shown: &str, set: &OwnToolset, tool: &Value, machine: &Machine) -> Option<Offer> {
    let named = tool["name"].as_str()?.to_owned();
    let mut tool = tool.clone();
    tool["name"] = name(shown, &named).into();
    let mut about = tool["description"].as_str().unwrap_or_default().to_owned();
    if !machine.local {
        about.push_str(&format!("\n\nIt runs on the machine {}.", machine.name));
    }
    if set.has_guide {
        about.push_str(&format!(
            "\n\nBefore the first use, read its guide: tool_list with `name` {:?}.",
            set.entry
        ));
    }
    tool["description"] = about.trim_start().into();
    Some(Offer {
        tool: serde_json::from_value(tool).ok()?,
        machine: machine.clone(),
        entry: set.entry.clone(),
        named,
    })
}

/// What a chat calls `tool` of `entry`: a name that every harness takes. One
/// that had to be changed ends in what tells it from all others.
fn name(entry: &str, tool: &str) -> String {
    let whole = format!("{entry}{SEPARATOR}{tool}");
    let clean = plain(tool, '_');
    if clean == tool && whole.len() <= LONGEST_NAME {
        return whole;
    }
    let mark = &digest(&whole)[..8];
    let entry = &entry[..entry.floor_char_boundary(LONGEST_ENTRY)];
    let entry = entry.trim_end_matches(['_', '-']);
    let room = LONGEST_NAME - entry.len() - SEPARATOR.len() - 1 - mark.len();
    let clean = &clean[..clean.len().min(room)];
    format!("{entry}{SEPARATOR}{clean}_{mark}")
}

/// `text` with `other` for all but letters, digits, `-` and, if that is what
/// others become, `_`.
fn plain(text: &str, other: char) -> String {
    let keep = |c: char| match c {
        '_' => other,
        c if c.is_ascii_alphanumeric() || c == '-' => c,
        _ => other,
    };
    text.chars().map(keep).collect()
}

#[cfg(test)]
#[path = "own_tests.rs"]
mod tests;
