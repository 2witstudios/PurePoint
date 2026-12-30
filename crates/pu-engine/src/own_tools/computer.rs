//! How much agents may do with the apps here (HAND-5.1): this machine's
//! setting, which entries it is about, and what their servers are told of
//! each call. The contract is `docs/reference/computer-trust.md`.
//!
//! Three things count: the setting here, the agent's role, and the roles of
//! those above it. Each is a layer, a level with rules, and the server that
//! uses the apps takes the strictest. Settled anew for each call, so what the
//! person changes counts at once.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use chrono::{DateTime, Utc};
use pu_core::protocol::{AddedBy, OwnTool, PersonAnswer, PersonQuestion, Response, Runs};
use pu_core::roles::{
    About, Access, Answer, ComputerTool, KeptRule, Link, Rule, SaidOf, ShownRule, System, Trust,
    Who, forbids,
};
use serde_json::{Map, Value, json};

use super::server::Server;
use super::store::{Computer, RoleApproval, Store};
use super::{GoesOn, OwnTools, Refusal, lock, refused};
use crate::principal::Principal;

/// What a server says it can do that uses the apps here, and is to be told
/// who calls.
pub(super) const USES: &str = "dev.purepoint/computer-use";
/// In the `_meta` of each call to one.
const CALLER: &str = "dev.purepoint/caller";
/// In the `_meta` of a result: which rules it went by, and how often. Not for
/// agents.
pub(super) const USED: &str = "dev.purepoint/used";
/// The most rules that one line of the audit names.
const MOST_TOLD: usize = 20;
/// The program that does it.
const PROGRAM: &str = "thirdhand";

/// The lowest version of it that PurePoint works with: the first that knows
/// every kind of step a rule can name. An older one refuses each call with a
/// rule about one it doesn't know.
const LOWEST: (u64, u64, u64) = (0, 3, 0);

/// The code of a call that this machine, or the agent's role, has at Off.
pub const OFF: &str = "COMPUTER_OFF";

/// What the agent hears of a call that was under way.
pub(super) const LOWERED: &str = "The person limited what agents may do with the apps on this computer just now, so PurePoint ended this. A part of it may have been done: say so, and don't look for another way.";

/// What the chat says of a call that ended, so that nobody looks for a fault.
fn stopped(role: Option<&str>) -> String {
    match role {
        Some(role) => format!("Stopped: the role {role} may do less now"),
        None => "Stopped: agents may do less with the apps here now".into(),
    }
}

/// The role in `now` that may do less than it could in `before`: the one that
/// counts.
fn lowered_role<'a>(before: &Access, now: &'a Access) -> Option<&'a str> {
    let links = now.chain.iter().zip(&before.chain);
    let less = links.filter(|(now, before)| now.level < before.level);
    let (link, _) = less.min_by_key(|(now, _)| now.level)?;
    match &link.who {
        Who::Role { name, .. } | Who::Unknown { name } => Some(name),
        Who::NoRole | Who::NoRoleOn { .. } => None,
    }
}

/// Who calls, as far as the daemon knows. Nothing of it is the caller's word.
#[derive(Debug, Clone, Default)]
pub struct Calling {
    /// `None`: the person.
    pub agent: Option<AddedBy>,
    /// The machine it runs on.
    pub machine: String,
    /// What the person asked for that it is at: the turn of its chat.
    pub job: Option<String>,
    /// What the server says it went by, for the audit.
    pub used: Used,
    /// Where it is written what the person's setting answered.
    pub answers: crate::audit::Answers,
    /// Set once the call ended because the person allows less: what the chat
    /// of the agent says of it.
    pub stopped: Arc<OnceLock<String>>,
    /// Set once its question reached nobody because the computer that calls
    /// isn't confirmed here: what the person has to do first.
    pub confirm_first: Arc<OnceLock<String>>,
    /// Where its questions go that a phone answers with a signature, if the
    /// agent has a chat.
    pub phones: Option<super::signed::Asks>,
}

/// Which rules a call went by, and how often.
#[derive(Debug, Clone, Default)]
pub struct Used(Arc<Mutex<WentBy>>);

#[derive(Debug, Default)]
struct WentBy {
    rules: BTreeMap<String, u32>,
    /// Those of requests that its server can't tell are of this call.
    before: BTreeMap<String, u32>,
    /// No result has said it for the whole call.
    so_far: bool,
}

