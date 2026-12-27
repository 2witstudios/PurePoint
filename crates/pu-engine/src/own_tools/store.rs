//! What is kept of the person's tools: files in a private folder of this
//! daemon's, changed only here.
//!
//! - `tools.json`: the entries, without a secret. Those are in the system's
//!   store ([`super::keys`]).
//! - `left.json`: the IDs of what may still be in that store, for nothing.
//! - `keys.json`: that store itself, on a Linux computer that never had one.
//! - `had-store.json`: this computer has one, so no file stands in for it.
//! - `secrets.json`: where versions up to 0.21 kept secrets and sign-ins. It
//!   is gone once all of them are in the store.
//! - `offers.json`: what each server had when it was last asked, so a chat
//!   opens without starting any. It can always be asked again.
//! - `computer.json`: how much agents may do with the apps here, and what the
//!   person said of single steps, apps and websites.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use pu_core::private_fs::{create_private_dir, write_private_file};
use pu_core::protocol::own_tools::{Secrets, digest, fill, key};
use pu_core::protocol::{AddedBy, FetchedFrom, OwnTool, Runs, Secret, SignIn};
use pu_core::roles::{Access, Answer, KeptRule, Lowered, Rule, SaidOf, Trust, Who};
use rmcp::transport::auth::StoredCredentials;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::computer;
use super::keys::{Held, HeldSignIn, What};

const HAD_STORE: &str = "had-store.json";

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
    /// What each build of PurePoint keeps for it, by the name of its store.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, Held>,
}

/// Where each secret that isn't kept is fetched from.
pub(super) type Fetched = BTreeMap<String, FetchedFrom>;

/// The secrets of one entry in `secrets.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Hidden {
    #[serde(default, skip_serializing_if = "Secrets::is_empty")]
    pub values: Secrets,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<SignedIn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SignedIn {
    pub id: String,
    /// [`place`] of the server the person signed in to.
    pub place: String,
    pub credentials: StoredCredentials,
}

/// What can be said of a [`Hidden`] without its values.
#[derive(Debug, Clone, Default, PartialEq)]
struct Old {
    names: BTreeSet<String>,
    sign_in: Option<SignIn>,
}

impl Old {
    fn of(hidden: &Hidden) -> Self {
        let sign_in = hidden.sign_in.as_ref();
        Self {
            names: hidden.values.keys().cloned().collect(),
            sign_in: sign_in.map(|it| super::sign_in::state(&it.credentials)),
        }
    }
}

/// What is in `secrets.json` for one tool, and not in the store yet.
pub(super) struct Waiting {
    pub kept: Kept,
    pub values: Secrets,
    pub sign_in: Option<SignedIn>,
}

/// The same without its values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Waits {
    pub values: BTreeSet<String>,
    pub sign_in: bool,
}

impl Waits {
    /// That of it which `tool` can't start without.
    pub fn what(&self, tool: &OwnTool) -> Option<What> {
        match self.values.is_empty() {
            false => Some(What::of(tool, self.values.iter().cloned())),
            true => self.sign_in.then_some(What::SignIn),
        }
    }
}

type AllHidden = BTreeMap<String, Hidden>;
/// By the name of a store.
type Left = BTreeMap<String, BTreeSet<String>>;

/// Names the address that `tool` has with `secrets`, which may be in it.
pub(super) fn place(tool: &OwnTool, secrets: &Secrets) -> Option<String> {
    let Runs::Web { url, .. } = &tool.runs else {
        return None;
    };
    Some(digest(fill(url, secrets).ok()?.trim_end_matches('/')))
}

