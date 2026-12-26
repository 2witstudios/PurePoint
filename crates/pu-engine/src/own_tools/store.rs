//! What is kept of the person's tools: three files in a private folder of
//! this daemon's, changed only here.
//!
//! - `tools.json`: the entries, without a secret.
//! - `secrets.json`: their secrets and sign-ins.
//! - `offers.json`: what each server had when it was last asked, so a chat
//!   opens without starting any. It can always be asked again.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use pu_core::private_fs::{create_private_dir, write_private_file};
use pu_core::protocol::own_tools::{Secrets, key};
use pu_core::protocol::{AddedBy, OwnTool, Runs, Secret};
use rmcp::transport::auth::StoredCredentials;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most entries kept.
const MOST: usize = 200;
/// The longest a secret may be, in bytes.
const LONGEST_SECRET: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    pub tool: OwnTool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<AddedBy>,
    pub added_at: i64,
}

/// The secrets of one entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Hidden {
    #[serde(default, skip_serializing_if = "Secrets::is_empty")]
    values: Secrets,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sign_in: Option<StoredCredentials>,
}

/// What a server had, and how it was spoken to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Offer {
    /// What was run then: of anything else this says nothing.
    pub of: Runs,
    /// It speaks only versions from before 2026-07-28.
    #[serde(default)]
    pub old: bool,
    pub tools: Vec<Value>,
}

/// By [`key`], in every map here.
#[derive(Debug)]
pub(super) struct Store {
    /// `None` keeps it all in memory (tests without a daemon).
    dir: Option<PathBuf>,
    kept: BTreeMap<String, Kept>,
    hidden: BTreeMap<String, Hidden>,
    offers: BTreeMap<String, Offer>,
}

fn read<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            // Its message can quote a value.
            let at = format!("line {}, column {}", error.line(), error.column());
            io::Error::other(format!("{} can't be read ({at})", path.display()))
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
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
        }
    }

    pub fn open(dir: PathBuf) -> io::Result<Self> {
        let kept: Vec<Kept> = read(&dir.join("tools.json"))?;
        let hidden = read(&dir.join("secrets.json"))?;
        // Only ever a copy of what the servers say.
        let offers = read(&dir.join("offers.json")).unwrap_or_default();
        let kept = kept.into_iter().map(|kept| (key(kept.name()), kept));
        Ok(Self {
            kept: kept.collect(),
            hidden,
            offers,
            dir: Some(dir),
        })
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

    /// The secrets it uses that have none.
    pub fn missing(&self, tool: &OwnTool) -> Vec<String> {
        let have = self.hidden.get(&key(&tool.name));
        let has = |name: &String| have.is_some_and(|it| it.values.contains_key(name));
        tool.uses().into_iter().filter(|it| !has(it)).collect()
    }

    pub fn sign_in(&self, name: &str) -> Option<&StoredCredentials> {
        self.hidden.get(&key(name))?.sign_in.as_ref()
    }

    /// Keep the sign-in, if the entry is still there.
    pub fn set_sign_in(&mut self, name: &str, it: Option<StoredCredentials>) -> io::Result<()> {
        if self.get(name).is_none() {
            return Ok(());
        }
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
    pub fn save(&mut self, kept: Kept, secrets: Secrets, change: Option<&str>) -> io::Result<()> {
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
        let same = |it: &Kept| it.tool.is_same_as(&kept.tool);
        if !old
            .as_ref()
            .and_then(|old| self.kept.get(old))
            .is_some_and(same)
        {
            now.sign_in = None;
        }
        now.values.extend(secrets);
        let uses: BTreeSet<String> = kept.tool.uses();
        now.values.retain(|name, _| uses.contains(name));

        let (mut all, mut hidden) = (self.kept.clone(), self.hidden.clone());
        if let Some(old) = &old {
            all.remove(old);
            hidden.remove(old);
        }
        all.insert(new.clone(), kept);
        hidden.insert(new, now);
        // The secrets first: an entry never waits for its own.
        self.write_hidden(hidden)?;
        self.write_kept(all)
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
        write_private_file(&dir.join(name), &serde_json::to_vec_pretty(what)?)
    }
}

impl Kept {
    pub fn new(tool: OwnTool, added_by: Option<AddedBy>, added_at: i64) -> Self {
        Self {
            tool,
            added_by,
            added_at,
        }
    }

    pub fn name(&self) -> &str {
        &self.tool.name
    }
}

/// `text` without any of `secrets`, for what people and agents read.
pub(super) fn without(secrets: &Secrets, text: &str) -> String {
    let values = secrets.values().map(Secret::expose);
    values
        // One this short is in any text.
        .filter(|value| value.len() >= 6)
        .fold(text.to_owned(), |text, value| {
            text.replace(value, "[secret]")
        })
}