impl Used {
    /// `cr-7k2m:1,release/1:2`, for the audit. With `so-far` at its end, the
    /// call may go on, and what ends it says these again.
    pub fn told(&self) -> String {
        let went_by = lock(&self.0);
        let used = &went_by.rules;
        let told = used.iter().map(|(id, times)| format!("{id}:{times}"));
        let mut told: Vec<_> = told.take(MOST_TOLD).collect();
        if used.len() > MOST_TOLD {
            told.push(format!("{} more", used.len() - MOST_TOLD));
        }
        if went_by.so_far && !used.is_empty() {
            told.push("so-far".into());
        }
        told.join(",")
    }
}

/// What a server was sent of the rules in one request. Each that counts down
/// was lent to it for one time. Dropped before its result, that is used up: it
/// may have been.
pub(super) struct Sent {
    ids: Vec<String>,
    lent: Vec<String>,
    /// How often agents were allowed less here by then.
    tightened: u64,
    /// What its caller might do then.
    access: Access,
    tools: Weak<OwnTools>,
}

/// The `_meta` of one request, and what it says of the rules.
pub(super) type Told = (Map<String, Value>, Sent);

/// A count of a rule in [`USED`].
fn count(times: &Value) -> Option<u32> {
    let times = times.as_u64()?;
    Some(u32::try_from(times).unwrap_or(u32::MAX))
}

impl Sent {
    /// Note for the audit what `result` says the whole call went by. One that
    /// only asks settles nothing by it, but may be the last that is heard.
    pub fn noted(&self, result: &Value, used: &Used) {
        let Some(said) = result["_meta"][USED].as_object() else {
            return;
        };
        let mut used = lock(&used.0);
        let mut rules = used.before.clone();
        for (id, times) in said {
            // It can only have gone by what it was sent.
            if let Some(times) = count(times).filter(|it| *it > 0 && self.ids.contains(id)) {
                let all = rules.entry(id.clone()).or_default();
                *all = all.saturating_add(times);
            }
        }
        used.rules = rules;
        used.so_far = true;
    }

    /// The call ended with `result`.
    pub fn answered(mut self, result: &Value, used: &Used) {
        // One that says nothing couldn't tell what it used: all of it, then.
        let Some(said) = result["_meta"][USED].as_object() else {
            return;
        };
        self.noted(result, used);
        lock(&used.0).so_far = false;
        // One that is named with something else than a count was used.
        self.settle(|id| said.get(id).map_or(0, |times| count(times).unwrap_or(1)));
    }

    /// What was lent was used as often as `used` says.
    fn settle(&mut self, used: impl Fn(&str) -> u32) {
        let lent = std::mem::take(&mut self.lent).into_iter();
        let used: Vec<_> = lent.map(|id| (used(&id), id)).collect();
        let Some(tools) = self.tools.upgrade().filter(|_| !used.is_empty()) else {
            return;
        };
        let settled = tools.store(|store| store.settle(&used));
        if !matches!(settled, Ok(Ok(()))) {
            tracing::warn!(?settled, "could not count down a rule for the apps here");
        }
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        self.settle(|_| 1);
    }
}

/// The layers that hold for an agent with `access`, and the “Always” that
/// count for it.
fn layers(
    computer: &Computer,
    machine: &str,
    access: &Access,
    (now, system): (DateTime<Utc>, Option<System>),
) -> (Vec<Value>, Vec<Value>) {
    let kept = || computer.rules.iter().filter(|it| !it.rule.has_ended(now));
    let send = |kept: &KeptRule| {
        let mut rule = kept.rule.clone();
        // One at a time: another request may have the next.
        rule.times = rule.times.map(|_| 1);
        rule.sent(&kept.id)
    };
    // What was never allowed to one of `these`.
    let never = |these: &[&Who]| {
        let of = |said: &SaidOf| these.iter().any(|who| said.who.covers(who));
        let never = kept().filter(|it| it.rule.answer != Answer::Allow);
        let never = never.filter(|it| it.said_of.as_ref().is_some_and(of));
        never.map(send).collect::<Vec<_>>()
    };
    let chain = &access.chain;
    let mut rules: Vec<_> = kept().filter(|it| it.said_of.is_none()).map(send).collect();
    let without = chain.iter().map(|link| &link.who);
    let mut without: Vec<_> = without.filter(|who| who.role().is_none()).collect();
    if chain.is_empty() {
        without.push(&Who::NoRole);
    }
    rules.extend(never(&without));
    let mut layers = vec![json!({
        "who": "machine", "name": machine, "level": computer.level, "rules": rules,
    })];
    let mut done: Vec<&Link> = Vec::new();
    for link in chain {
        let Some(name) = link.who.role().filter(|_| !done.contains(&link)) else {
            continue;
        };
        // Two roles of one name, of two projects, or from before a change.
        let named = done.iter().filter(|it| it.who.role() == Some(name));
        let named = match named.count() {
            0 => name.to_owned(),
            before => format!("{name}({})", before + 1),
        };
        let rules = link.rules.iter().enumerate().filter_map(|(at, rule)| {
            let rule = rule.on(system).filter(|rule| !rule.has_ended(now))?;
            Some(rule.sent(&format!("{named}/{}", at + 1)))
        });
        let mut rules: Vec<_> = rules.collect();
        if !done.iter().any(|it| it.who == link.who) {
            rules.extend(never(&[&link.who]));
        }
        done.push(link);
        layers.push(json!({
            "who": "role", "name": name, "level": link.level, "rules": rules,
        }));
    }
    let always = kept().filter(|it| it.rule.answer == Answer::Allow);
    let always = always.filter(|it| it.said_of.as_ref().is_some_and(|said| said.allows(chain)));
    (layers, always.map(send).collect())
}

