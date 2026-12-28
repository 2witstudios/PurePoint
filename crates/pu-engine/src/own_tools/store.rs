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
use pu_core::protocol::{AddedBy, FetchedFrom, NeverAskSince, OwnTool, Runs, Secret, SignIn};
use pu_core::roles::{Access, Answer, KeptRule, Lowered, Rule, SaidOf, Trust, Who};
use rmcp::transport::auth::StoredCredentials;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::computer;
use super::keys::{Held, HeldSignIn, What};

const HAD_STORE: &str = "had-store.json";
/// What `tools.json` has that 0.21 doesn't know, and drops from every entry as
/// soon as it changes one.
const KNOWN: &str = "known.json";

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
    /// It was added while another build kept `secrets.json`. What that has
    /// under its name was given to another tool.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh: bool,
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
    /// With the sign-in's own ID.
    sign_in: Option<(String, SignIn)>,
}

impl Old {
    fn of(hidden: &Hidden) -> Self {
        let sign_in = hidden.sign_in.as_ref();
        Self {
            names: hidden.values.keys().cloned().collect(),
            sign_in: sign_in.map(|it| (it.id.clone(), super::sign_in::state(&it.credentials))),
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
/// IDs in a store that `tools.json` may not name, by the name of that store.
/// One that the person let go, or whose value was typed anew, has nothing with
/// it, and is deleted. One that was only about to be written has the [`key`] of
/// its tool: as long as nobody can say whether that has it, it stays.
type Left = BTreeMap<String, BTreeMap<String, Option<String>>>;

/// Where in `secrets.json` something waits that was given to a tool called
/// `name` which isn't in the list now: not for any of that name that was added
/// at one of `others`. No tool is called this.
fn aside(name: &str, others: &[i64]) -> String {
    let others: Vec<_> = others.iter().map(i64::to_string).collect();
    format!("{name}\n{}", others.join(","))
}

/// The same, read.
fn read_aside(of: &str) -> Option<(&str, Vec<i64>)> {
    let (name, others) = of.split_once('\n')?;
    Some((name, others.split(',').flat_map(str::parse).collect()))
}

/// Have nothing in `hidden` be for the tool called `name` that was added at
/// `added_at`, where another one had that name.
fn put_aside(hidden: &mut AllHidden, name: &str, added_at: i64) {
    let is_its = |of: &String| of == name || read_aside(of).is_some_and(|(its, _)| its == name);
    let all: Vec<_> = hidden.extract_if(.., |of, _| is_its(of)).collect();
    for (of, it) in all {
        let mut others = read_aside(&of)
            .map(|(_, others)| others)
            .unwrap_or_default();
        others.push(added_at);
        // Two of them are never for the same ones, but a file can say anything.
        while hidden.contains_key(&aside(name, &others)) {
            others.push(added_at);
        }
        hidden.insert(aside(name, &others), it);
    }
}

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
    /// Of `left`, what an earlier run began to write for a tool that isn't in
    /// the list now, or has lost its keys there: it may come back with them.
    unsure: BTreeSet<String>,
    /// A write of `tools.json` failed, and that can be after the file was the
    /// new one already. Until one succeeds, it may name other keys than `kept`,
    /// and the next start would go by it.
    may_differ: bool,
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
    let Some(bytes) = bytes_if_there(path)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|error| {
        // Its message can quote a value.
        let at = format!("line {}, column {}", error.line(), error.column());
        io::Error::other(format!("{} can't be read ({at})", path.display()))
    })
}

fn bytes_if_there(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io::Error::other(format!(
            "{} can't be read ({error})",
            path.display()
        ))),
    }
}

