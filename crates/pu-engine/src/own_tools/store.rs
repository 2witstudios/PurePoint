//! What is kept of the person's tools: four files in a private folder of
//! this daemon's, changed only here.
//!
//! - `tools.json`: the entries, without a secret.
//! - `secrets.json`: their secrets and sign-ins.
//! - `offers.json`: what each server had when it was last asked, so a chat
//!   opens without starting any. It can always be asked again.
//! - `computer.json`: how much agents may do with the apps here, and what the
//!   person said of single steps, apps and websites.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use pu_core::private_fs::{create_private_dir, write_private_file};
use pu_core::protocol::own_tools::{Secrets, digest, fill, key};
use pu_core::protocol::{AddedBy, FetchedFrom, NeverAskSince, OwnTool, Runs, Secret};
use pu_core::roles::{Access, Answer, KeptRule, Lowered, Rule, SaidOf, Trust, Who};
use rmcp::transport::auth::StoredCredentials;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::computer;

/// The most entries kept.
const MOST: usize = 200;
/// The most rules kept for the apps here.
const MOST_RULES: usize = 1000;
/// The longest a secret may be, in bytes.
pub(super) const LONGEST_SECRET: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    pub tool: OwnTool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<AddedBy>,
    pub added_at: i64,
    /// Its secrets that are fetched each time it starts. Only the person ever
    /// says from where.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fetched: Fetched,
}

/// Where each secret that isn't kept is fetched from.
pub(super) type Fetched = BTreeMap<String, FetchedFrom>;

/// The secrets of one entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Hidden {
    #[serde(default, skip_serializing_if = "Secrets::is_empty")]
    values: Secrets,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sign_in: Option<SignedIn>,
}

/// A sign-in, and what it is good for: nothing else is ever given it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SignedIn {
    /// Tells it from the entry's earlier and later ones.
    pub id: String,
    /// [`place`] of the server the person signed in to.
    pub place: String,
    pub credentials: StoredCredentials,
}

/// Names the address that `tool` has with `secrets`, which may be in it.
pub(super) fn place(tool: &OwnTool, secrets: &Secrets) -> Option<String> {
    let Runs::Web { url, .. } = &tool.runs else {
        return None;
    };
    Some(digest(fill(url, secrets).ok()?.trim_end_matches('/')))
}

/// What a server had, and how it was spoken to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Offer {
    /// What was run then: of anything else this says nothing.
    pub of: Runs,
    /// It speaks only versions from before 2026-07-28.
    #[serde(default)]
    pub old: bool,
    /// It says that it uses the apps here.
    #[serde(default)]
    pub computer: bool,
    pub tools: Vec<Value>,
}

fn is_zero(times: &u64) -> bool {
    *times == 0
}

/// What agents may do with the apps here.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Computer {
    /// The most that any agent gets.
    pub level: Trust,
    /// The person said yes to whatever a tool here asks them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never_ask: bool,
    /// Since when, and from where, while it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub never_ask_since: Option<NeverAskSince>,
    /// Oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<KeptRule>,
    /// What agents that were started before are held to of their roles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lowered: Vec<Lowered>,
    /// How often the person lowered a role here.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lowerings: u64,
    /// Roles that agents approved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<RoleApproval>,
}

/// That an agent approved a role, for a person who chose never to be asked.
/// It counts for as long as `digest` is what is approved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RoleApproval {
    /// Whose role it is: a project's, or with nothing this machine's.
    pub root: String,
    pub name: String,
    pub digest: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// Unix seconds.
    pub at: i64,
    /// The level that the person approved last, whatever agents did since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_of_person: Option<Trust>,
}

impl Computer {
    /// The most that whoever has `access` may do with the apps here by now.
    pub fn allows(&self, access: &Access) -> Trust {
        self.level.min(access.held(&self.lowered).computer())
    }

    /// An ID that no rule here has.
    fn free_id(&self) -> String {
        loop {
            let id = pu_core::id::rule_id();
            if !self.rules.iter().any(|kept| kept.id == id) {
                return id;
            }
        }
    }

    /// Give each rule an ID of its own, if the file was edited so that two
    /// have one: whoever reads an ID has to know which rule it is. Whether
    /// any had to have another.
    fn name_apart(&mut self) -> bool {
        let mut seen = BTreeSet::new();
        let mut changed = false;
        for at in 0..self.rules.len() {
            // One with a `/` is that of a role's rule.
            let id = &self.rules[at].id;
            if id.contains('/') || !seen.insert(id.clone()) {
                let id = self.free_id();
                seen.insert(id.clone());
                self.rules[at].id = id;
                changed = true;
            }
        }
        changed
    }
}

const COMPUTER: &str = "computer.json";
/// That there was one: without it, agents may do nothing with the apps until
/// the person says so, as if they had never chosen before.
const COMPUTER_KEPT: &str = "computer-kept.json";

/// By [`key`], in every map here.
#[derive(Debug)]
pub(super) struct Store {
    /// `None` keeps it all in memory (tests without a daemon).
    dir: Option<PathBuf>,
    kept: BTreeMap<String, Kept>,
    hidden: BTreeMap<String, Hidden>,
    offers: BTreeMap<String, Offer>,
    computer: Computer,
    /// How many requests under way have each rule that counts down, by its ID.
    lent: BTreeMap<String, u32>,
    /// Goes up when agents may do less with the apps here than before.
    tightened: u64,
}

fn read<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    Ok(read_if_there(path)?.unwrap_or_default())
}