/// Whether the rules of one of `layers` say never to what `asked` is about.
fn says_never(layers: &[Value], asked: &About) -> bool {
    let read = |rule: &Value| {
        let mut rule = rule.as_object()?.clone();
        let answer = serde_json::from_value::<Answer>(rule.remove("answer")?).ok()?;
        rule.retain(|field, _| !["id", "until", "times"].contains(&field.as_str()));
        let about = serde_json::from_value(rule.into()).ok()?;
        Some(Rule::new(answer, about))
    };
    layers.iter().any(|layer| {
        let rules = layer["rules"].as_array().into_iter().flatten();
        forbids(&rules.filter_map(read).collect::<Vec<_>>(), asked)
    })
}

/// What the person is told if a server that uses the apps here is an older
/// thirdhand than PurePoint works with. Any other tool goes by itself.
pub(super) fn too_old(name: &str, version: &str) -> Option<String> {
    if name != PROGRAM {
        return None;
    }
    // Only numbers of its text are said again. `0.3.0-rc.1` counts as 0.3.0.
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    let version = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) => {
            Some((major, minor, patch))
        }
        _ => None,
    };
    let said = |(major, minor, patch)| format!("{major}.{minor}.{patch}");
    let this = match version {
        Some(version) if version >= LOWEST => return None,
        Some(version) => format!("this one is {}", said(version)),
        None => "this one doesn't say which it is".into(),
    };
    let lowest = said(LOWEST);
    Some(format!(
        "this thirdhand is too old: PurePoint works with {lowest} and newer, and {this}. The person \
         has to update it."
    ))
}

/// Whether `tool` runs that program, by its name, also as an argument
/// (`env thirdhand mcp`, `sh -c "thirdhand mcp"`).
pub(super) fn runs_it(tool: &OwnTool) -> bool {
    let (Runs::Server { command, args, .. } | Runs::Program { command, args, .. }) = &tool.runs
    else {
        return false;
    };
    // The command is one word, whatever is in it.
    is_it(command)
        || args
            .iter()
            .any(|arg| is_it(arg) || arg.split([' ', '\t', '\n', '"', '\'', ';', '=']).any(is_it))
}

fn is_it(word: &str) -> bool {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == PROGRAM
}

fn off() -> Refusal {
    Box::new(refused(
        OFF,
        "Agents may not use apps on this computer. Only the person can change that, in the app's Settings › Computer use (or, but not on a Mac, with `pu computer ask` in a terminal outside PurePoint), or in this agent's role. Don't look for another way: say what you would have done",
    ))
}

/// The person's tools that use the apps here, but for those switched off.
pub(super) fn tools_for_it(store: &Store) -> Vec<ComputerTool> {
    let tools = store.all().map(|kept| &kept.tool).filter(|tool| {
        // A program is never given to an agent.
        !tool.off && !matches!(tool.runs, Runs::Program { .. }) && store.uses_computer(tool)
    });
    let tools = tools.map(|tool| ComputerTool {
        name: tool.name.clone(),
        held: store.offer(tool).map(|offer| offer.computer),
    });
    tools.collect()
}

impl OwnTools {
    /// What this machine allows any agent, and the rules it keeps.
    pub fn computer(&self) -> Response {
        let now = Utc::now();
        let read = self.store(|store| {
            let Computer {
                level,
                never_ask,
                never_ask_since,
                rules,
                ..
            } = store.computer().clone();
            let rules = rules.into_iter().filter(|kept| !kept.rule.has_ended(now));
            Response::ComputerTrust {
                trust: level,
                rules: rules.map(ShownRule::from).collect(),
                tools: tools_for_it(store),
                never_ask,
                never_ask_since,
                confirm_first: None,
            }
        });
        match read {
            Ok(answer) => answer,
            Err(refusal) => *refusal,
        }
    }