/// What finds the tools' keys again after 0.21. Nothing is found by a damaged
/// one. One that can't be read may name some: no key may be lost for that.
fn read_known(dir: &Path) -> io::Result<Vec<Kept>> {
    let bytes = bytes_if_there(&dir.join(KNOWN))?;
    let known = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    Ok(known.unwrap_or_default())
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
            unsure: BTreeSet::new(),
            may_differ: false,
            offers: BTreeMap::new(),
            computer: Computer::default(),
            lent: BTreeMap::new(),
            tightened: 0,
        }
    }

    /// What `dir` has, for a build whose store is `vault` and `takes_over` what
    /// is in `secrets.json`. Another leaves that file alone.
    pub fn open(dir: PathBuf, vault: &'static str, takes_over: bool) -> io::Result<Self> {
        let or_without = |error| {
            io::Error::other(format!(
                "{error}. Mend that file, or move it away to start without it"
            ))
        };
        let kept: Vec<Kept> = read(&dir.join("tools.json")).map_err(or_without)?;
        let hidden: Option<AllHidden> = match takes_over {
            true => {
                forget_half_written(&dir);
                read_if_there(&dir.join("secrets.json")).map_err(or_without)?
            }
            false => None,
        };
        let left = read(&dir.join("left.json")).map_err(or_without)?;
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
            unsure: BTreeSet::new(),
            may_differ: false,
            offers,
            computer,
            lent: BTreeMap::new(),
            tightened: 0,
            dir: Some(dir),
        };
        store.find_again()?;
        store.settle_names()?;
        store.settle_left(&[]);
        store.unsure = store.all_unsure();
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
    /// `device`: what the phone or tablet is called that asks for it.
    pub fn set_never_ask(&mut self, on: bool, device: Option<String>) -> io::Result<()> {
        let now = || NeverAskSince {
            at: chrono::Utc::now().timestamp(),
            device,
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
        let mut left = self.left.clone();
        let mut let_go = Vec::new();
        for (of, held) in all {
            let mut older = Vec::new();
            if let Some(kept) = kept.get_mut(&of) {
                let moved = kept.keys.remove(from).unwrap_or_default();
                let_go.extend(moved.ids().map(|id| (from.to_owned(), id.clone())));
                let moved = moved.ids().map(|id| (id.clone(), Some(of.clone())));
                left.entry(from.to_owned()).or_default().extend(moved);
                // It has some of before the person said that `to` is gone.
                let there = kept.keys.entry(to.to_owned()).or_default();
                for (name, id) in held.values {
                    older.extend(there.values.insert(name, id));
                }
                if let Some(sign_in) = held.sign_in {
                    older.extend(there.sign_in.replace(sign_in).map(|it| it.kept_as));
                }
            }
            let_go.extend(older.iter().map(|id| (to.to_owned(), id.clone())));
            let older = older.into_iter().map(|id| (id, Some(of.clone())));
            left.entry(to.to_owned()).or_default().extend(older);
        }
        self.write_left(left)?;
        self.replace_kept(kept)?;
        self.settle_left(&let_go);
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
        let (Some(old), Some(kept)) = (old, self.get(name).filter(|it| !it.fresh)) else {
            return Waits::default();
        };
        let held = self.held(name);
        let (uses, mut values) = (kept.tool.uses(), old.names.clone());
        values.retain(|it| uses.contains(it) && !held.values.contains_key(it));
        let is_web = matches!(kept.tool.runs, Runs::Web { .. });
        // Another than in the store is newer: 0.21 made it. Whoever signs in
        // with this version takes the older one out of the file first.
        let is_other = |(id, _): &(String, SignIn)| held.sign_in.is_none_or(|it| it.id != *id);
        Waits {
            values,
            sign_in: is_web && old.sign_in.as_ref().is_some_and(is_other),
        }
    }

    /// Whether that file is there, for this build to move.
    pub fn is_old(&self) -> bool {
        self.old.is_some()
    }

    /// Whether it has something to move or to take out, for the tools there
    /// are. Whatever is for another stays, and nobody waits for it.
    pub fn has_old(&self) -> bool {
        let mut names = self.kept.values().map(Kept::name);
        names.any(|name| self.waits(name) != Waits::default() || self.has_moved(name))
    }

    /// Whether the file still has something of `name` that is in the store.
    fn has_moved(&self, name: &str) -> bool {
        let old = self.old.as_ref().and_then(|all| all.get(&key(name)));
        let kept = self.get(name).filter(|it| !it.fresh);
        let (Some(old), Some(_)) = (old, kept) else {
            return false;
        };
        let held = self.held(name);
        let sign_in =
            |(id, _): &(String, SignIn)| held.sign_in.as_ref().is_some_and(|it| it.id == *id);
        old.names.iter().any(|it| held.values.contains_key(it))
            || old.sign_in.as_ref().is_some_and(sign_in)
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

    /// Which values `tool` has and where its others are fetched from, to see
    /// whether that has changed. Nothing once the entry runs something else.
    pub fn kept_for(&self, tool: &OwnTool) -> Option<(Held, Fetched)> {
        let kept = self.get(&tool.name)?;
        (kept.tool.runs == tool.runs).then(|| (self.held(&tool.name), self.fetched(&tool.name)))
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
        if self.waits(name).sign_in {
            let old = self.old.as_ref()?.get(&key(name))?;
            return old.sign_in.clone().map(|(_, is)| is);
        }
        self.held(name).sign_in.map(|it| it.is)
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

    /// Note that these IDs may be in the store from now on, before they are,
    /// for the tool `name`.
    pub fn will_write(
        &mut self,
        name: &str,
        ids: impl IntoIterator<Item = String>,
    ) -> io::Result<()> {
        self.will_write_to(self.vault, name, ids)
    }

    pub fn will_write_to(
        &mut self,
        vault: &str,
        name: &str,
        ids: impl IntoIterator<Item = String>,
    ) -> io::Result<()> {
        let mut left = self.left.clone();
        let ids = ids.into_iter().map(|id| (id, Some(key(name))));
        left.entry(vault.to_owned()).or_default().extend(ids);
        self.write_left(left)
    }

    /// The IDs in the store of this build that nothing uses, for good.
    pub fn left(&self) -> Vec<String> {
        self.left_in(self.vault)
    }

    pub fn left_in(&self, vault: &str) -> Vec<String> {
        // The next start would look for what is deleted now.
        if self.may_differ {
            return Vec::new();
        }
        // What was to be let go may be in use still, when that failed.
        let kept = self.kept.values().filter_map(|it| it.keys.get(vault));
        let used: BTreeSet<_> = kept.flat_map(Held::ids).collect();
        let left = self.left.get(vault).into_iter().flat_map(BTreeMap::keys);
        left.filter(|id| !used.contains(id) && !self.unsure.contains(*id))
            .cloned()
            .collect()
    }

    /// Of those, `ids` are gone now.
    pub fn are_gone(&mut self, vault: &str, ids: &[String]) -> io::Result<()> {
        let mut left = self.left.clone();
        if let Some(left) = left.get_mut(vault) {
            left.retain(|id, _| !ids.contains(id));
        }
        self.write_left(left)
    }

    /// Once `tools.json` is written: what it names isn't left, and what was
    /// replaced there by something else is let go. On disk too, or a list that
    /// lacks a tool for a while would have its keys deleted.
    /// `let_go` are those that were replaced, by their store.
    fn settle_left(&mut self, let_go: &[(String, String)]) {
        let mut left = self.left.clone();
        for (vault, id) in let_go {
            let it = left.get_mut(vault).and_then(|all| all.get_mut(id));
            it.into_iter().for_each(|of| *of = None);
        }
        for kept in self.kept.values() {
            for (vault, held) in &kept.keys {
                if let Some(left) = left.get_mut(vault) {
                    held.ids().for_each(|id| {
                        left.remove(id);
                    });
                }
            }
        }
        if let Err(error) = self.write_left(left) {
            tracing::warn!(%error, "could not note which keys are in use");
        }
        // What has its keys by now needs none of an earlier try.
        let unsure = self.all_unsure();
        self.unsure.retain(|id| unsure.contains(id));
    }

    /// What was noted for the tool `of`, but isn't in the list, is for `kept`
    /// from now on, which has its place. Without one, the person removed it all.
    fn hand_on_left(&mut self, of: String, kept: Option<&Kept>) {
        let (of, now) = (Some(of), kept.map(|it| key(it.name())));
        let mut left = self.left.clone();
        let all = left.values_mut().flat_map(BTreeMap::values_mut);
        all.filter(|it| **it == of)
            .for_each(|it| it.clone_from(&now));
        if let Err(error) = self.write_left(left) {
            tracing::warn!(%error, "could not note whose keys are left");
        }
    }

    /// Of what an earlier run began to write, what may be a tool's that isn't
    /// in the list, or not with its keys.
    fn all_unsure(&self) -> BTreeSet<String> {
        let is_there = |of: &String| self.kept.get(of).is_some_and(|it| !it.keys.is_empty());
        let all = self.left.values().flatten();
        let unsure = all.filter(|(_, of)| of.as_ref().is_some_and(|of| !is_there(of)));
        unsure.map(|(id, _)| id.clone()).collect()
    }

    /// Find again what 0.21 dropped from the entries as it changed one, for
    /// those that run the same. What the person typed there is newer. Store by
    /// store: another build may have kept a key in its own since.
    fn find_again(&mut self) -> io::Result<()> {
        // What 0.21 kept since is in `secrets.json`: only who may read that can
        // tell what is newer.
        let dir = self.dir.as_ref().filter(|_| !self.others_wait());
        let Some(dir) = dir else { return Ok(()) };
        let known = read_known(dir)?;
        let (mut all, mut left) = (self.kept.clone(), self.left.clone());
        for was in known {
            let of = key(was.name());
            let Some(kept) = all.get_mut(&of) else {
                continue;
            };
            if kept.tool.runs != was.tool.runs || kept.added_at != was.added_at {
                continue;
            }
            let old = self.old.as_ref().and_then(|all| all.get(&of));
            let is_newer = |name: &String| old.is_some_and(|it| it.names.contains(name));
            for (vault, mut held) in was.keys {
                if kept.keys.contains_key(&vault) {
                    continue;
                }
                let left = left.entry(vault.clone()).or_default();
                held.values.retain(|name, id| {
                    let newer = is_newer(name);
                    if newer {
                        left.insert(id.clone(), None);
                    }
                    !newer && left.get(id) != Some(&None)
                });
                held.sign_in
                    .take_if(|it| left.get(&it.kept_as) == Some(&None));
                if !held.is_empty() {
                    kept.keys.insert(vault, held);
                }
            }
            for (name, command) in was.fetched {
                if !is_newer(&name) {
                    kept.fetched.entry(name).or_insert(command);
                }
            }
        }
        // First: nothing else names those that something newer replaced.
        self.write_left(left)?;
        if all == self.kept {
            return Ok(());
        }
        self.write_kept(all)
    }

    /// Have each tool find in `secrets.json` only what was given to it: what
    /// another one of its name had goes aside, and comes back with that.
    fn settle_names(&mut self) -> io::Result<()> {
        if self.old.is_none() && self.leaves_old {
            return Ok(());
        }
        let mut hidden = self.read_old()?;
        let mut kept = self.kept.clone();
        for (of, kept) in &mut kept {
            if std::mem::take(&mut kept.fresh) {
                put_aside(&mut hidden, of, kept.added_at);
            }
            let is_its = |it: &&String| {
                let its = read_aside(it).filter(|(name, _)| name == of);
                its.is_some_and(|(_, others)| !others.contains(&kept.added_at))
            };
            if !hidden.contains_key(of)
                && let Some(at) = hidden.keys().find(is_its).cloned()
                && let Some(its) = hidden.remove(&at)
            {
                hidden.insert(of.clone(), its);
            }
        }
        if self
            .old
            .as_ref()
            .is_some_and(|old| *old != all_old(&hidden))
        {
            self.write_old(hidden)?;
        }
        if kept != self.kept {
            self.write_kept(kept)?;
        }
        Ok(())
    }

    /// Whether another entry can be kept, or why not.
    pub fn has_room(&self) -> Result<(), String> {
        match self.kept.len() < MOST {
            true => Ok(()),
            false => Err(format!("there are {MOST} tools already")),
        }
    }

    /// Keep `kept`, in place of `change`; without it, `change` is gone.
    pub fn put(&mut self, mut kept: Option<Kept>, change: Option<&str>) -> io::Result<()> {
        if let Some(kept) = &mut kept {
            self.keep_old_before(change, kept)?;
        }
        let mut all = self.kept.clone();
        let before = change.and_then(|change| all.remove(&key(change)));
        let moves = match (&before, &kept) {
            (Some(before), Some(kept)) => !is_same_place(&before.tool, &kept.tool),
            _ => false,
        };
        // What it had is for nothing soon. Noted before it is let go; until
        // then it is its tool's, unless the person removes that.
        let mut left = self.left.clone();
        let of = kept.as_ref().and(change).map(key);
        let mut let_go = Vec::new();
        for (vault, held) in before.iter().flat_map(|it| &it.keys) {
            let left = left.entry(vault.clone()).or_default();
            left.extend(held.ids().map(|id| (id.clone(), of.clone())));
            let_go.extend(held.ids().map(|id| (vault.clone(), id.clone())));
        }
        self.write_left(left)?;
        if let Some(kept) = &kept {
            all.insert(key(kept.name()), kept.clone());
        }
        self.replace_kept(all)?;
        if let Some(before) = &before {
            self.hand_on_left(key(before.name()), kept.as_ref());
        }
        self.settle_left(&let_go);
        if let (true, Some(kept)) = (moves, &kept)
            && let Err(error) = self.forget_waiting_sign_in(kept.name())
        {
            tracing::warn!(%error, "a sign-in for another address stays in `secrets.json`");
        }
        if let Some(before) = &before
            && let Err(error) = self.forget_let_go(before, kept.as_ref())
        {
            tracing::warn!(%error, "`secrets.json` still has what the person removed");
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
    /// between. What waited for another tool of that name goes aside.
    fn keep_old_before(&mut self, was: Option<&str>, kept: &mut Kept) -> io::Result<()> {
        let (was, name) = (was.map(key), key(kept.name()));
        if was.as_ref() == Some(&name) {
            kept.fresh = self.kept.get(&name).is_some_and(|it| it.fresh);
            return Ok(());
        }
        // This build can't look.
        kept.fresh = self.others_wait();
        if self.old.is_none() {
            return Ok(());
        }
        let before = self.read_old()?;
        let mut hidden = before.clone();
        put_aside(&mut hidden, &name, kept.added_at);
        if let Some(waits) = was.and_then(|was| hidden.get(&was).cloned()) {
            hidden.insert(name, waits);
        }
        if all_old(&hidden) == all_old(&before) {
            return Ok(());
        }
        self.write_old(hidden)
    }

    /// Take out of `secrets.json` what `before` had there and `kept`, which has
    /// its place now, doesn't use. Without one, all of it.
    fn forget_let_go(&mut self, before: &Kept, kept: Option<&Kept>) -> io::Result<()> {
        let of = key(before.name());
        let has = self.old.as_ref().is_some_and(|all| all.contains_key(&of));
        if before.fresh || !has {
            return Ok(());
        }
        let mut hidden = self.read_old()?;
        match kept.filter(|it| key(it.name()) == of) {
            None => drop(hidden.remove(&of)),
            Some(kept) => {
                let (had, uses) = (before.tool.uses(), kept.tool.uses());
                if let Some(it) = hidden.get_mut(&of) {
                    (it.values).retain(|name, _| uses.contains(name) || !had.contains(name));
                }
            }
        }
        // Under its new name, the same.
        if let Some(kept) = kept.filter(|it| key(it.name()) != of)
            && let Some(it) = hidden.get_mut(&key(kept.name()))
        {
            let uses = kept.tool.uses();
            it.values.retain(|name, _| uses.contains(name));
        }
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
    fn write_old(&mut self, mut hidden: AllHidden) -> io::Result<()> {
        hidden.retain(|_, it| !it.values.is_empty() || it.sign_in.is_some());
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

    /// Of what is in `secrets.json`, what is for a tool there is, and not in
    /// the store.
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
        // An older sign-in than that is for nothing.
        let mut left = self.left.clone();
        let older = self.held(name).sign_in.map(|it| it.kept_as);
        let let_go: Vec<_> = older
            .into_iter()
            .map(|id| (self.vault.to_owned(), id))
            .collect();
        let older = let_go.iter().map(|(_, id)| (id.clone(), Some(key(name))));
        left.entry(self.vault.to_owned()).or_default().extend(older);
        self.write_left(left)?;
        self.replace_kept(all)?;
        self.settle_left(&let_go);
        Ok(())
    }

    /// Take out of `secrets.json` what is in the store by now, and nothing
    /// else: that a tool isn't in the list is no reason. It may come back.
    pub fn forget_moved(&mut self) -> io::Result<()> {
        let mut names = self.kept.values().map(Kept::name);
        if self.old.is_none() || !names.any(|name| self.has_moved(name)) {
            return Ok(());
        }
        let mut hidden = self.read_old()?;
        for kept in self.kept.values().filter(|it| !it.fresh) {
            let Some(it) = hidden.get_mut(&key(kept.name())) else {
                continue;
            };
            let held = self.held(kept.name());
            it.values.retain(|name, _| !held.values.contains_key(name));
            let is_held =
                |one: &mut SignedIn| held.sign_in.as_ref().is_some_and(|it| it.id == one.id);
            it.sign_in.take_if(is_held);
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
        let had = self.held(name).sign_in.map(|it| it.id);
        if it.as_ref().is_none_or(|it| Some(&it.id) != had.as_ref()) {
            // Otherwise it would come back. A renewed one is no other.
            self.forget_waiting_sign_in(name)?;
        }
        kept.keys.entry(self.vault.to_owned()).or_default().sign_in = it;
        self.put(Some(kept), Some(name))
    }

    /// Whether the list on disk may be another than the one in use.
    pub fn may_differ(&self) -> bool {
        self.may_differ
    }

    /// Have `tools.json` name what is in use, if it may not. Whether it does.
    pub fn settle_list(&mut self) -> bool {
        if self.may_differ {
            if let Err(error) = self.write_kept(self.kept.clone()) {
                tracing::warn!(%error, "the list of tools may be one that couldn't be kept");
                return false;
            }
            // What a failed change was to let go is in use.
            self.settle_left(&[]);
        }
        true
    }

    /// Have `kept` in place of the list there is, or leave that as it was.
    fn replace_kept(&mut self, kept: BTreeMap<String, Kept>) -> io::Result<()> {
        self.write_kept(kept)
            .inspect_err(|_| match self.may_differ {
                true => _ = self.settle_list(),
                false => self.settle_left(&[]),
            })
    }

    fn write_kept(&mut self, kept: BTreeMap<String, Kept>) -> io::Result<()> {
        // First: once a key is let go, nothing may find it again.
        let known = self.write_known_without(&kept)?;
        self.may_differ = true;
        self.write("tools.json", &kept.values().collect::<Vec<_>>())?;
        self.may_differ = false;
        self.kept = kept;
        if let Err(error) = self.write_known(known) {
            tracing::warn!(%error, "going back to 0.21 would lose which keys the tools have");
        }
        Ok(())
    }

    /// Take out of [`KNOWN`] what `kept` lets go, and give what stays there.
    fn write_known_without(&self, kept: &BTreeMap<String, Kept>) -> io::Result<Vec<Kept>> {
        let Some(dir) = &self.dir else {
            return Ok(Vec::new());
        };
        let known = read_known(dir)?;
        // The rest is for the build to find that `secrets.json` waits for.
        let all = !self.others_wait();
        let mut stays = known.clone();
        for was in &mut stays {
            let of = key(was.name());
            let same = |it: &&Kept| it.added_at == was.added_at;
            let now = kept.get(&of).filter(same);
            let had = self.kept.get(&of).filter(same);
            let goes = |has: &dyn Fn(&Kept) -> bool| {
                !now.is_some_and(has) && (all || had.is_some_and(has))
            };
            for (vault, held) in &mut was.keys {
                let there = |it: &Kept, name: &String, id: &String| {
                    let held = it.keys.get(vault);
                    held.is_some_and(|held| held.values.get(name) == Some(id))
                };
                (held.values).retain(|name, id| !goes(&|it| there(it, name, id)));
                held.sign_in.take_if(|sign_in| {
                    goes(&|it| {
                        let held = it.keys.get(vault).and_then(|it| it.sign_in.as_ref());
                        held.is_some_and(|it| it.kept_as == sign_in.kept_as)
                    })
                });
            }
            was.keys.retain(|_, held| !held.is_empty());
            (was.fetched).retain(|name, run| !goes(&|it| it.fetched.get(name) == Some(run)));
        }
        if stays != known {
            self.write(KNOWN, &stays)?;
        }
        Ok(stays)
    }

    /// Keep there what the tools have now, beside what `stays` for another
    /// build.
    fn write_known(&self, mut stays: Vec<Kept>) -> io::Result<()> {
        if !self.others_wait() {
            let known = self.kept.values();
            let known = known.filter(|it| !it.keys.is_empty() || !it.fetched.is_empty());
            return self.write(KNOWN, &known.collect::<Vec<_>>());
        }
        for was in &mut stays {
            let now = self.kept.get(&key(was.name()));
            if let Some(now) = now.filter(|it| it.added_at == was.added_at) {
                was.keys.extend(now.keys.clone());
                was.fetched.extend(now.fetched.clone());
            }
        }
        self.write(KNOWN, &stays)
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
    pub(super) static FAILS: std::cell::RefCell<std::collections::VecDeque<(&'static str, bool)>> =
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
            keys: BTreeMap::new(),
            fresh: false,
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

    /// The value waits in `secrets.json`, and the command isn't kept, or this
    /// ends before the value is taken out: that one counts until they say it
    /// again.
    #[test]
    fn given_a_command_that_is_not_kept_to_the_end_should_lose_no_value() {
        for blocked in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let open = || Store::open(dir.path().to_owned(), "memory", true).unwrap();
            open().put(Some(mailer(&[])), None).unwrap();
            let typed = r#"{"mail":{"values":{"KEY":"typed-in"}}}"#;
            let old = dir.path().join("secrets.json");
            std::fs::write(&old, typed).unwrap();
            let mut store = open();
            let (file, aside) = (dir.path().join("tools.json"), dir.path().join("aside"));
            if blocked {
                std::fs::rename(&file, &aside).unwrap();
                std::fs::create_dir(&file).unwrap();
                std::fs::write(file.join("x"), "").unwrap();
            }
            let saved = store.put(Some(mailer(&["pass"])), Some("mail"));
            assert_eq!(saved.is_err(), blocked);
            if blocked {
                std::fs::remove_dir_all(&file).unwrap();
                std::fs::rename(&aside, &file).unwrap();
            }
            for store in [&mut store, &mut open()] {
                assert!(store.fetched("mail").is_empty(), "{blocked}");
                assert!(store.waits("mail").values.contains("KEY"), "{blocked}");
            }
            assert!(std::fs::read_to_string(&old).unwrap().contains("typed-in"));

            store
                .put(Some(mailer(&["pass"])), Some("mail"))
                .and_then(|()| store.forget_waiting("mail", "KEY"))
                .unwrap();
            assert_eq!(open().fetched("mail").len(), 1);
            assert!(!old.exists());
        }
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
    fn given_a_list_that_fails_once_it_is_written_should_still_name_its_keys() {
        const TOOLS: &str = "tools.json";
        for fails in [
            vec![(TOOLS, false)],
            vec![(TOOLS, true)],
            vec![(TOOLS, true), (TOOLS, true)],
        ] {
            let dir = tempfile::tempdir().unwrap();
            let open = || Store::open(dir.path().to_owned(), "memory", true).unwrap();
            let mut has_key = mailer(&[]);
            let held = Held {
                values: [("KEY".to_owned(), "id-1".to_owned())].into(),
                sign_in: None,
            };
            has_key.keys.insert("memory".into(), held.clone());
            let mut store = open();
            store.put(Some(has_key), None).unwrap();
            for kept in [Some(mailer(&["pass"])), None] {
                FAILS.set(fails.clone().into());
                assert!(store.put(kept, Some("mail")).is_err(), "{fails:?}");
                assert!(FAILS.take().is_empty(), "{fails:?}");
                for store in [&store, &open()] {
                    assert_eq!(store.held("mail"), held, "{fails:?}");
                    assert!(store.fetched("mail").is_empty(), "{fails:?}");
                    assert!(store.left().is_empty(), "{fails:?}");
                }
            }
        }
    }

    /// The list on disk is the new one, and the old one can't be written back.
    #[test]
    fn given_a_list_that_may_be_another_on_disk_should_let_no_key_go() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Store::open(dir.path().to_owned(), "memory", true).unwrap();
        let with = |id: &str| {
            let mut kept = mailer(&[]);
            let held = Held {
                values: [("KEY".to_owned(), id.to_owned())].into(),
                sign_in: None,
            };
            kept.keys.insert("memory".into(), held);
            kept
        };
        let mut store = open();
        store.put(Some(with("id-1")), None).unwrap();
        store.will_write("mail", ["id-2".to_owned()]).unwrap();
        FAILS.set([("tools.json", true), ("tools.json", false)].into());
        assert!(store.put(Some(with("id-2")), Some("mail")).is_err());
        assert!(FAILS.take().is_empty());
        assert!(store.left().is_empty());
        // Whichever the next start has, it lets go only the other.
        let next = open();
        assert_eq!(next.held("mail").values["KEY"], "id-2");
        assert_eq!(next.left(), ["id-1"]);

        assert!(store.settle_list());
        assert_eq!(store.left(), ["id-2"]);
        let next = open();
        assert_eq!(next.held("mail").values["KEY"], "id-1");
        assert_eq!(next.left(), ["id-2"]);
    }

    /// What 0.21 would have dropped is found again by a file of its own. That
    /// may not be written, and one build leaves the other's part there.
    #[test]
    fn given_a_command_in_place_of_a_key_should_not_bring_the_key_back() {
        for (vault, fails) in [
            ("memory", None),
            ("memory", Some(false)),
            ("memory", Some(true)),
            ("development", None),
            ("development", Some(false)),
        ] {
            let case = format!("{vault}, {fails:?}");
            let dir = tempfile::tempdir().unwrap();
            let open = || Store::open(dir.path().to_owned(), vault, vault == "memory").unwrap();
            let mut has_key = mailer(&[]);
            let held = Held {
                values: [("KEY".to_owned(), "id-1".to_owned())].into(),
                sign_in: None,
            };
            has_key.keys.insert(vault.into(), held.clone());
            open().put(Some(has_key), None).unwrap();
            let old = dir.path().join("secrets.json");
            let waits = |does: bool| match (vault, does) {
                ("development", true) => {
                    std::fs::write(&old, r#"{"other": {"values": {"A": "made-up"}}}"#).unwrap();
                }
                _ => drop(std::fs::remove_file(&old)),
            };

            waits(true);
            let mut store = open();
            let run = mailer(&["pass"]);
            if let Some(is_done) = fails {
                FAILS.set([(KNOWN, is_done)].into());
                assert!(
                    store.put(Some(run.clone()), Some("mail")).is_err(),
                    "{case}"
                );
                assert!(FAILS.take().is_empty(), "{case}");
                for store in [&store, &open()] {
                    assert_eq!(store.held("mail"), held, "{case}");
                    assert!(store.left().is_empty(), "{case}");
                }
            }
            store.put(Some(run.clone()), Some("mail")).unwrap();
            assert_eq!(store.left(), ["id-1"], "{case}");
            store.are_gone(vault, &["id-1".to_owned()]).unwrap();
            waits(false);
            for _ in 0..2 {
                let next = open();
                assert!(next.held("mail").is_empty(), "{case}");
                assert_eq!(next.fetched("mail"), run.fetched, "{case}");
            }

            waits(true);
            open().put(Some(mailer(&[])), Some("mail")).unwrap();
            waits(false);
            assert!(
                open().fetched("mail").is_empty(),
                "{case}: it was taken back"
            );
        }
    }

    /// A folder in its place can't be read on any system.
    #[test]
    fn given_that_what_finds_keys_again_cannot_be_read_should_wait_and_name_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Store::open(dir.path().to_owned(), "memory", true);
        let mut kept = mailer(&[]);
        let held = Held {
            values: [("KEY".to_owned(), "id-1".to_owned())].into(),
            sign_in: None,
        };
        kept.keys.insert("memory".into(), held.clone());
        let mut store = open().unwrap();
        store.put(Some(kept), None).unwrap();
        // As 0.21 leaves the list.
        let list = dir.path().join("tools.json");
        std::fs::write(&list, serde_json::to_vec(&[mailer(&[])]).unwrap()).unwrap();

        let (known, aside) = (dir.path().join(KNOWN), dir.path().join("aside"));
        std::fs::rename(&known, &aside).unwrap();
        std::fs::create_dir(&known).unwrap();
        let before = std::fs::read(&list).unwrap();
        let changed = store.put(None, Some("mail")).err();
        for error in [open().err(), changed] {
            let error = error.unwrap().to_string();
            let file = known.display().to_string();
            assert!(error.starts_with(&file), "{error}");
        }
        assert_eq!(std::fs::read(&list).unwrap(), before);

        std::fs::remove_dir(&known).unwrap();
        std::fs::rename(&aside, &known).unwrap();
        assert_eq!(open().unwrap().held("mail"), held);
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