fn read_if_there<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            // Its message can quote a value.
            let at = format!("line {}, column {}", error.line(), error.column());
            io::Error::other(format!("{} can't be read ({at})", path.display()))
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Store {
    pub fn in_memory() -> Self {
        Self {
            dir: None,
            kept: BTreeMap::new(),
            hidden: BTreeMap::new(),
            offers: BTreeMap::new(),
            computer: Computer::default(),
            lent: BTreeMap::new(),
            tightened: 0,
        }
    }

    pub fn open(dir: PathBuf) -> io::Result<Self> {
        let or_without = |error| {
            io::Error::other(format!(
                "{error}. Mend that file, or move it away to start without it"
            ))
        };
        let kept: Vec<Kept> = read(&dir.join("tools.json")).map_err(or_without)?;
        let hidden = read(&dir.join("secrets.json")).map_err(or_without)?;
        // Only ever a copy of what the servers say.
        let offers = read(&dir.join("offers.json")).unwrap_or_default();
        let computer: Option<Computer> = read_if_there(&dir.join(COMPUTER)).map_err(|error| {
            io::Error::other(format!(
                "{error}. Mend that file: it says what agents may do with the apps here"
            ))
        })?;
        let is_there = computer.is_some();
        // The person's limits are gone with a file that was here.
        let was_there = dir.join(COMPUTER_KEPT).exists();
        let mut computer = computer.unwrap_or_default();
        if !is_there && was_there {
            // How often a role was lowered went with it, and agents that run
            // since then know their number: the next has to be a later one.
            computer.lowerings = Utc::now().timestamp().unsigned_abs();
        }
        // The last time of these was lent when the daemon ended.
        computer.rules.retain(|kept| kept.rule.times != Some(0));
        let same_id = computer.name_apart();
        let kept = kept.into_iter().map(|kept| (key(kept.name()), kept));
        let mut store = Self {
            kept: kept.collect(),
            hidden,
            offers,
            computer,
            lent: BTreeMap::new(),
            tightened: 0,
            dir: Some(dir),
        };
        store.drop_replaced();
        if !is_there {
            // Nobody has chosen yet. Where agents use the apps already, they
            // go on, and ask. Kept at once: a tool that comes later is no
            // reason to switch it on.
            let had = store.all().any(|kept| computer::runs_it(&kept.tool));
            let asks = had && !was_there;
            store.set_computer(if asks { Trust::Ask } else { Trust::Off })?;
        } else if same_id {
            store.change_computer(store.computer.clone(), false)?;
        }
        if !was_there {
            store.write(COMPUTER_KEPT, &true)?;
        }
        Ok(store)
    }

    /// Values whose place a command took are gone, also where this ended before
    /// they were ([`Self::save`]).
    fn drop_replaced(&mut self) {
        let mut hidden = self.hidden.clone();
        let mut left = false;
        for kept in self.kept.values() {
            if let Some(it) = hidden.get_mut(&key(kept.name())) {
                let had = it.values.len();
                it.values.retain(|name, _| !kept.fetched.contains_key(name));
                left |= it.values.len() != had;
            }
        }
        if left && let Err(error) = self.write_hidden(hidden) {
            tracing::warn!(%error, "a value that a command replaced is still kept");
        }
    }

    /// What agents may do with the apps here.
    pub fn computer(&self) -> &Computer {
        &self.computer
    }

    /// Another number once agents may do less with the apps here.
    pub fn tightened(&self) -> u64 {
        self.tightened
    }

    /// Keep `computer`, with which agents may do less than before if it
    /// `tightens`.
    fn change_computer(&mut self, computer: Computer, tightens: bool) -> io::Result<()> {
        self.write(COMPUTER, &computer)?;
        self.computer = computer;
        self.tightened += u64::from(tightens);
        Ok(())
    }

    pub fn set_computer(&mut self, level: Trust) -> io::Result<()> {
        let computer = Computer {
            level,
            ..self.computer.clone()
        };
        self.change_computer(computer, level < self.computer.level)
    }

    /// Nothing under way ends with it: what was allowed until then was allowed
    /// once, and the next question is asked again.
    /// `device`: the member ID of the phone or tablet that asks for it, and
    /// what it is called.
    pub fn set_never_ask(&mut self, on: bool, device: Option<(String, String)>) -> io::Result<()> {
        let (device_id, device) = device.unzip();
        let now = || NeverAskSince {
            at: Utc::now().timestamp(),
            device,
            device_id,
        };
        // Turned on once more, it stays as it was.
        let since = self
            .computer
            .never_ask_since
            .clone()
            .or_else(|| Some(now()));
        let computer = Computer {
            never_ask: on,
            never_ask_since: since.filter(|_| on),
            ..self.computer.clone()
        };
        self.change_computer(computer, false)
    }

    /// Keep `approvals`, and none but these.
    pub fn set_approvals(&mut self, approvals: Vec<RoleApproval>) -> io::Result<()> {
        if approvals == self.computer.approvals {
            return Ok(());
        }
        let computer = Computer {
            approvals,
            ..self.computer.clone()
        };
        self.change_computer(computer, false)
    }

    /// Hold every agent that has the role of `who` by now to `level`. It isn't
    /// less for any other, so nothing of theirs ends.
    pub fn lower_role(&mut self, who: Who, level: Trust) -> io::Result<()> {
        let mut computer = self.computer.clone();
        computer.lowerings += 1;
        // What is as strict and counts for more agents says it all.
        computer
            .lowered
            .retain(|it| it.who != who || it.level < level);
        computer.lowered.push(Lowered {
            who,
            level,
            nth: computer.lowerings,
        });
        self.change_computer(computer, false)
    }

    /// Keep `rule`, for every agent here or, answered on a card, for one role.
    /// For every agent there is one rule for one thing: the last.
    pub fn add_rule(&mut self, rule: Rule, said_of: Option<SaidOf>) -> io::Result<()> {
        rule.check().map_err(io::Error::other)?;
        let mut computer = self.computer.clone();
        let now = Utc::now();
        computer
            .rules
            .retain(|kept| !kept.rule.has_ended(now) || self.lent.contains_key(&kept.id));
        let same = |kept: &KeptRule| {
            kept.said_of == said_of
                && (kept.said_of.is_none() || kept.rule.answer == rule.answer)
                && kept.rule.about.is_same(&rule.about)
        };
        let before = computer.rules.iter().position(same);
        let before = before.map(|at| computer.rules.remove(at));
        // Those that a terminal can make leave room for what is said on a card.
        let kind = |kept: &&KeptRule| kept.said_of.is_none() == said_of.is_none();
        if computer.rules.iter().filter(kind).count() >= MOST_RULES {
            return Err(io::Error::other(format!(
                "there are {MOST_RULES} rules already: take some back with `pu computer remove`"
            )));
        }
        let was_allowed = before.is_some_and(|kept| kept.rule.answer == Answer::Allow);
        // On a card it was said of a call that goes on, and hears of it.
        let tightens = said_of.is_none() && (rule.answer != Answer::Allow || was_allowed);
        let id = computer.free_id();
        computer.rules.push(KeptRule { id, rule, said_of });
        self.change_computer(computer, tightens)
    }

    /// Take out the rules whose time is over by `now`, so that none counts
    /// again when the clock is set back.
    pub fn end_rules(&mut self, now: DateTime<Utc>) {
        let is_over = |it: &KeptRule| {
            it.rule.until.is_some_and(|until| until <= now) && !self.lent.contains_key(&it.id)
        };
        if !self.computer.rules.iter().any(is_over) {
            return;
        }
        let mut computer = self.computer.clone();
        computer.rules.retain(|kept| !is_over(kept));
        if let Err(error) = self.write(COMPUTER, &computer) {
            tracing::warn!(%error, "could not take out a rule whose time is over");
        }
        self.computer = computer;
    }

    /// Whether there was one called `id`.
    pub fn remove_rule(&mut self, id: &str) -> io::Result<bool> {
        let mut computer = self.computer.clone();
        let mut gone = computer.rules.extract_if(.., |kept| kept.id == id);
        let Some(rule) = gone.next() else {
            return Ok(false);
        };
        drop(gone);
        let tightens = rule.rule.answer == Answer::Allow;
        self.change_computer(computer, tightens)?;
        Ok(true)
    }

    /// Take one time off each of the rules `ids`, for a request that is about
    /// to be sent them. [`Self::settle`] says what came of it.
    pub fn lend(&mut self, ids: &[String]) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut computer = self.computer.clone();
        for kept in computer.rules.iter_mut().filter(|it| ids.contains(&it.id)) {
            kept.rule.times = kept.rule.times.map(|times| times.saturating_sub(1));
        }
        self.change_computer(computer, false)?;
        for id in ids {
            *self.lent.entry(id.clone()).or_default() += 1;
        }
        Ok(())
    }

    /// A request that was lent these rules used each so often.
    pub fn settle(&mut self, used: &[(u32, String)]) -> io::Result<()> {
        let mut computer = self.computer.clone();
        for (used, id) in used {
            if let Some(lent) = self.lent.get_mut(id) {
                *lent -= 1;
                if *lent == 0 {
                    self.lent.remove(id);
                }
            }
            // The person may have taken it back.
            let mut rules = computer.rules.iter_mut();
            let Some(kept) = rules.find(|kept| kept.id == *id) else {
                continue;
            };
            let one = |times: u32| (times + 1).saturating_sub(*used);
            kept.rule.times = kept.rule.times.map(one);
        }
        let lent = &self.lent;
        let is_over = |it: &KeptRule| it.rule.times == Some(0) && !lent.contains_key(&it.id);
        computer.rules.retain(|kept| !is_over(kept));
        self.change_computer(computer, false)
    }

    /// Whether `tool` uses the apps here.
    pub fn uses_computer(&self, tool: &OwnTool) -> bool {
        computer::runs_it(tool) || self.offer(tool).is_some_and(|offer| offer.computer)
    }

    /// Whether each chat gets a process or connection of its own: of a tool that
    /// says it uses the apps, and of thirdhand before it was asked. An older
    /// thirdhand, which doesn't say so, is as any tool.
    pub fn asks_by_connection(&self, tool: &OwnTool) -> bool {
        match self.offer(tool) {
            Some(offer) => offer.computer,
            None => computer::runs_it(tool),
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Kept> {
        self.kept.values()
    }

    pub fn get(&self, name: &str) -> Option<&Kept> {
        self.kept.get(&key(name))
    }

    /// Every secret of `name` there is a value for.
    pub fn secrets(&self, name: &str) -> Secrets {
        let hidden = self.hidden.get(&key(name));
        hidden.map(|it| it.values.clone()).unwrap_or_default()
    }

    /// The secrets it uses that have none, and are fetched from nowhere.
    pub fn missing(&self, tool: &OwnTool) -> Vec<String> {
        let have = self.hidden.get(&key(&tool.name));
        let fetched = self.get(&tool.name).map(|it| &it.fetched);
        let has = |name: &String| {
            have.is_some_and(|it| it.values.contains_key(name))
                || fetched.is_some_and(|it| it.contains_key(name))
        };
        tool.uses().into_iter().filter(|it| !has(it)).collect()
    }

    /// The same and where its others are fetched from, unless the entry is
    /// something else than `tool` by now: what `tool` runs then has no claim to
    /// them.
    pub fn secrets_for(&self, tool: &OwnTool) -> Option<(Secrets, Fetched)> {
        let kept = self.get(&tool.name)?;
        (kept.tool.runs == tool.runs).then(|| (self.secrets(&tool.name), kept.fetched.clone()))
    }

    /// The first secret that `tool`, in place of `change`, takes along to
    /// something else than its value or its command was given for, unless
    /// there is a new value among `given`. Any change of what runs could send
    /// it anywhere: a folder, another variable or a part of the address will
    /// do. (A sign-in is only ever good for its own address.)
    pub fn takes_along(&self, tool: &OwnTool, given: &Secrets, change: &str) -> Option<String> {
        let before = self.get(change)?;
        if before.tool.runs == tool.runs && given.is_empty() {
            return None;
        }
        let had = self.secrets(change);
        let has = |name: &String| had.contains_key(name) || before.fetched.contains_key(name);
        let mut uses = tool.uses().into_iter();
        uses.find(|name| has(name) && !given.contains_key(name))
    }

    /// Fetch `secret` of `name` from `from`, or no longer. Whether it was: not
    /// for what runs anything but `runs`.
    pub fn set_fetched(
        &mut self,
        name: &str,
        runs: &Runs,
        secret: &str,
        from: Option<FetchedFrom>,
    ) -> io::Result<bool> {
        let Some(kept) = self.get(name).filter(|kept| kept.tool.runs == *runs) else {
            return Ok(false);
        };
        let mut kept = kept.clone();
        match from {
            Some(from) => kept.fetched.insert(secret.to_owned(), from),
            None => kept.fetched.remove(secret),
        };
        self.save(kept, Secrets::new(), Some(name))?;
        Ok(true)
    }

    /// The address of `name` as it is now.
    pub fn place(&self, name: &str) -> Option<String> {
        place(&self.get(name)?.tool, &self.secrets(name))
    }

    pub fn sign_in(&self, name: &str) -> Option<&SignedIn> {
        self.hidden.get(&key(name))?.sign_in.as_ref()
    }

    pub fn set_sign_in(&mut self, name: &str, it: Option<SignedIn>) -> io::Result<()> {
        let mut hidden = self.hidden.clone();
        hidden.entry(key(name)).or_default().sign_in = it;
        self.write_hidden(hidden)
    }

    /// What it had, if that was this same entry.
    pub fn offer(&self, tool: &OwnTool) -> Option<&Offer> {
        let offer = self.offers.get(&key(&tool.name))?;
        (offer.of == tool.runs).then_some(offer)
    }

    /// Whether that is something else than was known.
    pub fn set_offer(&mut self, name: &str, offer: Offer) -> bool {
        let still = self
            .get(name)
            .is_some_and(|kept| kept.tool.runs == offer.of);
        if !still || self.offers.get(&key(name)) == Some(&offer) {
            return false;
        }
        self.offers.insert(key(name), offer);
        self.write_offers();
        true
    }

    /// Keep `kept`, in place of `change`.
    pub fn save(
        &mut self,
        mut kept: Kept,
        secrets: Secrets,
        change: Option<&str>,
    ) -> io::Result<()> {
        let (new, old) = (key(kept.name()), change.map(key));
        if !self.kept.contains_key(&new) && old.is_none() && self.kept.len() >= MOST {
            return Err(io::Error::other(format!("there are {MOST} tools already")));
        }
        if let Some((name, _)) = secrets.iter().find(|(_, it)| {
            it.expose().len() > LONGEST_SECRET || it.expose().contains(['\0', '\r', '\n'])
        }) {
            return Err(io::Error::other(format!(
                "the value of `{name}` is too long, or has a line break"
            )));
        }
        let before = old.as_ref().and_then(|old| self.hidden.get(old));
        let mut now = before.cloned().unwrap_or_default();
        // A value takes the place of a command, and a command of a value.
        now.values
            .retain(|name, _| !kept.fetched.contains_key(name));
        let tool = &kept.tool;
        kept.fetched
            .retain(|name, _| tool.may_fetch(name) && !secrets.contains_key(name));
        let had = |name: &String| before.is_some_and(|it| it.values.contains_key(name));
        let replaces = kept.fetched.keys().any(had);
        now.values.extend(secrets);
        let uses: BTreeSet<String> = kept.tool.uses();
        now.values.retain(|name, _| uses.contains(name));
        let place = place(&kept.tool, &now.values);
        now.sign_in = now.sign_in.filter(|it| Some(&it.place) == place.as_ref());

        let (mut all, mut hidden) = (self.kept.clone(), self.hidden.clone());
        if let Some(old) = &old {
            all.remove(old);
            hidden.remove(old);
        }
        all.insert(new.clone(), kept);
        hidden.insert(new, now);
        if replaces {
            // The command first: the value it replaces may be the only copy
            // that the person has.
            let was = (self.kept.clone(), self.hidden.clone());
            // Either can fail once its file is the new one already. So what was
            // is written again, the value before its command goes.
            let done = match self.write_kept(all) {
                Ok(()) => self
                    .write_hidden(hidden)
                    .map_err(|why| (why, self.put_back(was.1))),
                Err(why) => Err((why, Ok(()))),
            };
            return done.map_err(|(why, value)| {
                if let Err(error) = value.and_then(|()| self.write_kept(was.0)) {
                    tracing::warn!(%error, "a command is kept for a value that it was to replace");
                }
                why
            });
        }
        // The secrets first: an entry never waits for its own.
        self.write_hidden(hidden)?;
        self.write_kept(all)
    }

    /// Whether `secrets.json` has what `was` there, once it is written again if
    /// it can be.
    fn put_back(&mut self, was: BTreeMap<String, Hidden>) -> io::Result<()> {
        let Err(error) = self.write_hidden(was) else {
            return Ok(());
        };
        let Some(dir) = &self.dir else { return Ok(()) };
        let there: Value = read(&dir.join("secrets.json"))?;
        match there == serde_json::to_value(&self.hidden)? {
            true => Ok(()),
            false => Err(error),
        }
    }

    pub fn remove(&mut self, name: &str) -> io::Result<()> {
        let (mut all, mut hidden) = (self.kept.clone(), self.hidden.clone());
        all.remove(&key(name));
        hidden.remove(&key(name));
        self.write_kept(all)?;
        self.write_hidden(hidden)?;
        if self.offers.remove(&key(name)).is_some() {
            self.write_offers();
        }
        Ok(())
    }

    fn write_kept(&mut self, kept: BTreeMap<String, Kept>) -> io::Result<()> {
        self.write("tools.json", &kept.values().collect::<Vec<_>>())?;
        self.kept = kept;
        Ok(())
    }

    fn write_hidden(&mut self, mut hidden: BTreeMap<String, Hidden>) -> io::Result<()> {
        hidden.retain(|_, it| !it.values.is_empty() || it.sign_in.is_some());
        self.write("secrets.json", &hidden)?;
        self.hidden = hidden;
        Ok(())
    }

    fn write_offers(&self) {
        if let Err(error) = self.write("offers.json", &self.offers) {
            tracing::warn!(%error, "could not keep what the person's tools offer");
        }
    }

    fn write(&self, name: &str, what: &impl Serialize) -> io::Result<()> {
        let Some(dir) = &self.dir else { return Ok(()) };
        create_private_dir(dir)?;
        #[cfg(test)]
        fails(name, false)?;
        write_private_file(&dir.join(name), &serde_json::to_vec_pretty(what)?)?;
        #[cfg(test)]
        fails(name, true)?;
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    /// The files whose next writes say that they failed, and whether they are
    /// done by then, as when the folder can't be synced.
    static FAILS: std::cell::RefCell<std::collections::VecDeque<(&'static str, bool)>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

#[cfg(test)]
fn fails(name: &str, is_done: bool) -> io::Result<()> {
    FAILS.with_borrow_mut(|all| match all.pop_front_if(|it| *it == (name, is_done)) {
        Some(_) => Err(io::Error::other("it isn't sure to stay")),
        None => Ok(()),
    })
}

impl Kept {
    pub fn new(tool: OwnTool, added_by: Option<AddedBy>, added_at: i64) -> Self {
        Self {
            tool,
            added_by,
            added_at,
            fetched: Fetched::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.tool.name
    }
}

/// `text` without any of `secrets`, for what people and agents read.
pub(super) fn without(secrets: &Secrets, text: &str) -> String {
    Blank::of(secrets).text(text)
}

/// Whether `value` only says where something is: a folder or file here, or an
/// address with nothing in it but the host. Agents need those in answers.
fn is_a_place(value: &str) -> bool {
    let path = Path::new(value);
    let host_alone = |url: reqwest::Url| {
        let origin = url.origin().ascii_serialization();
        matches!(url.scheme(), "http" | "https") && url.as_str().trim_end_matches('/') == origin
    };
    path.is_absolute() && path.exists() || reqwest::Url::parse(value).is_ok_and(host_alone)
}

/// The variables that hold a plain setting, by their whole names. Every other
/// value is taken for a secret, whatever its name sounds like.
const SETTINGS: [&str; 14] = [
    "AWS_DEFAULT_REGION",
    "AWS_REGION",
    "ENVIRONMENT",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LOCALE",
    "LOG_LEVEL",
    "NODE_ENV",
    "PYTHONIOENCODING",
    "REGION",
    "RUST_LOG",
    "TIMEZONE",
    "TZ",
];

/// Whether `value` is a plain setting, such as a region, by both its name and
/// how it looks: a few words, and one or two short numbers at most. An agent
/// that can't read it is stuck.
fn is_a_setting(name: &str, value: &str) -> bool {
    let has_digit = |part: &&str| part.bytes().any(|it| it.is_ascii_digit());
    let parts: Vec<_> = value.split(['-', '_', '.', ':', '/']).collect();
    SETTINGS.contains(&name)
        && value.len() <= 32
        && parts.iter().copied().filter(|it| has_digit(it)).count() <= 2
        && parts.iter().all(|part| {
            let letters = part.bytes().all(|it| it.is_ascii_alphabetic());
            let mixed = part.bytes().all(|it| it.is_ascii_alphanumeric());
            letters && part.len() <= 16 || mixed && part.len() <= 5
        })
}

/// Takes secrets out of what people and agents read, and says there which
/// saved value it was. Longest first: one can be part of another.
#[derive(Debug, Default)]
pub(super) struct Blank(Vec<(Secret, String)>);

/// Which ends of a text were cut off before anything could be taken out of it.
#[derive(Clone, Copy, Default)]
pub(super) struct Lacks {
    pub start: bool,
    pub end: bool,
}

/// Where something of a [`Blank`] is in a text.
struct Place<'a> {
    start: usize,
    end: usize,
    /// What to say there. Of a piece at a cut, nothing.
    says: Option<&'a str>,
}

impl Blank {
    pub fn of(secrets: &Secrets) -> Self {
        let mut every = BTreeMap::new();
        for (name, value) in secrets {
            let value = value.expose();
            // One this short is in any text.
            if value.len() < 6 || is_a_place(value) || is_a_setting(name, value) {
                continue;
            }
            let mut all = BTreeSet::new();
            // A server may say only the key of a whole header.
            let scheme = value.split_once(' ').filter(|(scheme, _)| {
                ["basic", "bearer", "token"].contains(&scheme.to_ascii_lowercase().as_str())
            });
            let key = scheme.map(|(_, key)| key.trim());
            for value in std::iter::once(value).chain(key) {
                all.insert(value.to_owned());
                // As it is written in an address.
                if let Ok(url) = reqwest::Url::parse_with_params("http://x/", [("x", value)]) {
                    let written = url.query().and_then(|it| it.strip_prefix("x="));
                    all.extend(written.map(String::from));
                }
                if let Ok(url) = reqwest::Url::parse(&format!("http://x/?{value}")) {
                    all.extend(url.query().map(String::from));
                }
                // As it is written in JSON, which a text can be.
                let json = Value::from(value).to_string();
                all.insert(json[1..json.len() - 1].to_owned());
            }
            for it in all.into_iter().filter(|it| it.len() >= 6) {
                every
                    .entry(it)
                    .or_insert_with(|| format!("[saved value of {name}, not shown]"));
            }
        }
        let mut all: Vec<_> = every.into_iter().collect();
        all.sort_by_key(|(it, _)| std::cmp::Reverse(it.len()));
        let secret = |(it, says): (String, String)| (Secret::new(it), says);
        Self(all.into_iter().map(secret).collect())
    }

    /// `text` without them, also where only terminal codes or hidden characters
    /// keep one apart: those are taken out later, and it would be whole again.
    pub fn text(&self, text: &str) -> String {
        self.part(text, Lacks::default())
    }

    /// The same of `text` that may lack its end.
    pub fn start_of(&self, text: &str) -> String {
        let lacks = Lacks {
            start: false,
            end: true,
        };
        self.part(text, lacks)
    }

    /// One line of it for a person, cut only once they are out.
    pub fn line(&self, text: &str, most: usize) -> String {
        let line = super::clean::line(&self.text(text), usize::MAX);
        super::clean::line(&self.text(&line), most)
    }

    /// The same of `text` that may lack an end, and with it part of one of them.
    /// Every place is known before anything is taken out: one can be part of
    /// another or run into it, and no cut may leave a piece of one.
    pub fn part(&self, text: &str, lacks: Lacks) -> String {
        if self.0.is_empty() {
            return text.to_owned();
        }
        // Half a character is none.
        let half = |is_cut: bool| move |c: char| is_cut && c == '\u{fffd}';
        let text = text.trim_start_matches(half(lacks.start));
        let text = text.trim_end_matches(half(lacks.end));
        let mut all = self.places(text, lacks);
        if text.chars().any(super::clean::hidden) {
            // As a reader sees it, and where that is in `text`.
            let mut clean = String::with_capacity(text.len());
            let mut at = Vec::with_capacity(text.len() + 1);
            let mut end = 0;
            for (from, c) in super::clean::shown(text) {
                clean.push(c);
                at.extend((0..c.len_utf8()).map(|n| from + n));
                end = from + c.len_utf8();
            }
            let places = self.places(&clean, lacks).into_iter();
            all.extend(places.filter(|it| it.end > it.start).map(|it| Place {
                start: if it.start == 0 { 0 } else { at[it.start] },
                end: if it.end == clean.len() {
                    end
                } else {
                    at[it.end - 1] + 1
                },
                ..it
            }));
        }
        if all.is_empty() {
            return text.to_owned();
        }
        all.sort_by_key(|it| (it.start, std::cmp::Reverse(it.end)));
        let mut told = String::with_capacity(text.len());
        let (mut from, mut all) = (0, all.into_iter().peekable());
        while let Some(mut one) = all.next() {
            while let Some(more) = all.next_if(|more| more.start < one.end) {
                one.end = one.end.max(more.end);
                one.says = one.says.and(more.says).and(one.says);
            }
            told.push_str(&text[from..one.start]);
            told.push_str(one.says.unwrap_or_default());
            from = one.end;
        }
        told.push_str(&text[from..]);
        told
    }

    /// Where they are in `text`, and where a piece of one can be at the end
    /// that it `lacks`.
    fn places(&self, text: &str, lacks: Lacks) -> Vec<Place<'_>> {
        let mut all = Vec::new();
        for (it, says) in &self.0 {
            let it = it.expose();
            all.extend(runs_of(it, text).into_iter().map(|(start, end)| Place {
                start,
                end,
                says: Some(says),
            }));
        }
        // One without a line break can't go on after the first one here.
        let line = text.find('\n').unwrap_or(text.len());
        let cut = self.0.iter().filter(|_| lacks.start);
        let cut = cut.map(|(it, _)| match it.expose() {
            it if it.contains('\n') => it.len(),
            it => it.len().min(line),
        });
        let first = cut.max().map(|upto| 0..text.ceil_char_boundary(upto));
        let begun = self.0.iter().filter(|_| lacks.end);
        let begun = begun.map(|(it, _)| begun_in(it.expose(), text)).max();
        let last = begun.filter(|it| *it > 0);
        let last = last.map(|it| text.len() - it..text.len());
        all.extend(first.into_iter().chain(last).map(|it| Place {
            start: it.start,
            end: it.end,
            says: None,
        }));
        all
    }

    /// Every string in `value`, and every name of a field.
    pub fn value(&self, value: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        match value {
            Value::String(said) => *said = self.text(said),
            Value::Array(items) => items.iter_mut().for_each(|it| self.value(it)),
            Value::Object(fields) => {
                fields.values_mut().for_each(|it| self.value(it));
                let told = |name: &str| match super::clean::is_of_protocol(name) {
                    true => name.to_owned(),
                    false => self.text(name),
                };
                if fields.keys().all(|name| told(name) == *name) {
                    return;
                }
                let mut all = serde_json::Map::new();
                for (name, it) in std::mem::take(fields) {
                    let told = told(&name);
                    let (mut name, mut n) = (told.clone(), 1);
                    // Two of them can be told as the same.
                    while all.contains_key(&name) {
                        n += 1;
                        name = format!("{told} ({n})");
                    }
                    all.insert(name, it);
                }
                *fields = all;
            }
            _ => {}
        }
    }

    /// The same for what is no JSON yet; `None` if it is nothing without them.
    pub fn said<T: Serialize + DeserializeOwned>(&self, said: T) -> Option<T> {
        if self.0.is_empty() {
            return Some(said);
        }
        let mut value = serde_json::to_value(said).ok()?;
        self.value(&mut value);
        serde_json::from_value(value).ok()
    }
}

/// How much of `it` is there after each byte of `text`: that many bytes up to
/// there are its beginning, and no more are. Each byte is looked at a few times
/// at most, however `it` repeats itself (Knuth, Morris and Pratt).
fn there_after<'a>(it: &'a [u8], text: &'a [u8]) -> impl Iterator<Item = usize> + use<'a> {
    let follow = |again: &[usize], mut same: usize, byte: u8| {
        while same > 0 && it.get(same) != Some(&byte) {
            same = again[same - 1];
        }
        same + usize::from(it.get(same) == Some(&byte))
    };
    // For each beginning of `it`, how much of its end begins `it` again.
    let mut again = vec![0; it.len()];
    for at in 1..it.len() {
        again[at] = follow(&again, again[at - 1], it[at]);
    }
    text.iter().scan(0, move |same, byte| {
        *same = follow(&again, *same, *byte);
        Some(*same)
    })
}

/// How much of the beginning of `it` is at the end of `text`.
fn begun_in(it: &str, text: &str) -> usize {
    let (it, text) = (it.as_bytes(), text.as_bytes());
    let end = &text[text.len().saturating_sub(it.len())..];
    there_after(it, end).last().unwrap_or(0)
}

/// From where to where `it` is in `text`, also where one begins before another
/// ends: those are one run.
fn runs_of(it: &str, text: &str) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    // Most texts have none, and this is the quickest way to know.
    let Some(first) = text.find(it) else {
        return runs;
    };
    let there = there_after(it.as_bytes(), &text.as_bytes()[first..]);
    for (at, _) in there.enumerate().filter(|(_, same)| *same == it.len()) {
        let end = first + at + 1;
        let start = end - it.len();
        match runs.last_mut() {
            Some(last) if start < last.1 => last.1 = end,
            _ => runs.push((start, end)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_secret_that_repeats_itself_should_find_every_place_at_once() {
        for (it, text, runs) in [
            ("aaaaaa", "aaaaa", vec![]),
            ("aaaaaa", "aaaaaaaa b aaaaaa", vec![(0, 8), (11, 17)]),
            ("ababab", "xababababab", vec![(1, 11)]),
            ("ababab", "abababababab", vec![(0, 12)]),
            // One after another, and none runs into the next.
            ("abcabd", "abcabdabcabcabd", vec![(0, 6), (9, 15)]),
            ("äöäöä", "ä äöäöäöä", vec![(3, 17)]),
        ] {
            assert_eq!(runs_of(it, text), runs, "{it} in {text}");
        }
        for (it, text, begun) in [
            ("aaaaab", "aaaa", 4),
            ("aaaaab", "c aaaaaaaaa", 5),
            ("aaaaab", "aaaaac", 0),
            ("abcabd", "x abcab", 5),
            ("abcabd", "abcabc", 3),
            ("abcabd", "abcabd", 6),
            ("abcabd", "", 0),
        ] {
            assert_eq!(begun_in(it, text), begun, "{it} at the end of {text}");
        }
        // Compared at each place, this would take minutes.
        let secrets = Secrets::from([("K".to_owned(), Secret::new("a".repeat(100_000)))]);
        let begun = std::time::Instant::now();
        let told = Blank::of(&secrets).text(&"a".repeat(4_000_000));
        assert_eq!(told, "[saved value of K, not shown]");
        let nearly = format!("{}c", "a".repeat(1_000_000));
        let secret = Secret::new(format!("{}b", &nearly[1..nearly.len() - 1]));
        let blank = Blank::of(&[("K".to_owned(), secret)].into());
        assert_eq!(blank.start_of(&nearly), nearly);
        let took = begun.elapsed();
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn given_a_value_that_is_only_a_place_should_leave_it_in_answers() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().display().to_string();
        let shown = |value: &str| {
            let secrets = Secrets::from([("K".to_owned(), Secret::new(value))]);
            Blank::of(&secrets).text(value) == value
        };
        for place in [&here, "https://github.com", "https://mcp.example.com:8443/"] {
            assert!(shown(place), "{place}");
        }
        for secret in [
            "/wJalrXUtnFEMI/K7MDENG",
            "https://hooks.example.com/T0/B0/abc",
            "https://me:pass@example.com",
            "https://example.com?key=abc",
            "sesame-open",
        ] {
            assert!(!shown(secret), "{secret}");
        }
    }

    #[test]
    fn given_a_plain_setting_should_leave_it_and_never_what_could_be_a_secret() {
        let shown = |name: &str, value: &str| {
            let secrets = Secrets::from([(name.to_owned(), Secret::new(value))]);
            Blank::of(&secrets).text(value) == value
        };
        for (name, value) in [
            ("AWS_REGION", "eu-west-1"),
            ("NODE_ENV", "production"),
            ("LANG", "en_US.UTF-8"),
            ("TZ", "Europe/Amsterdam"),
            ("LOG_LEVEL", "warning"),
        ] {
            assert!(shown(name, value), "{name}");
        }
        for (name, value) in [
            // Another name, however much it sounds like one of a setting.
            ("K", "eu-west-1"),
            ("DB_PASSWD", "correct-horse-battery"),
            ("DB_PW", "changemeplease"),
            ("DATABASE_PASSPHRASE", "correct-horse-battery"),
            ("DB_CREDS", "changemeplease"),
            ("HOST_KEYS", "production"),
            ("PROJECT_APIKEY", "production"),
            ("PROJECT", "AB12C-DE34F-GH56I-JK78L"),
            // It doesn't look like one.
            ("REGION", "AB12C-DE34F-GH56I-JK78L"),
            ("AWS_REGION", "AKIAIOSFODNN7EXAMPLE"),
            ("LANG", "9f8e7d6c5b4a39281706"),
        ] {
            assert!(!shown(name, value), "{name} {value}");
        }
    }

    #[test]
    fn given_a_header_should_take_out_its_key_alone_too() {
        let header = Secret::new("Bearer sk-abc123def");
        let blank = Blank::of(&Secrets::from([("AUTH".to_owned(), header)]));
        for said in ["invalid token sk-abc123def", "got Bearer sk-abc123def"] {
            let told = blank.text(said);
            assert!(told.ends_with("[saved value of AUTH, not shown]"), "{told}");
        }
    }

    fn mailer(from: &[&str]) -> Kept {
        let runs = Runs::Program {
            command: "mail".into(),
            args: Vec::new(),
            env: ["KEY".to_owned()].into(),
        };
        let mut kept = Kept::new(OwnTool::new("mail", runs), None, 0);
        if !from.is_empty() {
            let run = from.iter().map(|it| (*it).to_owned()).collect();
            let from = FetchedFrom::Command { run };
            kept.fetched.insert("KEY".into(), from);
        }
        kept
    }

    #[test]
    fn given_a_command_that_cannot_be_kept_should_keep_the_value() {
        // That `secrets.json` can't be, the test after this one has.
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().to_owned()).unwrap();
        let typed = Secrets::from([("KEY".to_owned(), Secret::new("typed-in"))]);
        store.save(mailer(&[]), typed, None).unwrap();
        let (file, aside) = (dir.path().join("tools.json"), dir.path().join("aside"));
        std::fs::rename(&file, &aside).unwrap();
        std::fs::create_dir(&file).unwrap();
        std::fs::write(file.join("x"), "").unwrap();

        let saved = store.save(mailer(&["pass"]), Secrets::new(), Some("mail"));
        assert!(saved.is_err());
        std::fs::remove_dir_all(&file).unwrap();
        std::fs::rename(&aside, &file).unwrap();
        for store in [store, Store::open(dir.path().to_owned()).unwrap()] {
            assert!(store.kept["mail"].fetched.is_empty());
            let value = &store.hidden["mail"].values["KEY"];
            assert_eq!(value.expose(), "typed-in");
        }
    }

    #[test]
    fn given_an_end_between_both_files_should_keep_the_command_and_drop_the_value() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().to_owned()).unwrap();
        let typed = Secrets::from([("KEY".to_owned(), Secret::new("typed-in"))]);
        store.save(mailer(&[]), typed, None).unwrap();
        let file = dir.path().join("secrets.json");
        let before = std::fs::read(&file).unwrap();
        let fetched = store.save(mailer(&["pass"]), Secrets::new(), Some("mail"));
        fetched.unwrap();
        std::fs::write(&file, before).unwrap();

        let store = Store::open(dir.path().to_owned()).unwrap();
        assert_eq!(store.kept["mail"].fetched.len(), 1);
        assert!(!std::fs::read_to_string(&file).unwrap().contains("typed-in"));
    }

    #[test]
    fn given_a_secret_in_json_should_be_gone_wherever_a_reader_could_see_it() {
        let secrets = Secrets::from([
            ("K".to_owned(), Secret::new("a\"quoted\\key")),
            ("L".to_owned(), Secret::new("prefix")),
            ("M".to_owned(), Secret::new("prefix-and-more")),
            ("N".to_owned(), Secret::new("short")),
        ]);
        let blank = Blank::of(&secrets);
        let inner = serde_json::json!({"k": "a\"quoted\\key"}).to_string();
        let mut said = serde_json::json!({
            "deep": [{"text": inner}, "prefix-and-more", "short"],
            "picture": {"type": "image", "data": "prefix"},
        });
        blank.value(&mut said);
        assert_eq!(
            said["deep"][0]["text"],
            r#"{"k":"[saved value of K, not shown]"}"#
        );
        assert_eq!(said["deep"][1], "[saved value of M, not shown]");
        assert_eq!(said["deep"][2], "short");
        assert_eq!(said["picture"]["data"], "[saved value of L, not shown]");
    }

    #[test]
    fn given_a_secret_in_what_a_tool_names_itself_should_take_it_out_there_too() {
        let secrets = Secrets::from([
            ("K".to_owned(), Secret::new("sesame-open")),
            // As the protocol names its own.
            ("L".to_owned(), Secret::new("content")),
        ]);
        let mut said = serde_json::json!({
            "content": [
                {"type": "image", "data": "sesame-open"},
                {"type": "resource", "resource": {"uri": "x://y", "blob": "sesame-open"}},
            ],
            "structuredContent": {
                "blob": {"key": "sesame-open"},
                "shot": {"type": "image", "data": {"key": "sesame-open"}},
                "sesame-open": 1,
                "sesame\u{1b}[1m-open": 2,
            },
            "_meta": {crate::own_tools::computer::USED: [], "x/sesame-open": 1, "x/[saved value of K, not shown]": 2},
        });
        Blank::of(&secrets).value(&mut said);
        assert!(!said.to_string().contains("sesame"), "{said}");
        assert_eq!(said["content"][0]["type"], "image");
        assert!(said["_meta"][crate::own_tools::computer::USED].is_array());
        assert_eq!(said["structuredContent"].as_object().unwrap().len(), 4);
        // None takes the place of another.
        assert_eq!(said["_meta"].as_object().unwrap().len(), 3);
    }

    /// Wherever a text is cut, and however long the values in it are.
    #[test]
    fn given_a_text_that_is_cut_should_leave_no_part_of_a_secret() {
        let secrets = Secrets::from([
            ("A".to_owned(), Secret::new("sesame-open")),
            // They overlap, and one begins as the other ends.
            ("B".to_owned(), Secret::new("open-the-door")),
            ("C".to_owned(), Secret::new("the-door")),
            ("D".to_owned(), Secret::new("p\u{e4}ssw\u{f6}rd")),
            ("E".to_owned(), Secret::new("aaaaaaa")),
        ]);
        let blank = Blank::of(&secrets);
        let text = "123 sesame-open 45 open-the-door 67sesame-opensesame-open89 the-door \
                    p\u{e4}ssw\u{f6}rd 01 sesame\u{1b}[1m-open 23 aaaaaaaaaaaa 45";
        let parts: Vec<String> = secrets.values().map(|it| it.expose().to_owned()).collect();
        let shows = |told: &str| {
            let words = told
                .replace("[saved value of", "")
                .replace(", not shown]", "");
            let mut parts = parts.iter().flat_map(|it| {
                let all: Vec<char> = it.chars().collect();
                let three = all.windows(3).map(|it| it.iter().collect::<String>());
                three.collect::<Vec<_>>()
            });
            parts.find(|part| words.contains(part.as_str()))
        };
        let lacks = Lacks {
            start: true,
            end: false,
        };
        for at in 0..=text.len() {
            // As much as is kept at most, from the middle.
            for upto in at..=text.len() {
                let both = Lacks { end: true, ..lacks };
                let part = String::from_utf8_lossy(&text.as_bytes()[at..upto]);
                let part = blank.part(&part, both);
                assert_eq!(shows(&part), None, "from {at} to {upto}: {part}");
            }
            let (start, end) = text.as_bytes().split_at(at);
            let start = blank.start_of(&String::from_utf8_lossy(start));
            assert_eq!(shows(&start), None, "to {at}: {start}");
            let end = blank.part(&String::from_utf8_lossy(end), lacks);
            assert_eq!(shows(&end), None, "from {at}: {end}");
        }
        // No more than that goes.
        assert_eq!(blank.start_of("it is 5 and ses"), "it is 5 and ");
        assert_eq!(blank.start_of("it is 5 and more"), "it is 5 and more");
        let end = blank.part(&format!("{} it is 5", "x".repeat(20)), lacks);
        assert!(end.ends_with("x it is 5"), "{end}");
    }

    #[test]
    fn given_a_write_that_fails_should_lose_neither_the_value_nor_its_command() {
        const TOOLS: &str = "tools.json";
        const SECRETS: &str = "secrets.json";
        for (fails, stays) in [
            (vec![(TOOLS, true)], "value"),
            (vec![(TOOLS, true), (TOOLS, true)], "value"),
            (vec![(SECRETS, false)], "value"),
            (vec![(SECRETS, false), (SECRETS, false)], "value"),
            (vec![(SECRETS, true)], "value"),
            (vec![(SECRETS, true), (SECRETS, true)], "value"),
            // It is gone from the disk, and can't be put back.
            (vec![(SECRETS, true), (SECRETS, false)], "command"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::open(dir.path().to_owned()).unwrap();
            let typed = Secrets::from([("KEY".to_owned(), Secret::new("typed-in"))]);
            store.save(mailer(&[]), typed, None).unwrap();
            FAILS.set(fails.clone().into());
            let saved = store.save(mailer(&["pass"]), Secrets::new(), Some("mail"));
            assert!(saved.is_err(), "{fails:?}");
            assert!(FAILS.take().is_empty(), "{fails:?}");
            // What the disk has: this drops a value that a command is there for.
            let store = Store::open(dir.path().to_owned()).unwrap();
            let value = store
                .hidden
                .get("mail")
                .map(|it| it.values["KEY"].expose().to_owned());
            let has_command = !store.kept["mail"].fetched.is_empty();
            match stays {
                "value" => assert!(
                    !has_command && value.as_deref() == Some("typed-in"),
                    "{fails:?}"
                ),
                _ => assert!(has_command, "{fails:?}"),
            }
        }
    }

    #[test]
    fn given_a_secret_should_be_gone_however_an_address_writes_it() {
        let secrets = Secrets::from([("K".to_owned(), Secret::new("a+b/c d\u{e9}"))]);
        let url = reqwest::Url::parse("https://x.com/?k=a+b/c d\u{e9}&l=1").unwrap();
        let form =
            reqwest::Url::parse_with_params("https://x.com/", [("k", "a+b/c d\u{e9}")]).unwrap();
        for text in ["see a+b/c d\u{e9}", url.as_str(), form.as_str()] {
            let told = without(&secrets, text);
            assert!(told.contains("[saved value of K, not shown]"), "{told}");
            assert!(!told.contains("c%20d") && !told.contains("c+d"), "{told}");
        }
    }
}