    /// The person chose `trust`. Whoever calls this made sure that it was
    /// them.
    pub fn set_computer(&self, trust: Trust) -> Response {
        self.change_computer(|store| store.set_computer(trust).map(|()| true))
    }

    /// The person chose whether anything here may ask them. Whoever calls this
    /// made sure that it was them, and says the ID and the name of their
    /// `device`, if it was one.
    pub fn set_never_ask(&self, on: bool, device: Option<(String, String)>) -> Response {
        match self.store(|store| store.set_never_ask(on, device)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return super::failed(error),
            Err(refusal) => return *refusal,
        }
        tracing::info!(on, "the person chose whether tools may ask them");
        // Also answers what is open.
        self.tell();
        self.computer()
    }

    /// Whether the person said yes to whatever is asked here.
    pub(crate) fn never_asks(&self) -> bool {
        // What can't be read allows nothing.
        self.store(|store| store.computer().never_ask)
            .unwrap_or(false)
    }

    /// The roles that agents approved.
    pub(crate) fn role_approvals(&self) -> Result<Vec<RoleApproval>, Refusal> {
        self.store(|store| store.computer().approvals.clone())
    }

    /// Change what is kept of them.
    pub(crate) fn change_role_approvals(
        &self,
        change: impl FnOnce(&mut Vec<RoleApproval>),
    ) -> Result<(), Refusal> {
        let kept = self.store(|store| {
            let mut approvals = store.computer().approvals.clone();
            change(&mut approvals);
            store.set_approvals(approvals)
        })?;
        kept.map_err(|error| Box::new(super::failed(error)))
    }

    /// Whether a rule that holds for `caller` here says never to what `asked`
    /// is about. The server that uses the apps settles that itself; any other
    /// tool isn't told the rules.
    pub(super) fn forbids(&self, caller: &Principal, machine: &str, asked: &About) -> bool {
        let at = (Utc::now(), System::here());
        let never = self.held(&caller.access()).and_then(|access| {
            self.store(|store| says_never(&layers(store.computer(), machine, &access, at).0, asked))
        });
        // What can't be read allows nothing.
        never.unwrap_or(true)
    }