/// Whether both are at one address, as it is written.
pub(super) fn is_same_place(one: &OwnTool, other: &OwnTool) -> bool {
    let at = |tool: &OwnTool| match &tool.runs {
        Runs::Web { url, .. } => Some(url.trim_end_matches('/').to_owned()),
        _ => None,
    };
    at(one).is_some_and(|it| at(other) == Some(it))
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

/// By [`key`], in every map here.
#[derive(Debug)]
pub(super) struct Store {
    /// `None` keeps it all in memory (tests without a daemon).
    dir: Option<PathBuf>,
    kept: BTreeMap<String, Kept>,
    /// The name of the store that this build uses.
    vault: &'static str,
    /// What is in `secrets.json`, if that is there and for this build. What an
    /// entry has in the store too is moved already, and newer there.
    old: Option<BTreeMap<String, Old>>,
    /// There was a store of the system's here once.
    had_store: bool,
    /// Another build is to move what is in `secrets.json`.
    leaves_old: bool,
    left: Left,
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
    pub fn in_memory(vault: &'static str) -> Self {
        Self {
            dir: None,
            kept: BTreeMap::new(),
            vault,
            old: None,
            had_store: false,
            leaves_old: false,
            left: Left::new(),
            offers: BTreeMap::new(),
            computer: Computer::default(),
            lent: BTreeMap::new(),
            tightened: 0,
        }
    }

    /// What `dir` has, for a build whose store is `vault` and `takes_over` what
    /// is in `secrets.json`. Another leaves that file alone.
    pub fn open(dir: PathBuf, vault: &'static str, takes_over: bool) -> io::Result<Self> {
        let kept: Vec<Kept> = read(&dir.join("tools.json"))?;
        let hidden: Option<AllHidden> = match takes_over {
            true => {
                forget_half_written(&dir);
                read_if_there(&dir.join("secrets.json"))?
            }
            false => None,
        };
        let left = read(&dir.join("left.json"))?;
        // Only ever a copy of what the servers say.
        let offers = read(&dir.join("offers.json")).unwrap_or_default();
        let computer: Option<Computer> = read_if_there(&dir.join("computer.json"))?;
        let nobody_chose = computer.is_none();
        let mut computer = computer.unwrap_or_default();
        // The last time of these was lent when the daemon ended.
        computer.rules.retain(|kept| kept.rule.times != Some(0));
        let same_id = computer.name_apart();
        let kept = kept.into_iter().map(|kept| (key(kept.name()), kept));
        let mut store = Self {
            kept: kept.collect(),
            vault,
            old: hidden.as_ref().map(all_old),
            had_store: dir.join(HAD_STORE).exists(),
            leaves_old: !takes_over,
            left,
            offers,
            computer,
            lent: BTreeMap::new(),
            tightened: 0,
            dir: Some(dir),
        };
        store.forget_what_is_used();
        if nobody_chose {
            // Nobody has chosen yet. Where agents use the apps already, they
            // go on, and ask. Kept at once: a tool that comes later is no
            // reason to switch it on.
            let had = store.all().any(|kept| computer::runs_it(&kept.tool));
            store.set_computer(if had { Trust::Ask } else { Trust::Off })?;
        } else if same_id {
            store.change_computer(store.computer.clone(), false)?;
        }
        Ok(store)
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
        self.write("computer.json", &computer)?;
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
    pub fn set_never_ask(&mut self, on: bool) -> io::Result<()> {
        let computer = Computer {
            never_ask: on,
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
        let now = chrono::Utc::now();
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

    pub fn all(&self) -> impl Iterator<Item = &Kept> {
        self.kept.values()
    }

    pub fn get(&self, name: &str) -> Option<&Kept> {
        self.kept.get(&key(name))
    }

    /// Go by `vault` from now on.
    pub fn use_vault(&mut self, vault: &'static str) {
        self.vault = vault;
    }

    pub fn had_store(&self) -> bool {
        self.had_store
    }

    /// Write down, once, that this computer has a store of its system's.
    pub fn note_store(&mut self) -> io::Result<()> {
        if !self.had_store {
            self.write(HAD_STORE, &true)?;
            self.had_store = true;
        }
        Ok(())
    }

    /// Whether any entry has something in `vault`.
    pub fn has_keys_in(&self, vault: &str) -> bool {
        self.kept.values().any(|kept| kept.keys.contains_key(vault))
    }

    /// What the entries have there, by their [`key`].
    pub fn keys_in(&self, vault: &str) -> BTreeMap<String, Held> {
        let all = self.kept.iter();
        let all = all.filter_map(|(of, kept)| Some((of.clone(), kept.keys.get(vault)?.clone())));
        all.collect()
    }

    /// What was in the store `from` is in the store `to` now, as `all` says,
    /// and `from` is gone.
    pub fn moved_up(
        &mut self,
        from: &str,
        to: &str,
        all: BTreeMap<String, Held>,
    ) -> io::Result<()> {
        let mut kept = self.kept.clone();
        let mut older = Vec::new();
        for (of, held) in all {
            if let Some(kept) = kept.get_mut(&of) {
                kept.keys.remove(from);
                // It has some of before the person said that `to` is gone.
                let there = kept.keys.entry(to.to_owned()).or_default();
                for (name, id) in held.values {
                    older.extend(there.values.insert(name, id));
                }
                if let Some(sign_in) = held.sign_in {
                    older.extend(there.sign_in.replace(sign_in).map(|it| it.kept_as));
                }
            }
        }
        self.will_write_to(to, older)?;
        self.write_kept(kept)?;
        self.forget_what_is_used();
        let mut left = self.left.clone();
        left.remove(from);
        if let Err(error) = self.write_left(left) {
            tracing::warn!(%error, "could not note that old keys are gone");
        }
        Ok(())
    }

    /// What this build keeps for `name`.
    pub fn held(&self, name: &str) -> Held {
        let held = self.get(name).and_then(|it| it.keys.get(self.vault));
        held.cloned().unwrap_or_default()
    }

    /// What waits in `secrets.json` for `name`.
    pub fn waits(&self, name: &str) -> Waits {
        let old = self.old.as_ref().and_then(|all| all.get(&key(name)));
        let (Some(old), Some(kept)) = (old, self.get(name)) else {
            return Waits::default();
        };
        let held = self.held(name);
        let (uses, mut values) = (kept.tool.uses(), old.names.clone());
        values.retain(|it| uses.contains(it) && !held.values.contains_key(it));
        let is_web = matches!(kept.tool.runs, Runs::Web { .. });
        Waits {
            values,
            sign_in: is_web && old.sign_in.is_some() && held.sign_in.is_none(),
        }
    }

    /// Whether that file is there, for this build to move.
    pub fn is_old(&self) -> bool {
        self.old.is_some()
    }

    /// Whether it is there, for another build to move.
    pub fn others_wait(&self) -> bool {
        let dir = self.dir.as_ref().filter(|_| self.leaves_old);
        dir.is_some_and(|dir| dir.join("secrets.json").exists())
    }

    /// Where the secrets of `name` are fetched from that this build has no
    /// value for.
    pub fn fetched(&self, name: &str) -> Fetched {
        let (held, waits) = (self.held(name).values, self.waits(name).values);
        let kept = self.get(name).into_iter();
        let all = kept.flat_map(|it| it.fetched.clone());
        all.filter(|(it, _)| !held.contains_key(it) && !waits.contains(it))
            .collect()
    }

    /// The names of all secrets of `name` that there is a value or a command
    /// for.
    fn has(&self, name: &str) -> BTreeSet<String> {
        let mut has = self.waits(name).values;
        has.extend(self.held(name).values.into_keys());
        let kept = self.get(name).into_iter();
        has.extend(kept.flat_map(|it| it.fetched.keys().cloned()));
        has
    }

    /// The secrets it uses that have none, and are fetched from nowhere.
    pub fn missing(&self, tool: &OwnTool) -> Vec<String> {
        let has = self.has(&tool.name);
        let uses = tool.uses().into_iter();
        uses.filter(|it| !has.contains(it)).collect()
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
        let has = self.has(change);
        let mut uses = tool.uses().into_iter();
        uses.find(|name| has.contains(name) && !given.contains_key(name))
    }

    /// The entry that has the sign-in `id`.
    pub fn signed_in_as(&self, id: &str) -> Option<String> {
        let mut names = self.kept.values().map(Kept::name);
        let has = |name: &&str| self.held(name).sign_in.is_some_and(|it| it.id == id);
        names.find(has).map(str::to_owned)
    }

    /// How far the person is signed in to `name`.
    pub fn sign_in(&self, name: &str) -> Option<SignIn> {
        let held = self.held(name).sign_in.map(|it| it.is);
        let waits = || self.old.as_ref()?.get(&key(name))?.sign_in.clone();
        held.or_else(waits)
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

    /// Note that these IDs may be in the store from now on, before they are.
    pub fn will_write(&mut self, ids: impl IntoIterator<Item = String>) -> io::Result<()> {
        self.will_write_to(self.vault, ids)
    }

    pub fn will_write_to(
        &mut self,
        vault: &str,
        ids: impl IntoIterator<Item = String>,
    ) -> io::Result<()> {
        let mut left = self.left.clone();
        left.entry(vault.to_owned()).or_default().extend(ids);
        self.write_left(left)
    }

    /// The IDs in the store of this build that nothing uses.
    pub fn left(&self) -> Vec<String> {
        self.left_in(self.vault)
    }

    pub fn left_in(&self, vault: &str) -> Vec<String> {
        // What was to be let go may be in use still, when that failed.
        let kept = self.kept.values().filter_map(|it| it.keys.get(vault));
        let used: BTreeSet<_> = kept.flat_map(Held::ids).collect();
        let left = self.left.get(vault).into_iter().flatten();
        left.filter(|id| !used.contains(id)).cloned().collect()
    }

    /// Of those, only `ids` are there still.
    pub fn still_left(&mut self, ids: Vec<String>) -> io::Result<()> {
        self.still_left_in(self.vault, ids)
    }

    pub fn still_left_in(&mut self, vault: &str, ids: Vec<String>) -> io::Result<()> {
        let mut left = self.left.clone();
        left.insert(vault.to_owned(), ids.into_iter().collect());
        self.write_left(left)
    }

    fn forget_what_is_used(&mut self) {
        for kept in self.kept.values() {
            for (vault, held) in &kept.keys {
                if let Some(left) = self.left.get_mut(vault) {
                    held.ids().for_each(|id| {
                        left.remove(id);
                    });
                }
            }
        }
    }

    /// Whether another entry can be kept, or why not.
    pub fn has_room(&self) -> Result<(), String> {
        match self.kept.len() < MOST {
            true => Ok(()),
            false => Err(format!("there are {MOST} tools already")),
        }
    }

    /// Keep `kept`, in place of `change`; without it, `change` is gone.
    pub fn put(&mut self, kept: Option<Kept>, change: Option<&str>) -> io::Result<()> {
        self.keep_old_before(change, kept.as_ref())?;
        let mut all = self.kept.clone();
        let before = change.and_then(|change| all.remove(&key(change)));
        let moves = match (&before, &kept) {
            (Some(before), Some(kept)) => !is_same_place(&before.tool, &kept.tool),
            _ => false,
        };
        // What it had is for nothing soon. Noted before it is let go.
        let mut left = self.left.clone();
        for (vault, held) in before.iter().flat_map(|it| &it.keys) {
            let left = left.entry(vault.clone()).or_default();
            left.extend(held.ids().cloned());
        }
        self.write_left(left)?;
        if let Some(kept) = &kept {
            all.insert(key(kept.name()), kept.clone());
        }
        self.write_kept(all)?;
        self.forget_what_is_used();
        if let (true, Some(kept)) = (moves, &kept)
            && let Err(error) = self.forget_waiting_sign_in(kept.name())
        {
            tracing::warn!(%error, "a sign-in for another address stays in `secrets.json`");
        }
        self.forget_later();
        if kept.is_none()
            && let Some(change) = change
            && self.offers.remove(&key(change)).is_some()
        {
            self.write_offers();
        }
        Ok(())
    }

    /// Before `kept` takes the place of `was` in `tools.json`, have what waits
    /// for that wait for both. So nothing is lost if this daemon ends in
    /// between, and nothing that waited for another tool of that name comes to
    /// `kept`.
    fn keep_old_before(&mut self, was: Option<&str>, kept: Option<&Kept>) -> io::Result<()> {
        let Some(kept) = kept else { return Ok(()) };
        let (was, name) = (was.map(key), key(kept.name()));
        let Some(old) = &self.old else { return Ok(()) };
        if was.as_ref() == Some(&name) || !was.iter().chain([&name]).any(|it| old.contains_key(it))
        {
            return Ok(());
        }
        let mut hidden = self.read_old()?;
        match was.and_then(|was| hidden.get(&was).cloned()) {
            Some(waits) => hidden.insert(name, waits),
            None => hidden.remove(&name),
        };
        self.write_old(hidden)
    }

    /// What is in `secrets.json`.
    fn read_old(&self) -> io::Result<AllHidden> {
        let dir = self.dir.as_ref().filter(|_| self.old.is_some());
        dir.map_or_else(
            || Ok(AllHidden::new()),
            |dir| read(&dir.join("secrets.json")),
        )
    }

    /// Leave only `hidden` there, and no file without anything.
    fn write_old(&mut self, hidden: AllHidden) -> io::Result<()> {
        if let Some(dir) = &self.dir
            && hidden.is_empty()
        {
            match std::fs::remove_file(dir.join("secrets.json")) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => self.old = None,
            }
            return Ok(());
        }
        self.write("secrets.json", &hidden)?;
        self.old = Some(all_old(&hidden));
        Ok(())
    }

    /// Of what is in `secrets.json`, what is still wanted and not in the store.
    fn still_waits(&self) -> io::Result<AllHidden> {
        let mut hidden = self.read_old()?;
        hidden.retain(|of, it| {
            let waits = self.waits(of);
            it.values.retain(|name, _| waits.values.contains(name));
            it.sign_in.take_if(|_| !waits.sign_in);
            !it.values.is_empty() || it.sign_in.is_some()
        });
        Ok(hidden)
    }

    /// The same, with the tools that it is for.
    pub fn waiting(&self) -> io::Result<Vec<Waiting>> {
        let all = self.still_waits()?.into_iter();
        let all = all.filter_map(|(of, it)| {
            Some(Waiting {
                kept: self.kept.get(&of)?.clone(),
                values: it.values,
                sign_in: it.sign_in,
            })
        });
        Ok(all.collect())
    }

    /// What `name` had there is in the store now, as `moved` says.
    pub fn moved(&mut self, name: &str, moved: Held) -> io::Result<()> {
        let mut all = self.kept.clone();
        if let Some(kept) = all.get_mut(&key(name)) {
            let held = kept.keys.entry(self.vault.to_owned()).or_default();
            held.values.extend(moved.values);
            held.sign_in = moved.sign_in.or(held.sign_in.take());
        }
        self.write_kept(all)?;
        self.forget_what_is_used();
        Ok(())
    }

    /// Take out of `secrets.json` what is in the store by now, or for nothing.
    pub fn forget_moved(&mut self) -> io::Result<()> {
        if self.old.is_none() {
            return Ok(());
        }
        let hidden = self.still_waits()?;
        if !hidden.is_empty() && self.old.as_ref() == Some(&all_old(&hidden)) {
            return Ok(());
        }
        self.write_old(hidden)
    }

    /// The same, for what is done already: the next move tries it again.
    fn forget_later(&mut self) {
        if let Err(error) = self.forget_moved() {
            tracing::warn!(%error, "`secrets.json` still has what is for nothing");
        }
    }

    /// The person has a command for `secret` of `name` now.
    pub fn forget_waiting(&mut self, name: &str, secret: &str) -> io::Result<()> {
        if !self.waits(name).values.contains(secret) {
            return Ok(());
        }
        let mut hidden = self.read_old()?;
        if let Some(it) = hidden.get_mut(&key(name)) {
            it.values.remove(secret);
        }
        self.write_old(hidden)
    }

    fn forget_waiting_sign_in(&mut self, name: &str) -> io::Result<()> {
        // Also one that has moved, for as long as the file has it too.
        let old = self.old.as_ref().and_then(|all| all.get(&key(name)));
        if old.is_none_or(|it| it.sign_in.is_none()) {
            return Ok(());
        }
        let mut hidden = self.read_old()?;
        hidden.entry(key(name)).or_default().sign_in = None;
        self.write_old(hidden)
    }

    /// Keep that the person is signed in to `name` as `it` says, or isn't.
    pub fn set_sign_in(&mut self, name: &str, it: Option<HeldSignIn>) -> io::Result<()> {
        let Some(mut kept) = self.get(name).cloned() else {
            return Ok(());
        };
        if it.is_none() {
            // Otherwise it would come back.
            self.forget_waiting_sign_in(name)?;
        }
        kept.keys.entry(self.vault.to_owned()).or_default().sign_in = it;
        self.put(Some(kept), Some(name))
    }

    fn write_kept(&mut self, kept: BTreeMap<String, Kept>) -> io::Result<()> {
        self.write("tools.json", &kept.values().collect::<Vec<_>>())?;
        self.kept = kept;
        Ok(())
    }

    fn write_left(&mut self, mut left: Left) -> io::Result<()> {
        left.retain(|_, ids| !ids.is_empty());
        if left != self.left {
            self.write("left.json", &left)?;
            self.left = left;
        }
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
        write_private_file(&dir.join(name), &serde_json::to_vec_pretty(what)?)
    }
}

impl Kept {
    pub fn new(tool: OwnTool, added_by: Option<AddedBy>, added_at: i64) -> Self {
        Self {
            tool,
            added_by,
            added_at,
            fetched: Fetched::new(),
            keys: BTreeMap::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.tool.name
    }
}

fn all_old(hidden: &AllHidden) -> BTreeMap<String, Old> {
    let all = hidden.iter();
    all.map(|(of, it)| (of.clone(), Old::of(it))).collect()
}

/// Delete what is left of a file with secrets that was being written when this
/// daemon, or an earlier version, was ended.
fn forget_half_written(dir: &Path) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if [".secrets.json.tmp.", ".keys.json.tmp."]
            .iter()
            .any(|it| name.starts_with(it))
            && let Err(error) = std::fs::remove_file(file.path())
        {
            tracing::warn!(%error, "a half written file with keys can't be deleted");
        }
    }
}

/// Whether `value` can be kept for `name`, or why not.
pub(super) fn check(name: &str, value: &Secret) -> Result<(), String> {
    let value = value.expose();
    match value.len() > LONGEST_SECRET || value.contains(['\0', '\r', '\n']) {
        true => Err(format!(
            "the value of `{name}` is too long, or has a line break"
        )),
        false => Ok(()),
    }
}

/// `text` without any of `secrets`, for what people and agents read.
pub(super) fn without(secrets: &Secrets, text: &str) -> String {
    let values = secrets.values().map(Secret::expose);
    // One this short is in any text.
    let values = values.filter(|value| value.len() >= 6);
    values.fold(text.to_owned(), |text, value| {
        let text = text.replace(value, "[secret]");
        // As it is written in an address.
        let query = reqwest::Url::parse_with_params("http://x/", [("x", value)]).ok();
        let query = query
            .as_ref()
            .and_then(|url| url.query()?.strip_prefix("x="));
        let path = reqwest::Url::parse(&format!("http://x/?{value}")).ok();
        let path = path.as_ref().and_then(reqwest::Url::query);
        let written = [query, path].into_iter().flatten();
        written
            .filter(|written| written.len() >= 6)
            .fold(text, |text, written| text.replace(written, "[secret]"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_secret_should_be_gone_however_an_address_writes_it() {
        let secrets = Secrets::from([("K".to_owned(), Secret::new("a+b/c d\u{e9}"))]);
        let url = reqwest::Url::parse("https://x.com/?k=a+b/c d\u{e9}&l=1").unwrap();
        let form =
            reqwest::Url::parse_with_params("https://x.com/", [("k", "a+b/c d\u{e9}")]).unwrap();
        for text in ["see a+b/c d\u{e9}", url.as_str(), form.as_str()] {
            let told = without(&secrets, text);
            assert!(told.contains("[secret]"), "{told}");
            assert!(!told.contains("c%20d") && !told.contains("c+d"), "{told}");
        }
    }
}