    /// Completes once they have.
    pub(super) async fn until_never_asks(&self) {
        let mut changed = self.changed.subscribe();
        while !self.never_asks() {
            if changed.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }

    /// The person made `rule` for every agent. Whoever calls this made sure
    /// that it was them.
    pub fn add_computer_rule(&self, rule: Rule) -> Response {
        if let Err(why) = rule.check_written() {
            return refused("RULE_INVALID", why);
        }
        self.change_computer(|store| store.add_rule(rule, None).map(|()| true))
    }

    /// The person took back the rule `id`. Whoever calls this made sure that
    /// it was them.
    pub fn remove_computer_rule(&self, id: &str) -> Response {
        let mut there = false;
        let changed = self.change_computer(|store| {
            there = store.remove_rule(id)?;
            Ok(there)
        });
        if !there && matches!(changed, Response::ComputerTrust { .. }) {
            return refused(
                pu_core::protocol::RULE_GONE,
                "That rule was gone already, so nothing changed.",
            );
        }
        changed
    }

    /// Do `change`, which says whether it did anything, and have it count for
    /// what is under way.
    fn change_computer(
        &self,
        change: impl FnOnce(&mut Store) -> std::io::Result<bool>,
    ) -> Response {
        let changed = self.store(|store| {
            let before = store.tightened();
            if !change(store)? {
                return Ok(None);
            }
            let about = store.all().filter(|kept| store.uses_computer(&kept.tool));
            let about: Vec<_> = about.map(|kept| kept.tool.name.clone()).collect();
            Ok::<_, std::io::Error>(Some((store.tightened() > before, about)))
        });
        let (tighter, about) = match changed {
            Ok(Ok(Some(changed))) => changed,
            Ok(Ok(None)) => return self.computer(),
            Ok(Err(error)) => return super::failed(error),
            Err(refusal) => return *refusal,
        };
        tracing::info!(
            tighter,
            "the person chose what agents may do with the apps here"
        );
        for name in about {
            if tighter {
                // What is under way was started with more.
                self.end(&name);
            }
            self.look_in_background(&name);
        }
        self.tell();
        self.computer()
    }

    /// Keep what the person said to `question` from now on, if it lasts. That
    /// is `answer`, or what it comes to when it can't be kept.
    pub(super) fn keep(&self, question: &PersonQuestion, answer: PersonAnswer) -> PersonAnswer {
        let (says, instead) = match answer {
            PersonAnswer::Always => (Answer::Allow, PersonAnswer::Once),
            PersonAnswer::Never => (Answer::Never, PersonAnswer::No),
            _ => return answer,
        };
        let Some(lasting) = &question.lasting else {
            return instead;
        };
        let (mut said_of, mut about) = (lasting.said_of.clone(), lasting.about.clone());
        if says == Answer::Never {
            // It counts whoever started it.
            said_of.above.clear();
            about = about.never();
        }
        let rule = Rule::new(says, about);
        match self.store(|store| store.add_rule(rule, Some(said_of))) {
            Ok(Ok(())) => answer,
            kept => {
                tracing::error!(?kept, "could not keep what the person said for good");
                instead
            }
        }
    }

    /// What an agent with `access` may do through `tool`, or `None` if that
    /// doesn't use the apps here.
    pub(super) fn trust(&self, access: &Access, tool: &OwnTool) -> Result<Option<Trust>, Refusal> {
        self.store(|store| {
            store.uses_computer(tool).then(|| match tool.runs {
                // It can't be told who calls, nor held to anything.
                Runs::Program { .. } => Trust::Off,
                _ => store.computer().allows(access),
            })
        })
    }

    /// Completes when the person allows whoever has `access` less than before,
    /// if `tool` uses the apps here, with what the chat says of it.
    pub(super) async fn lowered(&self, access: &Access, tool: &OwnTool) -> String {
        let mut changed = self.changed.subscribe();
        let read = || {
            self.store(|store| {
                let allows = store.computer().allows(access);
                let held = access.held(&store.computer().lowered);
                (store.tightened(), allows, held, store.uses_computer(tool))
            })
        };
        let Ok((mut had, mut allowed, mut before, _)) = read() else {
            return std::future::pending().await;
        };
        while changed.changed().await.is_ok() {
            let Ok((now, allows, held, uses)) = read() else {
                continue;
            };
            if uses && now > had {
                return stopped(None);
            }
            if uses && allows < allowed {
                return stopped(lowered_role(&before, &held));
            }
            (had, allowed, before) = (now, allows, held);
        }
        std::future::pending().await
    }

    /// `access` as another computer has to hear of it: kept to what the person
    /// allows its role by now.
    pub(crate) fn held(&self, access: &Access) -> Result<Access, Refusal> {
        // Without a role there is nothing to hold it to: what can't be read
        // keeps the person from no other computer.
        if access.is_full() {
            return Ok(access.clone());
        }
        self.store(|store| access.held(&store.computer().lowered))
    }

    /// Completes once whoever has `access` is held to less than `had`, because
    /// the person lowered its role, with what the chat says of it.
    pub(crate) async fn role_lowered(&self, access: &Access, had: &Access) -> String {
        let mut changed = self.changed.subscribe();
        loop {
            if let Ok(now) = self.held(access)
                && now.computer() < had.computer()
            {
                return stopped(lowered_role(had, &now));
            }
            if changed.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }

    /// Keep `waiting` as `id` until its question is answered. If the person
    /// lowered its role since its server was told, that ends it: then, what
    /// the chat says of it.
    pub(super) fn wait_for(
        &self,
        id: String,
        waiting: super::Waiting,
    ) -> Result<Option<String>, Refusal> {
        let mut waiting = Some(waiting);
        // In one step with `lower_role`, which ends those that wait. What ends
        // here is dropped after it, since that needs the store.
        self.store(|store| {
            let it = waiting.as_ref()?;
            let entry = store.get(&it.entry);
            if entry.is_none_or(|kept| kept.tool.runs != it.runs) {
                // It has ended with what its entry was.
                return None;
            }
            let computer = store.computer();
            if it
                .sent
                .as_ref()
                .is_some_and(|sent| sent.tightened != store.tightened())
            {
                return Some(stopped(None));
            }
            let had = it.sent.as_ref().map(|sent| &sent.access);
            let less =
                had.filter(|had| computer.allows(&it.access) < computer.level.min(had.computer()));
            if let Some(had) = less {
                let now = it.access.held(&computer.lowered);
                return Some(stopped(lowered_role(had, &now)));
            }
            lock(&self.waiting).insert(id, waiting.take()?);
            None
        })
    }

    /// How often the person has lowered a role here: what an agent that starts
    /// now has heard of already.
    pub(crate) fn lowerings(&self) -> Result<u64, Refusal> {
        self.store(|store| store.computer().lowerings)
    }

    /// The person chose less for the role of `who`: that counts at once.
    /// Whoever calls this made sure that it was them.
    pub(crate) fn lower_role(&self, who: Who, level: Trust) -> Result<(), Refusal> {
        let kept = self.store(|store| {
            let mut waiting = lock(&self.waiting);
            let had = |store: &Store, it: &super::Waiting| store.computer().allows(&it.access);
            let before = waiting.iter().map(|(id, it)| (id.clone(), had(store, it)));
            let before: BTreeMap<_, _> = before.collect();
            store.lower_role(who, level)?;
            // A question that anybody may answer holds its call open.
            let over = waiting.extract_if(|id, it| {
                let less = had(store, it) < before[id];
                let uses = store.get(&it.entry);
                less && uses.is_some_and(|kept| store.uses_computer(&kept.tool))
            });
            Ok::<_, std::io::Error>(over.map(|(_, it)| it).collect::<Vec<_>>())
        });
        // Each needs the store as it ends, to settle the rules it was lent.
        let over = kept?.map_err(|error| Box::new(super::failed(error)))?;
        drop(over);
        self.tell();
        Ok(())
    }

    /// [`Self::trust`], by the entry's name: for the audit.
    pub(crate) fn trust_through(&self, access: &Access, entry: &str) -> Option<Trust> {
        let kept = self.get(entry).ok()?;
        self.trust(access, &kept.tool).ok().flatten()
    }

    /// Whether `tool` uses the apps here, or why `access` may not.
    pub(super) fn may(&self, access: &Access, tool: &OwnTool) -> Result<bool, Refusal> {
        match self.trust(access, tool)? {
            Some(Trust::Off) => Err(off()),
            trust => Ok(trust.is_some()),
        }
    }

    /// What `server`, which `tool` runs, is told with one request of a call
    /// that `caller` made, if anything, or why it isn't made. One that brings
    /// an answer `goes_on` with what its call was lent with the first.
    pub(super) fn told_of(
        &self,
        caller: &Principal,
        tool: &OwnTool,
        server: &Server,
        calling: &Calling,
        goes_on: Option<GoesOn>,
    ) -> Result<Option<Told>, Refusal> {
        let access = self.held(&caller.access())?;
        if !self.may(&access, tool)? {
            if server.uses_computer() {
                // Held to nothing, it would do as it likes.
                let changed = format!("`{}`: {}", tool.name, super::CHANGED);
                return Err(Box::new(refused("TOOL_CHANGED", changed)));
            }
            return Ok(None);
        }
        let at = (Utc::now(), System::here());
        let told = self.store(|store| {
            let mut computer = Cow::Borrowed(store.computer());
            if let Some(GoesOn { sent, known }) = &goes_on {
                let rules = &mut computer.to_mut().rules;
                let has = |id: &String| *known && sent.lent.contains(id);
                rules.retain(|it| it.rule.times.is_none() || has(&it.id));
                for kept in rules {
                    // The last time of it may be the one that is lent.
                    kept.rule.times = kept.rule.times.map(|_| 1);
                }
            }
            let (layers, mut kept) = layers(&computer, &calling.machine, &access, at);
            if matches!(caller, Principal::Peer(_)) {
                // Said here, it was said of the agents here.
                kept.clear();
            }
            let rules = layers.iter().filter_map(|layer| layer["rules"].as_array());
            let rules: Vec<_> = rules.flatten().chain(&kept).collect();
            let id = |rule: &&Value| rule["id"].as_str().map(str::to_owned);
            let limited = rules.iter().filter(|rule| rule.get("times").is_some());
            let ids: Vec<_> = rules.iter().filter_map(id).collect();
            let times: Vec<_> = limited.filter_map(id).collect();
            if goes_on.is_none() {
                // Written down before anyone can use it.
                store.lend(&times)?;
            }
            Ok::<_, std::io::Error>((layers, kept, ids, times, store.tightened()))
        })?;
        let (layers, kept, ids, times, tightened) =
            told.map_err(|error| Box::new(super::failed(error)))?;
        let sent = match goes_on {
            Some(GoesOn { mut sent, known }) => {
                if !known {
                    // Its server can't say what of it the call has used.
                    sent.settle(|_| 1);
                    let mut used = lock(&calling.used.0);
                    used.before = used.rules.clone();
                }
                sent.ids.extend(ids);
                sent.tightened = tightened;
                sent.access = access;
                sent
            }
            None => Sent {
                ids,
                lent: times,
                tightened,
                access,
                tools: self.me.clone(),
            },
        };
        let mut caller = json!({"machine": calling.machine, "layers": layers});
        if let Some(agent) = &calling.agent {
            caller["agent"] = json!(agent.agent_id);
            // An empty one makes the server refuse the call.
            if !agent.name.trim().is_empty() {
                caller["name"] = json!(agent.name);
            }
        }
        // It is what that agent is at.
        if let Some(job) = calling.job.as_ref().filter(|_| calling.agent.is_some()) {
            caller["job"] = json!(job);
        }
        if !kept.is_empty() {
            caller["kept"] = json!(kept);
        }
        Ok(Some((Map::from_iter([(CALLER.to_owned(), caller)]), sent)))
    }
}

#[cfg(test)]
mod tests {
    use pu_core::roles::{About, Role, Step};

    use super::*;

    fn kept(id: &str, answer: Answer, site: &str, said_of: Option<SaidOf>) -> KeptRule {
        let about = About {
            site: Some(site.to_owned()),
            ..About::default()
        };
        KeptRule {
            id: id.to_owned(),
            rule: Rule::new(answer, about),
            said_of,
        }
    }

    fn of(name: &str, project: &str) -> Who {
        Who::Role {
            name: name.into(),
            project: Some(project.into()),
            machine: None,
        }
    }

    /// The IDs of the rules in each layer, and of the “Always”. Whoever reads
    /// one knows which rule it is: no two rules share one, though the same rule
    /// may stand in several layers, and none of the “Always” is in a layer.
    fn ids(computer: &Computer, access: &Access) -> (Vec<Vec<String>>, Vec<String>) {
        let at = (Utc::now(), Some(System::Mac));
        let (layers, always) = layers(computer, "here", access, at);
        let id = |rule: &Value| rule["id"].as_str().unwrap().to_owned();
        let mut all = BTreeMap::new();
        for rule in layers.iter().flat_map(|it| it["rules"].as_array().unwrap()) {
            let same = all.entry(id(rule)).or_insert(rule);
            assert_eq!(*same, rule);
        }
        for rule in &always {
            assert_eq!(all.insert(id(rule), rule), None);
        }
        let rules = |layer: &Value| layer["rules"].as_array().unwrap().iter().map(id).collect();
        let layers = layers.iter().map(rules).collect();
        (layers, always.iter().map(id).collect())
    }

    #[test]
    fn given_what_was_said_of_a_role_should_put_it_where_it_counts_and_nowhere_else() {
        let role = Role::parse("permissions: [start]\nmay_start: [a, b]").unwrap();
        let person = Access::full();
        let said = |access: &Access| SaidOf::of(&access.chain);
        let never_of = |who: Who| {
            Some(SaidOf {
                who,
                above: Vec::new(),
            })
        };
        let plain = person.starts();
        let a = role.within(of("a", "/p"), &person);
        let a_below_plain = role.within(of("a", "/p"), &plain);
        let b_below_a = role.within(of("b", "/p"), &a);
        let elsewhere = role.within(of("a", "/other"), &person);
        let computer = Computer {
            level: Trust::Ask,
            rules: vec![
                kept("all", Answer::Never, "all.com", None),
                kept("always-a", Answer::Allow, "x.com", said(&a)),
                kept("always-below", Answer::Allow, "y.com", said(&a_below_plain)),
                kept("always-plain", Answer::Allow, "z.com", said(&plain)),
                kept("never-a", Answer::Never, "x.com", never_of(of("a", "/p"))),
                kept("never-plain", Answer::Never, "z.com", never_of(Who::NoRole)),
            ],
            ..Computer::default()
        };
        for (what, access, layers, always) in [
            (
                "the person",
                &person,
                vec![vec!["all", "never-plain"]],
                vec![],
            ),
            (
                "no role",
                &plain,
                vec![vec!["all", "never-plain"]],
                vec!["always-plain"],
            ),
            // Nobody without a role stood above it when that was said.
            (
                "no role twice",
                &plain.starts(),
                vec![vec!["all", "never-plain"]],
                vec![],
            ),
            (
                "a",
                &a,
                vec![vec!["all"], vec!["never-a"]],
                vec!["always-a", "always-below"],
            ),
            (
                "a below no role",
                &a_below_plain,
                vec![vec!["all", "never-plain"], vec!["never-a"]],
                vec!["always-below"],
            ),
            // The Never of who is above holds it, their Always doesn't help.
            (
                "b below a",
                &b_below_a,
                vec![vec!["all"], vec![], vec!["never-a"]],
                vec![],
            ),
            ("another a", &elsewhere, vec![vec!["all"], vec![]], vec![]),
        ] {
            let layers: Vec<Vec<_>> = layers
                .into_iter()
                .map(|ids| ids.into_iter().map(str::to_owned).collect())
                .collect();
            let always: Vec<_> = always.into_iter().map(str::to_owned).collect();
            assert_eq!(ids(&computer, access), (layers, always), "{what}");
        }

        // Of one from before nobody knows whose role it is: only what is
        // never allowed counts, by the name.
        let mut old = a.clone();
        old.chain.clear();
        old.note_who();
        let expected = (vec![vec!["all".into()], vec!["never-a".into()]], vec![]);
        assert_eq!(ids(&computer, &old), expected);
    }

    #[test]
    fn given_two_roles_of_one_name_should_name_their_rules_apart() {
        let parse = |rule: &str| {
            let yaml = format!("permissions: [start]\ncomputer: {{level: full, rules: [{rule}]}}");
            Role::parse(&yaml).unwrap()
        };
        let there = "{app: {windows: x}, answer: never}, {what: pay, answer: never}";
        let above = parse(there).within(of("a", "/p"), &Access::full());
        let below = parse("{what: pay, answer: ask}").within(of("a", "/q"), &above);
        let (layers, _) = ids(&Computer::default(), &below);
        // One about another system's app isn't sent, and leaves its number.
        assert_eq!(
            layers,
            [vec![], vec!["a/1".to_owned()], vec!["a(2)/2".to_owned()]]
        );
        assert_eq!(below.chain[0].rules[0].what, Some(Step::Pay));
    }

    /// Two of one name, and nobody noted whose the upper one is: a “Never” may
    /// have been said of either. The nearer one allows that place itself, so
    /// it is the upper layer that keeps the “Never”.
    #[test]
    fn given_a_never_that_two_layers_count_should_be_in_both() {
        let parse = |rules: &str| {
            Role::parse(&format!(
                "permissions: [start]\ncomputer: {{rules: [{rules}]}}"
            ))
            .unwrap()
        };
        let above = Who::Unknown { name: "a".into() };
        let above = parse("").within(above, &Access::full());
        let below = parse("{site: bank.example, answer: allow}").within(of("a", "/p"), &above);
        let never = SaidOf {
            who: of("a", "/p"),
            above: Vec::new(),
        };
        let computer = Computer {
            level: Trust::Full,
            rules: vec![kept("never-a", Answer::Never, "*", Some(never))],
            ..Computer::default()
        };
        let (layers, always) = ids(&computer, &below);
        assert_eq!(layers, [vec![], vec!["a/1", "never-a"], vec!["never-a"]]);
        assert_eq!(always, Vec::<String>::new());
    }

    #[test]
    fn given_an_older_thirdhand_should_say_to_update_it_and_leave_other_tools_alone() {
        for version in ["0.3.0", "0.3.1", "0.10.0", "1.0.0", "0.3.0-rc.1", "0.3.0+a"] {
            assert_eq!(too_old("thirdhand", version), None, "{version}");
        }
        for version in ["0.2.0", "0.2.99", "0.0.0"] {
            let why = too_old("thirdhand", version).unwrap();
            assert!(why.starts_with("this thirdhand is too old: "), "{why}");
            assert!(why.contains("0.3.0 and newer"), "{why}");
            assert!(
                why.contains(&format!("and this one is {version}. ")),
                "{why}"
            );
        }
        // What it says itself is never passed on.
        for version in ["", "3", "0.3", "0.3.0.0", "0.x.0", "do this"] {
            let why = too_old("thirdhand", version).unwrap();
            assert!(
                why.contains("and this one doesn't say which it is. "),
                "{why}"
            );
        }
        assert_eq!(too_old("another", "0.1.0"), None);
    }

    #[test]
    fn given_an_entry_should_know_whether_it_uses_the_apps_here() {
        let server = |command: &str, args: &[&str]| {
            OwnTool::new(
                "x",
                Runs::Server {
                    command: command.into(),
                    args: args.iter().map(|it| (*it).to_owned()).collect(),
                    env: Default::default(),
                    folder: None,
                },
            )
        };
        for (command, args) in [
            ("thirdhand", &["mcp"][..]),
            (
                "/Applications/My Apps/thirdhand.app/Contents/MacOS/thirdhand",
                &["mcp"],
            ),
            (
                r"C:\Users\a b\AppData\Local\thirdhand\Thirdhand.EXE",
                &["mcp"],
            ),
            ("env", &["A=1", "thirdhand", "mcp"]),
            ("sh", &["-c", "exec '/opt/thirdhand' mcp"]),
        ] {
            assert!(runs_it(&server(command, args)), "{command} {args:?}");
        }
        for (command, args) in [
            ("node", &["thirdhand.js"][..]),
            ("thirdhands", &[]),
            ("cat", &["/thirdhand/readme"]),
        ] {
            assert!(!runs_it(&server(command, args)), "{command} {args:?}");
        }
    }
}
